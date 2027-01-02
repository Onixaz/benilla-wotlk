//! Cast target resolution: what goes in `CMSG_CAST_SPELL`'s target block (the reference's target
//! resolve and target bind). The flag word is seeded from `Spell.dbc` `Targets` and adjusted by the
//! implicit-target switch, then:
//!
//! - word 0: commit at once with mask 0 and no guid, never the selection; the server fills the
//!   target from the spell's implicit targeting.
//! - `Attributes & 0x200`: the candidate is the worn hand of the pick (`0x80c990`), bound as an item with no cursor; an empty slot 15 refuses.
//! - otherwise the selection meets the target bind's gates ([`bind_gates`]), then each bit is
//!   cleared by its relation check; then the player behind `autoSelfCast` does the same. Only a
//!   fully cleared word commits, as a unit guid.
//! - a word with item, lock, GameObject or location bits enters the targeting cursor carrying the
//!   whole word: its location (`& 0x60`), item (`& 0x4010`), GameObject (`& 0x4800`), glyph socket
//!   (`0x7fdd60`, `& 0x20000`) and unit predicates can hold at once, and the click picks the leg.
//!
//! The unit hand cursor receives a residual unit word without the enemy bit. A word carrying
//! `0x80` instead raises the local no-target/invalid-target refusal, but for a cast at `none`
//! (`0x80d7af`) and an implied-target spell (`0x80d7b7`), which keep the cursor; STRING bit 13
//! remains unmodeled and refuses locally with "Invalid target".

use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_formats::SpellDisplay;
use benilla_ui::script::CastAt;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::bind_gates::{bind_gates, unit_alive};
use super::group_relation::{GroupInputs, GroupRoster};
use crate::net::Objects;
use crate::target::{can_assist, can_attack, Factions, Selection};
use crate::units::creature_type::CreatureTypeSources;
use crate::units::names::NameCache;
use crate::units::unit_auras::UnitAuras;
use benilla_protocol::messages::OwnerFallback;
use benilla_session::net::{GuidIndex, ObjectStore, Reputations, SelfGuid, SelfPlayer};

/// `TARGET_FLAG_*` bits of the client's targeting flag word.
const TF_UNIT: u32 = 0x0002;
const TF_UNIT_RAID: u32 = 0x0004;
const TF_UNIT_PARTY: u32 = 0x0008;
const TF_UNIT_ENEMY: u32 = 0x0080;
const TF_UNIT_ASSIST: u32 = 0x0100;
const TF_CORPSE_ENEMY: u32 = 0x0200;
pub(super) const TF_EXPLICIT_GATE: u32 = 0x0400;
const TF_CORPSE_ALLY: u32 = 0x8000;
/// The corpse words, `0x8600`: the target bind's dead-unit gate lets a dead unit through for any of
/// them.
pub(super) const CORPSE_WORD_BITS: u32 = TF_CORPSE_ENEMY | TF_EXPLICIT_GATE | TF_CORPSE_ALLY;
/// The unit-shaped bits a selected unit (alive or dead) can satisfy.
const UNIT_BITS: u32 = TF_UNIT
    | TF_UNIT_RAID
    | TF_UNIT_PARTY
    | TF_UNIT_ENEMY
    | TF_UNIT_ASSIST
    | TF_CORPSE_ENEMY
    | TF_EXPLICIT_GATE
    | TF_CORPSE_ALLY;

/// Client cast-failed reasons used when an enemy word cannot bind.
pub(crate) const ERR_NO_TARGET: u8 = 0x09;
pub(crate) const ERR_INVALID_TARGET: u8 = 0x0A;

/// `SPELL_FAILED_MAINHAND_EMPTY`, "Your weapon hand is empty": the reference's own refusal when slot 15 holds no item (`0x80d771`-`0x80d7a2`).
pub(crate) const ERR_MAINHAND_EMPTY: u8 = 0x2d;

/// `SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY` (54), the effect the equipped-item pick walks (`0x80c993`).
const SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY: u32 = 54;
/// Temporary enchant slot the pick reads (`0x80ca1c`, `0x80ca65`).
const TEMP_ENCHANT_SLOT: u8 = 1;

/// The dest-location bit, the ground-cast wire mask (the location bind).
const TF_DEST_LOCATION: u32 = 0x0040;
/// The source-location bit, the location bind's other arm.
const TF_SOURCE_LOCATION: u32 = 0x0020;
/// The location-wanted test's mask: the terrain click serves both location bits.
const LOCATION_BITS: u32 = TF_SOURCE_LOCATION | TF_DEST_LOCATION;
/// The item bit, asked by the bag and paper-doll click seams (the item-wanted test).
const TF_ITEM: u32 = 0x0010;
/// `TARGET_FLAG_LOCKED`: in both the item mask `0x4010` and the GameObject mask `0x4800`, so one
/// lock spell ends on a bag item or a world object. It never reaches the wire: the target bind
/// writes ITEM or GAMEOBJECT instead, which vmangos accepts for a lock spell (`Spell.cpp:6755`).
const TF_LOCKED: u32 = 0x4000;
/// `TARGET_FLAG_GAMEOBJECT`, the other bit of the object-wanted test's `0x4800`.
const TF_GAMEOBJECT: u32 = 0x0800;
/// `TARGET_FLAG_GLYPH_SLOT`, the glyph frame's seam (`SpellCanTargetGlyph 0x7fdd60`): every
/// `Targets` bit above `0xffff` on 12340 is this one, alone.
pub(crate) const TF_GLYPH_SLOT: u32 = 0x2_0000;
/// The bits the target bind's item arm admits and clears.
const ITEM_ARM_BITS: u32 = TF_ITEM | TF_LOCKED;
/// A token naming nobody (`0x60b00c`): no object answers it, so the cast refuses 0xb (`0x80d73a`).
pub(crate) const GUID_NOBODY: u64 = benilla_ui::script::focus::NOBODY;
/// `none` (`0x60afc9`): no object answers it, and the cast goes to the cursor (`0x80d7af`).
const GUID_NONE: u64 = u64::MAX;
/// `AttributesEx5 & 0x800`: an implied-target spell (`0x80d7b7`).
const ATTR_EX5_IMPLIED_TARGET: u32 = 0x800;
/// The unit bits `0x80d7b7` pairs with the implied-target attribute.
const IMPLIED_UNIT_BITS: u32 = TF_UNIT_ASSIST | TF_UNIT_PARTY | TF_UNIT_RAID;

/// What the wire's target block should carry for this cast.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CastWireTarget {
    /// Word 0: mask 0, no guid; the server resolves the target implicitly.
    SelfImplicit,
    /// Mask `TARGET_FLAG_UNIT` (0x2) and this guid, possibly the player's own.
    Unit(u64),
    /// The target bind's corpse arm (`0x80c1e5`-`0x80c27f`): a corpse bit and its guid.
    Corpse(u64, benilla_protocol::messages::CorpseTarget),
    /// Mask `TARGET_FLAG_ITEM` (0x10) and this item guid, sent on the press: `picked` tells a hand the `Attributes & 0x200` pick chose (`0x80c990`) from the slot-15 fallback (`0x80cae2`), which never asks the trade window.
    Item { guid: u64, picked: bool },
    /// No send yet: enter the targeting cursor with this flag word (reference: word != 0 is the
    /// targeting check). Each click seam tests the word with its own mask, so one word can serve
    /// several: Opening and Pick Lock take a bag item or a world GameObject.
    Targeting(u32),
    /// Do not send; show this client error, once the range and inhibit checks pass (the resolve at `0x80d727`, its
    /// refusals `0x80d73a`-`0x80d7ea`).
    Refused(u8),
}

/// Where the target resolve takes its candidate guid: an `Attributes & 0x200` spell picks from the equipped hands instead of the selection, never before it, and `caster` is the separate `autoSelfCast` fallback.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CastCandidates {
    /// The aimed unit: an explicit guid or token's (`Aim::Unit`), else the selection.
    pub(crate) selection: Option<u64>,
    /// The locked target (`[0xbd07b0]`), the enemy word's refusal error source (`0x80d7ca`-`0x80d7e3`).
    pub(crate) locked_target: Option<u64>,
    pub(crate) caster: Option<u64>,
    /// The player's equipped hands and slot-15 fallback read live at the press; `None` for a caster that is not a player (a pet's cast keeps no candidate).
    pub(crate) hands: Option<EquippedHands>,
}

/// One equipped hand as the `Attributes & 0x200` pick reads it (`0x80c9a9`-`0x80ca44`): a streamed item only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PickHand {
    pub(crate) guid: u64,
    /// `Item.dbc` class (`0x707220`), 0 when the row is absent.
    pub(crate) class: u32,
    /// `Item.dbc` subclass (`0x707250`), 0 when the row is absent.
    pub(crate) subclass: u32,
    /// Enchant slot 1's id (`0x518b30`), 0 when none or a petition item (`0x518b36`).
    pub(crate) enchant: u32,
    /// Enchant slot 1's duration field as the server last sent it (`0x5e82b0`), compared signed.
    pub(crate) duration: i32,
}

/// The two equipped hands and the slot-15 fallback the `Attributes & 0x200` pick reads at a press (`0x80c990`-`0x80cb40`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EquippedHands {
    /// Slot 15's streamed item (`0x80c9a9`).
    pub(crate) main: Option<PickHand>,
    /// Slot 16's streamed item (`0x80c9b4`).
    pub(crate) off: Option<PickHand>,
    /// Slot 15's raw guid, streamed or not (`0x80cae2`-`0x80cb40`).
    pub(crate) slot15: Option<u64>,
}

impl EquippedHands {
    /// Whether `guid` is slot 15's item with a streamed object, the one a fallback can bind (`0x80cb54`).
    fn streamed(&self, guid: u64) -> bool {
        self.main.is_some_and(|h| h.guid == guid)
    }
}

/// What the equipped-item pick yielded: a chosen hand, the slot-15 fallback, or no slot-15 guid (`0x80d771`-`0x80d7a2`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EquippedPick {
    Picked(u64),
    Fallback(u64),
    Empty,
}

