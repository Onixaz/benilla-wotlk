//! The glue screens' character and pet, as their frame dresses them. The create screen dresses
//! its (race, class, sex) start outfit (`0x4e0fd0`), the select screen its roster record
//! (`0x4e3cd0`), each through the character calls the world's player build makes (`0x4f0980`,
//! `0x4f24d0`, `0x4f2880`, the hand attach `0x4eacd0`, the quiver `0x4f2640`): so a look reduces to
//! a [`FrameLook`], which the world's dressing path builds as a frame unit. The select pet is a
//! creature display dressed by the world's creature-display call (`0x4f20c0` at `0x4e434c`), at
//! the glue's own size and alpha ([`GluePetWant`]).

use benilla_protocol::{
    CharEnumItem, CHARACTER_FLAG_GHOST, CHARACTER_FLAG_HIDE_CLOAK, CHARACTER_FLAG_HIDE_HELM,
};
use bevy::prelude::*;

use crate::ui_host::portrait::{
    GhostEffect, GhostKit, GlueCharWant, GlueLook, GluePetWant, GluePreview, GlueUnits, PetLook,
};
use crate::units::entities::frame_scene::FrameLook;

use super::super::equipment::{attach_id, placement};
use super::super::item_glow::ItemGlows;
use super::super::{CharCreate, Creatures, ItemDisplays};

/// The equipment slots of shirt, chest, belt, pants, boots, wrist, gloves and tabard, the armor
/// composite's bodyslots 2 to 9.
#[cfg(test)]
const ENUM_BODYSLOTS: [usize; 8] = [3, 4, 5, 6, 7, 8, 9, 18];
/// The equipment slots of the helm, shoulders and cloak.
const ENUM_HELM: usize = 0;
#[cfg(test)]
const ENUM_SHOULDER: usize = 2;
const ENUM_CLOAK: usize = 14;
/// Main hand, off hand, ranged: [`placement`]'s held slots 0, 1, 2.
const ENUM_HELD: [usize; 3] = [15, 16, 17];

/// The class the create dresser branches on (`0x4e1267`).
const CLASS_HUNTER: u8 = 3;
/// The `InventoryType`s the create dresser skips or reroutes.
const INVTYPE_HEAD: u8 = 1;
const INVTYPE_BAG: u8 = 18;

/// An item's `InventoryType` as its `EQUIPMENT_SLOT_*` index, so a CharStartOutfit item lands where
/// a select record carries it (the compositor's render slots); `None` for a type that never
/// renders.
pub(crate) fn equip_slot(inv_type: u8) -> Option<usize> {
    Some(match inv_type {
        1 => 0,             // HEAD
        2 => 1,             // NECK (not rendered; its slot for completeness)
        3 => 2,             // SHOULDERS
        4 => 3,             // BODY (shirt)
        5 | 20 => 4,        // CHEST / ROBE
        6 => 5,             // WAIST
        7 => 6,             // LEGS
        8 => 7,             // FEET
        9 => 8,             // WRISTS
        10 => 9,            // HANDS
        16 => 14,           // BACK (cloak)
        13 | 17 | 21 => 15, // WEAPON / TWOHAND / WEAPONMAINHAND → main hand
        14 | 22 | 23 => 16, // SHIELD / WEAPONOFFHAND / HOLDABLE → off hand
        15 | 25 | 26 => 17, // RANGED / THROWN / RANGEDRIGHT (wand, gun) → ranged
        19 => 18,           // TABARD
        _ => return None, // 0 NON_EQUIP · 11 FINGER · 12 TRINKET · 18 BAG · 24 AMMO · 28 RELIC · …
    })
}

/// A create look's equipment and quiver bags, dressed as the create dresser (`0x4e0fd0`) walks its
/// CharStartOutfit row.
fn create_outfit(
    outfit: &[benilla_formats::StartOutfitItem],
    class: u8,
) -> ([CharEnumItem; 19], [u32; 4]) {
    let hunter = class == CLASS_HUNTER;
    let mut equipment = [CharEnumItem::default(); 19];
    let mut bags = [0; 4];
    let mut bag = 0;
    for item in outfit {
        match item.inv_type {
            // Every helm row is skipped (`0x4e125e`).
            INVTYPE_HEAD => continue,
            // A Hunter's switch (`0x4e1267`) drops the melee rows; a thrown row takes its default
            // arm, which dresses nothing.
            13 | 17 | 21 | 22 | 25 if hunter => continue,
            // A Hunter's bag rides the quiver point (`0x4e1343`).
            INVTYPE_BAG if hunter => {
                if let Some(slot) = bags.get_mut(bag) {
                    *slot = item.display_id;
                    bag += 1;
                }
                continue;
            }
            _ => {}
        }
        if let Some(slot) = equip_slot(item.inv_type) {
            equipment[slot] = CharEnumItem {
                display_id: item.display_id,
                inventory_type: item.inv_type,
                enchant_visual: 0,
            };
        }
    }
    (equipment, bags)
}

