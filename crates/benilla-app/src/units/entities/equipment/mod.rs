//! Equipment visuals: `resolve` decides what each unit holds and wears and where, and `spawn` hangs
//! the item models from the body's attachment joints (the reference's attach install). A creature
//! carries `Item.dbc` ids (`UNIT_VIRTUAL_ITEM_SLOT_ID`), a player item entries
//! (`PLAYER_VISIBLE_ITEM_*`), resolved through the templates as the reference's ItemCache does.

use std::collections::HashMap;

use benilla_formats::ItemDisplayCatalog;
use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::prelude::*;

use super::{DisplayModel, ModelHandle};
use crate::units::scene_keys::SeatHidden;
use benilla_assets::m2_url;

mod idle_roll;
pub(crate) use idle_roll::{roll_item_idle, ItemIdleRoll};
mod resolve;
pub(in crate::units::entities) use resolve::placement;
pub(crate) use resolve::DressKey;
pub(super) use resolve::{dress_frame_looks, resolve_corpse_equipment, resolve_equipment};
mod spawn;
pub(super) use spawn::attach_held_items;
mod swap;
mod wait;
pub(super) use wait::warn_unsettled_equipment;

/// Our body's helm and cloak as `ShowHelm`/`ShowCloak` dressed it at the call, ahead of the
/// server's `PLAYER_FLAGS` answer (`0x6e0e49`, `0x6dd10e`, `0x6e0f3d`, `0x6dd1d1`): per slot, the
/// state asked for and the hide bit it was asked against, which holds while that bit does.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LocalWornDisplay {
    /// The player the verb dressed, so another character's body never reads it.
    pub(crate) guid: u64,
    pub(crate) helm: Option<(bool, bool)>,
    pub(crate) cloak: Option<(bool, bool)>,
}

impl LocalWornDisplay {
    /// The `(helm, cloak)` hide bits the player `guid` dresses by, given its descriptor's.
    pub(crate) fn hides(&self, guid: u64, helm: bool, cloak: bool) -> (bool, bool) {
        if guid != self.guid {
            return (helm, cloak);
        }
        let one = |slot: Option<(bool, bool)>, hidden: bool| match slot {
            Some((show, at)) if at == hidden => !show,
            _ => hidden,
        };
        (one(self.helm, helm), one(self.cloak, cloak))
    }
}

/// The held-item descriptor slots, in vmangos `WeaponAttackType` order: mainhand, offhand, ranged.
const HELD_SLOTS: usize = 3;

/// The held items' equipment slots, which index the `PLAYER_VISIBLE_ITEM_*` blocks.
const PLAYER_HELD_SLOTS: [u8; HELD_SLOTS] = [15, 16, 17];

/// M2 attachment ids. A stowed item's follows the reference's stow pick: K - 1 for the mainhand
/// and K for the offhand, K = 27 two-hander, 31 staff, 33 one-hander; 28 for a shield.
pub(crate) mod attach_id {
    /// Left forearm: a drawn shield.
    pub(crate) const SHIELD: u16 = 0;
    pub(crate) const SHOULDER_RIGHT: u16 = 5;
    pub(crate) const SHOULDER_LEFT: u16 = 6;
    pub(crate) const HELM: u16 = 11;
    /// The drawn mainhand, and a drawn gun, crossbow, wand or thrown weapon.
    pub(crate) const HAND_RIGHT: u16 = 1;
    /// A drawn offhand other than a shield, and a drawn bow.
    pub(crate) const HAND_LEFT: u16 = 2;
    pub(crate) const BACK_RIGHT: u16 = 26;
    pub(crate) const BACK_LEFT: u16 = 27;
    pub(crate) const SHIELD_BACK: u16 = 28;
    pub(crate) const BACK_LOWER_MAIN: u16 = 30;
    pub(crate) const BACK_LOWER_OFF: u16 = 31;
    /// The mainhand's hip is the left one.
    pub(crate) const HIP_MAIN: u16 = 32;
    pub(crate) const HIP_OFF: u16 = 33;
    /// HandArrow, the nocked arrow's one body attach (id `0x23` on the body, in the bow draw and
    /// the `$BWP` handler). The 0x18/0x19 the item-model loader takes pick a model directory, not
    /// an attach.
    pub(crate) const HAND_ARROW: u16 = 0x23;
    /// Bullet, where a rifle-family `$BWR` latches its release (`0x732ede`).
    pub(crate) const BULLET: u16 = 0x24;
    /// The worn quiver's attachment, the stowed mainhand two-hander's point.
    pub(crate) const QUIVER: u16 = 26;
}