/// Read the equipped hands live from the caster store at a press (`0x80c95a`-`0x80ca44`), `None` for a caster that is not a player.
pub(crate) fn equipped_hands(
    store: Option<&ObjectStore>,
    objects: &Objects<'_, '_>,
    items: &crate::items::Items,
    item_dbc: Option<&std::collections::HashMap<u32, benilla_formats::ItemDbcRow>>,
) -> Option<EquippedHands> {
    let store = store?;
    // 0x80c960 the pick runs for a player caster only.
    (store.0.object_type() == Some(benilla_protocol::messages::ObjectType::Player)).then(|| {
        let hand = |slot: u8| -> Option<PickHand> {
            // 0x80c9a9/0x80c9b4 the bag read: a slot's streamed item object only.
            let guid = store.0.player_inv_slot(slot).filter(|&g| g != 0)?;
            let fields = objects.object(guid)?;
            let entry = fields.object_entry();
            let row = item_dbc.and_then(|m| entry.and_then(|e| m.get(&e)));
            let (class, subclass) =
                row.map_or((0, 0), |r| (u32::from(r.class), u32::from(r.subclass)));
            let petition = entry
                .and_then(|e| items.template_cached(e))
                .is_some_and(|t| t.flags & benilla_protocol::messages::ITEM_FLAG_PETITION != 0);
            let (enchant, duration) = if petition {
                (0, 0)
            } else {
                (
                    fields
                        .item_enchant(TEMP_ENCHANT_SLOT)
                        .map_or(0, |id| id as u32),
                    fields.item_enchant_duration(TEMP_ENCHANT_SLOT) as i32,
                )
            };
            Some(PickHand {
                guid,
                class,
                subclass,
                enchant,
                duration,
            })
        };
        EquippedHands {
            main: hand(15),
            off: hand(16),
            slot15: store.0.player_inv_slot(15).filter(|&g| g != 0),
        }
    })
}

/// The equipped-item pick (`0x80c990`-`0x80cadc`): for each effect 54 in order, slots 15 and 16 are filtered by the spell's class and subclass mask and one hand is chosen; after all three effects slot 15's raw guid is the fallback (`0x80cae2`-`0x80cb40`).
pub(crate) fn pick_equipped_item(def: &SpellDisplay, hands: &EquippedHands) -> EquippedPick {
    let keeps = |hand: PickHand| {
        // 0x80c9c3 mask 0 drops neither hand; otherwise the class and subclass bit must match.
        def.equipped_item_subclass_mask == 0
            || (def.equipped_item_class as u32 == hand.class
                && def.equipped_item_subclass_mask & 1u32.wrapping_shl(hand.subclass) != 0)
    };
    for i in 0..3 {
        // 0x80c993 only an effect 54 slot is walked.
        if def.effects[i] != SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY {
            continue;
        }
        let main = hands.main.filter(|h| keeps(*h));
        let off = hands.off.filter(|h| keeps(*h));
        let chosen = match (main, off) {
            // 0x80ca18/0x80ca97 both hands absent: next effect.
            (None, None) => None,
            // 0x80ca48 off absent: main, whatever its enchant.
            (Some(m), None) => Some(m),
            // 0x80ca97 main absent, off present: off, whatever its enchant.
            (None, Some(o)) => Some(o),
            (Some(m), Some(o)) => {
                if m.enchant == 0 {
                    // 0x80ca4c main bare: main.
                    Some(m)
                } else if o.enchant == 0 {
                    // 0x80ca54 off bare: off.
                    Some(o)
                } else {
                    let misc = def.effect_misc_value[i] as u32;
                    if m.enchant == misc {
                        // 0x80ca5d main carries this enchant.
                        if o.enchant == misc {
                            // 0x80ca65-0x80ca87 both carry it: main unless its duration is greater (signed).
                            if m.duration > o.duration {
                                Some(o)
                            } else {
                                Some(m)
                            }
                        } else {
                            // 0x80ca63 only main carries it.
                            Some(m)
                        }
                    } else if o.enchant == misc {
                        // 0x80ca91 only off carries it.
                        Some(o)
                    } else {
                        // 0x80ca93 neither carries it: next effect.
                        None
                    }
                }
            }
        };
        // 0x80ca9b a chosen hand ends the walk; the popup is asked of it in the send.
        if let Some(hand) = chosen {
            return EquippedPick::Picked(hand.guid);
        }
    }
    // 0x80cae2-0x80cb40 no pick: slot 15's raw guid, else no item for the caller's refusal.
    match hands.slot15 {
        Some(guid) => EquippedPick::Fallback(guid),
        None => EquippedPick::Empty,
    }
}

/// What the binder's gates and relation checks read: the selected unit's store and the player's.
#[derive(Clone, Copy)]
pub(crate) struct TargetRelations<'a> {
    pub(crate) target_store: Option<&'a ObjectStore>,
    /// The target's charmer, creator or summoner store, for the group predicates' controller.
    pub(crate) target_owner_store: Option<&'a ObjectStore>,
    pub(crate) self_store: Option<&'a ObjectStore>,
    pub(crate) factions: Option<&'a Factions>,
    pub(crate) reputations: &'a Reputations,
    /// The creature-type gate's inputs, for the candidate and for the player alike.
    pub(crate) types: CreatureTypeSources<'a>,
    /// The party and raid predicates' inputs.
    pub(crate) group: GroupInputs<'a>,
}

/// A unit's owner as the controller resolve reads it, its charmer else its creator: that object's
/// descriptor, if it has streamed.
pub(super) fn owner_store<'a>(
    store: Option<&ObjectStore>,
    index: Option<&GuidIndex>,
    stores: &'a Query<&ObjectStore>,
) -> Option<&'a ObjectStore> {
    let owner = store?.0.unit_owner(OwnerFallback::CreatedBy)?;
    stores.get(*index?.0.get(&owner)?).ok()
}

impl TargetRelations<'_> {
    /// The assist check (`0x7293d0`) toward the candidate, which the caster always is for himself.
    /// The binder's assist arm and the world pick's relation leg both ask it.
    pub(super) fn assistable(&self, is_self: bool) -> bool {
        is_self
            || can_assist(
                self.target_store,
                self.factions,
                self.reputations,
                &self.group,
                self.self_store,
                self.types.names,
            )
    }

    /// The attack check toward the candidate, never the caster. The binder's enemy arm and the
    /// world pick's relation leg both ask it.
    pub(super) fn attackable(&self, is_self: bool) -> bool {
        !is_self
            && can_attack(
                self.target_store,
                self.factions,
                self.reputations,
                &self.group,
                self.self_store,
            )
    }
}

/// The targeting inputs [`super::send_spell_cast`] resolves with, built by both cast callers.
pub(crate) struct CastContext<'a> {
    pub(crate) selection_guid: Option<u64>,
    /// The locked target as the selection stood before an aim replaced it (`[0xbd07b0]`).
    pub(crate) locked_guid: Option<u64>,
    pub(crate) self_guid: Option<u64>,
    pub(crate) auto_self_cast: bool,
    pub(crate) rel: TargetRelations<'a>,
    /// The local range gate's inputs (the range check).
    pub(crate) range: RangeInputs,
    /// The caster's movement flags (the client's `[unit+0x7cc]`), read by the requirement
    /// validator's moving gate.
    pub(crate) self_move_flags: MoveFlags,
    /// The caster's swim status, which the water refusal reads (`[unit+0xa30] & 0x200000`,
    /// `0x739f7d`): ours [`crate::player::Player::swim_status`]; a pet's, whose bit we do not
    /// keep, its movement word's SWIMMING.
    pub(crate) self_swimming: bool,
    /// The auto-dismount check's verdict (`0x71b0c0`): a mounted cast dismounts instead of
    /// refusing.
    pub(crate) auto_dismount: bool,
    /// The caster's stand state (`0x739ec3`), our own the client copy ([`AutoChecks::stand_state`]).
    pub(crate) stand_state: u8,
    /// The auto-stand check (`0x71b090`).
    pub(crate) auto_stand: bool,
    /// The auto-unshift check (`0x71b130`).
    pub(crate) auto_unshift: bool,
    /// The caster's aura table: the toggle-cancel scans and the crowd-control exemption read it.
    pub(crate) self_auras: Option<&'a UnitAuras>,
    /// The aura-262 waiver's table (`0x72aaf0`): the last known unit up the caster's `UNIT_FIELD_CREATEDBY` chain.
    pub(crate) self_owner_auras: Option<&'a UnitAuras>,
    /// The cast's unit candidate's aura table, the target aura-spell legs' read.
    pub(crate) target_auras: Option<&'a UnitAuras>,
    /// The current map's difficulty, at which the aura-spell legs read their spells (`0x802850`).
    pub(crate) difficulty: Option<u32>,
    /// The caster's combo points on the cast's target, the finisher gate's read
    /// (`GetComboPoints(target)`, the player's at `0x80d518`, the pet's at `0x80d54e`).
    pub(crate) combo_points: u8,
}

/// Positions and the two units for the pre-send range refusal: the client's cast runs the
/// unit-target check and the range check before the commit, so an out-of-range press refuses
/// locally and none of the commit tail runs.
#[derive(Clone, Copy)]
pub(crate) struct RangeInputs {
    pub(crate) self_pos: Option<Vec3>,
    pub(crate) target_pos: Option<Vec3>,
    /// The caster's combat reach and motion.
    pub(crate) caster: benilla_formats::RangeUnit,
    /// The bound unit, which the range lookup reads for the ranged pad and the moving bonus.
    pub(crate) target: Option<benilla_formats::RangeUnit>,
}

impl RangeInputs {
    /// The one range compare: the squared 3D distance against the range lookup's bounds, "Out of
    /// range." (0x59) past max², "Target too close" (0x76) inside a nonzero min². The pre-send gate
    /// (the range check) and the targeting cursor's unit leg both ask it. No row or no position
    /// passes; the server judges.
    pub(crate) fn refusal(
        &self,
        def: &SpellDisplay,
        row: Option<&benilla_formats::SpellRange>,
        mods: &super::SpellModifiers,
    ) -> Option<u8> {
        let dist_sq = self
            .self_pos
            .zip(self.target_pos)
            .map(|(a, b)| a.distance_squared(b));
        super::validator::cast_range_refusal(def, row, self.caster, self.target, dist_sq, mods)
    }
}

