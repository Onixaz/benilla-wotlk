use super::*;
use crate::script::{ContainerSlot, ContainerState, ItemTemplateView, UiScript};

/// The mail packets `src` sends inside its call, to a view lending the mailbox.
fn sent(s: &mut UiScript, src: &str) -> Vec<MailPacket> {
    let mut view = Mailbox::default();
    crate::script::live::lending(&mut view, || s.run(src).unwrap());
    view.sent
}

/// A send needs a stationery: select the default, as the stock `SendMailFrame_Reset` does.
fn select_default_stationery(s: &mut UiScript) {
    s.set_mail_stationeries(vec![StationeryView {
        id: 41,
        name: "Default Stationery".into(),
        icon: "Interface\\Icons\\INV_Letter_15".into(),
        cost: Some(0),
        texture: "STATIONERYTEST".into(),
    }]);
    s.run("SelectStationery(1)").unwrap();
}

fn attachment(item_id: u32, guid: u32, count: u32) -> MailAttachmentView {
    MailAttachmentView {
        item_id,
        item_guid_low: guid,
        name: Some(format!("Item {item_id}")),
        texture: Some("Interface\\Icons\\INV_Fabric_Linen_01".into()),
        count,
        quality: 1,
        link: Some(format!(
            "|cffffffff|Hitem:{item_id}:0:0:0:0:0:0:0:0|h[Item {item_id}]|h|r"
        )),
        random_property_id: 0,
        durability: 0,
        max_durability: 0,
        spell_charges: 0,
    }
}

/// A player's letter, with attachments in the given slots.
fn row(id: u32, slots: &[(usize, MailAttachmentView)]) -> MailInboxRow {
    let mut attachments = vec![None; MAIL_ATTACHMENT_SLOTS];
    for (slot, a) in slots {
        attachments[*slot] = Some(a.clone());
    }
    MailInboxRow {
        message_id: id,
        message_type: 0,
        flags: 0x10,
        money: 0,
        cod: 0,
        days_left: 29.5,
        is_gm: false,
        has_letter: true,
        delete_pending: false,
        package_icon: Some("Interface\\Icons\\INV_Misc_Bag_08".into()),
        stationery_icon: Some("Interface\\Icons\\INV_Letter_15".into()),
        sender: Some("Thrall".into()),
        subject: "Orders".into(),
        attachments,
        body: Some("Lok'tar.".into()),
        stationery_texture: Some("STATIONERYTEST".into()),
        takeable: true,
        is_invoice: false,
        invoice: None,
        can_complain: true,
        body_filtered: false,
    }
}

/// An open mailbox with the given rows.
fn opened(rows: Vec<MailInboxRow>) -> UiScript {
    let mut s = UiScript::new().unwrap();
    let total = rows.len() as u32;
    s.set_mail(MailState { inbox: rows, total });
    s.open_mailbox();
    s.tick(0.0);
    s
}

fn linen_bag() -> ContainerState {
    let mut slots = std::collections::HashMap::new();
    for slot in [1u32, 2, 3] {
        slots.insert(
            slot,
            ContainerSlot {
                item_id: 2589,
                count: 5 * slot,
                quality: Some(1),
                texture: Some("Interface\\Icons\\INV_Fabric_Linen_01".into()),
                link: Some("|cffffffff|Hitem:2589|h[Linen Cloth]|h|r".into()),
                guid: 0x100 + u64::from(slot),
                ..Default::default()
            },
        );
    }
    ContainerState {
        name: Some("Backpack".into()),
        num_slots: 16,
        slots,
        bag_family: 0,
    }
}

fn with_linen(s: &mut UiScript) {
    s.set_item_template(
        2589,
        ItemTemplateView {
            name: "Linen Cloth".into(),
            quality: 1,
            ..Default::default()
        },
    );
    s.set_container(0, Some(linen_bag()));
}