/// A select look's held equipment, as the select build `0x4e3cd0` walks its roster record: a
/// Hunter skips the melee pair (`0x4e3f39`) and holds its ranged weapon, everyone else skips the
/// ranged slot (`0x4e3f34`).
fn select_hold(equipment: &mut [CharEnumItem; 19], class: u8) -> RangedHold {
    if class != CLASS_HUNTER {
        return RangedHold::Skip;
    }
    equipment[ENUM_HELD[0]] = CharEnumItem::default();
    equipment[ENUM_HELD[1]] = CharEnumItem::default();
    RangedHold::LeftHand
}

/// Where a glue look holds its ranged slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::units::entities) enum RangedHold {
    /// Not at all: a non-Hunter's select and create builds.
    Skip,
    /// Ranged-drawn, [`placement`]'s ranged arm: a bow left, the rest right: a Hunter's create
    /// look, whose hand attach `0x4eacd0` takes the ranged slot's right-hand flag (its seventh
    /// argument) set for a gun, crossbow or wand (inventory type 26) or a thrown weapon (25)
    /// (`0x4e128e`-`0x4e129b`, pushed at `0x4e12ce`).
    Drawn,
    /// In the left hand whatever the weapon: the select build passes its hand attach a clear
    /// right-hand flag for the ranged slot (the seventh argument, 0 at `0x4e41f7`; read at
    /// `0x4ead14`, where 0 binds `HandLeft`). Its sixth argument, inventory type 14, is the
    /// shield flag (`0x4ead7d`), not a hand.
    LeftHand,
}

/// The held slots of a glue look, each with the point its build hangs it at. The glue builds pass
/// SheatheType 0 to the hand attach (`0x4e4202`), so weapons go to the hands (main hand right, off
/// hand left, a shield to its point): [`placement`]'s melee-drawn arm. `ranged` places the ranged
/// slot.
fn glue_held(
    equipment: &[CharEnumItem; 19],
    ranged: RangedHold,
) -> [Option<(CharEnumItem, u16)>; 3] {
    std::array::from_fn(|held_slot| {
        let item = equipment[ENUM_HELD[held_slot]];
        if item.display_id == 0 {
            return None;
        }
        // The melee pair yields melee-drawn (1), the ranged slot only ranged-drawn (2).
        let attach = match (held_slot, ranged) {
            (2, RangedHold::Skip) => None,
            (2, RangedHold::LeftHand) => Some(attach_id::HAND_LEFT),
            (2, RangedHold::Drawn) => placement(2, u32::from(item.inventory_type), 0, 2),
            _ => placement(held_slot, u32::from(item.inventory_type), 0, 1),
        }?;
        Some((item, attach))
    })
}

/// The `ItemVisuals` id the select build passes for an item: 0 where the display's own visual
/// names a row, else the record's enchant visual (`0x4e3fa6`). The hand attach then glows with the
/// display's own when passed 0 (`0x4eacd0`); a helm or shoulder takes what it is passed. A create
/// outfit carries no enchant, so its items pass 0 either way.
fn glue_passed(display_has_row: bool, enchant_visual: u32) -> u32 {
    if display_has_row {
        0
    } else {
        enchant_visual
    }
}