impl Default for RangeInputs {
    fn default() -> Self {
        Self {
            self_pos: None,
            target_pos: None,
            caster: benilla_formats::RangeUnit::still(super::DEFAULT_REACH),
            target: None,
        }
    }
}

/// Everything a cast-sending system needs to build a [`CastContext`].
#[derive(SystemParam)]
pub(crate) struct CastTargeting<'w, 's> {
    /// Read beside the press appliers' own write of it, at each call.
    selection: Option<Res<'w, Selection>>,
    pub(crate) self_store: Query<'w, 's, &'static ObjectStore, With<SelfPlayer>>,
    pub(crate) self_auras: Query<'w, 's, &'static UnitAuras, With<SelfPlayer>>,
    /// Any caster's auras, for a cast as the pet.
    unit_auras: Query<'w, 's, &'static UnitAuras>,
    stores: Query<'w, 's, &'static ObjectStore>,
    index: Option<Res<'w, GuidIndex>>,
    self_guid: Res<'w, SelfGuid>,
    auto_self_cast: Res<'w, AutoSelfCast>,
    factions: Option<Res<'w, Factions>>,
    reputations: Res<'w, Reputations>,
    /// The party slots and raid roster as the frame began; a harness without them has no group.
    roster: Option<Res<'w, GroupRoster>>,
    /// The creature-type gate's template cache and form table; a harness without them resolves
    /// no type.
    names: Option<Res<'w, NameCache>>,
    spells: Option<Res<'w, crate::windows::action::Spells>>,
    self_transform: Query<'w, 's, &'static Transform, With<SelfPlayer>>,
    transforms: Query<'w, 's, &'static Transform>,
    /// `Option`: the body exists only in world, and the cast-result handler must fetch this param
    /// anywhere. With no body the moving gate passes and the server decides.
    player: Option<Res<'w, crate::player::Player>>,
    auto: AutoChecks<'w>,
    /// The caster's and the selection's reach and motion, for the range gate.
    range_units: super::RangeUnits<'w, 's>,
    /// The player's and the pet's combo banks; a harness without them holds none.
    combo: Option<Res<'w, super::ComboPoints>>,
    difficulty: crate::windows::party::SpellDifficulty<'w>,
}

impl CastTargeting<'_, '_> {
    /// The selection as it stands now: `(entity, guid)`.
    pub(crate) fn selected(&self) -> (Option<Entity>, Option<u64>) {
        self.selection
            .as_deref()
            .map_or((None, None), |s| (s.target, s.guid))
    }

    /// The selection as it stands now, for a token's resolve.
    pub(crate) fn selection(&self) -> Selection {
        self.selection.as_deref().cloned().unwrap_or_default()
    }

    /// This frame's [`CastContext`].
    pub(crate) fn context(&self) -> CastContext<'_> {
        let (selected, selection_guid) = self.selected();
        let target_store = selected.and_then(|e| self.stores.get(e).ok());
        let owner_store = |store| owner_store(store, self.index.as_deref(), &self.stores);
        let self_store = self.self_store.iter().next();
        CastContext {
            selection_guid,
            locked_guid: selection_guid,
            self_guid: self.self_guid.0,
            auto_self_cast: self.auto_self_cast.0,
            rel: TargetRelations {
                target_store,
                target_owner_store: owner_store(target_store),
                self_store,
                factions: self.factions.as_deref(),
                reputations: &self.reputations,
                types: CreatureTypeSources {
                    names: self.names.as_deref(),
                    forms: self.spells.as_deref().map(|s| &s.forms),
                },
                group: GroupInputs {
                    self_guid: self.self_guid.0,
                    target_guid: selection_guid,
                    self_owner_store: owner_store(self_store),
                    roster: self.roster.as_deref(),
                },
            },
            range: RangeInputs {
                self_pos: self.self_transform.iter().next().map(|t| t.translation),
                target_pos: selected
                    .and_then(|e| self.transforms.get(e).ok())
                    .map(|t| t.translation),
                caster: self.range_units.caster(),
                target: selected.and_then(|e| self.range_units.unit(e)),
            },
            self_move_flags: self
                .player
                .as_deref()
                .map_or(MoveFlags::empty(), |p| p.move_flags()),
            self_swimming: self.player.as_deref().is_some_and(|p| p.swim_status),
            auto_dismount: self
                .auto
                .dismount(self_store.map_or(0, |s| s.0.unit_flags())),
            stand_state: self_store.map_or(0, |s| self.auto.stand_state(s)),
            auto_stand: self.auto.stand(),
            auto_unshift: self_store.is_some_and(|s| {
                let form = u32::from(s.0.unit_shapeshift_form());
                let row = self.spells.as_deref().and_then(|t| t.forms.get(&form));
                self.auto.unshift(s, row.map_or(0, |f| f.flags))
            }),
            self_auras: self.self_auras.iter().next(),
            self_owner_auras: self
                .creator_auras(self_store.map(|store| (store, self.self_auras.iter().next()))),
            target_auras: selected.and_then(|e| self.unit_auras.get(e).ok()),
            difficulty: self.difficulty.index(),
            combo_points: self.combo_on(false, 0),
        }
    }

    /// `0x72aaf0`'s creator walk from `start` (`UNIT_FIELD_CREATEDBY`), the last known unit's aura table.
    fn creator_auras<'a>(
        &'a self,
        start: Option<(&'a ObjectStore, Option<&'a UnitAuras>)>,
    ) -> Option<&'a UnitAuras> {
        let start = start?;
        let unit = |guid: u64| -> Option<(&'a ObjectStore, Option<&'a UnitAuras>)> {
            let e = *self.index.as_deref()?.0.get(&guid)?;
            let store = self.stores.get(e).ok()?;
            store
                .0
                .is_unit()
                .then(|| (store, self.unit_auras.get(e).ok()))
        };
        crate::spell::aura_waiver::created_by_owner(start, unit).1
    }

    /// `GetComboPoints(target)` on the player's bank or the pet's (`0x513920`, `0x5d3520`), a 0
    /// target reading the selection.
    fn combo_on(&self, pet: bool, target: u64) -> u8 {
        self.combo.as_deref().map_or(0, |c| {
            let bank = if pet { c.pet } else { c.player };
            bank.on(target, self.selected().1.unwrap_or(0))
        })
    }

    /// This frame's [`CastContext`] aimed where a cast verb's target argument points: the guid
    /// pair `UseAction`, `CastSpell`, `CastSpellByName` and `CastSpellByID` hand the cast entry
    /// `0x80da40` replaces the selection as the bind candidate, with its store, position and reach.
    /// A token naming nobody carries its sentinel guid (`0x60b00c`), which no object answers; 0 is no aimed unit.
    pub(crate) fn context_at(&self, aim: Aim) -> CastContext<'_> {
        let mut ctx = self.context();
        let Aim::Unit(guid) = aim else {
            return ctx;
        };
        let aimed = (guid != 0).then_some(guid);
        let entity = aimed.and_then(|g| self.index.as_deref()?.0.get(&g).copied());
        let store = entity.and_then(|e| self.stores.get(e).ok());
        ctx.selection_guid = aimed;
        ctx.rel.target_store = store;
        ctx.rel.target_owner_store = owner_store(store, self.index.as_deref(), &self.stores);
        ctx.rel.group.target_guid = aimed;
        // A token naming nobody hands the cast a guid no unit banks points on.
        ctx.combo_points = aimed.map_or(0, |g| self.combo_on(false, g));
        ctx.range.target_pos = entity
            .and_then(|e| self.transforms.get(e).ok())
            .map(|t| t.translation);
        ctx.range.target = entity.and_then(|e| self.range_units.unit(e));
        ctx.target_auras = entity.and_then(|e| self.unit_auras.get(e).ok());
        ctx
    }

    /// The [`CastContext`] of a cast with the pet as caster (the spell-cast entry `0x80cce0` called
    /// with the pet), aimed at `target` or else the selection: the caster's store, position, reach
    /// and auras are the pet's, and it has no own movement flags. With
    /// `owner_casts` (`AttributesEx6 & 0x40000`, `0x80cd3e`) the owner, the player, is the unit the
    /// ladder reads.
    pub(crate) fn pet_context(
        &self,
        pet_guid: u64,
        target: Option<u64>,
        owner_casts: bool,
    ) -> CastContext<'_> {
        let mut ctx = match target {
            Some(guid) => self.context_at(Aim::Unit(guid)),
            None => self.context(),
        };
        if owner_casts {
            return ctx;
        }
        let entity = self
            .index
            .as_deref()
            .and_then(|i| i.0.get(&pet_guid).copied());
        let store = entity.and_then(|e| self.stores.get(e).ok());
        ctx.self_guid = Some(pet_guid);
        ctx.rel.self_store = store;
        ctx.rel.group.self_guid = Some(pet_guid);
        ctx.rel.group.self_owner_store = owner_store(store, self.index.as_deref(), &self.stores);
        ctx.range.self_pos = entity
            .and_then(|e| self.transforms.get(e).ok())
            .map(|t| t.translation);
        if let Some(unit) = entity.and_then(|e| self.range_units.unit(e)) {
            ctx.range.caster = unit;
        }
        ctx.self_move_flags = entity
            .and_then(|e| self.range_units.move_flags(e))
            .unwrap_or(MoveFlags::empty());
        ctx.self_swimming = ctx
            .self_move_flags
            .intersects(crate::units::creature_anim::move_flags::SWIMMING);
        // The auto checks answer for the active player alone (`0x71b090`, `0x71b0c0`, `0x71b130`).
        ctx.stand_state = store.map_or(0, |s| s.0.unit_stand_state());
        ctx.auto_dismount = false;
        ctx.auto_stand = false;
        ctx.auto_unshift = false;
        ctx.self_auras = entity.and_then(|e| self.unit_auras.get(e).ok());
        ctx.self_owner_auras = self.creator_auras(store.map(|store| (store, ctx.self_auras)));
        ctx.combo_points = self.combo_on(true, target.unwrap_or(0));
        ctx
    }

    /// Resolve a cast verb's target where its call takes effect, after the calls before it committed: the selection, the active player, or the unit a token names (`GUID_NOBODY` for nobody); `None` when the token resolver refuses it (`0x60b021`), where the verb casts nothing.
    pub(crate) fn aim(
        &self,
        tokens: &crate::windows::unit::UnitTokens,
        at: &CastAt,
        vm: crate::windows::unit::VmUnits<'_>,
    ) -> Option<Aim> {
        Some(match at {
            CastAt::Selection => Aim::Selection,
            CastAt::Player => Aim::Unit(self.self_guid.0.unwrap_or(0)),
            CastAt::Unit(token) => {
                let guid = if token.is_empty() {
                    0
                } else {
                    match tokens.token_guid_or_unknown(token, &self.selection(), vm) {
                        Ok(Some(guid)) => guid,
                        Ok(None) if token.eq_ignore_ascii_case("none") => GUID_NONE,
                        Ok(None) => GUID_NOBODY,
                        Err(()) => return None,
                    }
                };
                Aim::Unit(guid)
            }
            CastAt::Guid(guid) => Aim::Unit(*guid),
        })
    }
}

