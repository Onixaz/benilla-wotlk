//! The socketing and purchase-refund round trips. The VM's socketing engine and refund verbs
//! ([`benilla_ui::script`]) send inside their calls through here, `SMSG_SOCKET_GEMS_RESULT` writes the
//! socketed item's enchants (`0x7081b0`), the refund records (`item+0x3d4`) are asked and kept for the verbs to read at the call, and `SMSG_ITEM_REFUND_RESULT` prints its lines in its handler (`0x6d9b40`).

use std::collections::{HashMap, HashSet};

use bevy::prelude::*;

use benilla_protocol::field::item_enchant_field;
use benilla_protocol::messages::{ItemInfo, ObjectFields, PurchaseCost, RefundRecord};
use benilla_protocol::{SessionEvent, SessionEventKind as K};
use benilla_ui::script::{RefundView, UiScript};
use benilla_ui::strings::Arg;

use crate::items::Items;
use crate::net::{NetHandlerApp, Objects};
use crate::ui_host::script::live::UiEvents;
use benilla_session::net::{
    merge_store_fields, ClientCommand, FieldChanged, GuidIndex, NetCommands, ObjectStore,
};
use benilla_ui::frames::action::errors::UiError;

/// The template flag that marks a purchase with a refund record (`template+0x18 & 0x1000`).
pub(crate) const ITEM_FLAG_REFUNDABLE: u32 = 0x1000;
/// `ITEM_FIELD_FLAGS & 0x100`: a bound item still in its trade window.
const ITEM_FIELD_FLAG_BOP_TRADEABLE: u32 = 0x100;
/// The refund lines' currency caps (`0x6d9c4f`, `0x6d9cbf`).
const HONOR_CAP: u32 = 75_000;
const ARENA_CAP: u32 = 10_000;

/// The refund records on the held items (`item+0x3d4`) and their asks; main-thread state the
/// handlers write and a verb's call asks through ([`crate::ui_host::script::Lent`]).
#[derive(Default)]
pub(crate) struct RefundRecords {
    records: HashMap<u64, RefundRecord>,
    /// The pending bit (`item+0x394 & 4`): asked and unanswered; a silent server leaves it set, so the item is never asked again.
    asked: HashSet<u64>,
}

impl RefundRecords {
    /// Whether `item` holds a record whose window is open at `played_now`.
    pub(crate) fn open(&self, item: u64, played_now: i64) -> bool {
        self.records
            .get(&item)
            .is_some_and(|r| window_open(r.played_at_purchase, played_now))
    }

    /// The record on `item`, as the verbs read it.
    pub(crate) fn view(&self, item: u64) -> Option<RefundView> {
        self.records.get(&item).map(view_of)
    }

    /// Ask `item`'s record unless it holds one or is pending (`0x7089e0`, its callers' `+0x3d4` and `+0x394 & 4` tests): the pending bit is set with the send.
    pub(crate) fn ask(&mut self, item: u64, commands: &NetCommands) {
        if self.records.contains_key(&item) || !self.asked.insert(item) {
            return;
        }
        debug!("ui_socket: ask refund record of {item:#x}");
        let _ = commands.0.send(ClientCommand::ItemRefundInfo { item });
    }

    /// The item went (`0x70afc0`): its record and pending bit go with it.
    fn forget(&mut self, item: u64) {
        self.records.remove(&item);
        self.asked.remove(&item);
    }
}

/// Whether `entry`'s cached template is a refundable purchase (`template+0x18 & 0x1000`); `false` while it is uncached, as `0x707360` answers null.
pub(crate) fn refundable(items: &Items, entry: u32) -> bool {
    items
        .template_cached(entry)
        .is_some_and(|t| t.flags & ITEM_FLAG_REFUNDABLE != 0)
}

/// A two-hour played-time window from `stamp` is open (`stamp - played + 7200 > 0`).
fn window_open(stamp: u32, played_now: i64) -> bool {
    i64::from(stamp) - played_now + 7200 > 0
}