/// The `ItemDisplayInfo.dbc` catalog and the item model cache; absent if the DBC fails to load.
#[derive(Resource)]
pub(crate) struct ItemDisplays {
    pub(crate) catalog: ItemDisplayCatalog,
    /// Keyed by model kind too: a helm display has a file per race and sex, a shoulder a pair.
    pub(super) models: HashMap<(u32, ItemModelKind), DisplayModel>,
    /// ChrRaces' `ClientPrefix` by race id, the helm model's race suffix (`0x4e7800`).
    pub(crate) helm_prefixes: HashMap<u8, String>,
    /// `Item.dbc` by entry, which a creature's held items and the bag icon read.
    pub(crate) item_dbc: HashMap<u32, benilla_formats::ItemDbcRow>,
    /// Each display's art as first resolved, kept for the session (`0x70a928`, `0x70a9a0`).
    pub(crate) art: std::sync::Mutex<HashMap<u32, String>>,
}

/// The icon no item or display names (`0x70a9ef`).
pub(crate) const FALLBACK_ITEM_ICON: &str = r"Interface\Icons\INV_Misc_QuestionMark";

impl ItemDisplays {
    /// A carried item's icon (`0x70aa00`, `0x70a910`): `Item.dbc`'s display, display 0 with no
    /// row, ending on [`FALLBACK_ITEM_ICON`]. No template is read.
    pub(crate) fn carried_icon(&self, entry: u32) -> String {
        self.icon(self.dbc_display(entry))
    }

    /// `entry`'s `Item.dbc` display, 0 with no row.
    pub(crate) fn dbc_display(&self, entry: u32) -> u32 {
        self.item_dbc.get(&entry).map_or(0, |r| r.display)
    }

    /// The art of `entry`'s `Item.dbc` display (`0x70a910`), `None` with no row: `GetItemIcon`'s
    /// read (`0x517020`), which answers nothing only then.
    pub(crate) fn dbc_icon(&self, entry: u32) -> Option<String> {
        self.item_dbc.get(&entry).map(|r| self.icon(r.display))
    }

    /// A visible item's display (`0x758e50`): the cached record's, else the `Item.dbc` row's by
    /// entry, else 0.
    pub(crate) fn visible_display(&self, cached: Option<u32>, entry: u32) -> u32 {
        cached.unwrap_or_else(|| self.dbc_display(entry))
    }

    /// A display's inventory art (`0x70a910`), the `violenceLevel` read on its first lookup.
    pub(crate) fn icon(&self, display: u32) -> String {
        let mut art = self.art.lock().unwrap_or_else(|e| e.into_inner());
        inventory_art(
            &mut art,
            display,
            self.catalog.get(display),
            crate::units::creature_anim::spell_visual::low_violence(),
        )
    }
}

/// The item art lookup (`0x70a910`): a cached art as it is, else the row's violence pick, cached;
/// [`FALLBACK_ITEM_ICON`], never cached, when the row or its icon is missing (`0x70a9d5`).
pub(crate) fn inventory_art(
    cache: &mut HashMap<u32, String>,
    display: u32,
    row: Option<&benilla_formats::ItemDisplay>,
    low_violence: bool,
) -> String {
    if let Some(art) = cache.get(&display) {
        return art.clone();
    }
    match row.and_then(|d| d.inventory_icon(low_violence)) {
        Some(art) => cache
            .entry(display)
            .or_insert_with(|| art.to_string())
            .clone(),
        None => FALLBACK_ITEM_ICON.to_string(),
    }
}

#[cfg(test)]
impl ItemDisplays {
    pub(crate) fn icons_for_tests(catalog: ItemDisplayCatalog) -> Self {
        ItemDisplays {
            catalog,
            models: HashMap::new(),
            helm_prefixes: HashMap::new(),
            item_dbc: HashMap::new(),
            art: Default::default(),
        }
    }
}

/// A player's worn display ids, 0 for none (an NPC's armor is baked into its display);
/// `bodyslots` by bodyslot - 2, shirt to tabard. `settled` holds once every worn entry has a
/// template answer, so the first composite is dressed rather than naked for a frame.
#[derive(Component, Clone, Copy, PartialEq, Eq, Default, Debug)]
#[component(storage = "SparseSet")]
pub(crate) struct Equipment {
    pub(crate) bodyslots: [u32; 8],
    /// A geoset and a runtime cape texture, no body region.
    pub(crate) cloak: u32,
    /// An attach model plus the masks that hide hair, facial hair and ears.
    pub(crate) helm: u32,
    /// The guild emblem off `PLAYER_GUILDID`; `None` for no guild, or until its query answers.
    pub(crate) emblem: Option<benilla_formats::GuildEmblem>,
    /// The tabard designer's preview on our own body (`[cc+0xc]`).
    pub(crate) tabard_preview: bool,
    /// A player's look in dial order (skin, face, hair style, hair colour, facial hair): the
    /// `PLAYER_BYTES` fields, or on our own body the barber shop's preview. A change re-dresses the
    /// body in place, as each field's update handler resets the component (`0x6df530`).
    pub(crate) look: Option<[u8; 5]>,
    pub(crate) settled: bool,
}

/// The [`Equipment`] a player's visual was dressed with; a change re-dresses it in place.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(in crate::units::entities) struct AppliedEquipment(pub(in crate::units::entities) Equipment);

