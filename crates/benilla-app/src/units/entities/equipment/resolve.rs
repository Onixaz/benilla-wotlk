//! Equipment resolution: what each unit holds and wears this frame, and where each item hangs.

use benilla_protocol::EntityKind;
use bevy::ecs::entity::EntityHashMap;
use bevy::ecs::message::MessageCursor;
use bevy::prelude::*;

use crate::items::Items;
use crate::units::creature_anim::{NockedAmmo, VisualSheath, Wielded, UNIT_FLAG_DISARMED};
use benilla_session::net::{NetCommands, NetEntity, ObjectStore};

use super::super::frame_scene::{CreatureDress, FrameLook};
use super::super::item_glow::{self, ItemGlows};
use super::super::Creatures;
use super::swap::{ItemSwaps, SwapGate};
use super::{
    attach_id, ensure_item_model_mut, npc_equipment, DisarmFreeze, Equipment, HeldItems, HeldSlot,
    ItemDisplays, ItemModelKind, ATTACH_SLOTS, COMPOSITE_SLOTS, HELD_SLOTS, NO_GLOW,
    PLAYER_HELD_SLOTS,
};

/// Where one held slot's item hangs, if it shows: a melee item drawn in sheath state 1, else by its
/// own sheath type; a ranged weapon only in state 2, a bow in the left hand and the rest in the
/// right, and detached when stowed.
pub(in crate::units::entities) fn placement(
    slot: usize,
    inv_type: u32,
    item_sheath: u8,
    unit_sheath: u8,
) -> Option<u16> {
    use attach_id::*;
    let shield = inv_type == 14; // INVTYPE_SHIELD
    match slot {
        2 => (unit_sheath == 2).then_some(if inv_type == 15 {
            HAND_LEFT // INVTYPE_RANGED: bows
        } else {
            HAND_RIGHT
        }),
        0 | 1 if unit_sheath == 1 => Some(match (slot, shield) {
            (0, _) => HAND_RIGHT,
            (_, true) => SHIELD,
            (_, false) => HAND_LEFT,
        }),
        0 | 1 => match item_sheath {
            1 => Some(if slot == 0 { BACK_RIGHT } else { BACK_LEFT }),
            2 => Some(if slot == 0 {
                BACK_LOWER_MAIN
            } else {
                BACK_LOWER_OFF
            }),
            3 => Some(if slot == 0 { HIP_MAIN } else { HIP_OFF }),
            4 => Some(SHIELD_BACK),
            _ => None,
        },
        _ => None,
    }
}

/// One held slot's enchant ids folded for [`DressKey`], over the slot's two broadcast enchants.
fn enchant_fold(
    s: &benilla_protocol::messages::ObjectFields,
    kind: EntityKind,
    slot: usize,
) -> i32 {
    if kind != EntityKind::Player {
        return 0;
    }
    (0..2u8)
        .filter_map(|j| s.player_visible_item_enchant(PLAYER_HELD_SLOTS[slot], j))
        .fold(0i32, |acc, e| acc.wrapping_mul(31).wrapping_add(e as i32))
}

/// The nocked ammo's attachment: HandArrow, its model made at the ammo display update (`0x72076b`
/// in `0x7206a0`) and shown while the `$BWP` latch holds ([`super::show_nocked_ammo`]). Only a bow
/// gets there: gun and crossbow never attach (`gunXbow`), thrown fails the `== 0x18` gate, and a
/// wand's Shoot has no ammo item.
fn ammo_attach(ranged_inv_type: Option<u32>) -> Option<u16> {
    const INVTYPE_RANGED_BOW: u32 = 0x0f;
    (ranged_inv_type == Some(INVTYPE_RANGED_BOW)).then_some(attach_id::HAND_ARROW)
}

/// One item's glow id, requesting the glow's models; 0 when the glow DBCs are absent.
fn resolve_glow(
    glows: Option<&mut ItemGlows>,
    enchant_rows: Option<&benilla_formats::EnchantCatalog>,
    displays: &ItemDisplays,
    display: u32,
    enchants: impl IntoIterator<Item = u32>,
    asset_server: &AssetServer,
) -> i32 {
    let Some(glows) = glows else {
        return NO_GLOW;
    };
    let base = displays.catalog.get(display).map_or(0, |d| d.item_visual);
    let visual = item_glow::effective_visual(glows, enchant_rows, base, enchants);
    item_glow::ensure_glow_models(glows, visual, asset_server);
    visual
}

/// One held slot's model, the per-slot fill the world resolve and a model frame's look
/// ([`dress_frame_looks`]) share: the item's model asked for, then its glow (`visual`, which may
/// ask for the glow's models) on the slot.
fn held_model(
    held: &mut ResMut<ItemDisplays>,
    (display, kind, attach): (u32, ItemModelKind, u16),
    asset_server: &AssetServer,
    visual: impl FnOnce(&ItemDisplays) -> i32,
) -> HeldSlot {
    ensure_item_model_mut(held, display, kind, asset_server);
    HeldSlot {
        display,
        kind,
        attach,
        visual: visual(held),
    }
}

/// The quiver's model at its point, with no glow.
fn quiver_model(
    held: &mut ResMut<ItemDisplays>,
    display: u32,
    asset_server: &AssetServer,
) -> HeldSlot {
    held_model(
        held,
        (display, ItemModelKind::Quiver, attach_id::QUIVER),
        asset_server,
        |_| NO_GLOW,
    )
}

/// The helm and the shoulder pair `(helm, shoulder, race, sex)` into their slots, each with its
/// glow (`[helm, shoulder]`); a 0 display hangs nothing. The world's and a model frame's look
/// share it.
fn head_models(
    held: &mut ResMut<ItemDisplays>,
    slots: &mut [Option<HeldSlot>; ATTACH_SLOTS],
    (helm, shoulder, race, sex): (u32, u32, u8, u8),
    [helm_visual, shoulder_visual]: [i32; 2],
    asset_server: &AssetServer,
) {
    if helm != 0 {
        let kind = ItemModelKind::Helm { race, sex };
        slots[3] = Some(held_model(
            held,
            (helm, kind, attach_id::HELM),
            asset_server,
            |_| helm_visual,
        ));
    }
    if shoulder != 0 {
        for (kind, attach, idx) in [
            (ItemModelKind::ShoulderLeft, attach_id::SHOULDER_LEFT, 4),
            (ItemModelKind::ShoulderRight, attach_id::SHOULDER_RIGHT, 5),
        ] {
            slots[idx] = Some(held_model(
                held,
                (shoulder, kind, attach),
                asset_server,
                |_| shoulder_visual,
            ));
        }
    }
}

/// The resolve inputs outside the descriptor and global caches. Skipping a unit on them is sound
/// only while every other input of the rebuild is a store field or a catalog fixed after load.
#[derive(Component, Clone, Copy, PartialEq)]
#[component(storage = "SparseSet")]
pub(in crate::units::entities) struct ResolveKey {
    committed_sheath: u8,
    visual_sheath: Option<[u8; 2]>,
    nocked: Option<u32>,
}

/// A player's `PLAYER_VISIBLE_ITEM_<n>_ENTRYID`s and its helm and cloak hide bits at its last
/// resolve: through a closed form gate an item is asked for only when its field changes
/// (`0x6e1e10` -> `0x6e08c0`), or the helm or cloak when its hide bit turns to shown (`0x6e0e00`,
/// `0x6e0ef0`), never at the model's load (`0x6e09e3`).
#[derive(Component, Clone, Copy, PartialEq, Eq)]
#[component(storage = "SparseSet")]
pub(in crate::units::entities) struct WornEntries {
    entries: [u32; VISIBLE_SLOTS],
    /// `HIDE_HELM` and `HIDE_CLOAK` as the body dresses them.
    hides: [bool; 2],
}

/// `PLAYER_VISIBLE_ITEM_1` to `_19`.
const VISIBLE_SLOTS: usize = 19;

/// The dress half of the resolve, one of a model widget's re-take triggers
/// (`crate::ui_host::portrait::SnapKey`). Its weapons are read above [`placement`], so a sheath
/// that shows or hides one does not move it. Left out: the nocked ammo and quiver, which raise no
/// model event, and what no sheath moves, read off the mirrored geometry.
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
#[component(storage = "SparseSet")]
pub(crate) struct DressKey {
    /// The body the widget duplicates.
    pub(crate) display_id: Option<u32>,
    /// Mainhand, offhand, ranged: the display id, model kind and folded enchant ids.
    pub(crate) held: [Option<(u32, ItemModelKind, i32)>; HELD_SLOTS],
    /// Every placed weapon's model has built parts. Deviation: the reference copies a finished
    /// model, ours stream in, so while false the pane keeps re-taking and a late weapon is baked.
    pub(crate) held_ready: bool,
}

/// The kit plays' item-swap edges and kit clears, read from the cast router's lanes; optional so a
/// world without the spell-visual plugin dresses as before.
#[derive(bevy::ecs::system::SystemParam)]
pub(in crate::units::entities) struct SwapEdges<'w, 's> {
    procs: Option<Res<'w, Messages<crate::spell::aura_visual::AuraProc>>>,
    clears: Option<Res<'w, Messages<crate::units::creature_anim::KitEffectClear>>>,
    lists: Option<Res<'w, Messages<crate::units::creature_anim::UnitEffectClear>>>,
    /// The spells a death clear spares.
    spells: Option<Res<'w, crate::windows::action::Spells>>,
    cursors: Local<
        's,
        (
            MessageCursor<crate::spell::aura_visual::AuraProc>,
            MessageCursor<crate::units::creature_anim::KitEffectClear>,
            MessageCursor<crate::units::creature_anim::UnitEffectClear>,
        ),
    >,
}

/// One type-17 edge on a unit.
#[derive(Clone, Copy)]
enum SwapEdge {
    Begin {
        spell_id: u32,
        kit_id: u32,
        item: u32,
    },
    EndSpell(u32),
    EndKit {
        kit_id: u32,
        spell_id: Option<u32>,
    },
    /// The effect-list clear (`0x744ac0`), each effect it ends putting its slot's item back
    /// (`0x6f8700`).
    EndList(crate::units::creature_anim::EffectListClear),
}

impl SwapEdges<'_, '_> {
    /// This frame's edges by unit, the aura lane's before the kit clears, then the list clears.
    fn take(&mut self) -> EntityHashMap<Vec<SwapEdge>> {
        use crate::spell::aura_visual::{AuraNode, AuraProc};
        let mut out: EntityHashMap<Vec<SwapEdge>> = EntityHashMap::default();
        let (proc_cursor, clear_cursor, list_cursor) = &mut *self.cursors;
        if let Some(procs) = self.procs.as_deref() {
            for edge in proc_cursor.read(procs) {
                match edge {
                    AuraProc::Begin {
                        entity,
                        spell_id,
                        nodes,
                        kit_id,
                        ..
                    } => {
                        for node in nodes {
                            if let AuraNode::ItemSwap(item) = *node {
                                out.entry(*entity).or_default().push(SwapEdge::Begin {
                                    spell_id: *spell_id,
                                    kit_id: *kit_id,
                                    item,
                                });
                            }
                        }
                    }
                    AuraProc::Reap { entity, spell_id } => {
                        out.entry(*entity)
                            .or_default()
                            .push(SwapEdge::EndSpell(*spell_id));
                    }
                }
            }
        }
        if let Some(clears) = self.clears.as_deref() {
            for clear in clear_cursor.read(clears) {
                // A swap's effect carries no fade stamp (`[effect+0xa0]` is 0).
                if clear.fade.is_some_and(|f| f != 0) {
                    continue;
                }
                out.entry(clear.entity).or_default().push(SwapEdge::EndKit {
                    kit_id: clear.kit_id,
                    spell_id: clear.spell_id,
                });
            }
        }
        if let Some(lists) = self.lists.as_deref() {
            for clear in list_cursor.read(lists) {
                out.entry(clear.entity)
                    .or_default()
                    .push(SwapEdge::EndList(clear.mode));
            }
        }
        out
    }
}

/// Apply a unit's edges; a unit with no swap yet gets one only for a begin.
fn apply_swap_edges(
    swaps: &mut Option<&mut ItemSwaps>,
    fresh: &mut Option<ItemSwaps>,
    edges: &[SwapEdge],
    spells: Option<&crate::windows::action::Spells>,
) {
    if swaps.is_none() && edges.iter().any(|e| matches!(e, SwapEdge::Begin { .. })) {
        *fresh = Some(ItemSwaps::default());
    }
    let Some(s) = swaps.as_deref_mut().or(fresh.as_mut()) else {
        return;
    };
    for edge in edges {
        match *edge {
            SwapEdge::Begin {
                spell_id,
                kit_id,
                item,
            } => s.begin(spell_id, kit_id, item),
            SwapEdge::EndSpell(spell_id) => {
                s.end_spell(spell_id);
            }
            SwapEdge::EndKit { kit_id, spell_id } => {
                s.end_kit(kit_id, spell_id);
            }
            SwapEdge::EndList(mode) => {
                s.end_list(|spell_id| mode.ends(spells, spell_id));
            }
        }
    }
}

/// Lay the swaps' displays on a dress by item slot: the head, shirt to tabard and the cape.
fn dress_swaps(eq: &mut Equipment, swapped: impl Fn(usize) -> Option<u32>) {
    if let Some(d) = swapped(0) {
        eq.helm = d;
    }
    for slot in 2..=9 {
        if let Some(d) = swapped(slot) {
            eq.bodyslots[slot - 2] = d;
        }
    }
    if let Some(d) = swapped(10) {
        eq.cloak = d;
    }
}

/// The inputs whose change rebuilds a unit's dress and re-applies its swaps: the display, a
/// player's visible items and helm flag (`0x6e4580`, `0x6dd0f0`), a clone's look (`0x730290`).
fn dress_rebuild_key(
    s: &benilla_protocol::messages::ObjectFields,
    net_entity: &NetEntity,
    mirror: Option<&benilla_protocol::messages::MirrorLook>,
    hides_helm: bool,
) -> u64 {
    let mut key = u64::from(net_entity.display_id.unwrap_or(0));
    let mut fold = |v: u64| key = key.wrapping_mul(0x0100_0000_01b3).wrapping_add(v);
    if net_entity.kind == EntityKind::Player {
        for slot in 0..19u8 {
            fold(u64::from(s.player_visible_item_entry(slot).unwrap_or(0)));
        }
        fold(u64::from(hides_helm));
    }
    if let Some(m) = mirror {
        for &d in &m.items {
            fold(u64::from(d));
        }
    }
    key
}

/// A player's own dress through an open form gate: each visible item's display (`0x758e50`), the
/// record's, asked on a miss, else the `Item.dbc` row's until it lands; with neither the slot
/// waits on the answer. The hide bits zero the helm and the cloak.
fn own_equipment(
    s: &benilla_protocol::messages::ObjectFields,
    templates: &Items,
    net: &NetCommands,
    held: &ItemDisplays,
    hide_helm: bool,
    hide_cloak: bool,
) -> Equipment {
    let mut eq = Equipment {
        settled: true,
        ..default()
    };
    let mut visible = |entry: u32| match templates.held(entry, net) {
        Some(t) => t.display_info_id,
        None => match held.item_dbc.get(&entry) {
            Some(r) => r.display,
            None => {
                eq.settled = false; // asked; answer pending
                0
            }
        },
    };
    let mut bodyslots = [0; 8];
    for (slot, idx) in COMPOSITE_SLOTS {
        if let Some(entry) = s.player_visible_item_entry(slot).filter(|e| *e != 0) {
            bodyslots[idx] = visible(entry);
        }
    }
    // The cloak (slot 14) and helm (slot 0). A hidden piece is still looked up and zeroed after,
    // so `settled` keeps its meaning and showing it again needs no round trip.
    let cloak = s
        .player_visible_item_entry(14)
        .filter(|e| *e != 0)
        .map_or(0, &mut visible);
    let helm = s
        .player_visible_item_entry(0)
        .filter(|e| *e != 0)
        .map_or(0, &mut visible);
    eq.bodyslots = bodyslots;
    eq.cloak = if hide_cloak { 0 } else { cloak };
    eq.helm = if hide_helm { 0 } else { helm };
    eq
}