/// Bound but still tradeable as the tooltip and a weapon imbue ask it (`0x708520` and not
/// `0x708b40`): a binding enchant does not end the window.
pub(crate) fn window_tradeable(
    fields: &ObjectFields,
    me: Option<u64>,
    template: Option<&ItemInfo>,
    enchants: Option<&crate::items::Enchants>,
    played_now: i64,
) -> bool {
    trade_stamp(fields, me, template, enchants).is_some_and(|s| window_open(s, played_now))
}

/// Bound but still tradeable as a spell's item click asks it (`0x708520` and not `0x709550`): a
/// binding enchant ends the window (`0x70955e`).
pub(crate) fn bound_tradeable(
    fields: &ObjectFields,
    me: Option<u64>,
    template: Option<&ItemInfo>,
    enchants: Option<&crate::items::Enchants>,
    played_now: i64,
) -> bool {
    !crate::items::binding_enchant(fields, template, enchants)
        && window_tradeable(fields, me, template, enchants, played_now)
}

/// A weapon imbue held at the trade-window confirm (`0x80cafe`): the spell and the bound item it
/// would end the window of.
#[derive(Resource, Default)]
pub(crate) struct SpellEnchantConfirm {
    pub(crate) parked: Option<(u32, u64)>,
}

pub(crate) struct UiSocketPlugin;

impl Plugin for UiSocketPlugin {
    fn build(&self, app: &mut App) {
        crate::items::item_names::register(app);
        app.init_non_send_resource::<RefundRecords>()
            .init_resource::<SpellEnchantConfirm>()
            .net_handler(K::SocketGemsResult, on_socket_gems_result)
            .net_handler(K::ItemRefundInfo, on_refund_info)
            .net_handler(K::ItemRefundResult, on_refund_result)
            .net_handler(K::VendorInventory, on_vendor_inventory)
            .net_handler(K::ObjectDestroyed, on_object_destroyed)
            .net_handler(K::Disconnected, on_session_end);
    }
}

/// `SMSG_SOCKET_GEMS_RESULT` (`0x6e6330` → `0x7081b0`): each nonzero enchant lands in its slot,
/// 2 to 5, and the watchers refresh off the edges. Deviation: an item not held drops the packet,
/// where 12340 reads through a null item.
fn on_socket_gems_result(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    mut stores: Query<&mut ObjectStore>,
    mut edges: MessageWriter<FieldChanged>,
) {
    let SessionEvent::SocketGemsResult { item, enchants } = ev else {
        return;
    };
    let Some(mut store) = index.0.get(&item).and_then(|&e| stores.get_mut(e).ok()) else {
        debug!("ui_socket: socket result for {item:#x}, not held — dropped");
        return;
    };
    let pairs: Vec<(u16, u32)> = enchants
        .iter()
        .enumerate()
        .filter(|&(_, &id)| id != 0)
        .filter_map(|(i, &id)| Some((item_enchant_field(2 + i as u8)?, id)))
        .collect();
    debug!("ui_socket: socket result for {item:#x}: {enchants:?}");
    let entity = index.0[&item];
    merge_store_fields(
        &mut store.0,
        ObjectFields::from_pairs(&pairs),
        entity,
        item,
        |e| {
            edges.write(e);
        },
    );
}

/// `SMSG_ITEM_REFUND_INFO_RESPONSE` (`0x6d1650`): the record lands on a held item and clears its
/// pending bit, and each cost item's record is asked (`0x6d172b`); one for an item not held is skipped whole.
fn on_refund_info(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    records: Option<NonSendMut<RefundRecords>>,
    items: Res<Items>,
    commands: Res<NetCommands>,
) {
    let SessionEvent::ItemRefundInfo { item, record } = ev else {
        return;
    };
    let Some(mut records) = records else {
        return;
    };
    if !index.0.contains_key(&item) {
        return;
    }
    debug!("ui_socket: refund record for {item:#x}: {record:?}");
    for &(id, _) in &record.cost.items {
        if id != 0 {
            let _ = items.template(id, 0, &commands);
        }
    }
    records.asked.remove(&item);
    records.records.insert(item, record);
}

/// `SMSG_ITEM_REFUND_RESULT` (`0x6d9b40`): its lines print in the handler, with the VM's strings.
fn on_refund_result(In(ev): In<SessionEvent>, mut ui: ResMut<UiEvents>) {
    let SessionEvent::ItemRefundResult { item, result, cost } = ev else {
        return;
    };
    debug!("ui_socket: refund of {item:#x} → {result}");
    ui.world(move |world| refund_result(world, result, cost));
}