/// An NPC's worn displays off its `CreatureDisplayInfoExtra` row, as its component adds them
/// (`0x730210`): helm, the eight composite slots and the cape.
pub(in crate::units::entities) fn npc_equipment(npc: &benilla_formats::NpcAppearance) -> Equipment {
    Equipment {
        bodyslots: std::array::from_fn(|i| npc.equipment[i + 2]),
        cloak: npc.cape,
        helm: npc.equipment[0],
        settled: true,
        ..Default::default()
    }
}

/// A visual rebuilt for a mount or display swap, not a spawn: it skips the appear-fade.
#[derive(Component)]
pub(super) struct Reattached;

/// The armor composite's equipment slots and their `Equipment::bodyslots` index.
const COMPOSITE_SLOTS: [(u8, usize); 8] = [
    (3, 0),
    (4, 1),
    (5, 2),
    (6, 3),
    (7, 4),
    (8, 5),
    (9, 6),
    (18, 7),
];

/// The item models a unit shows this frame, in [`ATTACH_SLOT_NAMES`] order.
#[derive(Component, Default, Clone, PartialEq, Eq)]
#[component(storage = "SparseSet")]
pub(super) struct HeldItems {
    slots: [Option<HeldSlot>; ATTACH_SLOTS],
}

pub(super) const ATTACH_SLOTS: usize = 8;

impl HeldItems {
    /// Weapons by `(slot, attach id, display)`, for a test.
    #[cfg(test)]
    pub(in crate::units::entities) fn holding(items: &[(usize, u16, u32)]) -> Self {
        let mut slots = [None; ATTACH_SLOTS];
        for &(slot, attach, display) in items {
            slots[slot] = Some(HeldSlot {
                display,
                kind: ItemModelKind::Weapon,
                attach,
                visual: 0,
            });
        }
        Self { slots }
    }

    /// What a model frame's copy of the unit holds: the source's items, less each one hanging at
    /// an attach id `strip` takes off, as the copy's strip frees those models (`0x4eaf70`).
    pub(in crate::units::entities) fn copied(&self, strip: impl Fn(u16) -> bool) -> Self {
        let mut slots = self.slots;
        for slot in &mut slots {
            if slot.is_some_and(|s| strip(s.attach)) {
                *slot = None;
            }
        }
        Self { slots }
    }

    /// The hands an item closes: one hanging at the right hand's point (1) closes the right, one
    /// at the left's (2) the left; a forearm shield closes none. A model frame's copy closes its
    /// hands by the same occupancy (`0x5976a0`-`0x5976e4` → `0x4e7700`).
    pub(in crate::units::entities) fn grip(&self) -> crate::units::creature_anim::HandGrip {
        let holds = |id: u16| self.slots.iter().flatten().any(|s| s.attach == id);
        crate::units::creature_anim::HandGrip {
            right: holds(attach_id::HAND_RIGHT),
            left: holds(attach_id::HAND_LEFT),
        }
    }
}

/// What the disarm reflex left attached: the reference builds attachments from events, and this is
/// the one such state kept across frames. The reference's disarm handlers run on any unit whose
/// disarm bits change (`0x73c330` main flag, `0x73c5d0` off-hand and ranged flags); as a hand's
/// bit rises, a drawn item leaves the hand (attach `0xf`) and a stowed one stays, and no attach
/// site moves it while the unit's weapon getter reads NULL.
#[derive(Component, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct DisarmFreeze {
    /// Per held slot (main, off, ranged): the item hidden at that hand's edge, and where the reflex
    /// left it (`None` when it was detached from the hand).
    hands: [Option<(u32, Option<u16>)>; 3],
}

impl DisarmFreeze {
    /// Hold `display` in `slot` at `attach`, at that hand's rising edge.
    pub(super) fn hold(&mut self, slot: usize, display: u32, attach: Option<u16>) {
        self.hands[slot] = Some((display, attach));
    }

    /// Drop `slot`'s hold, at its falling edge.
    pub(super) fn release(&mut self, slot: usize) {
        self.hands[slot] = None;
    }

    /// Where `display` still hangs in `slot`; `None` for an unheld hand or another item.
    pub(super) fn attach_for(&self, slot: usize, display: u32) -> Option<u16> {
        self.hands[slot]
            .filter(|&(d, _)| d == display)
            .and_then(|(_, a)| a)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.hands.iter().all(Option::is_none)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct HeldSlot {
    display: u32,
    kind: ItemModelKind,
    attach: u16,
    /// The `ItemVisuals.dbc` glow, the display's own else its first enchant's; usually 0.
    visual: i32,
}

impl HeldSlot {
    /// The same model wherever it hangs: a change of attach point alone is a move, not a rebuild.
    fn same_item(&self, other: &Self) -> bool {
        self.display == other.display && self.kind == other.kind && self.visual == other.visual
    }
}

/// Which of an item display's models a slot shows; `ensure_item_model` maps each to its file.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum ItemModelKind {
    Weapon,
    Shield,
    ShoulderLeft,
    ShoulderRight,
    Helm {
        race: u8,
        sex: u8,
    },
    /// A nocked-ammo model: a display with `model[0]` is a thrown weapon under `Weapon\`, one with
    /// only `model[1]` an arrow or bullet under `Ammo\`.
    Ammo,
    /// The worn ammo container, on the back while the ranged weapon is drawn.
    Quiver,
}

/// A body model's attachment points and event markers, each a bone and a Bevy-space offset from
/// its bind pivot; the entities that stand on a bone are `RigPose::anchor_for`'s.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub(crate) struct BoneAttach {
    pub(crate) points: HashMap<u16, (u16, Vec3)>,
    /// First record per FourCC: the missile launch points `$CSL`/`$CSR`/`$CST` and `$BWR`.
    pub(crate) markers: HashMap<[u8; 4], (u16, Vec3)>,
}