/// A glue look as its frame dresses it: the body of `body_display`, the create look's start outfit
/// (`outfit`) or the select record's items, less what the record hides (`+0x170 & 0x400` skips the
/// helm, `& 0x800` the cloak: `0x4e3f4b`-`0x4e3f6a`), each item's passed visual
/// ([`glue_passed`], `has_row` telling whether a display's own visual names a row), the held slots
/// by the build's hold rule, and the last bag with a model on the quiver point (create `0x4e132f`,
/// select `0x4e418b`). No crest: `SMSG_CHAR_ENUM` has no emblem and there is no session to query,
/// so a guild tabard wears its own art, as with the reference's empty guild cache.
pub(in crate::units::entities) fn glue_frame_look(
    look: &GlueLook,
    body_display: u32,
    outfit: &[benilla_formats::StartOutfitItem],
    has_row: impl Fn(u32) -> bool,
    has_model: impl Fn(u32) -> bool,
) -> FrameLook {
    let (race, sex, class, skin, face, hair_style, hair_color, facial_hair) = match look {
        GlueLook::Create(l) => (
            l.race,
            l.sex,
            l.class,
            l.skin,
            l.face,
            l.hair_style,
            l.hair_color,
            l.facial_hair,
        ),
        GlueLook::Select(l) => (
            l.race,
            l.sex,
            l.class,
            l.skin,
            l.face,
            l.hair_style,
            l.hair_color,
            l.facial_hair,
        ),
    };
    let (mut equipment, flags, hold, bags) = match look {
        GlueLook::Create(l) => {
            let (equipment, bags) = create_outfit(outfit, l.class);
            // A Hunter's create look holds its bow left and its gun right (`0x4e128e`).
            let hold = if l.class == CLASS_HUNTER {
                RangedHold::Drawn
            } else {
                RangedHold::Skip
            };
            (equipment, 0, hold, bags)
        }
        GlueLook::Select(l) => {
            let mut equipment = l.equipment;
            let hold = select_hold(&mut equipment, l.class);
            (equipment, l.flags, hold, l.bags.map(|b| b.display_id))
        }
    };
    if flags & CHARACTER_FLAG_HIDE_HELM != 0 {
        equipment[ENUM_HELM] = CharEnumItem::default();
    }
    if flags & CHARACTER_FLAG_HIDE_CLOAK != 0 {
        equipment[ENUM_CLOAK] = CharEnumItem::default();
    }
    for item in equipment.iter_mut().filter(|i| i.display_id != 0) {
        item.enchant_visual = glue_passed(has_row(item.display_id), item.enchant_visual);
    }
    let held = glue_held(&equipment, hold);
    let bags_quiver = bags
        .into_iter()
        .rev()
        .find(|&bag| bag != 0 && has_model(bag));
    FrameLook {
        display_id: body_display,
        race,
        sex,
        class,
        skin,
        face,
        hair_style,
        hair_color,
        facial_hair,
        equipment,
        held,
        bags_quiver,
        emblem: None,
    }
}

/// The glue character and pet for the current look, rebuilt when the look changes; until the
/// tables a want needs are up it leaves [`GlueUnits`] as it was and retries.
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub(in crate::units::entities) fn build_glue_units(
    preview: Res<GluePreview>,
    mut units: ResMut<GlueUnits>,
    creatures: Option<Res<Creatures>>,
    char_create: Option<Res<CharCreate>>,
    displays: Option<Res<ItemDisplays>>,
    glows: Option<Res<ItemGlows>>,
    // The `CreatureFamily` size ramp; without it a pet takes its display's scale, the reference's
    // family-miss fallthrough.
    families: Option<Res<crate::windows::pet_stats::PetFamilyTables>>,
    // The ghost kit: its `SpellVisualKit` row, and the world's spell-effect model cache its models
    // load through.
    visuals: Option<Res<crate::units::creature_anim::SpellVisuals>>,
    mut fx: Option<ResMut<super::super::spell_fx::SpellFx>>,
    asset_server: Res<AssetServer>,
) {
    if units.look == preview.look && (units.look.is_none() || units.char.is_some()) {
        return;
    }
    let Some(look) = preview.look else {
        *units = GlueUnits::default();
        return;
    };
    let (Some(creatures), Some(char_create)) = (creatures.as_deref(), char_create.as_deref())
    else {
        return;
    };
    let (race, sex) = look.body();
    let Some(body_display) = char_create.0.body_display(race, sex) else {
        // A non-playable race: nothing to show, stop retrying.
        *units = GlueUnits {
            look: Some(look),
            ..default()
        };
        return;
    };
    // The item tables answer whether a display's visual names a row and whether a bag has a model.
    let Some(displays) = displays.as_deref() else {
        return;
    };
    let base = |display: u32| displays.catalog.get(display).map_or(0, |c| c.item_visual);
    let has_row = |display: u32| {
        glows
            .as_deref()
            .is_some_and(|g| g.effects(base(display)).is_some())
    };
    let has_model = |bag: u32| {
        displays
            .catalog
            .get(bag)
            .is_some_and(|r| r.model[0].is_some())
    };
    let outfit = match look {
        GlueLook::Create(l) => char_create.0.start_outfit(l.race, l.class, l.sex),
        GlueLook::Select(_) => &[],
    };
    let frame_look = glue_frame_look(&look, body_display, outfit, has_row, has_model);

    // The ghost kit, for a select record with the ghost bit (`CHARSELECT+0xfc & 0x2000`,
    // `0x4e40a9`). A missing spell-visual catalog skips the kit and still shows the body, as the
    // reference skips a missing kit record (`0x4e2ce0`).
    let ghost = match look {
        GlueLook::Select(l) if l.flags & CHARACTER_FLAG_GHOST != 0 => {
            let mut pending = false;
            let kit = match (visuals.as_deref(), fx.as_deref_mut()) {
                (Some(visuals), Some(fx)) => {
                    glue_ghost_kit(&visuals.0, fx, &asset_server, &mut pending)
                }
                _ => None,
            };
            if pending {
                return; // an effect model is still loading: retry
            }
            kit
        }
        _ => None,
    };
    let pet = look
        .pet()
        .map(|want| glue_pet(creatures, families.as_deref(), want));
    *units = GlueUnits {
        look: Some(look),
        char: Some(GlueCharWant {
            key: look.model_key(),
            look: frame_look,
            ghost,
            first_variation: matches!(look, GlueLook::Create(_)),
        }),
        pet,
    };
}