/// `SMSG_LIST_INVENTORY`'s ask of every held refundable purchase without a record (`0x6d9ae1` -> `0x6d1760`): the worn and bag slots 0-18, the pack 23-38 and the four bags' contents.
fn on_vendor_inventory(
    In(ev): In<SessionEvent>,
    objects: Objects,
    items: Res<Items>,
    records: Option<NonSendMut<RefundRecords>>,
    commands: Res<NetCommands>,
) {
    if !matches!(ev, SessionEvent::VendorInventory { .. }) {
        return;
    }
    let (Some(mut records), Some(me)) = (records, objects.player_object()) else {
        return;
    };
    let mut held: Vec<u64> = (0..=18u8)
        .filter_map(|slot| me.player_inv_slot(slot))
        .chain((0..16u8).filter_map(|i| me.player_pack_slot(i)))
        .collect();
    for bag in (19..=22u8).filter_map(|slot| me.player_inv_slot(slot)) {
        let Some(bag) = objects.object(bag) else {
            continue;
        };
        let n = bag.container_num_slots().unwrap_or(0).min(36) as u8;
        held.extend((0..n).filter_map(|j| bag.container_slot(j)));
    }
    for item in held.into_iter().filter(|&g| g != 0) {
        let entry = objects.object(item).and_then(ObjectFields::object_entry);
        if entry.is_some_and(|e| refundable(&items, e)) {
            records.ask(item, &commands);
        }
    }
}

/// An item's destroy (`0x70afc0`): the record lives on the item object, so it goes with it.
fn on_object_destroyed(In(ev): In<SessionEvent>, records: Option<NonSendMut<RefundRecords>>) {
    if let (SessionEvent::ObjectDestroyed(guid), Some(mut records)) = (ev, records) {
        records.forget(guid);
    }
}

/// A session's end drops every item, and the records on them.
fn on_session_end(In(_): In<SessionEvent>, records: Option<NonSendMut<RefundRecords>>) {
    if let Some(mut records) = records {
        *records = RefundRecords::default();
    }
}

/// `AcceptSockets`' `CMSG_SOCKET_GEMS`, sent inside the call (`0x5c4ff0`, at `0x5c50ab`).
pub(crate) fn send_socket_gems(world: &mut World, item: u64, gems: [u64; 3]) {
    debug!("ui_socket: socket gems into {item:#x}: {gems:x?}");
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(ClientCommand::SocketGems { item, gems });
    }
}

/// `ContainerRefundItemPurchase`'s `CMSG_ITEM_REFUND`, sent inside the call (`0x5d91b0`, at `0x5d92b3`).
pub(crate) fn send_refund(world: &mut World, item: u64) {
    debug!("ui_socket: refund {item:#x}");
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(ClientCommand::ItemRefund { item });
    }
}

/// A bound item's trade-window stamp: bound by its flag or a binding enchant (`0x708520`), the
/// player's own and flagged `0x100` (`0x708b66`-`0x708ba3`).
pub(crate) fn trade_stamp(
    fields: &ObjectFields,
    me: Option<u64>,
    template: Option<&ItemInfo>,
    enchants: Option<&crate::items::Enchants>,
) -> Option<u32> {
    let flags = fields.item_flags()?;
    let bound = flags & 1 != 0 || crate::items::binding_enchant(fields, template, enchants);
    (bound && flags & ITEM_FIELD_FLAG_BOP_TRADEABLE != 0 && fields.item_owner() == me)
        .then(|| fields.item_create_played_time().unwrap_or(0))
}

fn view_of(r: &RefundRecord) -> RefundView {
    RefundView {
        money: r.cost.money,
        honor: r.cost.honor,
        arena: r.cost.arena,
        items: r.cost.items,
        played_at_purchase: r.played_at_purchase,
    }
}