#[test]
fn the_inbox_counts_shown_rows_and_the_server_total() {
    let mut s = UiScript::new().unwrap();
    s.set_mail(MailState {
        inbox: vec![row(1, &[])],
        total: 60,
    });
    assert_eq!(
        s.eval::<(i64, i64)>("return GetInboxNumItems()").unwrap(),
        (1, 60)
    );
}

#[test]
fn the_header_answers_fourteen_values_on_every_path() {
    let one = attachment(2589, 0x31, 5);
    let s = opened(vec![
        row(1, &[(3, one.clone())]),
        row(2, &[(0, one.clone()), (1, one)]),
    ]);
    assert_eq!(s.arity("GetInboxHeaderInfo(1)").unwrap(), 14);
    assert_eq!(s.arity("GetInboxHeaderInfo(9)").unwrap(), 14);
    assert!(s
        .eval::<bool>(
            "local a,b,c,d,money,cod,days,n,read,ret,tc,reply,gm,qty = GetInboxHeaderInfo(1)
             return c == 'Thrall' and d == 'Orders' and n == 1 and read == nil and reply == 1
                and gm == nil and qty == 5 and days == 29.5",
        )
        .unwrap());
    // Two attachments: a count of two and no single quantity.
    assert!(s
        .eval::<bool>(
            "local _,_,_,_,_,_,_,n,_,_,_,_,_,qty = GetInboxHeaderInfo(2) return n == 2 and qty == nil",
        )
        .unwrap());
    // Out of range: four nils, three zeros, seven nils.
    assert!(s
        .eval::<bool>(
            "local a,b,c,d,e,f,g,h = GetInboxHeaderInfo(9)
             return a == nil and d == nil and e == 0 and f == 0 and g == 0 and h == nil",
        )
        .unwrap());
    assert!(
        s.run("GetInboxHeaderInfo('x')").is_err(),
        "a non-number raises"
    );
}

#[test]
fn a_gm_or_non_player_mail_cannot_be_replied_to() {
    let mut gm = row(1, &[]);
    gm.is_gm = true;
    let mut ah = row(2, &[]);
    ah.message_type = 2;
    let s = opened(vec![gm, ah]);
    assert!(s
        .eval::<bool>(
            "local _,_,_,_,_,_,_,_,_,_,_,reply,gm = GetInboxHeaderInfo(1) return reply == nil and gm == 1",
        )
        .unwrap());
    assert!(s
        .eval::<bool>(
            "local _,_,_,_,_,_,_,_,_,_,_,reply,gm = GetInboxHeaderInfo(2) return reply == nil and gm == nil",
        )
        .unwrap());
}

#[test]
fn get_inbox_item_reads_a_slot_or_the_first_filled_one() {
    let mut pending = attachment(6948, 0x40, 1);
    pending.name = None;
    let s = opened(vec![row(
        1,
        &[(2, attachment(2589, 0x31, 5)), (4, pending)],
    )]);
    s.run("UNKNOWNOBJECT = 'Unknown'").unwrap();
    let (name, _tex, count, quality, can_use): (String, String, i64, i64, i64) =
        s.eval("return GetInboxItem(1)").unwrap();
    assert_eq!(
        (name.as_str(), count, quality, can_use),
        ("Item 2589", 5, 1, 1)
    );
    assert_eq!(
        s.eval::<String>("return (GetInboxItem(1, 3))").unwrap(),
        "Item 2589",
        "slot 3 is index 2"
    );
    assert!(s
        .eval::<bool>("local n, t, c, q, u = GetInboxItem(1, 1) return n == nil and c == 0 and q == 0 and u == nil")
        .unwrap());
    // A template in flight answers the unknown object.
    assert!(s
        .eval::<bool>(
            "local n, t, c = GetInboxItem(1, 5) return n == 'Unknown' and c == 0
             and t == 'Interface\\\\Icons\\\\INV_Misc_QuestionMark'",
        )
        .unwrap());
    assert_eq!(s.arity("GetInboxItemLink(1, 1)").unwrap(), 0);
    assert!(s
        .eval::<String>("return GetInboxItemLink(1, 3)")
        .unwrap()
        .contains("item:2589"));
    // `GameTooltip:SetInboxItem` casts the attachment inline (`0x62faa7`): 2^32 + 3 is slot 3, and
    // -2^31, NaN and 1e300 neither raise nor wrap into a slot.
    s.run(
        r#"TT = CreateFrame("GameTooltip", "TT") TT:SetOwner(CreateFrame("Frame"), "ANCHOR_NONE")"#,
    )
    .unwrap();
    assert_eq!(
        s.eval::<Option<i64>>("return TT:SetInboxItem(1, 4294967299)")
            .unwrap(),
        s.eval::<Option<i64>>("return TT:SetInboxItem(1, 3)")
            .unwrap()
    );
    for n in ["-2147483648", "0/0", "1e300"] {
        s.eval::<Option<i64>>(&format!("return TT:SetInboxItem(1, {n})"))
            .unwrap_or_else(|e| panic!("{n}: {e}"));
    }
}

