//! The dressing room: each `DressUpModel` pane's own model ([`DressUpRoom`]), which its verbs edit
//! inside their call through the live view ([`DressUpLive`]) as 12340's do, and the booth's
//! render sync, which hands the shown pane's unit to its frame ([`DressUpPreview`]): the player's
//! native body in its own gear with each substitution in its [`equip_slot`], the held pair in its
//! hand slots, dressed by the world's code
//! ([`crate::units::entities::frame_scene::FrameLook`]), or the creature `SetCreature` gave the
//! pane. A try-on whose record misses asks inside the call and lands through its record callback
//! (`0x5980b0`); a recipe stands in for its product and an item with no visual of its own glows
//! with the first enchant that has one. There is no fit check: the reference previews whatever it
//! is handed (`0x5980d0`).

use std::collections::HashMap;

use benilla_protocol::CharEnumItem;
use benilla_ui::script::{can_go_in_slot, DressUpIntent, EquipFacts, UiScript};
use bevy::ecs::system::{SystemParam, SystemState};
use bevy::prelude::*;

use crate::game_loop::RenderStep;
use crate::items::{Items, RecordWait, RecordWaits};
use crate::ui_host::portrait::{DressUpPreview, PaneUnit, PaneUnitKind};
use crate::units::entities::equip_slot;
use crate::units::entities::frame_scene::{CreatureDress, FrameLook};
use benilla_session::net::{NetCommands, ObjectStore, SelfPlayer};

/// Every rendered equipment slot, the set [`equip_slot`] can map an item into.
const LOOK_SLOTS: [u8; 14] = [0, 2, 3, 4, 5, 6, 7, 8, 9, 14, 15, 16, 17, 18];

/// The tabard's equipment slot.
const TABARD: usize = 18;

/// Main hand, off hand and ranged: the three equipment slots the held lanes render into.
const HELD_SLOTS: [usize; 3] = [15, 16, 17];

/// The inventory types the try-on's hand switch takes (`0x59850d`-`0x59858c`).
fn is_hand_item(inventory_type: u32) -> bool {
    matches!(inventory_type, 13 | 14 | 15 | 17 | 21 | 22 | 23 | 25 | 26)
}

/// Whether a hand item renders in the ranged slot: bows, thrown and wands (`15`, `25`, `26`).
fn is_ranged_hand(inventory_type: u8) -> bool {
    matches!(inventory_type, 15 | 25 | 26)
}

/// One item a pane's hand holds (`0x384`/`0x38c`), with the template facts the pairing reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HandItem {
    item: CharEnumItem,
    facts: EquipFacts,
    /// The hand's item id the pairing checks (`0xc0e4f8`, `0xc0e4fc`), zero once an eviction cleared it.
    id: u32,
}

/// The hand pairing (`0x597c50`): whether a main-hand type and an off-hand type coexist, asking
/// the slot check for a two-hander's or main-hand weapon's off-hand slot.
fn hands_pair(
    main: u8,
    off: u8,
    dual_wield: bool,
    main_set: bool,
    main_facts: EquipFacts,
    off_set: bool,
    off_facts: EquipFacts,
    off_fits: &dyn Fn(EquipFacts) -> bool,
) -> bool {
    if main != 13 && main != 21 {
        return main == 17 && off != 15 && main_set && off_fits(main_facts);
    }
    if off == 14 || off == 23 {
        return true;
    }
    if off != 13 && off != 22 {
        return (off == 21 || off == 17) && off_set && off_fits(off_facts);
    }
    dual_wield
}

/// The look slot a hand item is drawn in: a ranged hand item in 17, else its hand (`15` main, `16` off).
fn hand_visual_slot(hand: u32, inventory_type: u8) -> usize {
    if is_ranged_hand(inventory_type) {
        17
    } else {
        hand as usize
    }
}

/// One `DressUpModel` pane's model: its substitutions over the player's own gear.
#[derive(Default)]
pub(crate) struct DressUpRoom {
    /// Set by the first rebuild from the unit; before it the pane has no model, which `Undress`
    /// and `TryOn` leave alone (`0x597ba3`, `0x598112`).
    open: bool,
    /// `Undress()` has taken off the player's own pieces, the hand lanes included, until the next
    /// `Dress` (`0x597bc7`, `0x597bfa`, `0x597c35`).
    bare: bool,
    /// Resolved substitutions by equipment slot (slots 15-17 mirrored from the hands).
    worn: [Option<CharEnumItem>; 19],
    /// The main hand the model holds (`0x384`).
    main_hand: Option<HandItem>,
    /// The off hand the model holds (`0x38c`).
    off_hand: Option<HandItem>,
    /// Whether the next auto-placed one- or two-hander goes to the off hand (the client's
    /// next-hand flag, `0xacf548`: false 15, true 16).
    next_is_off: bool,
    /// The rebuilds from the unit so far: each makes the pane a new model (`0x5977e0` →
    /// `0x5975e0`, its model a fresh one of the unit's native display, `0x597e10`), where a
    /// try-on or an undress edits the one it has.
    build: u64,
    /// The unit's own look as the last rebuild dressed it (`0x5989e0`: its body, its worn items
    /// through `0x598bc9` → `0x759050` and its crest, read at that call): the model keeps it until
    /// the next rebuild, whatever the unit wears meanwhile. Nothing else re-dresses the pane: the
    /// copy (`0x5975e0`) runs only from the setter (`0x597828`) and the show (`0x5978ab`).
    own: Option<FrameLook>,
    /// The model now: [`Self::own`] with the edits since written in, made at each edit's call.
    look: Option<FrameLook>,
    /// The tabard's crest, read off the unit's guild each time the try-on worker dresses a tabard
    /// (`0x598402`-`0x5984c9`): at the rebuild, at a `TryOn` and at a landing alike. A tabard with
    /// no guild-emblem flag, or a read that fails, keeps the crest there was (`0x59844f`,
    /// `0x5984ad`). A rebuild's fresh model has none until its tabard is dressed.
    crest: Option<benilla_formats::GuildEmblem>,
}

/// What a try-on reads at the call: the item cache, the wire its ask leaves on, and the catalogs
/// a recipe's product and an enchant's glow resolve through.
pub(crate) struct DressUpCatalogs<'a> {
    pub(crate) items: &'a Items,
    pub(crate) commands: &'a NetCommands,
    pub(crate) spells: Option<&'a crate::frames::action::Spells>,
    pub(crate) enchants: Option<&'a crate::items::Enchants>,
    pub(crate) icons: Option<&'a crate::units::entities::ItemDisplays>,
    pub(crate) glows: Option<&'a crate::units::entities::ItemGlows>,
    /// The player knows a dual-wield spell (`0x6ceb00`).
    pub(crate) can_dual_wield: bool,
    /// Whether a known equip-bypass spell allows class/subclass in 0-based `slot`
    /// (`0x7083f7`-`0x708485`).
    pub(crate) equip_bypass: &'a dyn Fn(u32, u32, u32) -> bool,
}

impl DressUpRoom {
    /// One edit of the pane's model, inside its verb's call; a try-on's record miss leaves `pane`'s
    /// callback on `waits`. A try-on that dressed a slot returns it.
    pub(crate) fn apply(
        &mut self,
        pane: Pane,
        intent: DressUpIntent,
        cat: &DressUpCatalogs<'_>,
        waits: Option<&mut RecordWaits>,
    ) -> Option<usize> {
        match intent {
            // The rebuild from the unit drops every substitution (`0x5977e0`) and starts the hand
            // alternation at the main hand (`0x598b21`-`0x598b34`).
            DressUpIntent::Dress => {
                self.build = self.build.wrapping_add(1);
                self.open = true;
                self.bare = false;
                self.worn = Default::default();
                self.main_hand = None;
                self.off_hand = None;
                self.next_is_off = false;
                None
            }
            // Bodyslots `0..0xc` and both hand lanes off, worn and tried-on alike (`0x597bc0`-`0x597c45`).
            DressUpIntent::Undress => {
                if !self.open {
                    return None;
                }
                self.bare = true;
                self.worn = Default::default();
                self.main_hand = None;
                self.off_hand = None;
                None
            }
            DressUpIntent::TryOn(item, enchants) => self.try_on(pane, item, enchants, cat, waits),
        }
    }