/// The item models spawned for a unit: the [`HeldItems`] they were built from and each slot's root.
#[derive(Component, Default)]
#[component(storage = "SparseSet")]
pub(crate) struct HeldAttached {
    applied: HeldItems,
    spawned: [Option<Entity>; ATTACH_SLOTS],
}

impl HeldAttached {
    /// Whether any slot's model hangs on the body.
    pub(crate) fn any_attached(&self) -> bool {
        self.spawned.iter().any(Option::is_some)
    }

    /// One slot filled with `root`, for a test.
    #[cfg(test)]
    pub(crate) fn hung(root: Entity) -> Self {
        let mut held = Self::default();
        held.spawned[0] = Some(root);
        held
    }
}

/// The nocked ammo's slot in [`HeldAttached`], the `ammo` of [`ATTACH_SLOT_NAMES`].
const AMMO_SLOT: usize = 6;

/// The `$BWP` attach (`0x756675`): the latch's rise joins the ammo's model to the body, so it draws
/// the frame its key fires.
pub(crate) fn show_nocked_ammo(mut world: DeferredWorld, ctx: HookContext) {
    seat_nocked_ammo(&mut world, ctx.entity, Visibility::Inherited);
}

/// The un-nock's detach (`$BWR` at `0x732f66`, the ranged mode's end at `0x72afe0`): the latch's
/// fall takes the ammo's model off the body.
pub(crate) fn hide_nocked_ammo(mut world: DeferredWorld, ctx: HookContext) {
    seat_nocked_ammo(&mut world, ctx.entity, Visibility::Hidden);
}

/// Shows or hides `unit`'s spawned ammo root; a slot not spawned yet takes the latch at its spawn.
fn seat_nocked_ammo(world: &mut DeferredWorld, unit: Entity, seat: Visibility) {
    let Some(root) = world
        .get::<HeldAttached>(unit)
        .and_then(|a| a.spawned[AMMO_SLOT])
    else {
        return;
    };
    // A `Mut` write: the root is a chain-only node ([`benilla_world::vis_chain`]).
    if let Some(mut vis) = world.get_mut::<Visibility>(root) {
        if *vis != seat {
            *vis = seat;
        }
    }
    // The latch also falls as its unit despawns, which takes the ammo with it.
    if seat == Visibility::Hidden {
        world.commands().entity(root).try_insert(SeatHidden);
    } else {
        world.commands().entity(root).remove::<SeatHidden>();
    }
}

impl HeldAttached {
    /// The spawned root per attach slot: the models actually on the body, not the resolution.
    pub(crate) fn spawned_slots(&self) -> &[Option<Entity>; ATTACH_SLOTS] {
        &self.spawned
    }

    #[cfg(test)]
    pub(crate) fn with_spawned(spawned: [Option<Entity>; ATTACH_SLOTS]) -> Self {
        Self {
            applied: HeldItems::default(),
            spawned,
        }
    }
}

impl HeldAttached {
    /// Whether an item model hangs at the right hand, attachment 1, or the left, 2.
    pub(crate) fn hangs_at_hand(&self, offhand: bool) -> bool {
        let hand = if offhand {
            attach_id::HAND_LEFT
        } else {
            attach_id::HAND_RIGHT
        };
        self.applied
            .slots
            .iter()
            .zip(&self.spawned)
            .any(|(slot, root)| slot.is_some_and(|s| s.attach == hand) && root.is_some())
    }

    /// A weapon model `root` hung at `attach`, for a test.
    #[cfg(test)]
    pub(crate) fn hung_at(attach: u16, root: Entity) -> Self {
        let mut held = Self::hung(root);
        held.applied.slots[0] = Some(HeldSlot {
            display: 1,
            kind: ItemModelKind::Weapon,
            attach,
            visual: NO_GLOW,
        });
        held
    }

    /// The spawned item model on the right hand, attachment 1, as the effect walk finds it
    /// (`0x71a8a3`).
    fn right_hand(&self) -> Option<(u32, ItemModelKind)> {
        self.applied
            .slots
            .iter()
            .zip(&self.spawned)
            .find_map(|(slot, root)| {
                slot.filter(|s| s.attach == attach_id::HAND_RIGHT && root.is_some())
            })
            .map(|s| (s.display, s.kind))
    }
}