/// Where a cast is aimed once its target argument is resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Aim {
    /// The selection as it stands.
    Selection,
    /// An explicit guid, 0 for none; a token naming nobody is `GUID_NOBODY` (`0x60b00c`) and `none` is `GUID_NONE`.
    Unit(u64),
}

impl Aim {
    /// The cast attempt's guid argument, which the attack pick tries before the selection.
    pub(crate) fn passed(self) -> Option<u64> {
        match self {
            Aim::Selection => None,
            Aim::Unit(guid) => (guid != 0).then_some(guid),
        }
    }
}

/// The `autoSelfCast` CVar, on by default as 12340 registers it (`0x51dbee`, default `"1"`).
#[derive(bevy::prelude::Resource)]
pub(crate) struct AutoSelfCast(pub(crate) bool);

impl Default for AutoSelfCast {
    fn default() -> Self {
        Self(true)
    }
}

/// `autoDismount` and `autoDismountFlying` (`0x51da52`, "1"; `0x51da77`, "0"), the two CVars the
/// auto-dismount check (`0x71b0c0`) reads.
#[derive(bevy::prelude::Resource, Clone, Copy)]
pub(crate) struct AutoDismount {
    pub(crate) ground: bool,
    pub(crate) flying: bool,
}

impl Default for AutoDismount {
    fn default() -> Self {
        Self {
            ground: true,
            flying: false,
        }
    }
}

/// `autoStand` (`[0xbd08f8]`) and `autoUnshift` (`[0xbd0904]`), both registered "1".
#[derive(bevy::prelude::Resource, Clone, Copy)]
pub(crate) struct AutoPosture {
    pub(crate) stand: bool,
    pub(crate) unshift: bool,
}

impl Default for AutoPosture {
    fn default() -> Self {
        Self {
            stand: true,
            unshift: true,
        }
    }
}

/// The active player's auto-stand and auto-unshift checks, for whoever asks them.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct AutoChecks<'w> {
    player: Option<Res<'w, crate::player::Player>>,
    dismount: Option<Res<'w, AutoDismount>>,
    posture: Option<Res<'w, AutoPosture>>,
    self_cast: Option<Res<'w, AutoSelfCast>>,
}

impl AutoChecks<'_> {
    /// `autoSelfCast`, on when the CVar has not loaded.
    pub(crate) fn self_cast(&self) -> bool {
        self.self_cast.as_deref().is_none_or(|a| a.0)
    }

    /// The auto-stand check (`0x71b090`).
    pub(crate) fn stand(&self) -> bool {
        self.posture.as_deref().copied().unwrap_or_default().stand
    }

    /// Our stand state as the client keeps it (`0x6d64e0`, `[player+0x1920]`): set as it is sent,
    /// ahead of the server's echo in `own`.
    pub(crate) fn stand_state(&self, own: &ObjectStore) -> u8 {
        let echoed = own.0.unit_stand_state();
        self.player
            .as_deref()
            .map_or(echoed, |p| p.committed_stand_state(echoed))
    }

    /// Our mover's movement flags (`+0x44`), empty without the player resource.
    pub(crate) fn move_flags(&self) -> MoveFlags {
        self.player
            .as_deref()
            .map_or(MoveFlags::empty(), |p| p.move_flags())
    }

    /// The auto-dismount check (`0x71b0c0`) for our unit, carrying `unit_flags`.
    pub(crate) fn dismount(&self, unit_flags: u32) -> bool {
        let cvars = self.dismount.as_deref().copied().unwrap_or_default();
        super::validator::can_auto_dismount(
            unit_flags,
            self.player
                .as_deref()
                .map_or(MoveFlags::empty(), |p| p.move_flags()),
            cvars.ground,
            cvars.flying,
        )
    }

    /// The auto-unshift check (`0x71b130`) for `own`, in a form whose row carries `form_flags`.
    pub(crate) fn unshift(&self, own: &ObjectStore, form_flags: u32) -> bool {
        super::validator::can_auto_unshift(
            own.0.unit_flags(),
            self.player
                .as_deref()
                .map_or(MoveFlags::empty(), |p| p.move_flags()),
            self.posture.as_deref().copied().unwrap_or_default().unshift,
            self.dismount.as_deref().copied().unwrap_or_default().flying,
            form_flags,
        )
    }
}

/// `secureAbilityToggle` (`[0xbd097c]`, default "1"): a toggle re-pressed within 1.5 s of its
/// cast keeps its aura (`0x80da80`).
#[derive(bevy::prelude::Resource)]
pub(crate) struct SecureAbilityToggle(pub(crate) bool);

impl Default for SecureAbilityToggle {
    fn default() -> Self {
        Self(true)
    }
}

/// `autoSelfCast`'s, `autoDismount`'s, `autoDismountFlying`'s, `autoStand`'s, `autoUnshift`'s and
/// `secureAbilityToggle`'s change callbacks: flags.
pub(crate) fn on_cvar(
    ev: On<crate::host::cvars::CvarChanged>,
    mut auto: ResMut<AutoSelfCast>,
    mut dismount: ResMut<AutoDismount>,
    mut posture: ResMut<AutoPosture>,
    mut secure: ResMut<SecureAbilityToggle>,
) {
    if ev.is("autoSelfCast") {
        auto.0 = ev.flag();
    } else if ev.is("autoDismount") {
        dismount.ground = ev.flag();
    } else if ev.is("autoDismountFlying") {
        dismount.flying = ev.flag();
    } else if ev.is("autoStand") {
        posture.stand = ev.flag();
    } else if ev.is("autoUnshift") {
        posture.unshift = ev.flag();
    } else if ev.is("secureAbilityToggle") {
        secure.0 = ev.flag();
    }
}

/// The flag word: `Targets`, then one arm keyed on `EffectImplicitTargetA[0]`; every implicit
/// target not matched below leaves the word as it is.
pub(crate) fn cast_target_mask(def: &SpellDisplay) -> u32 {
    let mut word = def.targets;
    match def.implicit_target_a1 {
        1 => word &= !TF_EXPLICIT_GATE,
        5 => word &= !TF_CORPSE_ALLY,
        6 | 53 => word |= TF_UNIT_ENEMY,
        // 16 (ground target) sets a cursor-mode flag, not a word bit; [`resolve_cast_target`]
        // tests it.
        21 | 45 => word |= TF_UNIT_ASSIST,
        23 => word |= 0x0800,
        25 | 63 => word |= TF_UNIT,
        26 => word |= 0x4000,
        35 => word |= TF_UNIT_PARTY,
        57 | 61 => word |= TF_UNIT_RAID,
        // A trajectory destination whose missile flies its aim needs no location: the aim is it.
        89 if def.flies_aim => word &= !0x40,
        _ => {}
    }
    word
}

/// The target bind's unit branch past the gates: clear every flag-word bit the candidate satisfies.
///
/// The assist bit asks the assist check: selectable, friendly or better, and an NPC's owner (or the
/// NPC itself) PvP-enabled. This keeps friendly ambient NPCs and critters unbindable. The enemy bit
/// asks the attack check. The party bit needs the party test and then the assist check: the player,
/// a member of his party, or a unit that answers to one. The raid bit needs the raid test and the
/// assist check: the same, with the raid roster counting as well as the party slots. The corpse
/// check is assistable with health 0 here.
fn clear_satisfied_bits(word: u32, is_self: bool, rel: &TargetRelations) -> u32 {
    let mut word = word;
    let assist = rel.assistable(is_self);
    let dead = rel.target_store.is_some_and(|s| !unit_alive(&s.0));
    if word & TF_UNIT_PARTY != 0 && assist && rel.in_party(is_self) {
        word &= !TF_UNIT_PARTY;
    }
    if word & TF_UNIT_RAID != 0 && assist && rel.in_group(is_self) {
        word &= !TF_UNIT_RAID;
    }
    if word & TF_UNIT_ASSIST != 0 && assist {
        word &= !TF_UNIT_ASSIST;
    }
    if word & TF_UNIT_ENEMY != 0 && rel.attackable(is_self) {
        word &= !TF_UNIT_ENEMY;
    }
    // Bit 1 has no relation check: any unit binds. A dead unit's bind clears bit 10; the gate
    // refuses a living unit under that word before it gets here.
    if word & TF_UNIT != 0 {
        word &= !TF_UNIT;
    }
    if word & TF_EXPLICIT_GATE != 0 && dead {
        word &= !TF_EXPLICIT_GATE;
    }
    if word & TF_CORPSE_ALLY != 0 && assist && dead {
        word &= !TF_CORPSE_ALLY;
    }
    if word & TF_CORPSE_ENEMY != 0 && !is_self && dead {
        word &= !TF_CORPSE_ENEMY;
    }
    word
}

/// Whether the unit arm's relation checks clear the whole standing word for this unit.
fn unit_word_binds(word: u32, is_self: bool, rel: &TargetRelations) -> bool {
    word & UNIT_BITS != 0 && clear_satisfied_bits(word, is_self, rel) == 0
}

/// Whether the target bind's unit branch binds this unit under the standing word: the gates
/// ([`bind_gates`]), then the relation checks. The initial selection, the `autoSelfCast` fallback,
/// a world click, `SpellTargetUnit` and the hover verdict all ask this one predicate. An unknown
/// spell has no row to gate on and leaves the relation checks alone.
pub(super) fn unit_binds(
    def: Option<&SpellDisplay>,
    word: u32,
    is_self: bool,
    rel: &TargetRelations,
) -> bool {
    def.is_none_or(|def| bind_gates(def, word, is_self, rel)) && unit_word_binds(word, is_self, rel)
}