/// The select pet's size and alpha ([`GluePetWant`]): the family's level ramp overwrites the
/// display's scale product (`0x4e428e`-`0x4e42e2`); the alpha is the display's
/// `CreatureModelAlpha / 255` (`0x4e4396`-`0x4e43d3`), which the creature-display call itself never
/// sets.
fn glue_pet(
    creatures: &Creatures,
    families: Option<&crate::windows::pet_stats::PetFamilyTables>,
    want: PetLook,
) -> GluePetWant {
    GluePetWant {
        display_id: want.display_id,
        scale: families
            .and_then(|f| f.families.pet_scale(want.family, want.level))
            .or_else(|| creatures.model_scale(want.display_id))
            .unwrap_or(1.0),
        alpha: creatures.display_base_alpha(want.display_id).unwrap_or(1.0),
    }
}

/// The character-select ghost's `SpellVisualKit` row, hard-coded as in the reference, which loads
/// `idmap[989]` behind a bound check. It is `SpellVisual` 886's state kit, spell 8326 Ghost's,
/// which a released ghost in the world rides too.
const GLUE_GHOST_KIT: u32 = 989;

/// Resolve [`GLUE_GHOST_KIT`] against the kit catalog; `pending` is set while an effect model
/// loads. The tint and alpha decode through [`crate::spell::aura_visual::node_for`], the
/// reference's table, as the world aura does, but land instantly, with no 1000 ms alpha fade.
fn glue_ghost_kit(
    visuals: &benilla_formats::SpellVisualCatalog,
    fx: &mut super::super::spell_fx::SpellFx,
    asset_server: &AssetServer,
    pending: &mut bool,
) -> Option<(GhostKit, Vec<GhostEffect>)> {
    let kit_row = visuals.kit(GLUE_GHOST_KIT)?;
    let (mut tint, mut alpha) = (None, None);
    for node in kit_row
        .char_procs()
        .filter_map(crate::spell::aura_visual::node_for)
    {
        match node {
            crate::spell::aura_visual::AuraNode::Tint(rgb) => tint = Some(rgb),
            crate::spell::aura_visual::AuraNode::Alpha(a, _) => alpha = Some(a),
            // Row 989 carries only these two; other proc types have no select-screen mechanism.
            _ => {}
        }
    }
    let kit = GhostKit {
        tint: tint?,
        alpha: alpha.unwrap_or(1.0),
    };
    // The kit's effect models at the body's attachment points. The shipped row has only
    // `Spells\Ghost_state.mdx` at Base (`0x13`), emitters only, but the row is data.
    let mut effects = Vec::new();
    for (tag, effect_id) in kit_row.effects() {
        // The select build hangs models on the character alone, so a world-planted effect has
        // nowhere to go.
        if tag == benilla_formats::WORLD_EFFECT_TAG {
            continue;
        }
        let Some(path) = visuals.effect_path(effect_id) else {
            continue;
        };
        let path = path.to_string();
        let dm =
            fx.models
                .entry(path.clone())
                .or_insert_with(|| super::super::display::DisplayModel {
                    handle: super::super::display::ModelHandle::M2(
                        asset_server.load(benilla_assets::m2_url(&path)),
                    ),
                    ..super::super::display::empty_shell()
                });
        if dm.parts.is_none() {
            // Do not stall forever if the effect M2 failed to load.
            let failed = matches!(
                &dm.handle,
                super::super::display::ModelHandle::M2(h)
                    if matches!(asset_server.get_load_state(h), Some(bevy::asset::LoadState::Failed(_)))
            );
            if !failed {
                *pending = true; // still loading: the caller retries
            }
            continue;
        }
        effects.push(GhostEffect {
            path,
            attach: tag,
            // `SpellVisualEffectName.dbc`'s scale (`+0x10`) as is, no bounds (`0x4e2c97`).
            scale: visuals.effect_scale(effect_id).map_or(1.0, |s| s.scale),
        });
    }
    Some((kit, effects))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The held slots a glue look hangs, as (display, attach point).
    fn held_wants(e: &[CharEnumItem; 19], ranged: RangedHold) -> Vec<(u32, u16)> {
        glue_held(e, ranged)
            .iter()
            .flatten()
            .map(|(item, attach)| (item.display_id, *attach))
            .collect()
    }

    fn item(display_id: u32, inventory_type: u8, enchant_visual: u32) -> CharEnumItem {
        CharEnumItem {
            display_id,
            inventory_type,
            enchant_visual,
        }
    }

    fn select(flags: u32, class: u8, equipment: [CharEnumItem; 19]) -> GlueLook {
        GlueLook::Select(crate::ui_host::portrait::SelectLook {
            guid: 7,
            race: 1,
            sex: 0,
            class,
            skin: 1,
            face: 2,
            hair_style: 3,
            hair_color: 4,
            facial_hair: 5,
            flags,
            equipment,
            bags: [CharEnumItem::default(); 4],
            pet_display_id: 0,
            pet_level: 0,
            pet_family: 0,
        })
    }

    /// Against the shipped `SpellVisualKit.dbc`: row 989's `+0x3c` reads
    /// `01 00 00 00  0e 00 00 00  ff ff ff ff  ff ff ff ff  fd b9 0c 4b  00 00 00 3f`, and it fills
    /// one effect slot, at Base (`0x13`); the reference rejects the other eight `-1`s.
    #[test]
    fn the_shipped_ghost_kit_decodes_to_the_verified_row() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open the install's MPQ chain");
        let catalog = benilla_formats::load_spell_visual_catalog(&mut chain)
            .expect("SpellVisual/SpellVisualKit");
        let kit = catalog
            .kit(GLUE_GHOST_KIT)
            .expect("the reference hard-codes kit 989; the shipped table has it");

        let nodes: Vec<_> = kit
            .char_procs()
            .filter_map(crate::spell::aura_visual::node_for)
            .collect();
        assert!(
            nodes.contains(&crate::spell::aura_visual::AuraNode::Tint([140, 185, 253])),
            "kit 989's CharProc 1 is 9222653.0 → 0x8CB9FD → RGB (140,185,253); got {nodes:?}"
        );
        assert!(
            nodes.iter().any(
                |n| matches!(n, crate::spell::aura_visual::AuraNode::Alpha(a, _) if *a == 0.5)
            ),
            "kit 989's CharProc 14 is 0.5; got {nodes:?}"
        );

        let effects: Vec<_> = kit.effects().collect();
        assert_eq!(effects.len(), 1, "kit 989 fills one slot, got {effects:?}");
        let (tag, effect_id) = effects[0];
        assert_eq!(tag, 0x13, "the Base attachment (KIT_SLOT_TAGS[2])");
        let path = catalog
            .effect_path(effect_id)
            .expect("SpellVisualEffectName row for the ghost state model")
            .to_ascii_lowercase();
        assert!(
            path.replace('\\', "/").ends_with("spells/ghost_state.mdx"),
            "the ghost state model, got {path:?}"
        );
    }

    /// Pinned against the Human Warrior starting outfit: shirt, pants, boots, a main-hand sword and
    /// a shield; its food and hearthstone (inv 0) drop out.
    #[test]
    fn equip_slot_maps_the_recruit_set_and_drops_non_worn() {
        assert_eq!(equip_slot(4), Some(ENUM_BODYSLOTS[0])); // shirt (BODY) → slot 3
        assert_eq!(equip_slot(7), Some(ENUM_BODYSLOTS[3])); // pants (LEGS) → slot 6
        assert_eq!(equip_slot(8), Some(ENUM_BODYSLOTS[4])); // boots (FEET) → slot 7
        assert_eq!(equip_slot(21), Some(ENUM_HELD[0])); // WEAPONMAINHAND → main hand (15)
        assert_eq!(equip_slot(14), Some(ENUM_HELD[1])); // SHIELD → off hand (16)
        assert_eq!(equip_slot(20), Some(ENUM_BODYSLOTS[1])); // ROBE shares the chest slot (4)
        assert_eq!(equip_slot(1), Some(ENUM_HELM)); // HEAD → helm slot
        assert_eq!(equip_slot(3), Some(ENUM_SHOULDER)); // SHOULDERS → shoulder slot
        assert_eq!(equip_slot(16), Some(ENUM_CLOAK)); // BACK → cloak slot
        assert_eq!(equip_slot(19), Some(ENUM_BODYSLOTS[7])); // TABARD → slot 18
        assert_eq!(equip_slot(15), Some(ENUM_HELD[2])); // RANGED → ranged slot (17)
        for inv in [0u8, 11, 12, 18, 24, 27, 28] {
            assert_eq!(equip_slot(inv), None, "inv {inv} should not map to a slot");
        }
        for inv in 0u8..=30 {
            if let Some(slot) = equip_slot(inv) {
                assert!(slot < 19, "inv {inv} → slot {slot} out of range");
            }
        }
    }

    /// The mannequin skips the ranged slot (`0x4e3f34`); a Hunter's create look hands a bow (15)
    /// to the left and a gun, crossbow or wand (26) or a thrown weapon (25) to the right.
    #[test]
    fn the_create_look_hands_a_ranged_weapon_where_the_mannequin_drops_it() {
        let ranged = |inv: u8| {
            let mut e = [CharEnumItem::default(); 19];
            e[ENUM_HELD[2]] = CharEnumItem {
                display_id: 8500,
                inventory_type: inv,
                enchant_visual: 0,
            };
            e
        };
        for (inv, hand, what) in [
            (15u8, attach_id::HAND_LEFT, "bow"),
            (26, attach_id::HAND_RIGHT, "gun/crossbow/wand"),
            (25, attach_id::HAND_RIGHT, "thrown"),
        ] {
            let e = ranged(inv);
            assert!(
                held_wants(&e, RangedHold::Skip).is_empty(),
                "the select mannequin skips the ranged slot ({what})"
            );
            let wants = held_wants(&e, RangedHold::Drawn);
            assert_eq!(wants.len(), 1, "the create look holds the {what}");
            assert_eq!(wants[0].1, hand, "{what} rides the right hand point");
            assert_eq!(wants[0].0, 8500);
        }
    }

    fn outfit(rows: &[(u8, u32)]) -> Vec<benilla_formats::StartOutfitItem> {
        rows.iter()
            .map(|&(inv_type, display_id)| benilla_formats::StartOutfitItem {
                display_id,
                inv_type,
            })
            .collect()
    }

    /// The create dresser skips every helm row (`0x4e125e`), so a Death Knight stands bareheaded;
    /// its bags dress nothing.
    #[test]
    fn the_create_dresser_skips_the_helm() {
        let (e, bags) = create_outfit(&outfit(&[(1, 900), (5, 901), (18, 902)]), 6);
        assert_eq!(e[ENUM_HELM].display_id, 0, "no hood");
        assert_eq!(e[ENUM_BODYSLOTS[1]].display_id, 901, "the chest stays");
        assert_eq!(bags, [0; 4], "only a Hunter wears its bag");
    }

    /// A Hunter's create look drops its melee rows, holds its bow left or its gun right, and wears
    /// its bag as the quiver (`0x4e1267`); a Warrior keeps its melee and thrown rows.
    #[test]
    fn the_create_dresser_hands_a_hunter_its_ranged_weapon() {
        for (ranged, hand) in [(15u8, attach_id::HAND_LEFT), (26, attach_id::HAND_RIGHT)] {
            let rows = outfit(&[(17, 700), (13, 701), (18, 702), (ranged, 703), (25, 704)]);
            let (e, bags) = create_outfit(&rows, CLASS_HUNTER);
            assert_eq!(bags, [702, 0, 0, 0]);
            assert_eq!(e[ENUM_HELD[0]].display_id, 0, "no melee in hand");
            assert_eq!(
                e[ENUM_HELD[2]].display_id, 703,
                "the thrown row dresses nothing"
            );
            let wants = held_wants(&e, RangedHold::Drawn);
            assert_eq!(wants.len(), 1);
            assert_eq!(wants[0], (703, hand));
        }
        let (e, bags) = create_outfit(&outfit(&[(17, 700), (25, 704), (18, 702)]), 1);
        assert_eq!(e[ENUM_HELD[0]].display_id, 700, "a Warrior's two-hander");
        assert_eq!(e[ENUM_HELD[2]].display_id, 704);
        assert_eq!(bags, [0; 4]);
    }

    /// The select build hands a Hunter its ranged weapon in the left hand, a gun included
    /// (`0x4e41f7`), and drops its melee pair (`0x4e3f39`); a Warrior keeps its sword and skips
    /// the ranged slot (`0x4e3f34`).
    #[test]
    fn the_select_build_holds_a_hunters_ranged_weapon_left() {
        let mut e = [CharEnumItem::default(); 19];
        e[ENUM_HELD[0]] = CharEnumItem {
            display_id: 700,
            inventory_type: 17,
            enchant_visual: 0,
        };
        e[ENUM_HELD[2]] = CharEnumItem {
            display_id: 703,
            inventory_type: 26,
            enchant_visual: 0,
        };
        let mut hunter = e;
        let hold = select_hold(&mut hunter, CLASS_HUNTER);
        let wants = held_wants(&hunter, hold);
        assert_eq!(wants.len(), 1, "the melee pair is dropped");
        assert_eq!(wants[0], (703, attach_id::HAND_LEFT));
        let mut warrior = e;
        let hold = select_hold(&mut warrior, 1);
        let wants = held_wants(&warrior, hold);
        assert_eq!(wants.len(), 1, "the ranged slot is skipped");
        assert_eq!(wants[0], (700, attach_id::HAND_RIGHT));
    }

    /// The flag touches only the ranged slot: a sword still goes to HandRight, a shield to its
    /// point.
    #[test]
    fn the_ranged_flag_leaves_the_melee_pair_alone() {
        let mut e = [CharEnumItem::default(); 19];
        e[ENUM_HELD[0]] = CharEnumItem {
            display_id: 5500,
            inventory_type: 21, // WEAPONMAINHAND
            enchant_visual: 0,
        };
        e[ENUM_HELD[1]] = CharEnumItem {
            display_id: 5600,
            inventory_type: 14, // SHIELD
            enchant_visual: 0,
        };
        for ranged in [RangedHold::Skip, RangedHold::Drawn, RangedHold::LeftHand] {
            let wants = held_wants(&e, ranged);
            let at = |display: u32| wants.iter().find(|w| w.0 == display).map(|w| w.1);
            assert_eq!(at(5500), Some(attach_id::HAND_RIGHT));
            assert_eq!(at(5600), Some(attach_id::SHIELD));
        }
    }

    /// `0x4e3fa6`: a display whose own visual names a row is passed 0, so a held item
    /// glows with the display's own and a helm with none; without one the record's enchant glows.
    #[test]
    fn the_select_glow_prefers_the_displays_row_then_the_enchant() {
        assert_eq!(glue_passed(true, 61), 0, "the display's row wins");
        assert_eq!(glue_passed(false, 61), 61, "the enchant glows");
        assert_eq!(glue_passed(false, 0), 0);
    }

    /// The select build dresses its record as the world dresses a player, through the same calls:
    /// a hidden helm (`+0x170 & 0x400`) and cloak (`& 0x800`) dress nothing (`0x4e3f4b`-`0x4e3f6a`),
    /// each item is passed 0 where its display names its own glow, the Hunter holds its ranged
    /// weapon left and no melee (`0x4e3f39`, `0x4e41f7`), and the last bag with a model rides the
    /// quiver point (`0x4e418b`).
    #[test]
    fn the_select_build_dresses_the_record_as_the_world_dresses_a_player() {
        let mut e = [CharEnumItem::default(); 19];
        e[ENUM_HELM] = item(100, 1, 0);
        e[ENUM_SHOULDER] = item(101, 3, 12);
        e[ENUM_CLOAK] = item(102, 16, 0);
        e[ENUM_HELD[0]] = item(700, 17, 0);
        e[ENUM_HELD[2]] = item(703, 26, 61);
        let row = |d: u32| d == 703;
        let mut hunter = match select(CHARACTER_FLAG_HIDE_HELM | CHARACTER_FLAG_HIDE_CLOAK, 3, e) {
            GlueLook::Select(l) => l,
            GlueLook::Create(_) => unreachable!(),
        };
        hunter.bags[1] = item(900, 18, 0);
        hunter.bags[2] = item(901, 18, 0);
        let look = glue_frame_look(&GlueLook::Select(hunter), 49, &[], row, |b| b == 900);
        assert_eq!(look.display_id, 49);
        assert_eq!(
            look.equipment[ENUM_HELM].display_id, 0,
            "the helm is hidden"
        );
        assert_eq!(
            look.equipment[ENUM_CLOAK].display_id, 0,
            "the cloak is hidden"
        );
        assert_eq!(look.equipment[ENUM_SHOULDER].display_id, 101);
        assert_eq!(
            look.equipment[ENUM_SHOULDER].enchant_visual, 12,
            "no row: the enchant"
        );
        assert_eq!(look.held[0], None, "a Hunter's melee is dropped");
        let (ranged, at) = look.held[2].expect("the Hunter's gun");
        assert_eq!((ranged.display_id, at), (703, attach_id::HAND_LEFT));
        assert_eq!(
            ranged.enchant_visual, 0,
            "its display names a row: passed 0"
        );
        assert_eq!(look.bags_quiver, Some(900), "the last bag with a model");
        let shown = glue_frame_look(&select(0, 1, e), 49, &[], row, |_| false);
        assert_eq!(shown.equipment[ENUM_HELM].display_id, 100, "shown helm");
        assert_eq!(shown.equipment[ENUM_CLOAK].display_id, 102, "shown cloak");
        assert_eq!(shown.held[0].map(|h| h.1), Some(attach_id::HAND_RIGHT));
        assert_eq!(shown.held[2], None, "a Warrior's ranged slot is skipped");
        assert_eq!(shown.bags_quiver, None);
    }

    /// The pet stands at its family's level size, else its display's scale product
    /// (`0x4e428e`-`0x4e42e2`), with the display's `CreatureModelAlpha / 255` as its alpha
    /// (`0x4e4396`-`0x4e43d3`).
    #[test]
    fn the_select_pet_takes_its_displays_alpha_and_scale() {
        let creatures =
            Creatures::from_catalog(benilla_formats::CreatureCatalog::from_scales_and_alphas([
                (4449, 2.0, 1.5, 128),
            ]));
        let pet = glue_pet(
            &creatures,
            None,
            PetLook {
                display_id: 4449,
                level: 60,
                family: 0,
            },
        );
        assert_eq!(pet.display_id, 4449);
        assert!(
            (pet.scale - 3.0).abs() < 1e-6,
            "display × model scale, got {}",
            pet.scale
        );
        assert!(
            (pet.alpha - 128.0 / 255.0).abs() < 1e-6,
            "got {}",
            pet.alpha
        );
    }

    /// With its family's row, the pet's size is the family's level ramp, which overwrites the
    /// display's scale product rather than scaling it (`0x4e428e`-`0x4e42e2`): the minimum's scale
    /// below the minimum level, the maximum's above the maximum level, and between them the
    /// straight line; with no row the product stands.
    #[test]
    fn the_select_pet_takes_its_familys_level_ramp_over_the_displays_scale() {
        let creatures =
            Creatures::from_catalog(benilla_formats::CreatureCatalog::from_scales_and_alphas([
                (4449, 2.0, 1.5, 255),
            ]));
        let wolf = benilla_formats::CreatureFamily {
            name: "Wolf".into(),
            icon: String::new(),
            pet_food_mask: 0,
            pet_talent_type: 0,
            category: 0,
            skill_lines: [0; 2],
            min_scale: 0.5,
            min_scale_level: 10,
            max_scale: 1.5,
            max_scale_level: 60,
        };
        let families = crate::windows::pet_stats::PetFamilyTables {
            families: benilla_formats::CreatureFamilies::from_rows([(1, wolf)]),
            foods: Default::default(),
        };
        let scale = |family: u32, level: u32| {
            glue_pet(
                &creatures,
                Some(&families),
                PetLook {
                    display_id: 4449,
                    level,
                    family,
                },
            )
            .scale
        };
        let near = |got: f32, want: f32, what: &str| {
            assert!((got - want).abs() < 1e-6, "{what}: got {got}, want {want}");
        };
        near(
            scale(1, 35),
            1.0,
            "between: the line, not × the product 3.0",
        );
        near(scale(1, 10), 0.5, "at the minimum level");
        near(scale(1, 5), 0.5, "below the minimum level");
        near(scale(1, 60), 1.5, "at the maximum level");
        near(scale(1, 80), 1.5, "above the maximum level");
        near(scale(2, 35), 3.0, "no family row: the display's product");
    }
}