#[test]
fn the_invoice_answers_ten_values_or_a_seven_value_miss() {
    let mut r = row(1, &[]);
    r.message_type = 2;
    r.is_invoice = true;
    r.invoice = Some(MailInvoice {
        kind: "seller",
        item_name: "Linen Cloth".into(),
        player_name: "Twowarrior".into(),
        bid: 100,
        buyout: 100,
        deposit: 5,
        consignment: 5,
        money_delay: 0,
        eta_hour: 0,
        eta_minute: 0,
    });
    let s = opened(vec![r, row(2, &[])]);
    assert_eq!(s.arity("GetInboxInvoiceInfo(1)").unwrap(), 10);
    assert_eq!(
        s.eval::<(String, String, String, i64)>(
            "local a,b,c,d = GetInboxInvoiceInfo(1) return a,b,c,d"
        )
        .unwrap(),
        (
            "seller".into(),
            "Linen Cloth".into(),
            "Twowarrior".into(),
            100
        )
    );
    assert_eq!(s.arity("GetInboxInvoiceInfo(2)").unwrap(), 7);
    assert!(s
        .eval::<bool>(
            "local a,b,c,d,e,f,g = GetInboxInvoiceInfo(2) return a == nil and c == nil and d == 0 and g == 0",
        )
        .unwrap());
}

#[test]
fn reading_a_letter_hands_each_read_to_the_views_mark_read() {
    let s = opened(vec![row(7, &[])]);
    let (body, tex, takeable, invoice): (String, String, Value, Value) =
        s.eval("return GetInboxText(1)").unwrap();
    assert_eq!(
        (body.as_str(), tex.as_str()),
        ("Lok'tar.", "STATIONERYTEST")
    );
    assert_eq!(takeable, Value::Integer(1));
    assert!(matches!(invoice, Value::Nil));
    assert!(
        s.eval::<bool>("return select(9, GetInboxHeaderInfo(1)) == 1")
            .unwrap(),
        "the read turned the row read"
    );
    // Where a view lends the mail, each read hands its row to the view's mark-read inside the
    // call (`0x56fe30`); the view's unread gate (`0x56fe54`), one packet for two reads, is pinned
    // in the app's mailbox characterization.
    let mut view = Mailbox::default();
    crate::script::live::lending(&mut view, || {
        s.run("GetInboxText(1) GetInboxText(1)").unwrap()
    });
    assert_eq!(view.read_asks, [0, 0]);
    assert_eq!(s.arity("GetInboxText(5)").unwrap(), 4);
}