/// The wire target for casting `def`. An unknown spell sends the selection as is, or no target
/// without one, and the server validates.
pub(crate) fn resolve_cast_target(
    def: Option<&SpellDisplay>,
    cand: &CastCandidates,
    auto_self_cast: bool,
    rel: &TargetRelations,
) -> CastWireTarget {
    let Some(def) = def else {
        return match cand.selection {
            Some(GUID_NOBODY) => CastWireTarget::Refused(ERR_NO_TARGET),
            Some(guid) if guid != GUID_NONE => CastWireTarget::Unit(guid),
            _ => CastWireTarget::SelfImplicit,
        };
    };
    let word = cast_target_mask(def);
    if word == 0 {
        return CastWireTarget::SelfImplicit;
    }
    // `0x80d73a`-`0x80d743`: guid `0xffffffff_fffffffe` (a token naming nobody) refuses 0xb before any other leg, whatever is locked.
    if cand.selection == Some(GUID_NOBODY) {
        return CastWireTarget::Refused(ERR_NO_TARGET);
    }
    // Implicit target 16 enters the cursor before any candidate bind, but after the word-0 commit
    // above.
    if def.implicit_target_a1 == 16 {
        // The reference flags this outside the word; the click seams read only the word, so the
        // DEST bit carries it (shipped arm-16 rows already have it in `Targets`).
        return CastWireTarget::Targeting(word | TF_DEST_LOCATION);
    }
    // A cast at `none` binds nothing (`0x80c93c`-`0x80c943`): an empty slot 15 still refuses (`0x80d771`-`0x80d7a4`), then the cursor (`0x80d7af`).
    if cand.selection == Some(GUID_NONE) {
        let slot15 = cand.hands.and_then(|hands| hands.slot15);
        if def.targets_equipped_item() && slot15.is_none() {
            return CastWireTarget::Refused(ERR_MAINHAND_EMPTY);
        }
        return CastWireTarget::Targeting(word);
    }
    // `Attributes & 0x200` takes a worn hand; before the cursor defer below, as an item candidate clears bit 4.
    if def.targets_equipped_item() {
        let (item, picked) = match cand.hands {
            Some(hands) => match pick_equipped_item(def, &hands) {
                EquippedPick::Picked(guid) => (Some(guid), true),
                // No object for slot 15 binds nothing (`0x80cb54`-`0x80cb74`), and the tail raises the item cursor (`0x80d78b`-`0x80d7a6`).
                EquippedPick::Fallback(guid) if !hands.streamed(guid) => {
                    return CastWireTarget::Targeting(word)
                }
                EquippedPick::Fallback(guid) => (Some(guid), false),
                EquippedPick::Empty => (None, false),
            },
            None => (None, false),
        };
        // Empty slot 15: the refusal, never the cursor (`0x80d771`-`0x80d7a2`).
        let Some(item) = item else {
            return CastWireTarget::Refused(ERR_MAINHAND_EMPTY);
        };
        // The target bind's item arm clears bits 4 and 14 and the cleared word commits at once.
        if word & ITEM_ARM_BITS != 0 && word & !ITEM_ARM_BITS == 0 {
            return CastWireTarget::Item { guid: item, picked };
        }
        // A bit the item arm cannot clear waits at the cursor; no shipped effect-54 row has one beside `0x10`.
    }
    // A non-unit bit enters the cursor with the whole word. The reference only reaches the cursor
    // after the unit walk fails, so deferring first matches it only because no unit candidate
    // clears these bits; a location word with a unit bit beside it (0x42, NPC-cast spell 28218)
    // binds the unit first in the reference, so it refuses here instead.
    if word & !UNIT_BITS != 0 {
        if word & LOCATION_BITS != 0 && word & UNIT_BITS == 0
            || word & (TF_ITEM | TF_LOCKED | TF_GAMEOBJECT | TF_GLYPH_SLOT) != 0
        {
            return CastWireTarget::Targeting(word);
        }
        return CastWireTarget::Refused(ERR_INVALID_TARGET);
    }
    // The target bind's corpse arm (`0x80c1e5`-`0x80c27f`): a corpse candidate binds its corpse bit
    // and guid from the corpse's facts, never the unit arm's health and reaction reads.
    let corpse_candidate = rel.target_store.is_some_and(|s| s.0.is_corpse());
    if let (Some(guid), Some(store)) =
        (cand.selection, rel.target_store.filter(|s| s.0.is_corpse()))
    {
        let facts = crate::spell::targeting::CorpseFacts::of(store, rel.factions, rel.self_store);
        if let Some(bit) = crate::spell::targeting::bind_arm(word, facts) {
            if word & !bit.target_flag() == 0 {
                return CastWireTarget::Corpse(guid, bit);
            }
        }
    }
    // The selection. A unit the gates or the relation checks refuse binds nothing, so the fallback
    // below gets its turn. A corpse candidate never takes the unit arm or its autoSelfCast fallback.
    if let Some(guid) = cand.selection.filter(|_| !corpse_candidate) {
        let is_self = cand.caster == Some(guid);
        if unit_binds(Some(def), word, is_self, rel) {
            return CastWireTarget::Unit(guid);
        }
    }
    // The fallback: the active player, behind autoSelfCast, through the same gates.
    if auto_self_cast && !corpse_candidate {
        if let Some(guid) = cand.caster {
            let self_rel = TargetRelations {
                target_store: rel.self_store,
                target_owner_store: None,
                group: GroupInputs {
                    target_guid: Some(guid),
                    ..rel.group
                },
                ..*rel
            };
            if unit_binds(Some(def), word, true, &self_rel) {
                return CastWireTarget::Unit(guid);
            }
        }
    }
    // The enemy word's refusal (`0x80d7ca`-`0x80d7e3`) reads the locked target: 0xc with one, 0xb without.
    if word & TF_UNIT_ENEMY != 0 {
        // `0x80d7b7`-`0x80d7c8`: an implied-target spell whose word also carries a unit bit goes to the cursor.
        if def.attributes_ex5 & ATTR_EX5_IMPLIED_TARGET != 0 && word & IMPLIED_UNIT_BITS != 0 {
            return CastWireTarget::Targeting(word);
        }
        CastWireTarget::Refused(if cand.locked_target.is_some_and(|guid| guid != 0) {
            ERR_INVALID_TARGET
        } else {
            ERR_NO_TARGET
        })
    } else {
        CastWireTarget::Targeting(word)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Selection and caster candidates, with no equipped hands.
    fn cands(selection: Option<u64>, caster: Option<u64>) -> CastCandidates {
        CastCandidates {
            selection,
            locked_target: selection,
            caster,
            hands: None,
        }
    }

    fn spell(targets: u32, implicit: u32) -> SpellDisplay {
        SpellDisplay {
            targets,
            implicit_target_a1: implicit,
            ..Default::default()
        }
    }

    #[test]
    fn auto_self_cast_boots_at_the_reference_default() {
        assert!(
            AutoSelfCast::default().0,
            "autoSelfCast defaults to 12340's \"1\" (0x51dbee)"
        );
    }

    /// Implicit target 89 drops the location bit only for a missile that flies its aim.
    #[test]
    fn a_flown_trajectory_needs_no_location() {
        let mut d = spell(0x40, 89);
        assert_eq!(cast_target_mask(&d), 0x40);
        d.flies_aim = true;
        assert_eq!(cast_target_mask(&d), 0);
    }

    #[test]
    fn mask_follows_the_arm_map() {
        assert_eq!(cast_target_mask(&spell(0, 1)), 0, "Ice Armor: self");
        assert_eq!(
            cast_target_mask(&spell(0, 20)),
            0,
            "Battle Shout: no-op arm"
        );
        assert_eq!(cast_target_mask(&spell(0, 6)), TF_UNIT_ENEMY, "Fireball");
        assert_eq!(
            cast_target_mask(&spell(0, 21)),
            TF_UNIT_ASSIST,
            "Arcane Intellect"
        );
        assert_eq!(
            cast_target_mask(&spell(0x8000, 21)),
            TF_CORPSE_ALLY | TF_UNIT_ASSIST,
            "a Targets seed ORs with the switch"
        );
        assert_eq!(
            cast_target_mask(&spell(0x402, 0)),
            TF_UNIT | TF_EXPLICIT_GATE,
            "Skinning: seed only"
        );
    }

    /// Both stores are present because the attack check refuses outright when either side is
    /// missing.
    #[test]
    fn resolution_wire_shapes() {
        use benilla_protocol::ObjectFields;
        // `UNIT_FIELD_FLAGS` bit 3 (player-controlled) on us alone selects the attack check's mixed
        // arm; with no catalog the reaction resolves neutral, so the enemy bit clears. Both carry
        // `UNIT_FIELD_HEALTH` (22): a store with none reads dead to the gates.
        let me = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 1 << 3),
        ]));
        let it = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 0),
        ]));
        let rel = TargetRelations {
            target_store: Some(&it),
            target_owner_store: None,
            self_store: Some(&me),
            factions: None,
            reputations: &Reputations::default(),
            types: Default::default(),
            group: Default::default(),
        };
        let ice_armor = spell(0, 1);
        assert_eq!(
            resolve_cast_target(Some(&ice_armor), &cands(Some(42), Some(1)), true, &rel),
            CastWireTarget::SelfImplicit,
            "a self spell ignores the selection entirely"
        );
        let fireball = spell(0, 6);
        assert_eq!(
            resolve_cast_target(Some(&fireball), &cands(None, Some(1)), true, &rel),
            CastWireTarget::Refused(ERR_NO_TARGET),
            "enemy words retain the no-target refusal"
        );
        // Neutral (3) is attackable by the mixed arm's `< 4` and not assistable by `>= 4`.
        assert_eq!(
            resolve_cast_target(Some(&fireball), &cands(Some(42), Some(1)), true, &rel),
            CastWireTarget::Unit(42)
        );
        let intellect = spell(0, 21);
        assert!(
            !unit_word_binds(TF_UNIT_ASSIST, false, &rel),
            "the cursor's unit binder must reject the same neutral unit as the initial cast arm"
        );
        assert_eq!(
            resolve_cast_target(Some(&intellect), &cands(Some(42), Some(1)), true, &rel),
            CastWireTarget::Unit(1),
            "a friendly-required cast on a non-friend falls back to self"
        );
        assert_eq!(
            resolve_cast_target(Some(&intellect), &cands(Some(42), Some(1)), false, &rel),
            CastWireTarget::Targeting(TF_UNIT_ASSIST),
            "autoSelfCast off leaves the friendly word for the unit cursor"
        );
        assert_eq!(
            resolve_cast_target(Some(&intellect), &cands(None, Some(1)), true, &rel),
            CastWireTarget::Unit(1),
            "no selection at all still self-falls-back"
        );
        // A hostile-required cast never self-binds.
        assert_eq!(
            resolve_cast_target(Some(&fireball), &cands(None, Some(1)), false, &rel),
            CastWireTarget::Refused(ERR_NO_TARGET)
        );
        // Unknown spell: the selection passes through.
        assert_eq!(
            resolve_cast_target(None, &cands(Some(42), Some(1)), true, &rel),
            CastWireTarget::Unit(42)
        );
    }

    /// The enemy word's refusal (`0x80d7ca`-`0x80d7e3`) reads the locked target: 0xc with one, 0xb without.
    #[test]
    fn the_enemy_word_refusal_reads_the_locked_target() {
        use benilla_protocol::ObjectFields;
        let me = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 1 << 3),
        ]));
        // A dead unit the enemy word cannot bind.
        let dead = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 0),
        ]));
        let rel = TargetRelations {
            target_store: Some(&dead),
            target_owner_store: None,
            self_store: Some(&me),
            factions: None,
            reputations: &Reputations::default(),
            types: Default::default(),
            group: Default::default(),
        };
        let fireball = spell(0, 6);
        let aimed = |selection, locked_target| CastCandidates {
            selection,
            locked_target,
            caster: Some(1),
            hands: None,
        };
        // Aimed at a dead unit: no bind, and the locked target decides the error.
        assert_eq!(
            resolve_cast_target(Some(&fireball), &aimed(Some(42), Some(7)), false, &rel),
            CastWireTarget::Refused(ERR_INVALID_TARGET),
            "a locked target present: 0xc"
        );
        assert_eq!(
            resolve_cast_target(Some(&fireball), &aimed(Some(42), None), false, &rel),
            CastWireTarget::Refused(ERR_NO_TARGET),
            "no locked target: 0xb"
        );
        // Aimed at no unit (guid 0), a locked target: still the locked target's error.
        assert_eq!(
            resolve_cast_target(Some(&fireball), &aimed(None, Some(7)), false, &rel),
            CastWireTarget::Refused(ERR_INVALID_TARGET),
        );
        // A token naming nobody (`0x60b00c`, `0xffffffff_fffffffe`): 0xb whatever is locked (`0x80d73a`-`0x80d74b`).
        assert_eq!(
            resolve_cast_target(
                Some(&fireball),
                &aimed(Some(GUID_NOBODY), Some(7)),
                false,
                &rel
            ),
            CastWireTarget::Refused(ERR_NO_TARGET),
        );
        // `none` (`0x60afc9`, `0xffffffff_ffffffff`): the cursor, not the refusal (`0x80d7af`-`0x80d7b5`).
        assert_eq!(
            resolve_cast_target(
                Some(&fireball),
                &aimed(Some(GUID_NONE), Some(7)),
                false,
                &rel
            ),
            CastWireTarget::Targeting(TF_UNIT_ENEMY),
        );
        // The implied-target attribute with a unit bit beside the enemy bit goes to the cursor (`0x80d7b7`).
        let mut implied = spell(TF_UNIT_ASSIST, 6);
        implied.attributes_ex5 = ATTR_EX5_IMPLIED_TARGET;
        assert_eq!(
            resolve_cast_target(Some(&implied), &aimed(Some(42), Some(7)), false, &rel),
            CastWireTarget::Targeting(TF_UNIT_ASSIST | TF_UNIT_ENEMY),
            "the implied-target attribute with a unit bit raises the cursor"
        );
        // The shared codes the messages key on: 0xb is 0x09, 0xc is 0x0a.
        assert_eq!(
            (ERR_NO_TARGET, ERR_INVALID_TARGET),
            (
                benilla_protocol::messages::wotlk_cast_fail_shared(0x0b),
                benilla_protocol::messages::wotlk_cast_fail_shared(0x0c)
            ),
            "12340's wire reasons 0xb and 0xc map to the shared no-target and invalid-target codes"
        );
    }

    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn assist_word_requires_the_npc_pvp_flag_not_only_a_friendly_reaction() {
        use benilla_protocol::ObjectFields;

        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let factions = Factions::from_catalog(
            benilla_formats::load_faction_catalog(&mut chain).expect("FactionTemplate.dbc"),
        );
        // Faction templates 35 and 1 are a real friendly pair. Field 46 is UNIT_FIELD_FLAGS.
        let me = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 1),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x8),
        ]));
        let quiet = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 35),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 0),
        ]));
        let pvp = ObjectStore(ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE, 35),
            (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x1000),
        ]));
        let reputations = Reputations::default();
        let rel = |target| TargetRelations {
            target_store: Some(target),
            target_owner_store: None,
            self_store: Some(&me),
            factions: Some(&factions),
            reputations: &reputations,
            types: Default::default(),
            group: Default::default(),
        };

        assert!(
            !unit_word_binds(TF_UNIT_ASSIST, false, &rel(&quiet)),
            "a friendly ambient NPC is not assistable"
        );
        assert!(
            unit_word_binds(TF_UNIT_ASSIST, false, &rel(&pvp)),
            "the same friendly NPC becomes assistable with UNIT_FLAG_PVP"
        );
    }

    /// Flamestrike (implicit 16) defers even with a selection, Blizzard (implicit 28) by its bare
    /// DEST word; a word of 0 still commits first.
    #[test]
    fn ground_masks_enter_targeting_mode() {
        let flamestrike = spell(0x40, 16);
        assert_eq!(
            resolve_cast_target(
                Some(&flamestrike),
                &cands(Some(42), Some(1)),
                true,
                &rel_none()
            ),
            CastWireTarget::Targeting(TF_DEST_LOCATION)
        );
        let blizzard = spell(0x40, 28);
        assert_eq!(
            resolve_cast_target(Some(&blizzard), &cands(None, Some(1)), true, &rel_none()),
            CastWireTarget::Targeting(TF_DEST_LOCATION)
        );
        let self_commit_with_ground_arm = spell(0, 16);
        assert_eq!(
            resolve_cast_target(
                Some(&self_commit_with_ground_arm),
                &cands(None, Some(1)),
                true,
                &rel_none()
            ),
            CastWireTarget::SelfImplicit,
            "word==0 commits before the arm-16 defer — the reference's order"
        );
    }

    /// A bare SOURCE word raises the cursor like DEST (the reference tests `& 0x60`); spell 265,
    /// `Targets 0x20` with implicit 15, is the shipped case.
    #[test]
    fn the_source_location_word_enters_targeting_mode() {
        let area_death = spell(0x20, 15);
        assert_eq!(
            resolve_cast_target(
                Some(&area_death),
                &cands(Some(42), Some(1)),
                true,
                &rel_none()
            ),
            CastWireTarget::Targeting(TF_SOURCE_LOCATION)
        );
        assert_eq!(
            resolve_cast_target(Some(&area_death), &cands(None, Some(1)), true, &rel_none()),
            CastWireTarget::Targeting(TF_SOURCE_LOCATION),
            "and with nothing selected — autoSelfCast has no location to give either"
        );
        // Both bits, which the location bind takes over two clicks; no shipped row carries it.
        let both = spell(0x60, 0);
        assert_eq!(
            resolve_cast_target(Some(&both), &cands(None, Some(1)), true, &rel_none()),
            CastWireTarget::Targeting(LOCATION_BITS)
        );
    }

    /// STRING (bit 13) has no seam; `0x42` (spell 28218) would bind its unit first in the
    /// reference.
    #[test]
    fn non_unit_masks_refuse() {
        for targets in [0x2000u32, 0x42] {
            let s = spell(targets, 0);
            assert_eq!(
                resolve_cast_target(Some(&s), &cands(Some(42), Some(1)), true, &rel_none()),
                CastWireTarget::Refused(ERR_INVALID_TARGET),
                "Targets {targets:#x} must stay refused"
            );
        }
    }

    /// 100 of the 103 LOCKED rows carry implicit arm 23 (word `0x4800`) and one arm 25
    /// (`0x4002`): the seam tests are masks, so each raises the cursor with its whole word.
    #[test]
    fn the_seam_predicates_are_masks_and_the_word_travels() {
        for (targets, implicit) in [
            (0x10u32, 0),
            (0x4000, 0),
            (0x4000, 23),
            (0x4000, 25),
            (0x0, 23),
        ] {
            let s = spell(targets, implicit);
            let word = cast_target_mask(&s);
            assert_eq!(
                resolve_cast_target(Some(&s), &cands(Some(42), Some(1)), true, &rel_none()),
                CastWireTarget::Targeting(word),
                "Targets {targets:#x} + implicit arm {implicit} must raise the cursor with its word"
            );
            assert_eq!(
                resolve_cast_target(Some(&s), &cands(None, Some(1)), false, &rel_none()),
                CastWireTarget::Targeting(word),
                "no selection and no autoSelfCast change nothing — no unit clears these bits"
            );
        }
        // The shipped lock word carries both seams' bits.
        let opening = cast_target_mask(&spell(0x4000, 23));
        assert_eq!(opening & (TF_ITEM | TF_LOCKED), TF_LOCKED);
        assert_eq!(opening & (TF_GAMEOBJECT | TF_LOCKED), opening);
    }

    fn hand(guid: u64, enchant: u32, duration: i32) -> PickHand {
        PickHand {
            guid,
            class: 2,
            subclass: 0,
            enchant,
            duration,
        }
    }

    /// Rockbiter Weapon 8017 binds the picked hand whatever the selection, an empty slot 15 refuses, and without the attribute the item cursor comes up.
    #[test]
    fn the_imbue_attribute_binds_the_picked_hand_without_a_cursor() {
        let rockbiter = SpellDisplay {
            targets: 0x10,
            attributes: 0x0005_0200,
            effects: [benilla_formats::SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY, 0, 0],
            effect_misc_value: [42, 0, 0],
            ..Default::default()
        };
        assert!(rockbiter.targets_equipped_item());
        const WEAPON: u64 = 0xdead_beef;
        const OTHER: u64 = 0xfeed_face;
        let armed = CastCandidates {
            selection: Some(42),
            locked_target: Some(42),
            caster: Some(1),
            hands: Some(EquippedHands {
                main: Some(hand(WEAPON, 0, 0)),
                off: Some(hand(OTHER, 0, 0)),
                slot15: Some(WEAPON),
            }),
        };
        assert_eq!(
            resolve_cast_target(Some(&rockbiter), &armed, true, &rel_none()),
            CastWireTarget::Item {
                guid: WEAPON,
                picked: true,
            },
            "the imbue binds the hand the pick chose on the press"
        );
        assert_eq!(
            resolve_cast_target(
                Some(&rockbiter),
                &CastCandidates {
                    selection: None,
                    ..armed
                },
                false,
                &rel_none()
            ),
            CastWireTarget::Item {
                guid: WEAPON,
                picked: true,
            },
            "neither the selection nor autoSelfCast has anything to do with it"
        );
        // Both hands enchanted with another id: the loop yields nothing and slot 15 is the fallback.
        let both_other = CastCandidates {
            hands: Some(EquippedHands {
                main: Some(hand(WEAPON, 7, 100)),
                off: Some(hand(OTHER, 8, 100)),
                slot15: Some(WEAPON),
            }),
            ..armed
        };
        assert_eq!(
            resolve_cast_target(Some(&rockbiter), &both_other, true, &rel_none()),
            CastWireTarget::Item {
                guid: WEAPON,
                picked: false,
            },
            "the fallback is slot 15's raw guid, marked not picked"
        );
        // A slot-15 guid with no streamed object raises the item cursor (`0x80d78b`-`0x80d7a6`).
        let unseen_fallback = CastCandidates {
            hands: Some(EquippedHands {
                main: None,
                off: None,
                slot15: Some(WEAPON),
            }),
            ..armed
        };
        assert_eq!(
            resolve_cast_target(Some(&rockbiter), &unseen_fallback, true, &rel_none()),
            CastWireTarget::Targeting(0x10),
            "an unstreamed slot-15 fallback waits at the item cursor"
        );
        // Unarmed: the cast tail's second test of the bit refuses, skipping the cursor arm.
        assert_eq!(
            resolve_cast_target(
                Some(&rockbiter),
                &CastCandidates {
                    hands: Some(EquippedHands::default()),
                    ..cands(Some(42), Some(1))
                },
                true,
                &rel_none()
            ),
            CastWireTarget::Refused(ERR_MAINHAND_EMPTY),
            "no item in slot 15 — \"Your weapon hand is empty\", never the item cursor"
        );
        assert_eq!(
            resolve_cast_target(
                Some(&rockbiter),
                &cands(Some(42), Some(1)),
                true,
                &rel_none()
            ),
            CastWireTarget::Refused(ERR_MAINHAND_EMPTY),
            "a caster with no equipped-hand candidate refuses too"
        );
        // A stone, poison, oil or enchant: the same word without the attribute.
        let stone = SpellDisplay {
            targets: 0x10,
            attributes: 0x0004_0000,
            effects: [benilla_formats::SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY, 0, 0],
            ..Default::default()
        };
        assert!(!stone.targets_equipped_item());
        assert_eq!(
            resolve_cast_target(Some(&stone), &armed, true, &rel_none()),
            CastWireTarget::Targeting(TF_ITEM),
            "without the attribute the cursor comes up even with a weapon equipped"
        );
    }

    /// A cast at `none` binds nothing (`0x80c93c`), still refuses an empty main hand (`0x80d771`), then raises the cursor (`0x80d7af`); implicit 16 keeps its DEST bit.
    #[test]
    fn a_cast_at_none_binds_nothing_and_still_checks_the_main_hand() {
        let imbue = SpellDisplay {
            targets: 0x10,
            attributes: 0x0005_0200,
            effects: [benilla_formats::SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY, 0, 0],
            ..Default::default()
        };
        let at_none = |slot15: Option<u64>| CastCandidates {
            selection: Some(GUID_NONE),
            locked_target: Some(42),
            caster: Some(1),
            hands: Some(EquippedHands {
                main: None,
                off: None,
                slot15,
            }),
        };
        assert_eq!(
            resolve_cast_target(Some(&imbue), &at_none(None), false, &rel_none()),
            CastWireTarget::Refused(ERR_MAINHAND_EMPTY),
            "an empty main hand refuses 0x32 before the cursor"
        );
        assert_eq!(
            resolve_cast_target(
                Some(&imbue),
                &at_none(Some(0xdead_beef)),
                false,
                &rel_none()
            ),
            CastWireTarget::Targeting(TF_ITEM),
            "with a weapon equipped `none` binds nothing and raises the cursor"
        );
        let ground = spell(0x20, 16);
        assert_eq!(
            resolve_cast_target(Some(&ground), &at_none(None), false, &rel_none()),
            CastWireTarget::Targeting(TF_SOURCE_LOCATION | TF_DEST_LOCATION),
            "implicit target 16 keeps its DEST bit on the `none` cursor"
        );
    }

    /// The pick's mask, bare and matching enchants, signed duration compare, effect order and fallback (`0x80c990`-`0x80cadc`).
    #[test]
    fn the_pick_walks_each_effect_54_and_keeps_slot_15_for_the_fallback() {
        const M: u64 = 15;
        const O: u64 = 16;
        let def = |effects: [u32; 3], misc: [i32; 3], mask: u32| SpellDisplay {
            targets: 0x10,
            attributes: 0x0005_0200,
            effects,
            effect_misc_value: misc,
            equipped_item_class: 2,
            equipped_item_subclass_mask: mask,
            ..Default::default()
        };
        let temp = benilla_formats::SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY;
        let hands = |m: Option<PickHand>, o: Option<PickHand>| EquippedHands {
            main: m,
            off: o,
            slot15: m.map(|h| h.guid),
        };
        let d = def([temp, 0, 0], [0, 0, 0], 0);
        assert_eq!(
            pick_equipped_item(&d, &hands(Some(hand(M, 0, 0)), Some(hand(O, 0, 0)))),
            EquippedPick::Picked(M),
            "both enchantments bare: main"
        );
        assert_eq!(
            pick_equipped_item(&d, &hands(Some(hand(M, 5, 0)), Some(hand(O, 0, 0)))),
            EquippedPick::Picked(O),
            "main enchanted, off bare: off"
        );
        assert_eq!(
            pick_equipped_item(&d, &hands(Some(hand(M, 5, 10)), Some(hand(O, 6, 20)))),
            EquippedPick::Fallback(M),
            "both another enchant: slot 15 by the fallback"
        );
        // The duration compare is signed against this effect's misc value.
        let d5 = def([temp, 0, 0], [5, 0, 0], 0);
        for (main_dur, off_dur, want) in [(20, 10, O), (10, 10, M), (10, 20, M)] {
            assert_eq!(
                pick_equipped_item(
                    &d5,
                    &hands(Some(hand(M, 5, main_dur)), Some(hand(O, 5, off_dur)))
                ),
                EquippedPick::Picked(want),
                "durations main {main_dur}, off {off_dur}"
            );
        }
        assert_eq!(
            pick_equipped_item(&d5, &hands(Some(hand(M, 5, 0)), Some(hand(O, 6, 0)))),
            EquippedPick::Picked(M),
            "this enchant on main alone"
        );
        assert_eq!(
            pick_equipped_item(&d5, &hands(Some(hand(M, 6, 0)), Some(hand(O, 5, 0)))),
            EquippedPick::Picked(O),
            "this enchant on off alone"
        );
        // The mask drops by class and subclass bit, mask 0 drops none; the main is enchanted, so a kept bare off hand wins.
        let filtered = def([temp, 0, 0], [5, 0, 0], 1 << 0);
        for (class, subclass) in [(4u32, 6u32), (4, 0), (2, 15)] {
            let off_hand = PickHand {
                class,
                subclass,
                ..hand(O, 0, 0)
            };
            assert_eq!(
                pick_equipped_item(&filtered, &hands(Some(hand(M, 5, 0)), Some(off_hand))),
                EquippedPick::Picked(M),
                "an off hand the mask drops (class {class}, subclass {subclass}) leaves the enchanted main"
            );
        }
        let mask_zero = SpellDisplay {
            equipped_item_class: 4,
            ..def([temp, 0, 0], [0, 0, 0], 0)
        };
        assert_eq!(
            pick_equipped_item(&mask_zero, &hands(Some(hand(M, 0, 0)), Some(hand(O, 0, 0)))),
            EquippedPick::Picked(M),
            "mask 0 drops nothing, whatever the class"
        );
        // Effect 54 in the second slot reads that slot's misc value and passes over the first.
        let second = def([1, temp, 0], [6, 5, 0], 0);
        assert_eq!(
            pick_equipped_item(&second, &hands(Some(hand(M, 6, 0)), Some(hand(O, 5, 0)))),
            EquippedPick::Picked(O),
            "the second slot's misc value selects the off hand; the first slot is no effect 54"
        );
        let two = def([temp, temp, 0], [99, 5, 0], 0);
        assert_eq!(
            pick_equipped_item(&two, &hands(Some(hand(M, 6, 0)), Some(hand(O, 5, 0)))),
            EquippedPick::Picked(O),
            "the first 54 matches neither hand; the second matches off"
        );
        // Empty main with a fitting off hand picks the off hand; both empty is Empty.
        assert_eq!(
            pick_equipped_item(&d, &hands(None, Some(hand(O, 0, 0)))),
            EquippedPick::Picked(O),
            "a fitting off hand with an empty main is picked"
        );
        assert_eq!(
            pick_equipped_item(&d, &hands(None, None)),
            EquippedPick::Empty
        );
        // Slot 15's raw guid is the fallback even with no streamed object behind it.
        assert_eq!(
            pick_equipped_item(
                &d,
                &EquippedHands {
                    main: None,
                    off: None,
                    slot15: Some(M),
                }
            ),
            EquippedPick::Fallback(M)
        );
    }

    /// Only a player caster has hands (`0x80c966`); slot 15's raw guid is read with no streamed item (`0x80cae2`-`0x80cb40`).
    #[test]
    fn a_non_player_caster_has_no_equipped_hands() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = bevy::prelude::World::new();
        world.init_resource::<GuidIndex>();
        world.init_resource::<crate::items::Items>();
        let store = |type_bits| {
            Box::leak(Box::new(ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, type_bits),
                    (benilla_protocol::field::player_inv_slot_field(15), 1),
                ]),
            ))) as &'static ObjectStore
        };
        let unit = store(0x09);
        let player = store(0x19);
        let (unit_hands, player_hands) = world
            .run_system_once(
                move |objects: Objects, items: bevy::prelude::Res<crate::items::Items>| {
                    (
                        equipped_hands(Some(unit), &objects, &items, None),
                        equipped_hands(Some(player), &objects, &items, None),
                    )
                },
            )
            .expect("the objects system runs");
        assert!(
            unit_hands.is_none(),
            "a caster that is not a player takes no hand of ours"
        );
        assert_eq!(
            player_hands,
            Some(EquippedHands {
                main: None,
                off: None,
                slot15: Some(1),
            }),
            "a player's raw slot-15 guid is read even with no streamed item"
        );
    }

    /// A dead unit's bind clears the `0x400` bit whoever it is; a living unit's never does, and the
    /// gate refuses it before the relation checks are asked.
    #[test]
    fn a_dead_units_bind_clears_the_0x400_bit() {
        use benilla_protocol::ObjectFields;

        let health = |hp| {
            ObjectStore(ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_HEALTH,
                hp,
            )]))
        };
        let (corpse, live) = (health(0), health(100));
        let rel = |target| TargetRelations {
            target_store: Some(target),
            ..rel_none()
        };
        for is_self in [false, true] {
            assert!(
                unit_word_binds(0x402, is_self, &rel(&corpse)),
                "a corpse, self {is_self}"
            );
            assert!(
                !unit_word_binds(0x402, is_self, &rel(&live)),
                "a living unit keeps the bit, self {is_self}"
            );
        }
    }

    fn rel_none() -> TargetRelations<'static> {
        static EMPTY: Reputations = Reputations(
            Vec::new(),
            Vec::new(),
            benilla_session::net::FactionSlots::ZERO,
        );
        TargetRelations {
            target_store: None,
            target_owner_store: None,
            self_store: None,
            factions: None,
            reputations: &EMPTY,
            types: Default::default(),
            group: Default::default(),
        }
    }

    /// Our cast's context carries our body's swim status for the water refusal (`0x739f7d`), not
    /// the movement word's SWIMMING.
    #[test]
    fn our_cast_s_context_carries_the_swim_status() {
        use bevy::ecs::system::RunSystemOnce;
        let swimming = |status: bool, word: MoveFlags| {
            let mut world = World::new();
            world.insert_resource(SelfGuid(Some(0x10)));
            world.insert_resource(AutoSelfCast(true));
            world.insert_resource(Reputations::default());
            world.insert_resource(GuidIndex::default());
            let mut player = crate::player::Player::with_move_flags(word);
            player.swim_status = status;
            world.insert_resource(player);
            world
                .run_system_once(|targeting: CastTargeting| targeting.context().self_swimming)
                .expect("the targeting system runs")
        };
        let swim = crate::units::creature_anim::move_flags::SWIMMING;
        assert!(
            swimming(true, MoveFlags::empty()),
            "the bit without the word"
        );
        assert!(!swimming(false, swim), "the word without the bit");
    }

    /// A pet cast's context carries the aura table of the last known unit up `UNIT_FIELD_CREATEDBY` (`0x72aaf0`).
    #[test]
    fn pet_context_finds_the_creators_aura_table() {
        use crate::units::unit_auras::UnitAuras;
        use bevy::ecs::system::RunSystemOnce;
        const OWNER: u64 = 0x10;
        const PET: u64 = 0x20;
        let mut world = World::new();
        world.insert_resource(SelfGuid(Some(OWNER)));
        world.insert_resource(AutoSelfCast(true));
        world.insert_resource(Reputations::default());
        world.insert_resource(GuidIndex::default());
        let owner = world
            .spawn(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            ])))
            .id();
        let pet = world
            .spawn(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                (benilla_protocol::field::FIELD_UNIT_CREATEDBY, OWNER as u32),
                (benilla_protocol::field::FIELD_UNIT_CREATEDBY + 1, 0),
            ])))
            .id();
        world
            .resource_mut::<GuidIndex>()
            .0
            .extend([(OWNER, owner), (PET, pet)]);
        let answers = |world: &mut World, mask: u32| {
            let spells = crate::windows::action::Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [(
                        2620u32,
                        SpellDisplay {
                            spell_family: 7,
                            effect_apply_aura: [262, 0, 0],
                            effect_spell_class_mask: [[mask, 0, 0], [0; 3], [0; 3]],
                            ..Default::default()
                        },
                    )]
                    .into_iter()
                    .collect(),
                ),
                ..crate::windows::action::Spells::empty_for_tests()
            };
            world
                .run_system_once(move |targeting: CastTargeting| {
                    let ctx = targeting.pet_context(PET, None, false);
                    let asked = SpellDisplay {
                        spell_family: 7,
                        spell_family_flags: 1 << 5,
                        ..Default::default()
                    };
                    crate::spell::aura_waiver::affected_by_aura(
                        ctx.self_owner_auras,
                        &spells.catalog,
                        262,
                        &asked,
                    )
                })
                .expect("the targeting system runs")
        };
        assert!(!answers(&mut world, 1 << 5), "the owner holds no aura yet");
        world
            .entity_mut(owner)
            .insert(UnitAuras::of(1, &[(0, 2620, 1)]));
        assert!(answers(&mut world, 1 << 5), "the pet reaches its owner");
        assert!(
            !answers(&mut world, 1 << 6),
            "the aura's mask must name the asked spell"
        );
    }
}