/// Resolve every unit's held and worn items, skipping one whose descriptor, [`ResolveKey`], item
/// swaps and the global epochs all held still.
#[allow(clippy::type_complexity)]
pub(in crate::units::entities) fn resolve_equipment(
    mut commands: Commands,
    mut units: Query<(
        Entity,
        &NetEntity,
        Ref<ObjectStore>,
        Option<&HeldItems>,
        Option<&Wielded>,
        Option<&Equipment>,
        Option<&VisualSheath>,
        Option<&crate::units::creature_anim::AnimDriver>,
        Option<&NockedAmmo>,
        Option<&ResolveKey>,
        Option<&DressKey>,
        (
            Option<&DisarmFreeze>,
            Option<&mut ItemSwaps>,
            Option<&WornEntries>,
        ),
        Has<benilla_session::net::SelfPlayer>,
        Option<&super::super::mirror_image::MirrorLookOf>,
        Option<&super::super::seen_as::SeenAsCreature>,
    )>,
    held: Option<ResMut<ItemDisplays>>,
    templates: Res<Items>,
    net: Res<NetCommands>,
    asset_server: Res<AssetServer>,
    // A character-model NPC's helm, shoulders, race and sex (CreatureDisplayInfoExtra).
    creatures: Option<Res<Creatures>>,
    glows: Option<ResMut<ItemGlows>>,
    enchants: Option<Res<crate::items::Enchants>>,
    // The template epoch and guild identity generation at the last run: the gate's global half.
    mut last_epochs: Local<Option<(u64, u64)>>,
    // The object lookup and the item entities' change watch, one param under Bevy's limit of 16.
    item_objects: (crate::net::Objects, crate::items::ItemChanges),
    // A miss sends the `CMSG_GUILD_QUERY` whose answer paints the tabard.
    guilds: Option<Res<crate::windows::guild::GuildCache>>,
    tabard_design: Option<Res<crate::windows::tabard::TabardDesign>>,
    (barber, local_worn): (
        Option<Res<crate::windows::barber::BarberBody>>,
        Option<Res<super::LocalWornDisplay>>,
    ),
    mut swap_edges: SwapEdges,
) {
    // Drained every run, so an edge never lands twice.
    let mut edges = swap_edges.take();
    let Some(mut held) = held else {
        return;
    };
    // A guild query answered after a player spawned changes their tabard, not their descriptor.
    let epochs = (
        templates.template_epoch(),
        guilds.as_ref().map_or(0, |g| g.generation()),
    );
    // Drained every run, gate or not: `moved` consumes the removals.
    let (objects, mut item_changes) = item_objects;
    let items_moved = item_changes.moved();
    let caches_moved = last_epochs.replace(epochs) != Some(epochs)
        || items_moved
        || creatures.as_ref().is_some_and(|c| c.is_changed())
        || enchants.as_ref().is_some_and(|e| e.is_changed())
        || tabard_design.as_ref().is_some_and(|d| d.is_changed())
        || barber.as_ref().is_some_and(|b| b.is_changed())
        || local_worn.as_ref().is_some_and(|l| l.is_changed());
    let local_worn = local_worn.as_deref().copied().unwrap_or_default();
    // Our own body in the barber chair: helm, shoulders and a shield off, the cape on.
    let barber = barber.as_deref().filter(|b| b.open);
    let mut glows = glows;
    let enchant_rows = enchants.as_deref().map(|e| &e.0);
    for (
        entity,
        net_entity,
        store,
        current,
        current_wielded,
        current_equipment,
        visual_sheath,
        driver,
        nocked,
        current_key,
        current_dress,
        (freeze, mut swaps, seen_entries),
        is_self,
        mirror,
        seen_as,
    ) in &mut units
    {
        if !matches!(net_entity.kind, EntityKind::Unit | EntityKind::Player) {
            continue;
        }
        // An end edge moves only a unit that holds a swap, so kit clears elsewhere cost nothing.
        let unit_edges = edges
            .remove(&entity)
            .filter(|e| swaps.is_some() || e.iter().any(|e| matches!(e, SwapEdge::Begin { .. })));
        let s = &store.0;
        // `PLAYER_FLAGS`' `HIDE_HELM 0x400` and `HIDE_CLOAK 0x800`; our own body dresses as the
        // verb left it at the call until the bit moves (`0x6e0e49`, `0x6dd10e`).
        let (hide_helm, hide_cloak) = if is_self {
            local_worn.hides(
                s.object_guid().unwrap_or(0),
                s.player_hides_helm(),
                s.player_hides_cloak(),
            )
        } else {
            (s.player_hides_helm(), s.player_hides_cloak())
        };
        // The anim layer's committed sheath state, else the raw byte until the driver runs.
        let committed = driver
            .and_then(|d| d.sheath_state())
            .or_else(|| s.unit_sheath_state())
            .unwrap_or(0);
        let key = ResolveKey {
            committed_sheath: committed,
            visual_sheath: visual_sheath.map(|v| v.0),
            nocked: nocked.map(|n| n.display_id),
        };
        if !caches_moved
            && !store.is_changed()
            && current_key == Some(&key)
            && current_dress.is_some_and(|d| d.display_id == net_entity.display_id)
            && unit_edges.is_none()
        {
            continue;
        }
        if current_key != Some(&key) {
            commands.entity(entity).insert(key);
        }
        // A clone dresses in its caster's displays (`0x730564`-`0x7306bc`).
        let mirror = mirror.and_then(|m| m.for_display(net_entity.display_id));
        let display_model = net_entity
            .display_id
            .and_then(|d| creatures.as_deref()?.models.get(&d));
        let npc = display_model.and_then(|dm| dm.npc_appearance.as_ref());
        // The type-17 effects: this frame's edges, a rebuild, then the item cache's answers.
        let mut fresh = None;
        let mut swaps = swaps.as_deref_mut();
        if let Some(unit_edges) = &unit_edges {
            apply_swap_edges(
                &mut swaps,
                &mut fresh,
                unit_edges,
                swap_edges.spells.as_deref(),
            );
            // Each new effect asks the item cache itself, a denied item again (`0x6f86d8`).
            for edge in unit_edges {
                if let SwapEdge::Begin { item, .. } = *edge {
                    templates.ask_template(item, s.object_guid().unwrap_or(0), &net);
                }
            }
        }
        // The form gate (`0x7202c0`), for a player: our own early form cancel standing
        // (`[unit+0x9f4]`, `0x7202ee`), its native display (`0x720315`) unless a creature's stands
        // in `[unit+0x9d4]` (`0x7202f7`), or a display that wears
        // items (`0x7202ce`). The player's own items dress its body only through it (`0x6e091c`,
        // `0x6e09e3`), and so do the swaps past the head (`0x6f8343`).
        let wears_items = net_entity.kind == EntityKind::Player
            && (s.unit_form_suppressed()
                || (!seen_as.is_some_and(|s| s.has_display())
                    && s.unit_displayid() == s.unit_native_displayid())
                || net_entity.display_id.is_some_and(|d| {
                    creatures
                        .as_deref()
                        .is_some_and(|c| c.catalog.wears_items(d))
                }));
        let mut swaps = swaps.or(fresh.as_mut());
        if let Some(sw) = swaps.as_deref_mut() {
            let gate = SwapGate {
                // A character component: a character body or an extra row, or a clone (`0x730100`).
                component: match net_entity.kind {
                    EntityKind::Player => display_model
                        .is_none_or(|dm| dm.is_character_body || dm.npc_appearance.is_some()),
                    _ => npc.is_some() || mirror.is_some(),
                },
                wears_items,
            };
            let has_display = |d: u32| held.catalog.get(d).is_some();
            if net_entity.kind == EntityKind::Player {
                // The cape matters only through the gate (`0x6e0f1b`); its record is asked for
                // before it (`0x6e0f10`), through a closed gate in the dress below.
                let own_cape = wears_items
                    && s.player_visible_item_entry(14)
                        .filter(|e| *e != 0)
                        .and_then(|e| templates.held(e, &net))
                        .is_some_and(|t| t.display_info_id != 0);
                sw.toggle_cloak(hide_cloak, own_cape, gate);
            }
            sw.rebuild(
                dress_rebuild_key(s, net_entity, mirror, hide_helm),
                gate,
                has_display,
            );
            if sw.waiting() {
                let guid = s.object_guid().unwrap_or(0);
                // Any answer runs the item's `Item.dbc` row, a denial too (`0x6f8600`).
                sw.answer(
                    |item| {
                        let answered = templates.template(item, guid, &net).is_some()
                            || templates.template_answered_unknown(item);
                        answered.then(|| {
                            held.item_dbc
                                .get(&item)
                                .map(|r| (r.inventory_type, r.display))
                        })
                    },
                    gate,
                    has_display,
                );
            }
        }
        let swaps = swaps.as_deref();
        let swapped = |slot: usize| swaps.and_then(|sw| sw.shown(slot));
        // The hide bits are public, so another player's choice shows here; a hidden piece is
        // display id 0, so its model and its hide masks go.
        if net_entity.kind == EntityKind::Player {
            let entries = WornEntries {
                entries: std::array::from_fn(|slot| {
                    s.player_visible_item_entry(slot as u8).unwrap_or(0)
                }),
                hides: [hide_helm, hide_cloak],
            };
            let mut eq = if wears_items {
                own_equipment(s, &templates, &net, &held, hide_helm, hide_cloak)
            } else {
                // Through a closed form gate none of the player's items dresses the body
                // (`0x6e09e3`, `0x6e091c`): the display's extra row does instead, as an NPC's, its
                // 11 columns added with no hide bit (`0x7301fe`-`0x730235`); with no row the body
                // stays bare, and waits on nothing. An item is still asked for when its field
                // changes, as `0x6e08c0` looks it up (`0x6e08e1`) before the gate, and the helm or
                // cloak when its hide bit turns to shown, as the show halves look theirs up
                // (`0x6e0e1a`, `0x6e0f10`) before the gate (`0x6e0e25`, `0x6e0f1b`); but not at
                // the model's load, where `0x6e09e0` returns first. The weapons ask on their own
                // path.
                if let Some(seen) = seen_entries {
                    let shown_again = |slot: usize| match slot {
                        0 => seen.hides[0] && !hide_helm,
                        14 => seen.hides[1] && !hide_cloak,
                        _ => false,
                    };
                    for slot in (0..VISIBLE_SLOTS).filter(|s| !(15..=17).contains(s)) {
                        let entry = entries.entries[slot];
                        if entry != 0 && (entry != seen.entries[slot] || shown_again(slot)) {
                            let _ = templates.held(entry, &net);
                        }
                    }
                }
                npc.map_or(
                    Equipment {
                        settled: true,
                        ..default()
                    },
                    npc_equipment,
                )
            };
            if seen_entries != Some(&entries) {
                commands.entity(entity).insert(entries);
            }
            // A swap's display wins its slot, a hidden one too: the swaps re-apply after the
            // helm toggles (`0x6dd0f0`, `0x6e0e00`); the cloak's own toggle settles in the swaps.
            dress_swaps(&mut eq, swapped);
            // The emblem, for every player whose own tabard dresses it (`0x6db510`, behind the
            // gate); the composite paints it only on a flagged tabard.
            eq.emblem = guilds
                .as_deref()
                .filter(|_| wears_items)
                .and_then(|g| crate::windows::guild::unit_guild_emblem(s, g, &net));
            // The designer's preview, our own body only (`[cc+0xc]`).
            if is_self {
                if let Some(design) = tabard_design.as_deref().and_then(|d| d.preview()) {
                    eq.emblem = Some(design);
                    eq.tabard_preview = true;
                }
            }
            eq.look = Some([
                s.player_skin().unwrap_or(0),
                s.player_face().unwrap_or(0),
                s.player_hair_style().unwrap_or(0),
                s.player_hair_color().unwrap_or(0),
                s.player_facial_hair().unwrap_or(0),
            ]);
            // The chair's dress (`0x52f9b0`): the helm off, through the form gate only
            // (`0x52fa00`), the barber's cape in the tabard slot, and the preview look.
            if let Some(b) = barber.filter(|_| is_self) {
                if wears_items {
                    eq.helm = 0;
                }
                eq.bodyslots[7] = crate::windows::barber::BARBER_CAPE_DISPLAY;
                eq.emblem = None;
                eq.tabard_preview = false;
                if b.preview.is_some() {
                    eq.look = b.preview;
                }
            }
            if current_equipment != Some(&eq) {
                commands.entity(entity).insert(eq);
            }
        }
        if net_entity.kind == EntityKind::Unit {
            // A clone in its caster's displays, an item-swapped NPC in its row's; only the head
            // takes a swap here.
            let own = match mirror {
                Some(look) => Some(super::super::mirror_image::mirror_equipment(look)),
                None => swaps.and(npc).map(npc_equipment),
            };
            match own {
                Some(mut eq) => {
                    dress_swaps(&mut eq, swapped);
                    if current_equipment != Some(&eq) {
                        commands.entity(entity).insert(eq);
                    }
                }
                // A swapped NPC's new display with no extra row wears nothing of its own.
                None if swaps.is_some() && current_equipment.is_some() => {
                    commands.entity(entity).remove::<Equipment>();
                }
                None => {}
            }
        }
        // The sheath a slot is placed by: per arm during a draw or stow ceremony (`VisualSheath`),
        // each weapon moving at its own clip's `$SHL`/`$SHR` key rather than at the byte change.
        let sheath_of = |slot: usize, inv_type: u32| {
            visual_sheath.map_or(committed, |v| v.for_slot(slot, inv_type))
        };
        // A player in a non-character display (a form, a morph) resolves `Wielded` but attaches no
        // item models: the reference's attach lives on the character component.
        let char_component = net_entity.kind != EntityKind::Player
            || display_model.is_none_or(|dm| dm.is_character_body);
        // `CreatureModelData.Flags & 0x10` keeps the weapons off the model (`0x72dbd2`, the ranged
        // one `0x72b802`), and with the bow the quiver (`0x72b9ac`). A creature's weapon
        // field changing skips that test in 12340 (`0x725177`), not here: docs/DEVIATIONS.md.
        let show_hand_items = char_component
            && !net_entity
                .display_id
                .zip(creatures.as_deref())
                .is_some_and(|(d, c)| c.hides_hand_effects(d));
        let mut slots: [Option<HeldSlot>; ATTACH_SLOTS] = [None; ATTACH_SLOTS];
        let mut wielded = Wielded {
            // Read where the reference's weapon getter reads it.
            disarmed: s.unit_flags() & UNIT_FLAG_DISARMED != 0,
            disarm_offhand: s.unit_flags2()
                & crate::units::creature_anim::UNIT_FLAG2_DISARM_OFFHAND
                != 0,
            disarm_ranged: s.unit_flags2() & crate::units::creature_anim::UNIT_FLAG2_DISARM_RANGED
                != 0,
            ..Wielded::default()
        };
        let mut ranged_inv_type = None;
        let mut worn: [Option<(u32, ItemModelKind, i32)>; HELD_SLOTS] = [None; HELD_SLOTS];
        // Pass 1, what each hand holds (the weapon getter with argument 1), all before the disarm
        // ladder.
        let mut resolved: [Option<(u32, u32, u8, u8, u8, u8, u8)>; HELD_SLOTS] = [None; HELD_SLOTS];
        for slot in 0..HELD_SLOTS {
            // (display id, inventory type, item sheath type, class, subclass, material, sound
            // override) per slot.
            resolved[slot] = match net_entity.kind {
                // The slot's `Item.dbc` row; no row or display 0 wields nothing (`0x725010`).
                EntityKind::Unit => s
                    .unit_virtual_item_entry(slot as u8)
                    .and_then(|entry| held.item_dbc.get(&entry))
                    .filter(|r| r.display != 0)
                    .map(|r| {
                        (
                            r.display,
                            u32::from(r.inventory_type),
                            r.sheath,
                            r.class,
                            r.subclass,
                            r.material,
                            r.sound_override,
                        )
                    }),
                // The record's fields, else the `Item.dbc` row's until it lands (`0x758e50`,
                // `0x758ed0`, `0x758f50`).
                EntityKind::Player => s
                    .player_visible_item_entry(PLAYER_HELD_SLOTS[slot])
                    .filter(|e| *e != 0)
                    .and_then(|entry| match templates.held(entry, &net) {
                        Some(t) => Some((
                            t.display_info_id,
                            t.inventory_type,
                            t.sheath as u8,
                            t.class as u8,
                            t.subclass as u8,
                            t.material as u8,
                            t.sound_override, // `0x758fd0`
                        )),
                        None => held.item_dbc.get(&entry).map(|r| {
                            (
                                r.display,
                                u32::from(r.inventory_type),
                                r.sheath,
                                r.class,
                                r.subclass,
                                r.material,
                                r.sound_override,
                            )
                        }),
                    })
                    .filter(|r| r.0 != 0),
                _ => None,
            };
            let Some((_, inv_type, item_sheath, class, subclass, material, sound)) = resolved[slot]
            else {
                continue;
            };
            // The item's Material, the draw and stow sound's only key.
            wielded.materials[slot] = material;
            if let Some(melee) = wielded.sound_override.get_mut(slot) {
                *melee = (sound != 0xff).then_some(sound);
            }
            // The class pair the swing and ready anims select by; the mainhand's sheath type
            // picks the draw and stow anim (Sheath 89 at the back, HipSheath 90 at the hip).
            match slot {
                0 => {
                    wielded.main = Some((class, subclass));
                    wielded.main_sheath = item_sheath;
                }
                1 => {
                    wielded.off = Some((class, subclass));
                    wielded.off_sheath = item_sheath;
                    wielded.off_inv = inv_type;
                }
                2 => {
                    wielded.ranged = Some((class, subclass));
                    wielded.ranged_sheath = item_sheath;
                    wielded.ranged_inv = inv_type;
                    ranged_inv_type = Some(inv_type);
                }
                _ => {}
            }
        }
        // The held slots the weapon getter reads as empty, each with its own rising edge; a unit
        // first seen disarmed never had one.
        let hidden = wielded.disarmed_hands();
        let was_hidden = current_wielded.map(Wielded::disarmed_hands);
        let disarm_edge = |slot: usize| hidden[slot] && was_hidden.is_some_and(|w| !w[slot]);
        let mut next_freeze = freeze.copied().unwrap_or_default();
        for (slot, &now) in hidden.iter().enumerate() {
            // The falling edge clears a hold: the reference re-attaches by the live sheath state.
            // The rising edge writes it below, from the placement the item had at that moment.
            if !now || disarm_edge(slot) {
                next_freeze.release(slot);
            }
        }
        // Pass 2, the models.
        for slot in 0..HELD_SLOTS {
            let Some((display, inv_type, item_sheath, ..)) = resolved[slot] else {
                continue;
            };
            if !show_hand_items {
                continue;
            }
            // The chair takes a shield off our own arm (`0x52fa5d`).
            if inv_type == 14 && is_self && barber.is_some() {
                continue;
            }
            let kind = if inv_type == 14 {
                ItemModelKind::Shield
            } else {
                ItemModelKind::Weapon
            };
            // The dress, above the placement gate; its enchants come off the descriptor, since an
            // enchant raises a model event drawn or not and `visual` exists only for a placed slot.
            worn[slot] = Some((display, kind, enchant_fold(s, net_entity.kind, slot)));
            let live = placement(slot, inv_type, item_sheath, sheath_of(slot, inv_type));
            // A hidden hand's item stays where the disarm reflex left it.
            let attach = if hidden[slot] {
                if disarm_edge(slot) {
                    // A drawn shield leaves the arm too (`0x73c5d0` passes its shield byte).
                    let kept = live.filter(|a| {
                        !matches!(
                            *a,
                            attach_id::HAND_RIGHT | attach_id::HAND_LEFT | attach_id::SHIELD
                        )
                    });
                    next_freeze.hold(slot, display, kept);
                    kept
                } else {
                    next_freeze.attach_for(slot, display)
                }
            } else {
                live
            };
            let Some(attach) = attach else {
                continue;
            };
            let enchants = (net_entity.kind == EntityKind::Player).then(|| {
                // The permanent and temporary enchants, the two the slot broadcasts.
                (0..2u8).filter_map(|j| s.player_visible_item_enchant(PLAYER_HELD_SLOTS[slot], j))
            });
            slots[slot] = Some(held_model(
                &mut held,
                (display, kind, attach),
                &asset_server,
                |held| {
                    resolve_glow(
                        glows.as_deref_mut(),
                        enchant_rows,
                        held,
                        display,
                        enchants.into_iter().flatten(),
                        &asset_server,
                    )
                },
            ));
        }
        // `held_ready` counts only placed slots: a stowed ranged weapon requests no model, and
        // counting it would keep the pane re-taking for ever.
        let dress = DressKey {
            display_id: net_entity.display_id,
            held: worn,
            held_ready: slots[..HELD_SLOTS].iter().flatten().all(|hs| {
                held.models
                    .get(&(hs.display, hs.kind))
                    .and_then(|dm| dm.parts.as_ref())
                    .is_some()
            }),
        };
        if current_dress != Some(&dress) {
            commands.entity(entity).insert(dress);
        }
        // The nocked ammo, per shot from `SMSG_SPELL_START` for any caster (`ammo_attach`); its
        // attach reads no model flag (`0x756675`), so it shows where the bow is kept off.
        if let (true, Some(ammo), Some(attach)) =
            (char_component, nocked, ammo_attach(ranged_inv_type))
        {
            // The ammo model's own visual; ammo carries no enchants.
            slots[6] = Some(held_model(
                &mut held,
                (ammo.display_id, ItemModelKind::Ammo, attach),
                &asset_server,
                |held| {
                    resolve_glow(
                        glows.as_deref_mut(),
                        enchant_rows,
                        held,
                        ammo.display_id,
                        [],
                        &asset_server,
                    )
                },
            ));
        }
        // The quiver, players only, while the ranged weapon is drawn: the first ItemClass 11 bag in
        // the unit's own bag slots, at attachment 26. Those slots are private fields
        // (`UpdateFields_1_12_1.cpp:237`), so only our own body shows one; the reference is
        // inferred to match, as its scan reads the unit's own inventory. Deviation: it attaches at
        // that clip's `$SHL`, where the reference attaches it at the draw's start, because it keys
        // on the ranged slot's sheath so it arrives with the bow it feeds; the two are a few
        // hundred ms apart in one clip and never seen apart.
        if net_entity.kind == EntityKind::Player
            && show_hand_items
            && sheath_of(2, ranged_inv_type.unwrap_or(0)) == 2
        {
            let mut quiver_display = None;
            for bag in 19u8..23 {
                let entry = s
                    .player_inv_slot(bag)
                    .and_then(|g| objects.object(g))
                    .and_then(|o| o.object_entry());
                let Some(t) = entry.and_then(|e| templates.held(e, &net)) else {
                    continue;
                };
                if t.class == 11 && t.display_info_id != 0 {
                    quiver_display = Some(t.display_info_id);
                    break;
                }
            }
            if let Some(display) = quiver_display {
                slots[7] = Some(quiver_model(&mut held, display, &asset_server));
            }
        }
        // Helm and shoulders: a player's visible items, or an NPC's CreatureDisplayInfoExtra, a
        // head swap winning the row's helm until it ends (`0x7237a2`).
        let npc_head = |npc: &benilla_formats::NpcAppearance| {
            (
                swapped(0).unwrap_or(npc.equipment[0]),
                npc.equipment[1],
                npc.race,
                npc.sex.min(1),
            )
        };
        // The barber chair takes the shoulders off our own body whatever it shows (`0x52fa1e`),
        // the helm only through the form gate (`0x52fa00`).
        let stripped = is_self && barber.is_some();
        let head_shoulder: Option<(u32, u32, u8, u8)> = match net_entity.kind {
            // Through a closed form gate a player wears its display's extra row as an NPC does, in
            // the row's race and sex (`0x7301fe`, the component built at `0x730199`).
            EntityKind::Player if !wears_items && npc.is_some() => npc.map(|npc| {
                let (helm, shoulder, race, sex) = npc_head(npc);
                (helm, if stripped { 0 } else { shoulder }, race, sex)
            }),
            EntityKind::Player if char_component => {
                let race = s.unit_race().unwrap_or(1);
                let sex = s.unit_gender().unwrap_or(0).min(1);
                // Nothing of the player's own through a closed form gate, as in the geoset half.
                let resolve = |slot: u8| {
                    if !wears_items {
                        return 0;
                    }
                    s.player_visible_item_entry(slot)
                        .filter(|e| *e != 0)
                        .and_then(|entry| templates.held(entry, &net))
                        .map(|t| t.display_info_id)
                        .filter(|d| *d != 0)
                        .unwrap_or(0)
                };
                // Zero when hidden, the id the geoset half got, so the two cannot disagree.
                // A swap wins over the hide preference, as in the geoset half.
                let helm = match (stripped && wears_items, swapped(0)) {
                    (true, _) => 0,
                    (false, Some(d)) => d,
                    (false, None) if hide_helm => 0,
                    (false, None) => resolve(0),
                };
                let shoulder = if stripped {
                    0
                } else {
                    swapped(1).unwrap_or_else(|| resolve(2))
                };
                Some((helm, shoulder, race, sex))
            }
            EntityKind::Unit => match mirror {
                Some(m) => Some((
                    swapped(0).unwrap_or(m.items[0]),
                    m.items[1],
                    m.race,
                    m.sex.min(1),
                )),
                None => npc.map(npc_head),
            },
            _ => None,
        };
        if let Some(head) = head_shoulder {
            head_models(&mut held, &mut slots, head, [NO_GLOW; 2], &asset_server);
        }
        let next = HeldItems { slots };
        // A weapon at a hand's attachment closes that hand; a forearm shield does not.
        let grip = next.grip();
        if current != Some(&next) {
            commands.entity(entity).insert((next, grip));
        }
        if current_wielded != Some(&wielded) {
            commands.entity(entity).insert(wielded);
        }
        // No freeze is a real state, so the falling edge removes the component.
        match (next_freeze.is_empty(), freeze) {
            (true, Some(_)) => {
                commands.entity(entity).remove::<DisarmFreeze>();
            }
            (false, f) if f != Some(&next_freeze) => {
                commands.entity(entity).insert(next_freeze);
            }
            _ => {}
        }
        if let Some(sw) = fresh {
            commands.entity(entity).insert(sw);
        }
    }
}

