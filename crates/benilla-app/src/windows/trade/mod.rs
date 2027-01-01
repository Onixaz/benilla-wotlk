//! The trade window: [`net`] folds the two status packets into [`TradeSession`], the network
//! cells (`0xca0b68`-`0xca0ff8`), and makes the window's own writes and signals (`0xbfa400`-`0xbfa684`,
//! the VM's) at each packet's step; the verbs read both at the call and send inside it
//! ([`run_request`]), and [`answer_trade_request_ladder`] answers an incoming request inside the status
//! packet's dispatch.

use benilla_protocol::messages::{TradeItem, TradeStatusExtended, TRADE_SLOT_COUNT};
#[cfg(test)]
use benilla_ui::script::UiScript;
use bevy::prelude::*;

use benilla_ui::script::{TradeCells, TradeItemSend, TradeRequest, TradeTargetItem};

use crate::units::names::NameCache;
use crate::windows::action::signals::SignalSink;
use crate::windows::session::NpcSession;
use benilla_session::net::{ClientCommand, GuidIndex, NetCommands, ObjectStore};

mod net;
pub(crate) use net::name_callback;

/// One side's window as the wire left it (`0xca0b80`, `0xca0b74`, `0xca0ff0`): slots 0-5 change
/// hands, slot 6 is the non-traded enchant slot.
#[derive(Default)]
struct TradeOffer {
    slots: [Option<TradeItem>; TRADE_SLOT_COUNT],
    gold: u32,
    /// The spell on this side's enchant slot, 0 for none.
    enchant_spell_id: u32,
}

/// The trade's network cells, which [`net`] fills and the verbs read at the call.
#[derive(Resource, Default)]
pub(crate) struct TradeSession {
    /// The pending trade's guid (`0xca0fe8`): written by our initiate (`0x703da7`) and by an incoming `BEGIN_TRADE` with no initiate latched (`0x704507`), cleared by the status handler's tail (`0x70462e`) and with the session (`0x7048ea`), by nothing else.
    pending: Option<u64>,
    /// The window's partner (`0xbfa658`), taken from [`Self::pending`] at `OPEN_WINDOW` (`0x5874c4` -> `0x5874cb`) and zeroed at each close.
    partner: Option<u64>,
    /// Each of our offered items' guid, 0 for none (`0xbfa620`, written at `0x587391` and `0x586a4e`): zeroed by an open and by the world entry, never by a close.
    our_items: [u64; TRADE_SLOT_COUNT],
    /// Our `CMSG_INITIATE_TRADE` is live: the initiate latch (`0xca0fe0`), set only as it goes out
    /// (`0x703dac`) and cleared by the status handler's tail (`0x704628`), which codes 1, 2, 4, 7, 9,
    /// 22 and 23 skip, so it survives `OPEN_WINDOW` for the life of a trade we opened.
    initiated: bool,
    /// Our initiate asked the open to take what the cursor holds (`0xca0fe4`, written at `0x703d90`).
    use_cursor: bool,
    /// `OPEN_WINDOW` arrived; `partner` is set before it.
    open: bool,
    /// `OPEN_WINDOW`'s trade id `[0xca0b68]`, which every snapshot must carry.
    trade_id: u32,
    /// Our own offer changes sent this trade, from 1 at the open `[0xca0b7c]`.
    own_state: u32,
    /// The partner offer's state from its last snapshot `[0xca0b70]`, echoed by our accept.
    their_state: u32,
    our: TradeOffer,
    their: TradeOffer,
    /// The own-window slots the server's last snapshot filled (`0xca0b80`), which a snapshot missing one denies (`0x704810`, `0x704873`).
    own_mirror: [bool; TRADE_SLOT_COUNT],
    /// When the next `CMSG_INITIATE_TRADE` may go out (`0xca0ff8`), on the frame clock in ms; 0 before the first.
    next_request_ms: u32,
}

/// What a snapshot did to the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OfferUpdate {
    Applied,
    /// An own snapshot older than our last sent change, dropped (`0x7046d7`).
    Stale,
    /// Not the open trade's id: the reference sends `CMSG_CANCEL_TRADE` (`0x7046b6`).
    OtherTrade,
}

impl TradeSession {
    /// Our `CMSG_INITIATE_TRADE` went out (`0x703cf0`): the cursor flag, the pending guid and the latch, nothing else (`0x703d90`, `0x703da7`, `0x703dac`).
    pub(crate) fn initiate(&mut self, target: u64, use_cursor: bool) {
        self.use_cursor = use_cursor;
        self.pending = Some(target);
        self.initiated = true;
    }

    /// The pending trade's guid cell is set (`0xca0fe8`, read at `0x703cf3`).
    fn target_set(&self) -> bool {
        self.pending.is_some()
    }

    /// The open window's partner guid (`0xbfa658`), `None` with no trade window open.
    pub(crate) fn partner(&self) -> Option<u64> {
        self.partner
    }

    /// An incoming `BEGIN_TRADE` under our own initiate's latch is answered busy and its initiator not stored (`0x7044ef`, `0x7044f7`); the window's leg then returns (`0x5873fe`).
    pub(crate) fn answers_busy(&self) -> bool {
        self.initiated
    }

    /// The initiate's one-second gate (`0x703d14`-`0x703d2a`): closed while the frame clock is behind the stamp, as a signed difference; a pass stamps a second ahead (`0x703d30`, `0x703d3d`).
    fn request_gate(&mut self, now_ms: u32) -> bool {
        if self.next_request_ms != 0 && (now_ms.wrapping_sub(self.next_request_ms) as i32) < 0 {
            return false;
        }
        self.next_request_ms = now_ms.wrapping_add(1000);
        true
    }

    /// `BEGIN_TRADE` with no initiate latched: the initiator becomes the pending guid (`0x704507`), which the ladder's answer leaves for the status handler's tail.
    pub(crate) fn request(&mut self, initiator: u64) {
        self.pending = Some(initiator);
    }

    /// The open's cursor test (`0x703c30`): our own initiate stands and it asked for the cursor.
    pub(crate) fn opens_with_cursor(&self) -> bool {
        self.initiated && self.use_cursor
    }

    /// `OPEN_WINDOW` (`0x704517`): both offers and the stored own slots empty (`0x704536`), both states 1, the trade id kept; the partner setter follows in the window with the pending guid (`0x5874c4`, `0x5874cb`), whose open zeroes our offered items (`0x587233`-`0x58727a`) and whose close on a zero guid zeroes the partner alone (`0x5870ad` not taken, `0x587102`). Whether the window opened.
    pub(crate) fn open_window(&mut self, trade_id: u32) -> bool {
        self.partner = self.pending.filter(|guid| *guid != 0);
        self.open = self.partner.is_some();
        self.trade_id = trade_id;
        self.own_state = 1;
        self.their_state = 1;
        self.our = TradeOffer::default();
        self.their = TradeOffer::default();
        self.own_mirror = [false; TRADE_SLOT_COUNT];
        if self.open {
            self.our_items = [0; TRADE_SLOT_COUNT];
        }
        self.open
    }

    /// `SMSG_TRADE_STATUS_EXTENDED` as `0x704680` takes it: another trade's snapshot is answered
    /// with a cancel, an own snapshot behind our sent changes is dropped, and otherwise the side's
    /// offer is replaced whole; the window's offer update follows (`0x7048b2`).
    pub(crate) fn set_offer(&mut self, ext: &TradeStatusExtended) -> OfferUpdate {
        if ext.trade_id != self.trade_id {
            return OfferUpdate::OtherTrade;
        }
        if !ext.their_window && ext.state_index < self.own_state {
            return OfferUpdate::Stale;
        }
        let side = if ext.their_window {
            self.their_state = ext.side_state;
            &mut self.their
        } else {
            &mut self.our
        };
        side.slots = ext.slots;
        side.gold = ext.gold;
        side.enchant_spell_id = ext.enchant_spell_id;
        OfferUpdate::Applied
    }

    /// One own change went out (`CMSG_SET_TRADE_ITEM`, `_CLEAR_TRADE_ITEM`, `_SET_TRADE_GOLD`),
    /// each of which counts `[0xca0b7c]` up (`0x70415f`, `0x7041dc`, `0x70444f`).
    pub(crate) fn own_change_sent(&mut self) {
        self.own_state += 1;
    }

    /// The permanent enchant on the partner's item in the not-traded slot; `None` with no item.
    pub(crate) fn their_enchant_slot(&self) -> Option<u32> {
        self.their.slots[6].as_ref().map(|i| i.perm_enchant)
    }

    /// Whether our offer holds the item `guid` (`0x5864d0`, the guid compare at `0x5864f6`-`0x586502`): never with no partner (`0x5864d3`-`0x5864de`). Deviation: a zero guid answers no, where the reference's walk would match an empty slot.
    pub(crate) fn offers(&self, guid: u64) -> bool {
        guid != 0 && self.partner.is_some() && self.our_items.contains(&guid)
    }

    /// The 1-based trade slot holding the item `guid`, as the stack watch's refresh walks the seven guids (`0x5863d2`-`0x5863ee`, the compare at `0x5863d9` and `0x5863e4`): none for a zero guid (`0x5863cd`), and no partner test, so a closed trade's offer still answers wherever the item now sits.
    fn offered_slot(&self, guid: u64) -> Option<i64> {
        if guid == 0 {
            return None;
        }
        self.our_items
            .iter()
            .position(|&g| g == guid)
            .map(|i| i as i64 + 1)
    }

    /// The partner offer state our `CMSG_ACCEPT_TRADE` carries (`0xca0b70`, read at `0x703f80`).
    pub(crate) fn their_state(&self) -> u32 {
        self.their_state
    }

    /// Our item `guid` went out to trade slot `id_1based` (`0x7040b0`; the slot's guid written at `0x587391`, `0x586a4e`).
    pub(crate) fn offer_item(&mut self, id_1based: u32, guid: u64) {
        if let Some(source) = id_1based
            .checked_sub(1)
            .and_then(|i| self.our_items.get_mut(i as usize))
        {
            *source = guid;
        }
    }

    /// Our trade slot `id_1based` was cleared (`0x7041a0`).
    pub(crate) fn clear_own_item(&mut self, id_1based: u32) {
        if let Some(source) = id_1based
            .checked_sub(1)
            .and_then(|i| self.our_items.get_mut(i as usize))
        {
            *source = 0;
        }
    }

    /// Our offered coins, as each money send writes them (`0x70445d`).
    pub(crate) fn set_own_gold(&mut self, copper: u32) {
        self.our.gold = copper;
    }

    /// The cells the verbs read at the call: the partner's coins (`0xca0b78`) and each window's enchant spell (`0xca0ff0`).
    pub(crate) fn cells(&self) -> TradeCells {
        TradeCells {
            target_gold: self.their.gold,
            enchant_spells: [self.our.enchant_spell_id, self.their.enchant_spell_id],
        }
    }