/// A unit's range facts from its relations to us, its store, and its reach and position: the one builder the cast's and the quest item's range checks share.
fn range_facts_of(
    rel: &TargetRelations<'_>,
    store: &ObjectStore,
    (unit, pos): (benilla_formats::RangeUnit, Vec3),
    is_self: bool,
) -> super::range_check::RangeFacts {
    super::range_check::RangeFacts {
        unit,
        pos,
        flags: store.0.unit_flags(),
        alive: unit_alive(&store.0),
        dead_flag: store.0.unit_dynflag_dead(),
        creature_type: rel.types.of(store),
        pet_number: store.0.unit_pet_number(),
        attackable: rel.attackable(is_self),
        in_party: rel.in_party(is_self),
        in_group: rel.in_group(is_self),
        target: store.0.unit_target().filter(|&g| g != 0),
    }
}

/// The range check's inputs alone, read at the call: our reach and position, and each unit's facts.
#[derive(SystemParam)]
pub(crate) struct RangeFactsView<'w, 's> {
    stores: Query<'w, 's, &'static ObjectStore>,
    self_store: Query<'w, 's, &'static ObjectStore, With<SelfPlayer>>,
    index: Option<Res<'w, GuidIndex>>,
    self_guid: Option<Res<'w, SelfGuid>>,
    factions: Option<Res<'w, Factions>>,
    reputations: Option<Res<'w, Reputations>>,
    /// The group the party and raid tables read at the call.
    group: Option<Res<'w, crate::windows::party::GroupState>>,
    names: Option<Res<'w, NameCache>>,
    spells: Option<Res<'w, crate::windows::action::Spells>>,
    self_transform: Query<'w, 's, &'static Transform, (With<SelfPlayer>, With<ObjectStore>)>,
    transforms: Query<'w, 's, &'static Transform, With<ObjectStore>>,
    range_units: super::RangeUnits<'w, 's>,
}