#[test]
fn check_inbox_waits_for_a_mailbox_a_free_command_and_a_minute() {
    let mut s = UiScript::new().unwrap();
    assert!(sent(&mut s, "CheckInbox()").is_empty(), "no mailbox");
    s.open_mailbox();
    assert_eq!(
        sent(&mut s, "CheckInbox() CheckInbox()"),
        vec![MailPacket::GetList],
        "the second waits on the first's result"
    );
    s.mail_command_done(false);
    s.tick(0.0);
    s.run(
        r#"FIRED = 0
           local f = CreateFrame("Frame")
           f:RegisterEvent("MAIL_INBOX_UPDATE")
           f:SetScript("OnEvent", function() FIRED = FIRED + 1 end)"#,
    )
    .unwrap();
    let throttled = sent(&mut s, "CheckInbox()");
    s.tick(0.0);
    assert!(throttled.is_empty(), "throttled to once a minute");
    assert_eq!(
        s.eval::<i64>("return FIRED").unwrap(),
        1,
        "but the cached rows repaint"
    );
    s.tick(61.0);
    assert_eq!(sent(&mut s, "CheckInbox()"), vec![MailPacket::GetList]);
}

#[test]
fn takes_return_and_delete_follow_the_references_gates() {
    let mut money = row(1, &[]);
    money.money = 500;
    let item = row(2, &[(0, attachment(2589, 0x31, 5))]);
    let mut cod = row(3, &[(0, attachment(2589, 0x32, 5))]);
    cod.cod = 10_000;
    let plain = row(4, &[]);
    let mut s = opened(vec![money, item, cod, plain]);
    s.set_money(100);

    // A player's mail with money returns and does not delete.
    assert!(s
        .eval::<bool>("return InboxItemCanDelete(1) == nil")
        .unwrap());
    assert!(sent(&mut s, "DeleteInboxItem(1)").is_empty());
    assert_eq!(
        sent(&mut s, "ReturnInboxItem(1)"),
        vec![MailPacket::Return { message_id: 1 }]
    );
    assert!(
        sent(&mut s, "TakeInboxMoney(1)").is_empty(),
        "one command at a time"
    );
    s.mail_command_done(false);

    // A COD the purse cannot pay is refused locally.
    assert!(sent(&mut s, "TakeInboxItem(3, 1)").is_empty());
    assert_eq!(s.take_shown(), vec!["ERR_NOT_ENOUGH_MONEY"]);
    // The line's sound, which waits with no host lent.
    assert_eq!(
        s.take_sounds(),
        [crate::script::SoundRequest::Message("ERR_NOT_ENOUGH_MONEY")]
    );

    assert_eq!(
        sent(&mut s, "TakeInboxItem(2, 1)"),
        vec![MailPacket::TakeItem {
            message_id: 2,
            item_guid_low: 0x31,
            auto_loot: false
        }]
    );
    s.mail_command_done(false);

    // An empty player letter deletes.
    assert!(s.eval::<bool>("return InboxItemCanDelete(4) == 1").unwrap());
    assert_eq!(
        sent(&mut s, "DeleteInboxItem(4)"),
        vec![MailPacket::Delete { message_id: 4 }]
    );
    s.mail_command_done(false);
    assert!(
        sent(&mut s, "DeleteInboxItem(4)").is_empty(),
        "a delete already in flight"
    );
}

#[test]
fn auto_loot_takes_the_money_then_the_first_attachment() {
    let mut r = row(
        1,
        &[
            (1, attachment(2589, 0x31, 5)),
            (6, attachment(4306, 0x33, 2)),
        ],
    );
    r.money = 50;
    let mut s = opened(vec![r]);
    assert_eq!(
        sent(&mut s, "AutoLootMailItem(1)"),
        vec![
            MailPacket::TakeMoney { message_id: 1 },
            MailPacket::TakeItem {
                message_id: 1,
                item_guid_low: 0x31,
                auto_loot: true
            },
        ]
    );
}