    /// The partner's window as the window's offer update copies it (`0x586dc0` over `0xca0db0`).
    pub(crate) fn their_items(&self) -> [TradeTargetItem; TRADE_SLOT_COUNT] {
        self.their.slots.map(|slot| {
            slot.map_or_else(TradeTargetItem::default, |it| TradeTargetItem {
                item_id: it.entry,
                count: it.count,
                enchant: it.perm_enchant,
                gems: it.socket_enchants,
                creator: it.creator,
                wrapped: it.wrapped,
                gift_creator: it.gift_creator,
                charges: it.charges,
                suffix_factor: it.suffix_factor,
                random_property: it.random_prop_id as i32,
                lock_id: it.lock_id,
                max_durability: it.max_durability,
                durability: it.durability,
            })
        })
    }

    /// An applied own-window snapshot's denials (`0x704810`, `0x704873`): each slot the last one filled and this one leaves empty, as the mirror moves to this one.
    #[cfg(test)]
    pub(crate) fn mirror_own(&mut self, ext: &TradeStatusExtended) -> Vec<u8> {
        (0..TRADE_SLOT_COUNT)
            .filter(|&i| self.mirror_own_slot(i, ext.slots[i].is_some()))
            .map(|i| i as u8)
            .collect()
    }

    /// One slot of an applied own-window snapshot, at its turn in the walk (`0x704860`): whether it is denied, one the last snapshot filled and this one leaves empty (`0x704873`), as the mirror moves to this one.
    pub(crate) fn mirror_own_slot(&mut self, i: usize, filled: bool) -> bool {
        let denied = self.own_mirror[i] && !filled;
        if denied {
            self.our_items[i] = 0;
        }
        self.own_mirror[i] = filled;
        denied
    }

    /// The name a `%s` status line carries, or `None` when the reference prints nothing: cases 0, 5
    /// and 14 read the guid cell under the latch, both of which `InitiateTrade` sets, while the
    /// `BEGIN_TRADE` arm fills only the cell. So a refuser stays silent when the server echoes
    /// `IGNORE_YOU` to both sides. The live-object guard is [`unit_name_line`]'s caller's.
    pub(crate) fn line_names(&self) -> Option<u64> {
        self.initiated.then_some(self.pending).flatten()
    }

    /// The window's close as each closer writes it (`0x587102`, `0x5879b0`, `0x58811f`): the partner zeroes and nothing else, so our offered items stand until the next open (`0x587233`) or the world entry (`0x5860a0`), and the trade id, both states and the enchant spells until the next `OPEN_WINDOW` (`0x704517`).
    pub(crate) fn close_window(&mut self) {
        self.partner = None;
        self.open = false;
    }

    /// The packet arm of codes 3 and 13 (`0x704584`) and of 8 and 12 (`0x7045d3`): both offers' stored slots empty in one clear (`0x704594`, `0x7045e3`) and both offers' coins zero; the trade id, the states and the enchant spells stand.
    pub(crate) fn empty_offers(&mut self) {
        self.our.slots = [None; TRADE_SLOT_COUNT];
        self.their.slots = [None; TRADE_SLOT_COUNT];
        self.own_mirror = [false; TRADE_SLOT_COUNT];
        self.our.gold = 0;
        self.their.gold = 0;
    }

    /// The world entry zeroes our offered items with the window's other cells (`0x5860a0`).
    pub(crate) fn enter_world(&mut self) {
        self.partner = None;
        self.open = false;
        self.our_items = [0; TRADE_SLOT_COUNT];
    }

    /// The status handler's tail (`0x704628`, `0x70462e`): clear the initiate latch and the pending
    /// guid, on every code but 1, 2, 4, 7, 9, 22 and 23, after the arm has read them. It never
    /// touches the window or its partner.
    pub(crate) fn clear_pending(&mut self) {
        self.initiated = false;
        self.pending = None;
    }

    /// `ONLY_CONJURED` and `NOT_ELIGIBLE` (cases 22 and 23, `0x587727`/`0x587742` → `0x586410`):
    /// empty the offending slot of our offer, or the gold for `0xff` (`0x7045eb`); the window's
    /// deny raises the repaint events. Deviation: an
    /// out-of-range slot is dropped, where the reference indexes its 7-slot mirror unchecked,
    /// because an out-of-bounds write is not a behaviour to reproduce.
    pub(crate) fn bounce_own_offer(&mut self, slot: u8) {
        const MONEY: u8 = 0xff;
        if slot == MONEY {
            self.our.gold = 0;
        } else if let Some(cell) = self.our.slots.get_mut(usize::from(slot)) {
            *cell = None;
            self.our_items[usize::from(slot)] = 0;
        }
    }

    /// Disconnect, as the next game init and world entry leave the cells: the latch, the cursor flag and the pending guid zero (`0x7048de`-`0x7048f0`), the window's partner and our offered items with them (`0x5860a0`), the owed lines dropped; the trade id, the states, the stored slots and the coins are written by no init and stand.
    pub(crate) fn clear_session(&mut self) {
        self.clear_pending();
        self.use_cursor = false;
        self.enter_world();
    }

    #[cfg(test)]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    // ── Test accessors, for `net`'s tests ──

    /// An incoming request as the packet leaves it, the ladder's answer only sending.
    #[cfg(test)]
    pub(crate) fn begin(&mut self, initiator: u64) {
        self.request(initiator);
    }

    /// Our first trade slot holding the item `guid`.
    #[cfg(test)]
    pub(crate) fn offer_item_for_test(&mut self, guid: u64) {
        self.our_items[0] = guid;
    }

    /// Our own offer as `(gold, which slots hold an item)`.
    #[cfg(test)]
    pub(crate) fn own_offer_for_test(&self) -> (u32, [bool; TRADE_SLOT_COUNT]) {
        (self.our.gold, self.our_items.map(|g| g != 0))
    }
}

/// The `"npc"` portrait points at the partner only while the window is open.
impl NpcSession for TradeSession {
    fn npc(&self) -> Option<u64> {
        self.open.then_some(self.partner).flatten()
    }

    fn close(&mut self) {
        self.close_window();
    }
}

/// The interaction close's trade leg (`0x512ea4`): the partner setter with none, its target already zeroed, so its clear finds none (`0x5870f7`): the enchanting item unlocks, the partner zeroes and `TRADE_CLOSED` fires (`0x58710e`); then `CMSG_CANCEL_TRADE` goes out (`0x587116` -> `0x704040`).
pub(crate) fn close_by_interaction(world: &mut World) {
    if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
        ui.write(|script| script.close_trade_partner(false));
        ui.write(benilla_ui::script::UiScript::trade_partner_closed);
    }
    if let Some(mut trade) = world.get_resource_mut::<TradeSession>() {
        trade.close_window();
    }
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(ClientCommand::CancelTrade);
    }
}

/// The world leave's trade part (`0x528d05` -> `0x5880c0`): the offer's items unlock, an open window releases the enchanting item, drops the interact target and closes with `TRADE_CLOSED`, and the cancel goes out twice.
pub(crate) fn leave_world(world: &mut World) {
    use crate::windows::session::NpcSession;
    let partner = world
        .get_resource::<TradeSession>()
        .and_then(|trade| trade.npc());
    if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
        ui.write(benilla_ui::script::UiScript::unlock_trade_items);
        if let Some(partner) = partner {
            ui.write(|script| script.close_trade_partner(false));
            ui.world(move |w| crate::windows::session::clear_interact_target(w, partner));
            ui.write(benilla_ui::script::UiScript::trade_partner_closed);
        }
    }
    if let Some(mut trade) = world.get_resource_mut::<TradeSession>() {
        trade.close_window();
    }
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(ClientCommand::CancelTrade);
        let _ = net.0.send(ClientCommand::CancelTrade);
    }
}

/// The UI world entry's trade part (`0x5281ef` -> `0x5860a0`): the window's state zeroes.
pub(crate) fn enter_world(world: &mut World) {
    if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
        ui.write(benilla_ui::script::UiScript::enter_trade_world);
    }
    if let Some(mut trade) = world.get_resource_mut::<TradeSession>() {
        trade.enter_world();
    }
}

/// Stack-count watch trade-window refresh (`0x7077f6` -> `0x5863c0`): if the guid `item_guid` is in
/// one of our seven trade slots (`0x5863d9`, `0x5863e4`), fires `TRADE_PLAYER_ITEM_CHANGED` with that 1-based slot, wherever the item sits.
pub(crate) fn update_player_item(world: &mut World, item_guid: u64) {
    let slot = world
        .get_resource::<TradeSession>()
        .and_then(|trade| trade.offered_slot(item_guid));
    if let (Some(slot), Some(mut ui)) = (
        slot,
        world.get_resource_mut::<crate::ui_host::script::live::UiEvents>(),
    ) {
        ui.fire(
            "TRADE_PLAYER_ITEM_CHANGED",
            vec![benilla_ui::script::ScriptValue::Int(slot)],
        );
    }
}

/// A line whose `%s` is a unit's name as its live object reads it (`0x72a000`, follow on): walks
/// aura 279 to the creator (out of view by guid, `0x72a18a` -> `0x74d750`, with the by-guid
/// name's text for one it cannot name), else reads the name cache (asked on a miss) and meanwhile
/// the unit name's text for a unit it cannot name (`0x72a24d`-`0x72a267`), so the line shows at
/// its step.
#[allow(clippy::too_many_arguments)]
pub(crate) fn unit_name_line(
    key: &'static str,
    who: u64,
    index: Option<&GuidIndex>,
    stores: &Query<&ObjectStore>,
    auras: &Query<&crate::units::unit_auras::UnitAuras>,
    spells: Option<&crate::windows::action::Spells>,
    names: Option<&NameCache>,
    go_templates: Option<&crate::game_world::go_templates::GameObjectTemplates>,
    commands: &NetCommands,
) -> benilla_ui::frames::action::errors::UiError {
    use crate::units::nameplates::UnitName;
    use benilla_ui::frames::action::errors::{FillArg, UiError};
    let name = names.map_or(UnitName::Own(None), |n| {
        crate::units::nameplates::resolve_unit_name(
            who,
            true,
            |g| {
                index
                    .and_then(|i| i.0.get(&g))
                    .and_then(|&e| stores.get(e).ok())
            },
            |g| {
                index
                    .and_then(|i| i.0.get(&g))
                    .and_then(|&e| auras.get(e).ok())
            },
            |id| {
                spells
                    .and_then(|s| s.catalog.get(id))
                    .map(|d| d.effect_apply_aura)
            },
            n,
            go_templates,
            commands,
        )
    });
    match name {
        UnitName::Own(Some(name)) => UiError::s(key, name),
        UnitName::Own(None) => UiError::args(key, vec![FillArg::UnknownBeing]),
        UnitName::ByGuid(who) => match who.text_or_none() {
            Some(name) => UiError::s(key, name),
            None => UiError::args(key, vec![FillArg::UnknownObject]),
        },
    }
}

/// `ITEM_FIELD_FLAGS`' trade-window bit (`0x708b66`).
const ITEM_FLAG_BOP_TRADEABLE: u32 = 0x100;

/// The template bit the binding-enchant test returns on (`0x7073f7`).
const ITEM_FLAG_PETITION: u32 = 0x2000;