impl RangeFactsView<'_, '_> {
    /// The units' reaches, motion and auto-attack targets.
    pub(crate) fn range_units(&self) -> &super::RangeUnits<'_, '_> {
        &self.range_units
    }

    /// The unit `entity`'s reach and position now, `None` before it streams.
    pub(crate) fn at(&self, entity: Entity) -> Option<(benilla_formats::RangeUnit, Vec3)> {
        Some((
            self.range_units.unit(entity)?,
            self.transforms.get(entity).ok()?.translation,
        ))
    }

    /// The unit `guid` as the range check reads it now, as [`CastTargeting::range_facts`] builds it; `None` before it streams.
    pub(crate) fn facts(&self, guid: u64) -> Option<super::range_check::RangeFacts> {
        let entity = *self.index.as_deref()?.0.get(&guid)?;
        let store = self.stores.get(entity).ok()?;
        let self_guid = self.self_guid.as_deref().and_then(|g| g.0);
        let self_store = self.self_store.iter().next();
        let owner = |s| owner_store(s, self.index.as_deref(), &self.stores);
        let roster = self.group.as_deref().map(|g| GroupRoster::of(g, self_guid));
        let rel = TargetRelations {
            target_store: Some(store),
            target_owner_store: owner(Some(store)),
            self_store,
            factions: self.factions.as_deref(),
            reputations: self.reputations.as_deref()?,
            types: CreatureTypeSources {
                names: self.names.as_deref(),
                forms: self.spells.as_deref().map(|s| &s.forms),
            },
            group: GroupInputs {
                self_guid,
                target_guid: Some(guid),
                self_owner_store: owner(self_store),
                roster: roster.as_ref(),
            },
        };
        let is_self = self_guid == Some(guid);
        let at = (
            self.range_units.unit(entity)?,
            self.transforms.get(entity).ok()?.translation,
        );
        Some(range_facts_of(&rel, store, at, is_self))
    }

    /// The range check of `def` from our player toward `target` at the call (`0x809610`), as the item range verbs run it.
    pub(crate) fn player_range_check(
        &self,
        def: &SpellDisplay,
        row: Option<&benilla_formats::SpellRange>,
        mods: &super::SpellModifiers,
        target: u64,
    ) -> Option<bool> {
        let pos = self.self_transform.iter().next()?.translation;
        super::range_check(
            def,
            row,
            mods,
            (self.range_units.caster(), pos),
            target,
            None,
            |guid| self.facts(guid),
        )
    }
}