/// Index 13's point (`0x71a8d0`): the right-hand model's first attachment of 4 down to 0, as the
/// body's bone and an offset in its frame; `None` with no model there or none of those.
fn held_weapon_point(
    bones: &BoneAttach,
    held: &HeldAttached,
    items: &ItemDisplays,
) -> Option<(u16, Vec3)> {
    let item = items.models.get(&held.right_hand()?)?;
    let &(bone, seat) = bones.points.get(&attach_id::HAND_RIGHT)?;
    // The item root hangs unrotated at the hand's seat, so its bind-pose points add to it.
    let at = (0..=4u16).rev().find_map(|id| {
        crate::ui_host::portrait::attachment_point(&item.skeleton, &item.attachments, id)
    })?;
    Some((bone, seat + at))
}

/// What a unit effect attachment reads beyond the body: the held models and the item cache.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct HeldWeapons<'w, 's> {
    held: Query<'w, 's, &'static HeldAttached>,
    items: Option<Res<'w, ItemDisplays>>,
}

impl HeldWeapons<'_, '_> {
    /// A unit effect attachment's bone and offset (`0x71a860`): index 13 the held weapon's point,
    /// else the body's tag; `None` when the body lacks that tag, the test before it (`0x71a7f0`).
    pub(crate) fn effect_point(
        &self,
        unit: Entity,
        bones: &BoneAttach,
        attach: benilla_formats::EffectAttach,
    ) -> Option<(u16, Vec3)> {
        let tagged = bones.points.get(&attach.tag()).copied()?;
        if attach != benilla_formats::EffectAttach::HeldWeapon {
            return Some(tagged);
        }
        let weapon = self.held.get(unit).ok().zip(self.items.as_deref());
        Some(
            weapon
                .and_then(|(held, items)| held_weapon_point(bones, held, items))
                .unwrap_or(tagged),
        )
    }
}

/// The attach slots' names, in [`HeldAttached::spawned_slots`] order.
pub(crate) const ATTACH_SLOT_NAMES: [&str; ATTACH_SLOTS] = [
    "main", "off", "ranged", "helm", "shL", "shR", "ammo", "quiver",
];

/// The glow of a slot the reference never lights: the helm, shoulder and quiver builders pass a
/// literal 0; only the hand attach and the ranged and ammo builder pass the display's visual.
const NO_GLOW: i32 = 0;

/// [`ensure_item_model`] through the resource's change-detected handle: a model already present is
/// found by a plain read, so `ItemDisplays` reads as changed only when a model is added.
pub(in crate::units::entities) fn ensure_item_model_mut(
    held: &mut ResMut<ItemDisplays>,
    display: u32,
    kind: ItemModelKind,
    asset_server: &AssetServer,
) {
    if held.models.contains_key(&(display, kind)) {
        return;
    }
    ensure_item_model(held, display, kind, asset_server);
}

/// Ensure `display` has a [`DisplayModel`] for `kind`; its texture is the BLP the display row
/// names, never derived from the model name.
pub(in crate::units::entities) fn ensure_item_model(
    held: &mut ItemDisplays,
    display: u32,
    kind: ItemModelKind,
    asset_server: &AssetServer,
) {
    if held.models.contains_key(&(display, kind)) {
        return;
    }
    let (dir_name, col) = match kind {
        ItemModelKind::Weapon => ("Weapon", 0),
        ItemModelKind::Shield => ("Shield", 0),
        ItemModelKind::ShoulderLeft => ("Shoulder", 0),
        ItemModelKind::ShoulderRight => ("Shoulder", 1),
        ItemModelKind::Helm { .. } => ("Head", 0),
        ItemModelKind::Ammo => {
            if held
                .catalog
                .get(display)
                .is_some_and(|d| d.model[0].is_some())
            {
                ("Weapon", 0)
            } else {
                ("Ammo", 1)
            }
        }
        ItemModelKind::Quiver => ("Quiver", 0),
    };
    let dir = format!("Item\\ObjectComponents\\{dir_name}");
    let dm = match held.catalog.get(display) {
        Some(d) if d.model[col].is_some() => 'model: {
            let mut model = d.model[col].clone().unwrap();
            if let ItemModelKind::Helm { race, sex } = kind {
                match helm_file(&held.helm_prefixes, &model, race, sex) {
                    Some(m) => model = m,
                    None => break 'model super::empty_display(),
                }
            }
            let disp_id = display;
            debug!(
                "item model display {disp_id} → {dir}\\{model} (tex {:?})",
                d.model_texture[col]
            );
            DisplayModel {
                handle: ModelHandle::M2(asset_server.load(m2_url(&format!("{dir}\\{model}")))),
                // The runtime object skin, bound to the model's type-2 batches.
                object_texture: d.model_texture[col].clone(),
                particle_colors: d.particle_colors,
                dir,
                ..super::empty_shell()
            }
        }
        _ => super::empty_display(),
    };
    held.models.insert((display, kind), dm);
}