/// The offer gates' reads off an item's fields, its template and, for a bag, the objects it holds (`0x708520`, `0x708b40`, `0x7073e0`, `0x587b2c`, `0x5125b0`, `0x707c60`).
pub(crate) fn item_facts(
    fields: &benilla_protocol::ObjectFields,
    template: Option<&benilla_protocol::messages::ItemInfo>,
    me: Option<u64>,
    enchants: Option<&crate::items::Enchants>,
    spells: Option<&crate::windows::action::Spells>,
    held: &dyn Fn(u64) -> bool,
) -> benilla_ui::script::TradeItemFacts {
    let flags = fields.item_flags().unwrap_or(0);
    let enchant_ids =
        || (0..12u8).filter_map(|slot| crate::items::live_enchant(fields, slot, enchants));
    let soulbound_enchant = template.is_none_or(|t| t.flags & ITEM_FLAG_PETITION == 0)
        && enchant_ids().any(|id| crate::items::binds(id, enchants));
    // The bag's own count is of slots holding an item object (`0x5125b0`).
    let bag_items = fields.is_container().then(|| {
        let slots = fields.container_num_slots().unwrap_or(0).min(36) as u8;
        (0..slots)
            .filter(|&i| fields.container_slot(i).is_some_and(|g| g != 0 && held(g)))
            .count() as u32
    });
    // A template use spell with one of the four effects, else any enchant casting a use spell (`0x707cf0`, `0x707d60`).
    let enchant_effect = |spell: u32| {
        spells
            .and_then(|s| s.catalog.get(spell))
            .is_some_and(|def| def.effects.iter().any(|e| matches!(e, 53 | 54 | 156 | 33)))
    };
    let enchants_on_use = template.is_some_and(|t| {
        t.spells
            .iter()
            .any(|s| s.spell_id != 0 && s.trigger == 0 && enchant_effect(s.spell_id))
    }) || enchant_ids()
        .any(|id| enchants.is_some_and(|c| c.0.use_spell(id) != 0));
    benilla_ui::script::TradeItemFacts {
        bound: flags & 1 != 0 || soulbound_enchant,
        trade_stamp: (flags & ITEM_FLAG_BOP_TRADEABLE != 0 && fields.item_owner() == me)
            .then(|| fields.item_create_played_time().unwrap_or(0)),
        soulbound_enchant,
        quest_bound: template.is_some_and(|t| t.bonding == 4),
        bag_items,
        enchants_on_use,
    }
}

pub(crate) struct UiTradePlugin;

/// Mirrors the `blockTrades` CVar into [`BlockTrades`].
pub(crate) fn on_cvar(ev: On<crate::host::cvars::CvarChanged>, mut block: ResMut<BlockTrades>) {
    if ev.is("blockTrades") {
        block.0 = ev.flag();
    }
}

/// `ItemLimitCategory.dbc`, which names a limit-category close; empty without client data.
#[derive(Resource, Default)]
pub(crate) struct ItemLimitCategories(pub(crate) benilla_formats::ItemLimitCategoryCatalog);

fn load_item_limit_categories(
    mut commands: Commands,
    assets: Option<Res<benilla_assets::WorldAssets>>,
) {
    use benilla_assets::LockRecover;
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_item_limit_categories(&mut chain)
    };
    match loaded {
        Ok(catalog) => commands.insert_resource(ItemLimitCategories(catalog)),
        Err(e) => warn!("ui_trade: ItemLimitCategory.dbc failed — no limit line names one: {e:#}"),
    }
}

impl Plugin for UiTradePlugin {
    fn build(&self, app: &mut App) {
        app.add_observer(on_cvar);
        net::register(app);
        app.init_resource::<TradeSession>()
            .init_resource::<BlockTrades>()
            .init_resource::<ItemLimitCategories>()
            .add_systems(
                Startup,
                load_item_limit_categories.after(benilla_assets::AssetSet::Open),
            );
    }
}

/// The `blockTrades` CVar (`0x51daec`), the Controls panel's Block Trades checkbox.
/// A resource, not a [`TradeSession`] field, because a disconnect clears the session; read only
/// by [`answer_trade_request_ladder`]'s last refusal.
#[derive(Resource, Default)]
pub(crate) struct BlockTrades(pub(crate) bool);

/// The object lookup of `(guid, TYPEMASK_PLAYER)`: the guid's live object, `None` when it is not a
/// streamed player. Asked by the ladder's leg 3 and by the `%s` lines' second guard.
fn streamed_player<'a>(
    index: &GuidIndex,
    stores: &'a Query<&ObjectStore>,
    guid: u64,
) -> Option<&'a ObjectStore> {
    if !benilla_protocol::guid::is_player(guid) {
        return None;
    }
    index.0.get(&guid).and_then(|e| stores.get(*e).ok())
}

/// Answer `initiator`'s trade request with the reference's ladder (`0x5873f9`), whose latched leg the
/// packet arm answered (`0x7044f7`); only the Block Trades leg prints, so the order is behaviour. No leg signals
/// `TRADE_REQUEST`, so the stock `TRADE` popup never shows and a request that passes opens the
/// window unasked.
pub(crate) fn answer_trade_request_ladder(
    In(initiator): In<u64>,
    trade: Res<TradeSession>,
    commands: Res<NetCommands>,
    names: Res<NameCache>,
    mut signals: crate::windows::action::signals::QueuedSignals,
    social: Res<crate::windows::social::SocialState>,
    cinematic: Res<crate::game_world::cinematic::Cinematic>,
    control: Res<benilla_session::net::ControlFlag>,
    auction: Res<crate::windows::auction::AuctionOpen>,
    block_trades: Res<BlockTrades>,
    index: Res<GuidIndex>,
    stores: Query<&ObjectStore>,
    auras: Query<&crate::units::unit_auras::UnitAuras>,
    (spells, go_templates): (
        Option<Res<crate::windows::action::Spells>>,
        Option<Res<crate::game_world::go_templates::GameObjectTemplates>>,
    ),
) {
    // Under our own initiate's latch the window's leg returns at once (`0x5873f9` -> `0x703c20`).
    if trade.answers_busy() {
        return;
    }

    // The ignore list first (`0x587415`): `CMSG_IGNORE_TRADE` (`0x58741e`), read by the initiator as "is ignoring you".
    if social.is_ignored(initiator) {
        info!(target: "trade", "BEGIN_TRADE from an ignored {initiator:#x}; sending CMSG_IGNORE_TRADE");
        let _ = commands.0.send(ClientCommand::IgnoreTrade);
        return;
    }

    // An initiator who is no held player gets no reply (`0x58743b`, `0x587447`).
    let initiator_store = streamed_player(&index, &stores, initiator);
    if initiator_store.is_none() {
        info!(target: "trade", "BEGIN_TRADE from {initiator:#x} dropped without a reply: no held player");
        return;
    }

    // Four silent busies, in this order: the initiator dead or a ghost (its `+0x128`, `0x6dac10`:
    // health 0 or `PLAYER_FLAGS` `0x10`, not feign death); a cinematic in progress (`0xbd07fc`);
    // our client control lost (`0xbcfb8c` zero); an auction house open (`0xc0f3e8`, the auctioneer).
    let dead_or_ghost = initiator_store.is_some_and(|s| s.0.is_dead_or_ghost());
    if dead_or_ghost || cinematic.in_progress() || !control.0 || auction.auctioneer.is_some() {
        info!(target: "trade", "BEGIN_TRADE from {initiator:#x} refused silently; sending CMSG_BUSY_TRADE");
        let _ = commands.0.send(ClientCommand::BusyTrade);
        return;
    }

    // Block Trades (`0x587485`), the one leg that names the initiator: the busy goes out (`0x58748b`),
    // then the line with the live unit's name, `UNKNOWNOBJECT` while uncached (`0x587496`).
    if block_trades.0 {
        info!(target: "trade", "BEGIN_TRADE from {initiator:#x} refused by BlockTrades; sending CMSG_BUSY_TRADE");
        let _ = commands.0.send(ClientCommand::BusyTrade);
        // One error raise of `(0xca, name)` (`0x5874a1`); catalog row `0xca` makes it a chat line.
        signals.line(unit_name_line(
            "ERR_TRADE_BLOCKED_S",
            initiator,
            Some(&index),
            &stores,
            &auras,
            spells.as_deref(),
            Some(&names),
            go_templates.as_deref(),
            &commands,
        ));
        return;
    }

    // Nothing refuses it: accept, the bottom of the ladder.
    info!(target: "trade", "BEGIN_TRADE from {initiator:#x} accepted; sending CMSG_BEGIN_TRADE");
    let _ = commands.0.send(ClientCommand::BeginTrade);
}

/// One trade verb's step inside its call: `InitiateTrade`'s gates and request, or a send with the network cells it moves, whatever the window's state.
pub(crate) fn run_request(world: &mut World, request: TradeRequest) {
    let Some(net) = world
        .get_resource::<NetCommands>()
        .map(|n| NetCommands(n.0.clone()))
    else {
        return;
    };
    if let TradeRequest::Initiate(target) = request {
        initiate_trade(world, target, &net);
        return;
    }
    let mut trade = world.get_resource_or_init::<TradeSession>();
    match request {
        TradeRequest::Initiate(_) => {}
        // The accept carries the partner offer's state (`0x703f50`); the drop is bare (`0x703fd0`).
        TradeRequest::Accept(true) => {
            info!(target: "trade", "accept; sending CMSG_ACCEPT_TRADE");
            let _ = net.0.send(ClientCommand::AcceptTrade {
                their_state: trade.their_state(),
            });
        }
        TradeRequest::Accept(false) => {
            info!(target: "trade", "unaccept; sending CMSG_UNACCEPT_TRADE");
            let _ = net.0.send(ClientCommand::UnacceptTrade);
        }
        // `CMSG_SET_TRADE_GOLD` (`0x704463`, `0x7042d8`, `0x704382`), counted (`0x70444f`); the server sends it to the partner only, so our own gold is set here (`0x70445d`).
        TradeRequest::Gold(copper) => {
            trade.set_own_gold(copper);
            info!(target: "trade", "set gold: {copper} copper; sending CMSG_SET_TRADE_GOLD");
            let _ = net.0.send(ClientCommand::SetTradeGold { copper });
            trade.own_change_sent();
        }
        // A placement (`0x7040b0`): the UI id is 1-based, the wire slot 0-based, and the cursor's bag and slot map to the wire position; counted (`0x70415f`).
        TradeRequest::Item(TradeItemSend::Set {
            id,
            bag,
            slot,
            guid,
        }) => {
            let Some((wire_bag, wire_slot)) = benilla_ui::frames::items::wire_pos(bag, slot) else {
                info!(target: "trade", "set item: slot {id} <- bag {bag}/{slot} has no wire position — dropped");
                return;
            };
            let Some(trade_slot) = id.checked_sub(1).and_then(|n| u8::try_from(n).ok()) else {
                return;
            };
            trade.offer_item(id, guid);
            info!(target: "trade", "set item: slot {id} <- bag {bag}/{slot} (wire {wire_bag}/{wire_slot}); sending CMSG_SET_TRADE_ITEM");
            let _ = net.0.send(ClientCommand::SetTradeItem {
                trade_slot,
                bag: wire_bag,
                slot: wire_slot,
            });
            trade.own_change_sent();
        }
        // A clear (`0x7041a0`), counted (`0x7041dc`).
        TradeRequest::Item(TradeItemSend::Clear { id }) => {
            let Some(trade_slot) = id.checked_sub(1).and_then(|n| u8::try_from(n).ok()) else {
                return;
            };
            trade.clear_own_item(id);
            info!(target: "trade", "clear item: slot {id}; sending CMSG_CLEAR_TRADE_ITEM");
            let _ = net.0.send(ClientCommand::ClearTradeItem { trade_slot });
            trade.own_change_sent();
        }
        // The cancel goes out whatever the window's state (`0x5879c4` -> `0x704040`); the verb cleared the interact target in its call (`0x5879a5`).
        TradeRequest::Close => {
            info!(target: "trade", "close; sending CMSG_CANCEL_TRADE");
            let _ = net.0.send(ClientCommand::CancelTrade);
            trade.close_window();
        }
        // The `TRADE` popup's verbs: an empty packet and no local teardown (`0x703e00`, `0x704040`); the status reply drives the window.
        TradeRequest::Begin => {
            info!(target: "trade", "begin; sending CMSG_BEGIN_TRADE");
            let _ = net.0.send(ClientCommand::BeginTrade);
        }
        TradeRequest::Cancel => {
            info!(target: "trade", "cancel; sending CMSG_CANCEL_TRADE");
            let _ = net.0.send(ClientCommand::CancelTrade);
        }
    }
}