#[test]
fn send_mail_needs_a_target_a_subject_a_stationery_and_no_money_with_cod() {
    let mut s = opened(vec![]);
    s.set_money(10_000);
    assert!(
        sent(&mut s, "SendMail('Jaina', 'Hi', 'x')").is_empty(),
        "no stationery"
    );
    select_default_stationery(&mut s);
    assert!(
        sent(&mut s, "SendMail('', 'Hi', 'x') SendMail('Jaina', '', 'x')").is_empty(),
        "an empty target or subject"
    );
    // COD with no attachment stores nothing.
    s.run("SetSendMailCOD(50)").unwrap();
    assert_eq!(s.eval::<i64>("return GetSendMailCOD()").unwrap(), 0);
    assert!(s
        .eval::<bool>("return SetSendMailMoney(1234) == 1")
        .unwrap());
    match sent(&mut s, "SendMail('Jaina', 'Hi', nil)").as_slice() {
        [MailPacket::Send(req)] => {
            assert_eq!((req.target.as_str(), req.subject.as_str()), ("Jaina", "Hi"));
            assert_eq!(
                (req.body.as_str(), req.money, req.stationery),
                ("", 1234, 41)
            );
            assert!(req.items.is_empty());
        }
        other => panic!("one send, got {other:?}"),
    }
    assert!(
        sent(&mut s, "SendMail('Jaina', 'Hi', 'again')").is_empty(),
        "a send in flight"
    );
    assert!(
        s.run("SendMail(nil, 'Hi', 'x')").is_err(),
        "a non-string target raises"
    );
}

#[test]
fn attachments_fill_free_slots_lock_their_bag_slots_and_cost_postage() {
    let mut s = opened(vec![]);
    s.set_money(10_000);
    with_linen(&mut s);
    select_default_stationery(&mut s);
    // Without the Send tab a bag click is not an attach: it uses the item, inside its call.
    assert_eq!(
        s.run_recording("UseContainerItem(0, 1)"),
        [crate::script::ScriptCall::UseContainerItem { bag: 0, slot: 1 }]
    );
    assert!(s.eval::<bool>("return GetSendMailItem(1) == nil").unwrap());
    s.run("SetSendMailShowing(true) UseContainerItem(0, 1) UseContainerItem(0, 2)")
        .unwrap();
    assert_eq!(
        s.eval::<(String, i64)>("local n, t, c = GetSendMailItem(2) return n, c")
            .unwrap(),
        ("Linen Cloth".into(), 10)
    );
    assert!(
        s.eval::<bool>("local _, _, locked = GetContainerItemInfo(0, 1) return locked")
            .unwrap(),
        "an attached slot reads locked"
    );
    assert_eq!(s.eval::<i64>("return GetSendMailPrice()").unwrap(), 60);
    // COD now stores, and money with COD sends nothing.
    s.run("SetSendMailCOD(50) SetSendMailMoney(5)").unwrap();
    assert!(sent(&mut s, "SendMail('Jaina', 'Hi', '')").is_empty());
    match sent(&mut s, "SetSendMailMoney(0) SendMail('Jaina', 'Hi', '')").as_slice() {
        [MailPacket::Send(req)] => {
            assert_eq!(
                req.items,
                vec![(0, 0x101), (1, 0x102)],
                "each guid read at the call"
            );
            assert_eq!(req.cod, 50);
        }
        other => panic!("one send, got {other:?}"),
    }
    assert!(
        s.run("SetSendMailShowing(1)").is_err(),
        "a non-boolean raises"
    );
}

/// 12340 chops the COD to a qword and stores its low dword (`0x56d65b`): 2^32 + 50 is 50, and 2^63
/// is 0 where the old saturating read stored 0xFFFF_FFFF.
#[test]
fn the_cod_takes_12340s_chop() {
    let mut s = opened(vec![]);
    s.set_money(10_000);
    with_linen(&mut s);
    select_default_stationery(&mut s);
    s.run("SetSendMailShowing(true) UseContainerItem(0, 1)")
        .unwrap();
    for (amount, want) in [
        ("4294967346", 50),
        ("2^63", 0),
        ("0/0", 0),
        ("-4294967246", 50),
    ] {
        s.run(&format!("SetSendMailCOD({amount})")).unwrap();
        assert_eq!(
            s.eval::<i64>("return GetSendMailCOD()").unwrap(),
            want,
            "SetSendMailCOD({amount})"
        );
    }
}