/// A model frame's own units, dressed by the world's fill: a [`FrameLook`] body's worn set and
/// held models, re-dressed in place whenever its look is replaced, and a creature display's
/// ([`CreatureDress`]) bare set, or its extra row's when the dressing room builds it and the row
/// names a baked texture (`0x598c77`-`0x598db2`: the look, then the eleven item displays through
/// `0x4f2830` with visual 0, no weapons). A pane's look closes its hands by what it holds at the
/// hand points (`0x5976a0`-`0x5976e4`).
///
/// A look's worn pieces go in as the try-on worker adds them (`0x4ee460`, then `0x4f2830(slot,
/// display, visual)` for each body slot, `0x598429`-`0x5984c9`); its held pieces through the
/// hand attach the world calls (`0x4eacd0` at `0x59874d`; the world's `0x705e7b`, `0x725177`),
/// glowing with the visual passed, else the display's own.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
pub(in crate::units::entities) fn dress_frame_looks(
    mut commands: Commands,
    looks: Query<
        (Entity, &FrameLook, &super::super::frame_scene::FrameClock),
        // Replaced, or not dressed yet (the item tables were not up).
        Or<(Changed<FrameLook>, Without<Equipment>)>,
    >,
    creatures_q: Query<
        (
            Entity,
            &super::super::frame_scene::FrameBody,
            &CreatureDress,
        ),
        Without<Equipment>,
    >,
    held: Option<ResMut<ItemDisplays>>,
    mut glows: Option<ResMut<ItemGlows>>,
    creatures: Option<Res<Creatures>>,
    asset_server: Res<AssetServer>,
) {
    let mut held = held;
    for (entity, look, clock) in &looks {
        // Without the item tables nothing is worn yet: the look waits, as a player does.
        let Some(held) = held.as_mut() else {
            break;
        };
        let (eq, items) = frame_look_dress(look, held, glows.as_deref_mut(), &asset_server);
        let mut unit = commands.entity(entity);
        if *clock == super::super::frame_scene::FrameClock::Live {
            unit.insert(items.grip());
        }
        unit.insert((eq, items));
    }
    for (entity, body, dress) in &creatures_q {
        let Some(dm) = body
            .net
            .display_id
            .and_then(|d| creatures.as_deref()?.models.get(&d))
        else {
            continue;
        };
        let bare = Equipment {
            settled: true,
            ..default()
        };
        let npc = dm
            .npc_appearance
            .as_ref()
            .filter(|n| *dress == CreatureDress::Extra && n.bake_name.is_some());
        let Some(npc) = npc else {
            commands.entity(entity).insert(bare);
            continue;
        };
        let Some(held) = held.as_mut() else {
            continue;
        };
        let mut slots = [None; ATTACH_SLOTS];
        head_models(
            held,
            &mut slots,
            (npc.equipment[0], npc.equipment[1], npc.race, npc.sex.min(1)),
            [NO_GLOW; 2],
            &asset_server,
        );
        commands
            .entity(entity)
            .insert((npc_equipment(npc), HeldItems { slots }));
    }
}