    /// The try-on (`0x597fc0`): the record read with no ask (`0x597fe6`), whose display's own
    /// ItemVisuals row wins over the enchants' (`0x598024`-`0x598047`), then the try-on with that
    /// glow; the world's read of the same rule ([`crate::units::entities::enchant_visual`]).
    fn try_on(
        &mut self,
        pane: Pane,
        item: u32,
        enchants: [i32; 4],
        cat: &DressUpCatalogs<'_>,
        waits: Option<&mut RecordWaits>,
    ) -> Option<usize> {
        let display = cat.items.template_cached(item).map(|t| t.display_info_id);
        let glow = WornGlow {
            glows: cat.glows,
            enchants: cat.enchants,
            displays: cat.icons,
        };
        let visual = display.map_or(0, |d| {
            glow.visual(d, enchants.iter().filter_map(|&id| u32::try_from(id).ok()))
        });
        self.try_on_with_visual(pane, item, visual, cat, waits)
    }

    /// The try-on with its glow (`0x5980d0`): the record asked with the pane's callback, a miss
    /// sending the ask now and returning (`0x5980fa`); no display or no model is a no-op
    /// (`0x598109`, `0x598112`); a pattern tries on its product (`0x59822e`).
    fn try_on_with_visual(
        &mut self,
        pane: Pane,
        entry: u32,
        visual: u32,
        cat: &DressUpCatalogs<'_>,
        waits: Option<&mut RecordWaits>,
    ) -> Option<usize> {
        let Some(t) = cat.items.ask_template(entry, 0, cat.commands) else {
            if let Some(w) = waits {
                w.wait(entry, RecordWait::DressUp(pane), false);
            }
            return None;
        };
        if t.display_info_id == 0 || !self.open {
            return None;
        }
        if t.inventory_type == 0 {
            let product = crate::frames::items::feed::recipe_creates(t, cat.spells);
            if product != 0 {
                return self.try_on(pane, product, [0; 4], cat, waits);
            }
            return None;
        }
        let facts = benilla_ui::frames::items::equip_facts(
            Some(t.flags),
            cat.icons.and_then(|i| i.item_dbc.get(&entry)),
        );
        let (display_id, inventory_type) = (t.display_info_id, t.inventory_type as u8);
        let item = CharEnumItem {
            display_id,
            inventory_type,
            enchant_visual: visual,
        };
        if is_hand_item(u32::from(inventory_type)) {
            return Some(self.try_on_hand(entry, item, facts, cat));
        }
        // A non-worn item maps to no slot and previews nothing.
        let slot = equip_slot(inventory_type)?;
        self.worn[slot] = Some(item);
        Some(slot)
    }

    /// The try-on's hand lane (`0x5984df`-`0x598763`): a one- or two-hander alternates hands
    /// when the off-hand check allows it, and the companion hand must accept the new item.
    fn try_on_hand(
        &mut self,
        entry: u32,
        item: CharEnumItem,
        facts: EquipFacts,
        cat: &DressUpCatalogs<'_>,
    ) -> usize {
        // The hand switch reads the cached record's `InventoryType` (`0x59850d`), not `Item.dbc`'s.
        let inv = u32::from(item.inventory_type);
        let off_fits = |f: EquipFacts| can_go_in_slot(f, 0x10, false, cat.equip_bypass);
        let hand = if inv == 13 {
            let blocked = match self.main_hand {
                None => true,
                Some(m) => !matches!(m.item.inventory_type, 13 | 21 | 17) || !cat.can_dual_wield,
            };
            if blocked {
                15
            } else {
                self.take_next_hand()
            }
        } else if inv == 17 || inv == 21 {
            if off_fits(facts) {
                self.take_next_hand()
            } else {
                self.next_is_off = false;
                15
            }
        } else if inv == 25 || inv == 26 {
            self.next_is_off = false;
            15
        } else {
            self.next_is_off = false;
            16
        };
        self.place_hand(hand, entry, item, facts, cat);
        if is_ranged_hand(inv as u8) {
            17
        } else if hand == 15 {
            15
        } else {
            16
        }
    }

    fn take_next_hand(&mut self) -> u32 {
        let hand = if self.next_is_off { 16 } else { 15 };
        self.next_is_off = !self.next_is_off;
        hand
    }

    /// Places `item` in `hand` (15 or 16), evicting an other hand the pairing refuses (`0x598600`-`0x59871e`).
    fn place_hand(
        &mut self,
        hand: u32,
        entry: u32,
        item: CharEnumItem,
        facts: EquipFacts,
        cat: &DressUpCatalogs<'_>,
    ) {
        let off_fits = |f: EquipFacts| can_go_in_slot(f, 0x10, false, cat.equip_bypass);
        let dual = cat.can_dual_wield;
        let old = if hand == 15 {
            self.main_hand
        } else {
            self.off_hand
        };
        if let Some(old) = old {
            self.worn[hand_visual_slot(hand, old.item.inventory_type)] = None;
        }
        if hand == 15 {
            if let Some(off) = self.off_hand {
                if !hands_pair(
                    item.inventory_type,
                    off.item.inventory_type,
                    dual,
                    true,
                    facts,
                    off.id != 0,
                    off.facts,
                    &off_fits,
                ) {
                    // The reference leaves the evicted hand's struct set (`0x59866c`); clear it so
                    // the next try-on sees the empty hand.
                    self.off_hand = None;
                    self.worn[hand_visual_slot(16, off.item.inventory_type)] = None;
                }
            }
            self.main_hand = Some(HandItem {
                item,
                facts,
                id: entry,
            });
            self.worn[hand_visual_slot(15, item.inventory_type)] = Some(item);
        } else {
            if let Some(main) = self.main_hand {
                if !hands_pair(
                    main.item.inventory_type,
                    item.inventory_type,
                    dual,
                    main.id != 0,
                    main.facts,
                    true,
                    facts,
                    &off_fits,
                ) {
                    self.main_hand = None;
                    self.worn[hand_visual_slot(15, main.item.inventory_type)] = None;
                }
            }
            self.off_hand = Some(HandItem {
                item,
                facts,
                id: entry,
            });
            self.worn[hand_visual_slot(16, item.inventory_type)] = Some(item);
        }
    }

    /// Seed the hands from the player's visible main and off hands (`0x598b21`-`0x598c4d`): slots
    /// 15 then 16, then both hand structs reset to the visible items whatever the seeding evicted.
    fn seed_hands(
        &mut self,
        store: &ObjectStore,
        items: &Items,
        own: &FrameLook,
        cat: &DressUpCatalogs<'_>,
    ) {
        for (slot, hand) in [(15u8, 15u32), (16, 16)] {
            let Some(entry) = store.0.player_visible_item_entry(slot).filter(|&e| e != 0) else {
                continue;
            };
            let Some(t) = items.template_cached(entry) else {
                continue;
            };
            if !is_hand_item(t.inventory_type) || t.display_info_id == 0 {
                continue;
            }
            let facts = benilla_ui::frames::items::equip_facts(
                Some(t.flags),
                cat.icons.and_then(|i| i.item_dbc.get(&entry)),
            );
            self.place_hand(hand, entry, own.equipment[slot as usize], facts, cat);
        }
        // `0x598be9`-`0x598c4d`: the hand structs come from the visible main and off hand, or
        // zeroed, whatever the seeding evicted; the item ids stay as the seeding left them.
        for (slot, is_main) in [(15u8, true), (16u8, false)] {
            let kept = if is_main {
                self.main_hand.is_some()
            } else {
                self.off_hand.is_some()
            };
            let hand = store
                .0
                .player_visible_item_entry(slot)
                .filter(|&e| e != 0)
                .and_then(|entry| {
                    let t = items.template_cached(entry)?;
                    (t.class != 0).then(|| HandItem {
                        item: own.equipment[slot as usize],
                        facts: benilla_ui::frames::items::equip_facts(
                            Some(t.flags),
                            cat.icons.and_then(|i| i.item_dbc.get(&entry)),
                        ),
                        id: if kept { entry } else { 0 },
                    })
                });
            if is_main {
                self.main_hand = hand;
            } else {
                self.off_hand = hand;
            }
        }
    }
}

/// A `DressUpModel` pane, by its handle's [`benilla_ui::widget::FrameHandle::bits`].
pub(crate) type Pane = u64;

/// Every `DressUpModel` pane's model, by pane: each widget holds its own.
#[derive(Resource, Default)]
pub(crate) struct DressUpRooms(HashMap<Pane, DressUpRoom>);

impl DressUpRooms {
    /// `pane`'s substitution in `slot`, its display id.
    #[cfg(test)]
    pub(crate) fn worn_display(&self, pane: Pane, slot: usize) -> Option<u32> {
        Some(self.0.get(&pane)?.worn[slot]?.display_id)
    }
}