#[test]
fn the_attachment_button_swaps_with_the_cursor_and_right_click_clears() {
    let mut s = opened(vec![]);
    with_linen(&mut s);
    s.run("PickupContainerItem(0, 1) ClickSendMailItemButton(3)")
        .unwrap();
    assert!(s.eval::<bool>("return not CursorHasItem()").unwrap());
    assert!(s.eval::<bool>("return GetSendMailItem(3) ~= nil").unwrap());
    // A second item on the same slot: it attaches and the first comes back to the cursor.
    s.run("PickupContainerItem(0, 2) ClickSendMailItemButton(3)")
        .unwrap();
    assert_eq!(
        s.eval::<i64>("local _, _, c = GetSendMailItem(3) return c")
            .unwrap(),
        10
    );
    assert!(s.eval::<bool>("return CursorHasItem()").unwrap());
    s.run("ClearCursor() ClickSendMailItemButton(3, true)")
        .unwrap();
    assert!(s.eval::<bool>("return GetSendMailItem(3) == nil").unwrap());
    assert!(
        !s.eval::<bool>("local _, _, locked = GetContainerItemInfo(0, 2) return locked")
            .unwrap(),
        "the cleared attachment unlocks"
    );
}

/// The limited-duration leg (`0x5700f5`-`0x570110`) and then the zone and map leg (`0x57011f`,
/// `0x57012a`), after the conjured leg.
#[test]
fn a_holiday_or_place_bound_item_is_refused_in_order() {
    const LIMITED: &str = "ERR_MAIL_LIMITED_DURATION_ITEM";
    const CONJURED: &str = "ERR_MAIL_CONJURED_ITEM";
    let shown = |set: fn(&mut ItemTemplateView)| {
        let mut s = opened(vec![]);
        with_linen(&mut s);
        let mut t = ItemTemplateView::default();
        set(&mut t);
        s.set_item_template(2589, t);
        s.run("PickupContainerItem(0, 1) ClickSendMailItemButton(1)")
            .unwrap();
        assert!(s.eval::<bool>("return GetSendMailItem(1) == nil").unwrap());
        s.take_shown()
    };
    assert_eq!(shown(|t| t.holiday = 372), [LIMITED]);
    assert_eq!(shown(|t| t.area = 1519), [CONJURED]);
    assert_eq!(shown(|t| t.map = 533), [CONJURED]);
    // No template lifetime is needed beside the flag, unlike the auction's test.
    assert_eq!(shown(|t| t.flags = 0x1_0000), [LIMITED]);
    assert_eq!(shown(|t| (t.holiday, t.area) = (372, 1519)), [LIMITED]);
    assert_eq!(shown(|t| (t.flags, t.holiday) = (0x2, 372)), [CONJURED]);
}

/// `clearItem` is `lua_toboolean` (`0x57058b`): anything but nil and false clears, `0` and `"0"`
/// included, where the boolean coercion would read both as false.
#[test]
fn the_attachment_clear_flag_is_lua_truthiness() {
    for (clear, clears) in [
        ("0", true),
        ("'0'", true),
        ("'false'", true),
        ("0/0", true),
        ("true", true),
        ("false", false),
        ("nil", false),
    ] {
        let mut s = opened(vec![]);
        with_linen(&mut s);
        s.run("PickupContainerItem(0, 1) ClickSendMailItemButton(3)")
            .unwrap();
        assert!(s.eval::<bool>("return GetSendMailItem(3) ~= nil").unwrap());
        s.run(&format!("ClickSendMailItemButton(3, {clear})"))
            .unwrap();
        assert_eq!(
            s.eval::<bool>("return GetSendMailItem(3) == nil and not CursorHasItem()")
                .unwrap(),
            clears,
            "clearItem {clear}"
        );
    }
}