/// A [`FrameLook`]'s worn set and held models.
fn frame_look_dress(
    look: &FrameLook,
    held: &mut ResMut<ItemDisplays>,
    mut glows: Option<&mut ItemGlows>,
    asset_server: &AssetServer,
) -> (Equipment, HeldItems) {
    let e = &look.equipment;
    let mut eq = Equipment {
        cloak: e[14].display_id,
        helm: e[0].display_id,
        emblem: look.emblem,
        look: Some([
            look.skin,
            look.face,
            look.hair_style,
            look.hair_color,
            look.facial_hair,
        ]),
        settled: true,
        ..default()
    };
    for (slot, idx) in COMPOSITE_SLOTS {
        eq.bodyslots[idx] = e[usize::from(slot)].display_id;
    }
    let mut slots = [None; ATTACH_SLOTS];
    for (slot, hold) in look.held.iter().enumerate() {
        let Some((item, attach)) = *hold else {
            continue;
        };
        if item.display_id == 0 {
            continue;
        }
        let kind = if item.inventory_type == 14 {
            ItemModelKind::Shield
        } else {
            ItemModelKind::Weapon
        };
        let passed = item.enchant_visual as i32;
        slots[slot] = Some(held_model(
            held,
            (item.display_id, kind, attach),
            asset_server,
            |held| {
                // The hand attach glows with the visual it is passed, else the display's own
                // (`0x4eacd0`).
                let visual = match passed {
                    0 => held
                        .catalog
                        .get(item.display_id)
                        .map_or(0, |d| d.item_visual),
                    v => v,
                };
                if let Some(g) = glows.as_deref_mut() {
                    item_glow::ensure_glow_models(g, visual, asset_server);
                }
                visual
            },
        ));
    }
    head_models(
        held,
        &mut slots,
        (e[0].display_id, e[2].display_id, look.race, look.sex.min(1)),
        [e[0].enchant_visual as i32, e[2].enchant_visual as i32],
        asset_server,
    );
    if let Some(glows) = glows {
        for v in [e[0].enchant_visual, e[2].enchant_visual] {
            item_glow::ensure_glow_models(glows, v as i32, asset_server);
        }
    }
    if let Some(quiver) = look.bags_quiver.filter(|&q| q != 0) {
        slots[7] = Some(quiver_model(held, quiver, asset_server));
    }
    (eq, HeldItems { slots })
}

/// A corpse's dress: the reference loops its 19 `CORPSE_FIELD_ITEM` slots, each
/// `DisplayInfoID | InventoryType << 24` (vmangos `Player.cpp:4822`). Its own `HIDE_HELM 0x08` and
/// `HIDE_CLOAK 0x10` zero head and back; ranged is skipped and the weapons are looked up as object
/// guids that never resolve. A bone pile wears nothing but gets an empty [`Equipment`], which also
/// gates the attach.
#[allow(clippy::type_complexity)]
pub(in crate::units::entities) fn resolve_corpse_equipment(
    mut commands: Commands,
    corpses: Query<(Entity, &NetEntity, Ref<ObjectStore>, Option<&Equipment>)>,
    held: Option<ResMut<ItemDisplays>>,
    asset_server: Res<AssetServer>,
    net: Res<NetCommands>,
    // A miss sends the `CMSG_GUILD_QUERY` whose answer paints the crest.
    guilds: Option<Res<crate::windows::guild::GuildCache>>,
    mut last_guild_epoch: Local<Option<u64>>,
) {
    let Some(mut held) = held else {
        return;
    };
    // A guild answer landing after the corpse streamed in changes its tabard, not its descriptor.
    let epoch = guilds.as_ref().map_or(0, |g| g.generation());
    let guilds_moved = last_guild_epoch.replace(epoch) != Some(epoch);
    for (entity, net_entity, store, current) in &corpses {
        if net_entity.kind != EntityKind::Corpse {
            continue;
        }
        if !(store.is_changed() || current.is_none() || guilds_moved) {
            continue;
        }
        let s = &store.0;
        let bones = s.corpse_is_bones();
        // Every id here is final on arrival, so `settled` always holds.
        let mut eq = Equipment {
            settled: true,
            ..default()
        };
        if !bones {
            for (slot, idx) in COMPOSITE_SLOTS {
                eq.bodyslots[idx] = s.corpse_item(slot).map_or(0, |(display, _)| display);
            }
            if !s.corpse_hides_cloak() {
                eq.cloak = s.corpse_item(14).map_or(0, |(display, _)| display);
            }
            if !s.corpse_hides_helm() {
                eq.helm = s.corpse_item(0).map_or(0, |(display, _)| display);
            }
            // The crest off the corpse's own `CORPSE_FIELD_GUILD` (at tabard slot 0x12 when its
            // display has flag bit 0), through the living body's guild cache.
            eq.emblem = guilds
                .as_deref()
                .and_then(|g| crate::windows::guild::corpse_guild_emblem(s, g, &net));
        }
        if current != Some(&eq) {
            commands.entity(entity).insert(eq);
        }
        // Helm and shoulders: ordinary slots in the reference, attachments here.
        let mut slots: [Option<HeldSlot>; ATTACH_SLOTS] = [None; ATTACH_SLOTS];
        if let (false, Some(look)) = (bones, s.corpse_look()) {
            let (race, sex) = (look.race, look.sex.min(1));
            if eq.helm != 0 {
                let kind = ItemModelKind::Helm { race, sex };
                ensure_item_model_mut(&mut held, eq.helm, kind, &asset_server);
                slots[3] = Some(HeldSlot {
                    display: eq.helm,
                    kind,
                    attach: attach_id::HELM,
                    visual: NO_GLOW,
                });
            }
            // Shoulders have no hide flag: the reference gates only slots 0 and 0xe.
            if let Some((shoulder, _)) = s.corpse_item(2) {
                for (kind, attach, idx) in [
                    (ItemModelKind::ShoulderLeft, attach_id::SHOULDER_LEFT, 4),
                    (ItemModelKind::ShoulderRight, attach_id::SHOULDER_RIGHT, 5),
                ] {
                    ensure_item_model_mut(&mut held, shoulder, kind, &asset_server);
                    slots[idx] = Some(HeldSlot {
                        display: shoulder,
                        kind,
                        attach,
                        visual: NO_GLOW,
                    });
                }
            }
        }
        commands.entity(entity).insert(HeldItems { slots });
    }
}

#[cfg(test)]
mod tests {
    use bevy::prelude::*;

    use super::super::HELD_SLOTS;
    use super::super::{Equipment, HeldItems, ItemDisplays};
    use super::{ammo_attach, attach_id, placement, resolve_corpse_equipment, resolve_equipment};
    use crate::items::Items;
    use benilla_protocol::messages::{ItemInfo, ObjectFields};
    use benilla_protocol::EntityKind;
    use benilla_session::net::{ClientCommand, NetCommands, NetEntity, ObjectStore};

    #[test]
    fn corpse_dresses_from_its_own_snapshot() {
        use benilla_protocol::messages::ObjectType;

        /// `CORPSE_FIELD_ITEM`, each slot `DisplayInfoID | InventoryType << 24`.
        fn item(slot: u16, display: u32, inv: u32) -> (u16, u32) {
            (
                benilla_protocol::field::FIELD_CORPSE_ITEM + slot,
                display | (inv << 24),
            )
        }
        // `CORPSE_FIELD_BYTES_1` holds race and sex in bytes 1 and 2.
        let dressed = |flags: u32| {
            let mut pairs = vec![
                item(0, 900, 1),
                item(2, 901, 3),
                item(4, 902, 5),
                item(14, 903, 16),
                item(15, 904, 13),
                item(17, 905, 15),
                (benilla_protocol::field::FIELD_CORPSE_BYTES_1, 1 << 8),
                (benilla_protocol::field::FIELD_CORPSE_BYTES_2, 0),
            ];
            if flags != 0 {
                pairs.push((benilla_protocol::field::FIELD_CORPSE_FLAGS, flags));
            }
            ObjectStore(ObjectFields::from_pairs(&pairs).into_created(ObjectType::Corpse))
        };
        let run = |store: ObjectStore| {
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
            let (tx, _rx) = crossbeam_channel::unbounded::<ClientCommand>();
            app.insert_resource(NetCommands(tx));
            app.insert_resource(ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(
                    std::collections::HashMap::new(),
                ),
            ));
            let corpse = app
                .world_mut()
                .spawn((
                    NetEntity {
                        kind: EntityKind::Corpse,
                        display_id: Some(49),
                        scale: 1.0,
                    },
                    store,
                ))
                .id();
            app.add_systems(Update, resolve_corpse_equipment);
            app.update();
            let w = app.world();
            (
                *w.get::<Equipment>(corpse).expect("corpse dressed"),
                w.get::<HeldItems>(corpse).expect("attach slots").clone(),
            )
        };

        let (eq, held) = run(dressed(0));
        // Chest, equipment slot 4, is composite index 1.
        assert_eq!(eq.bodyslots[1], 902, "chest off CORPSE_FIELD_ITEM[4]");
        assert_eq!(eq.helm, 900);
        assert_eq!(eq.cloak, 903);
        assert!(
            eq.settled,
            "a corpse's gear is final on arrival — never pending"
        );
        assert!(held.slots[3].is_some(), "the helm attaches");
        assert!(
            held.slots[4].is_some() && held.slots[5].is_some(),
            "the shoulder pair attaches off equipment slot 2"
        );
        assert!(
            held.slots[..HELD_SLOTS].iter().all(Option::is_none),
            "a corpse wears armour, never weapons"
        );

        // The corpse's own HIDE_HELM 0x08 and HIDE_CLOAK 0x10.
        let (eq, held) = run(dressed(0x08));
        assert_eq!(eq.helm, 0);
        assert_eq!(eq.cloak, 903, "the cloak bit is a different bit");
        assert!(held.slots[3].is_none(), "no helm model either");
        let (eq, _) = run(dressed(0x10));
        assert_eq!(eq.cloak, 0);
        assert_eq!(eq.helm, 900);