/// A helm's per-race file, `<model>_<ClientPrefix><M|F>` (`0x4e7800`, decorations `[0xac46a0]`);
/// `None` for a race with no ChrRaces row, which wears none (`0x4eefa0`).
fn helm_file(prefixes: &HashMap<u8, String>, model: &str, race: u8, sex: u8) -> Option<String> {
    let prefix = prefixes.get(&race)?;
    let letter = if sex == 1 { 'F' } else { 'M' };
    let stem = model.strip_suffix(".m2").unwrap_or(model);
    Some(format!("{stem}_{prefix}{letter}.m2"))
}

#[cfg(test)]
mod item_display_tests {
    use bevy::prelude::*;

    use super::super::display::empty_display;
    use super::{
        ensure_item_model_mut, helm_file, inventory_art, ItemDisplays, ItemModelKind,
        FALLBACK_ITEM_ICON,
    };
    use benilla_formats::ItemDisplay;
    use std::collections::HashMap;

    /// One uncached lookup of display 1.
    fn art(row: Option<&ItemDisplay>, low_violence: bool) -> String {
        inventory_art(&mut HashMap::new(), 1, row, low_violence)
    }

    /// The item art lookup (`0x70a910`): no row and an empty icon both end on the question mark.
    #[test]
    fn a_missing_row_or_icon_is_the_question_mark() {
        assert_eq!(art(None, false), FALLBACK_ITEM_ICON);
        assert_eq!(
            art(Some(&ItemDisplay::default()), false),
            FALLBACK_ITEM_ICON
        );
        // An empty first icon is not rescued by the second at violence 2.
        let second_only = ItemDisplay {
            icon_low_violence: Some("SECOND".into()),
            ..Default::default()
        };
        assert_eq!(art(Some(&second_only), false), FALLBACK_ITEM_ICON);
        assert_eq!(art(Some(&second_only), true), "SECOND");
    }

    /// `0x70a958`: at `violenceLevel` 0 and 1 a row's second icon, at 2 its first; a row without a
    /// second icon shows its first at every level.
    #[test]
    fn the_violence_level_picks_the_second_icon_below_two() {
        let both = ItemDisplay {
            icon: Some("FIRST".into()),
            icon_low_violence: Some("SECOND".into()),
            ..Default::default()
        };
        let first_only = ItemDisplay {
            icon: Some("FIRST".into()),
            ..Default::default()
        };
        let mut cvars = crate::runtime::cvars::Cvars::default();
        for (level, want) in [("0", "SECOND"), ("1", "SECOND"), ("2", "FIRST")] {
            cvars.set_for_test("violenceLevel", level);
            let low = crate::units::creature_anim::spell_visual::is_low_violence(&cvars);
            assert_eq!(art(Some(&both), low), want, "violence {level}");
            assert_eq!(art(Some(&first_only), low), "FIRST");
        }
    }

    /// `0x70a928`: a display's first resolved art holds for the session, so a later violence change
    /// does not repaint it; the question mark is never cached.
    #[test]
    fn a_resolved_art_is_kept_and_the_question_mark_is_not() {
        let both = ItemDisplay {
            icon: Some("FIRST".into()),
            icon_low_violence: Some("SECOND".into()),
            ..Default::default()
        };
        let mut cache = HashMap::new();
        assert_eq!(inventory_art(&mut cache, 7, Some(&both), false), "FIRST");
        assert_eq!(inventory_art(&mut cache, 7, Some(&both), true), "FIRST");
        assert_eq!(
            inventory_art(&mut cache, 8, None, false),
            FALLBACK_ITEM_ICON
        );
        assert!(!cache.contains_key(&8));
    }

    /// The window-facing helper answers through the same lookup, and only goes quiet before the
    /// display table loads.
    #[test]
    fn item_icon_falls_back_to_the_question_mark_for_an_unknown_display() {
        let displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        );
        assert_eq!(
            crate::frames::items::item_icon(Some(&displays), 4242).as_deref(),
            Some(FALLBACK_ITEM_ICON)
        );
        assert_eq!(crate::frames::items::item_icon(None, 4242), None);
    }

    /// The helm's race suffix is the race's ChrRaces prefix, so a Blood Elf wears its own file
    /// rather than the eighth race's; a race without a row wears none.
    #[test]
    fn a_helm_file_takes_the_races_client_prefix() {
        let prefixes = std::collections::HashMap::from([(10, "Be".to_string())]);
        assert_eq!(
            helm_file(&prefixes, "Helm_A.m2", 10, 1).as_deref(),
            Some("Helm_A_BeF.m2")
        );
        assert_eq!(helm_file(&prefixes, "Helm_A.m2", 11, 0), None);
    }

    /// What each frame's resolver saw of the resource's change flag.
    #[derive(Resource, Default)]
    struct Seen(Vec<bool>);

    fn resolve_present(
        mut held: ResMut<ItemDisplays>,
        assets: Res<AssetServer>,
        mut seen: ResMut<Seen>,
    ) {
        ensure_item_model_mut(&mut held, 900, ItemModelKind::Weapon, &assets);
        seen.0.push(held.is_changed());
    }

    /// A resolver asking for a model already present reads it, so `ItemDisplays` reads as changed
    /// only when a model is added: the settled-wearer skip in `attach_held_items` keys on it.
    #[test]
    fn a_present_item_model_leaves_item_displays_unchanged() {
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        );
        displays
            .models
            .insert((900, ItemModelKind::Weapon), empty_display());
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::asset::AssetPlugin::default()));
        app.insert_resource(displays);
        app.init_resource::<Seen>();
        app.add_systems(Update, resolve_present);
        for _ in 0..3 {
            app.update();
        }
        let seen = &app.world().resource::<Seen>().0;
        assert_eq!(seen.len(), 3);
        assert!(
            !seen[1] && !seen[2],
            "a present model marks nothing after the insert frame: {seen:?}"
        );
    }
}