/// The dressing room as its verbs reach it at the call.
#[derive(SystemParam)]
pub(crate) struct DressUpLive<'w, 's> {
    rooms: Option<ResMut<'w, DressUpRooms>>,
    items: Option<Res<'w, Items>>,
    commands: Option<Res<'w, NetCommands>>,
    spells: Option<Res<'w, crate::frames::action::Spells>>,
    enchants: Option<Res<'w, crate::items::Enchants>>,
    icons: Option<Res<'w, crate::units::entities::ItemDisplays>>,
    glows: Option<Res<'w, crate::units::entities::ItemGlows>>,
    /// The unit a rebuild dresses from: the player, whom the room draws.
    self_q: Query<'w, 's, &'static ObjectStore, With<SelfPlayer>>,
    guilds: Option<Res<'w, crate::frames::guild::GuildCache>>,
}

impl DressUpLive<'_, '_> {
    /// `pane`'s model edited now, a try-on's miss leaving its callback on `waits`.
    pub(crate) fn dress_up(
        &mut self,
        pane: Pane,
        intent: DressUpIntent,
        waits: Option<&mut RecordWaits>,
        actions: Option<&crate::frames::action::PlayerActions>,
        pane_is_player: bool,
    ) {
        let (Some(rooms), Some(items), Some(commands)) = (
            self.rooms.as_mut(),
            self.items.as_deref(),
            self.commands.as_deref(),
        ) else {
            return;
        };
        let spells = self.spells.as_deref();
        let store = self.self_q.single().ok();
        // The dual-wield answer reads the player only when the pane's unit is the active player (`0x5984ee`, `0x598530`, `0x5985a1`, `0x598612`).
        let can_dual_wield = pane_is_player
            && store.is_some()
            && crate::frames::items::can_dual_wield(actions, spells);
        let equip_bypass = |class: u32, subclass: u32, slot: u32| {
            crate::frames::items::equip_bypass_allows(actions, spells, class, subclass, slot)
        };
        let cat = DressUpCatalogs {
            items,
            commands,
            spells,
            enchants: self.enchants.as_deref(),
            icons: self.icons.as_deref(),
            glows: self.glows.as_deref(),
            can_dual_wield,
            equip_bypass: &equip_bypass,
        };
        let room = rooms.0.entry(pane).or_default();
        // The crest a tabard of `display` reads as the unit's guild has it now, with no ask
        // (`0x598445`-`0x5984ad`). `None` leaves the crest the model has: a display with no row
        // (`0x598445`) or no guild-emblem flag (`0x59844f`), no unit (`0x598475`), or a read that
        // fails (`0x7eada0`: guild 0, no record, or any design field unset, `0x7eadf9`-`0x7eae20`).
        let crest = |display: u32| {
            cat.icons?
                .catalog
                .get(display)?
                .takes_guild_emblem()
                .then_some(())?;
            let id = store?.0.player_guild_id();
            self.guilds.as_deref()?.cached_emblem(id)
        };
        if intent != DressUpIntent::Dress {
            // A tabard dressed now reads the crest now (`0x598402`), whatever the rebuild read.
            if room.apply(pane, intent, &cat, waits) == Some(TABARD) {
                if let Some(read) = room.worn[TABARD].and_then(|t| crest(t.display_id)) {
                    room.crest = Some(read);
                }
            }
            room.look = room.own.as_ref().map(|own| room_look(own, room));
            return;
        }
        room.apply(pane, intent, &cat, None);
        // The rebuild dresses the unit as it is now (`0x5989e0`), once: each worn item through
        // the try-on worker (`0x598bd2` → `0x5980d0`), whose record miss asks and leaves the
        // pane's callback (`0x5980fa`), which tries it on when it lands (`0x5980b0`).
        let Some(store) = store else {
            room.own = None;
            room.look = None;
            room.crest = None;
            return;
        };
        let glow = WornGlow {
            glows: cat.glows,
            enchants: cat.enchants,
            displays: cat.icons,
        };
        let own = own_look(store, items, &glow);
        if let Some(own) = own.as_ref() {
            room.seed_hands(store, items, own, &cat);
        }
        room.own = own;
        // The fresh model has no crest (`0x4f24d0` clears it); its tabard, if dressed, reads one.
        room.crest = room
            .own
            .as_ref()
            .and_then(|own| crest(own.equipment[TABARD].display_id));
        room.look = room.own.as_ref().map(|own| room_look(own, room));
        let mut waits = waits;
        for entry in own_entries(store) {
            if items.template_cached(entry).is_none() {
                let _ = items.ask_template(entry, 0, commands);
                if let Some(w) = waits.as_deref_mut() {
                    w.wait(entry, RecordWait::DressUp(pane), false);
                }
            }
        }
    }
}

/// The pane's record callback (`0x5980b0`): a found record tries the item on again with no enchants
/// (`0x5980b3`, `0x5980c4`), so an item first seen uncached glows with none.
pub(crate) fn record_callback(world: &mut World, entry: u32, landed: bool, pane: Pane) {
    if !landed {
        return;
    }
    // The pane's stored unit guid (`0x5984ee`) against the active player.
    let pane_is_player = {
        let unit = world
            .get_non_send_resource::<UiScript>()
            .and_then(|s| s.model_pane_unit(pane));
        let me = world
            .get_resource::<benilla_session::net::SelfGuid>()
            .and_then(|g| g.0);
        unit.is_some() && unit == me
    };
    let mut state = SystemState::<(
        DressUpLive,
        Option<NonSendMut<RecordWaits>>,
        Option<Res<crate::frames::action::PlayerActions>>,
    )>::new(world);
    let (mut live, mut waits, actions) = state.get_mut(world);
    live.dress_up(
        pane,
        DressUpIntent::TryOn(entry, [0; 4]),
        waits.as_deref_mut(),
        actions.as_deref(),
        pane_is_player,
    );
    state.apply(world);
}

pub(crate) struct DressUpUiPlugin;

impl Plugin for DressUpUiPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<DressUpRooms>()
            // The model frame's render (`0x960240`), in the UI render after every `OnUpdate`.
            .add_systems(
                PostUpdate,
                sync_dressup_booth
                    .in_set(crate::ui_host::portrait::PaneFeed)
                    .in_set(RenderStep::UiRender),
            );
    }
}

/// The panes go with the in-game UI, so a later VM's pane never inherits a model.
pub(crate) fn drop_rooms(world: &mut World) {
    if let Some(mut rooms) = world.get_resource_mut::<DressUpRooms>() {
        rooms.0.clear();
    }
}

/// The panes the booth draws, the dressing room's and the auction house's, in the order it picks.
const BOOTH_PANES: [&str; 2] = ["DressUpModel", "AuctionDressUpModel"];

/// The booth's render sync: the shown pane's model and facing, which 12340's model frame draws on
/// every frame render (`0x960240`); it reads the pane's model and writes no game state. A pane
/// that `SetCreature` gave a creature shows the record's display, dressed as its kind dresses one
/// ([`CreatureDress::of_pane`]: by its extra row when the row names a baked texture); else the
/// pane's room on the player.
pub(crate) fn sync_dressup_booth(
    script: Option<NonSend<UiScript>>,
    rooms: Option<Res<DressUpRooms>>,
    mut preview: ResMut<DressUpPreview>,
    names: Res<crate::units::names::NameCache>,
) {
    let Some(script) = script else {
        return;
    };
    let shown = BOOTH_PANES.iter().find_map(|name| {
        let (pane, yaw) = script.shown_model_pane(name)?;
        let dress = CreatureDress::of_pane(script.model_pane_kind(name));
        Some((pane, yaw, script.model_pane(name), dress))
    });
    if let Some((_, yaw, _, _)) = shown {
        // The stock rotate buttons set the yaw with `SetRotation`; the booth mirrors it.
        preview.yaw = yaw;
    }
    // A hidden pane draws nothing; its model stays as the verbs left it.
    let unit = shown.and_then(|(pane, _, model, dress)| {
        // `SetCreature` (`0x597960`), the first display of its cached record (`0x5979f0`).
        if let Some(entry) = model.as_ref().and_then(|m| m.creature) {
            let display_id = names
                .creature_record(entry)
                .map(|r| r.display_id)
                .filter(|&d| d != 0)?;
            return Some(PaneUnit {
                // Apart from the room's rebuilds: a creature and the player are two models.
                build: 1 << 63 | u64::from(model.as_ref().map_or(0, |m| m.creature_set)),
                what: PaneUnitKind::Creature { display_id, dress },
            });
        }
        let room = rooms.as_ref()?.0.get(&pane.bits()).filter(|r| r.open)?;
        // The model as its last rebuild dressed it, with the edits made since: no per-frame read
        // of the unit, which 12340's pane never makes.
        let look = room.look?;
        Some(PaneUnit {
            build: room.build & !(1 << 63),
            what: PaneUnitKind::Look(look),
        })
    });
    if preview.unit != unit {
        preview.unit = unit;
    }
}