/// The frame clock in ms (`[0xcd76ac]`), as the initiate's gate reads it.
fn frame_ms(world: &World) -> u32 {
    world
        .get_resource::<Time<Real>>()
        .map_or(0, |t| t.elapsed().as_millis() as u32)
}

/// `InitiateTrade`'s body past its token (`0x522638`-`0x5226e5`), then the request (`0x703cf0`).
fn initiate_trade(world: &mut World, target: u64, net: &NetCommands) {
    use crate::windows::action::show_in_turn;
    use benilla_ui::frames::action::errors::UiError;
    // Our player by the active player's guid, and the target as a held player (`0x52264b`, `0x522660`): either missing answers nothing (`0x52266d`, `0x522671`).
    let Some(me) = world
        .get_resource::<benilla_session::net::SelfGuid>()
        .and_then(|g| g.0)
    else {
        return;
    };
    fn store_of(world: &World, guid: u64) -> Option<&ObjectStore> {
        let entity = *world.get_resource::<GuidIndex>()?.0.get(&guid)?;
        world.get::<ObjectStore>(entity)
    }
    let (no_reputations, no_group) = Default::default();
    let reputations = world.get_resource::<benilla_session::net::Reputations>();
    let group = world.get_resource::<crate::windows::party::GroupState>();
    let refusal = {
        let Some(own) = store_of(world, me) else {
            return;
        };
        let Some(theirs) = benilla_protocol::guid::is_player(target)
            .then(|| store_of(world, target))
            .flatten()
        else {
            return;
        };
        // Dead or a ghost (`0x52267d`), ourselves (`0x52269e`), then the cooperation test, which ends on the attack test's refusal (`0x5226c2`, `0x729bb5`).
        if own.0.is_dead_or_ghost() {
            Some("ERR_PLAYER_DEAD")
        } else if target == me {
            Some("ERR_TRADE_SELF")
        } else if !crate::target::ring::cooperates_with_player(
            world.get_resource::<crate::target::ring::Factions>(),
            reputations.unwrap_or(&no_reputations),
            group.unwrap_or(&no_group),
            Some(theirs),
            Some(own),
            true,
        ) {
            Some("ERR_PLAYER_WRONG_FACTION")
        } else {
            None
        }
    };
    if let Some(key) = refusal {
        info!(target: "trade", "initiate at {target:#x} refused: {key}");
        let mut ui = world.get_resource_or_init::<crate::ui_host::script::live::UiEvents>();
        show_in_turn(&mut ui, "ui_trade", UiError::key(key));
        return;
    }
    send_initiate_trade_with_net(world, target, false, net);
}

/// The trade initiate (`0x703cf0`): refuses with `ERR_ALREADY_TRADING` (`0xd3`) while a request
/// is pending (`0x703cf3`, `0x703d03`), rate-limits to one a second (`0x703d14`-`0x703d3d`),
/// latches `use_cursor` (`0x703d90`) and sends `CMSG_INITIATE_TRADE` (`0x703d78`).
pub(crate) fn send_initiate_trade(world: &mut World, target: u64, use_cursor: bool) {
    let Some(net) = world
        .get_resource::<NetCommands>()
        .map(|n| NetCommands(n.0.clone()))
    else {
        return;
    };
    send_initiate_trade_with_net(world, target, use_cursor, &net);
}