#[test]
fn opening_resets_the_form_before_mail_show_and_closing_ends_the_session() {
    let mut s = UiScript::new().unwrap();
    s.run(
        r#"FIRED = {}
           local f = CreateFrame("Frame")
           for _, e in ipairs({ "SEND_MAIL_MONEY_CHANGED", "SEND_MAIL_COD_CHANGED",
                                "MAIL_SEND_SUCCESS", "MAIL_SHOW", "MAIL_CLOSED" }) do
               f:RegisterEvent(e)
           end
           f:SetScript("OnEvent", function() table.insert(FIRED, event) end)"#,
    )
    .unwrap();
    s.open_mailbox();
    s.tick(0.0);
    assert_eq!(
        s.eval::<Vec<String>>("return FIRED").unwrap(),
        [
            "SEND_MAIL_MONEY_CHANGED",
            "SEND_MAIL_COD_CHANGED",
            "MAIL_SEND_SUCCESS",
            "MAIL_SHOW"
        ]
    );
    s.run("FIRED = {} CloseMail() CloseMail()").unwrap();
    s.tick(0.0);
    assert_eq!(
        s.eval::<Vec<String>>("return FIRED").unwrap(),
        ["MAIL_CLOSED"]
    );
}

/// The mail a view lends, recording what the verbs do inside the call.
#[derive(Default)]
struct Mailbox {
    /// Whether the mailbox is open and holds the interact target.
    open: bool,
    held: bool,
    /// Each call, in order.
    calls: Vec<String>,
    /// The packets sent, in order.
    sent: Vec<MailPacket>,
    /// Each mark-read's row, in order.
    read_asks: Vec<usize>,
}

impl crate::script::live::LiveState for Mailbox {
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
    fn mail_send(&mut self, packet: MailPacket) -> Option<()> {
        self.calls.push(format!("{packet:?}"));
        self.sent.push(packet);
        Some(())
    }
    fn mail_mark_read(&mut self, index: usize) -> Option<Vec<&'static str>> {
        self.read_asks.push(index);
        Some(Vec::new())
    }
    fn mail_close(&mut self) -> Option<Option<bool>> {
        self.calls.push("close".into());
        if !std::mem::take(&mut self.open) {
            return Some(None);
        }
        Some(Some(std::mem::take(&mut self.held)))
    }
    fn mail_close_query(&mut self) {
        self.calls.push("query".into());
    }
}

/// `CloseMail` on a mailbox holding the interact target (`0x571a40`): the clear's interaction close
/// runs the mail close first (`0x571a5e` -> `0x51302d` -> `0x571730`), its `MAIL_CLOSED`
/// (`0x571795`) and query, then the verb's own (`0x571a88`, `0x571a99`); with the target held
/// elsewhere, the verb's alone; with no mailbox, nothing. Each runs inside the call.
#[test]
fn closing_a_mailbox_that_holds_the_target_fires_mail_closed_twice_inside_the_call() {
    let mut s = UiScript::new().unwrap();
    s.run(
        r#"FIRED = {}
           local f = CreateFrame("Frame")
           f:RegisterEvent("MAIL_CLOSED")
           f:SetScript("OnEvent", function(_, event) table.insert(FIRED, event) end)"#,
    )
    .unwrap();
    s.open_mailbox();
    let fired = |s: &mut UiScript| {
        s.tick(0.0);
        s.eval::<usize>("local n = #FIRED FIRED = {} return n")
            .unwrap()
    };
    let _ = fired(&mut s);
    let mut view = Mailbox {
        open: true,
        held: true,
        ..Default::default()
    };
    crate::script::live::lending(&mut view, || s.run("CloseMail()").unwrap());
    assert_eq!(fired(&mut s), 2);
    assert_eq!(view.calls, ["close", "query", "query"]);

    s.open_mailbox();
    let _ = fired(&mut s);
    let mut view = Mailbox {
        open: true,
        ..Default::default()
    };
    crate::script::live::lending(&mut view, || s.run("CloseMail()").unwrap());
    assert_eq!(
        fired(&mut s),
        1,
        "the target held elsewhere: the verb's own"
    );
    assert_eq!(view.calls, ["close", "query"]);

    let mut view = Mailbox::default();
    crate::script::live::lending(&mut view, || s.run("CloseMail()").unwrap());
    assert_eq!(fired(&mut s), 0, "no mailbox");
    assert_eq!(view.calls, ["close"]);
}