#[cfg(test)]
mod held_weapon_tests {
    use std::collections::HashMap;

    use benilla_formats::EffectAttach;
    use bevy::ecs::system::SystemState;
    use bevy::prelude::*;

    use super::super::display::empty_display;
    use super::{
        attach_id, BoneAttach, HeldAttached, HeldItems, HeldSlot, HeldWeapons, ItemDisplays,
        ItemModelKind, ATTACH_SLOTS, NO_GLOW,
    };

    const SWORD: u32 = 7;
    const HAND: (u16, Vec3) = (5, Vec3::new(0.1, 0.0, 0.0));
    const SPELL_HAND: (u16, Vec3) = (6, Vec3::new(0.0, 0.2, 0.0));

    /// A weapon model whose one bone sits 1 yd up, with attachments at `ids`, each `id` yd along x.
    fn sword(ids: &[u16]) -> ItemDisplays {
        let mut displays = ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(HashMap::new()),
        );
        let mut dm = empty_display();
        dm.skeleton = benilla_assets::ModelSkeleton {
            joints: vec![benilla_assets::ModelJoint {
                parent: -1,
                local_translation: Vec3::Y,
                billboard: None,
                parent_arm: None,
            }],
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        };
        dm.attachments = ids
            .iter()
            .map(|&id| benilla_assets::ModelAttachment {
                id,
                bone: 0,
                offset: Vec3::X * f32::from(id),
            })
            .collect();
        displays.models.insert((SWORD, ItemModelKind::Weapon), dm);
        displays
    }

    /// The sword drawn in the right hand, or hung at `attach`; `None` for an empty hand.
    fn held(attach: Option<u16>) -> HeldAttached {
        let mut applied = HeldItems::default();
        let mut spawned = [None; ATTACH_SLOTS];
        if let Some(attach) = attach {
            applied.slots[0] = Some(HeldSlot {
                display: SWORD,
                kind: ItemModelKind::Weapon,
                attach,
                visual: NO_GLOW,
            });
            spawned[0] = Some(Entity::PLACEHOLDER);
        }
        HeldAttached { applied, spawned }
    }

    fn point(
        displays: ItemDisplays,
        held: HeldAttached,
        attach: EffectAttach,
        body: &BoneAttach,
    ) -> Option<(u16, Vec3)> {
        let mut world = World::new();
        world.insert_resource(displays);
        let unit = world.spawn(held).id();
        let mut state = SystemState::<HeldWeapons>::new(&mut world);
        state.get(&world).effect_point(unit, body, attach)
    }

    fn body() -> BoneAttach {
        BoneAttach {
            points: HashMap::from([(attach_id::HAND_RIGHT, HAND), (0x16, SPELL_HAND)]),
            markers: HashMap::new(),
        }
    }

    /// Index 13 takes the right-hand model's highest attachment of 4 down to 0 at the hand's seat
    /// (`0x71a8d0`); a model without any, a sheathed weapon and an empty hand fall back to the
    /// right spell hand, and a body without that point to nothing (`0x71a7f0`).
    #[test]
    fn index_13_walks_the_held_weapons_attachments_down_to_the_spell_hand() {
        let drawn = Some(attach_id::HAND_RIGHT);
        assert_eq!(
            point(
                sword(&[1, 3, 6]),
                held(drawn),
                EffectAttach::HeldWeapon,
                &body()
            ),
            Some((HAND.0, HAND.1 + Vec3::new(3.0, 1.0, 0.0))),
            "attachment 3: 6 is past the walk"
        );
        assert_eq!(
            point(sword(&[0]), held(drawn), EffectAttach::HeldWeapon, &body()),
            Some((HAND.0, HAND.1 + Vec3::Y)),
            "attachment 0 is the walk's last"
        );
        for (case, displays, held) in [
            ("no weapon attachment", sword(&[5, 11]), held(drawn)),
            ("sheathed", sword(&[3]), held(Some(attach_id::HIP_MAIN))),
            ("empty hand", sword(&[3]), held(None)),
        ] {
            assert_eq!(
                point(displays, held, EffectAttach::HeldWeapon, &body()),
                Some(SPELL_HAND),
                "{case}"
            );
        }
        let mut handless = body();
        handless.points.remove(&0x16);
        assert_eq!(
            point(
                sword(&[3]),
                held(drawn),
                EffectAttach::HeldWeapon,
                &handless
            ),
            None,
            "the test reads the spell hand first"
        );
        assert_eq!(
            point(sword(&[3]), held(drawn), EffectAttach::Point(0x16), &body()),
            Some(SPELL_HAND),
            "any other index is the body's own point"
        );
    }
}