fn send_initiate_trade_with_net(
    world: &mut World,
    target: u64,
    use_cursor: bool,
    net: &NetCommands,
) {
    use crate::windows::action::show_in_turn;
    use benilla_ui::frames::action::errors::UiError;
    let now = frame_ms(world);
    // A trade already pending or open shows its line (`0x703cf3`, `0x703d08`).
    if world.get_resource_or_init::<TradeSession>().target_set() {
        info!(target: "trade", "initiate at {target:#x} refused: ERR_ALREADY_TRADING");
        let mut ui = world.get_resource_or_init::<crate::ui_host::script::live::UiEvents>();
        show_in_turn(&mut ui, "ui_trade", UiError::key("ERR_ALREADY_TRADING"));
        return;
    }
    {
        let mut trade = world.resource_mut::<TradeSession>();
        // Less than a second after the last request: nothing, silently (`0x703d2a`).
        if !trade.request_gate(now) {
            return;
        }
        trade.initiate(target, use_cursor);
    }
    info!(target: "trade", "initiate: {target:#x}; sending CMSG_INITIATE_TRADE");
    let _ = net.0.send(ClientCommand::InitiateTrade { target });
    // The line off the name cache, or owed to the name's callback, which survives the window's close as it hangs off the record (`0x703db6`, `0x703dc5`, `0x703c60`).
    const KEY: &str = "ERR_INITIATE_TRADE_S";
    let name = world
        .get_resource::<NameCache>()
        .and_then(|names| names.resolve(target, net).map(str::to_string));
    if name.is_none() && world.contains_resource::<NameCache>() {
        if let Some(mut waits) = world.get_resource_mut::<crate::units::names::NameWaits>() {
            waits.wait(
                crate::units::names::NameKey::Player(target),
                crate::units::names::NameWait::TradeLine(KEY),
            );
        }
    }
    if let Some(name) = name {
        let mut ui = world.get_resource_or_init::<crate::ui_host::script::live::UiEvents>();
        show_in_turn(&mut ui, "ui_trade", UiError::s(KEY, name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An offered item's guid.
    const ITEM: u64 = 0x45;
    use benilla_protocol::messages::{TradeStatus, TradeStatusExtended};
    use benilla_protocol::SessionEvent;

    fn wire_item(entry: u32) -> TradeItem {
        TradeItem {
            entry,
            display_id: 42,
            count: 3,
            wrapped: false,
            gift_creator: 0,
            perm_enchant: 0,
            socket_enchants: [0; 3],
            creator: 0,
            charges: 0,
            suffix_factor: 0,
            random_prop_id: 0,
            lock_id: 0,
            max_durability: 0,
            durability: 0,
        }
    }

    /// The offer gates' reads (`0x708520`, `0x708b66`, `0x7073e0`, `0x5125b0`): the bound bit or a binding enchant, the trade window's stamp only on our own flagged item, and a bag's count of the item objects it holds.
    #[test]
    fn the_offer_gates_read_the_items_fields() {
        use benilla_protocol::field::*;
        use benilla_protocol::ObjectFields;
        let cat = crate::items::Enchants(
            benilla_formats::EnchantCatalog::from_rows(
                std::collections::HashMap::new(),
                std::collections::HashMap::new(),
                std::collections::HashMap::from([(11, 0x1), (13, 0x0)]),
            ),
            Default::default(),
        );
        let facts = |pairs: &[(u16, u32)]| {
            item_facts(
                &ObjectFields::from_pairs(pairs),
                None,
                Some(0x42),
                Some(&cat),
                None,
                &|guid| guid == 0x4000_0000_0000_0009,
            )
        };
        let plain = facts(&[(FIELD_ITEM_FLAGS, 0)]);
        assert_eq!(plain, Default::default());

        let bound = facts(&[(FIELD_ITEM_FLAGS, 0x1)]);
        assert!(bound.bound && !bound.soulbound_enchant && bound.trade_stamp.is_none());

        let enchanted = facts(&[(FIELD_ITEM_FLAGS, 0), (FIELD_ITEM_ENCHANTMENT_1_1, 11)]);
        assert!(enchanted.bound && enchanted.soulbound_enchant);
        let other = facts(&[(FIELD_ITEM_FLAGS, 0), (FIELD_ITEM_ENCHANTMENT_1_1, 13)]);
        assert!(!other.bound && !other.soulbound_enchant);

        // The stamp needs the flag and our own guid as the owner (`0x708b66`, `0x708b8a`).
        let ours = facts(&[
            (FIELD_ITEM_FLAGS, 0x101),
            (FIELD_ITEM_OWNER, 0x42),
            (FIELD_ITEM_CREATE_PLAYED_TIME, 900),
        ]);
        assert_eq!(ours.trade_stamp, Some(900));
        let theirs = facts(&[(FIELD_ITEM_FLAGS, 0x101), (FIELD_ITEM_OWNER, 0x43)]);
        assert!(theirs.bound && theirs.trade_stamp.is_none());

        // A bag counts the slots whose item object is held.
        let bag = facts(&[
            (FIELD_OBJECT_TYPE, 0x7),
            (FIELD_CONTAINER_NUM_SLOTS, 4),
            (FIELD_CONTAINER_SLOT_1, 0x9),
            (FIELD_CONTAINER_SLOT_1 + 1, 0x4000_0000),
            (FIELD_CONTAINER_SLOT_1 + 2, 0xa),
            (FIELD_CONTAINER_SLOT_1 + 3, 0x4000_0000),
        ]);
        assert_eq!(bag.bag_items, Some(1));
        assert_eq!(plain.bag_items, None);
    }

    /// The open takes the window's partner from the pending guid (`0x5874c4`, `0x5874cb`); the close zeroes the partner alone (`0x587102`).
    #[test]
    fn open_close_state_machine() {
        let mut s = TradeSession::default();
        assert!(!s.is_open());

        s.initiate(0x1234, false);
        assert_eq!((s.pending, s.partner), (Some(0x1234), None));
        assert!(!s.is_open());
        assert_eq!(s.npc(), None);

        s.open_window(0);
        assert!(s.is_open());
        assert_eq!(s.npc(), Some(0x1234), "the open takes the pending guid");

        s.close_window();
        assert!(!s.is_open());
        assert_eq!(s.partner, None);
        assert_eq!(s.npc(), None);
    }

    /// `OPEN_WINDOW` with the pending guid zero is the partner setter's close (`0x5870ad` not taken): no window opens, a standing partner is zeroed (`0x587102`), and the packet's arm still resets the offers and keeps the trade id (`0x704517`).
    #[test]
    fn an_open_with_no_pending_guid_opens_nothing() {
        let mut s = TradeSession::default();
        assert!(!s.open_window(4));
        assert!(!s.is_open());
        assert_eq!((s.partner, s.trade_id, s.own_state), (None, 4, 1));

        // A zero guid stored by a request is the same zero cell (`0x704507`).
        s.request(0);
        assert!(!s.open_window(4));
        assert_eq!(s.npc(), None);

        // The tail cleared the cell under a standing window: the next open closes it.
        s.initiate(0x7, false);
        assert!(s.open_window(4));
        s.clear_pending();
        assert_eq!(s.npc(), Some(0x7));
        assert!(!s.open_window(5));
        assert_eq!((s.npc(), s.partner), (None, None));
    }

    /// With no partner the offered-item test answers no (`0x5864d3`-`0x5864de`), though the zero-guid close leaves our offered items standing (`0x587102` zeroes the partner alone); the next open zeroes them (`0x587233`-`0x58727a`), and every `OPEN_WINDOW` empties the stored own slots the snapshot compare reads (`0x704536`, `0x704802`, `0x70486d`).
    #[test]
    fn an_open_forgets_the_last_trades_own_offer() {
        let mut s = TradeSession::default();
        s.initiate(0x7, false);
        assert!(s.open_window(0));
        s.offer_item(1, ITEM);
        let mut slots = [None; TRADE_SLOT_COUNT];
        slots[0] = Some(wire_item(100));
        let filled = snapshot_of(false, 0, slots);
        assert_eq!(s.set_offer(&filled), OfferUpdate::Applied);
        assert!(s.mirror_own(&filled).is_empty());
        assert!(s.offers(ITEM));

        // The tail cleared the pending guid; the open with none closes.
        s.clear_pending();
        assert!(!s.open_window(0));
        assert!(!s.offers(ITEM), "no partner, nothing offered");
        assert_eq!(s.our_items[0], ITEM, "the close zeroes the partner alone");

        // The next trade's offer starts empty and its first empty own snapshot denies nothing.
        s.initiate(0x8, false);
        assert!(s.open_window(0));
        assert!(!s.offers(ITEM));
        let empty = snapshot_of(false, 0, [None; TRADE_SLOT_COUNT]);
        assert_eq!(s.set_offer(&empty), OfferUpdate::Applied);
        assert!(s.mirror_own(&empty).is_empty());
    }

    /// A close zeroes the partner alone (`0x587102`, `0x5879b0`, `0x58811f`): our offered items stand for the stack watch's walk (`0x5863d2`) while the offered-item test answers no (`0x5864d3`), `AcceptTrade` still carries the partner's state (`0x703f80`), and a snapshot with the kept trade id is applied where another's is cancelled (`0x7046ae`, `0x7046b6`); the world entry zeroes the offered items (`0x5860a0`).
    #[test]
    fn a_close_zeroes_the_partner_and_nothing_else() {
        let mut s = TradeSession::default();
        s.initiate(0x7, false);
        assert!(s.open_window(9));
        s.offer_item(2, ITEM);
        s.own_change_sent();
        let mut theirs = snapshot_of(true, 40, [None; TRADE_SLOT_COUNT]);
        theirs.trade_id = 9;
        theirs.side_state = 4;
        theirs.enchant_spell_id = 77;
        assert_eq!(s.set_offer(&theirs), OfferUpdate::Applied);

        s.close_window();
        assert_eq!((s.partner, s.is_open(), s.npc()), (None, false, None));
        assert!(!s.offers(ITEM), "no partner, nothing offered");
        assert_eq!(s.offered_slot(ITEM), Some(2), "the offered items stand");
        assert_eq!((s.trade_id, s.own_state, s.their_state()), (9, 2, 4));
        assert_eq!(s.cells().enchant_spells, [0, 77]);
        assert_eq!(s.cells().target_gold, 40, "a local close writes no coins");

        assert_eq!(s.set_offer(&theirs), OfferUpdate::Applied);
        theirs.trade_id = 8;
        assert_eq!(s.set_offer(&theirs), OfferUpdate::OtherTrade);

        s.enter_world();
        assert_eq!(s.offered_slot(ITEM), None);
        assert_eq!(s.trade_id, 9, "the network cells are not the window's");

        // The game init writes the latch, the cursor flag and the pending guid alone (`0x7048de`-`0x7048f0`).
        s.initiate(0x7, true);
        s.offer_item(2, ITEM);
        s.clear_session();
        assert!(!s.target_set() && !s.initiated && !s.use_cursor);
        assert_eq!(s.offered_slot(ITEM), None);
        assert_eq!((s.trade_id, s.own_state, s.their_state()), (9, 2, 4));
    }

    /// The pending guid and the latch have four writers (`0x703da7`, `0x704507`, `0x70462e`, `0x7048ea`): a close of the window and the ladder's answer leave them, the status tail clears them with the window still open.
    #[test]
    fn the_pending_guid_outlives_the_close_and_the_answer() {
        let mut s = TradeSession::default();
        s.initiate(0x7, true);
        s.open_window(0);
        s.close_window();
        assert!(s.target_set() && s.initiated && s.opens_with_cursor());
        assert_eq!(s.line_names(), Some(0x7));
        s.clear_pending();
        assert!(!s.target_set() && !s.initiated);

        s.request(0x9);
        assert!(s.target_set());
        s.open_window(0);
        s.clear_pending();
        assert!(!s.target_set(), "the tail clears under an open window");
        assert_eq!(s.npc(), Some(0x9), "and leaves the window's partner");
        s.request(0x9);
        s.clear_session();
        assert!(!s.target_set());
    }

    #[test]
    fn an_incoming_request_is_not_yet_a_trade() {
        let mut s = TradeSession::default();
        s.request(0xABCD);
        assert!(s.target_set());
        assert_eq!(s.partner, None, "an unanswered request has no partner");
        assert!(!s.is_open(), "BEGIN_TRADE does not itself open the window");
        assert_eq!(s.npc(), None);
    }

    /// A request with no latch stores its initiator as the pending guid (`0x704507`), which the open reads for the partner (`0x5874c4`, `0x5874cb`).
    #[test]
    fn an_accepted_request_opens_with_its_initiator() {
        let mut s = TradeSession::default();
        s.request(0xABCD);
        assert!(!s.is_open(), "the window waits for OPEN_WINDOW");
        s.open_window(0);
        assert_eq!(s.npc(), Some(0xABCD));
    }

    /// Under our latch a request is answered busy and not stored (`0x7044ef`, `0x7044f7`); past the tail (`0x70462e`) it is stored (`0x704507`) and touches no window cell.
    #[test]
    fn a_request_leaves_a_live_trade_alone() {
        let mut s = TradeSession::default();
        s.initiate(0x1, false);
        s.open_window(0);

        assert!(s.answers_busy(), "under our latch a request is not stored");
        s.clear_pending();
        s.request(0x2);
        assert_eq!(s.pending, Some(0x2));
        assert_eq!(s.partner, Some(0x1), "the live trade is untouched");
        assert!(s.is_open());
    }

    #[test]
    fn extended_fills_the_right_side() {
        let mut s = TradeSession::default();
        s.begin(0x1);
        s.open_window(0);

        let mut slots = [None; TRADE_SLOT_COUNT];
        slots[0] = Some(wire_item(2589));
        let ext = snapshot_of(true, 500, slots);
        assert_eq!(s.set_offer(&ext), OfferUpdate::Applied);
        assert!(s.their.slots[0].is_some());
        assert_eq!(s.their.gold, 500);
        assert_eq!(s.our.gold, 0);
        assert_eq!(s.cells().target_gold, 500, "the cells the verbs read");

        let our_ext = snapshot_of(false, 999, [None; TRADE_SLOT_COUNT]);
        assert_eq!(s.set_offer(&our_ext), OfferUpdate::Applied);
        assert_eq!(s.our.gold, 999);
        assert_eq!(s.their.gold, 500, "the other side is untouched");
    }

    /// A snapshot for trade id 0 with state index 1 and side state 3.
    fn snapshot_of(
        their_window: bool,
        gold: u32,
        slots: [Option<TradeItem>; TRADE_SLOT_COUNT],
    ) -> TradeStatusExtended {
        TradeStatusExtended {
            their_window,
            trade_id: 0,
            state_index: 1,
            side_state: 3,
            gold,
            enchant_spell_id: 0,
            slots,
        }
    }

    /// The partner's offer replaces the whole column: a slot it no longer lists empties.
    #[test]
    fn a_fresh_partner_snapshot_clears_the_slots_it_omits() {
        let mut s = TradeSession::default();
        s.begin(0x1);
        s.open_window(0);
        let mut slots = [None; TRADE_SLOT_COUNT];
        slots[0] = Some(wire_item(2589));
        slots[3] = Some(wire_item(2590));
        s.set_offer(&snapshot_of(true, 0, slots));
        slots[0] = None;
        s.set_offer(&snapshot_of(true, 0, slots));
        assert!(s.their.slots[0].is_none() && s.their.slots[3].is_some());
    }

    /// A snapshot of another trade id is not applied and asks for a cancel (`0x7046ae`).
    #[test]
    fn another_trades_snapshot_is_refused() {
        let mut s = TradeSession::default();
        s.begin(0x1);
        s.open_window(5);
        let mut slots = [None; TRADE_SLOT_COUNT];
        slots[0] = Some(wire_item(2589));
        assert_eq!(
            s.set_offer(&snapshot_of(true, 7, slots)),
            OfferUpdate::OtherTrade
        );
        assert!(s.their.slots[0].is_none() && s.their.gold == 0);
    }

    /// Our own snapshot behind the changes we sent is dropped; the partner's never is.
    #[test]
    fn an_own_snapshot_behind_our_sends_is_stale() {
        let mut s = TradeSession::default();
        s.begin(0x1);
        s.open_window(0);
        s.own_change_sent();
        let own = snapshot_of(false, 40, [None; TRADE_SLOT_COUNT]);
        assert_eq!(s.set_offer(&own), OfferUpdate::Stale, "index 1 < our 2");
        assert_eq!(s.our.gold, 0);
        let theirs = snapshot_of(true, 40, [None; TRADE_SLOT_COUNT]);
        assert_eq!(s.set_offer(&theirs), OfferUpdate::Applied);
        assert_eq!(
            s.their_state(),
            3,
            "the accept will echo the partner's state"
        );
    }

    /// Our offer's items follow the sends: a placement records the item's guid, a clear forgets it (`0x5864d0` reads them).
    #[test]
    fn own_offer_sources_follow_the_sends() {
        let mut s = TradeSession::default();
        s.begin(0x7);
        s.open_window(0);
        s.offer_item(2, ITEM);
        assert!(s.offers(ITEM));
        s.set_own_gold(500);
        assert_eq!(s.our.gold, 500);
        s.clear_own_item(2);
        assert!(!s.offers(ITEM), "clearing forgets the item");
    }

    #[test]
    fn status_codes_are_stable() {
        assert_eq!(TradeStatus::OpenWindow { trade_id: 0 }.code(), 2);
        assert_eq!(TradeStatus::Accept.code(), 4);
        assert_eq!(TradeStatus::BackToTrade.code(), 7);
    }

    /// The players a trade's gates read: us (`ME`) and `them`, each a held player of faction template `template`, with a faction table whose templates 1 and 2 sit on opposite sides.
    const ME: u64 = 0x5;
    fn stand(app: &mut App, them: &[(u64, u32)]) {
        use benilla_formats::{FactionCatalog, FactionTemplate};
        use benilla_protocol::field::*;
        use benilla_protocol::ObjectFields;
        let tpl = |faction, group_mask| FactionTemplate {
            faction,
            group_mask,
            friend_group_mask: 0,
            enemy_group_mask: 0,
            enemies: [0; 4],
            friends: [0; 4],
        };
        let world = app.world_mut();
        world.insert_resource(crate::target::Factions::from_catalog(
            FactionCatalog::from_rows(
                std::collections::HashMap::from([(1, tpl(1, 2)), (2, tpl(2, 4))]),
                std::collections::HashMap::new(),
            ),
        ));
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        world.init_resource::<GuidIndex>();
        for &(guid, template) in [(ME, 1)].iter().chain(them) {
            if world.resource::<GuidIndex>().0.contains_key(&guid) {
                continue;
            }
            let entity = world
                .spawn(ObjectStore(ObjectFields::from_pairs(&[
                    (FIELD_UNIT_FACTIONTEMPLATE, template),
                    (FIELD_UNIT_HEALTH, 100),
                    (FIELD_UNIT_MAXHEALTH, 100),
                ])))
                .id();
            world.resource_mut::<GuidIndex>().0.insert(guid, entity);
        }
    }

    /// Our own player's `field` set to `value`.
    fn set_own(app: &mut App, field: u16, value: u32) {
        set_field(app, ME, field, value);
    }

    /// The held player `guid`'s `field` set to `value`.
    fn set_field(app: &mut App, guid: u64, field: u16, value: u32) {
        let world = app.world_mut();
        let me = world.resource::<GuidIndex>().0[&guid];
        world.get_mut::<ObjectStore>(me).unwrap().0.merge(
            benilla_protocol::ObjectFields::from_pairs(&[(field, value)]),
        );
    }

    /// The frame clock moved on by `ms`.
    fn tick(app: &mut App, ms: u64) {
        app.world_mut()
            .get_resource_or_init::<Time<Real>>()
            .advance_by(std::time::Duration::from_millis(ms));
    }

    /// The verbs `lua` runs with the `World` lent: each sends inside its call.
    fn run_verbs(app: &mut App, lua: &str) {
        crate::ui_host::script::safe_world::lend(app.world_mut(), |s| s.run(lua))
            .expect("the VM")
            .unwrap();
    }

    /// `InitiateTrade`'s request sends `CMSG_INITIATE_TRADE` at the named guid and latches it as the pending trade (`0x703d78`, `0x703d90`).
    #[test]
    fn the_initiate_sends_its_request_and_latches_the_partner() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.init_resource::<TradeSession>()
            .init_resource::<NameCache>()
            .init_resource::<crate::units::names::NameWaits>()
            .insert_resource(NetCommands(tx));
        stand(&mut app, &[(0x7, 1)]);
        run_request(app.world_mut(), TradeRequest::Initiate(0x7));
        let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
        assert_eq!(
            sent,
            ["InitiateTrade { target: 7 }", "NameQuery { guid: 7 }"],
            "the request, then the ask for the name its line fills (`0x703db6`)"
        );
        let trade = app.world().resource::<TradeSession>();
        assert_eq!(trade.pending, Some(0x7));
        assert!(trade.initiated && !trade.opens_with_cursor());
    }

    /// The cooperation test ends on the attack test's refusal (`0x729bb5`): a player of our own side we can attack, both of us flagged free-for-all, gets `ERR_PLAYER_WRONG_FACTION` and no packet (`0x5226cb`); a template row we do not hold skips the mask compare (`0x729ba3`, `0x729ba7`).
    #[test]
    fn the_initiate_refuses_a_same_side_player_we_can_attack() {
        use benilla_protocol::field::{FIELD_UNIT_BYTES_2, FIELD_UNIT_FLAGS};
        let (mut app, rx) = drain_app();
        stand(&mut app, &[(0x7, 1), (0x8, 99)]);
        let ask = |app: &mut App, guid: u64| {
            run_request(app.world_mut(), TradeRequest::Initiate(guid));
            crate::ui_host::script::live::fire_handler_events(app.world_mut());
            (lines(), rx.try_iter().count())
        };
        assert_eq!(
            ask(&mut app, 0x8),
            (vec![], 2),
            "no row to compare, and not attackable: the request and its name query"
        );
        app.world_mut()
            .resource_mut::<TradeSession>()
            .clear_pending();
        tick(&mut app, 5_000);
        for guid in [ME, 0x7] {
            set_field(&mut app, guid, FIELD_UNIT_FLAGS, 0x8);
            set_field(&mut app, guid, FIELD_UNIT_BYTES_2, 0x400);
        }
        assert_eq!(ask(&mut app, 0x7), (vec!["ERR_PLAYER_WRONG_FACTION"], 0));
        set_field(&mut app, 0x7, FIELD_UNIT_BYTES_2, 0);
        assert_eq!(ask(&mut app, 0x7).0, ["ERR_INITIATE_TRADE_S"]);
    }

    /// The pending guid stands through our own `CloseTrade` (`0x5879c4` only sends) and through a refused incoming request (`0x5874b8`), so the next initiate shows `ERR_ALREADY_TRADING` (`0x703cf3`) until a status tail clears it (`0x70462e`).
    #[test]
    fn the_initiate_waits_for_the_status_tail_after_a_close_or_a_refusal() {
        let (mut app, rx) = drain_app();
        stand(&mut app, &[(0x7, 1)]);
        tick(&mut app, 10_000);
        let ask = |app: &mut App| {
            run_request(app.world_mut(), TradeRequest::Initiate(0x7));
            crate::ui_host::script::live::fire_handler_events(app.world_mut());
            let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
            (lines(), sent)
        };
        let status = |app: &mut App, status| {
            crate::net::handlers::dispatch(
                app.world_mut(),
                vec![SessionEvent::TradeStatus { status }],
            );
            rx.try_iter().count();
            lines();
        };
        assert_eq!(ask(&mut app).0, ["ERR_INITIATE_TRADE_S"]);
        status(&mut app, TradeStatus::OpenWindow { trade_id: 1 });
        run_request(app.world_mut(), TradeRequest::Close);
        tick(&mut app, 5_000);
        assert_eq!(
            ask(&mut app),
            (vec!["ERR_ALREADY_TRADING"], vec!["CancelTrade".to_string()]),
            "the close sent its cancel and left the guid"
        );
        status(&mut app, TradeStatus::Canceled);
        assert_eq!(ask(&mut app).0, ["ERR_INITIATE_TRADE_S"], "the tail ran");
        status(&mut app, TradeStatus::Busy);

        // An incoming request the ladder answered: the guid stays until a tail.
        status(&mut app, TradeStatus::BeginTrade { partner: 0x7 });
        tick(&mut app, 5_000);
        assert_eq!(ask(&mut app), (vec!["ERR_ALREADY_TRADING"], vec![]));
        status(&mut app, TradeStatus::Canceled);
        assert_eq!(ask(&mut app).0, ["ERR_INITIATE_TRADE_S"]);
    }

    /// An incoming `BEGIN_TRADE` under our own initiate's latch is answered with the busy packet in its handler and its initiator not stored (`0x7044ef`, `0x7044f7`); with no latch it becomes the pending guid (`0x704507`).
    #[test]
    fn a_request_over_our_own_initiate_is_answered_busy() {
        let (mut app, rx) = drain_app();
        stand(&mut app, &[(0x7, 1)]);
        run_request(app.world_mut(), TradeRequest::Initiate(0x7));
        rx.try_iter().count();
        let begin = |app: &mut App| {
            crate::net::handlers::dispatch(
                app.world_mut(),
                vec![SessionEvent::TradeStatus {
                    status: TradeStatus::BeginTrade { partner: 0x9 },
                }],
            );
            rx.try_iter().map(|c| format!("{c:?}")).collect::<Vec<_>>()
        };
        assert_eq!(begin(&mut app), ["BusyTrade"]);
        let trade = app.world().resource::<TradeSession>();
        assert_eq!(trade.pending, Some(0x7));

        app.world_mut()
            .resource_mut::<TradeSession>()
            .clear_pending();
        // The ladder ran in the same dispatch: an initiator we hold no player for is answered nothing (`0x58743b`).
        assert_eq!(begin(&mut app), Vec::<String>::new());
        let trade = app.world().resource::<TradeSession>();
        assert_eq!(trade.pending, Some(0x9));
    }

    /// The verb's gates in the reference's order (`0x52267d`, `0x52269e`, `0x5226c2`), then the request's (`0x703cf3`): each shows its line and sends nothing; a guid we hold no player for answers nothing (`0x52266d`).
    #[test]
    fn the_initiate_refuses_the_dead_ourselves_the_other_side_and_a_second_trade() {
        use benilla_protocol::field::FIELD_UNIT_HEALTH;
        let (mut app, rx) = drain_app();
        stand(&mut app, &[(0x7, 1), (0x8, 2)]);
        let ask = |app: &mut App, guid: u64| {
            run_request(app.world_mut(), TradeRequest::Initiate(guid));
            crate::ui_host::script::live::fire_handler_events(app.world_mut());
            (lines(), rx.try_iter().count())
        };
        assert_eq!(ask(&mut app, 0x9), (vec![], 0), "no such player held");
        assert_eq!(
            ask(&mut app, 0xF130_0000_0000_0007),
            (vec![], 0),
            "a creature"
        );
        set_own(&mut app, FIELD_UNIT_HEALTH, 0);
        assert_eq!(
            ask(&mut app, ME),
            (vec!["ERR_PLAYER_DEAD"], 0),
            "dead first"
        );
        set_own(&mut app, FIELD_UNIT_HEALTH, 100);
        assert_eq!(ask(&mut app, ME), (vec!["ERR_TRADE_SELF"], 0));
        assert_eq!(ask(&mut app, 0x8), (vec!["ERR_PLAYER_WRONG_FACTION"], 0));
        assert_eq!(ask(&mut app, 0x7), (vec!["ERR_INITIATE_TRADE_S"], 1));
        tick(&mut app, 5_000);
        assert_eq!(
            ask(&mut app, 0x7),
            (vec!["ERR_ALREADY_TRADING"], 0),
            "the pending trade's guid stands"
        );
        assert_eq!(
            app.world().resource::<TradeSession>().pending,
            Some(0x7),
            "and the refused ask leaves it"
        );
    }

    /// A request less than a second after the last sends nothing and says nothing (`0x703d14`-`0x703d2a`); the gate outlives the trade it asked for.
    #[test]
    fn the_initiate_is_held_for_a_second_after_the_last() {
        let (mut app, rx) = drain_app();
        stand(&mut app, &[(0x7, 1)]);
        tick(&mut app, 10_000);
        let ask = |app: &mut App| {
            run_request(app.world_mut(), TradeRequest::Initiate(0x7));
            crate::ui_host::script::live::fire_handler_events(app.world_mut());
            let out = (lines().len(), rx.try_iter().count());
            // The refusal's status tail: the pending guid cleared (`0x70462e`).
            app.world_mut()
                .resource_mut::<TradeSession>()
                .clear_pending();
            out
        };
        assert_eq!(ask(&mut app), (1, 1));
        tick(&mut app, 999);
        assert_eq!(ask(&mut app), (0, 0), "inside the second: silent");
        tick(&mut app, 1);
        assert_eq!(ask(&mut app), (1, 1), "the second over");
    }

    /// The accept verbs' sends go out in call order, and the coins', with no window standing (`0x58671a` -> `0x703f50`, `0x58676b` -> `0x703fd0`, `0x7043c0`).
    #[test]
    fn the_accepts_and_the_coins_send_with_no_window() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.init_resource::<TradeSession>()
            .init_resource::<NameCache>()
            .init_resource::<crate::units::names::NameWaits>()
            .init_resource::<GuidIndex>()
            .insert_resource(NetCommands(tx));
        let mut vm = UiScript::new().unwrap();
        vm.set_money(1_000);
        app.insert_non_send_resource(vm);
        run_verbs(
            &mut app,
            "CancelTradeAccept() AcceptTrade() CancelTradeAccept() SetTradeMoney(500)",
        );
        let sent: Vec<String> = rx.try_iter().map(|c| format!("{c:?}")).collect();
        assert_eq!(
            sent,
            [
                "AcceptTrade { their_state: 0 }",
                "UnacceptTrade",
                "SetTradeGold { copper: 500 }"
            ]
        );
        let trade = app.world().resource::<TradeSession>();
        assert!(!trade.is_open());
        assert_eq!(trade.our.gold, 500);
    }

    /// An app with a live VM, the trade's handlers, and `0x7` named in the cache.
    fn drain_app() -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        let mut names = NameCache::default();
        names.insert_player(0x7, "Grubbis".to_string(), None);
        app.init_resource::<TradeSession>()
            .init_resource::<GuidIndex>()
            .init_resource::<crate::ui_host::script::live::UiEvents>()
            .init_resource::<crate::windows::chat::ChatLog>()
            // What the begin leg's ladder reads, in the same dispatch.
            .init_resource::<crate::windows::social::SocialState>()
            .init_resource::<crate::game_world::cinematic::Cinematic>()
            .init_resource::<crate::player::Player>()
            .init_resource::<benilla_session::net::ControlFlag>()
            .init_resource::<crate::windows::auction::AuctionOpen>()
            .init_resource::<BlockTrades>()
            .init_resource::<crate::units::names::NameWaits>()
            .insert_resource(names)
            .insert_resource(NetCommands(tx));
        net::register(&mut app);
        crate::units::names::net::register(&mut app);
        let vm = UiScript::new().unwrap();
        vm.run("ERR_INITIATE_TRADE_S = 'You have requested to trade with %s.'")
            .unwrap();
        app.insert_non_send_resource(vm);
        (app, rx)
    }

    /// The keys of the lines the steps since the last take showed in turn.
    fn lines() -> Vec<&'static str> {
        crate::windows::action::take_lines_in_turn()
            .into_iter()
            .map(|l| l.key)
            .collect()
    }

    /// Initiate `guid`, a held player of our side, past the last request's second.
    fn initiate(app: &mut App, guid: u64) {
        stand(app, &[(guid, 1)]);
        tick(app, 2_000);
        run_request(app.world_mut(), TradeRequest::Initiate(guid));
        crate::ui_host::script::live::fire_handler_events(app.world_mut());
    }

    /// The system lines a handler's display added to the chat log (`0x509dd0`).
    fn chat(app: &App) -> Vec<String> {
        app.world()
            .resource::<crate::windows::chat::ChatLog>()
            .pending_lines()
    }

    fn shown(app: &mut App) -> Vec<&'static str> {
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .take_shown_keys()
    }

    /// The initiate shows its line off the name cache at the send (`0x703db6`, `0x703dc5`); row `0xc8` is chat.
    #[test]
    fn initiating_a_trade_says_so() {
        let (mut app, _rx) = drain_app();
        lines();
        initiate(&mut app, 0x7);
        assert_eq!(lines(), ["ERR_INITIATE_TRADE_S"]);
        assert_eq!(chat(&app), ["You have requested to trade with Grubbis."]);
        assert_eq!(
            benilla_ui::messages::kind_of("ERR_INITIATE_TRADE_S"),
            benilla_ui::messages::MsgKind::Chat,
        );
        assert!(app
            .world()
            .resource::<crate::units::names::NameWaits>()
            .waiting()
            .is_empty());
    }

    /// A name not cached asks and waits: its answer runs the callback and shows the line, after a refusal closed the trade too (`0x703c60`); a negative answer shows nothing.
    #[test]
    fn the_initiate_line_waits_for_the_names_answer_and_survives_the_refusal() {
        let (mut app, _rx) = drain_app();
        initiate(&mut app, 0x99);
        assert!(
            shown(&mut app).is_empty(),
            "never a line with an unfilled %s"
        );
        app.world_mut()
            .resource_mut::<TradeSession>()
            .close_window();
        crate::net::handlers::dispatch(
            app.world_mut(),
            vec![SessionEvent::PlayerName {
                guid: 0x99,
                name: "Skarrid".into(),
                realm: String::new(),
                race: 1,
                gender: 0,
                class: 1,
                declensions: None,
            }],
        );
        assert_eq!(chat(&app), ["You have requested to trade with Skarrid."]);

        initiate(&mut app, 0x98);
        crate::net::handlers::dispatch(
            app.world_mut(),
            vec![SessionEvent::PlayerNameMiss {
                guid: 0x98,
                miss: benilla_protocol::messages::NameQueryMiss::Deny,
            }],
        );
        assert_eq!(chat(&app).len(), 1, "a denied name shows nothing");
    }

    /// The initiator of the dispatched requests, a held player of our side.
    const ASKER: u64 = 0x7;

    /// The handlers with `ASKER` streamed, under the name `name` if any.
    fn asked_app(name: bool) -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (mut app, rx) = drain_app();
        stand(&mut app, &[(ASKER, 1)]);
        if !name {
            app.insert_resource(NameCache::default());
        }
        app.world()
            .non_send_resource::<UiScript>()
            .run("ERR_TRADE_BLOCKED_S = '%s is blocking trades.' UNKNOWNOBJECT = 'Unknown'")
            .unwrap();
        (app, rx)
    }

    /// Dispatch one `BEGIN_TRADE` from `ASKER`, no frame run: what went out.
    fn asked(app: &mut App, rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<String> {
        crate::net::handlers::dispatch(
            app.world_mut(),
            vec![SessionEvent::TradeStatus {
                status: TradeStatus::BeginTrade { partner: ASKER },
            }],
        );
        rx.try_iter().map(|c| format!("{c:?}")).collect()
    }

    fn set_block_trades(app: &mut App) {
        app.world_mut().resource_mut::<BlockTrades>().0 = true;
    }

    fn set_dead(app: &mut App) {
        use benilla_protocol::field::{FIELD_UNIT_HEALTH, FIELD_UNIT_MAXHEALTH};
        set_field(app, ASKER, FIELD_UNIT_MAXHEALTH, 100);
        set_field(app, ASKER, FIELD_UNIT_HEALTH, 0);
    }

    fn set_ghost(app: &mut App) {
        use benilla_protocol::field::{FIELD_PLAYER_FLAGS, FIELD_UNIT_HEALTH};
        set_field(app, ASKER, FIELD_UNIT_HEALTH, 1);
        set_field(app, ASKER, FIELD_PLAYER_FLAGS, 0x10);
    }

    /// Triggered and started, its fade still running: `0xbd07fc` stands (`0x528bd6`).
    fn set_cinematic_fading_in(app: &mut App) {
        app.insert_resource(crate::game_world::cinematic::Cinematic::started_for_test());
    }

    fn set_cinematic_on_screen(app: &mut App) {
        app.insert_resource(crate::game_world::cinematic::Cinematic::playing_for_test());
    }

    fn set_control_lost(app: &mut App) {
        app.world_mut()
            .resource_mut::<benilla_session::net::ControlFlag>()
            .0 = false;
    }

    fn set_auction_open(app: &mut App) {
        app.world_mut()
            .resource_mut::<crate::windows::auction::AuctionOpen>()
            .auctioneer = Some(0x1234);
    }

    fn set_ignored(app: &mut App) {
        app.world_mut()
            .resource_mut::<crate::windows::social::SocialState>()
            .set_ignores_for_test(vec![ASKER]);
    }

    fn set_not_held(app: &mut App) {
        app.world_mut().resource_mut::<GuidIndex>().0.remove(&ASKER);
    }

    fn set_own_initiate(app: &mut App) {
        app.world_mut()
            .resource_mut::<TradeSession>()
            .initiate(0x8, false);
    }

    /// A silent leg's name and the state that trips it.
    type Leg = (&'static str, fn(&mut App));

    const SILENT_BUSY: [Leg; 6] = [
        ("dead initiator", set_dead),
        ("ghost initiator", set_ghost),
        ("cinematic fading in", set_cinematic_fading_in),
        ("cinematic on screen", set_cinematic_on_screen),
        ("control lost", set_control_lost),
        ("auction house open", set_auction_open),
    ];

    #[test]
    fn a_request_nothing_refuses_is_accepted_inside_the_status() {
        let (mut app, rx) = asked_app(true);
        assert_eq!(asked(&mut app, &rx), ["BeginTrade"]);
        assert_eq!(app.world().resource::<TradeSession>().pending, Some(ASKER));
        assert!(chat(&app).is_empty());
    }

    /// The leg asks the control flag (`0xbcfb8c`), not who we drive: a possession keeps it.
    #[test]
    fn a_body_driven_elsewhere_does_not_refuse_while_control_is_held() {
        let (mut app, rx) = asked_app(true);
        app.world_mut()
            .resource_mut::<crate::player::Player>()
            .control_lost = true;
        assert_eq!(asked(&mut app, &rx), ["BeginTrade"]);
    }

    /// Each silent leg (`0x587453`-`0x587476`) answers busy with no line, ahead of Block Trades.
    #[test]
    fn each_silent_leg_answers_busy_without_a_word() {
        for (label, set) in SILENT_BUSY {
            for block in [false, true] {
                let (mut app, rx) = asked_app(true);
                set(&mut app);
                if block {
                    set_block_trades(&mut app);
                }
                assert_eq!(
                    asked(&mut app, &rx),
                    ["BusyTrade"],
                    "{label}, block={block}"
                );
                assert!(chat(&app).is_empty(), "{label}, block={block}");
            }
        }
    }

    #[test]
    fn block_trades_refuses_and_says_so() {
        let (mut app, rx) = asked_app(true);
        set_block_trades(&mut app);
        assert_eq!(asked(&mut app, &rx), ["BusyTrade"]);
        assert_eq!(chat(&app), ["Grubbis is blocking trades."]);
        assert_eq!(
            benilla_ui::messages::kind_of("ERR_TRADE_BLOCKED_S"),
            benilla_ui::messages::MsgKind::Chat,
        );
    }

    /// An initiator whose name is not cached is refused at once, its line naming `UNKNOWNOBJECT` (`0x587496` -> `0x72a271`), with the name asked.
    #[test]
    fn block_trades_names_an_uncached_initiator_unknown() {
        let (mut app, rx) = asked_app(false);
        set_block_trades(&mut app);
        let sent = asked(&mut app, &rx);
        assert!(sent.iter().any(|c| c == "BusyTrade"), "{sent:?}");
        assert!(sent.iter().any(|c| c.starts_with("NameQuery")), "{sent:?}");
        assert_eq!(chat(&app), ["Unknown is blocking trades."]);
    }

    /// The line's name is the unit name's (`0x587496` -> `0x72a000`), whose text for a name it
    /// lacks is the string lookup of `UNKNOWNOBJECT`, its plural twin first, else "Unknown Being"
    /// when that is empty (`0x72a24d`-`0x72a267`), never the key itself.
    #[test]
    fn block_trades_names_an_uncached_initiator_as_the_unit_name_does() {
        for (globals, line) in [
            ("UNKNOWNOBJECT = ''", "Unknown Being is blocking trades."),
            ("UNKNOWNOBJECT = nil", "Unknown Being is blocking trades."),
            (
                "UNKNOWNOBJECT_P1 = 'Someone'",
                "Someone is blocking trades.",
            ),
        ] {
            let (mut app, rx) = asked_app(false);
            app.world()
                .non_send_resource::<UiScript>()
                .run(globals)
                .unwrap();
            set_block_trades(&mut app);
            asked(&mut app, &rx);
            assert_eq!(chat(&app), [line], "{globals}");
        }
    }

    /// The line's unit name (`0x587496` -> `0x72a000`) names an initiator whose image caster is
    /// out of view by guid (`0x72a18a` -> `0x74d750`): a player's name joined with its realm
    /// (`0x4fd220`), and an uncached one the by-guid name's text, "UKNOWNOBJECT" when
    /// `UNKNOWNOBJECT` is empty (`0x74d90b`), not the unit name's "Unknown Being".
    #[test]
    fn block_trades_names_an_out_of_view_image_caster_by_guid() {
        const MAGE: u64 = 0x0000_0000_0000_0B3E;
        const IMAGE_SPELL: u32 = 58836;
        for (cached, line) in [
            (true, "Jaina-Dalaran is blocking trades."),
            (false, "UKNOWNOBJECT is blocking trades."),
        ] {
            let (mut app, rx) = asked_app(false);
            app.world()
                .non_send_resource::<UiScript>()
                .run("UNKNOWNOBJECT = ''")
                .unwrap();
            if cached {
                let mut names = app.world_mut().resource_mut::<NameCache>();
                names.insert_player(MAGE, "Jaina".into(), None);
                names.set_player_realm(MAGE, "Dalaran".into());
            }
            let world = app.world_mut();
            let held = world.resource::<GuidIndex>().0[&ASKER];
            world
                .entity_mut(held)
                .insert(crate::units::unit_auras::UnitAuras::of(
                    MAGE,
                    &[(0, IMAGE_SPELL, 0x1)],
                ));
            world.insert_resource(crate::windows::action::Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [(
                        IMAGE_SPELL,
                        benilla_formats::SpellDisplay {
                            effect_apply_aura: [279, 0, 0],
                            ..Default::default()
                        },
                    )]
                    .into_iter()
                    .collect(),
                ),
                ..crate::windows::action::Spells::empty_for_tests()
            });
            set_block_trades(&mut app);
            asked(&mut app, &rx);
            assert_eq!(chat(&app), [line], "cached {cached}");
        }
    }

    /// The ignore list (`0x587415`) comes ahead of the player lookup and of every busy leg.
    #[test]
    fn an_ignored_initiator_is_refused_as_ignored_ahead_of_the_rest() {
        let (mut app, rx) = asked_app(true);
        set_ignored(&mut app);
        assert_eq!(asked(&mut app, &rx), ["IgnoreTrade"]);
        set_not_held(&mut app);
        assert_eq!(asked(&mut app, &rx), ["IgnoreTrade"]);

        let (mut app, rx) = asked_app(true);
        set_ignored(&mut app);
        set_block_trades(&mut app);
        set_cinematic_on_screen(&mut app);
        assert_eq!(asked(&mut app, &rx), ["IgnoreTrade"]);
        assert!(chat(&app).is_empty());
    }

    /// No held player (`0x58743b`, `0x587447`): no reply, whatever the later legs would say.
    #[test]
    fn an_initiator_we_hold_no_player_for_gets_no_packet_at_all() {
        let (mut app, rx) = asked_app(true);
        set_not_held(&mut app);
        set_cinematic_on_screen(&mut app);
        set_block_trades(&mut app);
        assert_eq!(asked(&mut app, &rx), Vec::<String>::new());
        assert!(chat(&app).is_empty());
    }

    /// Our own pending initiate (`0x5873f9`) is answered busy once, at the packet, ahead of the ignore list.
    #[test]
    fn our_own_initiate_answers_busy_ahead_of_the_ladder() {
        let (mut app, rx) = asked_app(true);
        set_own_initiate(&mut app);
        set_ignored(&mut app);
        set_block_trades(&mut app);
        assert_eq!(asked(&mut app, &rx), ["BusyTrade"]);
        assert_eq!(app.world().resource::<TradeSession>().pending, Some(0x8));
        assert!(chat(&app).is_empty());
    }

    /// `SetTradeMoney`'s send asks for no window (`0x586870` -> `0x7043c0`: the purse test `0x70441e`, then the send `0x704463`).
    #[test]
    fn the_coins_send_with_or_without_a_window() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.init_resource::<TradeSession>()
            .init_resource::<NameCache>()
            .init_resource::<crate::units::names::NameWaits>()
            .init_resource::<GuidIndex>()
            .insert_resource(NetCommands(tx));
        let mut vm = UiScript::new().unwrap();
        vm.set_money(20_000); // the purse `SetTradeMoney` is gated on
        app.insert_non_send_resource(vm);

        run_verbs(&mut app, "SetTradeMoney(500)");
        assert!(
            matches!(
                rx.try_recv(),
                Ok(ClientCommand::SetTradeGold { copper: 500 })
            ),
            "the offer goes out with no window standing"
        );

        {
            let mut trade = app.world_mut().resource_mut::<TradeSession>();
            trade.begin(0x7);
            trade.open_window(0);
        }
        run_verbs(&mut app, "SetTradeMoney(12345)");
        assert!(
            matches!(
                rx.try_recv(),
                Ok(ClientCommand::SetTradeGold { copper: 12_345 })
            ),
            "an open-window money offer ships CMSG_SET_TRADE_GOLD"
        );
    }

    #[test]
    fn a_slots_clear_sends_its_wire_slot_zero_based() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.init_resource::<TradeSession>()
            .init_resource::<NameCache>()
            .init_resource::<crate::units::names::NameWaits>()
            .init_resource::<GuidIndex>()
            .insert_resource(NetCommands(tx));
        app.insert_non_send_resource(UiScript::new().unwrap());
        {
            let mut trade = app.world_mut().resource_mut::<TradeSession>();
            trade.begin(0x7);
            trade.open_window(0);
        }

        // Our slot 1 filled from the pack, then an empty-cursor click on it, which takes the item up (`0x587c2f`).
        {
            let mut vm = app.world_mut().non_send_resource_mut::<UiScript>();
            let mut slots = std::collections::HashMap::new();
            slots.insert(
                1,
                benilla_ui::script::ContainerSlot {
                    guid: ITEM,
                    item_id: 2589,
                    count: 1,
                    ..Default::default()
                },
            );
            vm.set_container(
                0,
                Some(benilla_ui::script::ContainerState {
                    bag_family: 0,
                    name: None,
                    num_slots: 16,
                    slots,
                }),
            );
            vm.open_trade_partner(0x7, false);
            vm.run("PickupContainerItem(0, 1) ClickTradeButton(1) ClickTradeButton(1)")
                .unwrap();
            assert!(
                vm.cursor_item().is_some(),
                "the slot's item is back on the cursor"
            );
        }
        crate::ui_host::script_calls::apply_recorded_calls(app.world_mut());
        // The placement, then the clear, in call order (`0x7040b0`, `0x7041a0`).
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::SetTradeItem {
                trade_slot: 0,
                bag: 255,
                slot: 23
            })
        ));
        assert!(
            matches!(
                rx.try_recv(),
                Ok(ClientCommand::ClearTradeItem { trade_slot: 0 })
            ),
            "clearing our filled UI slot 1 ships CMSG_CLEAR_TRADE_ITEM for wire slot 0"
        );
        assert!(!app.world().resource::<TradeSession>().offers(ITEM));
    }

    /// Leg 8 answers and shows its line inside the status handler (`0x58748b`, `0x5874a1`): the
    /// line's listener runs after the busy answer is out, and its own send follows it.
    #[test]
    fn a_blocked_requests_line_shows_inside_the_status_handler() {
        let mut rig = crate::ui_host::script_calls::raise_step_tests::RaiseRig::new(
            &["CHAT_MSG_SYSTEM"],
            "(...)",
        );
        rig.lua(
            "ERR_TRADE_BLOCKED_S = '%s is blocking trades.' UNKNOWNOBJECT = 'Unknown' \
             function REACT() CloseTrade() end",
        );
        stand(&mut rig.app, &[(0x7, 1)]);
        let (tx, rx) = crossbeam_channel::unbounded();
        rig.world().insert_resource(NetCommands(tx));
        rig.world().resource_mut::<BlockTrades>().0 = true;
        // In the world the chat add shows its line at once.
        crate::windows::chat::enter_world(rig.world());
        crate::net::handlers::dispatch(
            rig.world(),
            vec![SessionEvent::TradeStatus {
                status: TradeStatus::BeginTrade { partner: 0x7 },
            }],
        );
        assert_eq!(
            rig.heard(),
            ["CHAT_MSG_SYSTEM Unknown is blocking trades. 1"]
        );
        let sent: Vec<_> = rx
            .try_iter()
            .map(|c| format!("{c:?}"))
            .filter(|c| c.contains("Trade"))
            .collect();
        assert_eq!(sent, ["BusyTrade", "CancelTrade"]);
    }
}