/// The catalogs the dressing room reads an item's glow through, each optional: with no
/// `ItemGlows` nothing glows.
#[derive(Default, Clone, Copy)]
pub(crate) struct WornGlow<'a> {
    pub(crate) glows: Option<&'a crate::units::entities::ItemGlows>,
    pub(crate) enchants: Option<&'a crate::items::Enchants>,
    pub(crate) displays: Option<&'a crate::units::entities::ItemDisplays>,
}

impl WornGlow<'_> {
    /// The visual the pane hands its try-on worker for an item of `display` with `enchants`, in
    /// their order (`0x759050`, `0x597fc0`): 0 when the display's own ItemVisuals row suppresses
    /// them, as the worker clamps the `-1` (`0x598121`-`0x598127`), so a held item falls back to
    /// its own glow and a helm or a shoulder shows none; else the first enchant's with a visual;
    /// else 0. The world's own resolve of the rule ([`crate::units::entities::enchant_visual`]).
    fn visual(&self, display: u32, enchants: impl IntoIterator<Item = u32>) -> u32 {
        let Some(glows) = self.glows else {
            return 0;
        };
        let base = self
            .displays
            .and_then(|d| d.catalog.get(display))
            .map_or(0, |d| d.item_visual);
        crate::units::entities::enchant_visual(glows, self.enchants.map(|e| &e.0), base, enchants)
            .unwrap_or(0)
            .max(0) as u32
    }
}

/// The player's own look with the room's substitutions written in: the rebuild's look
/// ([`own_look`]) and the edits made since ([`room_look`]), as they were at one call.
#[cfg(test)]
fn player_look(
    store: &ObjectStore,
    room: &DressUpRoom,
    items: &Items,
    glow: &WornGlow<'_>,
) -> Option<FrameLook> {
    Some(room_look(&own_look(store, items, glow)?, room))
}

/// The slots a rebuild dresses (`0x598b50`-`0x598be3`): the helm and the cloak only when the
/// player's hide flags leave them shown (`0x598b54`, `0x598b6c`), and never the ranged slot 17
/// (`0x598bab`). The loop skips them before the try-on worker, so it neither dresses nor asks for
/// them; a late record can't land one.
fn rebuild_slots(store: &ObjectStore) -> impl Iterator<Item = u8> + '_ {
    let s = &store.0;
    LOOK_SLOTS.into_iter().filter(|&slot| match slot {
        0 => !s.player_hides_helm(),
        14 => !s.player_hides_cloak(),
        17 => false,
        _ => true,
    })
}

/// The item entries the player wears in the slots a rebuild dresses ([`rebuild_slots`]).
fn own_entries(store: &ObjectStore) -> impl Iterator<Item = u32> + '_ {
    rebuild_slots(store)
        .filter_map(|slot| store.0.player_visible_item_entry(slot).filter(|e| *e != 0))
}

/// The player's own look as a rebuild dresses it (`0x5989e0`), on the player's native display:
/// the pane's model maker builds the unit's `UNIT_FIELD_NATIVEDISPLAYID` model
/// (`[unit+0xd0]+0xf8`, `0x597e1a`-`0x597e20`), never its current one, so a morph or a form
/// shows the player as they are. The look's race and class are `UNIT_FIELD_BYTES_0`'s bytes 0 and
/// 1 (`[unit+0xd0]+0x44`, `+0x45`, `0x598a64`, `0x598a7e`), but its sex is the player's own copy,
/// `PLAYER_BYTES_3` byte 0 (`[unit+0x1008]+0x1c`, `0x598a74`), never `UNIT_FIELD_BYTES_0`'s
/// gender, which a server may set to a morph's model (a wolf's is 2, which names no skin), and the
/// rest is `PLAYER_BYTES` and `PLAYER_BYTES_2` (`+0x14`-`+0x18`, `0x598a88`-`0x598ab0`). An item
/// whose record isn't cached is left out; its ask lands it later through the pane's callback.
fn own_look(store: &ObjectStore, items: &Items, glow: &WornGlow<'_>) -> Option<FrameLook> {
    let s = &store.0;
    let mut equipment = [CharEnumItem::default(); 19];
    // Hidden in the world, hidden here, and no ranged weapon ([`rebuild_slots`]). A try-on gates
    // on nothing.
    for slot in rebuild_slots(store) {
        let idx = slot as usize;
        let Some(entry) = s.player_visible_item_entry(slot).filter(|e| *e != 0) else {
            continue;
        };
        // The visible-item field carries an item entry; the display id is on its template. Its
        // glow is the visible item's visual (`0x598bc9` → `0x759050`): the permanent enchant's,
        // then the temporary's, unless the display's own row suppresses both.
        if let Some(t) = items.template_cached(entry) {
            let enchants = (0..2u8).filter_map(|j| s.player_visible_item_enchant(slot, j));
            equipment[idx] = CharEnumItem {
                display_id: t.display_info_id,
                inventory_type: t.inventory_type as u8,
                enchant_visual: glow.visual(t.display_info_id, enchants),
            };
        }
    }
    let display_id = u32::try_from(s.unit_native_displayid()?)
        .ok()
        .filter(|&d| d != 0)?;
    Some(FrameLook {
        display_id,
        race: s.unit_race()?,
        // An absent field is 0 (a server leaves an all-zero field out of the create mask).
        sex: s.player_gender_byte().unwrap_or(0),
        class: s.unit_class().unwrap_or(0),
        skin: s.player_skin().unwrap_or(0),
        face: s.player_face().unwrap_or(0),
        hair_style: s.player_hair_style().unwrap_or(0),
        hair_color: s.player_hair_color().unwrap_or(0),
        facial_hair: s.player_facial_hair().unwrap_or(0),
        held: FrameLook::drawn_held(&equipment),
        equipment,
        bags_quiver: None,
        // [`room_look`] stamps the crest in ([`DressUpRoom::crest`]).
        emblem: None,
    })
}