/// The result's lines with the `World` lent (`0x6d9b40`): the VM's strings, the player's points and the cost items' cached names.
fn refund_result(world: &mut World, result: u32, cost: Option<PurchaseCost>) {
    let mut lines = Vec::new();
    let mut errors = Vec::new();
    let player = world
        .resource::<benilla_session::net::SelfGuid>()
        .0
        .and_then(|g| world.resource::<GuidIndex>().0.get(&g).copied())
        .and_then(|e| world.get::<ObjectStore>(e))
        .map(|s| s.0.clone());
    let names: HashMap<u32, String> = cost
        .as_ref()
        .map(|c| {
            let items = world.resource::<Items>();
            c.items
                .iter()
                .filter_map(|&(id, _)| Some((id, items.template_cached(id)?.name.clone())))
                .collect()
        })
        .unwrap_or_default();
    crate::ui_host::script::live::with_live_world(world, |script| {
        refund_lines(
            script,
            &names,
            player.as_ref(),
            result,
            cost,
            &mut |t| lines.push(t),
            &mut errors,
        );
    });
    // Each line in the handler's turn (`0x5216f0`; the system lines through `0x509dd0`).
    for line in lines {
        crate::windows::chat::add_chat_line_now(world, 0, line);
    }
    for error in errors {
        crate::windows::action::show_line_in_world(world, "ui_socket", error);
    }
}