#[cfg(test)]
mod worn_display_tests {
    use super::LocalWornDisplay;

    /// Our body dresses as the verb left it while the bit it was asked against holds, the server's
    /// answer moving the bit hands the slot back to it, and another player never reads it.
    #[test]
    fn the_local_worn_choice_holds_while_its_bit_does() {
        let worn = LocalWornDisplay {
            guid: 7,
            helm: Some((false, false)),
            cloak: Some((true, true)),
        };
        assert_eq!(
            worn.hides(7, false, true),
            (true, false),
            "the asks, at the call"
        );
        assert_eq!(
            worn.hides(7, true, false),
            (true, false),
            "the answers moved both bits"
        );
        assert_eq!(worn.hides(8, false, true), (false, true), "another player");
        assert_eq!(
            LocalWornDisplay::default().hides(7, true, false),
            (true, false),
            "no ask"
        );
    }
}

#[cfg(test)]
mod nock_tests {
    use bevy::prelude::*;

    use super::{HeldAttached, AMMO_SLOT, ATTACH_SLOT_NAMES};
    use crate::units::creature_anim::NockLatch;

    /// The latch's rise shows the pre-spawned ammo root in the same apply, as `$BWP` attaches the
    /// ammo's model inside its handler (`0x756675`); its fall hides it, the `$BWR` detach
    /// (`0x732f66`). No frame passes between the key's handler and the arrow on the string.
    #[test]
    fn the_latch_shows_and_hides_the_ammo_root_in_its_own_apply() {
        assert_eq!(ATTACH_SLOT_NAMES[AMMO_SLOT], "ammo");
        let mut world = World::new();
        let arrow = world.spawn(Visibility::Hidden).id();
        let mut held = HeldAttached::default();
        held.spawned[AMMO_SLOT] = Some(arrow);
        let unit = world.spawn(held).id();
        world.entity_mut(unit).insert(NockLatch);
        assert_eq!(world.get::<Visibility>(arrow), Some(&Visibility::Inherited));
        world.entity_mut(unit).remove::<NockLatch>();
        assert_eq!(world.get::<Visibility>(arrow), Some(&Visibility::Hidden));
    }

    /// A unit whose ammo has not spawned yet takes the latch with nothing to seat.
    #[test]
    fn a_latch_without_a_spawned_ammo_root_seats_nothing() {
        let mut world = World::new();
        let unit = world.spawn(HeldAttached::default()).id();
        world.entity_mut(unit).insert(NockLatch);
        world.entity_mut(unit).remove::<NockLatch>();
        assert!(world.get::<NockLatch>(unit).is_none());
    }

    /// A nocked unit's despawn drops the latch and the ammo root under it in one go, seating nothing.
    #[test]
    fn a_nocked_unit_despawns_with_its_ammo() {
        let mut world = World::new();
        let unit = world.spawn(HeldAttached::default()).id();
        let arrow = world.spawn((Visibility::Hidden, ChildOf(unit))).id();
        world
            .get_mut::<HeldAttached>(unit)
            .expect("the unit holds items")
            .spawned[AMMO_SLOT] = Some(arrow);
        world.entity_mut(unit).insert(NockLatch);
        world.despawn(unit);
        world.flush();
        assert!(world.get_entity(unit).is_err());
        assert!(world.get_entity(arrow).is_err());
    }
}

#[cfg(test)]
#[path = "nock_gate_tests.rs"]
mod nock_gate_tests;

#[cfg(test)]
mod grip_tests {
    use super::*;

    /// An item closes the hand whose point it hangs at, 1 the right and 2 the left; a forearm
    /// shield closes none. The world's units and a model frame's copy read this one rule.
    #[test]
    fn an_item_closes_the_hand_whose_point_it_hangs_at() {
        use attach_id::{HAND_LEFT, HAND_RIGHT, SHIELD};
        let grip = HeldItems::holding(&[(0, HAND_RIGHT, 1), (1, SHIELD, 2)]).grip();
        assert!(grip.right && !grip.left, "the sword, not the shield");
        let grip = HeldItems::holding(&[(2, HAND_LEFT, 3)]).grip();
        assert!(!grip.right && grip.left, "the bow");
    }
}