/// The pane's model now: the rebuild's look with the room's edits written in. A substitution wins
/// over the player's own piece; after `Undress` the player's own pieces are off, the hand lanes
/// too (`0x597bfa`, `0x597c35`). A hand draws what its last try-on put there (`0x59871e`), never the
/// hand struct's reset facts (`0x598be9`).
fn room_look(own: &FrameLook, room: &DressUpRoom) -> FrameLook {
    let mut equipment = [CharEnumItem::default(); 19];
    for slot in LOOK_SLOTS {
        let idx = slot as usize;
        equipment[idx] = if HELD_SLOTS.contains(&idx) {
            room.worn[idx].unwrap_or_default()
        } else {
            match room.worn[idx] {
                Some(worn) => worn,
                None if room.bare => CharEnumItem::default(),
                None => own.equipment[idx],
            }
        };
    }
    FrameLook {
        held: FrameLook::drawn_held(&equipment),
        equipment,
        emblem: room.crest,
        ..*own
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use benilla_protocol::{ItemInfo, ObjectFields};

    use crate::items::test_template;
    use benilla_session::net::ClientCommand;

    /// A human male self-player wearing `entries` (slot, item entry).
    fn player(entries: &[(u8, u32)]) -> ObjectStore {
        player_with(entries, &[])
    }

    /// [`player`] with `extra` fields written over it.
    fn player_with(entries: &[(u8, u32)], extra: &[(u16, u32)]) -> ObjectStore {
        use benilla_protocol::field::{
            FIELD_PLAYER_BYTES, FIELD_UNIT_BYTES_0, FIELD_UNIT_DISPLAYID,
            FIELD_UNIT_NATIVEDISPLAYID,
        };
        let mut pairs = vec![
            (FIELD_UNIT_BYTES_0, 1 | 1 << 8), // race 1 (human), class 1, gender 0 (male)
            (FIELD_PLAYER_BYTES, 3 | 4 << 8), // skin 3, face 4, hair 0, hair colour 0
            (FIELD_UNIT_DISPLAYID, 49),
            (FIELD_UNIT_NATIVEDISPLAYID, 49),
        ];
        for (slot, entry) in entries {
            pairs.push((
                benilla_protocol::field::player_visible_item_entry_field(*slot),
                *entry,
            ));
        }
        pairs.extend_from_slice(extra);
        ObjectStore(ObjectFields::from_pairs(&pairs))
    }

    fn commands() -> (NetCommands, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (NetCommands(tx), rx)
    }

    const PANE: Pane = 7;

    fn no_bypass(_: u32, _: u32, _: u32) -> bool {
        false
    }

    fn plain_cat<'a>(items: &'a Items, commands: &'a NetCommands) -> DressUpCatalogs<'a> {
        DressUpCatalogs {
            items,
            commands,
            spells: None,
            enchants: None,
            icons: None,
            glows: None,
            can_dual_wield: false,
            equip_bypass: &no_bypass,
        }
    }

    /// The rebuild from `store` with its own hands seeded, as `DressUpLive::dress_up` does.
    fn dress_room(
        room: &mut DressUpRoom,
        store: &ObjectStore,
        items: &Items,
        glow: &WornGlow<'_>,
        cat: &DressUpCatalogs<'_>,
    ) {
        room.apply(PANE, DressUpIntent::Dress, cat, None);
        if let Some(own) = own_look(store, items, glow) {
            room.seed_hands(store, items, &own, cat);
        }
    }

    /// One edit of [`PANE`]'s model with no catalogs and no callback list.
    fn edit(room: &mut DressUpRoom, items: &Items, cmds: &NetCommands, intent: DressUpIntent) {
        let cat = plain_cat(items, cmds);
        room.apply(PANE, intent, &cat, None);
    }

    fn worn(name: &str, display_info_id: u32, inventory_type: u32) -> ItemInfo {
        let (class, subclass) = match inventory_type {
            13 | 21 | 22 => (2, 7),
            17 => (2, 8),
            15 | 25 | 26 => (2, 2),
            14 | 23 => (4, 0),
            _ => (0, 0),
        };
        ItemInfo {
            class,
            subclass,
            display_info_id,
            inventory_type,
            ..test_template(name)
        }
    }

    #[test]
    fn a_try_on_substitutes_only_its_own_slot() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        // Worn: a chest (slot 4) and a sword in the main hand (slot 15).
        items.insert_template(1000, Some(worn("Worn Chest", 5000, 5)));
        items.insert_template(1500, Some(worn("Worn Sword", 5500, 21)));
        // Tried on: a different chest.
        items.insert_template(2000, Some(worn("Shiny Chest", 7000, 5)));
        let store = player(&[(4, 1000), (15, 1500)]);

        let mut room = DressUpRoom::default();
        let cat = plain_cat(&items, &cmds);
        dress_room(&mut room, &store, &items, &WornGlow::default(), &cat);
        edit(&mut room, &items, &cmds, DressUpIntent::TryOn(2000, [0; 4]));

        let look = player_look(&store, &room, &items, &WornGlow::default()).expect("a look");
        assert_eq!(
            look.equipment[4].display_id, 7000,
            "the tried-on chest shows"
        );
        assert_eq!(
            look.equipment[15].display_id, 5500,
            "the sword the player is actually holding is untouched"
        );
        assert_eq!(look.race, 1);
        assert_eq!(look.sex, 0);
        assert_eq!((look.skin, look.face), (3, 4));
        assert_eq!(look.display_id, 49, "the player's own body");
    }

    /// Reset is `DressUpModel:Dress()`; a pane with no model yet takes no try-on (`0x598112`).
    #[test]
    fn reset_drops_substitutions_and_a_pane_with_no_model_takes_nothing() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        items.insert_template(1000, Some(worn("Worn Chest", 5000, 5)));
        items.insert_template(2000, Some(worn("Shiny Chest", 7000, 5)));
        let store = player(&[(4, 1000)]);

        let mut room = DressUpRoom::default();
        edit(&mut room, &items, &cmds, DressUpIntent::TryOn(2000, [0; 4]));
        edit(&mut room, &items, &cmds, DressUpIntent::Undress);
        assert!(
            !room.open && !room.bare && room.worn.iter().all(Option::is_none),
            "no model: the try-on and the undress are no-ops"
        );

        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        edit(&mut room, &items, &cmds, DressUpIntent::TryOn(2000, [0; 4]));
        assert_eq!(
            player_look(&store, &room, &items, &WornGlow::default())
                .unwrap()
                .equipment[4]
                .display_id,
            7000
        );

        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        assert_eq!(
            player_look(&store, &room, &items, &WornGlow::default())
                .unwrap()
                .equipment[4]
                .display_id,
            5000,
            "Reset puts the player's own chest back on"
        );
    }

    #[test]
    fn undress_strips_the_body_and_the_hands_and_a_try_on_lands_on_the_bare_body() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        items.insert_template(1000, Some(worn("Worn Chest", 5000, 5)));
        items.insert_template(2000, Some(worn("Shiny Chest", 7000, 5)));
        items.insert_template(3000, Some(worn("Sword", 6000, 13)));
        items.insert_template(4000, Some(worn("Worn Helm", 8000, 1)));
        let store = player(&[(4, 1000), (15, 3000), (0, 4000)]);

        let mut room = DressUpRoom::default();
        let cat = plain_cat(&items, &cmds);
        dress_room(&mut room, &store, &items, &WornGlow::default(), &cat);
        edit(&mut room, &items, &cmds, DressUpIntent::TryOn(2000, [0; 4]));
        edit(&mut room, &items, &cmds, DressUpIntent::Undress);
        let look = player_look(&store, &room, &items, &WornGlow::default()).unwrap();
        assert_eq!(look.equipment[4].display_id, 0, "the tried-on chest is off");
        assert_eq!(look.equipment[0].display_id, 0, "the worn helm is off");
        assert_eq!(
            look.equipment[15].display_id, 0,
            "the sword leaves the hand with the lanes (`0x597bfa`)"
        );

        edit(&mut room, &items, &cmds, DressUpIntent::TryOn(2000, [0; 4]));
        let look = player_look(&store, &room, &items, &WornGlow::default()).unwrap();
        assert_eq!(
            look.equipment[4].display_id, 7000,
            "a try-on lands on the bare body"
        );
        assert_eq!(
            look.equipment[0].display_id, 0,
            "…which stays bare elsewhere"
        );

        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        let look = player_look(&store, &room, &items, &WornGlow::default()).unwrap();
        assert_eq!(
            look.equipment[4].display_id, 5000,
            "Dress puts the player's own chest back"
        );
        assert_eq!(look.equipment[0].display_id, 8000);
    }

    /// `Undress` at the model (`0x597ba0`): the twelve component slots off (`0x597bc0`) and both
    /// stored hands cleared (`0x597bfa`, `0x597c35`), the player's own and tried-on alike, so the
    /// frame's unit holds nothing; a later `Dress` gives back the player's own pair.
    #[test]
    fn undress_clears_the_twelve_bodyslots_and_both_hands() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        let body = [
            (0u8, 1, 8000u32),
            (2, 3, 8100),
            (3, 4, 8200),
            (4, 5, 8300),
            (5, 6, 8400),
            (6, 7, 8500),
            (7, 8, 8600),
            (8, 9, 8700),
            (9, 10, 8800),
            (14, 16, 8900),
            (18, 19, 9000),
        ];
        let mut worn_entries = Vec::new();
        for (slot, inv, display) in body {
            let entry = 1000 + u32::from(slot);
            items.insert_template(entry, Some(worn("Piece", display, inv)));
            worn_entries.push((slot, entry));
        }
        items.insert_template(1500, Some(worn("Sword", 5500, 13)));
        items.insert_template(1600, Some(worn("Shield", 5600, 14)));
        items.insert_template(2600, Some(worn("Tried Dagger", 7600, 22)));
        worn_entries.extend([(15, 1500), (16, 1600)]);
        let store = player(&worn_entries);

        let mut room = DressUpRoom::default();
        let cat = plain_cat(&items, &cmds);
        dress_room(&mut room, &store, &items, &WornGlow::default(), &cat);
        let look = player_look(&store, &room, &items, &WornGlow::default()).unwrap();
        assert!(
            look.held[0].is_some() && look.held[1].is_some(),
            "both hands held at first"
        );

        edit(&mut room, &items, &cmds, DressUpIntent::TryOn(2600, [0; 4]));
        edit(&mut room, &items, &cmds, DressUpIntent::Undress);
        let look = player_look(&store, &room, &items, &WornGlow::default()).unwrap();
        for slot in LOOK_SLOTS {
            assert_eq!(
                look.equipment[slot as usize].display_id, 0,
                "slot {slot} off"
            );
        }
        assert_eq!(
            look.held, [None; 3],
            "neither hand holds anything, own or tried on"
        );

        dress_room(&mut room, &store, &items, &WornGlow::default(), &cat);
        let look = player_look(&store, &room, &items, &WornGlow::default()).unwrap();
        let held: Vec<_> = look
            .held
            .iter()
            .flatten()
            .map(|(i, _)| i.display_id)
            .collect();
        assert_eq!(held, [5500, 5600], "Dress gives the player's own pair back");
    }

    /// A worn item glows with its visible item's visual (`0x598bc9` → `0x759050`): none passed
    /// when its display's own ItemVisuals row exists (`0x7590a7`), so a held item glows its own
    /// and a helm nothing; else the permanent enchant's visual (`+0x04`), else the temporary's
    /// (`+0x06`), an enchant whose row has none walked past (`0x7590e9`); else none. The display
    /// test is the row's, not a nonzero id. A try-on reads its link's enchants by the same rule
    /// (`0x597fc0`).
    #[test]
    fn the_dressing_rooms_worn_items_glow_by_their_own_row_then_permanent_then_temporary_enchant() {
        use benilla_protocol::field::player_visible_item_entry_field;
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        // 5500 names visual row 25; 5600 and 8000 none; 5700 names 99, which is no row.
        items.insert_template(1500, Some(worn("Glowing Sword", 5500, 13)));
        items.insert_template(1600, Some(worn("Plain Dagger", 5600, 22)));
        items.insert_template(1700, Some(worn("Odd Sword", 5700, 13)));
        items.insert_template(4000, Some(worn("Helm", 8000, 1)));
        let displays = crate::units::entities::ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(
                [(5500, 25), (5600, 0), (5700, 99), (8000, 0)]
                    .into_iter()
                    .map(|(id, item_visual)| {
                        (
                            id,
                            benilla_formats::ItemDisplay {
                                item_visual,
                                ..Default::default()
                            },
                        )
                    })
                    .collect(),
            ),
        );
        let glows = crate::units::entities::ItemGlows::rows_for_tests(&[25, 61, 62]);
        // Enchant 1 glows 61, 2 glows 62, 3 has no visual.
        let enchants = crate::items::Enchants(
            benilla_formats::EnchantCatalog::from_rows(
                [(1, 61), (2, 62)].into_iter().collect(),
                Default::default(),
                Default::default(),
            ),
            Default::default(),
        );
        let glow = WornGlow {
            glows: Some(&glows),
            enchants: Some(&enchants),
            displays: Some(&displays),
        };
        let mut room = DressUpRoom::default();
        let seed_cat = plain_cat(&items, &cmds);
        // (slot, entry, permanent, temporary) → the visual handed on.
        let mut worn_with = |slot: u8, entry: u32, perm: u32, temp: u32| {
            let store = player_with(
                &[(slot, entry)],
                &[(
                    player_visible_item_entry_field(slot) + 1,
                    perm | (temp << 16),
                )],
            );
            dress_room(&mut room, &store, &items, &glow, &seed_cat);
            player_look(&store, &room, &items, &glow).unwrap().equipment[slot as usize]
                .enchant_visual
        };
        assert_eq!(
            worn_with(15, 1500, 1, 2),
            0,
            "its own row suppresses both enchants"
        );
        assert_eq!(worn_with(16, 1600, 1, 2), 61, "the permanent enchant first");
        assert_eq!(worn_with(16, 1600, 0, 2), 62, "then the temporary");
        assert_eq!(
            worn_with(16, 1600, 3, 2),
            62,
            "an enchant with no visual is walked past"
        );
        assert_eq!(worn_with(16, 1600, 0, 0), 0, "no enchant: none");
        assert_eq!(
            worn_with(15, 1700, 1, 0),
            61,
            "an id that names no row suppresses nothing"
        );
        assert_eq!(
            worn_with(0, 4000, 2, 0),
            62,
            "a helm takes the enchant's too"
        );
        assert_eq!(
            worn_with(15, 1500, 0, 0),
            0,
            "the held glow then falls back to the display's own"
        );

        // A try-on by link: the same rule over the link's enchants.
        let no_bypass = |_: u32, _: u32, _: u32| false;
        let cat = DressUpCatalogs {
            items: &items,
            commands: &cmds,
            spells: None,
            enchants: Some(&enchants),
            icons: Some(&displays),
            glows: Some(&glows),
            can_dual_wield: true,
            equip_bypass: &no_bypass,
        };
        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        room.apply(PANE, DressUpIntent::TryOn(1700, [3, 1, 0, 0]), &cat, None);
        room.apply(PANE, DressUpIntent::TryOn(1600, [0, 2, 0, 0]), &cat, None);
        let tried = |room: &DressUpRoom, slot: usize| room.worn[slot].map(|i| i.enchant_visual);
        assert_eq!(
            tried(&room, 15),
            Some(61),
            "a display id with no row lets the link's enchant through"
        );
        assert_eq!(tried(&room, 16), Some(62));
        room.apply(PANE, DressUpIntent::TryOn(1500, [1, 0, 0, 0]), &cat, None);
        assert_eq!(tried(&room, 15), Some(0), "its own row wins");
    }

    /// A chat-linked item usually misses the cache on the first click: the ask leaves inside the
    /// call with the pane's callback (`0x5980fa`), a `Dress` in between cancels nothing, and the
    /// callback's try-on carries no enchants (`0x5980c4`).
    #[test]
    fn an_unknown_item_asks_in_the_call_and_lands_by_its_callback() {
        let (cmds, rx) = commands();
        let mut items = Items::default();
        items.insert_template(1000, Some(worn("Worn Chest", 5000, 5)));
        let store = player(&[(4, 1000)]);
        fn cat<'a>(items: &'a Items, commands: &'a NetCommands) -> DressUpCatalogs<'a> {
            DressUpCatalogs {
                items,
                commands,
                spells: None,
                enchants: None,
                icons: None,
                glows: None,
                can_dual_wield: false,
                equip_bypass: &no_bypass,
            }
        }

        let mut room = DressUpRoom::default();
        let mut waits = RecordWaits::default();
        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        room.apply(
            PANE,
            DressUpIntent::TryOn(2000, [5, 0, 0, 0]),
            &cat(&items, &cmds),
            Some(&mut waits),
        );
        let asks = rx
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::ItemQuery { entry: 2000, .. }))
            .count();
        assert_eq!(asks, 1, "the ask left inside the call");
        assert_eq!(waits.waiting(), &[(2000, RecordWait::DressUp(PANE))]);
        assert_eq!(
            player_look(&store, &room, &items, &WornGlow::default())
                .unwrap()
                .equipment[4]
                .display_id,
            5000,
            "until it lands, the player's own gear is what shows"
        );
        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        assert_eq!(waits.waiting().len(), 1, "a rebuild cancels no callback");

        items.insert_template(2000, Some(worn("Shiny Chest", 7000, 5)));
        for wait in waits.take(2000) {
            assert_eq!(wait, RecordWait::DressUp(PANE));
            room.apply(
                PANE,
                DressUpIntent::TryOn(2000, [0; 4]),
                &cat(&items, &cmds),
                Some(&mut waits),
            );
        }
        assert_eq!(
            player_look(&store, &room, &items, &WornGlow::default())
                .unwrap()
                .equipment[4],
            CharEnumItem {
                display_id: 7000,
                inventory_type: 5,
                enchant_visual: 0,
            },
            "the answer landing is what makes it show"
        );
        assert!(waits.waiting().is_empty());
    }

    #[test]
    fn a_non_worn_item_previews_nothing_and_does_not_linger() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        items.insert_template(3000, Some(worn("Healing Potion", 9000, 0)));
        let mut room = DressUpRoom::default();
        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        edit(&mut room, &items, &cmds, DressUpIntent::TryOn(3000, [0; 4]));
        assert!(
            room.worn.iter().all(Option::is_none),
            "resolved, just not worn anywhere"
        );
    }

    /// A bow takes the off lane and clears the main; a crossbow takes the main and clears the off.
    #[test]
    fn a_tried_on_ranged_weapon_takes_a_hand_and_clears_the_melee_pair() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        items.insert_template(1500, Some(worn("Worn Sword", 5500, 21))); // WEAPONMAINHAND
        items.insert_template(1600, Some(worn("Worn Shield", 5600, 14))); // SHIELD
        items.insert_template(2500, Some(worn("Short Bow", 8500, 15))); // RANGED
        items.insert_template(2600, Some(worn("Crossbow", 8600, 26))); // RANGEDRIGHT
        let store = player(&[(15, 1500), (16, 1600)]);

        let cat = plain_cat(&items, &cmds);
        for (item, display, what) in [(2500u32, 8500u32, "bow"), (2600, 8600, "crossbow")] {
            let mut room = DressUpRoom::default();
            dress_room(&mut room, &store, &items, &WornGlow::default(), &cat);
            edit(&mut room, &items, &cmds, DressUpIntent::TryOn(item, [0; 4]));

            let look = player_look(&store, &room, &items, &WornGlow::default()).expect("a look");
            assert_eq!(
                look.equipment[17].display_id, display,
                "the {what} is in the ranged slot, which is what puts it in a hand"
            );
            assert_eq!(
                (look.equipment[15].display_id, look.equipment[16].display_id),
                (0, 0),
                "…and a ranged weapon coexists with neither melee lane"
            );
        }
    }

    /// The booth is melee-drawn ([`held_lanes`]); a ranged weapon shows only while ranged-drawn.
    #[test]
    fn a_worn_ranged_weapon_is_not_shown_until_it_is_tried_on() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        items.insert_template(1500, Some(worn("Worn Sword", 5500, 21)));
        items.insert_template(1700, Some(worn("Worn Bow", 5700, 15)));
        let store = player(&[(15, 1500), (17, 1700)]);

        let mut room = DressUpRoom::default();
        let cat = plain_cat(&items, &cmds);
        dress_room(&mut room, &store, &items, &WornGlow::default(), &cat);
        let look = player_look(&store, &room, &items, &WornGlow::default()).expect("a look");
        assert_eq!(
            look.equipment[17].display_id, 0,
            "the worn bow stays stowed"
        );
        assert_eq!(look.equipment[15].display_id, 5500, "the sword is in hand");
    }

    /// Eviction follows try-on order: a two-hander after a bow evicts the bow.
    #[test]
    fn a_later_melee_try_on_evicts_the_ranged_one() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        items.insert_template(2500, Some(worn("Short Bow", 8500, 15)));
        items.insert_template(2700, Some(worn("Great Axe", 8700, 17))); // TWOHAND
        let store = player(&[]);

        let mut room = DressUpRoom::default();
        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        edit(&mut room, &items, &cmds, DressUpIntent::TryOn(2500, [0; 4]));
        edit(&mut room, &items, &cmds, DressUpIntent::TryOn(2700, [0; 4]));

        let look = player_look(&store, &room, &items, &WornGlow::default()).expect("a look");
        assert_eq!(look.equipment[15].display_id, 8700, "the axe is in hand");
        assert_eq!(look.equipment[17].display_id, 0, "…and the bow is gone");
    }

    #[test]
    fn a_shield_coexists_with_a_one_hander_but_not_with_a_two_hander() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        items.insert_template(1500, Some(worn("Worn Sword", 5500, 21)));
        items.insert_template(1550, Some(worn("Worn Axe", 5550, 17))); // TWOHAND
        items.insert_template(1600, Some(worn("Bright Shield", 5600, 14)));

        let cat = plain_cat(&items, &cmds);
        for (store, main, what) in [
            (player(&[(15, 1500)]), 5500, "the one-hander stays"),
            (player(&[(15, 1550)]), 0, "the two-hander is evicted"),
        ] {
            let mut room = DressUpRoom::default();
            dress_room(&mut room, &store, &items, &WornGlow::default(), &cat);
            edit(&mut room, &items, &cmds, DressUpIntent::TryOn(1600, [0; 4]));

            let look = player_look(&store, &room, &items, &WornGlow::default()).unwrap();
            assert_eq!(look.equipment[15].display_id, main, "{what}");
            assert_eq!(look.equipment[16].display_id, 5600, "beside the shield");
        }
    }

    /// Two two-handers stay only while a bypass spell allows one in the off hand (`0x597c5d`).
    #[test]
    fn two_two_handers_stay_in_both_hands_only_with_the_spell() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        items.insert_template(1550, Some(worn("First Greatsword", 5550, 17)));
        items.insert_template(1551, Some(worn("Second Greatsword", 5551, 17)));
        let store = player(&[]);
        let mut displays = crate::units::entities::ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(Default::default()),
        );
        for entry in [1550u32, 1551] {
            displays.item_dbc.insert(
                entry,
                benilla_formats::ItemDbcRow {
                    class: 2,
                    subclass: 8,
                    inventory_type: 17,
                    ..Default::default()
                },
            );
        }
        let tg = |class: u32, subclass: u32, slot: u32| class == 2 && subclass == 8 && slot == 16;
        let none = |_: u32, _: u32, _: u32| false;
        for (bypass, keep_both) in [
            (&tg as &dyn Fn(u32, u32, u32) -> bool, true),
            (&none as &dyn Fn(u32, u32, u32) -> bool, false),
        ] {
            let cat = DressUpCatalogs {
                items: &items,
                commands: &cmds,
                spells: None,
                enchants: None,
                icons: Some(&displays),
                glows: None,
                can_dual_wield: false,
                equip_bypass: bypass,
            };
            let mut room = DressUpRoom::default();
            dress_room(&mut room, &store, &items, &WornGlow::default(), &cat);
            room.apply(PANE, DressUpIntent::TryOn(1550, [0; 4]), &cat, None);
            room.apply(PANE, DressUpIntent::TryOn(1551, [0; 4]), &cat, None);
            let look = player_look(&store, &room, &items, &WornGlow::default()).unwrap();
            let (main, off) = (look.equipment[15].display_id, look.equipment[16].display_id);
            if keep_both {
                assert_eq!((main, off), (5550, 5551), "Titan's Grip keeps both");
            } else {
                assert_eq!((main, off), (5551, 0), "no spell: the second replaces");
            }
        }
    }

    /// An off-hand one-hander is `INVTYPE_WEAPON` 13, which [`equip_slot`] maps to the main hand;
    /// each lane keeps its own item beside an unrelated try-on, for every off-lane type.
    #[test]
    fn a_dual_wielded_pair_keeps_both_hands() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        items.insert_template(1500, Some(worn("Main Sword", 5500, 13))); // INVTYPE_WEAPON
        items.insert_template(2000, Some(worn("Shiny Boots", 7000, 8))); // FEET, the try-on

        for (entry, display, inv, what) in [
            (1600u32, 5600u32, 13u32, "a second one-hander"),
            (1601, 5601, 22, "an off-hand-only weapon"),
            (1602, 5602, 23, "a held-in-off-hand"),
            (1603, 5603, 14, "a shield"),
        ] {
            items.insert_template(entry, Some(worn("Off Hand", display, inv)));
            let store = player(&[(15, 1500), (16, entry)]);

            let cat = DressUpCatalogs {
                items: &items,
                commands: &cmds,
                spells: None,
                enchants: None,
                icons: None,
                glows: None,
                can_dual_wield: true,
                equip_bypass: &no_bypass,
            };
            let mut room = DressUpRoom::default();
            dress_room(&mut room, &store, &items, &WornGlow::default(), &cat);
            edit(&mut room, &items, &cmds, DressUpIntent::TryOn(2000, [0; 4]));

            let look = player_look(&store, &room, &items, &WornGlow::default()).expect("a look");
            assert_eq!(look.equipment[7].display_id, 7000, "the boots went on");
            assert_eq!(
                (look.equipment[15].display_id, look.equipment[16].display_id),
                (5500, display),
                "the main hand keeps its sword beside {what}"
            );
        }
    }

    /// The room inherits hide-helm and hide-cloak through the clone (`SetUnit`, copying display
    /// pointers); a try-on overrides them.
    #[test]
    fn a_hidden_helm_stays_hidden_on_the_mannequin_until_one_is_tried_on() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        items.insert_template(1000, Some(worn("Worn Helm", 5000, 1)));
        items.insert_template(1100, Some(worn("Worn Cloak", 5100, 16)));
        items.insert_template(1200, Some(worn("Worn Chest", 5200, 5)));
        items.insert_template(2000, Some(worn("Shiny Helm", 7000, 1)));
        // `PLAYER_FLAGS` carrying HIDE_HELM 0x400 | HIDE_CLOAK 0x800.
        let mut store = player(&[(0, 1000), (14, 1100), (4, 1200)]);
        store.0.merge(ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_PLAYER_FLAGS,
            0x400 | 0x800,
        )]));

        let mut room = DressUpRoom::default();
        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        let look = player_look(&store, &room, &items, &WornGlow::default()).expect("a look");
        assert_eq!(
            look.equipment[0].display_id, 0,
            "the player's own helm is hidden"
        );
        assert_eq!(look.equipment[14].display_id, 0, "and so is their cloak");
        assert_eq!(
            look.equipment[4].display_id, 5200,
            "everything else they are wearing is untouched"
        );

        // The reference's `TryOn` path never tests the flag.
        edit(&mut room, &items, &cmds, DressUpIntent::TryOn(2000, [0; 4]));
        let look = player_look(&store, &room, &items, &WornGlow::default()).expect("a look");
        assert_eq!(
            look.equipment[0].display_id, 7000,
            "the tried-on helm previews regardless of the preference"
        );

        // Reset drops the substitution: bare-headed again.
        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        let look = player_look(&store, &room, &items, &WornGlow::default()).expect("a look");
        assert_eq!(
            look.equipment[0].display_id, 0,
            "Reset re-clones the hidden helm away"
        );
    }

    /// The pane's model maker builds the player's native display (`UNIT_FIELD_NATIVEDISPLAYID`,
    /// `[unit+0xd0]+0xf8`, `0x597e1a`-`0x597e20`), not the one it is shown in: a morphed player
    /// stands in the dressing room as themselves.
    #[test]
    fn the_dressing_room_body_is_the_native_display() {
        use benilla_protocol::field::{FIELD_UNIT_DISPLAYID, FIELD_UNIT_NATIVEDISPLAYID};
        let (cmds, _rx) = commands();
        let items = Items::default();
        let mut room = DressUpRoom::default();
        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        let mut store = player(&[]);
        store.0 = ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_BYTES_0, 1 | 1 << 8),
            (FIELD_UNIT_DISPLAYID, 2000), // a morph
            (FIELD_UNIT_NATIVEDISPLAYID, 49),
        ]);
        let look = player_look(&store, &room, &items, &WornGlow::default()).expect("a look");
        assert_eq!(look.display_id, 49, "the native body, not the morph");
    }

    /// A morph leaves the room's body its own: the server sets `UNIT_FIELD_BYTES_0`'s gender to the
    /// morph model's (a wolf's, 2, at `.morph target 31049`), but the room reads the player's own
    /// copy in `PLAYER_BYTES_3` (`[unit+0x1008]+0x1c`, `0x598a74`). So, on the stock tables, the
    /// native body's composite has its base skin and the worn robe's textures, where a sex of 2
    /// names no skin row and the body would draw untextured.
    #[test]
    fn a_morphed_players_room_body_has_its_skin_and_worn_items_textured() {
        use benilla_protocol::field::{
            FIELD_PLAYER_BYTES, FIELD_PLAYER_BYTES_3, FIELD_UNIT_BYTES_0, FIELD_UNIT_DISPLAYID,
        };
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        // The test character's robe (item 56) at its stock display.
        items.insert_template(56, Some(worn("Apprentice's Robe", 12647, 20)));
        let mut room = DressUpRoom::default();
        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        let store = player_with(
            &[(4, 56)],
            &[
                // A gnome (race 7), class 8; the morph's gender 2 in byte 2.
                (FIELD_UNIT_BYTES_0, 7 | 8 << 8 | 2 << 16),
                (FIELD_UNIT_DISPLAYID, 31049), // the morph: a wolf
                (FIELD_PLAYER_BYTES_3, 0),     // the player's own gender: male
                (FIELD_PLAYER_BYTES, 0),       // skin, face, hair 0: the test character's
            ],
        );
        let look = player_look(&store, &room, &items, &WornGlow::default()).expect("a look");
        assert_eq!(look.display_id, 49, "the native body, not the morph");
        assert_eq!(
            (look.race, look.sex),
            (7, 0),
            "the player's own sex, not the morph's"
        );
        // A female player under the same morph: the byte itself, not a constant.
        let female = player_with(
            &[(4, 56)],
            &[
                (FIELD_UNIT_BYTES_0, 7 | 8 << 8 | 2 << 16),
                (FIELD_UNIT_DISPLAYID, 31049),
                (FIELD_PLAYER_BYTES_3, 1),
                (FIELD_PLAYER_BYTES, 0),
            ],
        );
        let her = player_look(&female, &room, &items, &WornGlow::default()).expect("a look");
        assert_eq!(her.sex, 1, "a female player's room body stays female");

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let tables = benilla_formats::CharSections::load(&mut chain).expect("CharSections");
        let displays = benilla_formats::load_item_display_catalog(&mut chain).expect("items");
        let mut worn_rows: [Option<&benilla_formats::ItemDisplay>; 8] = [None; 8];
        // The armor composite's slots and their body-slot index (shirt to tabard).
        let composite = [
            (3u8, 0usize),
            (4, 1),
            (5, 2),
            (6, 3),
            (7, 4),
            (8, 5),
            (9, 6),
            (18, 7),
        ];
        for (slot, idx) in composite {
            let id = look.equipment[usize::from(slot)].display_id;
            if id != 0 {
                worn_rows[idx] = displays.get(id);
            }
        }
        let plan = tables
            .composite_plan(
                look.race,
                look.sex,
                look.skin,
                look.face,
                look.facial_hair,
                look.hair_style,
                look.hair_color,
                worn_rows,
                look.emblem,
                false,
            )
            .expect("the body has a skin row to composite");
        let mut read = Vec::new();
        plan.run(64, |path| {
            read.push(path.to_ascii_lowercase());
            let name = path.replace('/', "\\");
            let bytes = chain.read_file(&name)?;
            benilla_formats::blp_bytes_to_mip_chain(&bytes)
        })
        .expect("the composite runs");
        assert!(
            read.iter()
                .any(|p| p.starts_with("character\\gnome\\male\\gnomemaleskin")),
            "the gnome's own skin is read: {read:?}"
        );
        assert!(
            read.iter().any(|p| p.contains("texturecomponents")),
            "the worn robe's textures are read: {read:?}"
        );
    }

    /// The pane's dress hangs the player's worn weapons in their hands, drawn whatever the
    /// player's sheath (`0x598b84`-`0x598be3`: slots 15 and 16 passed as their hands to the
    /// try-on worker, `0x5984df`-`0x598763`): the main hand right, a shield on its forearm point;
    /// and it skips the ranged slot (`0x598bab`), which shows only once tried on.
    #[test]
    fn the_dressing_rooms_worn_weapons_are_drawn_in_their_hands_and_its_ranged_is_left_out() {
        use crate::units::entities::attach_id::{HAND_LEFT, HAND_RIGHT, SHIELD};
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        items.insert_template(1500, Some(worn("Worn Sword", 5500, 21)));
        items.insert_template(1600, Some(worn("Bright Shield", 5600, 14)));
        items.insert_template(1700, Some(worn("Long Bow", 5700, 15)));
        let store = player(&[(15, 1500), (16, 1600), (17, 1700)]);
        let mut room = DressUpRoom::default();
        let cat = plain_cat(&items, &cmds);
        dress_room(&mut room, &store, &items, &WornGlow::default(), &cat);
        let look = player_look(&store, &room, &items, &WornGlow::default()).expect("a look");
        let held = look
            .held
            .map(|h| h.map(|(item, attach)| (item.display_id, attach)));
        assert_eq!(
            held,
            [Some((5500, HAND_RIGHT)), Some((5600, SHIELD)), None],
            "sword in hand, shield on the arm, no bow"
        );
        // Tried on, the bow takes the left hand and clears the melee pair.
        edit(&mut room, &items, &cmds, DressUpIntent::TryOn(1700, [0; 4]));
        let look = player_look(&store, &room, &items, &WornGlow::default()).expect("a look");
        let held = look
            .held
            .map(|h| h.map(|(item, attach)| (item.display_id, attach)));
        assert_eq!(held, [None, None, Some((5700, HAND_LEFT))]);
    }

    /// Each rebuild from the unit makes the pane a new model (`0x5977e0` → `0x5975e0`), and the
    /// verbs that edit it in place count none: the build the booth keys a new unit on.
    #[test]
    fn only_a_dress_makes_the_pane_a_new_model() {
        let (cmds, _rx) = commands();
        let mut items = Items::default();
        items.insert_template(2000, Some(worn("Shiny Chest", 7000, 5)));
        let mut room = DressUpRoom::default();
        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        let built = room.build;
        edit(&mut room, &items, &cmds, DressUpIntent::TryOn(2000, [0; 4]));
        edit(&mut room, &items, &cmds, DressUpIntent::Undress);
        assert_eq!(room.build, built, "a try-on and an undress edit the model");
        edit(&mut room, &items, &cmds, DressUpIntent::Dress);
        assert_ne!(room.build, built, "a dress makes a new one");
    }
}