/// The take verbs send inside the call (`0x56eebf`, `0x571311`), so code after the call reads the
/// command in flight and a second take waits it out.
#[test]
fn a_take_sends_inside_its_call() {
    let mut s = opened(vec![row(1, &[(0, attachment(2589, 77, 5))])]);
    s.set_money(1_000);
    let mut view = Mailbox::default();
    crate::script::live::lending(&mut view, || {
        s.run("TakeInboxItem(1, 1) TakeInboxItem(1, 1)").unwrap()
    });
    assert_eq!(
        view.calls,
        [format!(
            "{:?}",
            MailPacket::TakeItem {
                message_id: 1,
                item_guid_low: 77,
                auto_loot: false
            }
        )]
    );
}

#[test]
fn the_latest_senders_push_nil_for_an_unresolved_name() {
    let mut s = UiScript::new().unwrap();
    assert_eq!(s.arity("GetLatestThreeSenders()").unwrap(), 0);
    s.set_mail_latest_senders(vec![Some("Thrall".into()), None]);
    assert_eq!(s.arity("GetLatestThreeSenders()").unwrap(), 2);
    assert!(s
        .eval::<bool>("local a, b = GetLatestThreeSenders() return a == 'Thrall' and b == nil")
        .unwrap());
}

#[test]
fn packages_and_stationery_answer_like_the_client() {
    let mut s = UiScript::new().unwrap();
    s.set_mail_packages(vec![PackageView {
        id: 2,
        name: "Test Package".into(),
        icon: "Interface\\Icons\\INV_BOX_04".into(),
        cost: 10,
    }]);
    assert_eq!(s.eval::<i64>("return GetNumPackages()").unwrap(), 1);
    assert!(s
        .eval::<bool>("local a, b, c = GetPackageInfo(2) return a == nil and b == nil and c == 0")
        .unwrap());
    select_default_stationery(&mut s);
    assert_eq!(
        s.eval::<String>("return GetSelectedStationeryTexture()")
            .unwrap(),
        "STATIONERYTEST"
    );
    s.run("SelectPackage(1)").unwrap();
    assert_eq!(s.eval::<i64>("return GetSendMailPrice()").unwrap(), 40);
    s.run("ClearSendMail()").unwrap();
    assert!(s
        .eval::<bool>("return GetSelectedStationeryTexture() == nil")
        .unwrap());
}

/// `GetInboxText` masks a player mail's letter at the call (`0x570c97`), and no other body.
#[test]
fn the_profanity_filter_masks_a_players_letter_at_the_read() {
    let letter = |filtered| MailInboxRow {
        body: Some("you zork".into()),
        body_filtered: filtered,
        ..row(7, &[])
    };
    let mut s = opened(vec![letter(true), letter(false)]);
    let read = "a = GetInboxText(1) b = GetInboxText(2)";
    for (on, masked) in [(true, "you !@#$"), (false, "you zork"), (true, "you !@#$")] {
        crate::script::calls::in_call::run_masking(&mut s, on, read);
        assert_eq!(s.eval::<String>("return a").unwrap(), masked);
        assert_eq!(s.eval::<String>("return b").unwrap(), "you zork");
    }
}