        // BONES 0x01: nothing is worn, however full the slots.
        let (eq, held) = run(dressed(0x01));
        assert_eq!(
            eq,
            Equipment {
                settled: true,
                ..default()
            }
        );
        assert!(held.slots.iter().all(Option::is_none));
    }

    /// InventoryType 15 is a bow, 25 thrown, 26 a gun, crossbow or wand.
    #[test]
    fn ranged_slot_hidden_unless_ranged_drawn() {
        for inv_type in [15, 25, 26] {
            for item_sheath in 0..=4u8 {
                assert_eq!(placement(2, inv_type, item_sheath, 0), None);
                assert_eq!(placement(2, inv_type, item_sheath, 1), None);
                let drawn = if inv_type == 15 {
                    attach_id::HAND_LEFT
                } else {
                    attach_id::HAND_RIGHT
                };
                assert_eq!(placement(2, inv_type, item_sheath, 2), Some(drawn));
            }
        }
    }

    #[test]
    fn melee_slots_stow_by_item_sheath_type() {
        assert_eq!(placement(0, 17, 1, 0), Some(attach_id::BACK_RIGHT));
        assert_eq!(placement(0, 21, 3, 0), Some(attach_id::HIP_MAIN));
        assert_eq!(placement(1, 14, 4, 0), Some(attach_id::SHIELD_BACK));
        assert_eq!(placement(0, 21, 3, 1), Some(attach_id::HAND_RIGHT));
    }

    #[test]
    fn ammo_attach_hands_the_volleying_bow_arrow_and_nothing_else() {
        assert_eq!(ammo_attach(Some(0x0f)), Some(attach_id::HAND_ARROW)); // bow
        assert_eq!(ammo_attach(Some(0x19)), None); // thrown: fails the 0x18 gate
        assert_eq!(ammo_attach(Some(0x1a)), None); // gun, crossbow or wand
        assert_eq!(ammo_attach(None), None); // no ranged record
    }

    /// The fields a worn look reads: `PLAYER_FLAGS`, `UNIT_FIELD_BYTES_0` and each slot's
    /// `PLAYER_VISIBLE_ITEM_<n>_ENTRYID`.
    const PLAYER_FLAGS: u16 = benilla_protocol::field::FIELD_PLAYER_FLAGS;
    const BYTES_0: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_0;

    fn wearing(flags: u32, entries: &[(u8, u32)]) -> ObjectStore {
        let mut pairs = vec![
            (BYTES_0, 1 | 1 << 8), // race 1 (human), class 1, gender 0 (male)
            (PLAYER_FLAGS, flags),
        ];
        for (slot, entry) in entries {
            pairs.push((
                benilla_protocol::field::player_visible_item_entry_field(*slot),
                *entry,
            ));
        }
        ObjectStore(ObjectFields::from_pairs(&pairs))
    }

    fn worn(display_info_id: u32, inventory_type: u32) -> ItemInfo {
        ItemInfo {
            display_info_id,
            inventory_type,
            ..crate::items::test_template("Worn")
        }
    }

    /// One resolve pass over a player in helm 900, cloak 800 and chest 700: the [`Equipment`] and
    /// whether the helm model attached.
    fn dress(flags: u32) -> (Equipment, bool) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        let mut items = Items::default();
        items.insert_template(100, Some(worn(900, 1))); // INVTYPE_HEAD
        items.insert_template(200, Some(worn(800, 16))); // INVTYPE_CLOAK
        items.insert_template(300, Some(worn(700, 5))); // INVTYPE_CHEST
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        app.insert_resource(items);
        app.init_resource::<benilla_session::net::GuidIndex>();
        app.insert_resource(NetCommands(tx));
        app.insert_resource(ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        ));
        let player = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Player,
                    display_id: Some(49),
                    scale: 1.0,
                },
                wearing(flags, &[(0, 100), (14, 200), (4, 300)]),
            ))
            .id();
        app.add_systems(Update, resolve_equipment);
        app.update();
        drop(rx);
        let w = app.world();
        let eq = *w.get::<Equipment>(player).expect("equipment resolved");
        let helm_attached = w
            .get::<HeldItems>(player)
            .is_some_and(|h| h.slots[3].is_some());
        (eq, helm_attached)
    }

    /// `PLAYER_FLAGS`' `HIDE_HELM 0x400` and `HIDE_CLOAK 0x800` zero the resolved display ids.
    #[test]
    fn the_hide_preferences_undress_the_helm_and_cloak_on_a_world_body() {
        let (shown, helm_attached) = dress(0);
        assert_eq!(shown.helm, 900, "no preference set: the helm is worn");
        assert_eq!(shown.cloak, 800, "…and so is the cloak");
        assert!(
            helm_attached,
            "…and the helm's attach sub-model is asked for"
        );

        let (hidden, helm_attached) = dress(0x400 | 0x800);
        assert_eq!(hidden.helm, 0, "hide-helm zeroes the head slot");
        assert_eq!(hidden.cloak, 0, "hide-cloak zeroes the back slot");
        assert!(
            !helm_attached,
            "the ATTACH half follows the geoset half — the two can never disagree"
        );
        assert_eq!(
            hidden.bodyslots, shown.bodyslots,
            "and nothing else the player is wearing moves"
        );
        assert!(hidden.settled, "the worn set is still fully resolved");
    }

    #[test]
    fn the_two_hide_preferences_do_not_reach_each_other() {
        let (helm_only, helm_attached) = dress(0x400);
        assert_eq!((helm_only.helm, helm_only.cloak), (0, 800));
        assert!(!helm_attached);
        let (cloak_only, helm_attached) = dress(0x800);
        assert_eq!((cloak_only.helm, cloak_only.cloak), (900, 0));
        assert!(helm_attached);
    }

    /// [`wearing`] with no hide bits, shown in `display` with native display `native`.
    fn shown_in(display: i32, native: i32, entries: &[(u8, u32)]) -> ObjectStore {
        let mut pairs = vec![
            (BYTES_0, 1 | 1 << 8),
            (
                benilla_protocol::field::FIELD_UNIT_DISPLAYID,
                display as u32,
            ),
            (
                benilla_protocol::field::FIELD_UNIT_NATIVEDISPLAYID,
                native as u32,
            ),
        ];
        for (slot, entry) in entries {
            pairs.push((
                benilla_protocol::field::player_visible_item_entry_field(*slot),
                *entry,
            ));
        }
        ObjectStore(ObjectFields::from_pairs(&pairs))
    }

    /// A world with a player in helm 900, shoulders 600, chest 700 and a sword 950 in `store`,
    /// shown in `display`, after one resolve pass.
    fn dress_app(
        store: ObjectStore,
        display: i32,
        creatures: Option<super::super::super::Creatures>,
    ) -> (App, Entity, crossbeam_channel::Receiver<ClientCommand>) {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        let mut items = Items::default();
        items.insert_template(100, Some(worn(900, 1))); // INVTYPE_HEAD
        items.insert_template(400, Some(worn(600, 3))); // INVTYPE_SHOULDERS
        items.insert_template(300, Some(worn(700, 5))); // INVTYPE_CHEST
        items.insert_template(500, Some(worn(950, 13))); // INVTYPE_WEAPON
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        app.insert_resource(items);
        app.init_resource::<benilla_session::net::GuidIndex>();
        app.insert_resource(NetCommands(tx));
        app.insert_resource(ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        ));
        if let Some(c) = creatures {
            app.insert_resource(c);
        }
        let player = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Player,
                    display_id: Some(display as u32),
                    scale: 1.0,
                },
                store,
            ))
            .id();
        app.add_systems(Update, resolve_equipment);
        app.update();
        (app, player, rx)
    }

    /// What [`dress_app`]'s player shows: the [`Equipment`], whether the helm and the shoulders
    /// attached, and the mainhand's dress.
    fn dressed(app: &App, player: Entity) -> (Equipment, bool, bool, Option<u32>) {
        let w = app.world();
        let eq = *w.get::<Equipment>(player).expect("equipment resolved");
        let slots = w.get::<HeldItems>(player).map(|h| h.slots);
        let helm = slots.is_some_and(|s| s[3].is_some());
        let shoulders = slots.is_some_and(|s| s[4].is_some() && s[5].is_some());
        let sword = w
            .get::<super::DressKey>(player)
            .and_then(|d| d.held[0])
            .map(|h| h.0);
        (eq, helm, shoulders, sword)
    }

    /// One resolve pass over [`dress_app`]'s player shown in `display` with native display
    /// `native`, with our early form cancel standing or not: what it shows ([`dressed`]).
    fn dress_in(
        display: i32,
        native: i32,
        suppressed: bool,
        creatures: Option<super::super::super::Creatures>,
    ) -> (Equipment, bool, bool, Option<u32>) {
        let mut store = shown_in(display, native, &[(0, 100), (2, 400), (4, 300), (15, 500)]);
        if suppressed {
            store.0.suppress_form();
        }
        let (app, player, _rx) = dress_app(store, display, creatures);
        dressed(&app, player)
    }

    /// The form gate (`0x7202c0`) on a player's own items (`0x6e091c`, `0x6e09e3`): in another
    /// display than its native one (`.morph`), and one that doesn't wear items, the body shows
    /// none of them, helm and shoulders included, while the weapons, which no form gate holds
    /// (`0x72dbc0`), stay.
    #[test]
    fn a_morphed_player_wears_none_of_its_own_items() {
        // A gnome (native 1563) in a human man's display (49), as `.morph 49` leaves it.
        let (eq, helm, shoulders, sword) = dress_in(49, 1563, false, None);
        assert_eq!(
            eq,
            Equipment {
                settled: true,
                look: eq.look,
                ..default()
            },
            "no armour, cloak or helm on the body, and nothing to wait on"
        );
        assert!(eq.look.is_some(), "the player's own look still dresses it");
        assert!(!helm && !shoulders, "no helm or shoulder model attaches");
        assert_eq!(sword, Some(950), "the sword stays in the hand");

        // In its own display everything is worn.
        let (eq, helm, shoulders, sword) = dress_in(1563, 1563, false, None);
        assert_eq!((eq.helm, eq.bodyslots[1]), (900, 700));
        assert!(eq.settled);
        assert!(helm && shoulders);
        assert_eq!(sword, Some(950));
    }

    /// The gate's other legs: a display whose model and extra row both say it wears items
    /// (`0x7202ce`-`0x7202ec`), and our own early form cancel (`[unit+0x9f4]`, `0x7202ee`).
    #[test]
    fn a_display_that_wears_items_or_an_early_form_cancel_keeps_them() {
        let creatures = || {
            Some(super::super::super::Creatures::from_catalog(
                benilla_formats::CreatureCatalog::from_worn_flags([
                    (2000, 0x4, Some(0x1)),
                    (2001, 0x4, Some(0x0)),
                    (2002, 0x4, None),
                ]),
            ))
        };
        let (eq, helm, shoulders, ..) = dress_in(2000, 1563, false, creatures());
        assert_eq!((eq.helm, eq.bodyslots[1]), (900, 700), "flag 0x4 and 0x1");
        assert!(helm && shoulders);
        for display in [2001, 2002] {
            let (eq, helm, shoulders, ..) = dress_in(display, 1563, false, creatures());
            assert_eq!((eq.helm, eq.bodyslots[1]), (0, 0), "display {display}");
            assert!(!helm && !shoulders, "display {display}");
        }
        // The cancel standing: the gate opens whatever is shown.
        let (eq, helm, shoulders, ..) = dress_in(49, 1563, true, None);
        assert_eq!((eq.helm, eq.bodyslots[1]), (900, 700));
        assert!(helm && shoulders);
    }

    /// A player drawn as a creature (`[unit+0x9d4]` set) wears none of its items in its native
    /// display: that leg of the gate compares the creature's display (`0x7202f7`-`0x720314`).
    #[test]
    fn a_player_drawn_as_a_creature_wears_none_of_its_own_items() {
        let store = shown_in(1563, 1563, &[(0, 100), (2, 400), (4, 300), (15, 500)]);
        let (mut app, player, _rx) = dress_app(store, 1563, None);
        assert_eq!(dressed(&app, player).0.helm, 900);
        let creature = crate::units::entities::seen_as::SeenAsCreature::showing(15_880);
        let mut body = app.world_mut().entity_mut(player);
        body.insert(creature);
        body.get_mut::<NetEntity>().unwrap().display_id = Some(15_880);
        app.update();
        let (eq, helm, shoulders, sword) = dressed(&app, player);
        assert_eq!((eq.helm, eq.bodyslots[1]), (0, 0));
        assert!(!helm && !shoulders);
        assert_eq!(sword, Some(950), "the weapon stays");
    }

    /// The entries `rx` saw asked for, in order.
    fn asked(rx: &crossbeam_channel::Receiver<ClientCommand>) -> Vec<u32> {
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::ItemQuery { entry, .. } => Some(entry),
                _ => None,
            })
            .collect()
    }

    /// Through a closed form gate an item is asked for only when its field changes (`0x6e1e10`
    /// -> `0x6e08c0`, whose lookup at `0x6e08e1` comes before the gate at `0x6e091c`), never at the
    /// model's load (`0x6e09e0` returns at `0x6e09e3` first); the body waits on none of them.
    #[test]
    fn a_morphed_player_asks_only_for_an_item_that_changes() {
        let chest = benilla_protocol::field::player_visible_item_entry_field(4);
        // Seen first already morphed, in an uncached shoulder, chest and legs: nothing asked.
        let worn = [(2, 330), (4, 310), (6, 320)];
        let (mut app, player, rx) = dress_app(shown_in(49, 1563, &worn), 49, None);
        assert_eq!(asked(&rx), Vec::<u32>::new(), "no ask at the model's load");
        // The chest changes while morphed: the new one is asked for, and dresses nothing.
        app.world_mut()
            .get_mut::<ObjectStore>(player)
            .unwrap()
            .0
            .merge(ObjectFields::from_pairs(&[(chest, 311)]));
        app.update();
        assert_eq!(
            asked(&rx),
            vec![311],
            "only the changed item is asked for, not the unchanged shoulder and legs"
        );
        let eq = *app.world().get::<Equipment>(player).unwrap();
        assert_eq!(eq.bodyslots, [0; 8]);
        assert!(eq.settled, "the body waits on no answer");
        // In its own display the uncached chest is asked for at once, and waited on.
        let (app, player, rx) = dress_app(shown_in(1563, 1563, &[(4, 310)]), 1563, None);
        assert_eq!(asked(&rx), vec![310]);
        assert!(!app.world().get::<Equipment>(player).unwrap().settled);
    }

    /// Through a closed form gate a hidden helm or cloak is asked for when its hide bit turns to
    /// shown, as the show halves look the item up (`0x6e0e1a`, `0x6e0f10`) before the gate
    /// (`0x6e0e25`, `0x6e0f1b`); one already shown is not asked for when the other is, hiding asks
    /// nothing (`0x6dd0f0`, `0x6dd1b0` read no item), and the body still wears neither. Each step
    /// checks entries no step asked for before, since a pending one is not asked again.
    #[test]
    fn a_morphed_player_asks_for_a_helm_or_cloak_shown_again() {
        let flags = |app: &mut App, player: Entity, bits: u32| {
            app.world_mut()
                .get_mut::<ObjectStore>(player)
                .unwrap()
                .0
                .merge(ObjectFields::from_pairs(&[(PLAYER_FLAGS, bits)]));
            app.update();
        };
        // A morphed player with an uncached helm and cloak, the hide bits `hidden` at load:
        // nothing asked then.
        let morphed = |helm: u32, cloak: u32, hidden: u32| {
            let mut store = shown_in(49, 1563, &[(0, helm), (4, 310), (14, cloak)]);
            store
                .0
                .merge(ObjectFields::from_pairs(&[(PLAYER_FLAGS, hidden)]));
            let (app, player, rx) = dress_app(store, 49, None);
            assert_eq!(asked(&rx), Vec::<u32>::new(), "no ask at the model's load");
            (app, player, rx)
        };
        // Both hidden, the helm shown again: only the helm is asked for.
        let (mut app, player, rx) = morphed(120, 220, 0x400 | 0x800);
        flags(&mut app, player, 0x800);
        assert_eq!(
            asked(&rx),
            vec![120],
            "the helm shown again, not the hidden cloak"
        );
        // The helm shown all along, the cloak shown again: only the cloak.
        let (mut app, player, rx) = morphed(130, 230, 0x800);
        flags(&mut app, player, 0);
        assert_eq!(
            asked(&rx),
            vec![230],
            "the cloak shown again, not the shown helm"
        );
        // Both shown, then hidden: nothing asked, and nothing dresses the body.
        let (mut app, player, rx) = morphed(140, 240, 0);
        flags(&mut app, player, 0x400 | 0x800);
        assert_eq!(asked(&rx), Vec::<u32>::new(), "hiding asks nothing");
        let eq = *app.world().get::<Equipment>(player).unwrap();
        assert_eq!((eq.helm, eq.cloak, eq.bodyslots), (0, 0, [0; 8]));
        assert!(eq.settled, "the body waits on no answer");
    }

    /// The override `[unit+0x9d4]` our early form cancel sets (`0x721d6b`) goes with the cancel
    /// when the form byte moves (`0x6da174`, `0x6da18c`), so the gate's last leg reads the shown
    /// display against the native one again (`0x720315`): a player still shown in its form's
    /// display wears none of its own items until the native display comes back.
    #[test]
    fn the_cancels_display_override_ends_with_it() {
        let bytes_2 = benilla_protocol::field::FIELD_UNIT_BYTES_2;
        let displayid = benilla_protocol::field::FIELD_UNIT_DISPLAYID;
        // A gnome (native 1563) in cat form (form 1, display 892), its cancel standing.
        let mut store = shown_in(892, 1563, &[(0, 100), (2, 400), (4, 300), (15, 500)]);
        store
            .0
            .merge(ObjectFields::from_pairs(&[(bytes_2, 1 << 24)]));
        store.0.suppress_form();
        let (mut app, player, _rx) = dress_app(store, 892, None);
        let (eq, helm, shoulders, _) = dressed(&app, player);
        assert_eq!(
            (eq.helm, eq.bodyslots[1]),
            (900, 700),
            "the cancel opens the gate"
        );
        assert!(helm && shoulders);
        // The server's form byte moves first: the cancel and its override end.
        let set = |app: &mut App, pairs: &[(u16, u32)]| {
            app.world_mut()
                .get_mut::<ObjectStore>(player)
                .unwrap()
                .0
                .merge(ObjectFields::from_pairs(pairs));
            app.update();
        };
        set(&mut app, &[(bytes_2, 0)]);
        let (eq, helm, shoulders, sword) = dressed(&app, player);
        assert_eq!(
            (eq.helm, eq.bodyslots[1]),
            (0, 0),
            "still in the cat's display"
        );
        assert!(!helm && !shoulders);
        assert_eq!(sword, Some(950));
        // Then the native display: everything is worn again.
        set(&mut app, &[(displayid, 1563)]);
        let (eq, helm, shoulders, _) = dressed(&app, player);
        assert_eq!((eq.helm, eq.bodyslots[1]), (900, 700));
        assert!(helm && shoulders);
    }

    /// The extra-row dress's world: a human (native display 1563) in guild 7, whose crest is
    /// designed, wearing helm 900 (entry 100), shoulders 600 (400), chest 700 (300), cloak 800
    /// (200), tabard 750 (600) and a sword 950 (500), shown in `display` with `PLAYER_FLAGS`
    /// `flags` and our early form cancel standing or not. Display 2001 is a humanoid NPC's, model
    /// flag 0x4 and an extra row without 0x1, worn as a race 2, sex 1 body in helm 910, shoulders
    /// 610, chest 710, tabard 790 and cape 810; 49 has no row. `Item.dbc` rows 510 (a head of
    /// display 777) and 511 (a robe of 778) are cached for the swaps. `in_chair` puts our own body
    /// in the barber chair.
    fn morph_world(display: i32, flags: u32, suppressed: bool, in_chair: bool) -> (App, Entity) {
        use benilla_formats::{ItemDbcRow, ItemDisplay, ItemDisplayCatalog, NpcAppearance};
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.add_message::<crate::spell::aura_visual::AuraProc>();
        app.add_message::<crate::units::creature_anim::KitEffectClear>();
        app.add_message::<crate::units::creature_anim::UnitEffectClear>();
        let mut items = Items::default();
        items.insert_template(100, Some(worn(900, 1))); // INVTYPE_HEAD
        items.insert_template(400, Some(worn(600, 3))); // INVTYPE_SHOULDERS
        items.insert_template(300, Some(worn(700, 5))); // INVTYPE_CHEST
        items.insert_template(200, Some(worn(800, 16))); // INVTYPE_CLOAK
        items.insert_template(600, Some(worn(750, 19))); // INVTYPE_TABARD
        items.insert_template(500, Some(worn(950, 13))); // INVTYPE_WEAPON
        items.insert_template(510, Some(worn(1, 1)));
        items.insert_template(511, Some(worn(1, 20)));
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        app.insert_resource(items);
        app.init_resource::<benilla_session::net::GuidIndex>();
        app.insert_resource(NetCommands(tx));
        let catalog = ItemDisplayCatalog::from_displays(
            [777, 778]
                .into_iter()
                .map(|d| (d, ItemDisplay::default()))
                .collect(),
        );
        let mut displays = ItemDisplays::icons_for_tests(catalog);
        for (item, display, inventory_type) in [(510, 777, 1), (511, 778, 20)] {
            displays.item_dbc.insert(
                item,
                ItemDbcRow {
                    display,
                    inventory_type,
                    ..Default::default()
                },
            );
        }
        app.insert_resource(displays);
        let mut creatures = super::super::super::Creatures::from_catalog(
            benilla_formats::CreatureCatalog::from_worn_flags([(2001, 0x4, Some(0x0))]),
        );
        creatures.models.insert(
            2001,
            super::super::super::display::DisplayModel {
                is_character_body: true,
                npc_appearance: Some(NpcAppearance {
                    race: 2,
                    sex: 1,
                    skin: 0,
                    face: 0,
                    hair_style: 0,
                    hair_color: 0,
                    facial_hair: 0,
                    equipment: [910, 610, 0, 710, 0, 0, 0, 0, 0, 790],
                    cape: 810,
                    bake_name: None,
                    flags: 0,
                }),
                ..super::super::super::display::empty_shell()
            },
        );
        app.insert_resource(creatures);
        let mut guilds = crate::windows::guild::GuildCache::default();
        guilds.answer_for_tests(&benilla_protocol::messages::GuildQueryResponse {
            guild_id: 7,
            name: "Crest".into(),
            emblem_style: 1,
            emblem_color: 1,
            border_style: 1,
            border_color: 1,
            background_color: 1,
            ..Default::default()
        });
        app.insert_resource(guilds);
        if in_chair {
            app.insert_resource(crate::windows::barber::BarberBody {
                open: true,
                preview: None,
            });
        }
        let mut pairs = vec![
            (BYTES_0, 1 | 1 << 8),
            (PLAYER_FLAGS, flags),
            (benilla_protocol::field::FIELD_PLAYER_GUILDID, 7),
            (
                benilla_protocol::field::FIELD_UNIT_DISPLAYID,
                display as u32,
            ),
            (benilla_protocol::field::FIELD_UNIT_NATIVEDISPLAYID, 1563),
        ];
        for (slot, entry) in [
            (0, 100),
            (2, 400),
            (4, 300),
            (14, 200),
            (18, 600),
            (15, 500),
        ] {
            pairs.push((
                benilla_protocol::field::player_visible_item_entry_field(slot),
                entry,
            ));
        }
        let mut store = ObjectStore(ObjectFields::from_pairs(&pairs));
        if suppressed {
            store.0.suppress_form();
        }
        let mut player = app.world_mut().spawn((
            NetEntity {
                kind: EntityKind::Player,
                display_id: Some(display as u32),
                scale: 1.0,
            },
            store,
        ));
        if in_chair {
            player.insert(benilla_session::net::SelfPlayer);
        }
        let player = player.id();
        app.add_systems(Update, resolve_equipment);
        app.update();
        drop(rx);
        (app, player)
    }

    /// What [`morph_shows`] reads: the [`Equipment`], the helm model's display and kind, the
    /// shoulders' display, and the mainhand's.
    type MorphShows = (
        Equipment,
        Option<(u32, super::super::ItemModelKind)>,
        Option<u32>,
        Option<u32>,
    );

    /// What [`morph_world`]'s player shows: its [`Equipment`], the helm model's display and kind,
    /// the shoulders' display, and the mainhand's.
    fn morph_shows(app: &App, player: Entity) -> MorphShows {
        let w = app.world();
        let eq = *w.get::<Equipment>(player).expect("equipment resolved");
        let slots = w.get::<HeldItems>(player).map(|h| h.slots);
        let helm = slots.and_then(|s| s[3]).map(|h| (h.display, h.kind));
        let shoulders = slots
            .and_then(|s| s[4].zip(s[5]))
            .filter(|(l, r)| l.display == r.display)
            .map(|(l, _)| l.display);
        let sword = w
            .get::<super::DressKey>(player)
            .and_then(|d| d.held[0])
            .map(|h| h.0);
        (eq, helm, shoulders, sword)
    }

    /// Through a closed form gate a player in a humanoid NPC's display wears that display's extra
    /// row as the NPC does (`0x7301fe`-`0x730235`): its armour, helm and shoulders, the helm model
    /// in the row's race and sex (`0x730199`), and nothing of its own but the sword (`0x72dbc0`).
    #[test]
    fn a_player_morphed_into_a_humanoid_npc_wears_that_npcs_armour() {
        let (app, player) = morph_world(2001, 0, false, false);
        let (eq, helm, shoulders, sword) = morph_shows(&app, player);
        assert_eq!(
            eq.bodyslots,
            [0, 710, 0, 0, 0, 0, 0, 790],
            "the row's chest and tabard"
        );
        assert_eq!(eq.helm, 910);
        assert!(eq.settled);
        assert_eq!(
            helm,
            Some((910, super::super::ItemModelKind::Helm { race: 2, sex: 1 })),
            "the row's helm in the row's race and sex"
        );
        assert_eq!(shoulders, Some(610), "the row's shoulders");
        assert_eq!(sword, Some(950), "the sword stays in the hand");

        // A display with no extra row leaves the body bare.
        let (app, player) = morph_world(49, 0, false, false);
        let (eq, helm, shoulders, sword) = morph_shows(&app, player);
        assert_eq!((eq.bodyslots, eq.cloak, eq.helm), ([0; 8], 0, 0));
        assert_eq!((helm, shoulders, sword), (None, None, Some(950)));
    }

    /// The cloak: the player's own only through the gate, and under its hide bit; through a closed
    /// gate the row's cape, which no hide bit takes off (`0x4f2830` reads none).
    #[test]
    fn a_morphed_player_wears_the_rows_cape_and_never_its_own_cloak() {
        let cloak = |display, flags| {
            let (app, player) = morph_world(display, flags, false, false);
            morph_shows(&app, player).0.cloak
        };
        assert_eq!(cloak(1563, 0), 800, "its own, in its own display");
        assert_eq!(cloak(1563, 0x800), 0, "hidden by its bit");
        assert_eq!(cloak(49, 0), 0, "not through a closed gate");
        assert_eq!(cloak(2001, 0), 810, "the row's cape");
        assert_eq!(
            cloak(2001, 0x800),
            810,
            "the hide bit doesn't reach the row's"
        );
        let (app, player) = morph_world(2001, 0x400, false, false);
        let (eq, helm, ..) = morph_shows(&app, player);
        assert_eq!(
            (eq.helm, helm.map(|h| h.0)),
            (910, Some(910)),
            "nor the helm's bit"
        );
    }

    /// The tabard: the player's own and its guild crest only through the gate (`0x6e091c`, the
    /// crest at `0x6db510`); through a closed gate the row's tabard, crestless.
    #[test]
    fn a_morphed_player_wears_the_rows_tabard_without_its_crest() {
        let tabard = |display| {
            let (app, player) = morph_world(display, 0, false, false);
            let eq = morph_shows(&app, player).0;
            (eq.bodyslots[7], eq.emblem.is_some())
        };
        assert_eq!(tabard(1563), (750, true), "its own, crested");
        assert_eq!(tabard(49), (0, false), "none through a closed gate");
        assert_eq!(tabard(2001), (790, false), "the row's, with no crest");
    }

    /// The swaps through the gate (`0x6f8343`): a morphed player takes a head swap only, over the
    /// row's helm until it ends (`0x7237a2`); our early form cancel opens the gate, so a robe swap
    /// lands too.
    #[test]
    fn a_morphed_players_swaps_pass_the_head_only_while_the_cancel_stands() {
        let swap = |app: &mut App, player, spell_id, kit_id, item| {
            app.world_mut()
                .write_message(crate::spell::aura_visual::AuraProc::Begin {
                    entity: player,
                    spell_id,
                    nodes: vec![crate::spell::aura_visual::AuraNode::ItemSwap(item)],
                    kit_id,
                    body_only: false,
                });
        };
        for (display, row_helm) in [(49, 0), (2001, 910)] {
            let (mut app, player) = morph_world(display, 0, false, false);
            swap(&mut app, player, 44212, 8381, 510);
            swap(&mut app, player, 61401, 12024, 511);
            app.update();
            let (eq, helm, ..) = morph_shows(&app, player);
            assert_eq!((eq.helm, helm.map(|h| h.0)), (777, Some(777)), "{display}");
            assert_ne!(eq.bodyslots[1], 778, "{display}: no robe through the gate");
            app.world_mut()
                .write_message(crate::units::creature_anim::KitEffectClear {
                    entity: player,
                    kit_id: 8381,
                    spell_id: None,
                    fade: None,
                });
            app.update();
            let (eq, helm, ..) = morph_shows(&app, player);
            assert_eq!(eq.helm, row_helm, "{display}: the row's helm is back");
            assert_eq!(helm.map(|h| h.0), Some(row_helm).filter(|d| *d != 0));
        }
        // The cancel standing, in a display with no row.
        let (mut app, player) = morph_world(49, 0, true, false);
        swap(&mut app, player, 61401, 12024, 511);
        app.update();
        assert_eq!(
            morph_shows(&app, player).0.bodyslots[1],
            778,
            "the robe lands"
        );
    }

    /// The barber chair takes the helm off our own body only through the gate (`0x52fa00`): in a
    /// humanoid NPC's display the row's helm stays, and in a display with no row a head swap,
    /// in both halves.
    #[test]
    fn the_barber_chair_leaves_a_morphed_players_helm_on() {
        let (app, player) = morph_world(1563, 0, false, true);
        let (eq, helm, ..) = morph_shows(&app, player);
        assert_eq!((eq.helm, helm), (0, None), "its own helm comes off");
        let (app, player) = morph_world(2001, 0, false, true);
        let (eq, helm, ..) = morph_shows(&app, player);
        assert_eq!(
            (eq.helm, helm.map(|h| h.0)),
            (910, Some(910)),
            "the row's stays"
        );
        let (mut app, player) = morph_world(49, 0, false, true);
        app.world_mut()
            .write_message(crate::spell::aura_visual::AuraProc::Begin {
                entity: player,
                spell_id: 44212,
                nodes: vec![crate::spell::aura_visual::AuraNode::ItemSwap(510)],
                kit_id: 8381,
                body_only: false,
            });
        app.update();
        let (eq, helm, ..) = morph_shows(&app, player);
        assert_eq!(
            (eq.helm, helm.map(|h| h.0)),
            (777, Some(777)),
            "a head swap stays"
        );
    }

    /// The barber chair takes the shoulders off our own body whatever it shows (`0x52fa1a`-
    /// `0x52fa1e`, outside the form gate): its own, and a humanoid NPC display's row's.
    #[test]
    fn the_barber_chair_takes_a_morphed_players_shoulders_off() {
        let shoulders = |display, in_chair| {
            let (app, player) = morph_world(display, 0, false, in_chair);
            morph_shows(&app, player).2
        };
        assert_eq!(shoulders(1563, false), Some(600));
        assert_eq!(shoulders(1563, true), None, "its own come off");
        assert_eq!(shoulders(2001, false), Some(610));
        assert_eq!(shoulders(2001, true), None, "the row's come off");
    }

    /// `0x758e50`: a worn entry with no record yet dresses off its `Item.dbc` row, and an entry
    /// with neither keeps the body waiting on the answer.
    #[test]
    fn an_uncached_worn_item_dresses_off_its_item_dbc_row() {
        let run = |helm_row: bool| {
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
            let mut items = Items::default();
            items.insert_template(200, Some(worn(800, 16)));
            let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
            app.insert_resource(items);
            app.init_resource::<benilla_session::net::GuidIndex>();
            app.insert_resource(NetCommands(tx));
            let mut displays = ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
            );
            if helm_row {
                displays.item_dbc.insert(
                    100,
                    benilla_formats::ItemDbcRow {
                        display: 555,
                        inventory_type: 1,
                        ..Default::default()
                    },
                );
            }
            app.insert_resource(displays);
            let player = app
                .world_mut()
                .spawn((
                    NetEntity {
                        kind: EntityKind::Player,
                        display_id: Some(49),
                        scale: 1.0,
                    },
                    wearing(0, &[(0, 100), (14, 200)]),
                ))
                .id();
            app.add_systems(Update, resolve_equipment);
            app.update();
            let asked = rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::ItemQuery { entry: 100, .. }));
            (*app.world().get::<Equipment>(player).unwrap(), asked)
        };
        let (eq, asked) = run(true);
        assert_eq!((eq.helm, eq.cloak), (555, 800));
        assert!(eq.settled, "a row stands in for the record");
        assert!(asked, "the record is still asked for");
        let (eq, _) = run(false);
        assert_eq!(eq.helm, 0);
        assert!(!eq.settled, "neither: the body waits on the answer");
    }

    /// A world with a hidden-helm player in helm 900, `Item.dbc` row 500 a head item of display
    /// 777 and row 501 a robe of display 778, and the kit lanes registered.
    fn swap_world(flags: u32) -> (App, Entity, crossbeam_channel::Receiver<ClientCommand>) {
        use benilla_formats::{ItemDbcRow, ItemDisplay, ItemDisplayCatalog};
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.add_message::<crate::spell::aura_visual::AuraProc>();
        app.add_message::<crate::units::creature_anim::KitEffectClear>();
        app.add_message::<crate::units::creature_anim::UnitEffectClear>();
        let mut items = Items::default();
        items.insert_template(100, Some(worn(900, 1)));
        items.insert_template(501, Some(worn(778, 20)));
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        app.insert_resource(items);
        app.init_resource::<benilla_session::net::GuidIndex>();
        app.insert_resource(NetCommands(tx));
        let catalog = ItemDisplayCatalog::from_displays(
            [900, 777, 778]
                .into_iter()
                .map(|d| (d, ItemDisplay::default()))
                .collect(),
        );
        let mut displays = ItemDisplays::icons_for_tests(catalog);
        for (item, display, inventory_type) in [(500, 777, 1), (501, 778, 20)] {
            displays.item_dbc.insert(
                item,
                ItemDbcRow {
                    display,
                    inventory_type,
                    ..Default::default()
                },
            );
        }
        app.insert_resource(displays);
        let player = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Player,
                    display_id: Some(49),
                    scale: 1.0,
                },
                wearing(flags, &[(0, 100)]),
            ))
            .id();
        app.add_systems(Update, resolve_equipment);
        app.update();
        (app, player, rx)
    }

    fn swap_begin(app: &mut App, entity: Entity, spell_id: u32, kit_id: u32, item: u32) {
        app.world_mut()
            .write_message(crate::spell::aura_visual::AuraProc::Begin {
                entity,
                spell_id,
                nodes: vec![crate::spell::aura_visual::AuraNode::ItemSwap(item)],
                kit_id,
                body_only: false,
            });
    }

    fn helm(app: &App, player: Entity) -> (u32, Option<u32>) {
        let w = app.world();
        let held = w.get::<HeldItems>(player).and_then(|h| h.slots[3]);
        (
            w.get::<Equipment>(player).unwrap().helm,
            held.map(|s| s.display),
        )
    }

    /// CharProc 17 waits on a late template, then dresses the head, model and geoset half alike;
    /// the aura's end puts the worn helm back.
    #[test]
    fn an_item_swap_applies_on_its_late_template_and_restores_at_the_aura_end() {
        let (mut app, player, rx) = swap_world(0);
        assert_eq!(helm(&app, player), (900, Some(900)));
        swap_begin(&mut app, player, 44212, 8381, 500);
        app.update();
        assert_eq!(helm(&app, player), (900, Some(900)), "no template yet");
        assert!(
            rx.try_iter()
                .any(|c| matches!(c, ClientCommand::ItemQuery { entry: 500, .. })),
            "the item cache is asked"
        );
        app.world_mut()
            .resource_mut::<Items>()
            .insert_template(500, Some(worn(1, 1)));
        app.update();
        assert_eq!(
            helm(&app, player),
            (777, Some(777)),
            "the Item.dbc row's display, not the template's"
        );
        app.world_mut()
            .write_message(crate::spell::aura_visual::AuraProc::Reap {
                entity: player,
                spell_id: 44212,
            });
        app.update();
        assert_eq!(helm(&app, player), (900, Some(900)));
    }

    /// A cached item applies the frame its kit plays, over a hidden helm and on the chest for a
    /// robe; a kit clear ends it.
    #[test]
    fn a_cached_item_swap_applies_at_once_and_a_kit_clear_ends_it() {
        let (mut app, player, _rx) = swap_world(0x400);
        assert_eq!(helm(&app, player), (0, None));
        app.world_mut()
            .resource_mut::<Items>()
            .insert_template(500, Some(worn(1, 1)));
        swap_begin(&mut app, player, 44212, 8381, 500);
        swap_begin(&mut app, player, 61401, 12024, 501);
        app.update();
        assert_eq!(
            helm(&app, player),
            (777, Some(777)),
            "a swap wins over hide-helm"
        );
        let chest = |app: &App| app.world().get::<Equipment>(player).unwrap().bodyslots[1];
        assert_eq!(chest(&app), 778);
        app.world_mut()
            .write_message(crate::units::creature_anim::KitEffectClear {
                entity: player,
                kit_id: 8381,
                spell_id: None,
                fade: None,
            });
        app.update();
        assert_eq!(helm(&app, player), (0, None), "hidden again");
        assert_eq!(chest(&app), 778, "the other kit's swap stays");
    }

    /// The effect-list clear ends the swaps it reaches, each putting its slot's own item back: a
    /// death spares a death-persistent spell's, a release takes it too (`0x744ac0`, `0x6f8700`).
    #[test]
    fn a_list_clear_ends_the_swaps_but_a_death_persistent_spells() {
        use crate::units::creature_anim::{EffectListClear, UnitEffectClear};
        let (mut app, player, _rx) = swap_world(0);
        app.insert_resource(EffectListClear::death_persistent_for_tests(61401));
        app.world_mut()
            .resource_mut::<Items>()
            .insert_template(500, Some(worn(1, 1)));
        swap_begin(&mut app, player, 44212, 8381, 500);
        swap_begin(&mut app, player, 61401, 12024, 501);
        app.update();
        let chest = |app: &App| app.world().get::<Equipment>(player).unwrap().bodyslots[1];
        assert_eq!((helm(&app, player).0, chest(&app)), (777, 778));
        let clear = |app: &mut App, mode| {
            app.world_mut().write_message(UnitEffectClear {
                entity: player,
                mode,
            });
            app.update();
        };
        clear(&mut app, EffectListClear::Death);
        assert_eq!(
            helm(&app, player),
            (900, Some(900)),
            "the worn helm is back"
        );
        assert_eq!(chest(&app), 778, "the persistent spell's swap stays");
        clear(&mut app, EffectListClear::Release);
        assert_ne!(chest(&app), 778, "the release ends it");
    }

    /// A denied item is asked again by the next effect, which waits on that answer; a denial still
    /// dresses the item's `Item.dbc` row.
    #[test]
    fn a_denied_item_is_asked_again_by_the_next_effect() {
        let (mut app, player, rx) = swap_world(0);
        let asks = |rx: &crossbeam_channel::Receiver<ClientCommand>| {
            rx.try_iter()
                .filter(|c| matches!(c, ClientCommand::ItemQuery { entry: 500, .. }))
                .count()
        };
        swap_begin(&mut app, player, 44212, 8381, 500);
        app.update();
        assert_eq!(asks(&rx), 1);
        app.world_mut()
            .resource_mut::<Items>()
            .insert_template(500, None);
        app.update();
        assert_eq!(helm(&app, player), (777, Some(777)), "the denial applies");
        assert_eq!(asks(&rx), 0, "the polling read keeps the denial");
        app.world_mut()
            .write_message(crate::units::creature_anim::KitEffectClear {
                entity: player,
                kit_id: 8381,
                spell_id: None,
                fade: None,
            });
        swap_begin(&mut app, player, 44212, 8382, 500);
        app.update();
        assert_eq!(asks(&rx), 1, "the next effect asks again");
        assert_eq!(helm(&app, player), (900, Some(900)), "and waits on it");
        app.world_mut()
            .resource_mut::<Items>()
            .insert_template(500, None);
        app.update();
        assert_eq!(helm(&app, player), (777, Some(777)));
    }

    /// An unmarked store edit must not land, as the gate skips the unit; a marked one must.
    #[test]
    fn an_unchanged_unit_is_not_rebuilt_and_a_real_change_still_lands() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        let mut items = Items::default();
        items.insert_template(100, Some(worn(900, 1))); // INVTYPE_HEAD
        items.insert_template(101, Some(worn(901, 1))); // the swap target
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        app.insert_resource(items);
        app.init_resource::<benilla_session::net::GuidIndex>();
        app.insert_resource(NetCommands(tx));
        app.insert_resource(ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        ));
        let player = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Player,
                    display_id: Some(49),
                    scale: 1.0,
                },
                wearing(0, &[(0, 100)]),
            ))
            .id();
        app.add_systems(Update, resolve_equipment);
        app.update(); // the first run resolves
        app.update(); // steady state: this frame skips
        assert_eq!(app.world().get::<Equipment>(player).unwrap().helm, 900);

        // Helm entry 100 to 101 without marking the store changed.
        app.world_mut()
            .get_mut::<ObjectStore>(player)
            .unwrap()
            .bypass_change_detection()
            .0
            .merge(ObjectFields::from_pairs(&[(
                benilla_protocol::field::player_visible_item_entry_field(0),
                101,
            )]));
        app.update();
        assert_eq!(
            app.world().get::<Equipment>(player).unwrap().helm,
            900,
            "an unmarked store must not be rebuilt — the gate held"
        );

        // Marked changed, as every wire update is.
        app.world_mut()
            .get_mut::<ObjectStore>(player)
            .unwrap()
            .set_changed();
        app.update();
        assert_eq!(
            app.world().get::<Equipment>(player).unwrap().helm,
            901,
            "a marked store rebuilds — the gate opens"
        );
        drop(rx);
    }

    #[test]
    fn a_disarm_takes_a_drawn_weapon_off_the_hand_and_leaves_a_stowed_one() {
        use crate::units::creature_anim::Wielded;

        /// Raw field indices; byte 0 of `UNIT_FIELD_BYTES_2` is the sheath state.
        const UNIT_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
        const UNIT_BYTES_2: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_2;
        const VISIBLE_ITEM_MAINHAND_ENTRY: u16 =
            benilla_protocol::field::player_visible_item_entry_field(15);
        /// `UNIT_FLAG_DISARMED`.
        const DISARMED: u32 = 0x0020_0000;

        // A one-handed sword (class 2, subclass 7, InventoryType 21) of sheath type 3: the hip.
        let store = |flags: u32, sheath: u8| {
            ObjectStore(ObjectFields::from_pairs(&[
                (BYTES_0, 1 | 1 << 8), // race 1 (human), class 1, male
                (UNIT_FLAGS, flags),
                (UNIT_BYTES_2, u32::from(sheath)),
                (VISIBLE_ITEM_MAINHAND_ENTRY, 500),
            ]))
        };
        let spawn = |flags: u32, sheath: u8| {
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
            let mut items = Items::default();
            items.insert_template(
                500,
                Some(ItemInfo {
                    class: 2,
                    subclass: 7,
                    display_info_id: 950,
                    inventory_type: 21,
                    sheath: 3,
                    ..crate::items::test_template("Worn Shortsword")
                }),
            );
            let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
            app.insert_resource(items);
            app.init_resource::<benilla_session::net::GuidIndex>();
            app.insert_resource(NetCommands(tx));
            app.insert_resource(ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(
                    std::collections::HashMap::new(),
                ),
            ));
            let player = app
                .world_mut()
                .spawn((
                    NetEntity {
                        kind: EntityKind::Player,
                        display_id: Some(49),
                        scale: 1.0,
                    },
                    store(flags, sheath),
                ))
                .id();
            app.add_systems(Update, resolve_equipment);
            app.update();
            (app, player, rx)
        };
        fn mainhand(app: &App, player: Entity) -> Option<u16> {
            app.world()
                .get::<HeldItems>(player)
                .and_then(|h| h.slots[0].as_ref())
                .map(|slot| slot.attach)
        }

        // (1) Drawn at the edge: detached, and not put back on the hip either.
        let (mut app, player, rx) = spawn(0, 1);
        assert_eq!(
            mainhand(&app, player),
            Some(attach_id::HAND_RIGHT),
            "control: drawn, in the right hand"
        );
        *app.world_mut().get_mut::<ObjectStore>(player).unwrap() = store(DISARMED, 1);
        app.update();
        assert!(
            app.world().get::<Wielded>(player).unwrap().disarmed,
            "the flag reached the hands"
        );
        assert_eq!(
            mainhand(&app, player),
            None,
            "a drawn weapon leaves the hand on the disarm edge"
        );
        // It comes back when the flag clears.
        *app.world_mut().get_mut::<ObjectStore>(player).unwrap() = store(0, 1);
        app.update();
        assert_eq!(
            mainhand(&app, player),
            Some(attach_id::HAND_RIGHT),
            "re-armed: the weapon is put back"
        );
        drop(rx);

        // (2) Stowed at the edge: it stays on the hip, even when the unit then draws.
        let (mut app, player, rx) = spawn(0, 0);
        assert_eq!(mainhand(&app, player), Some(attach_id::HIP_MAIN));
        *app.world_mut().get_mut::<ObjectStore>(player).unwrap() = store(DISARMED, 0);
        app.update();
        assert_eq!(
            mainhand(&app, player),
            Some(attach_id::HIP_MAIN),
            "a stowed weapon is left exactly where it is"
        );
        *app.world_mut().get_mut::<ObjectStore>(player).unwrap() = store(DISARMED, 1);
        app.update();
        assert_eq!(
            mainhand(&app, player),
            Some(attach_id::HIP_MAIN),
            "and stays there — a disarmed hand cannot draw"
        );
        drop(rx);

        // (3) Disarmed when first seen: nothing was ever attached.
        let (app, player, rx) = spawn(DISARMED, 1);
        assert_eq!(
            mainhand(&app, player),
            None,
            "a unit that streams in disarmed shows no mainhand weapon"
        );
        drop(rx);
    }

    /// `UNIT_VIRTUAL_ITEM_SLOT_ID` in the shared index space, and `UNIT_FIELD_BYTES_2`.
    const VIRTUAL_ITEM: u16 = benilla_protocol::field::FIELD_UNIT_VIRTUAL_ITEM_SLOT_ID;
    const UNIT_BYTES_2: u16 = benilla_protocol::field::FIELD_UNIT_BYTES_2;

    /// [`creature_setup`] after its first equipment pass.
    fn creature_app(items: &[(u16, u32)], sheath: u8) -> (App, Entity) {
        let (mut app, creature) = creature_setup(3167, items, sheath);
        app.update();
        (app, creature)
    }

    /// A creature holding `items` (slot, entry) before its first equipment pass.
    /// Rows: hip sword 500, back 2H 501, bow 502, 503 display 0, shield 504.
    fn creature_setup(display_id: u32, items: &[(u16, u32)], sheath: u8) -> (App, Entity) {
        use benilla_formats::ItemDbcRow;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        let (tx, _rx) = crossbeam_channel::unbounded::<ClientCommand>();
        app.init_resource::<Items>();
        app.init_resource::<benilla_session::net::GuidIndex>();
        app.insert_resource(NetCommands(tx));
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        );
        let row = |display, class, subclass, material, inventory_type, sheath| ItemDbcRow {
            display,
            class,
            subclass,
            sound_override: 0xff,
            material,
            inventory_type,
            sheath,
        };
        displays.item_dbc = [
            (500, row(950, 2, 7, 1, 21, 3)),
            (501, row(951, 2, 8, 1, 17, 1)),
            (502, row(952, 2, 2, 2, 15, 0)),
            (503, row(0, 2, 7, 1, 21, 3)),
            (504, row(954, 4, 6, 1, 14, 4)),
        ]
        .into();
        app.insert_resource(displays);
        let creature = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Unit,
                    display_id: Some(display_id),
                    scale: 1.0,
                },
                creature_store(items, sheath),
            ))
            .id();
        app.add_systems(Update, resolve_equipment);
        (app, creature)
    }

    fn creature_store(items: &[(u16, u32)], sheath: u8) -> ObjectStore {
        let mut pairs: Vec<(u16, u32)> =
            items.iter().map(|&(s, e)| (VIRTUAL_ITEM + s, e)).collect();
        pairs.push((UNIT_BYTES_2, u32::from(sheath)));
        ObjectStore(ObjectFields::from_pairs(&pairs))
    }

    fn held_slot(app: &App, creature: Entity, slot: usize) -> Option<(u32, u16)> {
        app.world()
            .get::<HeldItems>(creature)
            .and_then(|h| h.slots[slot].as_ref())
            .map(|s| (s.display, s.attach))
    }

    const ARMED_DISPLAY: u32 = 1;
    const BARE_DISPLAY: u32 = 2;

    fn armed_creature(display_id: u32) -> (App, Entity) {
        use super::super::{attach_held_items, BoneAttach};
        use super::attach_id::{HAND_ARROW, HAND_LEFT, HAND_RIGHT, SHIELD};
        use crate::units::entities::Creatures;
        use benilla_formats::CreatureCatalog;

        let (mut app, creature) = creature_setup(display_id, &[(0, 500), (1, 504), (2, 502)], 1);
        app.insert_resource(Creatures::from_catalog(CreatureCatalog::from_footfalls([
            (ARMED_DISPLAY, 0x8, -1, 0),
            (BARE_DISPLAY, 0x8 | 0x10, -1, 0),
        ])));
        app.init_resource::<benilla_world::rig_palette::RigPalettes>();
        app.init_resource::<Assets<Mesh>>();
        app.world_mut().entity_mut(creature).insert((
            BoneAttach {
                points: [HAND_RIGHT, HAND_LEFT, SHIELD, HAND_ARROW]
                    .map(|id| (id, (0, Vec3::ZERO)))
                    .into(),
                markers: default(),
            },
            benilla_world::testing::test_rig_pose(creature, &[Vec3::ZERO]),
        ));
        app.add_systems(Update, attach_held_items.after(resolve_equipment));
        app.update();
        (app, creature)
    }

    fn draw_bow(app: &mut App, creature: Entity) {
        app.world_mut().entity_mut(creature).insert((
            super::VisualSheath([2; 2]),
            super::NockedAmmo { display_id: 955 },
        ));
        app.update();
    }

    #[test]
    fn creature_model_flag_keeps_the_hands_empty() {
        use super::attach_id::HAND_ARROW;
        use crate::units::creature_anim::Wielded;

        let (mut app, unit) = armed_creature(BARE_DISPLAY);
        let items = |app: &App| app.world().get::<HeldItems>(unit).unwrap().slots;
        assert!(items(&app).iter().all(Option::is_none));
        assert_eq!(app.world().get::<Wielded>(unit).unwrap().main, Some((2, 7)));

        // Nor does a weapon that changes under the standing model hang (`0x725177` hangs it).
        let store = creature_store(&[(0, 501), (1, 504), (2, 502)], 1);
        app.world_mut().entity_mut(unit).insert(store);
        app.update();
        assert!(items(&app).iter().all(Option::is_none));
        assert_eq!(app.world().get::<Wielded>(unit).unwrap().main, Some((2, 8)));

        // The bow stays off too; its arrow reads no flag.
        draw_bow(&mut app, unit);
        assert!(items(&app)[..HELD_SLOTS].iter().all(Option::is_none));
        assert_eq!(held_slot(&app, unit, 6), Some((955, HAND_ARROW)));
    }

    #[test]
    fn creature_model_without_the_flag_hangs_its_weapon() {
        use super::attach_id::{HAND_ARROW, HAND_LEFT, HAND_RIGHT, SHIELD};

        let (mut app, unit) = armed_creature(ARMED_DISPLAY);
        assert_eq!(held_slot(&app, unit, 0), Some((950, HAND_RIGHT)));
        assert_eq!(held_slot(&app, unit, 1), Some((954, SHIELD)));

        draw_bow(&mut app, unit);
        assert_eq!(held_slot(&app, unit, 2), Some((952, HAND_LEFT)));
        assert_eq!(held_slot(&app, unit, 6), Some((955, HAND_ARROW)));
    }

    #[test]
    fn creature_model_change_drops_and_restores_the_weapon() {
        use super::super::HeldAttached;

        let (mut app, unit) = armed_creature(ARMED_DISPLAY);
        let hangs = |app: &App| {
            app.world()
                .get::<HeldAttached>(unit)
                .unwrap()
                .hangs_at_hand(false)
        };
        assert!(hangs(&app));
        // Only the display changes: the item fields and sheath stay put.
        for (display, expected) in [(BARE_DISPLAY, false), (ARMED_DISPLAY, true)] {
            app.world_mut()
                .get_mut::<NetEntity>(unit)
                .unwrap()
                .display_id = Some(display);
            app.update();
            assert_eq!(hangs(&app), expected);
        }
    }

    #[test]
    fn a_creature_slot_with_a_row_dresses_from_it() {
        use crate::units::creature_anim::Wielded;
        let (app, creature) = creature_app(&[(0, 500), (2, 502)], 0);
        assert_eq!(
            held_slot(&app, creature, 0),
            Some((950, attach_id::HIP_MAIN)),
            "the row's display, hung by its own sheath type while stowed"
        );
        assert_eq!(
            held_slot(&app, creature, 2),
            None,
            "a ranged weapon shows only when drawn"
        );
        let w = *app
            .world()
            .get::<Wielded>(creature)
            .expect("hands resolved");
        assert_eq!(w.main, Some((2, 7)));
        assert_eq!(w.main_sheath, 3);
        assert_eq!(w.ranged, Some((2, 2)));
        assert_eq!(w.ranged_inv, 15);
        assert_eq!(w.materials[0], 1);

        let (app, creature) = creature_app(&[(0, 500)], 1);
        assert_eq!(
            held_slot(&app, creature, 0),
            Some((950, attach_id::HAND_RIGHT)),
            "melee drawn: in the right hand"
        );
    }

    #[test]
    fn a_creature_slot_with_no_row_or_display_holds_nothing() {
        use crate::units::creature_anim::Wielded;
        for entry in [0, 9999, 503] {
            let (app, creature) = creature_app(&[(0, entry)], 1);
            assert_eq!(held_slot(&app, creature, 0), None, "entry {entry}");
            let w = *app
                .world()
                .get::<Wielded>(creature)
                .expect("hands resolved");
            assert_eq!(w.main, None, "entry {entry}");
        }
    }

    #[test]
    fn a_creature_slot_that_changes_rehangs_its_item() {
        use crate::units::creature_anim::Wielded;
        let (mut app, creature) = creature_app(&[(0, 500)], 0);
        assert_eq!(
            held_slot(&app, creature, 0),
            Some((950, attach_id::HIP_MAIN))
        );
        *app.world_mut().get_mut::<ObjectStore>(creature).unwrap() = creature_store(&[(0, 501)], 0);
        app.update();
        assert_eq!(
            held_slot(&app, creature, 0),
            Some((951, attach_id::BACK_RIGHT)),
            "the new row's display and sheath type"
        );
        *app.world_mut().get_mut::<ObjectStore>(creature).unwrap() = creature_store(&[(0, 0)], 0);
        app.update();
        assert_eq!(
            held_slot(&app, creature, 0),
            None,
            "a cleared slot holds nothing"
        );
        assert_eq!(app.world().get::<Wielded>(creature).unwrap().main, None);
    }

    /// A creature's sound override is its `Item.dbc` row's byte (`0x72508c`), 0xff meaning none.
    #[test]
    fn a_creature_s_sound_override_comes_from_its_row() {
        use crate::units::creature_anim::Wielded;
        let (mut app, creature) = creature_setup(3167, &[(0, 500), (1, 501)], 1);
        let mut displays = app.world_mut().resource_mut::<ItemDisplays>();
        displays.item_dbc.get_mut(&500).unwrap().sound_override = 8;
        app.update();
        let w = *app.world().get::<Wielded>(creature).unwrap();
        assert_eq!(w.sound_override, [Some(8), None]);
        assert_eq!(w.main, Some((2, 7)), "the subclass stays its own");
    }

    /// A player's sound override is the template's, and the `Item.dbc` row's until it lands
    /// (`0x758fd0`); -1 packs to none (`0x6e05ae`).
    #[test]
    fn a_player_s_sound_override_comes_from_the_template_else_the_row() {
        use crate::units::creature_anim::Wielded;
        let field = benilla_protocol::field::player_visible_item_entry_field;
        let row = |sound_override| benilla_formats::ItemDbcRow {
            display: 950,
            class: 2,
            subclass: 10,
            sound_override,
            ..Default::default()
        };
        let template = |sound_override_subclass| ItemInfo {
            class: 2,
            subclass: 10,
            sound_override_subclass,
            display_info_id: 950,
            ..crate::items::test_template("Staff")
        };
        // The template of each hand, the row of each, what the hands sound as.
        for (templates, rows, heard) in [
            ([Some(8), Some(7)], [1, 1], [Some(8), Some(7)]),
            ([Some(-1), Some(0)], [8, 8], [None, Some(0)]),
            ([None, None], [8, 0xff], [Some(8), None]),
        ] {
            let mut items = Items::default();
            for (entry, sound) in [500, 501].into_iter().zip(templates) {
                if let Some(sound) = sound {
                    items.insert_template(entry, Some(template(sound)));
                }
            }
            let mut displays = ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(Default::default()),
            );
            displays.item_dbc = [(500, row(rows[0])), (501, row(rows[1]))].into();
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
            let (tx, _rx) = crossbeam_channel::unbounded::<ClientCommand>();
            app.insert_resource(items);
            app.init_resource::<benilla_session::net::GuidIndex>();
            app.insert_resource(NetCommands(tx));
            app.insert_resource(displays);
            let net = NetEntity {
                kind: EntityKind::Player,
                display_id: Some(49),
                scale: 1.0,
            };
            let store = ObjectStore(ObjectFields::from_pairs(&[
                (BYTES_0, 1 | 1 << 8),
                (field(15), 500),
                (field(16), 501),
            ]));
            let player = app.world_mut().spawn((net, store)).id();
            app.add_systems(Update, resolve_equipment);
            app.update();
            let w = *app.world().get::<Wielded>(player).expect("hands resolved");
            assert_eq!(w.sound_override, heard, "{templates:?} {rows:?}");
        }
    }

    /// The install's staff 20536 asks for the two-handed sword's sounds (8).
    #[test]
    fn the_install_s_staff_20536_sounds_as_a_two_handed_sword() {
        use crate::units::creature_anim::Wielded;
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let rows = benilla_formats::load_item_dbc(&mut chain).expect("Item.dbc");
        let (mut app, creature) = creature_setup(3167, &[(0, 20536)], 1);
        app.world_mut().resource_mut::<ItemDisplays>().item_dbc = rows;
        app.update();
        let w = *app.world().get::<Wielded>(creature).unwrap();
        assert_eq!((w.main, w.sound_override[0]), (Some((2, 10)), Some(8)));
    }

    #[test]
    fn the_hands_keep_the_worn_reading_through_a_disarm() {
        use crate::units::creature_anim::Wielded;

        const UNIT_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
        const VISIBLE_ITEM_MAINHAND_ENTRY: u16 =
            benilla_protocol::field::player_visible_item_entry_field(15);
        const DISARMED: u32 = 0x0020_0000;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        let mut items = Items::default();
        items.insert_template(
            500,
            Some(ItemInfo {
                class: 2,
                subclass: 7,
                display_info_id: 950,
                inventory_type: 21,
                sheath: 3,
                ..crate::items::test_template("Worn Shortsword")
            }),
        );
        let (tx, rx) = crossbeam_channel::unbounded::<ClientCommand>();
        app.insert_resource(items);
        app.init_resource::<benilla_session::net::GuidIndex>();
        app.insert_resource(NetCommands(tx));
        app.insert_resource(ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        ));
        let player = app
            .world_mut()
            .spawn((
                NetEntity {
                    kind: EntityKind::Player,
                    display_id: Some(49),
                    scale: 1.0,
                },
                ObjectStore(ObjectFields::from_pairs(&[
                    (BYTES_0, 1 | 1 << 8),
                    (UNIT_FLAGS, DISARMED),
                    (VISIBLE_ITEM_MAINHAND_ENTRY, 500),
                ])),
            ))
            .id();
        app.add_systems(Update, resolve_equipment);
        app.update();
        drop(rx);
        let w = *app.world().get::<Wielded>(player).expect("hands resolved");
        assert!(w.disarmed);
        assert_eq!(w.main, Some((2, 7)), "GetWeapon(0, 1) still sees the sword");
        assert_eq!(w.armed_main(), None, "GetWeapon(0, 0) is NULL");
        assert_eq!(
            w.disarmed_hands(),
            [true, false, false],
            "the main hand is the one hidden"
        );
    }

    /// A model frame's look ([`super::super::super::frame_scene::FrameLook`]) is dressed by the
    /// world's own fill (the component calls `0x4f2830` and the hand attach `0x4eacd0` are the
    /// world's, `0x7237d6` and `0x705e7b`): a look wearing what a world player wears, its sword
    /// in hand as a drawn player's, gets the same worn set and the same held models, slot for
    /// slot.
    #[test]
    fn a_frame_look_resolves_its_items_as_the_world_does() {
        use super::super::super::frame_scene::{FrameClock, FrameLook};
        use benilla_protocol::CharEnumItem;
        // The world: helm 900, shoulders 600, chest 700 and a sword 950, melee drawn.
        let mut pairs = vec![
            (BYTES_0, 1 | 1 << 8),
            (benilla_protocol::field::FIELD_UNIT_DISPLAYID, 49),
            (benilla_protocol::field::FIELD_UNIT_NATIVEDISPLAYID, 49),
            // Sheath state 1, melee drawn.
            (benilla_protocol::field::FIELD_UNIT_BYTES_2, 1),
        ];
        for (slot, entry) in [(0u8, 100), (2, 400), (4, 300), (15, 500)] {
            pairs.push((
                benilla_protocol::field::player_visible_item_entry_field(slot),
                entry,
            ));
        }
        let store = ObjectStore(ObjectFields::from_pairs(&pairs));
        let (world_app, player, _rx) = dress_app(store, 49, None);
        let w = world_app.world();
        let world_eq = *w.get::<Equipment>(player).expect("the world's worn set");
        let world_held = w
            .get::<HeldItems>(player)
            .cloned()
            .expect("its held models");
        assert!(world_held.slots[0].is_some() && world_held.slots[3].is_some());

        // The frame: the same pieces, the sword where the dressing room hangs it.
        let item = |display_id, inventory_type| CharEnumItem {
            display_id,
            inventory_type,
            enchant_visual: 0,
        };
        let mut equipment = [CharEnumItem::default(); 19];
        equipment[0] = item(900, 1);
        equipment[2] = item(600, 3);
        equipment[4] = item(700, 5);
        equipment[15] = item(950, 13);
        let look = FrameLook {
            display_id: 49,
            race: 1,
            sex: 0,
            class: 1,
            skin: 0,
            face: 0,
            hair_style: 0,
            hair_color: 0,
            facial_hair: 0,
            held: FrameLook::drawn_held(&equipment),
            equipment,
            bags_quiver: None,
            emblem: None,
        };
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.insert_resource(ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        ));
        let unit = app.world_mut().spawn((look, FrameClock::Live)).id();
        app.add_systems(Update, super::dress_frame_looks);
        app.update();
        let f = app.world();
        let eq = *f.get::<Equipment>(unit).expect("the frame's worn set");
        assert_eq!(
            (eq.bodyslots, eq.helm, eq.cloak, eq.settled),
            (
                world_eq.bodyslots,
                world_eq.helm,
                world_eq.cloak,
                world_eq.settled
            )
        );
        assert!(
            f.get::<HeldItems>(unit) == Some(&world_held),
            "the same held models, slot for slot"
        );
        let grip = f
            .get::<crate::units::creature_anim::HandGrip>(unit)
            .copied();
        assert!(
            grip.is_some_and(|g| g.right && !g.left),
            "the sword closes the right hand"
        );
    }

    /// A creature display a frame builds: a `<PlayerModel>`'s wears nothing of its extra row, as
    /// its `SetModel` (`0x9600e0`) builds no component; the dressing room's wears the row's helm,
    /// shoulders and armour (`0x598c77`-`0x598db2`), but only when the row names a baked texture,
    /// and holds no weapon.
    #[test]
    fn a_dress_up_creature_is_dressed_by_its_extra_row_only_with_a_bake_name() {
        use super::super::super::frame_scene::{spawn_creature_unit, CreatureDress, FrameCreature};
        use super::super::npc_equipment;
        let npc = |bake: Option<&str>| benilla_formats::NpcAppearance {
            race: 1,
            sex: 0,
            skin: 0,
            face: 0,
            hair_style: 0,
            hair_color: 0,
            facial_hair: 0,
            equipment: [900, 600, 0, 700, 0, 0, 0, 0, 0, 0],
            cape: 800,
            bake_name: bake.map(str::to_string),
            flags: 0,
        };
        let display = |n| {
            let mut dm = super::super::super::display::empty_shell();
            dm.npc_appearance = Some(n);
            dm
        };
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.insert_resource(ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        ));
        app.insert_resource(super::super::super::Creatures {
            catalog: Default::default(),
            models: std::collections::HashMap::from([
                (10, display(npc(Some("Bake.blp")))),
                (11, display(npc(None))),
            ]),
        });
        let parent = app.world_mut().spawn_empty().id();
        let unit = |app: &mut App, display_id, dress| {
            let mut queue = bevy::ecs::world::CommandQueue::default();
            let world = app.world_mut();
            let e = spawn_creature_unit(
                &mut Commands::new(&mut queue, world),
                FrameCreature {
                    display_id,
                    layer: bevy::camera::visibility::RenderLayers::layer(9),
                    clock: super::super::super::frame_scene::FrameClock::Live,
                    dress,
                },
                parent,
            );
            queue.apply(world);
            e
        };
        let pane = unit(&mut app, 10, CreatureDress::Skins);
        let room = unit(&mut app, 10, CreatureDress::Extra);
        let unbaked = unit(&mut app, 11, CreatureDress::Extra);
        app.add_systems(Update, super::dress_frame_looks);
        app.update();
        let w = app.world();
        let bare = Equipment {
            settled: true,
            ..Default::default()
        };
        assert_eq!(
            w.get::<Equipment>(pane),
            Some(&bare),
            "the pane wears nothing"
        );
        assert!(w.get::<HeldItems>(pane).is_none());
        assert_eq!(
            w.get::<Equipment>(unbaked),
            Some(&bare),
            "no bake name, no dress"
        );
        assert!(w.get::<HeldItems>(unbaked).is_none());
        assert_eq!(
            w.get::<Equipment>(room),
            Some(&npc_equipment(&npc(Some("Bake.blp")))),
            "the dressing room wears the row"
        );
        let held = w
            .get::<HeldItems>(room)
            .expect("the row's helm and shoulders");
        assert_eq!(held.slots[3].map(|s| s.display), Some(900));
        assert_eq!(held.slots[4].map(|s| s.display), Some(600));
        assert!(held.slots[..3].iter().all(Option::is_none), "no weapon");
    }
}