/// `SMSG_ITEM_REFUND_RESULT`'s lines (`0x6d9b40`): a refusal shows the bag-full or currency-full
/// error, else `UNABLE_TO_REFUND_ITEM`; a success prints `ITEM_REFUND_MSG`, then the money, the
/// honor and arena points (each capped at what fits), and each cost item, as system lines.
fn refund_lines(
    script: &UiScript,
    names: &HashMap<u32, String>,
    player: Option<&ObjectFields>,
    result: u32,
    cost: Option<PurchaseCost>,
    line: &mut dyn FnMut(String),
    errors: &mut Vec<UiError>,
) {
    let get = |key: &str| crate::windows::chat::combat::global_string(script, key);
    let Some(cost) = cost.filter(|_| result == 0) else {
        match result {
            10 => errors.push(UiError::key("ERR_INV_FULL")),
            11 => errors.push(UiError::key("ERR_CURRENCY_FULL")),
            _ => {
                if let Some(t) = get("UNABLE_TO_REFUND_ITEM") {
                    line(t);
                }
            }
        }
        warn!("Item purchase refund error code {result}");
        return;
    };
    if let Some(t) = get("ITEM_REFUND_MSG") {
        line(t);
    }
    // The coin text when the amount is above 0 read signed (`0x6d9c20`-`0x6d9c22`), into the
    // handler's 3000 bytes, ", "-joined (`0x6d9c24`-`0x6d9c36`).
    if cost.money as i32 > 0 {
        line(script.coin_text(cost.money as i32, ", ", 0xbb8));
    }
    let format = get("CURRENCY_AMOUNT_REFUND_FORMAT").unwrap_or_default();
    let refund = |n: u32, name: &str| {
        benilla_ui::strings::fill(&format, &[Arg::D(i64::from(n)), Arg::S(name)])
    };
    let currencies = [
        (
            cost.honor,
            player
                .and_then(ObjectFields::player_honor_currency)
                .unwrap_or(0),
            HONOR_CAP,
            "HONOR_POINTS",
        ),
        (
            cost.arena,
            player
                .and_then(ObjectFields::player_arena_currency)
                .unwrap_or(0),
            ARENA_CAP,
            "ARENA_POINTS",
        ),
    ];
    for (amount, current, cap, key) in currencies {
        if amount == 0 {
            continue;
        }
        let shown = if current + amount <= cap {
            amount
        } else {
            cap.saturating_sub(current)
        };
        line(refund(shown, &get(key).unwrap_or_default()));
    }
    for (id, count) in cost.items {
        if count == 0 {
            continue;
        }
        let Some(name) = names.get(&id) else {
            continue;
        };
        line(refund(count, name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::items::Enchants;

    /// A refund's lines over a VM holding the enUS templates.
    fn lines(script: &UiScript, money: u32) -> Vec<String> {
        let mut out = Vec::new();
        let cost = PurchaseCost {
            money,
            ..Default::default()
        };
        refund_lines(
            script,
            &HashMap::new(),
            None,
            0,
            Some(cost),
            &mut |t| out.push(t),
            &mut Vec::new(),
        );
        out
    }

    /// `0x6d9c20`-`0x6d9c36`: the money line only for an amount above 0 read signed, its coin
    /// text through the engine's string lookup (the plural twin first where the locale has one,
    /// enUS `_P1`).
    #[test]
    fn a_refunds_money_line_reads_its_amount_signed() {
        let script = UiScript::new().unwrap();
        script
            .run(
                r#"ITEM_REFUND_MSG = "Refunded:"
                   GOLD_AMOUNT = "%d Gold"; SILVER_AMOUNT = "%d Silver"; COPPER_AMOUNT = "%d Copper"
                   GOLD_AMOUNT_P1 = "%d Golds""#,
            )
            .unwrap();
        assert_eq!(
            lines(&script, 20_304),
            ["Refunded:", "2 Golds, 3 Silver, 4 Copper"]
        );
        assert_eq!(lines(&script, 0x8000_0000), ["Refunded:"]);
        assert_eq!(lines(&script, u32::MAX), ["Refunded:"]);
    }

    const ME: u64 = 1;
    const ITEM: u64 = 2;
    const ENTRY: u32 = 3;
    /// A synthetic `SpellItemEnchantment` row that binds.
    const BINDING: u32 = 11;
    /// The played clock's seconds, and a create stamp inside the window.
    const NOW: i64 = 10_000;
    const FRESH: u32 = 10_000;

    fn enchants() -> Enchants {
        Enchants(
            benilla_formats::EnchantCatalog::from_rows(
                HashMap::new(),
                HashMap::new(),
                HashMap::from([(BINDING, 0x1)]),
            ),
            Default::default(),
        )
    }

    /// `owner`'s item with these flags and slot 0 enchant, made at played second `made`.
    fn item(flags: u32, enchant: u32, owner: u64, made: u32) -> ObjectFields {
        use benilla_protocol::field as f;
        ObjectFields::from_pairs(&[
            (f::FIELD_OBJECT_ENTRY, ENTRY),
            (f::FIELD_ITEM_FLAGS, flags),
            (f::FIELD_ITEM_ENCHANTMENT_1_1, enchant),
            (f::FIELD_ITEM_OWNER, owner as u32),
            (f::FIELD_ITEM_OWNER + 1, 0),
            (f::FIELD_ITEM_CREATE_PLAYED_TIME, made),
        ])
    }

    fn template(flags: u32) -> ItemInfo {
        let mut t = crate::items::test_template("Gear");
        t.flags = flags;
        t
    }

    /// `(0x708520 && !0x708b40, 0x708520 && !0x709550)`.
    fn tradeable(fields: &ObjectFields, template_flags: u32) -> (bool, bool) {
        let (t, cat) = (template(template_flags), enchants());
        let (me, t, cat) = (Some(ME), Some(&t), Some(&cat));
        (
            window_tradeable(fields, me, t, cat, NOW),
            bound_tradeable(fields, me, t, cat, NOW),
        )
    }

    #[test]
    fn a_binding_enchant_ends_the_window_for_the_item_click_alone() {
        assert_eq!(
            tradeable(&item(0x101, BINDING, ME, FRESH), 0),
            (true, false)
        );
        assert_eq!(
            tradeable(&item(0x100, BINDING, ME, FRESH), 0),
            (true, false)
        );
        assert_eq!(tradeable(&item(0x101, 0, ME, FRESH), 0), (true, true));
        assert_eq!(tradeable(&item(0x100, 0, ME, FRESH), 0), (false, false));
    }

    /// `0x7073f7`-`0x7073fe`: the scan answers no for a template flagged `0x2000`, so its enchant
    /// neither binds the item nor ends a window.
    #[test]
    fn the_binding_enchant_scan_skips_a_template_flagged_0x2000() {
        let (t, cat) = (template(0x2000), enchants());
        let fields = item(0x101, BINDING, ME, FRESH);
        assert!(!crate::items::binding_enchant(
            &fields,
            Some(&t),
            Some(&cat)
        ));
        assert!(crate::items::binding_enchant(&fields, None, Some(&cat)));
        assert_eq!(tradeable(&fields, 0x2000), (true, true));
        assert_eq!(
            tradeable(&item(0x100, BINDING, ME, FRESH), 0x2000),
            (false, false)
        );
    }

    /// The tooltip's line and `GetSocketItemBoundTradeable()` for a worn item, over the live view.
    fn asked(fields: ObjectFields) -> (Vec<String>, bool) {
        let mut app = App::new();
        app.init_resource::<Items>()
            .init_resource::<GuidIndex>()
            .insert_resource(enchants())
            .insert_resource(benilla_session::net::SelfGuid(Some(ME)))
            .insert_resource(benilla_session::net::PlayedClock(Some((
                NOW as u32,
                std::time::Instant::now(),
            ))));
        let world = app.world_mut();
        let me = world
            .spawn((
                benilla_session::net::Guid(ME),
                ObjectStore(ObjectFields::default()),
                benilla_session::net::SelfPlayer,
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(ME, me);
        let already_bound = crate::items::already_bound(&fields, Some(&enchants()));
        crate::items::test_spawn_item(world, ITEM, fields, false);
        // The socket window opens only on an item with a socket.
        let mut socketed = template(0);
        socketed.socket_colors = [2, 0, 0];
        world
            .resource_mut::<Items>()
            .insert_template(ENTRY, Some(socketed));

        let mut script = UiScript::new().unwrap();
        script.set_item_template(
            ENTRY,
            benilla_ui::script::ItemTemplateView {
                name: "Gear".into(),
                ..Default::default()
            },
        );
        let mut slots = benilla_ui::script::InventorySlots::default();
        slots[1] = Some(benilla_ui::script::InvSlotView {
            item_id: ENTRY,
            guid: ITEM,
            count: 1,
            already_bound,
            ..Default::default()
        });
        script.set_inventory_slots(slots);
        script
            .run(
                r#"BIND_TRADE_TIME_REMAINING = "trade %s"
                   INT_SPELL_DURATION_HOURS = "%d hours"
                   INT_SPELL_DURATION_MIN = "%d min"
                   INT_SPELL_DURATION_SEC = "%d sec""#,
            )
            .unwrap();
        app.insert_non_send_resource(script);
        let (lines, socket) = crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
            s.eval::<(String, Option<i64>)>(
                r#"local tt = CreateFrame("GameTooltip", "TT")
                   tt:SetOwner(CreateFrame("Frame"), "ANCHOR_NONE")
                   tt:SetInventoryItem("player", 1)
                   local lines = {}
                   for i = 1, tt:NumLines() do lines[i] = getglobal("TTTextLeft" .. i):GetText() end
                   SocketInventoryItem(1)
                   return table.concat(lines, "\n"), GetSocketItemBoundTradeable()"#,
            )
            .unwrap()
        })
        .expect("the VM");
        (lines.lines().map(String::from).collect(), socket.is_some())
    }

    /// `GetSocketItemBoundTradeable()` (`0x5c4970`) asks `0x709550`, so the enchant ends it.
    #[test]
    fn the_socket_window_still_counts_a_binding_enchant() {
        assert!(asked(item(0x101, 0, ME, FRESH)).1);
        assert!(!asked(item(0x101, BINDING, ME, FRESH)).1);
        assert!(!asked(item(0x100, BINDING, ME, FRESH)).1);
    }

    fn trade_line(lines: &[String]) -> bool {
        lines.iter().any(|l| l.starts_with("trade "))
    }

    /// `0x62d5a1`-`0x62d5b7`: the line shows for an item a binding enchant bound in its window.
    #[test]
    fn the_tooltip_shows_the_window_of_an_item_bound_by_an_enchant() {
        for flags in [0x100, 0x101] {
            let (lines, _) = asked(item(flags, BINDING, ME, FRESH));
            assert!(trade_line(&lines), "{flags:#x}: {lines:?}");
        }
    }

    /// No line once the window is over, on another player's item, or on a soulbound one without
    /// the `0x100` flag.
    #[test]
    fn the_tooltip_has_no_window_line_outside_the_window() {
        for fields in [
            item(0x101, BINDING, ME, FRESH - 7200),
            item(0x101, BINDING, 9, FRESH),
            item(0x1, BINDING, ME, FRESH),
        ] {
            let (lines, _) = asked(fields);
            assert!(!lines.is_empty() && !trade_line(&lines), "{lines:?}");
        }
    }
}
