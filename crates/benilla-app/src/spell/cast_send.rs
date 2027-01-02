//! The one cast-send path: every spell and item use leaves through [`send_spell_cast`], which runs
//! the reference's cast attempt and its commit, the cast send, rung for rung.
//!
//! The rungs: the auto-repeat toggle-off (the reference's action-button handler, ahead of the cast
//! attempt; its order against the profession intercept is unobservable), the profession intercept,
//! dead or a ghost, the targeting abort, in-flight, reagents and totems, the equipped item, combo
//! points, the attack pick, target binding and range, then the validator (not-ready and GCD, power,
//! crowd control, mounted, water, moving, form), the click ([`CastSound`]), the deferred cast-arm
//! refusal and the targeting cursor. The commit tail follows: ranged stance, auto-repeat arm, the send, the auto-attack
//! start, the GCD. A refusal is local and pre-commit: no packet, no GCD, no pending arm, only the
//! red line.
//!
//! An item use takes the same ladder: the item use calls a wrapper that runs the cast attempt with
//! the item as its third argument. Three rungs fork on it, hence [`CastCommit`]: the not-ready rung
//! (the item cooldown and 0x28, else the spell cooldown and 0x3c), the power gate (items skip it),
//! and the opcode (`0xab` vs `0x12e`).

use std::time::Instant;

use benilla_protocol::messages::UseItemTarget;
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use crate::items::Items;
use crate::net::Objects;
use crate::units::unit_auras::UnitAuras;
use benilla_session::net::{ClientCommand, NetCommands, SelfPlayer};

use super::dispel_leg::Stance;
use super::{cast_target, item_level, rank_pick, validator, AutoRepeatActive};
use crate::frames::action::{reagent_totem_refusal, CastFail, CastRefusals, Spells};

/// What the commit sends: the cast send branches on whether the pending-cast guid (the item's when
/// the cast attempt got one, else the caster's) is the caster's; the item arm sends
/// `CMSG_USE_ITEM`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CastCommit {
    /// `CMSG_CAST_SPELL` (0x12e).
    Spell,
    /// `CMSG_USE_ITEM` (0xab): the item's wire position and guid, plus a caller-bound GameObject.
    Item {
        bag_index: u8,
        slot: u8,
        /// The item's template entry: the not-ready rung queries the `(use_spell, entry)` record.
        entry: u32,
        /// The item's guid, which the body names after the spell (`0x80b2d1`).
        item_guid: u64,
        /// The item use's own target argument, set only for a key in a lock; it bypasses the
        /// binder, as the cast attempt's target resolve takes the pair it was passed.
        on_object: Option<u64>,
    },
    /// `CMSG_PET_CAST_SPELL` (0x1f0): a caster that is not the active player (`0x80b315`).
    Pet { caster: u64 },
}

impl CastCommit {
    /// Whether this commit carries an item: what every forked rung reads.
    pub(crate) fn is_item(self) -> bool {
        matches!(self, CastCommit::Item { .. })
    }

    /// The local not-ready reason for this commit (the validator's forked first rung).
    fn not_ready_reason(self) -> u8 {
        if self.is_item() {
            0x28
        } else {
            0x3c
        }
    }
}

/// A targeting click's bind as a cast's targets block, the same under every opcode.
fn bound_target(bound: TargetedBind) -> UseItemTarget {
    match bound {
        TargetedBind::Dest(dest) => UseItemTarget::Dest(dest),
        TargetedBind::Source(src) => UseItemTarget::Source(src),
        TargetedBind::Item(guid) => UseItemTarget::Item(guid),
        TargetedBind::TradeItem => UseItemTarget::TradeItem,
        TargetedBind::Object(guid) => UseItemTarget::Object(guid),
        TargetedBind::Unit(guid) => UseItemTarget::Unit(guid),
        TargetedBind::Corpse(guid, target) => UseItemTarget::Corpse(target, guid),
        TargetedBind::Glyph(socket) => UseItemTarget::Glyph(socket),
    }
}

/// `0x8054f0`'s caster gate (`0x805501`-`0x805518`, `0x7fe8d0`): the active player or our
/// controlled unit cast it, which gates the next-spell chain whatever the record's count.
pub(crate) fn finishes_for(
    active: Option<u64>,
    controlled: Option<u64>,
    caster: Option<u64>,
) -> bool {
    caster.is_some_and(|caster| active == Some(caster) || controlled == Some(caster))
}

/// A corpse target's range inputs (`0x801673`-`0x8016a2`): the spell's own kind and the caster's
/// reach, since the lookup has no unit to read the target reach from.
pub(crate) fn corpse_range(
    mut range: cast_target::RangeInputs,
    helpful: bool,
) -> cast_target::RangeInputs {
    range.target = Some(benilla_formats::RangeUnit {
        assist: helpful,
        ..benilla_formats::RangeUnit::still(range.caster.reach)
    });
    range
}

/// [`finishes_for`] behind the count gate (`0x8055ab`): only a nonzero count updates the selection.
pub(crate) fn selects_unit(
    active: Option<u64>,
    controlled: Option<u64>,
    caster: Option<u64>,
    count: u8,
) -> bool {
    count != 0 && finishes_for(active, controlled, caster)
}

/// `0x80cd3e`: `AttributesEx6 & 0x40000` casts as the pet's owner, the player.
pub(crate) fn owner_casts(def: Option<&benilla_formats::SpellDisplay>) -> bool {
    def.is_some_and(|d| d.attributes_ex6 & 0x4_0000 != 0)
}

/// The unit a cast's record names: the pet for its own cast, `None` for the player, an owner-cast
/// pet spell (`0x80cd3e`) casting as the player.
pub(crate) fn casts_as_pet(
    commit: CastCommit,
    def: Option<&benilla_formats::SpellDisplay>,
) -> Option<u64> {
    match commit {
        CastCommit::Pet { caster } if !owner_casts(def) => Some(caster),
        _ => None,
    }
}

/// `0x80d636`-`0x80d645`: `AttributesEx6 & 0x10000000` turns the attack pick's nearest-enemy search off.
fn pick_searches(def: &benilla_formats::SpellDisplay) -> bool {
    def.attributes_ex6 & 0x1000_0000 == 0
}

/// The class byte the finisher rung tests (`0x80d57d`).
const CLASS_WARRIOR: u8 = 1;

/// A spell press held at the cast attempt's attack pick in a harness without the press's step queue; with it, the pick is a step of its own ([`attack_pick_step`]).
#[derive(Resource, Default)]
pub(crate) struct HeldForPick(Option<HeldCast>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct HeldCast {
    pub(crate) spell_id: u32,
    /// The cast attempt's guid argument, the verb's explicit unit, which the pick tries before the
    /// selection.
    pub(crate) passed: Option<u64>,
    /// The attempt's record count, taken at its top (`0x80cda8`), which its rest keeps.
    pub(crate) count: u8,
    /// The pet or vehicle whose press this is; `None` for the player's.
    pub(crate) pet: Option<u64>,
    /// An owner cast (`0x80cd3e`): the player casts the pet's press.
    pub(crate) owner_casts: bool,
    /// Whether the pick may select the nearest enemy ([`pick_searches`]).
    pub(crate) search: bool,
}

impl HeldCast {
    /// The unit the validator runs on (`0x80d65f`); `None` for the player.
    pub(crate) fn actor(&self) -> Option<u64> {
        self.pet.filter(|_| !self.owner_casts)
    }
}

/// Where a cast attempt enters its ladder: its top, below the targeting cursor's stop (`0x80d3ce`), or below the attack pick (`0x80d661`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Rung {
    Top,
    CursorStop,
    AttackPick,
}

/// Our player as the cast send reads it: the entity and the attack-sent guid `[+0xa20]`'s two
/// writers, the server's attack start and our swing sent.
pub(crate) type SelfAttack = (
    Entity,
    Has<crate::units::creature_anim::Engaged>,
    Has<crate::units::creature_anim::AttackSent>,
);

/// What the attempt's melee enter reads of us: the player, the pending list and our flags.
type MeleeUs<'a, 'w, 's> = (
    &'a Query<'w, 's, SelfAttack, With<SelfPlayer>>,
    &'a crate::spell::PendingCast,
    crate::units::creature_anim::SwingFlags,
);

/// Everything the cast-send path reads, as one [`SystemParam`]: [`CastLadder::send`] is the only
/// way into [`send_spell_cast`], for every caster surface.
#[derive(SystemParam)]
pub(crate) struct CastLadder<'w, 's> {
    pub(crate) commands: Res<'w, NetCommands>,
    pub(crate) self_player: Query<'w, 's, SelfAttack, With<SelfPlayer>>,
    /// Our swing-sent and stop flags, which the attempt's melee enter reads (`0x6e27b5`).
    pub(crate) swing: Option<Res<'w, crate::units::creature_anim::SwingFlags>>,
    pub(crate) spells: Option<Res<'w, Spells>>,
    pub(crate) items: Res<'w, Items>,
    /// `TotemCategory.dbc`, the pre-send check's tool leg; absent without client data.
    pub(crate) totem_categories: Option<Res<'w, crate::frames::totem::TotemCategories>>,
    /// `ItemSubClass.dbc`, the equipped-item ammo leg's subclass flags (`0x809540`).
    pub(crate) sub_classes: Option<Res<'w, crate::frames::items::ItemSubClasses>>,
    /// `Item.dbc`, a pet's ranged virtual item (`0x80d5af` -> `0x71f440`) and the ammo search's class and subclass (`0x707220`, `0x707250`).
    pub(crate) displays: Option<Res<'w, crate::units::entities::ItemDisplays>>,
    /// The units' movement flags, the pet cursor commit's flying leg (`0x80afe3`).
    pub(crate) range_units: crate::spell::RangeUnits<'w, 's>,
    /// The reagent check walks the bags through it; the item arms resolve an instance guid here.
    pub(crate) objects: Objects<'w, 's>,
    pub(crate) ecs: Commands<'w, 's>,
    pub(crate) pending: ResMut<'w, crate::spell::PendingCast>,
    pub(crate) queued_melee: ResMut<'w, crate::spell::QueuedMeleeSpell>,
    pub(crate) cooldowns: ResMut<'w, crate::spell::Cooldowns>,
    /// The talent spell modifiers the power gate's cost goes through.
    pub(crate) spell_mods: Res<'w, crate::spell::SpellModifiers>,
    /// `SkillLine.dbc` × `SkillLineAbility.dbc`, the cast-time level's spell-to-line hop
    /// (`0x6dc330`); absent in a walker without spell lines, where the skill reads 0.
    pub(crate) skill_lines: Option<Res<'w, crate::frames::spellbook::SkillLines>>,
    /// The action bar's slots and macro bindings, which the power cost's totem branch reads.
    bar_slots: Option<Res<'w, crate::frames::action::ActionSlots>>,
    macro_bound: Option<Res<'w, crate::frames::macros::MacroBoundSpells>>,
    /// `predictedHealth` and `predictedPower`, which the power gate reads.
    pub(crate) cvars: Option<Res<'w, crate::runtime::cvars::Cvars>>,
    pub(crate) auto_repeat: ResMut<'w, AutoRepeatActive>,
    pub(crate) ground: ResMut<'w, super::targeting::SpellTargeting>,
    pub(crate) held_for_pick: ResMut<'w, HeldForPick>,
    /// The cast send's `UNIT_SPELLCAST_SENT`, fired by the caller inside the press (`0x80b556`).
    pub(crate) press: crate::frames::cast::PressSignals<'w>,
    /// The pet's cooldown list and pending cast, which a cast as the pet reads; its writes are
    /// queued, as the script appliers share the bar.
    pub(crate) pet_bar: Option<Res<'w, crate::frames::pet::PetBar>>,
    /// `secureAbilityToggle`; a harness without it reads the default, on.
    pub(crate) secure_toggle: Option<Res<'w, super::SecureAbilityToggle>>,
    /// Where a pet cast whose missile flies its aim goes to be aimed and sent.
    /// Absent without the vehicle plugin, when such a cast is sent plain.
    pub(crate) trajectory_casts: Option<ResMut<'w, crate::units::vehicle::TrajectoryCasts>>,
    /// The weapon imbue's trade-window confirm, and the played clock and enchant table its bound
    /// test reads.
    pub(crate) spell_enchant: Option<ResMut<'w, crate::frames::socket::SpellEnchantConfirm>>,
    pub(crate) trade_window: (
        Option<Res<'w, benilla_session::net::PlayedClock>>,
        Option<Res<'w, crate::items::Enchants>>,
    ),
    /// The units attacking (`[unit+0xa20]`), which skips a pet's attack pick (`0x80d648`).
    attacking: Query<'w, 's, (), With<crate::units::creature_anim::Engaged>>,
    /// The critter arm of the active-spell test; absent in a harness without the spell plugin.
    pub(crate) summons: Option<Res<'w, super::SummonSlots>>,
    /// The area leg of the player's cast.
    pub(crate) area_gate: crate::game_world::area::CastAreaGate<'w>,
    /// What the inhibit check's other legs read.
    inhibit: InhibitReads<'w, 's>,
    /// The player's book, which the send's rank pick walks (`0x53d9d0`).
    pub(crate) actions: Option<Res<'w, crate::frames::action::PlayerActions>>,
    /// The pet list, whose head alone re-ranks a pet's cast.
    pub(crate) pet_list: Option<Res<'w, crate::frames::pet::PetList>>,
    /// The item use's requirement reads (`0x6dc3f0` at `0x708eb9`).
    pub(crate) use_reqs: crate::frames::items::feed::UseReqs<'w, 's>,
    /// The current map's instance type, the item use's arena refusal (`0x708e23`).
    pub(crate) arena: crate::frames::items::ArenaMap<'w>,
    /// The auto checks and our descriptor and auras, which the cursor's click reads for its send.
    pub(crate) auto: cast_target::AutoChecks<'w>,
    pub(crate) own: Query<
        'w,
        's,
        (
            &'static benilla_session::net::ObjectStore,
            Option<&'static UnitAuras>,
        ),
        With<SelfPlayer>,
    >,
    /// Our own player's guid, the selection update's active-player leg (`0x8054c8`, `0x7fe8d0`).
    pub(crate) self_guid: Option<Res<'w, benilla_session::net::SelfGuid>>,
    /// Every unit's aura table, the send's target check on a cursor click (`0x803500`).
    pub(crate) unit_auras: Query<'w, 's, &'static UnitAuras>,
    /// Our passenger record, the active-spell test's vehicle (`[unit+0xf60]`).
    pub(crate) seat: Query<'w, 's, &'static crate::units::vehicle::Passenger, With<SelfPlayer>>,
    /// The looted object, the loot-target refusal of disenchant and enchanting casts (`0x71b700`).
    pub(crate) loot_latch: Option<ResMut<'w, crate::frames::loot::LootLatch>>,
    /// The reaction inputs of the send's dispel leg on a cursor click (`0x803500`).
    reactions: ClickReactions<'w>,
    /// The map's difficulty, at which that click's target legs read their spells (`0x802850`).
    difficulty: crate::frames::party::SpellDifficulty<'w>,
    /// The auto-ranged spell the spell click hands to the attack icon (`0x80db30`).
    pub(crate) modal: crate::spell::auto_combat::ModalNextSpell<'w>,
    /// Combat-mode bits (`[player+0x1858]`), read by the attempt tail (`0x80d921`, `0x80d96a`).
    pub(crate) mode_flags: Option<Res<'w, crate::spell::auto_combat::CombatModeFlags>>,
}

/// What the attack and assist checks read besides the two units.
#[derive(SystemParam)]
struct ClickReactions<'w> {
    factions: Option<Res<'w, crate::target::Factions>>,
    reputations: Option<Res<'w, benilla_session::net::Reputations>>,
    names: Option<Res<'w, crate::units::names::NameCache>>,
    roster: Option<Res<'w, super::group_relation::GroupRoster>>,
}

/// What a targeting-cursor click bound: what the location bind or the target bind fills into the
/// standing flag word after the ladder has run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum TargetedBind {
    /// The terrain click's point in WoW coords: the location bind's bit-6 arm.
    Dest(benilla_protocol::messages::TargetPoint),
    /// The terrain click bound to the source slot: the location bind's bit-5 arm, tested first;
    /// writes `SPELLCAST+0x30` and wire bit `0x0020`.
    Source(benilla_protocol::messages::TargetPoint),
    /// The bag or paper-doll click's item guid.
    Item(u64),
    /// The partner's not-traded trade slot (`0x80c5f0`).
    TradeItem,
    /// The world click's GameObject guid: a chest, door, vein or herb.
    Object(u64),
    /// The world click's unit guid.
    Unit(u64),
    /// The world click's corpse guid and the corpse bit the target bind's corpse arm bound.
    Corpse(u64, benilla_protocol::messages::CorpseTarget),
    /// The glyph frame's socket, 0-based: the glyph click's glyph index (`0x80c57b`).
    Glyph(u32),
}

impl CastLadder<'_, '_> {
    /// The click path's guard on an active toggle (`0x80da80`): with `secureAbilityToggle`
    /// on, a spell cast under 1.5 s ago keeps its aura, and the
    /// press does nothing.
    pub(crate) fn keeps_fresh_toggle(&self, spell_id: u32) -> bool {
        self.secure_toggle.as_deref().is_none_or(|s| s.0)
            && self
                .cooldowns
                .as_ref()
                .recently_cast(spell_id, 0, Instant::now())
    }

    /// The click paths' active-spell test on our own player (`0x802cb0`).
    pub(crate) fn is_active_spell(
        &self,
        spell_id: u32,
        store: Option<&benilla_session::net::ObjectStore>,
        auras: Option<&crate::units::unit_auras::UnitAuras>,
    ) -> bool {
        let Some(spells) = self.spells.as_ref() else {
            return false;
        };
        let Some(d) = spells.catalog.get(spell_id) else {
            return false;
        };
        // No player object answers false (`0x802cbf`).
        let Some(store) = store else {
            return false;
        };
        let none = benilla_formats::SummonPropertiesCatalog::default();
        let summons = self.summons.as_ref().map_or(&none, |s| &s.0);
        let vehicle = self.seat.single().ok();
        let vehicle = vehicle.and_then(|p| self.objects.object(p.vehicle));
        let own_vehicle =
            crate::frames::action::toggle::own_vehicle(vehicle, store.0.object_guid());
        let unit = crate::frames::action::toggle::ActiveUnit::player(&store.0, auras, own_vehicle);
        crate::frames::action::toggle::is_active_spell(spell_id, d, unit, &spells.catalog, summons)
    }

    /// Our aura cancel (`0x802f80`): the early form drop at the press's step, `CMSG_CANCEL_AURA` after its listeners (`0x80324d`, `0x803458`).
    pub(crate) fn cancel_aura(&mut self, spell_id: u32) {
        if self.press.raises_at_step() {
            self.press.aura_cancel(spell_id);
        } else {
            let _ = self.commands.0.send(ClientCommand::CancelAura { spell_id });
        }
    }

    /// Sends the aura cancel (`0x802f80`) for an active spell on our own player.
    pub(crate) fn cancel_active_spell(
        &mut self,
        spell_id: u32,
        store: Option<&benilla_session::net::ObjectStore>,
        auras: Option<&crate::units::unit_auras::UnitAuras>,
    ) {
        let (Some(spells), Some(store)) = (self.spells.as_ref(), store) else {
            return;
        };
        let form_byte = store.0.unit_shapeshift_form();
        let none = benilla_formats::SummonPropertiesCatalog::default();
        let summons = self.summons.as_ref().map_or(&none, |s| &s.0);
        let sends: Vec<_> =
            crate::frames::companion::dismiss(spell_id, &spells.catalog, summons, store, auras)
                .into_iter()
                .filter(|send| match send {
                    ClientCommand::CancelAura { spell_id } => {
                        !spells.catalog.get(*spell_id).is_some_and(|d| {
                            crate::frames::action::toggle::form_cancel_blocked(
                                d,
                                form_byte,
                                &spells.forms,
                            )
                        })
                    }
                    _ => true,
                })
                .collect();
        for send in sends {
            match send {
                ClientCommand::CancelAura { spell_id } => self.cancel_aura(spell_id),
                send => {
                    let _ = self.commands.0.send(send);
                }
            }
        }
    }

    /// The send's rank pick (`0x53d9d0`) for a cast at `unit` by the player (`caster` `None`) or by
    /// the pet `caster`, given the caster's assist check toward the unit.
    pub(crate) fn rank_for(
        &self,
        spell_id: u32,
        caster: Option<u64>,
        unit: Option<&benilla_protocol::messages::ObjectFields>,
        assists: bool,
    ) -> u32 {
        let (Some(spells), Some(unit), true) = (self.spells.as_deref(), unit, assists) else {
            return spell_id;
        };
        let summoner = unit
            .unit_summoned_by()
            .and_then(|guid| self.objects.object(guid));
        match caster {
            None => {
                let Some(actions) = self.actions.as_deref() else {
                    return spell_id;
                };
                let none = benilla_formats::SummonPropertiesCatalog::default();
                let book = rank_pick::Book::Player {
                    spells: &actions.spells,
                    summons: self.summons.as_ref().map_or(&none, |s| &s.0),
                };
                book.pick(spell_id, &spells.catalog, unit, summoner)
            }
            // A caster other than the player re-ranks only as the pet list's head.
            Some(pet) => {
                let head = self
                    .pet_list
                    .as_deref()
                    .and_then(crate::frames::pet::PetList::head);
                let (true, Some(bar)) = (head == Some(pet), self.pet_bar.as_deref()) else {
                    return spell_id;
                };
                rank_pick::Book::Pet(&bar.spells.spells).pick(
                    spell_id,
                    &spells.catalog,
                    unit,
                    summoner,
                )
            }
        }
    }

    /// `0x8054f0`'s caster gate (`0x805501`-`0x805518`, `0x7fe8d0`) for the active player or our controlled unit.
    fn finishes(&self, caster: Option<u64>) -> bool {
        let active = self.self_guid.as_deref().and_then(|g| g.0);
        let controlled = self
            .own
            .single()
            .ok()
            .and_then(|(store, _)| store.0.unit_pet_guid());
        finishes_for(active, controlled, caster)
    }

    /// [`Self::finishes`] behind the nonzero count gate (`0x8055ab`).
    fn selects(&self, caster: Option<u64>, count: u8) -> bool {
        let active = self.self_guid.as_deref().and_then(|g| g.0);
        let controlled = self
            .own
            .single()
            .ok()
            .and_then(|(store, _)| store.0.unit_pet_guid());
        selects_unit(active, controlled, caster, count)
    }

    /// A unit's aura table by guid, for the send's target check (`0x803500`).
    fn auras_of(&self, guid: u64) -> Option<&UnitAuras> {
        self.objects
            .entity(guid)
            .and_then(|e| self.unit_auras.get(e).ok())
    }

    /// The caster's [`dispel_stance`] toward a clicked unit.
    fn click_stance(
        &self,
        caster: (u64, &benilla_session::net::ObjectStore),
        unit: (u64, &benilla_session::net::ObjectStore),
        is_self: bool,
    ) -> Stance {
        let Some(reputations) = self.reactions.reputations.as_deref() else {
            return Stance::Unknown;
        };
        let owner = |store: &benilla_session::net::ObjectStore| {
            let guid = store
                .0
                .unit_owner(benilla_protocol::messages::OwnerFallback::CreatedBy)?;
            self.objects.store(guid)
        };
        let spells = self.spells.as_deref();
        let rel = cast_target::TargetRelations {
            target_store: Some(unit.1),
            target_owner_store: owner(unit.1),
            self_store: Some(caster.1),
            factions: self.reactions.factions.as_deref(),
            reputations,
            types: crate::units::creature_type::CreatureTypeSources {
                names: self.reactions.names.as_deref(),
                forms: spells.map(|s| &s.forms),
            },
            group: super::group_relation::GroupInputs {
                self_guid: Some(caster.0),
                target_guid: Some(unit.0),
                self_owner_store: owner(caster.1),
                roster: self.reactions.roster.as_deref(),
            },
        };
        dispel_stance(&rel, is_self)
    }

    /// `0x803500` at the cursor's click (`0x80adec`): the target's aura states (waived by the caster's aura 262, `0x72aaf0`) and aura spells, then AttributesEx 0x100, then the dispel leg.
    fn target_refusal(&self, spell_id: u32, commit: CastCommit, target: Option<u64>) -> Option<u8> {
        let spells = self.spells.as_deref()?;
        let d = spells.catalog.get(spell_id)?;
        let (caster_store, caster_auras) = match casts_as_pet(commit, Some(d)) {
            Some(pet) => (self.objects.store(pet)?, self.auras_of(pet)),
            None => self.own.single().ok()?,
        };
        let unit = |guid: u64| -> Option<(&benilla_session::net::ObjectStore, Option<&UnitAuras>)> {
            let store = self.objects.store(guid)?;
            store.0.is_unit().then(|| (store, self.auras_of(guid)))
        };
        let (_, owner_auras) =
            super::aura_waiver::created_by_owner((caster_store, caster_auras), unit);
        let target_unit = target.and_then(unit);
        let mut waived = || super::aura_waiver::aura_state_waived(owner_auras, &spells.catalog, d);
        let caster_guid =
            casts_as_pet(commit, Some(d)).or_else(|| self.self_guid.as_deref().and_then(|g| g.0));
        let stance = |store: &benilla_session::net::ObjectStore, caster: bool| {
            let Some(me) = caster_guid else {
                return Stance::Unknown;
            };
            let guid = if caster { Some(me) } else { target };
            guid.map_or(Stance::Unknown, |guid| {
                self.click_stance((me, caster_store), (guid, store), guid == me)
            })
        };
        validator::cast_target_refusal(
            d,
            spells.at(self.difficulty.index()),
            target.is_some(),
            target_unit,
            Some((caster_store, caster_auras)),
            &mut waived,
            stance,
        )
    }

    /// The targeting cursor's commit: the ladder ran when the cursor went up, so the click owes
    /// only the cast send (`0x80ac90`): its stand, dismount and form as they are now, the packet,
    /// the pending arm and the GCD.
    pub(crate) fn commit_targeted(
        &mut self,
        spell_id: u32,
        commit: CastCommit,
        bound: TargetedBind,
    ) {
        // The click re-enters the cast attempt with the cursor's record and its count (`0x80cda4`).
        let count = self.ground.count();
        // The send's object target is the bound unit, GameObject or corpse (`0x80adec`).
        let target = match bound {
            TargetedBind::Unit(guid)
            | TargetedBind::Object(guid)
            | TargetedBind::Corpse(guid, _) => Some(guid),
            _ => None,
        };
        // Then the levels of a bound item, the trade slot skipped (`0x80ae60`-`0x80ae84`).
        let level_refusal = || match bound {
            TargetedBind::Item(item) => {
                let def = self.spells.as_deref().and_then(|s| s.catalog.get(spell_id));
                item_level::refusal(def, item, commit.is_item(), &self.objects, &self.items)
            }
            _ => None,
        };
        if let Some(reason) = self
            .target_refusal(spell_id, commit, target)
            .or_else(level_refusal)
        {
            debug!(
                "spell: {spell_id} refused at the send — its target or item check ({reason:#x})"
            );
            self.refuse_targeted_at(
                spell_id,
                commit,
                count,
                target,
                CastFail::local(spell_id, reason),
            );
            return;
        }
        if let CastCommit::Pet { caster } = commit {
            let def = self.spells.as_deref().and_then(|s| s.catalog.get(spell_id));
            // The send's flying leg (`0x80afe3`-`0x80b0ae`) tests the caster object, the pet's or the owner's.
            let owner = owner_casts(def);
            // The send's stand, mount and form legs (`0x80ae90`-`0x80afa7`) run on the pet with the auto checks false (`0x71b090`, `0x71b0c0`, `0x71b130` answer for the active player alone).
            let pet_prelude = if owner {
                None
            } else {
                self.objects.store(caster).and_then(|store| {
                    let fields = Some(&store.0);
                    let spells = self.spells.as_deref();
                    seated_leg(spell_id, def, store.0.unit_stand_state(), false)
                        .and_then(|_| {
                            let fights_mounted = self.range_units.fights_mounted(store);
                            mounted_leg(spell_id, def, fields, fights_mounted, false)
                        })
                        .and_then(|_| {
                            form_leg(spell_id, def, fields, false, self.auras_of(caster), spells)
                                .map(|_| ())
                        })
                        .err()
                })
            };
            if let Some(reason) = pet_prelude {
                debug!("spell: {spell_id} refused at the send — the pet's caster prelude ({reason:#x})");
                self.refuse_targeted_at(
                    spell_id,
                    commit,
                    count,
                    target,
                    CastFail::local(spell_id, reason),
                );
                return;
            }
            let (store, move_flags) = if owner {
                (
                    self.own.single().ok().map(|(store, _)| store),
                    self.auto.move_flags(),
                )
            } else {
                (
                    self.objects.store(caster),
                    self.range_units.move_flags_by_guid(caster),
                )
            };
            let flying = def.zip(store).is_some_and(|(d, store)| {
                let caster = crate::spell::unit_cast_facts(
                    d,
                    spell_id,
                    store.0.unit_pet_number(),
                    self.objects.player_store(),
                    self.pet_bar.as_deref().map_or(0, |b| b.spells.pet_guid),
                    self.skill_lines.as_deref().map(|s| &*s.catalog),
                    self.spells.as_deref().map(|s| &s.catalog),
                    &|g| self.objects.object(g),
                    Some(&self.items),
                );
                flying_refusal(
                    d,
                    store,
                    move_flags,
                    false,
                    false,
                    self.spells.as_deref(),
                    &self.spell_mods,
                    &caster,
                )
            });
            if flying {
                debug!("spell: {spell_id} refused at the send — flying (0x2e)");
                self.refuse_targeted_at(
                    spell_id,
                    commit,
                    count,
                    target,
                    CastFail::local(spell_id, 0x2e),
                );
                return;
            }
            self.commit_pet(spell_id, caster, bound_target(bound), count, None);
            self.ground.clear();
            return;
        }
        if let TargetedBind::Dest(p) | TargetedBind::Source(p) = bound {
            debug!(
                "spell: {spell_id} commits a point {:?} on transport {:#x}",
                p.pos, p.transport
            );
        }
        // The send reads the stand (`0x80aea6`), the mount (`0x80aee7`) and the form (`0x80af6c`) itself.
        let (prelude, refusal) = self.send_prelude(spell_id);
        let stands = prelude.stand && self.press.raises_at_step();
        let cancel_auras = prelude.send(&self.commands, &mut self.ecs, &mut self.press);
        // A refusal ends the cursor's cast, runs the finish (`0x7fee74`, `0x8054f0`) and updates the selection (`0x8055b5`).
        if let Some(reason) = refusal {
            debug!("spell: {spell_id} refused at the send ({reason:#x})");
            self.refuse_targeted_at(
                spell_id,
                commit,
                count,
                target,
                CastFail::local(spell_id, reason),
            );
            return;
        }
        // The send's flying leg (`0x80afe3`-`0x80b0ae`) on the cursor's send too.
        let flying = self.own.single().ok().is_some_and(|(store, _)| {
            self.spells
                .as_deref()
                .and_then(|s| s.catalog.get(spell_id))
                .is_some_and(|d| {
                    let caster = crate::spell::unit_cast_facts(
                        d,
                        spell_id,
                        store.0.unit_pet_number(),
                        self.objects.player_store(),
                        self.pet_bar.as_deref().map_or(0, |b| b.spells.pet_guid),
                        self.skill_lines.as_deref().map(|s| &*s.catalog),
                        self.spells.as_deref().map(|s| &s.catalog),
                        &|g| self.objects.object(g),
                        Some(&self.items),
                    );
                    flying_refusal(
                        d,
                        store,
                        self.auto.move_flags(),
                        prelude.dismount,
                        !prelude.cancel_form.is_empty(),
                        self.spells.as_deref(),
                        &self.spell_mods,
                        &caster,
                    )
                })
        });
        if flying {
            debug!("spell: {spell_id} refused at the send — flying (0x2e)");
            // The form's cancel (`0x80af88`) goes out before the flying refusal (`0x80afe3`).
            self.press.cancel_auras(cancel_auras);
            self.refuse_targeted_at(
                spell_id,
                commit,
                count,
                target,
                CastFail::local(spell_id, 0x2e),
            );
            return;
        }
        let send = SendCommit {
            stands,
            cancel_auras,
            packet: SendPacket::Cursor { commit, bound },
            // The item send joins the shared tail that raises `SENT` for the active player (`0x80b2dc` -> `0x80b348`, `0x80b514`).
            sent: Some(target),
            // The cursor's record goes on the list with the send (`0x80cda4`).
            record: attempt_record(commit, spell_id, count, None, target.unwrap_or(0)),
            on_next_swing: false,
            tail: SendTail {
                spell_id,
                caster: None,
                visuals: bound != TargetedBind::TradeItem,
                // The cursor's commit sends no attack start.
                attack_at: None,
                now: Instant::now(),
                attempt: false,
                count,
            },
            tail_at_step: true,
        };
        if send.waits_for_its_prelude() {
            self.press.send_commit(send);
            return;
        }
        let tail = commit_send(
            send,
            &mut self.ecs,
            &self.commands,
            self.pending.as_mut(),
            self.queued_melee.as_mut(),
            &mut self.press,
            self.ground.as_mut(),
        );
        if let Some(tail) = tail {
            self.finish_send(tail);
        }
    }

    /// What the send does ahead of the player's cast (`0x80ac90`), in its order: the steps before a
    /// refusal still run, and the refusal ends the send.
    fn send_prelude(&self, spell_id: u32) -> (CastPrelude, Option<u8>) {
        let mut prelude = CastPrelude::default();
        let Ok((store, auras)) = self.own.single() else {
            return (prelude, None);
        };
        let spells = self.spells.as_deref();
        let def = spells.and_then(|s| s.catalog.get(spell_id));
        let fields = Some(&store.0);
        match seated_leg(
            spell_id,
            def,
            self.auto.stand_state(store),
            self.auto.stand(),
        ) {
            Ok(stand) => prelude.stand = stand,
            Err(reason) => return (prelude, Some(reason)),
        }
        let auto_dismount = self.auto.dismount(store.0.unit_flags());
        match mounted_leg(spell_id, def, fields, false, auto_dismount) {
            Ok(dismount) => prelude.dismount = dismount,
            Err(reason) => return (prelude, Some(reason)),
        }
        let form = u32::from(store.0.unit_shapeshift_form());
        let form_flags = spells
            .and_then(|s| s.forms.get(&form))
            .map_or(0, |f| f.flags);
        let auto_unshift = self.auto.unshift(store, form_flags);
        match form_leg(spell_id, def, fields, auto_unshift, auras, spells) {
            Ok(cancel_form) => prelude.cancel_form = cancel_form,
            Err(reason) => return (prelude, Some(reason)),
        }
        (prelude, None)
    }

    /// The cast send's tail after its `UNIT_SPELLCAST_SENT` ([`SendTail`]).
    pub(crate) fn finish_send(&mut self, tail: SendTail) {
        let swing = self.swing.as_deref().copied().unwrap_or_default();
        let modal = self.modal.get();
        let mode_auto = self.mode_flags.as_deref().is_some_and(|m| m.auto());
        let targeting = self.ground.script_active();
        finish_send(
            tail,
            self.spells.as_deref(),
            &self.objects,
            (&self.self_player, &*self.pending, swing),
            (modal, mode_auto, targeting),
            &mut self.ecs,
            &self.commands,
            self.auto_repeat.as_mut(),
            self.queued_melee.as_mut(),
            self.cooldowns.as_mut(),
            &self.spell_mods,
            &mut self.press,
        );
    }

    /// The spell-cast entry (`0x80cce0`) with the pet as caster, for the pet's client-targeted and possessed presses, running the pet's own legs and then the cursor or the send, whose tail ends a running wand repeat and whose owner cast starts the player's swing.
    pub(crate) fn send_pet(&mut self, spell_id: u32, ctx: &cast_target::CastContext, pet: u64) {
        self.send_pet_from(spell_id, ctx, pet, None);
    }

    /// [`Self::send_pet`], or with `rest` (the rung and the record's count) its rungs below that rung alone.
    fn send_pet_from(
        &mut self,
        spell_id: u32,
        ctx: &cast_target::CastContext,
        pet: u64,
        rest: Option<(Rung, u8)>,
    ) {
        let now = Instant::now();
        let Some(d) = self.spells.as_ref().and_then(|s| s.catalog.get(spell_id)) else {
            return;
        };
        if d.attributes & 0x40 != 0 {
            return;
        }
        // The attempt files its record with the next count (`0x80cda8`).
        let count = rest.map_or_else(|| self.pending.take_count(), |(_, count)| count);
        let from = rest.map_or(Rung::Top, |(from, _)| from);
        let rest = from > Rung::Top;
        // `0x80d06f`, under a pet caster too.
        if !rest && !self.press.macro_allows(Some(d)) {
            return;
        }
        let commit = CastCommit::Pet { caster: pet };
        let gate = self.finishes(ctx.self_guid);
        let attempt = Attempt {
            def: Some(d),
            commit,
            spell_id,
            count,
            caster: ctx.self_guid,
            gate,
        };
        if !rest
            && caster_dead_refusal(
                spell_id,
                Some(d),
                ctx.rel.self_store,
                &mut attempt.sink(&mut self.press, self.pending.as_mut(), 0),
            )
        {
            return;
        }
        // The same spell pending for this caster bails on cooldown or `0x404` (`0x80d34b`, `0x80d36d`): the pet's history for the pet.
        if !rest && self.pending.listed_for(spell_id, pet) {
            let cooling = self
                .pet_bar
                .as_deref()
                .is_some_and(|bar| bar.cooldowns.not_ready(spell_id, 0, Some(d), now));
            if cooling || d.attributes & 0x404 != 0 {
                debug!("ui_pet: pet cast {spell_id} already pending — no packet");
                self.press.pending_bail();
                return;
            }
        }
        if !rest && self.ground.active() {
            let stop = self.ground.stop();
            self.press.cursor_stop(stop);
            // The rungs below run after the stop's events have (`0x80d3ce`).
            if self.press.raises_at_step() {
                self.press.ladder_rest(LadderRest {
                    spell_id,
                    commit: CastCommit::Pet { caster: pet },
                    bound_object: None,
                    hold: None,
                    candidate: ctx.selection_guid,
                    owner_casts: ctx.self_guid != Some(pet),
                    count,
                    from: Rung::CursorStop,
                });
                return;
            }
        }
        let above_pick = from < Rung::AttackPick;
        // A ranged-slot spell on another caster needs its ranged virtual item (`0x80d47f` ->
        // `0x80d5af` -> `0x71f440`), else refusal `0x1c`.
        if above_pick && d.attributes & 0x2 != 0 {
            let usable = ctx.rel.self_store.is_some_and(|store| {
                let entry = store.0.unit_virtual_item_entry(2).unwrap_or(0);
                let display = entry != 0
                    && self.displays.as_deref().is_some_and(|d| {
                        d.item_dbc.get(&entry).is_some_and(|row| row.display != 0)
                    });
                display && store.0.unit_flags2() & 0x400 == 0
            });
            if !usable {
                let reason = benilla_protocol::messages::wotlk_cast_fail_shared(0x1c);
                debug!(
                    "ui_pet: pet cast {spell_id} refused locally — no ranged item ({reason:#x})"
                );
                attempt.refuse(
                    &mut self.press,
                    self.pending.as_mut(),
                    CastFail::local(spell_id, reason),
                    0,
                );
                return;
            }
        }
        // The finisher rung (`0x80d4e7`-`0x80d5fd`) on the pet: no combo points refuses unless the caster's aura 262 waives it (`0x80d56a`).
        if above_pick && d.needs_combo_points() && ctx.combo_points == 0 {
            let waived = self.spells.as_deref().is_some_and(|sp| {
                super::aura_waiver::aura_state_waived(ctx.self_owner_auras, &sp.catalog, d)
            });
            if !waived {
                let reason =
                    if ctx.rel.self_store.and_then(|s| s.0.unit_class()) == Some(CLASS_WARRIOR) {
                        benilla_protocol::messages::wotlk_cast_fail_shared(0x16)
                    } else {
                        benilla_protocol::messages::wotlk_cast_fail_shared(0x4e)
                    };
                debug!(
                    "ui_pet: pet cast {spell_id} refused locally — no combo points ({reason:#x})"
                );
                attempt.refuse(
                    &mut self.press,
                    self.pending.as_mut(),
                    CastFail::local(spell_id, reason),
                    0,
                );
                return;
            }
        }
        // The attack pick on the casting unit, unless it is attacking (`0x80d623`-`0x80d67c`).
        let attacking = ctx
            .self_guid
            .and_then(|guid| self.objects.entity(guid))
            .is_some_and(|e| self.attacking.contains(e));
        if above_pick && d.initiates_combat() && !attacking {
            debug!("ui_pet: pet cast {spell_id} holds for the attack pick");
            let held = HeldCast {
                spell_id,
                passed: ctx.selection_guid,
                count,
                pet: Some(pet),
                owner_casts: ctx.self_guid != Some(pet),
                search: pick_searches(d),
            };
            if self.press.raises_at_step() {
                self.press.attack_pick(LadderRest {
                    spell_id,
                    commit,
                    bound_object: None,
                    hold: Some(held),
                    candidate: ctx.selection_guid,
                    owner_casts: held.owner_casts,
                    count,
                    from: Rung::AttackPick,
                });
            } else {
                self.held_for_pick.0 = Some(held);
            }
            return;
        }
        let candidates = cast_target::CastCandidates {
            selection: ctx.selection_guid,
            caster: ctx.self_guid,
            hands: None,
        };
        let mut pending_word = None;
        let mut deferred_refusal = None;
        let mut corpse_target = None;
        let target = match cast_target::resolve_cast_target(
            Some(d),
            &candidates,
            ctx.auto_self_cast,
            &ctx.rel,
        ) {
            cast_target::CastWireTarget::SelfImplicit
            | cast_target::CastWireTarget::Item { .. } => None,
            cast_target::CastWireTarget::Unit(guid) => Some(guid),
            cast_target::CastWireTarget::Corpse(guid, bit) => {
                corpse_target = Some(bit);
                Some(guid)
            }
            cast_target::CastWireTarget::Targeting(word) => {
                pending_word = Some(word);
                None
            }
            // The resolve's refusal is below the range and inhibit checks and the click (`0x80d727`).
            cast_target::CastWireTarget::Refused(reason) => {
                deferred_refusal = Some(reason);
                None
            }
        };
        if target.is_some() && target == ctx.selection_guid && target != ctx.self_guid {
            let row = self
                .spells
                .as_ref()
                .and_then(|s| s.ranges.get(d.range_index));
            let range = match corpse_target {
                Some(_) => corpse_range(ctx.range, d.is_helpful()),
                None => ctx.range,
            };
            if let Some(reason) = range.refusal(d, row, &self.spell_mods) {
                debug!("ui_pet: pet cast {spell_id} refused locally — range ({reason:#x})");
                attempt.refuse(
                    &mut self.press,
                    self.pending.as_mut(),
                    CastFail::local(spell_id, reason),
                    0,
                );
                return;
            }
        }
        // The arena legs, the inhibit check's first (`0x739650`).
        if let Some(reason) = validator::cast_arena_refusal(d, self.arena.in_arena()) {
            debug!("ui_pet: pet cast {spell_id} refused locally — the arena legs ({reason:#x})");
            attempt.refuse(
                &mut self.press,
                self.pending.as_mut(),
                CastFail::local(spell_id, reason),
                0,
            );
            return;
        }
        // The not-ready leg, ahead of the power leg (`0x739650`): a cast as another unit reads that
        // unit's cooldowns, the pet's history for the pet.
        if self
            .pet_bar
            .as_deref()
            .is_some_and(|bar| bar.cooldowns.not_ready(spell_id, 0, Some(d), now))
        {
            debug!("ui_pet: pet cast {spell_id} refused locally — not ready");
            attempt.refuse(
                &mut self.press,
                self.pending.as_mut(),
                CastFail::local(spell_id, commit.not_ready_reason()),
                0,
            );
            return;
        }
        if let Some(store) = ctx.rel.self_store {
            let cost = super::usable::PowerCostCtx {
                player: self.own.single().ok().map(|(s, _)| s),
                slots: self.bar_slots.as_deref(),
                bound: self.macro_bound.as_deref(),
                pet_bar: self.pet_bar.as_deref(),
                catalog: self.spells.as_deref().map(|s| &s.catalog),
                skill_lines: self.skill_lines.as_deref().map(|s| &*s.catalog),
                items: Some(&self.items),
            };
            if !super::usable::can_afford(
                d,
                store,
                &self.spell_mods,
                super::usable::Predicted::read(self.cvars.as_deref()),
                &cost,
            ) {
                attempt.refuse(
                    &mut self.press,
                    self.pending.as_mut(),
                    CastFail::local(spell_id, 0x4d),
                    0,
                );
                return;
            }
        }
        let inhibit = Inhibit {
            reads: &self.inhibit,
            objects: &self.objects,
            items: &self.items,
            actions: self.actions.as_deref(),
            skill_lines: self.skill_lines.as_deref().map(|s| &*s.catalog),
            pet_book: self.pet_bar.as_deref().map_or(&[], |b| &b.spells.spells),
            // `owner_casts` hands the ladder our own context.
            is_self: ctx.self_guid != Some(pet),
        };
        if let Err(leg) = effect_legs(&inhibit, d, 0, ctx, self.spells.as_deref()) {
            leg.refuse(&attempt, &mut self.press, self.pending.as_mut(), spell_id);
            return;
        }
        let fields = ctx.rel.self_store.map(|s| &s.0);
        let catalog = self.spells.as_ref().map(|s| &s.catalog);
        if let Some((reason, mechanic)) = validator::cast_cc_refusal(
            fields.map_or(0, |f| f.unit_flags()),
            fields.and_then(|f| f.unit_health()),
            // The pet is charmed or summoned by us; the charm arm refuses only another's.
            false,
            Some(d),
            &mut |aura_types: &[u32]| {
                let ids = || {
                    ctx.self_auras
                        .into_iter()
                        .flat_map(|t| t.iter().map(|a| a.spell_id))
                };
                aura_types
                    .iter()
                    .map(|&ty| {
                        benilla_formats::cc_exemption(d, ids(), ty, |id| {
                            catalog.and_then(|c| c.get(id))
                        })
                    })
                    .reduce(|a, b| if a.mechanic != 0 || a.exempt { a } else { b })
                    .unwrap_or_default()
            },
        ) {
            let fail = match mechanic {
                Some(m) => CastFail {
                    arg: Some(m),
                    ..CastFail::local(spell_id, reason)
                },
                None => CastFail::local(spell_id, reason),
            };
            attempt.refuse(&mut self.press, self.pending.as_mut(), fail, 0);
            return;
        }
        // The legs after crowd control, on the pet, which no auto-stand, -dismount or -unshift
        // spares (`0x71b090`, `0x71b0c0`, `0x71b130` answer for the active player alone).
        let cast_caster = crate::spell::unit_cast_facts(
            d,
            spell_id,
            ctx.rel.self_store.map_or(0, |s| s.0.unit_pet_number()),
            self.objects.player_store(),
            self.pet_bar.as_deref().map_or(0, |b| b.spells.pet_guid),
            self.skill_lines.as_deref().map(|s| &*s.catalog),
            self.spells.as_deref().map(|s| &s.catalog),
            &|g| self.objects.object(g),
            Some(&self.items),
        );
        if let Err((reason, arg)) = inhibit_legs(
            spell_id,
            Some(d),
            ctx,
            self.spells.as_deref(),
            &self.spell_mods,
            &self.area_gate,
            ctx.rel
                .self_store
                .is_some_and(|store| self.range_units.fights_mounted(store)),
            Some(&cast_caster),
            &inhibit,
        ) {
            let fail = match arg {
                Some(arg) => CastFail {
                    arg: Some(arg),
                    ..CastFail::local(spell_id, reason)
                },
                None => CastFail::local(spell_id, reason),
            };
            attempt.refuse(&mut self.press, self.pending.as_mut(), fail, 0);
            return;
        }
        if let Err(leg) = map_legs(&inhibit, d, ctx) {
            leg.refuse(&attempt, &mut self.press, self.pending.as_mut(), spell_id);
            return;
        }
        // A pet's cast clicks at the same step (`0x80d6de`-`0x80d70f`).
        self.press.cast_sound(Some(CastSound::of_spell(d)));
        if let Some(reason) = deferred_refusal {
            attempt.refuse(
                &mut self.press,
                self.pending.as_mut(),
                CastFail::local(spell_id, reason),
                0,
            );
            return;
        }
        if let Some(word) = pending_word {
            debug!("ui_pet: pet cast {spell_id} awaits its click ({word:#06x})");
            self.ground
                .as_mut()
                .enter(spell_id, CastCommit::Pet { caster: pet }, word);
            self.ground.count_at_commit(count);
            self.pending.mark_went(count);
            self.press.selection();
            self.press.targeting_repick();
            // The cursor's arm runs the attempt's tail (`0x80d8e5` -> `0x80d8ef`).
            let tail = SendTail {
                spell_id,
                caster: ctx.self_guid.filter(|&g| g == pet),
                visuals: false,
                attack_at: None,
                now,
                attempt: true,
                count,
            };
            if self.press.raises_at_step() {
                self.press.tail(tail);
            } else {
                self.finish_send(tail);
            }
            return;
        }
        // The send's rank pick (`0x53d9d0`); with `owner_casts` the player is the caster.
        let spell_id = match target {
            Some(unit) => {
                let is_self = ctx.self_guid == Some(unit);
                let store = if is_self {
                    ctx.rel.self_store
                } else {
                    ctx.rel.target_store
                };
                let caster = ctx.self_guid.filter(|&guid| guid == pet);
                let assists = ctx.rel.assistable(is_self);
                self.rank_for(spell_id, caster, store.map(|s| &s.0), assists)
            }
            None => spell_id,
        };
        let send_def = self
            .spells
            .as_deref()
            .and_then(|sp| sp.catalog.get(spell_id));
        let send_attempt = attempt.with(send_def, spell_id);
        if let Some(reason) = send_target_refusal(send_def, self.spells.as_deref(), ctx, target) {
            debug!(
                "ui_pet: pet cast {spell_id} refused locally — the send's target check ({reason:#x})"
            );
            send_attempt.refuse(
                &mut self.press,
                self.pending.as_mut(),
                CastFail::local(spell_id, reason),
                target.unwrap_or(0),
            );
            // The refused send still returns true (`0x80c8ad`), so the attempt tail runs (`0x80d8ef`).
            self.pending.mark_went(count);
            let tail = SendTail {
                spell_id,
                // `0x80cd3e`: an owner-cast pet spell runs the tail as the owner.
                caster: ctx.self_guid.filter(|&g| g == pet),
                visuals: false,
                attack_at: target,
                now,
                attempt: true,
                count,
            };
            if self.press.raises_at_step() {
                self.press.tail(tail);
            } else {
                self.finish_send(tail);
            }
            return;
        }
        // The send's flying leg (`0x80afe3`-`0x80b0ae`), on the pet's own store and flags.
        if let (Some(d), Some(store)) = (send_def, ctx.rel.self_store) {
            let caster = crate::spell::unit_cast_facts(
                d,
                spell_id,
                store.0.unit_pet_number(),
                self.objects.player_store(),
                self.pet_bar.as_deref().map_or(0, |b| b.spells.pet_guid),
                self.skill_lines.as_deref().map(|s| &*s.catalog),
                self.spells.as_deref().map(|s| &s.catalog),
                &|g| self.objects.object(g),
                Some(&self.items),
            );
            if flying_refusal(
                d,
                store,
                ctx.self_move_flags,
                false,
                false,
                self.spells.as_deref(),
                &self.spell_mods,
                &caster,
            ) {
                debug!("ui_pet: pet cast {spell_id} refused locally — flying (0x2e)");
                send_attempt.refuse(
                    &mut self.press,
                    self.pending.as_mut(),
                    CastFail::local(spell_id, 0x2e),
                    target.unwrap_or(0),
                );
                self.pending.mark_went(count);
                let tail = SendTail {
                    spell_id,
                    caster: ctx.self_guid.filter(|&g| g == pet),
                    visuals: false,
                    attack_at: target,
                    now,
                    attempt: true,
                    count,
                };
                if self.press.raises_at_step() {
                    self.press.tail(tail);
                } else {
                    self.finish_send(tail);
                }
                return;
            }
        }
        let attack_at = target;
        let target = match (target, corpse_target) {
            (Some(unit), Some(bit)) => UseItemTarget::Corpse(bit, unit),
            (Some(unit), None) => UseItemTarget::Unit(unit),
            (None, _) => UseItemTarget::SelfImplicit,
        };
        // The sent cast runs the attempt tail after its GCD start (`0x80c8ad` -> `0x80d8ef`).
        let tail = SendTail {
            spell_id,
            caster: ctx.self_guid.filter(|&g| g == pet),
            visuals: false,
            attack_at,
            now,
            attempt: true,
            count,
        };
        self.commit_pet(spell_id, pet, target, count, Some(tail));
        self.pending.mark_went(count);
    }

    /// The pending send's pet arm (`0x80b315`): `CMSG_PET_CAST_SPELL`, no `UNIT_SPELLCAST_SENT`
    /// (the player's only), the pet's pending cast and its cooldown start (the player's, with the
    /// pet as caster), then `tail` once that start's signals have (`0x80c8ad` -> `0x80d8ef`).
    fn commit_pet(
        &mut self,
        spell_id: u32,
        pet: u64,
        target: UseItemTarget,
        count: u8,
        tail: Option<SendTail>,
    ) {
        let flies_aim = self
            .spells
            .as_deref()
            .and_then(|s| s.catalog.get(spell_id))
            .is_some_and(|d| d.flies_aim);
        let aims = self.trajectory_casts.as_deref_mut().filter(|_| flies_aim);
        let aimed = aims.is_some();
        if let Some(aims) = aims {
            // `0x80b39d`: the aim replaces the targets, flown from the mover.
            debug!("ui_pet: pet cast {spell_id} as {pet:#x} flies an aim");
            aims.0.push(crate::units::vehicle::TrajectoryCast {
                caster: pet,
                spell_id,
                count,
            });
        } else {
            debug!("ui_pet: pet cast {spell_id} sent as {pet:#x} at {target:?}");
            stop_for_cast(&mut self.ecs, Some(pet), spell_id);
            let _ = self.commands.0.send(ClientCommand::PetCastSpell {
                count,
                pet_guid: pet,
                spell_id,
                target,
            });
        }
        // The pet's record, keyed on the pet (`0x80cda8`).
        self.pending.file(crate::spell::PendingRecord {
            pet: true,
            // `[record+0x30]`: the bound unit, GameObject (`0x80c1c2`-`0x80c1d9`) or corpse (`0x80c21a`, `0x80c261`); an item's guid rides `[record+0x38]` (`0x80c186`).
            target: match target {
                UseItemTarget::Unit(unit)
                | UseItemTarget::Object(unit)
                | UseItemTarget::Corpse(_, unit) => unit,
                _ => 0,
            },
            ..crate::spell::PendingRecord::player(spell_id, count, pet)
        });
        start_sent_cast(&mut self.ecs, Some(pet), spell_id, count, aimed);
        // `0x805330`'s end (`0x8054c0`-`0x8054e5`): the selection update for our controlled unit with a non-zero count, at a plain send.
        if !aimed && self.selects(Some(pet), count) {
            self.press.selection();
        }
        // An aimed cast starts its GCD at its own send ([`crate::units::vehicle`]'s): `0x809f80` is
        // called inside `0x80ac90` at `0x80b406`, and its zero return (held or refused) skips the
        // visuals and selection as well as the cooldown start (`0x80b188`).
        if aimed {
            if let Some(tail) = tail {
                if self.press.raises_at_step() {
                    self.press.tail(tail);
                } else {
                    self.finish_send(tail);
                }
            }
        } else {
            let mods = self.spell_mods.clone();
            let speed = cast_speed(self.objects.object(pet));
            start_pet_gcd(&mut self.ecs, spell_id, mods, speed, tail);
        }
    }

    /// A refusal of the armed targeting cursor's cast (`0x808200`): the cursor's record (`0x80cda8`)
    /// keeps its count, its caster, the chain caster and the selection gate, with `target` the
    /// bound guid (`0x805587`) or 0.
    pub(crate) fn refuse_targeted(
        &mut self,
        spell_id: u32,
        commit: CastCommit,
        target: Option<u64>,
        fail: crate::frames::action::CastFail,
    ) {
        let count = self.ground.count();
        self.refuse_targeted_at(spell_id, commit, count, target, fail);
    }

    /// [`Self::refuse_targeted`] with the cursor record's count already taken, for a click that clears the cursor first.
    fn refuse_targeted_at(
        &mut self,
        spell_id: u32,
        commit: CastCommit,
        count: u8,
        target: Option<u64>,
        fail: crate::frames::action::CastFail,
    ) {
        let def = self.spells.as_ref().and_then(|s| s.catalog.get(spell_id));
        let caster =
            casts_as_pet(commit, def).or_else(|| self.self_guid.as_deref().and_then(|g| g.0));
        let gate = self.finishes(caster);
        let attempt = Attempt {
            def,
            commit,
            spell_id,
            count,
            caster,
            gate,
        };
        attempt.refuse(
            &mut self.press,
            self.pending.as_mut(),
            fail,
            target.unwrap_or(0),
        );
    }

    /// Run the ladder for `spell_id` and commit as `commit` says, with no attack pick: no 1.12 item
    /// use, form, craft or `modalNextSpell` chain casts a spell of predicate.
    pub(crate) fn send(
        &mut self,
        spell_id: u32,
        ctx: &cast_target::CastContext,
        commit: CastCommit,
    ) {
        self.send_bound(spell_id, ctx, commit, None, None, None, false);
    }

    /// A chained cast from the finish (`0x805587`): the cast entry `0x80cce0` alone, without the
    /// action button's auto-repeat re-press toggle, which sits ahead of it in the press.
    pub(crate) fn send_chained(
        &mut self,
        spell_id: u32,
        ctx: &cast_target::CastContext,
        commit: CastCommit,
    ) {
        self.send_bound(spell_id, ctx, commit, None, None, None, true);
    }

    /// A player's spell press (`UseAction`, `CastSpell`, `CastSpellByName`): the ladder with the cast attempt's attack pick, a step of its own ([`attack_pick_step`]).
    pub(crate) fn send_spell(
        &mut self,
        spell_id: u32,
        ctx: &cast_target::CastContext,
        passed: Option<u64>,
    ) {
        // The count is filled in at the attempt's top.
        let held = HeldCast {
            spell_id,
            passed,
            count: 0,
            pet: None,
            owner_casts: false,
            search: true,
        };
        self.send_bound(
            spell_id,
            ctx,
            CastCommit::Spell,
            None,
            Some(held),
            None,
            false,
        );
    }

    /// The press held at the attack pick, if one is.
    pub(crate) fn take_held(&mut self) -> Option<HeldCast> {
        self.held_for_pick.0.take()
    }

    /// A held press after its pick, at the unit the pick left selected: the rungs below the pick, with the attempt's own count (`0x80d661`, `0x80d6ad`).
    pub(crate) fn resume_after_pick(&mut self, held: HeldCast, ctx: &cast_target::CastContext) {
        let from = Some((Rung::AttackPick, held.count));
        if let Some(pet) = held.pet {
            self.send_pet_from(held.spell_id, ctx, pet, from);
            return;
        }
        self.send_bound(
            held.spell_id,
            ctx,
            CastCommit::Spell,
            None,
            None,
            from,
            false,
        );
    }

    /// The ladder for a cast the caller already bound to a GameObject (a lock opener): the cast
    /// attempt takes the guid pair it is passed, and the GameObject use-sender passes one.
    pub(crate) fn send_at_object(
        &mut self,
        spell_id: u32,
        ctx: &cast_target::CastContext,
        go_guid: u64,
    ) {
        self.send_bound(
            spell_id,
            ctx,
            CastCommit::Spell,
            Some(go_guid),
            None,
            None,
            false,
        );
    }

    fn send_bound(
        &mut self,
        spell_id: u32,
        ctx: &cast_target::CastContext,
        commit: CastCommit,
        on_object: Option<u64>,
        hold: Option<HeldCast>,
        rest: Option<(Rung, u8)>,
        chained: bool,
    ) {
        // The entry's row lookup (`0x80cd04`): a spell with no `Spell.dbc` row stops the attempt
        // at once and silently (`0x80cd0b`), before the count, the pending bail and every rung;
        // `0x80cd18`: a spell with `Attributes 0x40` ends nothing and takes no count. Without the
        // spell tables loaded there is no row to miss, and the attempt goes on.
        if rest.is_none() {
            if let Some(spells) = self.spells.as_deref() {
                match spells.catalog.get(spell_id) {
                    None => {
                        debug!("spell: cast {spell_id} stopped — no Spell.dbc row");
                        return;
                    }
                    Some(d) if d.attributes & 0x40 != 0 => return,
                    Some(_) => {}
                }
            }
        }
        // The attempt files its record with the next count (`0x80cda8`); its rest keeps it.
        let (from, count) = rest.unwrap_or_else(|| (Rung::Top, self.pending.take_count()));
        let refusal_selects = self.finishes(ctx.self_guid);
        let looting = self.loot_latch.as_deref().is_some_and(|l| l.0.is_some());
        let played = self.trade_window.0.as_deref().map_or(0, |c| c.now());
        let enchants = self.trade_window.1.as_deref();
        let objects = &self.objects;
        let me = ctx.self_guid;
        let items = &self.items;
        let bound_trade = |item: u64| {
            objects.object(item).is_some_and(|f| {
                let template = f.object_entry().and_then(|e| items.template_cached(e));
                crate::frames::socket::window_tradeable(f, me, template, enchants, played)
            })
        };
        // The pressed spell's ranks in the book, taken here: a read of the lent book inside the
        // send would sit beside its owner writes (the cooldown store's), which refuse it.
        let ranks = match (commit, self.spells.as_deref(), self.actions.as_deref()) {
            (CastCommit::Spell, Some(spells), Some(known)) => {
                let none = benilla_formats::SummonPropertiesCatalog::default();
                let book = rank_pick::Book::Player {
                    spells: &known.spells,
                    summons: self.summons.as_ref().map_or(&none, |s| &s.0),
                };
                book.ranks(spell_id, &spells.catalog)
            }
            _ => None,
        };
        let cost = super::usable::PowerCostCtx {
            player: self.own.single().ok().map(|(s, _)| s),
            slots: self.bar_slots.as_deref(),
            bound: self.macro_bound.as_deref(),
            pet_bar: self.pet_bar.as_deref(),
            catalog: self.spells.as_deref().map(|s| &s.catalog),
            skill_lines: self.skill_lines.as_deref().map(|s| &*s.catalog),
            items: Some(&self.items),
        };
        let inhibit = Inhibit {
            reads: &self.inhibit,
            objects: &self.objects,
            items: &self.items,
            actions: self.actions.as_deref(),
            skill_lines: self.skill_lines.as_deref().map(|s| &*s.catalog),
            pet_book: self.pet_bar.as_deref().map_or(&[], |b| &b.spells.spells),
            is_self: true,
        };
        send_spell_cast(
            spell_id,
            ctx,
            commit,
            on_object,
            hold,
            (from, count),
            ranks.as_deref(),
            (self.spell_enchant.as_deref_mut(), &bound_trade),
            &self.commands,
            (
                &self.self_player,
                self.swing.as_deref().copied().unwrap_or_default(),
                self.modal.get(),
                self.mode_flags.as_deref().is_some_and(|m| m.auto()),
            ),
            self.spells.as_deref(),
            self.skill_lines.as_deref().map(|s| &*s.catalog),
            self.pet_bar.as_deref().map_or(0, |b| b.spells.pet_guid),
            &self.objects,
            &self.items,
            self.totem_categories.as_deref().map(|t| &t.0),
            self.sub_classes.as_deref().map(|s| &s.0),
            self.displays.as_deref().map(|d| &d.item_dbc),
            &mut self.ecs,
            self.pending.as_mut(),
            self.queued_melee.as_mut(),
            self.cooldowns.as_mut(),
            &self.spell_mods,
            &cost,
            self.auto_repeat.as_mut(),
            self.ground.as_mut(),
            &mut self.held_for_pick,
            (&self.area_gate, self.arena.in_arena(), looting),
            super::usable::Predicted::read(self.cvars.as_deref()),
            &mut self.press,
            refusal_selects,
            chained,
            &inhibit,
        );
    }
}

/// `0x80d154`: a possessed player refuses a melee or restricted spell, a fleeing one a non-melee spell, with `CANT_DO_THAT_RIGHT_NOW` (`0xad`).
fn possessed_or_fleeing_refusal(
    spell_id: u32,
    def: Option<&benilla_formats::SpellDisplay>,
    store: Option<&benilla_session::net::ObjectStore>,
) -> Option<u8> {
    let (d, store) = (def?, store?);
    if store.0.object_type() != Some(benilla_protocol::messages::ObjectType::Player) {
        return None;
    }
    let melee = d.is_melee_auto_attack() || d.attributes & 0x2 != 0 || d.attributes_ex2 & 0x20 != 0;
    let flags = store.0.unit_flags();
    let refused = if flags & 0x0100_0000 != 0 {
        melee || d.initiates_combat()
    } else {
        !melee && flags & 0x0080_0000 != 0
    };
    if !refused {
        return None;
    }
    debug!("ui_action: cast {spell_id} refused locally — possessed or fleeing (0xad)");
    Some(benilla_protocol::messages::wotlk_cast_fail_shared(0xad))
}

/// The cast attempt's dead rung, after the profession intercept and ahead of the Attack
/// short-circuit: a dead or ghost caster is refused with 0x13, "You are dead", unless the spell is
/// castable while dead (`Attributes & 0x800000`).
fn dead_refusal_condition(
    def: Option<&benilla_formats::SpellDisplay>,
    self_store: Option<&benilla_session::net::ObjectStore>,
) -> bool {
    self_store.is_some_and(|s| s.0.is_dead_or_ghost())
        && !def.is_some_and(|d| d.attributes & benilla_formats::ATTR_CASTABLE_WHILE_DEAD != 0)
}

fn caster_dead_refusal(
    spell_id: u32,
    def: Option<&benilla_formats::SpellDisplay>,
    self_store: Option<&benilla_session::net::ObjectStore>,
    cast_errors: &mut impl CastRefusals,
) -> bool {
    if !dead_refusal_condition(def, self_store) {
        return false;
    }
    debug!("ui_action: cast {spell_id} refused locally — dead or a ghost (0x13)");
    cast_errors.push_local(spell_id, 0x13);
    true
}

/// The cast attempt's click (`0x80d6de`-`0x80d70f`), also a pet press's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CastSound {
    /// A kit by name (`0x4c74a0`).
    Kit(&'static str),
    /// The used item's own kit, off its display's sound group (`0x4d0020` with gesture 2).
    ItemUse(u32),
}

impl CastSound {
    /// Without an item, by `Attributes & 0x10` (`0x80d6ef`).
    pub(crate) fn of_spell(def: &benilla_formats::SpellDisplay) -> Self {
        Self::Kit(if def.attributes & 0x10 != 0 {
            "GAMEABILITYACTIVATE"
        } else {
            "GAMESPELLACTIVATE"
        })
    }

    /// With an item its own kit instead, a wrapped one (`ITEM_FIELD_FLAGS & 0x8`) the gift paper's (`0x4d0026`).
    fn of_attempt(
        def: Option<&benilla_formats::SpellDisplay>,
        commit: CastCommit,
        objects: &Objects,
        items: &Items,
    ) -> Option<Self> {
        let CastCommit::Item {
            entry, item_guid, ..
        } = commit
        else {
            return def.map(Self::of_spell);
        };
        let wrapped = objects
            .object(item_guid)
            .and_then(|f| f.item_flags())
            .is_some_and(|f| f & benilla_protocol::messages::ITEM_DYNFLAG_WRAPPED != 0);
        if wrapped {
            return Some(Self::Kit("(DONOTRENAME)WrappedItemPickup"));
        }
        items
            .template_cached(entry)
            .map(|t| Self::ItemUse(t.display_info_id))
    }

    /// Play it at this step.
    pub(crate) fn play(self, world: &mut World) {
        match self {
            Self::Kit(name) => crate::sound::ui::play_request(
                world,
                benilla_ui::script::SoundRequest::KitName(name.to_string()),
            ),
            Self::ItemUse(display) => {
                crate::sound::play_item_sound(world, display, benilla_formats::ItemGesture::Use)
            }
        }
    }
}

/// Run the ladder for one cast and commit it. The commit tail: a ranged spell arms the ranged
/// stance (the sheath state set to `(2,1,1)`; the echoed START re-requests it), an auto-repeat
/// spell sets the sticky armed state (`|= 0x200`, the Load/Hold idle's gate), and the packet goes
/// out.
///
/// The `pending` guard is the cast attempt's in-flight refusal ([`crate::spell::PendingCast`]): any
/// press while a guarding cast is in flight is refused locally. Ranged and on-next-swing commits
/// are recorded but never guard.
fn send_spell_cast(
    spell_id: u32,
    ctx: &cast_target::CastContext,
    commit: CastCommit,
    // A caller-bound GameObject for a spell commit; an item commit carries its own.
    bound_object: Option<u64>,
    // Set for a player's spell press, which parks in `held_for_pick` at the attack pick.
    hold: Option<HeldCast>,
    // The rung the attempt enters at (below the cursor's stop or the attack pick, each run after its listeners), and the attempt's record count.
    (from, count): (Rung, u8),
    // The pressed spell's ranks in the player's book ([`rank_pick::Book::ranks`]), when the send's
    // rank pick reads it.
    ranks: Option<&[&benilla_formats::SpellDisplay]>,
    // The weapon imbue's trade-window confirm and its bound test.
    trade_confirm: (
        Option<&mut crate::frames::socket::SpellEnchantConfirm>,
        &dyn Fn(u64) -> bool,
    ),
    commands: &NetCommands,
    (self_player, swing, modal, mode_auto): (
        &Query<SelfAttack, With<SelfPlayer>>,
        crate::units::creature_anim::SwingFlags,
        Option<u32>,
        bool,
    ),
    spells: Option<&Spells>,
    skill_lines: Option<&benilla_formats::SkillLineCatalog>,
    pet_guid: u64,
    objects: &Objects,
    items: &Items,
    totem_categories: Option<&benilla_formats::TotemCategoryCatalog>,
    sub_classes: Option<&benilla_formats::ItemSubClassCatalog>,
    item_dbc: Option<&std::collections::HashMap<u32, benilla_formats::ItemDbcRow>>,
    ecs: &mut Commands,
    pending: &mut crate::spell::PendingCast,
    queued_melee: &mut crate::spell::QueuedMeleeSpell,
    cooldowns: &mut crate::spell::Cooldowns,
    spell_mods: &crate::spell::SpellModifiers,
    cost: &super::usable::PowerCostCtx,
    auto_repeat: &mut AutoRepeatActive,
    ground: &mut super::targeting::SpellTargeting,
    held_for_pick: &mut HeldForPick,
    // The area gate, whether the current map is an arena, and whether an object is being looted.
    (area_gate, in_arena, looting): (&crate::game_world::area::CastAreaGate, bool, bool),
    predicted: super::usable::Predicted,
    press: &mut crate::frames::cast::PressSignals,
    // `0x8054f0`'s end gate: the record's caster is the active player or our controlled unit.
    refusal_selects: bool,
    // A chained cast (`0x805587`), which skips the action button's auto-repeat re-press toggle.
    chained: bool,
    inhibit: &Inhibit,
) {
    let now = Instant::now();
    let def = spells.and_then(|s| s.catalog.get(spell_id));
    let attempt = Attempt {
        def,
        commit,
        spell_id,
        count,
        caster: ctx.self_guid,
        gate: refusal_selects,
    };
    let top = from == Rung::Top;
    // The re-press toggle: pressing the running auto-repeat spell cancels it. The reference does
    // this in the action-button handler, before the cast attempt is called.
    if top && !chained && def.is_some_and(|d| d.auto_repeat()) && auto_repeat.0 == Some(spell_id) {
        debug!("ui_action: cast {spell_id} re-pressed — auto-repeat toggles off");
        let self_e = self_player.single().ok().map(|(e, ..)| e);
        crate::units::creature_anim::cancel_auto_repeat_local(
            self_e,
            auto_repeat,
            ecs,
            commands,
            &mut *press,
        );
        return;
    }
    // `0x80d06f`: in a macro, a global-cooldown cast after a refused one is released with no line
    // (`0x80d249`).
    if top && !press.macro_allows(def) {
        debug!("ui_action: cast {spell_id} dropped, the macro's earlier cast was refused");
        return;
    }
    // The cast attempt's first branch below that: an `Effect[0] == TRADE_SKILL` cast never reaches
    // the wire; the crafting window opens instead.
    if top && def.is_some_and(|d| d.effects[0] == benilla_formats::SPELL_EFFECT_TRADE_SKILL) {
        debug!("ui_action: cast {spell_id} is a profession opener — the crafting book opens, no packet");
        press.trade_skill_open(spell_id);
        // `0x80d0be` -> `0x8055c0`: the pending record ends with 0xbb (`0x7fecc0`) and finishes.
        if let Some(caster) = ctx.self_guid {
            press.succeeded(caster, spell_id, count);
            press.finish_refused(RefusalFinish {
                spell_id,
                cast_count: count,
                caster,
                unit: None,
                gate: attempt.gate,
                target: 0,
            });
        }
        return;
    }
    if top {
        if let Some(reason) = possessed_or_fleeing_refusal(spell_id, def, ctx.rel.self_store) {
            attempt.refuse(
                &mut *press,
                &mut *pending,
                CastFail::local(spell_id, reason),
                0,
            );
            return;
        }
    }
    if top
        && caster_dead_refusal(
            spell_id,
            def,
            ctx.rel.self_store,
            &mut attempt.sink(&mut *press, &mut *pending, 0),
        )
    {
        return;
    }
    // `0x80d1f4`: an Attack-effect spell presses the attack icon at the attempt's target; return 1
    // ends the record with 0xbb (`0x80d222` -> `0x8055c0`), else it is released silently
    // (`0x80d24b`). No packet either way.
    if top && def.is_some_and(|d| d.is_melee_auto_attack()) {
        debug!("ui_action: cast {spell_id} presses the attack icon, no packet");
        let call = crate::frames::cast::AttackIconCall {
            caster: ctx.self_guid,
            spell_id,
            cast_count: count,
            gate: attempt.gate,
            target: ctx.selection_guid,
        };
        if press.raises_at_step() {
            press.attack_icon(call);
        } else {
            ecs.queue(move |world: &mut World| {
                crate::frames::cast::apply_attack_icon(world, call);
            });
        }
        return;
    }
    // `0x80d264`: disenchant, prospecting and milling fail while a loot target stands.
    if top && looting && def.is_some_and(|d| matches!(d.effects[0], 99 | 127 | 158)) {
        attempt.refuse(
            &mut *press,
            &mut *pending,
            CastFail::local(
                spell_id,
                benilla_protocol::messages::wotlk_cast_fail_shared(0x4a),
            ),
            0,
        );
        return;
    }
    // `0x80d2b2`: the item-enchanting spells fail while a loot target stands.
    if top && looting && def.is_some_and(|d| matches!(d.effects[0], 53 | 54 | 92 | 156)) {
        attempt.refuse(
            &mut *press,
            &mut *pending,
            CastFail::local(
                spell_id,
                benilla_protocol::messages::wotlk_cast_fail_shared(0x69),
            ),
            0,
        );
        return;
    }
    // The pending bail above the cursor's stop (`0x80d34b`, `0x80d3ce`): this caster's same spell pending ends the press silently while it cools or is on-next-swing.
    if top {
        let caster = ctx.self_guid.unwrap_or(0);
        let listed =
            pending.listed_for(spell_id, caster) || queued_melee.current() == Some(spell_id);
        if listed
            && (cooldowns.not_ready(spell_id, 0, def, now)
                || def.is_some_and(|d| d.attributes & 0x404 != 0))
        {
            debug!("ui_action: cast {spell_id} suppressed — already pending");
            press.pending_bail();
            return;
        }
    }
    // The cast attempt's targeting check leg: a new press while the cursor is up clears the word,
    // with no packet, and continues down the ladder.
    if top && ground.active() {
        debug!("ui_action: cast {spell_id} supersedes the targeting cursor");
        // The targeting stop (`0x80d3ce` -> `0x809a60`).
        let stop = ground.stop();
        press.cursor_stop(stop);
        // The rungs below run after the stop's listeners have.
        if press.raises_at_step() {
            press.ladder_rest(LadderRest {
                spell_id,
                commit,
                bound_object,
                hold,
                candidate: ctx.selection_guid,
                owner_casts: false,
                count,
                from: Rung::CursorStop,
            });
            return;
        }
    }
    // The rungs above the attack pick ran before it, in the attempt this resumes.
    let above_pick = from < Rung::AttackPick;
    // An on-next-swing spell (`Attributes & 0x404`) also queues on the melee slot ([`crate::spell::QueuedMeleeSpell`]).
    let on_next_swing = def.is_some_and(|d| d.on_next_swing());
    // `0x80d3e1`: `AttributesEx7` bit 0x8 needs `UNIT_FIELD_FLAGS_2` bit 0x40000.
    if above_pick
        && def.is_some_and(|d| d.attributes_ex7 & 0x8 != 0)
        && ctx
            .rel
            .self_store
            .is_some_and(|s| s.0.unit_flags2() & 0x40000 == 0)
    {
        attempt.refuse(
            &mut *press,
            &mut *pending,
            CastFail::local(
                spell_id,
                benilla_protocol::messages::wotlk_cast_fail_shared(0x6b),
            ),
            0,
        );
        return;
    }
    // The reagent check (`0x8091d0`), before the validator: a missing totem, tool category or
    // reagent refuses with 0x78, 0x9c or 0x5c; a cast from an item whose template flags hold
    // 0x10000000 skips the check whole (`0x80d42a`-`0x80d445`).
    let item_waives_tokens = match commit {
        CastCommit::Item { entry, .. } => items
            .template_cached(entry)
            .is_some_and(|t| t.flags & 0x1000_0000 != 0),
        _ => false,
    };
    let tools = totem_categories.map(|categories| crate::frames::action::ToolCheck {
        categories,
        items,
        commands,
    });
    if above_pick
        && !item_waives_tokens
        && reagent_totem_refusal(
            spell_id,
            def,
            ctx.rel.self_store,
            objects,
            items,
            tools,
            spell_mods,
            &mut attempt.sink(&mut *press, &mut *pending, 0),
        )
    {
        return;
    }
    // The equipped-item requirement and its ammo leg (`0x8093d0`), the same check the button
    // greying uses. It sits above the crowd-control rung, so a stunned caster without the weapon
    // is told about the weapon.
    if let Some(d) = def.filter(|_| above_pick) {
        if let Some(store) = ctx.rel.self_store {
            let refusal = match super::usable::equipped_check_cached(
                d, store, objects, items, item_dbc, true,
            ) {
                Err(reason) => Some(reason),
                Ok(matched) => super::usable::ammo_refusal(
                    matched.as_ref(),
                    store,
                    items,
                    |id| {
                        benilla_ui::frames::items::count_of(
                            &store.0,
                            objects,
                            id,
                            benilla_ui::frames::items::InventoryScope::CARRIED,
                        ) > 0
                    },
                    sub_classes,
                    item_dbc,
                ),
            };
            if let Some(reason) = refusal {
                debug!("ui_action: cast {spell_id} refused locally — equipped item ({reason:#x})");
                attempt.refuse(
                    &mut *press,
                    &mut *pending,
                    CastFail::local(spell_id, reason),
                    0,
                );
                return;
            }
        }
    }
    // A ranged-slot spell (`Attributes & 0x2`) needs a usable ranged item in slot 17 for the active
    // player (`0x80d47f`-`0x80d4e1`), else refusal `0x1c`.
    if let (Some(d), Some(store), true) = (def, ctx.rel.self_store, above_pick) {
        if d.attributes & 0x2 != 0 && !matches!(commit, CastCommit::Pet { .. }) {
            let usable = store
                .0
                .player_inv_slot(crate::items::EQUIPMENT_SLOT_RANGED)
                .is_some_and(|guid| {
                    guid != 0
                        && objects.object(guid).is_some_and(|o| {
                            o.type_mask() & 0x2 != 0 && super::usable::held_item_usable(o)
                        })
                });
            if !usable {
                let reason = benilla_protocol::messages::wotlk_cast_fail_shared(0x1c);
                debug!("ui_action: cast {spell_id} refused locally — no ranged item ({reason:#x})");
                attempt.refuse(
                    &mut *press,
                    &mut *pending,
                    CastFail::local(spell_id, reason),
                    0,
                );
                return;
            }
        }
    }
    // The finisher rung (`0x80d4e7`-`0x80d5fd`), above the attack pick: a finishing move
    // (`AttributesEx & 0x500000`) with no combo points on the cast's target refuses
    // `CASTER_AURASTATE` for a warrior (class byte 1, `0x80d57d`), else `NO_COMBO_POINTS`
    // (wire 0x16 and 0x4e); the caster's aura-262 waiver (`0x80d56a`) lifts it.
    if let (Some(d), Some(store), true) = (def, ctx.rel.self_store, above_pick) {
        if d.needs_combo_points() && ctx.combo_points == 0 {
            let waived = spells.is_some_and(|sp| {
                super::aura_waiver::aura_state_waived(ctx.self_owner_auras, &sp.catalog, d)
            });
            if !waived {
                let reason = if store.0.unit_class() == Some(CLASS_WARRIOR) {
                    benilla_protocol::messages::wotlk_cast_fail_shared(0x16)
                } else {
                    benilla_protocol::messages::wotlk_cast_fail_shared(0x4e)
                };
                debug!(
                    "ui_action: cast {spell_id} refused locally — no combo points ({reason:#x})"
                );
                attempt.refuse(
                    &mut *press,
                    &mut *pending,
                    CastFail::local(spell_id, reason),
                    0,
                );
                return;
            }
        }
    }
    // The cast attempt's attack pick: a spell of predicate, pressed while not attacking, goes
    // through the attack validator, which keeps a hostile selection or selects the nearest enemy.
    // It sits above the bind and the range gate, so an acquired target out of reach reads "Out of
    // range.".
    if let Some(held) = hold.filter(|_| above_pick) {
        let engaged = self_player.single().is_ok_and(|(_, engaged, _)| engaged);
        if let Some(d) = def.filter(|d| d.initiates_combat() && !engaged) {
            debug!("ui_action: cast {spell_id} holds for the attack pick");
            let held = HeldCast {
                count,
                search: pick_searches(d),
                ..held
            };
            // The pick runs the target setter, whose signals its listeners hear before the rungs below it run (`0x80d661` -> `0x72bdb0` -> `0x524bf0`, then `0x80d6ad`).
            if press.raises_at_step() {
                press.attack_pick(LadderRest {
                    spell_id,
                    commit,
                    bound_object,
                    hold: Some(held),
                    candidate: ctx.selection_guid,
                    owner_casts: false,
                    count,
                    from: Rung::AttackPick,
                });
            } else {
                held_for_pick.0 = Some(held);
            }
            return;
        }
    }
    // The target resolve picks the wire target from the spell's targeting constraints, never the
    // raw selection. A caller-bound GameObject skips the walk, as the cast attempt's resolve takes
    // a passed guid pair.
    let mut pending_word = None;
    let mut item_target = None;
    let mut item_picked = false;
    let mut corpse_target = None;
    let mut deferred_refusal = None;
    let explicit_object = match commit {
        CastCommit::Item { on_object, .. } => on_object,
        CastCommit::Spell | CastCommit::Pet { .. } => bound_object,
    };
    let candidates = cast_target::CastCandidates {
        selection: ctx.selection_guid,
        caster: ctx.self_guid,
        // Read live at the press: the two hand slots' streamed items plus slot 15's raw guid.
        hands: cast_target::equipped_hands(ctx.rel.self_store, objects, items, item_dbc),
    };
    let target = match explicit_object {
        Some(_) => None,
        None => {
            match cast_target::resolve_cast_target(def, &candidates, ctx.auto_self_cast, &ctx.rel) {
                cast_target::CastWireTarget::SelfImplicit => None,
                cast_target::CastWireTarget::Unit(guid) => Some(guid),
                cast_target::CastWireTarget::Corpse(guid, bit) => {
                    corpse_target = Some(bit);
                    Some(guid)
                }
                // The equipped-item pick is already bound and commits in the item shape; it is no unit, so the range gate skips it (`0x80c28b`).
                cast_target::CastWireTarget::Item { guid, picked } => {
                    item_target = Some(guid);
                    item_picked = picked;
                    None
                }
                cast_target::CastWireTarget::Targeting(word) => {
                    // The cursor comes up, after the validator, so the word parks until the rungs
                    // pass. The pending-cast block (item guid included) survives the cursor, so the
                    // commit rides the word.
                    pending_word = Some(word);
                    None
                }
                // The resolve (`0x80d727`) and its refusals run below the range and inhibit checks (`0x80d6ad`,
                // `0x80d6d1`), so this parks until they pass: a stunned press with no target reads the stun.
                cast_target::CastWireTarget::Refused(reason) => {
                    deferred_refusal = Some(reason);
                    None
                }
            }
        }
    };
    // The range gate (the unit-target check → the range check, before the commit): a too-close shot
    // never reaches the sheath snap. Only the selection is tested; a self-bind is distance 0.
    if let Some(d) = def {
        if target.is_some() && target == ctx.selection_guid && target != ctx.self_guid {
            let row = spells.and_then(|s| s.ranges.get(d.range_index));
            let range = match corpse_target {
                Some(_) => corpse_range(ctx.range, d.is_helpful()),
                None => ctx.range,
            };
            if let Some(reason) = range.refusal(d, row, spell_mods) {
                debug!("ui_action: cast {spell_id} refused locally — range ({reason:#x})");
                attempt.refuse(
                    &mut *press,
                    &mut *pending,
                    CastFail::local(spell_id, reason),
                    0,
                );
                return;
            }
        }
    }
    // ── The validator ──
    //
    // Not-ready: an item press queries (use-spell, entry) and refuses 0x28, a spell press queries
    // (spell, 0) and refuses 0x3c. The GCD rides the same query, matched on
    // `StartRecoveryCategory`. Local, because the server's NOT_READY fail clears the running GCD.
    // The arena legs, the inhibit check's first (`0x739650`).
    if let Some(reason) = def.and_then(|d| validator::cast_arena_refusal(d, in_arena)) {
        debug!("ui_action: cast {spell_id} refused locally — the arena legs ({reason:#x})");
        attempt.refuse(
            &mut *press,
            &mut *pending,
            CastFail::local(spell_id, reason),
            0,
        );
        return;
    }
    let queried_item = match commit {
        CastCommit::Item { entry, .. } => entry,
        CastCommit::Spell | CastCommit::Pet { .. } => 0,
    };
    if cooldowns.not_ready(spell_id, queried_item, def, now) {
        debug!("ui_action: cast {spell_id} refused locally — not ready (the validator's rung 1)");
        attempt.refuse(
            &mut *press,
            &mut *pending,
            CastFail::local(spell_id, commit.not_ready_reason()),
            0,
        );
        return;
    }
    // The power gate (spells only: the item fork jumps past it): the power check `0x8017e0`
    // ([`super::usable::can_afford`]), refusing 0x4d. Local, because vmangos accepts the cast and
    // its NO_POWER fail clears the running GCD.
    if !commit.is_item() {
        if let (Some(d), Some(store)) = (def, ctx.rel.self_store) {
            if !super::usable::can_afford(d, store, spell_mods, predicted, cost) {
                debug!("ui_action: cast {spell_id} refused locally — not enough power (0x4d)");
                attempt.refuse(
                    &mut *press,
                    &mut *pending,
                    CastFail::local(spell_id, 0x4d),
                    0,
                );
                return;
            }
        }
    }
    // The effect loop and the spell-in-progress leg, between power and crowd control.
    if let Some(d) = def {
        let item = match commit {
            CastCommit::Item { entry, .. } => entry,
            CastCommit::Spell | CastCommit::Pet { .. } => 0,
        };
        if let Err(leg) = effect_legs(inhibit, d, item, ctx, spells) {
            leg.refuse(&attempt, press, pending, spell_id);
            return;
        }
    }
    // The validator's six crowd-control arms sit above its mounted block: a stunned mounted
    // caster reads the stun.
    let self_fields = ctx.rel.self_store.map(|s| &s.0);
    if let Some(reason) = validator::cast_cc_refusal(
        self_fields.map_or(0, |f| f.unit_flags()),
        self_fields.and_then(|f| f.unit_health()),
        // The charm arm refuses only when someone else holds the charm.
        self_fields
            .and_then(|f| f.unit_charmed_by())
            .is_some_and(|charmer| Some(charmer) != ctx.self_guid),
        def,
        // The exemption scan reads the caster's aura spell ids.
        &mut |aura_types: &[u32]| {
            let Some(d) = def else {
                return benilla_formats::CcExemption::default();
            };
            let ids = || {
                ctx.self_auras
                    .into_iter()
                    .flat_map(|t| t.iter().map(|a| a.spell_id))
            };
            let catalog = spells.as_ref().map(|s| &s.catalog);
            aura_types
                .iter()
                .map(|&ty| {
                    benilla_formats::cc_exemption(d, ids(), ty, |id| {
                        catalog.and_then(|c| c.get(id))
                    })
                })
                // The reference takes the first rejection and stops; exempt only on an accepted
                // match.
                .reduce(|a, b| if a.mechanic != 0 || a.exempt { a } else { b })
                .unwrap_or_default()
        },
    ) {
        let (reason, mechanic) = reason;
        debug!(
            "ui_action: cast {spell_id} refused locally — crowd control ({reason:#x}, \
             mechanic {mechanic:?})"
        );
        let fail = match mechanic {
            Some(m) => CastFail {
                arg: Some(m),
                ..CastFail::local(spell_id, reason)
            },
            None => CastFail::local(spell_id, reason),
        };
        attempt.refuse(&mut *press, &mut *pending, fail, 0);
        return;
    }
    // The cast-time getter's caster facts (`0x7ff180`): the casting unit's pet number, the active
    // player's spell skill and ranged slot.
    let cast_caster = def.map(|d| {
        crate::spell::unit_cast_facts(
            d,
            spell_id,
            ctx.rel.self_store.map_or(0, |s| s.0.unit_pet_number()),
            objects.player_store(),
            pet_guid,
            skill_lines,
            spells.map(|s| &s.catalog),
            &|g| objects.object(g),
            Some(items),
        )
    });
    let prelude = match inhibit_legs(
        spell_id,
        def,
        ctx,
        spells,
        spell_mods,
        area_gate,
        false,
        cast_caster.as_ref(),
        inhibit,
    ) {
        Ok(prelude) => prelude,
        Err((reason, arg)) => {
            let fail = match arg {
                Some(arg) => CastFail {
                    arg: Some(arg),
                    ..CastFail::local(spell_id, reason)
                },
                None => CastFail::local(spell_id, reason),
            };
            attempt.refuse(&mut *press, &mut *pending, fail, 0);
            return;
        }
    };
    // The place legs (`0x739650`), after the area leg.
    if let Some(reason) = def.and_then(|d| area_gate.place_refusal(d)) {
        debug!("ui_action: cast {spell_id} refused locally — the place leg ({reason:#x})");
        attempt.refuse(
            &mut *press,
            &mut *pending,
            CastFail::local(spell_id, reason),
            0,
        );
        return;
    }
    // The battleground, raid and tame legs, the inhibit check's last.
    if let Some(Err(leg)) = def.map(|d| map_legs(inhibit, d, ctx)) {
        leg.refuse(&attempt, press, pending, spell_id);
        return;
    }
    // The attempt's click, past the range and crowd-control rungs and above the target resolve, the cursor and the send (`0x80d6de`-`0x80d70f`).
    press.cast_sound(CastSound::of_attempt(def, commit, objects, items));
    // A picked hand still in its trade window asks first and the cast is released (`0x80ca9f`-`0x80cb23`); the slot-15 fallback never asks (`0x80cae2`).
    if let (Some(item), true, (Some(confirm), bound_trade)) =
        (item_target, item_picked, trade_confirm)
    {
        if bound_trade(item) {
            debug!("ui_action: cast {spell_id} on {item:#x} ends its trade window — confirm first");
            confirm.parked = Some((spell_id, item));
            // Its signal inside the cast, after the pending cast's release (`0x80cb0f`, `0x80cb23`).
            crate::frames::action::signals::SignalSink::fire(
                press,
                "END_BOUND_TRADEABLE",
                vec![benilla_ui::script::ScriptValue::Str("spellenchant".into())],
            );
            return;
        }
    }
    // The deferred no-bind refusal: every rung passed and nothing bound.
    if let Some(reason) = deferred_refusal {
        debug!("ui_action: cast {spell_id} refused locally — the cast-arm tail ({reason:#x})");
        attempt.refuse(
            &mut *press,
            &mut *pending,
            CastFail::local(spell_id, reason),
            0,
        );
        return;
    }
    // The deferred cursor entry: every rung passed, the cursor waits for its click.
    if let Some(word) = pending_word {
        debug!("ui_action: cast {spell_id} awaits its click — targeting cursor up ({word:#06x})");
        ground.enter(spell_id, commit, word);
        ground.count_at_commit(count);
        pending.mark_went(count);
        // The cursor's arm runs the selection update (`0x80d806`), arms a focus repick
        // (`0x80d8e5`), then runs the attempt's repeat tail (`0x80d8f6` -> `0x80d983`).
        press.selection();
        press.targeting_repick();
        let tail = SendTail {
            spell_id,
            caster: None,
            visuals: false,
            attack_at: None,
            now,
            attempt: true,
            count,
        };
        if press.raises_at_step() {
            press.tail(tail);
        } else {
            finish_send(
                tail,
                spells,
                objects,
                (self_player, &*pending, swing),
                (modal, mode_auto, true),
                ecs,
                commands,
                auto_repeat,
                queued_melee,
                cooldowns,
                spell_mods,
                press,
            );
        }
        return;
    }
    // The send's rank pick (`0x53d9d0`), first in the send: a cast at a unit the caster may assist
    // goes out at the rank the unit can take, and everything from here names that rank.
    let pressed = spell_id;
    let spell_id = match (commit, target, explicit_object, item_target, ranks, spells) {
        (CastCommit::Spell, Some(unit), None, None, Some(ranks), Some(spells)) => {
            let is_self = ctx.self_guid == Some(unit);
            let store = if is_self {
                ctx.rel.self_store
            } else {
                ctx.rel.target_store
            };
            match store.filter(|_| ctx.rel.assistable(is_self)) {
                Some(store) => {
                    let summoner = store.0.unit_summoned_by().and_then(|g| objects.object(g));
                    rank_pick::pick_among(spell_id, &spells.catalog, ranks, &store.0, summoner)
                }
                None => spell_id,
            }
        }
        _ => spell_id,
    };
    if spell_id != pressed {
        debug!("ui_action: cast {pressed} goes out as {spell_id}, the rank its target takes");
    }
    // The send's bound-target check (`0x803500`, `0x80ae35`), ahead of the visuals' sheath snap (`0x7fa301`) and stand; it appends the target guid whatever its type (`0x80adc0`-`0x80ae1b`).
    let object_target = explicit_object.or(target);
    let send_def = spells.and_then(|s| s.catalog.get(spell_id));
    let send_attempt = attempt.with(send_def, spell_id);
    // Then the levels of a bound item (`0x80ae84`).
    let level_refusal = || {
        let item = item_target?;
        item_level::refusal(send_def, item, commit.is_item(), objects, items)
    };
    if let Some(reason) =
        send_target_refusal(send_def, spells, ctx, object_target).or_else(level_refusal)
    {
        debug!(
            "ui_action: cast {spell_id} refused locally — the send's target or item check ({reason:#x})"
        );
        send_attempt.refuse(
            &mut *press,
            &mut *pending,
            CastFail::local(spell_id, reason),
            object_target.unwrap_or(0),
        );
        // `0x80c8a3` ignores the send's refusal and returns true (`0x80c8ad`), so `0x80d72f` runs the attempt tail (`0x80d8ef`-`0x80d9fa`).
        pending.mark_went(count);
        let tail = SendTail {
            spell_id,
            // `0x80cd3e`: an owner-cast pet spell runs the tail as the owner.
            caster: casts_as_pet(commit, send_def),
            visuals: false,
            attack_at: target,
            now,
            attempt: true,
            count,
        };
        if press.raises_at_step() {
            press.tail(tail);
        } else {
            finish_send(
                tail,
                spells,
                objects,
                (self_player, &*pending, swing),
                (modal, mode_auto, ground.script_active()),
                ecs,
                commands,
                auto_repeat,
                queued_melee,
                cooldowns,
                spell_mods,
                press,
            );
        }
        return;
    }
    // The pending send's stand, dismount and unshift go out ahead of the cast.
    let stands = prelude.stand && press.raises_at_step();
    let cancel_auras = prelude.send(commands, ecs, press);
    // The send's flying leg (`0x80afe3`-`0x80b0ae`), after the mount and form steps.
    if let (Some(d), Some(store)) = (send_def, ctx.rel.self_store) {
        let caster = crate::spell::unit_cast_facts(
            d,
            spell_id,
            store.0.unit_pet_number(),
            objects.player_store(),
            pet_guid,
            skill_lines,
            spells.map(|s| &s.catalog),
            &|g| objects.object(g),
            Some(items),
        );
        if flying_refusal(
            d,
            store,
            ctx.self_move_flags,
            prelude.dismount,
            !prelude.cancel_form.is_empty(),
            spells,
            spell_mods,
            &caster,
        ) {
            debug!("ui_action: cast {spell_id} refused locally — flying (0x2e)");
            // The form's cancel (`0x80af88`) goes out before the flying refusal (`0x80afe3`).
            press.cancel_auras(cancel_auras);
            send_attempt.refuse(
                &mut *press,
                &mut *pending,
                CastFail::local(spell_id, 0x2e),
                object_target.unwrap_or(0),
            );
            pending.mark_went(count);
            let tail = SendTail {
                spell_id,
                caster: casts_as_pet(commit, send_def),
                visuals: false,
                attack_at: target,
                now,
                attempt: true,
                count,
            };
            if press.raises_at_step() {
                press.tail(tail);
            } else {
                finish_send(
                    tail,
                    spells,
                    objects,
                    (self_player, &*pending, swing),
                    (modal, mode_auto, ground.script_active()),
                    ecs,
                    commands,
                    auto_repeat,
                    queued_melee,
                    cooldowns,
                    spell_mods,
                    press,
                );
            }
            return;
        }
    }
    // Every commit files its record (`0x80cda8`), so a `UNIT_SPELLCAST_SENT` listener reads it: the pet's caster is the pet, an item use's the item (`0x805fc0`), else the player.
    let record = crate::spell::PendingRecord {
        target: object_target.unwrap_or(0),
        ..match commit {
            CastCommit::Item {
                entry, item_guid, ..
            } => crate::spell::PendingRecord {
                item: Some(entry),
                ..crate::spell::PendingRecord::player(spell_id, count, item_guid)
            },
            CastCommit::Pet { caster } => crate::spell::PendingRecord {
                pet: true,
                ..crate::spell::PendingRecord::player(spell_id, count, caster)
            },
            _ => crate::spell::PendingRecord::player(spell_id, count, ctx.self_guid.unwrap_or(0)),
        }
    };
    let caster = match commit {
        CastCommit::Pet { caster } => Some(caster),
        _ => None,
    };
    // Spell and item sends join the tail raising `SENT` for the active player, not the pet (`0x80b2dc` -> `0x80b348`, `0x80b514`).
    let player_commit = !matches!(commit, CastCommit::Pet { .. });
    let send = SendCommit {
        stands,
        cancel_auras,
        packet: SendPacket::Attempt {
            commit,
            explicit_object,
            item_target,
            target,
            corpse: corpse_target,
        },
        sent: player_commit.then_some(object_target),
        record,
        on_next_swing,
        tail: SendTail {
            spell_id,
            caster,
            visuals: true,
            attack_at: target,
            now,
            attempt: false,
            count,
        },
        tail_at_step: player_commit,
    };
    pending.mark_went(count);
    if send.waits_for_its_prelude() {
        press.send_commit(send);
        return;
    }
    if let Some(tail) = commit_send(send, ecs, commands, pending, queued_melee, press, ground) {
        finish_send(
            tail,
            spells,
            objects,
            (self_player, &*pending, swing),
            (modal, mode_auto, ground.script_active()),
            ecs,
            commands,
            auto_repeat,
            queued_melee,
            cooldowns,
            spell_mods,
            press,
        );
    }
}

/// The pending send's packet, built from what the ladder or the cursor's click bound.
#[derive(Clone, Copy, Debug, PartialEq)]
enum SendPacket {
    /// The attempt's own send: a caller-bound GameObject, the equipped item, a corpse, or the unit.
    Attempt {
        commit: CastCommit,
        explicit_object: Option<u64>,
        item_target: Option<u64>,
        target: Option<u64>,
        corpse: Option<benilla_protocol::messages::CorpseTarget>,
    },
    /// The targeting cursor's commit, at what its click bound.
    Cursor {
        commit: CastCommit,
        bound: TargetedBind,
    },
}

impl SendPacket {
    /// The cast send: one targets block, two opcodes.
    fn command(self, spell_id: u32, count: u8) -> ClientCommand {
        match self {
            Self::Attempt {
                commit,
                explicit_object,
                item_target,
                target,
                corpse,
            } => match commit {
                CastCommit::Spell => match (explicit_object, item_target, corpse) {
                    // A lock opener bound by its click; the target bind's GameObject arm fills it.
                    (Some(go_guid), _, _) => ClientCommand::CastSpellGameObject {
                        count,
                        spell_id,
                        go_guid,
                    },
                    // The item leg, bound by the equipped-item auto-pick.
                    (None, Some(item_guid), _) => ClientCommand::CastSpellItem {
                        count,
                        spell_id,
                        item_guid,
                    },
                    // The target bind's corpse arm: the corpse bit and its guid.
                    (None, None, Some(bit)) => ClientCommand::CastSpellCorpse {
                        count,
                        spell_id,
                        target: bit,
                        corpse_guid: target.unwrap_or(0),
                    },
                    (None, None, None) => ClientCommand::CastSpell {
                        count,
                        spell_id,
                        target,
                    },
                },
                CastCommit::Item {
                    bag_index,
                    slot,
                    item_guid,
                    on_object,
                    ..
                } => ClientCommand::UseItem {
                    count,
                    bag_index,
                    slot,
                    spell_id,
                    item_guid,
                    target: match (on_object, item_target, target, corpse) {
                        (Some(go), _, _, _) => UseItemTarget::Object(go),
                        (None, Some(item), _, _) => UseItemTarget::Item(item),
                        (None, None, Some(unit), Some(bit)) => UseItemTarget::Corpse(bit, unit),
                        (None, None, Some(unit), None) => UseItemTarget::Unit(unit),
                        (None, None, None, _) => UseItemTarget::SelfImplicit,
                    },
                },
                // The pet's casts take `CastLadder::send_pet`, never this ladder.
                CastCommit::Pet { caster } => ClientCommand::PetCastSpell {
                    count,
                    pet_guid: caster,
                    spell_id,
                    target: target.map_or(UseItemTarget::SelfImplicit, UseItemTarget::Unit),
                },
            },
            Self::Cursor { commit, bound } => match commit {
                // The same targets block under either opcode; one builder per bind. The pet's commit takes `commit_pet`.
                CastCommit::Spell | CastCommit::Pet { .. } => match bound {
                    TargetedBind::Dest(dest) => ClientCommand::CastSpellAtDest {
                        count,
                        spell_id,
                        dest,
                    },
                    TargetedBind::Source(src) => ClientCommand::CastSpellAtSource {
                        count,
                        spell_id,
                        src,
                    },
                    TargetedBind::Item(item_guid) => ClientCommand::CastSpellItem {
                        count,
                        spell_id,
                        item_guid,
                    },
                    TargetedBind::TradeItem => {
                        ClientCommand::CastSpellTradeItem { count, spell_id }
                    }
                    // The right-click OPEN_LOCK packet: the target bind's GameObject arm fills both.
                    TargetedBind::Object(go_guid) => ClientCommand::CastSpellGameObject {
                        count,
                        spell_id,
                        go_guid,
                    },
                    TargetedBind::Unit(unit_guid) => ClientCommand::CastSpell {
                        count,
                        spell_id,
                        target: Some(unit_guid),
                    },
                    TargetedBind::Corpse(corpse_guid, target) => ClientCommand::CastSpellCorpse {
                        count,
                        spell_id,
                        target,
                        corpse_guid,
                    },
                    TargetedBind::Glyph(_) => ClientCommand::CastSpellGlyph { count, spell_id },
                },
                CastCommit::Item {
                    bag_index,
                    slot,
                    item_guid,
                    ..
                } => ClientCommand::UseItem {
                    count,
                    bag_index,
                    slot,
                    spell_id,
                    item_guid,
                    target: bound_target(bound),
                },
            },
        }
    }
}

/// The pending send from its form drop on (`0x80324d`): the aura cancels (`0x803458`), `SENT` and the packet (`0x80b556`, `0x80b4ee`), the record and the tail, at a step after the drop's listeners.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SendCommit {
    /// The prelude queued a stand at the step, which goes out ahead of the packet (`0x80aed6`).
    stands: bool,
    /// The form's auras the drop cancels, sent after its listeners; empty when the drop did not raise at a step (the prelude sent them).
    cancel_auras: Vec<u32>,
    packet: SendPacket,
    /// `UNIT_SPELLCAST_SENT`'s unit, for a send that raises it.
    sent: Option<Option<u64>>,
    record: crate::spell::PendingRecord,
    /// An on-next-swing spell (`Attributes & 0x404`) also queues on the melee slot.
    on_next_swing: bool,
    tail: SendTail,
    /// The tail waits for `SENT`'s listeners at its own step.
    tail_at_step: bool,
}

impl SendCommit {
    /// The send comes after the stand (`0x80aed6`) and the form drop's listeners (`0x80af88` ->
    /// `0x721d89`), so this waits at its step for either.
    fn waits_for_its_prelude(&self) -> bool {
        self.stands || !self.cancel_auras.is_empty()
    }
}

/// [`SendCommit`] in place: the tail it owes now, or `None` when the tail waits at its step.
fn commit_send(
    send: SendCommit,
    ecs: &mut Commands,
    commands: &NetCommands,
    pending: &mut crate::spell::PendingCast,
    queued_melee: &mut crate::spell::QueuedMeleeSpell,
    press: &mut crate::frames::cast::PressSignals,
    ground: &mut super::targeting::SpellTargeting,
) -> Option<SendTail> {
    for &spell_id in &send.cancel_auras {
        let _ = commands.0.send(ClientCommand::CancelAura { spell_id });
    }
    let SendTail {
        spell_id,
        caster,
        count,
        ..
    } = send.tail;
    stop_for_cast(ecs, caster, spell_id);
    if let Some(target) = send.sent {
        press.sent(spell_id, target);
    }
    let _ = commands.0.send(send.packet.command(spell_id, count));
    // The cursor's own send clears its pending cast once the packet goes out (`0x80b4f6`), after a deferred stand or form drop's listeners.
    if matches!(send.packet, SendPacket::Cursor { .. }) {
        ground.clear();
    }
    pending.file(send.record);
    if send.on_next_swing {
        queued_melee.arm(spell_id, count);
    }
    // After `UNIT_SPELLCAST_SENT` (`0x80b556`) the rest runs at the raise's step, once its listeners have run: the start visuals (`0x80b573`) and the GCD arm (`0x80b583`).
    if send.tail_at_step && press.raises_at_step() {
        press.tail(send.tail);
        return None;
    }
    Some(send.tail)
}

/// The send's commit at its step, after its stand and its form drop's listeners, with the `World` lent: its edges queue behind it on `ui`.
pub(crate) fn run_send_commit(
    In(send): In<SendCommit>,
    mut ladder: CastLadder,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    let tail = commit_send(
        send,
        &mut ladder.ecs,
        &ladder.commands,
        ladder.pending.as_mut(),
        ladder.queued_melee.as_mut(),
        &mut ladder.press,
        ladder.ground.as_mut(),
    );
    if let Some(tail) = tail {
        ladder.finish_send(tail);
    }
    ladder.press.defer(&mut ui);
}

/// What the cast send owes after `SENT` (`0x80b556`): the start visuals and the GCD arm (`0x80b573`, `0x80b583`), then the attempt's attack and repeat tail (`0x80d8ef`-`0x80d9fa`), each after the listeners before it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SendTail {
    spell_id: u32,
    /// The pet's guid for a pet commit, `None` the player.
    caster: Option<u64>,
    /// The trade-slot click sends with its visuals hidden (`0x80c62c`).
    visuals: bool,
    /// The unit the send named, which the attack tail starts the swing at.
    attack_at: Option<u64>,
    now: Instant,
    /// The attempt's attack and repeat tail alone, after the GCD arm's signals.
    attempt: bool,
    /// The attempt's record count, which the sent cast state keeps (`0x8053cd`).
    count: u8,
}

/// The send's tail at its step, with the `World` lent: the press's edges it raises queue behind it on `ui`.
pub(crate) fn run_send_tail(
    In(tail): In<SendTail>,
    mut ladder: CastLadder,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    ladder.finish_send(tail);
    ladder.press.defer(&mut ui);
}

/// A cast attempt's rungs below a raising step, the cursor's stop (`0x80d3ce`, `0x8054f0`) or the attack pick (`0x80d661`), run after its listeners against the unit it holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LadderRest {
    spell_id: u32,
    commit: CastCommit,
    bound_object: Option<u64>,
    hold: Option<HeldCast>,
    candidate: Option<u64>,
    /// A pet's cast whose owner is the unit the ladder reads (`AttributesEx6 & 0x40000`).
    owner_casts: bool,
    /// The attempt's record count, taken at its top (`0x80cda8`).
    count: u8,
    /// The rung the rest enters at.
    from: Rung,
}

/// A refused cast's finish (`0x8054f0`): the `modalNextSpell` chain (`0x80551e`-`0x80559a`)
/// at the held record's target (`0x805587`-`0x805595`, 0 = the selection) behind the caster gate
/// with `unit` casting it (`0x80558d`), the record's release (`0x8055a2`), then the selection
/// update (`0x8055b5`) when the count is nonzero, at the press's step ahead of the attempt tail.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RefusalFinish {
    pub(crate) spell_id: u32,
    pub(crate) cast_count: u8,
    /// The record's caster unit guid (`[record+0x10]`): `0x808b5e` resolves it to end and finish.
    pub(crate) caster: u64,
    pub(crate) unit: Option<u64>,
    /// The caster gate (`0x805501`-`0x805518`): the chain needs it, the selection update also the count (`0x8055ab`).
    pub(crate) gate: bool,
    /// The record's bound target guid (`[record+0x30]`), 0 for the selection.
    pub(crate) target: u64,
}

/// The pending record a cast attempt files at its top (`0x80cda8`), by commit kind.
pub(crate) fn attempt_record(
    commit: CastCommit,
    spell_id: u32,
    count: u8,
    caster: Option<u64>,
    target: u64,
) -> crate::spell::PendingRecord {
    match commit {
        CastCommit::Item {
            entry, item_guid, ..
        } => crate::spell::PendingRecord {
            target,
            item: Some(entry),
            ..crate::spell::PendingRecord::player(spell_id, count, item_guid)
        },
        CastCommit::Pet { caster: pet } => crate::spell::PendingRecord {
            target,
            pet: true,
            ..crate::spell::PendingRecord::player(spell_id, count, pet)
        },
        CastCommit::Spell => crate::spell::PendingRecord {
            target,
            ..crate::spell::PendingRecord::player(spell_id, count, caster.unwrap_or(0))
        },
    }
}

/// One cast attempt's refusal site: the record `0x80cda8` files, the `0x808200` tail (`0x808b5e`,
/// `0x7fecc0`) and the finish behind it (`0x8054f0`).
#[derive(Clone, Copy)]
struct Attempt<'a> {
    def: Option<&'a benilla_formats::SpellDisplay>,
    commit: CastCommit,
    spell_id: u32,
    count: u8,
    caster: Option<u64>,
    gate: bool,
}

impl<'a> Attempt<'a> {
    /// The same attempt once the send's rank pick names the ranked spell.
    fn with(self, def: Option<&'a benilla_formats::SpellDisplay>, spell_id: u32) -> Self {
        Self {
            def,
            spell_id,
            ..self
        }
    }

    fn tail(&self, target: u64) -> crate::frames::cast::RefusalTail {
        crate::frames::cast::RefusalTail {
            caster: self.caster.unwrap_or(0),
            count: self.count,
            unit: casts_as_pet(self.commit, self.def),
            gate: self.gate,
            target,
        }
    }

    fn sink<'r, 'w>(
        &self,
        press: &'r mut crate::frames::cast::PressSignals<'w>,
        pending: &'r mut crate::spell::PendingCast,
        target: u64,
    ) -> RefusalAt<'r, 'w>
    where
        'a: 'r,
    {
        RefusalAt {
            press,
            pending,
            record: attempt_record(self.commit, self.spell_id, self.count, self.caster, target),
            tail: self.tail(target),
            def: self.def,
        }
    }

    /// Refuse `fail` at this attempt's record (`0x808200`): the record filed, the line and end,
    /// then the finish.
    fn refuse(
        &self,
        press: &mut crate::frames::cast::PressSignals,
        pending: &mut crate::spell::PendingCast,
        fail: crate::frames::action::CastFail,
        target: u64,
    ) {
        crate::frames::action::CastRefusals::refuse(&mut self.sink(press, pending, target), fail);
    }
}

/// A [`CastRefusals`] sink that files the attempt's record and queues its finish with each refusal.
struct RefusalAt<'a, 'w> {
    def: Option<&'a benilla_formats::SpellDisplay>,
    press: &'a mut crate::frames::cast::PressSignals<'w>,
    pending: &'a mut crate::spell::PendingCast,
    record: crate::spell::PendingRecord,
    tail: crate::frames::cast::RefusalTail,
}

impl crate::frames::action::CastRefusals for RefusalAt<'_, '_> {
    fn refuse(&mut self, fail: crate::frames::action::CastFail) {
        // `0x808200` closes the macro's global-cooldown casts (`0x8085b1`).
        self.press.macro_refused(self.def);
        if self.tail.caster == 0 {
            self.press.refuse(fail);
            return;
        }
        let finished = crate::spell::PendingRecord {
            spell_id: fail.spell_id,
            ..self.record
        };
        self.pending.file(finished);
        self.press.refuse_cast(fail, self.tail);
        self.press.finish_refused(RefusalFinish {
            spell_id: fail.spell_id,
            cast_count: self.tail.count,
            caster: self.tail.caster,
            unit: self.tail.unit,
            gate: self.tail.gate,
            target: self.tail.target,
        });
    }
}

/// The attempt's rest at its step, with the `World` lent: its edges queue behind it on `ui`.
pub(crate) fn run_ladder_rest(
    In(rest): In<LadderRest>,
    targeting: cast_target::CastTargeting,
    mut ladder: CastLadder,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    match rest.commit {
        CastCommit::Pet { caster } => {
            let ctx = targeting.pet_context(caster, rest.candidate, rest.owner_casts);
            let from = Some((rest.from, rest.count));
            ladder.send_pet_from(rest.spell_id, &ctx, caster, from);
        }
        commit => {
            let ctx = targeting.context_at(cast_target::Aim::Unit(rest.candidate));
            ladder.send_bound(
                rest.spell_id,
                &ctx,
                commit,
                rest.bound_object,
                rest.hold,
                Some((rest.from, rest.count)),
                false,
            );
        }
    }
    ladder.press.defer(&mut ui);
}

/// The attack pick at its own step (`0x80d661` -> `0x72bdb0`): the setter's tail fires inside it (`0x524bf0`), the rungs below follow as a step; a failed pick ends the attempt (`0x80d67c`).
pub(crate) fn attack_pick_step(world: &mut World, rest: LadderRest) {
    let Some(held) = rest.hold else {
        return;
    };
    let (picked, setter_rest) = crate::target::hold_setter_rest(world, |world| {
        world.run_system_cached_with(run_attack_pick, held)
    });
    let picked = match picked {
        Ok(picked) => picked,
        Err(e) => {
            crate::frames::cast::step_ran(Err(e), "a cast attempt's attack pick");
            None
        }
    };
    // The tail, then the setter's rest (`0x524f59`-`0x524f98`), ahead of the attempt's rest.
    crate::target::setter_tail(world, setter_rest);
    if picked.is_none() {
        // `0x80d671`: the failed pick's release.
        crate::frames::cast::macro_refused_in_world(world, held.spell_id);
    }
    if let Some(unit) = picked {
        // The rest goes on at the unit the pick bound into the attempt's guid argument (`0x80d65e`), whatever the setter's listeners select.
        world
            .get_resource_or_init::<crate::ui_host::script::live::UiEvents>()
            .cast_edge(crate::frames::cast::CastBarEdge::LadderRest(LadderRest {
                hold: None,
                candidate: Some(unit),
                ..rest
            }));
    }
}

/// The pick, its signals and lines queued in turn on `ui` ahead of the rest it gates.
fn run_attack_pick(
    In(held): In<HeldCast>,
    mut attack: crate::frames::action::AttackPress,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) -> Option<u64> {
    attack.pick_for_cast(held, &mut crate::frames::lua_api::calls::StepSink(&mut ui))
}

/// The send's tail: the start visuals and the GCD arm with its signals (`0x80b573`, `0x805d70`, `0x805ec3`), then [`attempt_tail`] after those listeners when the press raises at its step.
#[allow(clippy::too_many_arguments)]
fn finish_send(
    tail: SendTail,
    spells: Option<&Spells>,
    objects: &Objects,
    us: MeleeUs,
    combat: (Option<u32>, bool, bool),
    ecs: &mut Commands,
    commands: &NetCommands,
    auto_repeat: &mut AutoRepeatActive,
    queued_melee: &mut crate::spell::QueuedMeleeSpell,
    cooldowns: &mut crate::spell::Cooldowns,
    spell_mods: &crate::spell::SpellModifiers,
    press: &mut crate::frames::cast::PressSignals,
) {
    let def = spells.and_then(|s| s.catalog.get(tail.spell_id));
    if !tail.attempt {
        let SendTail {
            spell_id,
            caster,
            visuals,
            now,
            count,
            ..
        } = tail;
        if visuals {
            start_sent_cast(ecs, caster, spell_id, count, false);
        }
        // The GCD arms at send; a failed cast result clears it.
        if let Some(d) = def {
            let caster_fields = match caster {
                Some(pet) => objects.object(pet),
                None => objects.player_object(),
            };
            let armed =
                cooldowns.start_gcd(spell_id, d, now, spell_mods, cast_speed(caster_fields));
            debug!("spell: the send of {spell_id} finishes after its SENT (GCD armed: {armed})");
            // An armed start signals after the send's events (`0x805ec3`, `0x805ed1`).
            if armed {
                press.cooldown_start(d.cooldown_on_event());
                // The attempt's tail runs once the start's listeners have (`0x80d72c`).
                if press.raises_at_step() {
                    press.tail(SendTail {
                        attempt: true,
                        ..tail
                    });
                    return;
                }
            }
        }
    }
    let channel = objects
        .player_object()
        .map_or(0, |f| f.unit_channel_spell());
    attempt_tail(
        tail,
        def,
        spells,
        (us, channel),
        combat,
        ecs,
        commands,
        auto_repeat,
        queued_melee,
        press,
    );
}

/// The attempt's tail after its send: the auto-attack start (`0x80d8ef`-`0x80d983`), then the repeat arm (`0x80d99b`) or a running wand repeat's end (`0x80d9b7`-`0x80d9fa`).
#[allow(clippy::too_many_arguments)]
fn attempt_tail(
    tail: SendTail,
    def: Option<&benilla_formats::SpellDisplay>,
    spells: Option<&Spells>,
    (us, channel): (MeleeUs, u32),
    (modal, mode_auto, targeting): (Option<u32>, bool, bool),
    ecs: &mut Commands,
    commands: &NetCommands,
    auto_repeat: &mut AutoRepeatActive,
    queued_melee: &mut crate::spell::QueuedMeleeSpell,
    press: &mut crate::frames::cast::PressSignals,
) {
    let SendTail {
        spell_id,
        caster,
        attack_at,
        ..
    } = tail;
    let (self_player, pending, swing) = us;
    // Both combat-entry legs gate on no active spell targeting cursor (`0x80d8ef`, `0x80d945`).
    if !targeting {
        // Leg 1 (`0x80d8fc`-`0x80d940`): a spell that initiates auto-attack (`0x404` or
        // `AttributesEx & 0x200`) enters combat mode (`0x72c2b0` when `!in_melee` at `0x80d935`)
        // and starts the melee swing (`0x6e2610` at `0x80d940`).
        if let (Some(d), Some(guid), None) = (def, attack_at, caster) {
            if d.initiates_auto_attack() {
                if let Ok((e, engaged, sent)) = self_player.single() {
                    let attacking = engaged || sent;
                    if !attacking {
                        debug!("ui_action: cast {spell_id} initiates auto-attack at {guid:#x}");
                        if !mode_auto && modal.is_some() {
                            ecs.queue(move |world: &mut World| {
                                // `0x72c2b0` hands the enter whether the target differs from the
                                // locked one (`0x72c2f0`-`0x72c2fa`), the exit bit's condition.
                                let differs = world
                                    .get_resource::<crate::target::Selection>()
                                    .is_none_or(|s| s.guid != Some(guid));
                                crate::spell::auto_combat::enter(world, guid, differs);
                            });
                        }
                        let read = crate::units::creature_anim::MeleeRead {
                            attacking,
                            seen: swing,
                            cast_skip: crate::spell::cast_interrupted_by_combat(
                                Some(pending),
                                channel,
                                spells,
                            ),
                            ranged_cast: crate::spell::ranged_cast_pending(Some(pending), spells),
                        };
                        crate::units::creature_anim::start_attack_local(
                            e,
                            guid,
                            read,
                            None,
                            None,
                            false,
                            auto_repeat,
                            ecs,
                            &mut *press,
                        );
                    }
                }
            }
        }
        // Leg 2 (`0x80d94e`-`0x80d97e`): casting the modal auto-ranged spell itself while not in
        // combat mode (`0x5140e0`) presses the attack icon at its target (`0x72c2b0`).
        if caster.is_none() && modal == Some(spell_id) {
            if let Ok((_, engaged, sent)) = self_player.single() {
                if !(mode_auto || engaged || sent) {
                    ecs.queue(move |world: &mut World| {
                        crate::frames::action::attack_icon_in_world(world, attack_at);
                    });
                }
            }
        }
    }
    // `AttributesEx2 & 0x20` (`0x80d983`): the caster, when it is us, repeats this spell: `START_AUTOREPEAT_SPELL`, then the melee swing ends (`0x800a2e`, `0x800a5d`).
    if def.is_some_and(|d| d.auto_repeat()) {
        if caster.is_none() {
            if let Ok((e, engaged, sent)) = self_player.single() {
                ecs.entity(e)
                    .insert(crate::units::creature_anim::AutoRepeatArmed);
                let changed = auto_repeat.set(spell_id, &mut *press);
                if changed {
                    // The melee leave's gate: the attack-target test or the swing-sent flag (`0x6d5f8c`-`0x6d5f9c`).
                    let gate = engaged || sent || swing.sent;
                    crate::units::creature_anim::stop_attack_local(
                        gate,
                        None,
                        ecs,
                        queued_melee,
                        commands,
                    );
                }
            }
        }
        return;
    }
    // Any other cast ends a running repeat whose spell needs a wand (`0x80d9e3`, `0x80d9ec`): the repeat cancel with its send (`0x807560`), so Auto Shot survives.
    if let Some(cached) = auto_repeat.0 {
        if spells
            .and_then(|s| s.catalog.get(cached))
            .is_some_and(|d| d.requires_wand())
        {
            debug!("ui_action: cast {spell_id} cancels the running wand repeat {cached}");
            let self_e = self_player.single().ok().map(|(e, ..)| e);
            crate::units::creature_anim::cancel_auto_repeat_local(
                self_e,
                auto_repeat,
                ecs,
                commands,
                &mut *press,
            );
        }
    }
}

/// Queues the send's stops ([`crate::units::vehicle::stop_for_cast`]): they run after this system,
/// and their move reports leave after the cast's packet.
pub(crate) fn stop_for_cast(ecs: &mut Commands, caster: Option<u64>, spell_id: u32) {
    ecs.queue(move |world: &mut World| {
        crate::units::vehicle::stop_for_cast(world, caster, spell_id)
    });
}

/// The pet's cooldown start at its cast send (`0x80ac90`'s tail): its GCD signals (`0x805ec3`-`0x805eda`) then `tail`'s attempt tail (`0x80c8ad` -> `0x80d8ef`), fired as `ecs` applies.
pub(crate) fn start_pet_gcd(
    ecs: &mut Commands,
    spell_id: u32,
    mods: crate::spell::SpellModifiers,
    speed: f32,
    tail: Option<SendTail>,
) {
    let now = Instant::now();
    ecs.queue(move |world: &mut World| {
        if world.contains_resource::<crate::frames::pet::PetBar>() {
            let armed = world.resource_scope(|world, mut bar: Mut<crate::frames::pet::PetBar>| {
                let d = world
                    .get_resource::<crate::frames::action::Spells>()
                    .and_then(|s| s.catalog.get(spell_id));
                d.and_then(|d| {
                    bar.cooldowns
                        .start_gcd(spell_id, d, now, &mods, speed)
                        .then(|| d.cooldown_on_event())
                })
            });
            if let Some(on_hold) = armed {
                if let Some(mut ui) =
                    world.get_resource_mut::<crate::ui_host::script::live::UiEvents>()
                {
                    crate::frames::action::signals::cooldown_site(
                        &mut ui,
                        on_hold,
                        crate::frames::action::signals::Tail::Pet,
                    );
                }
                crate::ui_host::script::live::fire_handler_events(world);
            }
        }
        if let Some(tail) = tail {
            world
                .get_resource_or_init::<crate::ui_host::script::live::UiEvents>()
                .cast_edge(crate::frames::cast::CastBarEdge::SendTail(tail));
            crate::ui_host::script::live::fire_handler_events(world);
        }
    });
}

/// A caster's `UNIT_MOD_CAST_SPEED`, the GCD arm's haste factor (`0x805e09`); 1.0 before it streams.
pub(crate) fn cast_speed(caster: Option<&benilla_protocol::messages::ObjectFields>) -> f32 {
    caster.and_then(|f| f.unit_mod_cast_speed()).unwrap_or(1.0)
}

/// A local refusal: its reason and the word it names.
type Refusal = (u8, Option<u32>);

/// Which auras the caster may remove from `rel`'s target: the attack check (`0x729740`) first,
/// then the assist check (`0x7293d0`), as `0x803770`-`0x8037a7` asks them. No faction data leaves it
/// to the server.
fn dispel_stance(rel: &cast_target::TargetRelations, is_self: bool) -> Stance {
    if is_self {
        Stance::Assist
    } else if rel.factions.is_none() || rel.self_store.is_none() {
        Stance::Unknown
    } else if rel.attackable(false) {
        Stance::Attack
    } else if rel.assistable(false) {
        Stance::Assist
    } else {
        Stance::Neither
    }
}

/// `0x803500` at the send (`0x80ae35`): the object target guid (`0x80adc0`-`0x80ae1b`) as a unit, its aura states (waived by aura 262, `0x72aaf0`) and aura spells (no waiver), then AttributesEx 0x100 and the dispel leg, with the caster listed for implicit target 1 (`0x80357a`).
fn send_target_refusal(
    def: Option<&benilla_formats::SpellDisplay>,
    spells: Option<&Spells>,
    ctx: &cast_target::CastContext,
    target: Option<u64>,
) -> Option<u8> {
    let d = def?;
    let spells = spells?;
    let target_unit = target.and_then(|guid| {
        let is_self = ctx.self_guid == Some(guid);
        // Only the selection or our own player resolves to a unit (`0x80ae06`'s unit-only lookup).
        if !is_self && ctx.selection_guid != Some(guid) {
            return None;
        }
        let store = if is_self {
            ctx.rel.self_store
        } else {
            ctx.rel.target_store
        }?;
        store.0.is_unit().then_some((
            store,
            if is_self {
                ctx.self_auras
            } else {
                ctx.target_auras
            },
        ))
    });
    let caster = ctx.rel.self_store.map(|s| (s, ctx.self_auras));
    let mut waived =
        || super::aura_waiver::aura_state_waived(ctx.self_owner_auras, &spells.catalog, d);
    // The resolved target is `rel`'s target or the caster, the two stores taken above.
    let stance = |_: &benilla_session::net::ObjectStore, is_caster: bool| {
        let is_self = is_caster || (ctx.self_guid.is_some() && target == ctx.self_guid);
        dispel_stance(&ctx.rel, is_self)
    };
    validator::cast_target_refusal(
        d,
        spells.at(ctx.difficulty),
        target.is_some(),
        target_unit,
        caster,
        &mut waived,
        stance,
    )
}

/// The send's flying leg (`0x80afe3`-`0x80b0ae`): a flying caster (`movement & 0x2000000`) whose
/// mount display field is set while its copy is gone or held for passengers (`0x80affc`-`0x80b018`),
/// or whose form was suppressed (`0x80b01a`), refuses `SPELL_FAILED_MOVING` (shared `0x2e`) for a
/// channeled spell (`AttributesEx & 0x44`) with `ChannelInterruptFlags & 0x18` (`0x80b027`), or a
/// spell with `InterruptFlags & 0x1`, not auto-repeat (`AttributesEx2 & 0x20`), with a cast time
/// (`0x80b081` -> `0x7ff180`) or `AuraInterruptFlags & 0x18` (`0x80b08d`).
#[allow(clippy::too_many_arguments)]
fn flying_refusal(
    d: &benilla_formats::SpellDisplay,
    store: &benilla_session::net::ObjectStore,
    move_flags: crate::units::creature_anim::move_flags::MoveFlags,
    copy_gone: bool,
    suppressed: bool,
    spells: Option<&Spells>,
    spell_mods: &crate::spell::SpellModifiers,
    cast_caster: &crate::spell::CastTimeCaster,
) -> bool {
    use crate::units::creature_anim::move_flags;
    if !move_flags.intersects(move_flags::FLYING) {
        return false;
    }
    let mounted = store.0.unit_mount_field() > 0
        && (copy_gone || store.0.unit_mount_copy() == 0 || store.0.unit_mount_held());
    if !(mounted || suppressed || store.0.unit_form_suppressed()) {
        return false;
    }
    if d.attributes_ex & 0x44 != 0 && d.channel_interrupt_flags & 0x18 != 0 {
        return true;
    }
    if d.interrupt_flags & 0x1 == 0 || d.auto_repeat() {
        return false;
    }
    let has_time = spells.is_some_and(|s| s.cast_time(d, spell_mods, cast_caster, false) > 0);
    has_time || d.aura_interrupt_flags & 0x18 != 0
}

/// What the inhibit check (`0x739650`) reads besides the cast context and the book.
#[derive(SystemParam)]
struct InhibitReads<'w, 's> {
    clock: Option<Res<'w, crate::frames::minimap::ClientGameTime>>,
    factions: Option<Res<'w, crate::target::Factions>>,
    reputations: Option<Res<'w, benilla_session::net::Reputations>>,
    map: crate::frames::items::ArenaMap<'w>,
    names: Option<Res<'w, crate::units::names::NameCache>>,
    families: Option<Res<'w, crate::frames::pet_stats::PetFamilyTables>>,
    /// Each unit's client-side sheath state (`[unit+0xb5c]`).
    drivers: Query<'w, 's, &'static crate::units::creature_anim::AnimDriver>,
}

/// One cast's view of [`InhibitReads`], its casting unit and what that unit and its pet know.
struct Inhibit<'a> {
    reads: &'a InhibitReads<'a, 'a>,
    objects: &'a Objects<'a, 'a>,
    items: &'a Items,
    actions: Option<&'a crate::frames::action::PlayerActions>,
    skill_lines: Option<&'a benilla_formats::SkillLineCatalog>,
    pet_book: &'a [benilla_protocol::messages::PetActionEntry],
    /// Whether the casting unit (`0x80d6d1`, `ctx.self_guid`) is our player rather than the pet.
    is_self: bool,
}

impl Inhibit<'_> {
    /// Whether the pet `pet` knows `spell_id` or a higher rank of it (`0x7260e0`, `0x726160`).
    fn pet_knows(
        &self,
        pet: &benilla_protocol::ObjectFields,
        spell_id: u32,
        spells: &Spells,
    ) -> bool {
        let known = |s: u32| {
            self.pet_book.iter().any(|w| w.action() == s)
                && spells.catalog.get(s).is_some_and(|d| d.in_pet_book())
        };
        if known(spell_id) {
            return true;
        }
        let Some(lines) = self.skill_lines else {
            return false;
        };
        match self.family_lines(pet) {
            Some(family) => lines.pet_higher_rank_known(spell_id, family, known),
            None => lines.higher_rank_known_by(
                spell_id,
                pet.unit_race().unwrap_or(0),
                pet.unit_class().unwrap_or(0),
                known,
            ),
        }
    }

    /// The two skill lines of the pet's creature family, `None` without a cached creature record.
    fn family_lines(&self, pet: &benilla_protocol::ObjectFields) -> Option<[u32; 2]> {
        let entry = pet.object_entry().filter(|&e| e != 0)?;
        let record = self.reads.names.as_deref()?.creature_record(entry)?;
        let families = &self.reads.families.as_deref()?.families;
        families.get(record.pet_family).map(|f| f.skill_lines)
    }

    /// The pet-learn test (`0x720b30`): whether the pet has an ability row for `spell_id`, `None`
    /// while a table it reads is not here.
    fn pet_can_learn(
        &self,
        pet: &benilla_protocol::ObjectFields,
        spell_id: u32,
        spells: &Spells,
    ) -> Option<bool> {
        if spells.catalog.get(spell_id).is_none() {
            return Some(false);
        }
        let lines = self.skill_lines?;
        let entry = pet.object_entry().filter(|&e| e != 0);
        Some(match entry {
            // A creature's family lines; an unanswered record is not judged.
            Some(entry) => {
                let record = self.reads.names.as_deref()?.creature_record(entry)?;
                let families = &self.reads.families.as_deref()?.families;
                families
                    .get(record.pet_family)
                    .is_some_and(|f| lines.pet_ability(spell_id, f.skill_lines).is_some())
            }
            None => lines
                .ability(
                    spell_id,
                    pet.unit_race().unwrap_or(0),
                    pet.unit_class().unwrap_or(0),
                )
                .is_some(),
        })
    }

    /// Whether the casting unit knows `spell_id` or a higher rank of it: our book for us, the pet
    /// book for our pet, nothing for another unit (`0x7260e0`).
    fn caster_knows(
        &self,
        unit: &benilla_protocol::ObjectFields,
        spell_id: u32,
        spells: &Spells,
    ) -> bool {
        if !self.is_self {
            return self.pet_knows(unit, spell_id, spells);
        }
        let Some(actions) = self.actions else {
            return false;
        };
        actions.spells.contains(&spell_id)
            || self.skill_lines.is_some_and(|lines| {
                lines.higher_rank_known(
                    spell_id,
                    unit.unit_race().unwrap_or(0),
                    unit.unit_class().unwrap_or(0),
                    &actions.spells,
                )
            })
    }
}

/// A leg's refusal: a UI error line (`0x5216f0`), a cast failure (`0x808200`), or both in turn.
struct LegRefusal {
    line: Option<benilla_ui::frames::action::errors::UiError>,
    reason: Option<u8>,
}

impl LegRefusal {
    fn fail(reason: u8) -> Self {
        Self {
            line: None,
            reason: Some(reason),
        }
    }

    /// The line, then the quiet `DONT_REPORT` failure (`0x739a96`, `0x73a4ee`).
    fn reported(line: benilla_ui::frames::action::errors::UiError) -> Self {
        Self {
            line: Some(line),
            reason: Some(benilla_protocol::messages::wotlk_cast_fail_shared(0x1b)),
        }
    }

    fn refuse(
        self,
        attempt: &Attempt,
        press: &mut crate::frames::cast::PressSignals,
        pending: &mut crate::spell::PendingCast,
        spell_id: u32,
    ) {
        debug!(
            "ui_action: cast {spell_id} refused locally — an inhibit leg ({:?}, {:?})",
            self.reason,
            self.line.as_ref().map(|l| l.key),
        );
        if let Some(line) = self.line {
            crate::frames::action::signals::SignalSink::line(press, line);
        }
        if let Some(reason) = self.reason {
            attempt.refuse(press, pending, CastFail::local(spell_id, reason), 0);
        }
    }
}

/// The legs between power and crowd control (`0x7397d0`-`0x7399dd`): the loop over the three
/// effects, then our spell-in-progress bit.
fn effect_legs(
    inhibit: &Inhibit,
    d: &benilla_formats::SpellDisplay,
    item_entry: u32,
    ctx: &cast_target::CastContext,
    spells: Option<&Spells>,
) -> Result<(), LegRefusal> {
    use benilla_ui::frames::action::errors::UiError;
    let Some(unit) = ctx.rel.self_store.map(|s| &s.0) else {
        return Ok(());
    };
    let held = unit.unit_charm().or_else(|| unit.unit_summon());
    for effect in 0..3 {
        // A learn of what the caster knows (`0x7397e5`-`0x739880`); one with no trigger spell
        // teaches the item's learn-trigger (6) spell.
        if d.effects[effect] == benilla_formats::SPELL_EFFECT_LEARN_SPELL {
            let taught = match d.effect_trigger_spell[effect] {
                0 => inhibit
                    .items
                    .template_cached(item_entry)
                    .and_then(|t| t.spells.iter().find(|s| s.trigger == 6))
                    .map_or(0, |s| s.spell_id),
                id => id,
            };
            if let Some(spells) =
                spells.filter(|s| taught != 0 && inhibit.caster_knows(unit, taught, s))
            {
                let name = spells
                    .catalog
                    .get(taught)
                    .map_or("UNKNOWN", |s| s.name.as_str());
                return Err(LegRefusal {
                    line: Some(UiError::s("ERR_SPELL_ALREADY_KNOWN_S", name)),
                    reason: None,
                });
            }
        }
        if let Some(reason) =
            validator::cast_control_refusal(d, effect, unit.unit_charm(), unit.unit_summon())
        {
            return Err(LegRefusal::fail(reason));
        }
        // A pet-targeted effect with no pet (`0x7398e2`, `0x739a4d`), and a pet learn the pet
        // cannot take or knows (`0x7398fd`-`0x739a96`).
        if !validator::targets_pet(d, effect) {
            continue;
        }
        let Some(pet) = held else {
            return Err(LegRefusal::fail(
                benilla_protocol::messages::wotlk_cast_fail_shared(0x54),
            ));
        };
        if d.effects[effect] != benilla_formats::SPELL_EFFECT_LEARN_SPELL {
            continue;
        }
        let (Some(pet), Some(spells)) =
            (inhibit.objects.object(pet).filter(|p| p.is_unit()), spells)
        else {
            continue;
        };
        let taught = d.effect_trigger_spell[effect];
        match inhibit.pet_can_learn(pet, taught, spells) {
            Some(false) => {
                return Err(LegRefusal::fail(
                    benilla_protocol::messages::wotlk_cast_fail_shared(0x6b),
                ))
            }
            Some(true) if inhibit.pet_knows(pet, taught, spells) => {
                return Err(LegRefusal::reported(UiError::s(
                    "ERR_PET_SPELL_ALREADY_KNOWN_S",
                    d.name.as_str(),
                )));
            }
            _ => {}
        }
    }
    // A living player's `PLAYER_FIELD_BYTES & 0x4` (`0x739992`-`0x7399b4`).
    if inhibit.is_self
        && unit.unit_health().is_some_and(|h| h > 0)
        && unit.player_field_flags() & 0x4 != 0
    {
        return Err(LegRefusal::fail(
            benilla_protocol::messages::wotlk_cast_fail_shared(0x69),
        ));
    }
    Ok(())
}

/// The inhibit check's last legs (`0x73a443`-`0x73a500`): battlegrounds, raid instances, and our
/// own failing tame.
fn map_legs(
    inhibit: &Inhibit,
    d: &benilla_formats::SpellDisplay,
    ctx: &cast_target::CastContext,
) -> Result<(), LegRefusal> {
    if let Some(reason) = validator::cast_map_refusal(d, inhibit.reads.map.instance_type()) {
        return Err(LegRefusal::fail(reason));
    }
    if inhibit.is_self
        && d.attributes_ex2 & 0x1_0000 != 0
        && ctx
            .rel
            .self_store
            .is_some_and(|s| s.0.player_field_flags() & 0x1 != 0)
    {
        return Err(LegRefusal::reported(crate::frames::pet::tame_failure_line(
            2,
        )));
    }
    Ok(())
}

/// The cast attempt's legs after crowd control (`0x739650`), on `ctx`'s caster, ours or the pet's:
/// sheath, mount-required, mounted, seated, time of day, water, moving, form, stealth, the caster
/// aura legs, reputation and the area, the first refusal ending it, else what the send does first.
#[allow(clippy::too_many_arguments)] // the caster's facts and the tables the legs read
fn inhibit_legs(
    spell_id: u32,
    def: Option<&benilla_formats::SpellDisplay>,
    ctx: &cast_target::CastContext,
    spells: Option<&Spells>,
    spell_mods: &crate::spell::SpellModifiers,
    area_gate: &crate::game_world::area::CastAreaGate,
    fights_mounted: bool,
    cast_caster: Option<&crate::spell::CastTimeCaster>,
    inhibit: &Inhibit,
) -> Result<CastPrelude, Refusal> {
    if let Some(d) = def {
        // No driver yet is not judged.
        let sheathed = ctx
            .self_guid
            .and_then(|g| inhibit.objects.entity(g))
            .and_then(|e| inhibit.reads.drivers.get(e).ok())
            .is_some_and(|drv| drv.sheath_state() == Some(0));
        let mounted = ctx.rel.self_store.is_none_or(|s| s.0.unit_is_mounted());
        if let Some(reason) = validator::cast_sheath_refusal(d, sheathed)
            .or_else(|| validator::cast_unmounted_refusal(d, mounted))
        {
            debug!("ui_action: cast {spell_id} refused locally — sheath or mount ({reason:#x})");
            return Err((reason, None));
        }
    }
    let dismount = mounted_leg(
        spell_id,
        def,
        ctx.rel.self_store.map(|s| &s.0),
        fights_mounted,
        ctx.auto_dismount,
    )
    .map_err(|reason| (reason, None))?;
    let stand = seated_leg(spell_id, def, ctx.stand_state, ctx.auto_stand)
        .map_err(|reason| (reason, None))?;
    // The time-of-day legs (`0x739efc`); an unset clock is not judged.
    let now = inhibit.reads.clock.as_deref().and_then(|c| c.now());
    if let Some(reason) = def
        .zip(now)
        .and_then(|(d, t)| validator::cast_daytime_refusal(d, t.hour, t.minute))
    {
        debug!("ui_action: cast {spell_id} refused locally — time of day ({reason:#x})");
        return Err((reason, None));
    }
    // The water leg (`0x739f6a`): 0x50 "Cannot use while swimming" for mounts, Travel Form and food,
    // 0x58 "Can only use while swimming" for Aquatic Form.
    if let Some(reason) = validator::cast_water_refusal(ctx.self_swimming, def) {
        debug!("ui_action: cast {spell_id} refused locally — water side ({reason:#x})");
        return Err((reason, None));
    }
    // The moving leg (`0x73a042`): a cast-time press while moving refuses 0x2e.
    if let Some(d) = def {
        let cast_time = match (spells, cast_caster) {
            (Some(s), Some(c)) => s.cast_time(d, spell_mods, c, false),
            _ => 0,
        };
        if validator::cast_moving_refusal(ctx.self_move_flags, cast_time as u32, def) {
            debug!("ui_action: cast {spell_id} refused locally — moving (0x2e)");
            return Err((0x2e, None));
        }
    }
    let cancel_form = form_leg(
        spell_id,
        def,
        ctx.rel.self_store.map(|s| &s.0),
        ctx.auto_unshift,
        ctx.self_auras,
        spells,
    )
    .map_err(|reason| (reason, None))?;
    // The stealth leg (`0x73a13e` to `0x72bc20`), which a type-275 aura lifts (`0x72bc44`).
    if let Some(d) = def {
        let stealthed = ctx.rel.self_store.is_some_and(|s| s.0.unit_is_stealthed());
        if d.attributes & benilla_formats::ATTR_ONLY_STEALTHED != 0
            && !stealthed
            && !spells.is_some_and(|s| {
                super::aura_waiver::ignores_shapeshift(ctx.self_auras, &s.catalog, d)
            })
        {
            debug!("ui_action: cast {spell_id} refused locally — the stealth gate (0x57)");
            return Err((0x57, None));
        }
    }
    let prelude = CastPrelude {
        stand,
        dismount,
        cancel_form,
    };
    // The caster's aura states and aura spells (`0x73a169`-`0x73a2a1`), each waived by aura 262.
    if let (Some(d), Some(sp), Some(store)) = (def, spells, ctx.rel.self_store) {
        let mut waived =
            || super::aura_waiver::aura_state_waived(ctx.self_owner_auras, &sp.catalog, d);
        if let Some(reason) = validator::cast_aura_refusal(
            d,
            sp.at(ctx.difficulty),
            &store.0,
            ctx.self_auras,
            &mut waived,
        ) {
            debug!("ui_action: cast {spell_id} refused locally — a caster aura leg ({reason:#x})");
            return Err((reason, None));
        }
    }
    // The reputation leg (`0x73a2a4`), on our standing whoever casts; no tables, no verdict.
    let factions = inhibit.reads.factions.as_deref();
    if let (Some(d), Some(factions), Some(reputations)) =
        (def, factions, inhibit.reads.reputations.as_deref())
    {
        let standing = |faction: u32| {
            factions
                .catalog()
                .faction_row(faction)
                .map_or(0, |row| reputations.standing(row.rep_index))
        };
        if let Some(reason) = validator::cast_reputation_refusal(d, standing) {
            debug!("ui_action: cast {spell_id} refused locally — reputation ({reason:#x})");
            return Err((reason, None));
        }
    }
    // The area leg (`0x739650`), after the form and aura-state legs.
    if let Some((reason, area)) = def.and_then(|d| area_gate.refusal(d)) {
        debug!("ui_action: cast {spell_id} refused locally — the area leg ({reason:#x})");
        return Err((reason, area));
    }
    Ok(prelude)
}

/// The mounted block (`0x739e6a`, the send's `0x80aedb`): whether the send dismounts, or its refusal; a creature that fights mounted (`0x739e86`, `0x80aef8`) skips it.
fn mounted_leg(
    spell_id: u32,
    def: Option<&benilla_formats::SpellDisplay>,
    own: Option<&benilla_protocol::messages::ObjectFields>,
    fights_mounted: bool,
    auto_dismount: bool,
) -> Result<bool, u8> {
    // Unless `Attributes & 0x01000000`, a mounted caster the auto-dismount check refuses reads 0x39
    // "You are mounted"; any other dismounts at the send. The range gate runs first, so mounted and
    // out of range reads "Out of range.".
    let mounted = !fights_mounted && own.is_some_and(|f| f.unit_is_mounted());
    let dismount = validator::cast_mounted_refusal(mounted, def);
    if dismount && !auto_dismount {
        debug!("ui_action: cast {spell_id} refused locally — mounted (0x39)");
        return Err(0x39);
    }
    Ok(dismount)
}

/// The seated block (`0x739eb8`, the send's `0x80ae90`): whether the send stands, or its refusal.
fn seated_leg(
    spell_id: u32,
    def: Option<&benilla_formats::SpellDisplay>,
    stand_state: u8,
    auto_stand: bool,
) -> Result<bool, u8> {
    // Unless `Attributes & 0x08000000`, a seated caster the auto-stand check refuses reads 0x3e
    // "You have to be standing"; any other stands at the send.
    let stand = def.is_none_or(|d| d.attributes & 0x0800_0000 == 0) && stand_state != 0;
    if stand && !auto_stand {
        debug!("ui_action: cast {spell_id} refused locally — seated (0x3e)");
        return Err(0x3e);
    }
    Ok(stand)
}

/// The form leg (`0x72bac0`): the form's auras the send cancels, or its refusal.
fn form_leg(
    spell_id: u32,
    def: Option<&benilla_formats::SpellDisplay>,
    own: Option<&benilla_protocol::messages::ObjectFields>,
    auto_unshift: bool,
    auras: Option<&UnitAuras>,
    spells: Option<&Spells>,
) -> Result<Vec<u32>, u8> {
    // Needs-a-form always refuses, "Can't do that while shapeshifted" only when the auto-unshift
    // check does; otherwise the send leaves the form. A mount spell leaves a form that changes the
    // model too, a stance-flagged one included (`0x721da0`, `0x726f30`).
    let Some(d) = def else {
        return Ok(Vec::new());
    };
    let mut cancel_form = false;
    let form = own.map_or(0, |f| f.unit_shapeshift_form());
    let form_flags = spells
        .and_then(|s| s.forms.get(&u32::from(form)))
        .map_or(0, |f| f.flags);
    if let Some(refusal) = d.form_refusal(form, form_flags) {
        // Each of the four refusals passes when an aura of type 275 names the spell (`0x7283a0`).
        let waived =
            spells.is_some_and(|s| super::aura_waiver::ignores_shapeshift(auras, &s.catalog, d));
        if !waived {
            if matches!(refusal, benilla_formats::FormRefusal::OnlyShapeshift) || !auto_unshift {
                let reason = refusal.reason();
                debug!("ui_action: cast {spell_id} refused locally — the form gate ({reason:#x})");
                return Err(reason);
            }
            cancel_form = true;
        }
    }
    if d.effect_apply_aura
        .contains(&benilla_formats::SPELL_AURA_MOUNTED)
        && (validator::is_shapeshifted(form, form_flags)
            || (form != 0 && own.is_some_and(|f| f.unit_displayid() != f.unit_native_displayid())))
        && auto_unshift
    {
        cancel_form = true;
    }
    Ok(match (cancel_form, auras, spells) {
        (true, Some(auras), Some(spells)) => {
            crate::frames::shapeshift::form_auras(form, auras, &spells.catalog)
        }
        _ => Vec::new(),
    })
}

/// What the pending send does ahead of the cast (`0x80ac90`), in its order.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CastPrelude {
    pub(crate) stand: bool,
    pub(crate) dismount: bool,
    /// The form's auras to cancel.
    pub(crate) cancel_form: Vec<u32>,
}

impl CastPrelude {
    /// Stand at a step (`0x80aed6`), dismount, then the form drop at a step, its aura cancels returned for the send's own step after the drop's listeners (`0x80324d` before `0x803458`); with no step queue they go out here.
    #[must_use]
    pub(crate) fn send(
        &self,
        net: &NetCommands,
        ecs: &mut Commands,
        press: &mut crate::frames::cast::PressSignals,
    ) -> Vec<u32> {
        if self.stand {
            // In its turn, before the tail records the cast the setter would refuse on.
            ecs.queue(crate::player::stand_up);
        }
        if self.dismount {
            debug!("ui_action: the cast dismounts first (CMSG_CANCEL_MOUNT_AURA)");
            let _ = net.0.send(ClientCommand::CancelMountAura);
            crate::units::entities::queue_drop_own_mount(ecs);
        }
        let at_step = press.raises_at_step();
        for &spell_id in &self.cancel_form {
            debug!("ui_action: the cast leaves the form first ({spell_id})");
            press.form_cancel(spell_id);
            if !at_step {
                let _ = net.0.send(ClientCommand::CancelAura { spell_id });
            }
        }
        if at_step {
            self.cancel_form.clone()
        } else {
            Vec::new()
        }
    }
}

/// The send's cast start (`0x80b573`): a caster holding no cast state takes a hidden one of the
/// sent spell and starts its precast, ahead of the server's start (`0x8053cd`). `caster` is the
/// pet's guid, `None` the player; `aimed` when the send flies a trajectory aim, whose instant
/// missile cast takes no state (`0x8053d6`, set at `0x80a09a`).
pub(crate) fn start_sent_cast(
    ecs: &mut Commands,
    caster: Option<u64>,
    spell_id: u32,
    count: u8,
    aimed: bool,
) {
    ecs.queue(move |world: &mut World| {
        let guid = caster.or(world
            .get_resource::<benilla_session::net::SelfGuid>()
            .and_then(|g| g.0));
        let Some(entity) = guid.and_then(|g| {
            world
                .get_resource::<benilla_session::net::GuidIndex>()
                .and_then(|i| i.0.get(&g).copied())
        }) else {
            return;
        };
        if world
            .get::<crate::units::creature_anim::Casting>(entity)
            .is_some()
            || (aimed && sends_trajectory(world, entity, spell_id))
        {
            return;
        }
        world
            .entity_mut(entity)
            .insert(crate::units::creature_anim::Casting {
                spell_id,
                // The state is the pending record, count and all (`0x8053cd`).
                cast_count: count,
                until: None,
                listed: true,
                hidden: true,
            });
        let seq = world
            .get_resource_mut::<crate::units::creature_anim::PlaySeq>()
            .map_or(0, |mut s| s.next());
        if let Some(mut events) =
            world.get_resource_mut::<Messages<crate::units::creature_anim::CastEvent>>()
        {
            events.write(crate::units::creature_anim::CastEvent {
                entity,
                spell_id,
                kind: crate::units::creature_anim::CastEventKind::Sent,
                cast_count: 0,
                seq,
            });
        }
        // The start visuals run here, ahead of the attempt's tail (`0x8053f8`).
        crate::units::creature_anim::draw_for_cast_start(world, entity, spell_id);
    });
}

/// The trajectory mark of a flown aim (`0x80a09a`): an instant cast whose visual has a missile
/// (`0x809fdf`, `0x80a065`); `0x7ff180` is called unclamped with is-pet the caster's pet number
/// (`0x809fcc`), so at or below zero is instant.
fn sends_trajectory(world: &World, caster: Entity, spell_id: u32) -> bool {
    let Some(spells) = world.get_resource::<Spells>() else {
        return false;
    };
    let Some(def) = spells.catalog.get(spell_id) else {
        return false;
    };
    let pet_number = world
        .get::<benilla_session::net::ObjectStore>(caster)
        .map_or(0, |s| s.0.unit_pet_number());
    let lookup = |guid: u64| world_object(world, guid);
    let cast_caster = crate::spell::unit_cast_facts(
        def,
        spell_id,
        pet_number,
        world_player_store(world),
        world
            .get_resource::<crate::frames::pet::PetBar>()
            .map_or(0, |b| b.spells.pet_guid),
        world
            .get_resource::<crate::frames::spellbook::SkillLines>()
            .map(|s| &*s.catalog),
        Some(&spells.catalog),
        &lookup,
        world.get_resource::<Items>(),
    );
    let no_mods = crate::spell::SpellModifiers::default();
    let mods = world
        .get_resource::<crate::spell::SpellModifiers>()
        .unwrap_or(&no_mods);
    let cast_ms = spells.cast_time(def, mods, &cast_caster, true);
    let missile = world
        .get_resource::<crate::units::creature_anim::SpellVisuals>()
        .and_then(|v| {
            v.0.stages(crate::units::creature_anim::spell_visual::spell_visual_id(
                def,
            ))
            .map(|s| s.missile_gate != 0)
        })
        .unwrap_or(false);
    cast_ms <= 0 && missile
}

/// Our active player's descriptor store in a bare world, the active-player lookup (`0x4d3790`,
/// type mask 0x10).
fn world_player_store(world: &World) -> Option<&benilla_session::net::ObjectStore> {
    let guid = world.get_resource::<benilla_session::net::SelfGuid>()?.0?;
    let &entity = world
        .get_resource::<benilla_session::net::GuidIndex>()?
        .0
        .get(&guid)?;
    let store = world.get::<benilla_session::net::ObjectStore>(entity)?;
    (store.0.object_type() == Some(benilla_protocol::messages::ObjectType::Player)).then_some(store)
}

/// A streamed object's fields by guid in a bare world, the object-pointer lookup (`0x4d4db0`).
fn world_object(world: &World, guid: u64) -> Option<&benilla_protocol::ObjectFields> {
    let &entity = world
        .get_resource::<benilla_session::net::GuidIndex>()?
        .0
        .get(&guid)?;
    world
        .get::<benilla_session::net::ObjectStore>(entity)
        .map(|store| &store.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frames::action::CastFail;
    use benilla_session::net::Reputations;
    use bevy::ecs::system::RunSystemOnce;
    use crossbeam_channel::Receiver;

    const HEARTHSTONE: u32 = 8690;
    const MOUNT: u32 = 470;
    /// The hearthstone's wire position on a fresh character: player array, backpack slot 1.
    const HEARTH_COMMIT: CastCommit = CastCommit::Item {
        bag_index: 255,
        slot: 24,
        entry: 6948,
        item_guid: HEARTH_GUID,
        on_object: None,
    };
    const HEARTH_GUID: u64 = 0x4000_0000_0000_0042;

    static EMPTY_REPUTATIONS: Reputations = Reputations(
        Vec::new(),
        Vec::new(),
        benilla_session::net::FactionSlots::ZERO,
    );

    /// A context with nothing selected: every rung that needs world state is inert.
    fn ctx() -> cast_target::CastContext<'static> {
        cast_target::CastContext {
            selection_guid: None,
            self_guid: Some(0x0000_0000_0000_0007),
            auto_self_cast: false,
            rel: cast_target::TargetRelations {
                target_store: None,
                target_owner_store: None,
                self_store: None,
                factions: None,
                reputations: &EMPTY_REPUTATIONS,
                types: Default::default(),
                group: Default::default(),
            },
            range: cast_target::RangeInputs::default(),
            self_auras: None,
            self_owner_auras: None,
            target_auras: None,
            difficulty: None,
            self_move_flags: crate::units::creature_anim::move_flags::MoveFlags::empty(),
            self_swimming: false,
            auto_dismount: true,
            stand_state: 0,
            auto_stand: true,
            auto_unshift: true,
            combo_points: 0,
        }
    }

    /// A World with exactly the resources [`CastLadder`] gathers and no `Spells`, so every rung
    /// that needs the spell's row is inert.
    fn world() -> (World, Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut world = World::new();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<Items>();
        world.init_resource::<benilla_session::net::GuidIndex>();
        world.init_resource::<crate::spell::PendingCast>();
        world.init_resource::<crate::spell::QueuedMeleeSpell>();
        world.init_resource::<crate::spell::Cooldowns>();
        world.init_resource::<crate::spell::SpellModifiers>();
        world.init_resource::<crate::frames::action::RefusalsSeen>();
        world.init_resource::<crate::frames::cast::PressEdges>();
        world.init_resource::<AutoRepeatActive>();
        world.init_resource::<crate::spell::SpellTargeting>();
        world.init_resource::<crate::spell::HeldForPick>();
        // A bare World has no message storage until it is asked for.
        (world, rx)
    }

    /// Plain `Spell.dbc` rows for `ids`: the not-ready rung reads the history only for a spell
    /// with a row (`0x8079bf`).
    fn plain_rows(world: &mut World, ids: &[u32]) {
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            ids.iter().map(|&id| (id, Default::default())).collect(),
        );
        world.insert_resource(spells);
    }

    /// Apply the waiting refusal edges as the press does (`0x808200`), so a refused cast's end runs.
    fn apply_refusals(world: &mut World) {
        world.init_resource::<crate::units::names::NameCache>();
        world.init_resource::<crate::frames::cast::UnitCasts>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<crate::ui_host::script::UiClock>();
        let refused = world
            .resource_mut::<crate::frames::cast::PressEdges>()
            .take_refused_edges();
        for edge in refused {
            crate::frames::cast::apply_edge(world, edge);
        }
        crate::ui_host::script::live::fire_handler_events(world);
    }

    fn send(world: &mut World, spell_id: u32, commit: CastCommit) {
        world
            .run_system_once(move |mut ladder: CastLadder| {
                ladder.send(spell_id, &ctx(), commit);
            })
            .expect("the ladder runs as a one-shot system");
        crate::frames::cast::PressEdges::run_tails(world);
    }

    fn send_at_go(world: &mut World, spell_id: u32, go_guid: u64) {
        world
            .run_system_once(move |mut ladder: CastLadder| {
                ladder.send_at_object(spell_id, &ctx(), go_guid);
            })
            .expect("the ladder runs as a one-shot system");
        crate::frames::cast::PressEdges::run_tails(world);
    }

    /// `0x80b4b4`: each send of an `AttributesEx7` `0x80` cast by the active mover puts its packet
    /// on the wire at once and leaves the move stop on the mover's queue for the movement update.
    #[test]
    fn a_stopping_casts_packet_leaves_ahead_of_the_movers_stop() {
        use crate::player::move_queue::MoveEvent;
        use benilla_formats::SpellDisplay;
        const ME: u64 = 0x1;
        const CART: u64 = 0xF150_0000_0000_0020;
        const STOPS: u32 = 100;

        let (mut world, rx) = world();
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                STOPS,
                SpellDisplay {
                    attributes_ex7: 0x80,
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        world.insert_resource(crate::units::vehicle::MoverGlobal(ME));
        world.init_resource::<crate::player::Player>();
        let queued = |world: &mut World| {
            let mut player = world.resource_mut::<crate::player::Player>();
            let events = player.driven.queue.take();
            events.into_iter().map(|q| q.event).collect::<Vec<_>>()
        };

        send(&mut world, STOPS, CastCommit::Spell);
        assert!(matches!(rx.try_recv(), Ok(ClientCommand::CastSpell { .. })));
        assert!(rx.try_recv().is_err(), "the stop is not on the wire yet");
        assert_eq!(queued(&mut world), [MoveEvent::Stop]);

        // The vehicle we drive: its own cast stops it, ours does not.
        world.resource_mut::<crate::units::vehicle::MoverGlobal>().0 = CART;
        send(&mut world, STOPS, CastCommit::Pet { caster: CART });
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::PetCastSpell { .. })
        ));
        assert_eq!(queued(&mut world), [MoveEvent::Stop]);
    }

    /// The cast attempt's dead rung: a corpse and a ghost (health 1, the `PLAYER_FLAGS` bit) are
    /// refused with 0x13 and no packet, after the profession intercept; `Attributes & 0x800000`
    /// waives it, and the Attack button's own entry takes the same rung.
    #[test]
    fn a_dead_or_ghost_caster_is_refused_as_dead_unless_the_spell_waives_it() {
        use benilla_formats::SpellDisplay;
        use benilla_protocol::ObjectFields;
        use benilla_session::net::ObjectStore;
        const PLAIN: u32 = 100;
        const WHILE_DEAD: u32 = 200;
        const PROFESSION: u32 = 300;
        const ATTACK: u32 = crate::frames::action::SPELL_ATTACK;

        let (mut world, rx) = world();
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (PLAIN, SpellDisplay::default()),
                (
                    WHILE_DEAD,
                    SpellDisplay {
                        attributes: benilla_formats::ATTR_CASTABLE_WHILE_DEAD,
                        ..Default::default()
                    },
                ),
                (
                    PROFESSION,
                    SpellDisplay {
                        effects: [benilla_formats::SPELL_EFFECT_TRADE_SKILL, 0, 0],
                        ..Default::default()
                    },
                ),
                // Attack's `Attributes` are `0x10`, no waiver.
                (
                    ATTACK,
                    SpellDisplay {
                        attributes: 0x10,
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        // Fields 22 health, 28 max health, 190 `PLAYER_FLAGS`. Leaked: the closure must be 'static.
        let leak = |pairs: &[(u16, u32)]| -> &'static ObjectStore {
            Box::leak(Box::new(ObjectStore(ObjectFields::from_pairs(pairs))))
        };
        let corpse = leak(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 0),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
        ]);
        let ghost = leak(&[
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 1),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            (benilla_protocol::field::FIELD_PLAYER_FLAGS, 0x10),
        ]);
        let press = |world: &mut World, spell_id: u32, store: &'static ObjectStore| {
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let base = ctx();
                    let with_store = cast_target::CastContext {
                        rel: cast_target::TargetRelations {
                            self_store: Some(store),
                            ..base.rel
                        },
                        ..base
                    };
                    ladder.send(spell_id, &with_store, CastCommit::Spell);
                })
                .expect("one-shot");
        };

        for (label, store) in [("corpse", corpse), ("ghost", ghost)] {
            press(&mut world, PLAIN, store);
            assert!(
                rx.try_recv().is_err(),
                "{label}: a refused press never sends"
            );
            assert_eq!(
                crate::frames::action::take_refusals(&mut world),
                vec![CastFail::local(PLAIN, 0x13)],
                "{label}: \"You are dead\""
            );
            press(&mut world, ATTACK, store);
            assert!(
                rx.try_recv().is_err(),
                "{label}: the Attack button sends nothing"
            );
            assert_eq!(
                crate::frames::action::take_refusals(&mut world),
                vec![CastFail::local(ATTACK, 0x13)],
                "{label}: the Attack button stops at the same rung"
            );
        }

        // The profession intercept comes first: the book opens, no error.
        press(&mut world, PROFESSION, ghost);
        assert!(
            world
                .resource::<crate::frames::cast::PressEdges>()
                .waiting()
                .contains(&crate::frames::cast::CastBarEdge::TradeSkillOpen(
                    PROFESSION
                )),
            "the open waits as the press's step"
        );
        assert!(crate::frames::action::take_refusals(&mut world).is_empty());

        press(&mut world, WHILE_DEAD, ghost);
        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::CastSpell { spell_id, .. }) if spell_id == WHILE_DEAD),
            "the castable-while-dead attribute waives the rung"
        );
        assert!(crate::frames::action::take_refusals(&mut world).is_empty());
    }

    /// The mounted block (`0x739e8f`): a mounted press the auto-dismount check allows sends
    /// `CMSG_CANCEL_MOUNT_AURA` ahead of the cast (the pending send, `0x80af40`); one it refuses
    /// reads 0x39 with no packet; the `Attributes & 0x01000000` spell casts in the saddle.
    #[test]
    fn a_seated_cast_stands_first_unless_auto_stand_refuses() {
        use benilla_protocol::ObjectFields;
        use benilla_session::net::{Embodied, ObjectStore, SelfPlayer};
        const SPELL: u32 = 100;
        let (mut world, rx) = world();
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(SPELL, benilla_formats::SpellDisplay::default())]
                .into_iter()
                .collect(),
        );
        world.insert_resource(spells);
        let fields = [
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_BYTES_1, 1),
        ];
        let seated: &'static ObjectStore =
            Box::leak(Box::new(ObjectStore(ObjectFields::from_pairs(&fields))));
        // Our own body, whose cast state the send's tail records after the stand.
        let me = ctx().self_guid.expect("a self guid");
        let body = world
            .spawn((
                SelfPlayer,
                Embodied,
                Transform::default(),
                ObjectStore(ObjectFields::from_pairs(&fields)),
            ))
            .insert(crate::player::LocalControl)
            .id();
        world.insert_resource(benilla_session::net::SelfGuid(Some(me)));
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(me, body);
        world.init_resource::<crate::player::Player>();
        for auto_stand in [true, false] {
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let base = ctx();
                    let seated_ctx = cast_target::CastContext {
                        rel: cast_target::TargetRelations {
                            self_store: Some(seated),
                            ..base.rel
                        },
                        stand_state: 1,
                        auto_stand,
                        ..base
                    };
                    ladder.send(SPELL, &seated_ctx, CastCommit::Spell);
                })
                .expect("one-shot");
            crate::frames::cast::PressEdges::run_tails(&mut world);
            world
                .resource_mut::<crate::spell::PendingCast>()
                .release_spell(SPELL);
            crate::frames::cast::PressEdges::run_tails(&mut world);
            let sent: Vec<_> = rx.try_iter().collect();
            let cast = sent.iter().any(|c| {
                matches!(
                    c,
                    ClientCommand::CastSpell {
                        spell_id: SPELL,
                        ..
                    }
                )
            });
            let stood = sent
                .iter()
                .any(|c| matches!(c, ClientCommand::StandStateChange { state: 0 }));
            assert_eq!((cast, stood), (auto_stand, auto_stand));
            // The stand is set ahead of the packet (`0x80aed6`, `0x80b4ee`).
            if auto_stand {
                assert!(
                    matches!(
                        sent.as_slice(),
                        [
                            ClientCommand::StandStateChange { state: 0 },
                            ClientCommand::CastSpell { .. }
                        ]
                    ),
                    "{sent:?}"
                );
            }
            assert_eq!(
                world
                    .get::<crate::units::creature_anim::Casting>(body)
                    .is_some(),
                auto_stand,
                "the cast's record follows the stand"
            );
            world
                .entity_mut(body)
                .remove::<crate::units::creature_anim::Casting>();
        }
    }

    /// The send stands its caster (`0x80aed6`) ahead of the cast's packet (`0x80b4ee`) and of its start
    /// visuals (`0x80b573`), and one whose client copy already stands (`0x80aeaa`) sends no second
    /// stand before the echo.
    #[test]
    fn a_seated_cast_stands_ahead_of_its_packet_and_its_visuals() {
        use crate::units::creature_anim::{CastEvent, Casting, MovementState, RepickCue};
        use benilla_protocol::ObjectFields;
        for commit in [CastCommit::Spell, HEARTH_COMMIT] {
            let (mut world, rx, me) = sender_world();
            world.insert_resource(crate::player::Player::default());
            world.entity_mut(me).insert((
                benilla_session::net::Embodied,
                crate::player::LocalControl,
                Transform::default(),
                MovementState {
                    stand_state: 1,
                    ..Default::default()
                },
                benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_BYTES_1, 1),
                ])),
            ));
            let press = |world: &mut World| {
                world.insert_resource(crate::spell::PendingCast::default());
                world.entity_mut(me).remove::<Casting>();
                world
                    .run_system_once(
                        move |mut ladder: CastLadder, player: Res<crate::player::Player>| {
                            let ctx = cast_target::CastContext {
                                stand_state: player.committed_stand_state(1),
                                ..ctx()
                            };
                            ladder.send(MOUNT, &ctx, commit);
                        },
                    )
                    .expect("the ladder runs as a one-shot system");
                crate::frames::cast::PressEdges::run_tails(world);
            };
            let sends = || -> Vec<bool> {
                rx.try_iter()
                    .filter_map(|c| match c {
                        ClientCommand::StandStateChange { state: 0 } => Some(true),
                        ClientCommand::CastSpell { .. } | ClientCommand::UseItem { .. } => {
                            Some(false)
                        }
                        _ => None,
                    })
                    .collect()
            };
            press(&mut world);
            assert_eq!(sends(), [true, false], "the stand, then the cast");
            assert_eq!(world.get::<MovementState>(me).unwrap().stand_state, 0);
            let stood = world.get::<RepickCue>(me).unwrap().stand;
            let started: Vec<_> = world
                .resource_mut::<Messages<CastEvent>>()
                .drain()
                .collect();
            assert_eq!(started.len(), 1);
            assert!(stood > 0 && stood < started[0].seq);

            press(&mut world);
            assert_eq!(sends(), [false], "it already stands");
        }
    }

    /// A cast its form refuses leaves the form first, unless the auto-unshift check says no.
    #[test]
    fn a_shapeshifted_cast_leaves_the_form_unless_auto_unshift_refuses() {
        use benilla_formats::SpellDisplay;
        use benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE;
        use benilla_protocol::ObjectFields;
        use benilla_session::net::ObjectStore;
        const SPELL: u32 = 100;
        const FORM_AURA: u32 = 27545;
        let (mut world, rx) = world();
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (
                    SPELL,
                    SpellDisplay {
                        attributes: 0x0001_0000,
                        ..Default::default()
                    },
                ),
                (
                    FORM_AURA,
                    SpellDisplay {
                        shapeshift_form: Some(15),
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        let shifted: &'static ObjectStore =
            Box::leak(Box::new(ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_BYTES_2, 15 << 24),
            ]))));
        let auras: &'static crate::units::unit_auras::UnitAuras =
            Box::leak(Box::new(crate::units::unit_auras::UnitAuras::of(
                1,
                &[(0, FORM_AURA, AURA_UPDATE_FLAG_CANCELABLE | 1)],
            )));
        for auto_unshift in [true, false] {
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let base = ctx();
                    let shifted_ctx = cast_target::CastContext {
                        rel: cast_target::TargetRelations {
                            self_store: Some(shifted),
                            ..base.rel
                        },
                        self_auras: Some(auras),
                        auto_unshift,
                        ..base
                    };
                    ladder.send(SPELL, &shifted_ctx, CastCommit::Spell);
                })
                .expect("one-shot");
            crate::frames::cast::PressEdges::run_tails(&mut world);
            world
                .resource_mut::<crate::spell::PendingCast>()
                .release_spell(SPELL);
            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            if auto_unshift {
                assert!(matches!(
                    sent.as_slice(),
                    [
                        ClientCommand::CancelAura {
                            spell_id: FORM_AURA
                        },
                        ClientCommand::CastSpell {
                            spell_id: SPELL,
                            ..
                        }
                    ]
                ));
            } else {
                assert!(sent.is_empty());
            }
        }
    }

    /// `0x7283a0`: the cast ladder's form leg (`0x72bac0`) and stealth leg (`0x72bc20`) each ask
    /// the type-275 waiver; a mask that misses the spell, another spell family or an unapplied
    /// effect keeps the refusal.
    #[test]
    fn aura_275_waives_the_cast_ladder_form_and_stealth_refusals() {
        use crate::units::unit_auras::UnitAuras;
        use benilla_formats::SpellDisplay;
        use benilla_protocol::ObjectFields;
        use benilla_session::net::ObjectStore;
        const SPELL: u32 = 100;
        const AURA: u32 = 2750;

        // Run one cast with the asked spell's form fields and an optional type-275 aura (flags):
        // `None` no aura, `Some(1)` applied effect 0, `Some(2)` effect 0's bit clear. The aura
        // spell is in `aura_family` with `mask` as its effect-0 family-flag word.
        let run = |attributes: u32,
                   stances_not: u32,
                   stances: u32,
                   form: u8,
                   aura_family: u32,
                   mask: u32,
                   aura_flags: Option<u8>|
         -> (Vec<ClientCommand>, Vec<CastFail>) {
            let (mut world, rx) = world();
            let asked = SpellDisplay {
                attributes,
                stances_not,
                stances,
                spell_family: 7,
                spell_family_flags: 1 << 5,
                ..Default::default()
            };
            let aura = SpellDisplay {
                spell_family: aura_family,
                effect_apply_aura: [275, 0, 0],
                effect_spell_class_mask: [[mask, 0, 0], [0; 3], [0; 3]],
                ..Default::default()
            };
            let mut spells = crate::frames::action::Spells::empty_for_tests();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [(SPELL, asked), (AURA, aura)].into_iter().collect(),
            );
            spells.forms.insert(
                1,
                benilla_formats::ShapeshiftForm {
                    flags: 0x400,
                    ..Default::default()
                },
            );
            // Form 2's row carries no flag: only `StancesNot` or bit 16 can refuse there.
            spells
                .forms
                .insert(2, benilla_formats::ShapeshiftForm::default());
            world.insert_resource(spells);
            let store: &'static ObjectStore =
                Box::leak(Box::new(ObjectStore(ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                    (
                        benilla_protocol::field::FIELD_UNIT_BYTES_2,
                        u32::from(form) << 24,
                    ),
                ]))));
            let auras: Option<&'static UnitAuras> = aura_flags.map(|flags| {
                let table: &'static UnitAuras =
                    Box::leak(Box::new(UnitAuras::of(1, &[(0, AURA, flags)])));
                table
            });
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let base = ctx();
                    let c = cast_target::CastContext {
                        rel: cast_target::TargetRelations {
                            self_store: Some(store),
                            ..base.rel
                        },
                        self_auras: auras,
                        auto_unshift: false,
                        ..base
                    };
                    ladder.send(SPELL, &c, CastCommit::Spell);
                })
                .expect("one-shot");
            crate::frames::cast::PressEdges::run_tails(&mut world);
            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            (sent, crate::frames::action::take_refusals(&mut world))
        };

        // (name, attributes, StancesNot, Stances, form, shared refusal reason)
        let cases = [
            ("StancesNot", 0, 0x2, 0, 2u8, 0x3d),
            (
                "Attributes bit 16 in a shapeshift",
                0x0001_0000,
                0,
                0,
                2,
                0x3d,
            ),
            ("form flag 0x400", 0, 0, 0, 1, 0x3d),
            ("Stances unshifted", 0, 0, 0x1, 0, 0x56),
            (
                "only stealthed",
                benilla_formats::ATTR_ONLY_STEALTHED,
                0,
                0,
                0,
                0x57,
            ),
        ];
        for (name, attributes, stances_not, stances, form, reason) in cases {
            let refused_local = [CastFail::local(SPELL, reason)];
            let (sent, refused) = run(attributes, stances_not, stances, form, 7, 1 << 5, None);
            assert!(sent.is_empty(), "{name}: no aura sends nothing");
            assert_eq!(refused, refused_local, "{name}: no aura refuses");

            let (sent, refused) = run(attributes, stances_not, stances, form, 7, 1 << 5, Some(1));
            assert!(
                matches!(
                    sent.as_slice(),
                    [ClientCommand::CastSpell { spell_id, .. }] if *spell_id == SPELL
                ),
                "{name}: the matching aura casts: {sent:?}"
            );
            assert!(
                refused.is_empty(),
                "{name}: the aura refuses nothing: {refused:?}"
            );

            let (sent, refused) = run(attributes, stances_not, stances, form, 7, 1 << 5, Some(2));
            assert!(
                sent.is_empty() && refused == refused_local,
                "{name}: an unapplied effect keeps the refusal"
            );

            let (sent, refused) = run(attributes, stances_not, stances, form, 8, 1 << 5, Some(1));
            assert!(
                sent.is_empty() && refused == refused_local,
                "{name}: another spell family keeps the refusal"
            );

            let (sent, refused) = run(attributes, stances_not, stances, form, 7, 1 << 6, Some(1));
            assert!(
                sent.is_empty() && refused == refused_local,
                "{name}: a mask that misses the spell keeps the refusal"
            );
        }
    }

    /// A mount spell leaves a stance-flagged form that changes the model, as Moonkin Form does.
    #[test]
    fn a_mount_spell_leaves_a_stance_flagged_form_with_a_model() {
        use benilla_formats::{ShapeshiftForm, SpellDisplay, SPELL_AURA_MOUNTED};
        use benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE;
        use benilla_protocol::ObjectFields;
        use benilla_session::net::ObjectStore;
        const MOUNT: u32 = 100;
        const FORM_AURA: u32 = 24858;
        const FORM: u32 = 31;
        let (mut world, rx) = world();
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (
                    MOUNT,
                    SpellDisplay {
                        effect_apply_aura: [SPELL_AURA_MOUNTED, 0, 0],
                        ..Default::default()
                    },
                ),
                (
                    FORM_AURA,
                    SpellDisplay {
                        shapeshift_form: Some(FORM),
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        spells.forms.insert(
            FORM,
            ShapeshiftForm {
                flags: 0xac1,
                ..Default::default()
            },
        );
        world.insert_resource(spells);
        let store: &'static ObjectStore =
            Box::leak(Box::new(ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_DISPLAYID, 15374),
                (benilla_protocol::field::FIELD_UNIT_NATIVEDISPLAYID, 49),
                (benilla_protocol::field::FIELD_UNIT_BYTES_2, FORM << 24),
            ]))));
        let auras: &'static crate::units::unit_auras::UnitAuras =
            Box::leak(Box::new(crate::units::unit_auras::UnitAuras::of(
                1,
                &[(0, FORM_AURA, AURA_UPDATE_FLAG_CANCELABLE | 1)],
            )));
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let base = ctx();
                let form_ctx = cast_target::CastContext {
                    rel: cast_target::TargetRelations {
                        self_store: Some(store),
                        ..base.rel
                    },
                    self_auras: Some(auras),
                    ..base
                };
                ladder.send(MOUNT, &form_ctx, CastCommit::Spell);
            })
            .expect("one-shot");
        crate::frames::cast::PressEdges::run_tails(&mut world);
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        assert!(matches!(
            sent.as_slice(),
            [
                ClientCommand::CancelAura {
                    spell_id: FORM_AURA
                },
                ClientCommand::CastSpell {
                    spell_id: MOUNT,
                    ..
                }
            ]
        ));
    }

    #[test]
    fn a_mounted_cast_dismounts_first_unless_auto_dismount_refuses() {
        use benilla_formats::SpellDisplay;
        use benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
        use benilla_protocol::ObjectFields;
        use benilla_session::net::ObjectStore;
        const PLAIN: u32 = 100;
        const SADDLE: u32 = 200;

        let (mut world, rx) = world();
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (PLAIN, SpellDisplay::default()),
                (
                    SADDLE,
                    SpellDisplay {
                        attributes: 0x0100_0000,
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        let mounted: &'static ObjectStore =
            Box::leak(Box::new(ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (FIELD_UNIT_MOUNTDISPLAYID, 2410),
            ]))));
        let press = |world: &mut World, spell_id: u32, auto_dismount: bool| {
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let base = ctx();
                    let mounted_ctx = cast_target::CastContext {
                        rel: cast_target::TargetRelations {
                            self_store: Some(mounted),
                            ..base.rel
                        },
                        auto_dismount,
                        ..base
                    };
                    ladder.send(spell_id, &mounted_ctx, CastCommit::Spell);
                })
                .expect("one-shot");
            world
                .resource_mut::<crate::spell::PendingCast>()
                .release_spell(spell_id);
            rx.try_iter().collect::<Vec<ClientCommand>>()
        };

        let sent = press(&mut world, PLAIN, true);
        assert!(
            matches!(
                sent.as_slice(),
                [
                    ClientCommand::CancelMountAura,
                    ClientCommand::CastSpell {
                        spell_id: PLAIN,
                        ..
                    }
                ]
            ),
            "the dismount goes first: {sent:?}"
        );
        assert!(crate::frames::action::take_refusals(&mut world).is_empty());

        assert!(
            press(&mut world, PLAIN, false).is_empty(),
            "refused, no packet"
        );
        assert_eq!(
            crate::frames::action::take_refusals(&mut world),
            vec![CastFail::local(PLAIN, 0x39)],
            "\"You are mounted\""
        );

        let sent = press(&mut world, SADDLE, false);
        assert!(
            matches!(
                sent.as_slice(),
                [ClientCommand::CastSpell {
                    spell_id: SADDLE,
                    ..
                }]
            ),
            "an allowed-while-mounted spell keeps the mount: {sent:?}"
        );
    }

    /// The click path's guard (`0x80da80`): a toggle cast under 1.5 s ago keeps its aura
    /// while `secureAbilityToggle` is on, and is free to cancel with it off or once the window
    /// has passed.
    #[test]
    fn a_fresh_toggle_keeps_its_aura_only_under_secure_ability_toggle() {
        use benilla_formats::SpellDisplay;
        const STEALTH: u32 = 1784;
        let (mut world, _rx) = world();
        let gcd = SpellDisplay {
            start_recovery_ms: 1000,
            ..Default::default()
        };
        world.resource_mut::<crate::spell::Cooldowns>().start_gcd(
            STEALTH,
            &gcd,
            Instant::now(),
            &crate::spell::SpellModifiers::default(),
            1.0,
        );
        let keeps = |world: &mut World| {
            world
                .run_system_once(|ladder: CastLadder| ladder.keeps_fresh_toggle(STEALTH))
                .expect("one-shot")
        };
        assert!(
            keeps(&mut world),
            "no resource reads the registered default, on"
        );
        world.insert_resource(crate::spell::SecureAbilityToggle(false));
        assert!(!keeps(&mut world), "off: the press cancels");
        world.insert_resource(crate::spell::SecureAbilityToggle(true));
        assert!(keeps(&mut world));
        let other = world
            .run_system_once(|ladder: CastLadder| ladder.keeps_fresh_toggle(STEALTH + 1))
            .expect("one-shot");
        assert!(!other, "another spell's cast does not guard this one");
    }

    /// A mashed opener with nothing cooling sends again (`0x80d36d` reads 0, `0x80d379` clear), and a different spell mid-opener too, with no local `0x61`.
    #[test]
    fn a_mashed_opener_with_nothing_cooling_sends_again() {
        const OPENING: u32 = 6478;
        const CHEST: u64 = 0xF110_0000_0000_1234;
        let (mut world, rx) = world();
        let opener = |rx: &Receiver<ClientCommand>| {
            rx.try_iter()
                .filter(|c| matches!(c, ClientCommand::CastSpellGameObject { spell_id, go_guid, .. } if *spell_id == OPENING && *go_guid == CHEST))
                .count()
        };
        send_at_go(&mut world, OPENING, CHEST);
        assert_eq!(opener(&rx), 1);
        send_at_go(&mut world, OPENING, CHEST);
        assert_eq!(opener(&rx), 1, "the re-click goes out");
        send(&mut world, MOUNT, CastCommit::Spell);
        assert!(rx.try_iter().any(|c| matches!(
            c,
            ClientCommand::CastSpell {
                spell_id: MOUNT,
                ..
            }
        )));
        assert!(crate::frames::action::take_refusals(&mut world).is_empty());
        assert_eq!(
            world
                .resource::<crate::spell::PendingCast>()
                .records()
                .len(),
            3,
            "one record per send"
        );
    }

    /// The same spell pending while it cools down ends the press silently (`0x80d34b`, `0x80d36d`): no packet, no line, the bail's sound edge alone (`0x80d385`).
    #[test]
    fn the_same_spell_pending_and_cooling_bails_silently() {
        let (mut world, rx) = world();
        plain_rows(&mut world, &[MOUNT]);
        world
            .resource_mut::<crate::spell::PendingCast>()
            .arm(MOUNT, 1);
        world
            .resource_mut::<crate::spell::Cooldowns>()
            .start_recovery(MOUNT, 30_000, Instant::now());
        send(&mut world, MOUNT, CastCommit::Spell);
        assert!(rx.try_recv().is_err(), "no packet");
        assert!(crate::frames::action::take_refusals(&mut world).is_empty());
        assert_eq!(
            world
                .resource::<crate::frames::cast::PressEdges>()
                .waiting(),
            [crate::frames::cast::CastBarEdge::PendingBail]
        );
    }

    /// Cooling with nothing pending is the validator's not-ready rung, below the bail: `0x3c`.
    #[test]
    fn cooling_with_nothing_pending_reaches_the_not_ready_rung() {
        let (mut world, rx) = world();
        plain_rows(&mut world, &[MOUNT, HEARTHSTONE]);
        world
            .resource_mut::<crate::spell::PendingCast>()
            .arm(HEARTHSTONE, 1);
        world
            .resource_mut::<crate::spell::Cooldowns>()
            .start_recovery(MOUNT, 30_000, Instant::now());
        send(&mut world, MOUNT, CastCommit::Spell);
        assert!(rx.try_recv().is_err());
        assert_eq!(
            crate::frames::action::take_refusals(&mut world),
            vec![CastFail::local(MOUNT, 0x3c)],
            "a different spell pending is no bail; the cooldown refuses it"
        );
    }

    /// The cast entry's row lookup (`0x80cd04`): a spell with no `Spell.dbc` row, cast or used
    /// from an item, stops at once and silently (`0x80cd0b`), even with its own record running:
    /// no packet, no line, no edge, no count taken. With its row the same press meets the
    /// not-ready rung on that record.
    #[test]
    fn a_spell_with_no_row_stops_silently_at_the_cast_entry() {
        const NO_ROW: u32 = 11_202;
        for commit in [CastCommit::Spell, HEARTH_COMMIT] {
            let (mut world, rx) = world();
            plain_rows(&mut world, &[MOUNT]);
            world
                .resource_mut::<crate::spell::Cooldowns>()
                .start_recovery(NO_ROW, 30_000, Instant::now());
            let count = world.resource::<crate::spell::PendingCast>().next_count();
            send(&mut world, NO_ROW, commit);
            assert!(rx.try_recv().is_err(), "no packet: {commit:?}");
            assert!(
                crate::frames::action::take_refusals(&mut world).is_empty(),
                "no line: {commit:?}"
            );
            assert!(
                world
                    .resource::<crate::frames::cast::PressEdges>()
                    .waiting()
                    .is_empty(),
                "no edge: {commit:?}"
            );
            assert_eq!(
                world.resource::<crate::spell::PendingCast>().next_count(),
                count,
                "no count taken: {commit:?}"
            );
        }
        let (mut world, rx) = world();
        plain_rows(&mut world, &[NO_ROW]);
        world
            .resource_mut::<crate::spell::Cooldowns>()
            .start_recovery(NO_ROW, 30_000, Instant::now());
        send(&mut world, NO_ROW, CastCommit::Spell);
        assert!(rx.try_recv().is_err());
        assert_eq!(
            crate::frames::action::take_refusals(&mut world),
            vec![CastFail::local(NO_ROW, 0x3c)],
            "with the row, the record refuses it"
        );
    }

    /// An answer naming another id releases nothing (`0x805180` keys on spell and count): the old record stays, and blocks no other spell.
    #[test]
    fn an_answer_naming_another_id_leaves_the_record_and_blocks_nothing() {
        const SENT_RANK: u32 = 1461;
        const CAST_RANK: u32 = 1459;
        let (mut world, rx) = world();
        world
            .resource_mut::<crate::spell::PendingCast>()
            .arm(SENT_RANK, 7);
        assert_eq!(
            world
                .resource_mut::<crate::spell::PendingCast>()
                .release(CAST_RANK, 7),
            None
        );
        send(&mut world, MOUNT, CastCommit::Spell);
        assert!(rx.try_iter().any(|c| matches!(
            c,
            ClientCommand::CastSpell {
                spell_id: MOUNT,
                ..
            }
        )));
        assert!(world
            .resource::<crate::spell::PendingCast>()
            .listed_for(SENT_RANK, 0));
    }

    // ── Melee and auto-repeat exclusion ──
    //
    // The auto-repeat commit calls StopAttack (the queued-cast cancel), and the attack-start's tail
    // cancels the running repeat.

    const AUTO_SHOT: u32 = 75;
    const SHOOT: u32 = 5019;
    const RAPTOR_STRIKE: u32 = 2973;
    const SERPENT_STING: u32 = 1978;
    const EVISCERATE: u32 = 2098;
    const MOB: u64 = 0x0000_0000_0000_00f1;

    /// Auto Shot (auto-repeat `AttributesEx2 & 0x20`, ranged `Attributes & 0x2`), Raptor Strike
    /// (on-next-swing `0x404`), Serpent Sting and Eviscerate (a finisher, `AttributesEx 0x100000`,
    /// that starts combat, `0x200`), as the 1.12 rows classify them. `Targets & 0x2` binds the
    /// selection without faction data.
    fn combat_catalog() -> Spells {
        use std::collections::HashMap;
        let auto_shot = benilla_formats::SpellDisplay {
            targets: 0x2,
            attributes: 0x2,
            attributes_ex2: 0x20,
            ..Default::default()
        };
        let raptor_strike = benilla_formats::SpellDisplay {
            targets: 0x2,
            attributes: 0x404,
            ..Default::default()
        };
        // An instant hunter shot: ranged, not auto-repeat, and it names Auto Shot in
        // `modalNextSpell`.
        let serpent_sting = benilla_formats::SpellDisplay {
            targets: 0x2,
            attributes: 0x0001_0002,
            attributes_ex2: 0x0002_0000,
            modal_next_spell: AUTO_SHOT,
            ..Default::default()
        };
        let eviscerate = benilla_formats::SpellDisplay {
            targets: 0x2,
            attributes_ex: 0x0010_0200,
            ..Default::default()
        };
        // Wand Shoot: auto-repeat, its equipped item a wand (class 2, subclass 19).
        let shoot = benilla_formats::SpellDisplay {
            targets: 0x2,
            attributes: 0x2,
            attributes_ex2: 0x20,
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << 19,
            ..Default::default()
        };
        Spells {
            catalog: benilla_formats::SpellCatalog::from_displays(HashMap::from([
                (AUTO_SHOT, auto_shot),
                (SHOOT, shoot),
                (RAPTOR_STRIKE, raptor_strike),
                (SERPENT_STING, serpent_sting),
                (EVISCERATE, eviscerate),
            ])),
            ..Spells::empty_for_tests()
        }
    }

    const SENDER: u64 = 0x10;

    /// [`world`] with the player streamed in and the cast edges stored.
    fn sender_world() -> (World, Receiver<ClientCommand>, Entity) {
        let (mut world, rx) = world();
        world.init_resource::<Messages<crate::units::creature_anim::CastEvent>>();
        world.init_resource::<crate::units::creature_anim::PlaySeq>();
        let me = world.spawn(SelfPlayer).id();
        world.insert_resource(benilla_session::net::SelfGuid(Some(SENDER)));
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(SENDER, me);
        (world, rx, me)
    }

    fn sent_edges(world: &mut World) -> Vec<(u32, crate::units::creature_anim::CastEventKind)> {
        world
            .resource_mut::<Messages<crate::units::creature_anim::CastEvent>>()
            .drain()
            .map(|e| (e.spell_id, e.kind))
            .collect()
    }

    /// Each send files the unit it names on its record (`[record+0x30]`), which the death's cast
    /// walk matches (`0x806408`-`0x806418`): the attempt's, the cursor click's and the pet's.
    #[test]
    fn a_sent_cast_records_the_unit_it_names() {
        const UNIT: u64 = 0x99;
        let filed = |world: &World| {
            let records = world.resource::<crate::spell::PendingCast>().records();
            records.iter().map(|r| r.target).collect::<Vec<_>>()
        };
        let (mut world, _rx) = combat_world(true);
        send_at(&mut world, SERPENT_STING, UNIT);
        assert_eq!(filed(&world), [UNIT], "the attempt's");

        for commit in [CastCommit::Spell, CastCommit::Pet { caster: 0x2A }] {
            let (mut world, _rx, _me) = sender_world();
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    ladder.commit_targeted(MOUNT, commit, TargetedBind::Unit(UNIT));
                })
                .expect("the commit runs as a one-shot system");
            assert_eq!(filed(&world), [UNIT], "{commit:?}");
        }
    }

    /// The pet's record carries the bound GameObject (`0x80c1c2`-`0x80c1d9`) or corpse (`0x80c21a`,
    /// `0x80c261`) guid in `[record+0x30]`, as the player's does; an item's guid rides
    /// `[record+0x38]` (`0x80c186`) and leaves the target 0.
    #[test]
    fn a_pet_cursors_object_and_corpse_clicks_record_their_target() {
        use benilla_protocol::messages::CorpseTarget;
        const PET: u64 = 0x2A;
        const UNIT: u64 = 0x99;
        const GO: u64 = 0xF110_000C_1F00_A3B2;
        const CORPSE: u64 = 0xF110_0000_0000_0099;
        const ITEM: u64 = 0xF150_0000_0000_ABCD;
        for (bound, want) in [
            (TargetedBind::Unit(UNIT), UNIT),
            (TargetedBind::Object(GO), GO),
            (TargetedBind::Corpse(CORPSE, CorpseTarget::Ally), CORPSE),
            (TargetedBind::Item(ITEM), 0),
        ] {
            let (mut world, _rx, _me) = sender_world();
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    ladder.commit_targeted(MOUNT, CastCommit::Pet { caster: PET }, bound);
                })
                .expect("the commit runs as a one-shot system");
            let records = world.resource::<crate::spell::PendingCast>().records();
            let record = records.last().copied().expect("the pet's record");
            assert!(record.pet, "{bound:?}");
            assert_eq!(record.caster, PET, "{bound:?}");
            assert_eq!(record.target, want, "{bound:?}");
        }
    }

    /// The ranged draw runs in the send's turn, behind its packet (`0x80b573` -> `0x7fa30f`), and not
    /// for a caster already holding a cast state (`0x8053cd`).
    #[test]
    fn a_sent_ranged_cast_draws_behind_its_packet() {
        use crate::units::creature_anim::{AnimDriver, Casting};
        const SHOT: u32 = 9104;
        let sends = |held: bool| {
            let (mut world, rx, me) = sender_world();
            let mut spells = Spells::empty_for_tests();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [(
                    SHOT,
                    benilla_formats::SpellDisplay {
                        attributes: 0x2,
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            );
            world.insert_resource(spells);
            world.entity_mut(me).insert(AnimDriver::sheathed_as(1));
            if held {
                world.entity_mut(me).insert(Casting {
                    spell_id: HEARTHSTONE,
                    cast_count: 9,
                    until: None,
                    listed: true,
                    hidden: false,
                });
            }
            send(&mut world, SHOT, CastCommit::Spell);
            rx.try_iter()
                .filter_map(|c| match c {
                    ClientCommand::CastSpell { .. } => Some("cast".to_string()),
                    ClientCommand::SetSheathed { state } => Some(format!("sheath {state}")),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(sends(false), ["cast", "sheath 2"]);
        assert_eq!(sends(true), ["cast"]);
    }

    /// The send's cast start (`0x80b573`): a caster with no cast state takes a hidden one of the
    /// sent spell and starts its precast; one already holding a state keeps it, and no edge plays
    /// (`0x8053cd`).
    #[test]
    fn a_sent_cast_takes_the_free_cast_state_hidden_and_starts_its_precast() {
        use crate::units::creature_anim::{CastEventKind, Casting};
        let (mut world, _rx, me) = sender_world();
        send(&mut world, MOUNT, CastCommit::Spell);
        let held = *world.get::<Casting>(me).expect("the send set the state");
        assert_eq!(
            (held.spell_id, held.hidden, held.listed),
            (MOUNT, true, true)
        );
        assert_eq!(sent_edges(&mut world), [(MOUNT, CastEventKind::Sent)]);

        world.insert_resource(crate::spell::PendingCast::default());
        send(&mut world, HEARTHSTONE, CastCommit::Spell);
        assert_eq!(
            world.get::<Casting>(me).map(|c| c.spell_id),
            Some(MOUNT),
            "a held state stays"
        );
        assert!(sent_edges(&mut world).is_empty(), "and no precast plays");
    }

    /// The trade-slot click sends with its visuals hidden (`0x80c62c`): no state, no precast.
    /// Another cursor commit takes the state as a press does.
    #[test]
    fn the_trade_slot_send_hides_its_visuals() {
        use crate::units::creature_anim::Casting;
        let (mut world, _rx, me) = sender_world();
        let commit = |world: &mut World, bound: TargetedBind| {
            world.insert_resource(crate::spell::PendingCast::default());
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    ladder.commit_targeted(MOUNT, CastCommit::Spell, bound);
                })
                .expect("the tail runs as a one-shot system");
            crate::frames::cast::PressEdges::run_tails(world);
        };
        commit(&mut world, TargetedBind::TradeItem);
        assert!(world.get::<Casting>(me).is_none());
        assert!(sent_edges(&mut world).is_empty());
        commit(&mut world, TargetedBind::Glyph(0));
        assert!(world.get::<Casting>(me).is_some_and(|c| c.hidden));
    }

    /// A pet cast that flies an aim starts no GCD at its commit: `0x809f80` inside `0x80ac90` (`0x80b406`) returns zero while held, skipping the cooldown start; a plain pet cast starts it at once.
    #[test]
    fn a_pet_cast_that_flies_an_aim_starts_its_gcd_at_its_send_not_its_commit() {
        use std::collections::HashMap;
        const AIM: u32 = 66456;
        const PLAIN: u32 = 900;
        const PET: u64 = 0x2A;
        let gcd = |flies_aim| benilla_formats::SpellDisplay {
            flies_aim,
            start_recovery_category: 133,
            start_recovery_ms: 1500,
            ..Default::default()
        };
        let (mut world, rx, _me) = sender_world();
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(HashMap::from([
            (AIM, gcd(true)),
            (PLAIN, gcd(false)),
        ]));
        world.insert_resource(spells);
        world.init_resource::<crate::frames::pet::PetBar>();
        world.init_resource::<crate::units::vehicle::TrajectoryCasts>();
        let ready = |world: &World, spell_id: u32| {
            let def = world.resource::<Spells>().catalog.get(spell_id);
            !world
                .resource::<crate::frames::pet::PetBar>()
                .cooldowns
                .not_ready(spell_id, 0, def, Instant::now())
        };
        let commit = |world: &mut World, spell_id: u32| {
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    ladder.commit_pet(spell_id, PET, UseItemTarget::SelfImplicit, 1, None);
                })
                .expect("one-shot");
        };

        commit(&mut world, AIM);
        assert_eq!(
            world
                .resource::<crate::units::vehicle::TrajectoryCasts>()
                .0
                .len(),
            1,
            "the aimed cast goes to the trajectory send"
        );
        assert!(ready(&world, AIM), "and its commit starts no GCD");

        world
            .run_system_once(|mut ecs: Commands| {
                start_pet_gcd(&mut ecs, AIM, Default::default(), 1.0, None);
            })
            .expect("one-shot");
        assert!(!ready(&world, AIM), "the send starts it");

        world.insert_resource(crate::frames::pet::PetBar::default());
        commit(&mut world, PLAIN);
        assert!(
            rx.try_iter().any(
                |c| matches!(c, ClientCommand::PetCastSpell { spell_id, .. } if spell_id == PLAIN)
            ),
            "a plain pet cast is sent at its commit"
        );
        assert!(!ready(&world, PLAIN), "with its GCD");
    }

    /// `0x8054c0`-`0x8054e5` at a plain pet send: the selection update runs for our controlled unit alone; an aimed cast sends later, so its commit queues none.
    #[test]
    fn a_pet_send_updates_the_selection_for_our_controlled_unit_only() {
        const PET: u64 = 0x2A;
        const PLAIN: u32 = 900;
        const AIM: u32 = 66456;
        let commit =
            |spell_id: u32, count: u8, charm: Option<u64>, summon: Option<u64>| -> (usize, usize) {
                let (mut world, _rx, me) = sender_world();
                let mut pairs = Vec::new();
                for (base, guid) in [
                    (benilla_protocol::field::FIELD_UNIT_CHARM, charm),
                    (benilla_protocol::field::FIELD_UNIT_SUMMON, summon),
                ] {
                    if let Some(g) = guid {
                        pairs.push((base, g as u32));
                        pairs.push((base + 1, (g >> 32) as u32));
                    }
                }
                world
                    .entity_mut(me)
                    .insert(benilla_session::net::ObjectStore(
                        benilla_protocol::ObjectFields::from_pairs(&pairs),
                    ));
                let gcd = |flies_aim| benilla_formats::SpellDisplay {
                    flies_aim,
                    start_recovery_category: 133,
                    start_recovery_ms: 1500,
                    ..Default::default()
                };
                world.insert_resource(Spells {
                    catalog: benilla_formats::SpellCatalog::from_displays(
                        [(PLAIN, gcd(false)), (AIM, gcd(true))]
                            .into_iter()
                            .collect(),
                    ),
                    ..Spells::empty_for_tests()
                });
                world.init_resource::<crate::frames::pet::PetBar>();
                world.init_resource::<crate::units::vehicle::TrajectoryCasts>();
                world
                    .run_system_once(move |mut ladder: CastLadder| {
                        ladder.commit_pet(spell_id, PET, UseItemTarget::SelfImplicit, count, None);
                    })
                    .expect("one-shot");
                let selections = world
                    .resource::<crate::frames::cast::PressEdges>()
                    .waiting()
                    .iter()
                    .filter(|e| matches!(e, crate::frames::cast::CastBarEdge::Selection))
                    .count();
                let aimed = world
                    .resource::<crate::units::vehicle::TrajectoryCasts>()
                    .0
                    .len();
                (selections, aimed)
            };
        assert_eq!(commit(PLAIN, 1, None, Some(PET)), (1, 0), "our summon");
        assert_eq!(commit(PLAIN, 1, Some(PET), None), (1, 0), "our charm");
        assert_eq!(
            commit(PLAIN, 1, Some(0x99), Some(PET)),
            (0, 0),
            "another charm"
        );
        assert_eq!(commit(PLAIN, 1, None, Some(0x99)), (0, 0), "another summon");
        assert_eq!(commit(PLAIN, 0, Some(PET), None), (0, 0), "a zero count");
        assert_eq!(
            commit(AIM, 1, Some(PET), None),
            (0, 1),
            "aimed charm: no selection at commit"
        );
        assert_eq!(
            commit(AIM, 1, None, Some(PET)),
            (0, 1),
            "aimed summon: no selection at commit"
        );
    }

    /// A flown aim marks an instant cast whose visual has a missile as a trajectory cast, which
    /// takes no state at the send (`0x80a09a`, `0x8053d6`); sent plain, or with no missile, it
    /// does.
    #[test]
    fn a_flown_instant_missile_aim_takes_no_state_at_the_send() {
        use crate::units::creature_anim::Casting;
        use std::collections::HashMap;
        const AIM: u32 = 900;
        const VISUAL: u32 = 77;
        let (mut world, _rx, me) = sender_world();
        let flown = |cast_index: u32| benilla_formats::SpellDisplay {
            visual: VISUAL,
            flies_aim: true,
            casting_time_index: cast_index,
            ..Default::default()
        };
        let mut visuals = HashMap::new();
        visuals.insert(
            VISUAL,
            benilla_formats::VisualStages {
                missile_gate: 1,
                ..Default::default()
            },
        );
        world.insert_resource(crate::units::creature_anim::SpellVisuals(
            benilla_formats::SpellVisualCatalog::from_tables(visuals, HashMap::new()),
        ));
        let mut spells = Spells::empty_for_tests();
        spells.catalog =
            benilla_formats::SpellCatalog::from_displays(HashMap::from([(AIM, flown(0))]));
        world.insert_resource(spells);
        let start = |world: &mut World, aimed: bool| {
            world.entity_mut(me).remove::<Casting>();
            world
                .run_system_once(move |mut ecs: Commands| {
                    start_sent_cast(&mut ecs, None, AIM, 1, aimed);
                })
                .expect("one-shot");
            world.get::<Casting>(me).is_some()
        };
        assert!(!start(&mut world, true), "a trajectory cast holds no state");
        assert!(start(&mut world, false), "sent plain, it does");
        let mut no_missile = world.resource_mut::<crate::units::creature_anim::SpellVisuals>();
        no_missile.0 = benilla_formats::SpellVisualCatalog::from_tables(
            HashMap::from([(VISUAL, Default::default())]),
            HashMap::new(),
        );
        assert!(start(&mut world, true), "no missile, no trajectory mark");
    }

    /// Every commit files its record on the pending list (`0x80cda8`), a ranged shot and an on-next-swing strike included, so the cast result's `modalNextSpell` test finds it.
    #[test]
    fn every_commit_files_its_record() {
        let (mut world, _rx) = combat_world(false);
        send_at(&mut world, SERPENT_STING, MOB);
        let pending = world.resource::<crate::spell::PendingCast>();
        assert_eq!(pending.committed(), Some(SERPENT_STING));
        let (mut world, _rx) = combat_world(false);
        send_at(&mut world, RAPTOR_STRIKE, MOB);
        let pending = world.resource::<crate::spell::PendingCast>();
        assert_eq!(pending.committed(), Some(RAPTOR_STRIKE));
    }

    /// The chained Auto Shot passes every rung after the sting: the sting's GCD is running, but
    /// Auto Shot's `StartRecoveryCategory` is 0 against the GCD node's 133.
    #[test]
    fn the_chained_auto_shot_is_not_refused_by_the_sting_it_followed() {
        let (mut world, rx) = combat_world(false);
        send_at(&mut world, SERPENT_STING, MOB);
        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::CastSpell { spell_id, .. }) if spell_id == SERPENT_STING),
            "the sting goes out first"
        );
        // What `cast_result` returns and `on_cast_result` hands to the ladder.
        send_at(&mut world, AUTO_SHOT, MOB);
        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::CastSpell { spell_id, .. }) if spell_id == AUTO_SHOT),
            "and the chained Auto Shot goes out behind it — no rung eats it"
        );
        assert_eq!(
            world.resource::<AutoRepeatActive>().0,
            Some(AUTO_SHOT),
            "...and the commit arms the repeat, which is the whole observable"
        );
    }

    /// A different spell pending sends (`0x80d34b` tests the pressed spell alone): no local `0x61`, and the pending cast keeps its record.
    #[test]
    fn a_shot_pressed_while_another_spell_is_pending_goes_out() {
        const FROSTBOLT: u32 = 116;
        let (mut world, rx) = combat_world(false);
        world
            .resource_mut::<crate::spell::PendingCast>()
            .arm(FROSTBOLT, 1);

        send_at(&mut world, AUTO_SHOT, MOB);

        assert!(
            rx.try_iter().any(
                |c| matches!(c, ClientCommand::CastSpell { spell_id, .. } if spell_id == AUTO_SHOT)
            ),
            "the shot goes out"
        );
        assert!(crate::frames::action::take_refusals(&mut world).is_empty());
        assert!(world
            .resource::<crate::spell::PendingCast>()
            .listed_for(FROSTBOLT, 0));
    }

    /// The press the attempt holds at its attack pick: its pick step waiting, or the harness's hold.
    fn held_at_pick(world: &mut World) -> Option<HeldCast> {
        let step = world
            .resource_mut::<crate::frames::cast::PressEdges>()
            .take_steps()
            .into_iter()
            .find_map(|e| match e {
                crate::frames::cast::CastBarEdge::AttackPick(rest) => rest.hold,
                _ => None,
            });
        step.or_else(|| world.resource_mut::<HeldForPick>().0.take())
    }

    /// [`world`] plus the catalog and the self player; `engaged` mirrors the attack lock
    /// `[+0xa20]`.
    fn combat_world(engaged: bool) -> (World, Receiver<ClientCommand>) {
        let (mut world, rx) = world();
        world.insert_resource(combat_catalog());
        let mut me = world.spawn(SelfPlayer);
        if engaged {
            me.insert(crate::units::creature_anim::Engaged(0));
        }
        (world, rx)
    }

    fn send_at(world: &mut World, spell_id: u32, target: u64) {
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let ctx = cast_target::CastContext {
                    selection_guid: Some(target),
                    ..ctx()
                };
                ladder.send(spell_id, &ctx, CastCommit::Spell);
            })
            .expect("the ladder runs as a one-shot system");
        crate::frames::cast::PressEdges::run_tails(world);
    }

    /// The cast attempt's attack pick: a press of a spell stops there, above the bind, for its
    /// owner to pick a unit. Attacking skips the pick, and neither a spell without the bits nor a
    /// send that is not a press stops.
    #[test]
    fn a_combat_press_holds_at_the_attack_pick_unless_attacking() {
        let press = |world: &mut World, spell_id: u32| {
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    ladder.send_spell(spell_id, &ctx(), None);
                })
                .expect("the ladder runs as a one-shot system");
            held_at_pick(world)
        };
        let (mut world, rx) = combat_world(false);
        let count = world.resource::<crate::spell::PendingCast>().next_count();
        assert_eq!(
            press(&mut world, RAPTOR_STRIKE),
            Some(HeldCast {
                spell_id: RAPTOR_STRIKE,
                passed: None,
                count,
                pet: None,
                owner_casts: false,
                search: true,
            })
        );
        assert!(rx.try_recv().is_err(), "a held press sends nothing");
        assert!(crate::frames::action::take_refusals(&mut world).is_empty());
        assert_eq!(
            press(&mut world, SERPENT_STING),
            None,
            "a spell without the bits"
        );

        let (mut world, _rx) = combat_world(true);
        assert_eq!(press(&mut world, RAPTOR_STRIKE), None, "attacking");

        let (mut world, _rx) = combat_world(false);
        send(&mut world, RAPTOR_STRIKE, CastCommit::Spell);
        assert_eq!(world.resource::<HeldForPick>().0, None, "not a press");
    }

    /// The rungs above the pick refuse before it: a press mid-cast and a finisher with no combo
    /// points (`0x80d4e7`) hold nothing, so they never select a unit. A warrior reads
    /// `CASTER_AURASTATE` (0x12), any other class `NO_COMBO_POINTS` (0x46, `0x80d57d`).
    #[test]
    fn the_rungs_above_the_attack_pick_refuse_before_it() {
        use benilla_protocol::ObjectFields;
        // The same on-next-swing spell pending bails silently above the pick (`0x80d379`).
        let (mut world, rx) = combat_world(false);
        world
            .resource_mut::<crate::spell::PendingCast>()
            .arm(RAPTOR_STRIKE, 1);
        world
            .run_system_once(|mut ladder: CastLadder| {
                ladder.send_spell(RAPTOR_STRIKE, &ctx(), None);
            })
            .expect("the ladder runs as a one-shot system");
        assert_eq!(held_at_pick(&mut world), None, "pending");
        assert!(crate::frames::action::take_refusals(&mut world).is_empty());
        assert!(rx.try_recv().is_err());

        // `UNIT_FIELD_BYTES_0` byte 1 is the class; the context banks no points.
        for (class, reason) in [(4u32, 0x46), (11, 0x46), (1, 0x12)] {
            let (mut world, rx) = combat_world(false);
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let me = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[(
                        benilla_protocol::field::FIELD_UNIT_BYTES_0,
                        class << 8,
                    )]));
                    let ctx = cast_target::CastContext {
                        rel: cast_target::TargetRelations {
                            self_store: Some(&me),
                            ..ctx().rel
                        },
                        ..ctx()
                    };
                    ladder.send_spell(EVISCERATE, &ctx, None);
                })
                .expect("the ladder runs as a one-shot system");
            assert_eq!(
                held_at_pick(&mut world),
                None,
                "class {class}: no combo points"
            );
            assert_eq!(
                crate::frames::action::take_refusals(&mut world),
                vec![CastFail::local(EVISCERATE, reason)],
                "class {class}"
            );
            assert!(rx.try_recv().is_err());
        }
    }

    /// The finisher rung's aura-262 waiver (`0x80d56a`) lifts the no-combo refusal only for a naming aura.
    #[test]
    fn the_finisher_rung_waives_on_the_casters_aura_262() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_protocol::ObjectFields;
        const AURA: u32 = 26200;
        let run = |owner_aura: Option<&'static crate::units::unit_auras::UnitAuras>, mask: u32| {
            let (mut world, rx) = combat_world(false);
            let mut spells = crate::frames::action::Spells::empty_for_tests();
            spells.catalog = SpellCatalog::from_displays(
                [
                    (
                        EVISCERATE,
                        SpellDisplay {
                            targets: 0x2,
                            attributes_ex: 0x0010_0200,
                            spell_family: 7,
                            spell_family_flags: 1 << 5,
                            ..Default::default()
                        },
                    ),
                    (
                        AURA,
                        SpellDisplay {
                            spell_family: 7,
                            effect_apply_aura: [262, 0, 0],
                            effect_spell_class_mask: [[mask, 0, 0], [0; 3], [0; 3]],
                            ..Default::default()
                        },
                    ),
                ]
                .into_iter()
                .collect(),
            );
            world.insert_resource(spells);
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let me = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[(
                        benilla_protocol::field::FIELD_UNIT_BYTES_0,
                        4u32 << 8,
                    )]));
                    let ctx = cast_target::CastContext {
                        rel: cast_target::TargetRelations {
                            self_store: Some(&me),
                            ..ctx().rel
                        },
                        self_auras: owner_aura,
                        self_owner_auras: owner_aura,
                        ..ctx()
                    };
                    ladder.send_spell(EVISCERATE, &ctx, None);
                })
                .expect("the ladder runs as a one-shot system");
            (
                crate::frames::action::take_refusals(&mut world),
                held_at_pick(&mut world),
                rx,
            )
        };
        let held: &'static crate::units::unit_auras::UnitAuras = Box::leak(Box::new(
            crate::units::unit_auras::UnitAuras::of(1, &[(0, AURA, 1)]),
        ));
        let (refusals, pick, _rx) = run(Some(held), 1 << 5);
        assert!(refusals.is_empty(), "aura 262 lifts the no-combo refusal");
        assert!(pick.is_some(), "the press reaches the attack pick");
        let (refusals, _, _rx) = run(None, 1 << 5);
        assert_eq!(refusals, vec![CastFail::local(EVISCERATE, 0x46)]);
        let (refusals, _, _rx) = run(Some(held), 1 << 6);
        assert_eq!(refusals, vec![CastFail::local(EVISCERATE, 0x46)]);
    }

    /// `0x739650`'s caster aura legs read the aura-262 table of the creator chain (`self_owner_auras`).
    #[test]
    fn the_caster_aura_leg_asks_the_owner_chains_aura_262() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_protocol::ObjectFields;
        const CAST: u32 = 4242;
        const AURA: u32 = 26200;
        let run = |owner_aura: Option<&'static crate::units::unit_auras::UnitAuras>, mask: u32| {
            let (mut world, rx) = combat_world(false);
            let mut spells = crate::frames::action::Spells::empty_for_tests();
            spells.catalog = SpellCatalog::from_displays(
                [
                    (
                        CAST,
                        SpellDisplay {
                            caster_aura_state: 1,
                            spell_family: 7,
                            spell_family_flags: 1 << 5,
                            ..Default::default()
                        },
                    ),
                    (
                        AURA,
                        SpellDisplay {
                            spell_family: 7,
                            effect_apply_aura: [262, 0, 0],
                            effect_spell_class_mask: [[mask, 0, 0], [0; 3], [0; 3]],
                            ..Default::default()
                        },
                    ),
                ]
                .into_iter()
                .collect(),
            );
            world.insert_resource(spells);
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let me = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                        (benilla_protocol::field::FIELD_UNIT_POWER1, 500),
                    ]));
                    let ctx = cast_target::CastContext {
                        rel: cast_target::TargetRelations {
                            self_store: Some(&me),
                            ..ctx().rel
                        },
                        self_auras: None,
                        self_owner_auras: owner_aura,
                        ..ctx()
                    };
                    ladder.send(CAST, &ctx, CastCommit::Spell);
                })
                .expect("the ladder runs as a one-shot system");
            let refusals = crate::frames::action::take_refusals(&mut world);
            let sent = rx.try_iter().any(
                |c| matches!(c, ClientCommand::CastSpell { spell_id, .. } if spell_id == CAST),
            );
            (refusals, sent)
        };
        let held: &'static crate::units::unit_auras::UnitAuras = Box::leak(Box::new(
            crate::units::unit_auras::UnitAuras::of(1, &[(0, AURA, 1)]),
        ));
        assert_eq!(run(Some(held), 1 << 5), (Vec::new(), true));
        assert_eq!(
            run(None, 1 << 5),
            (vec![CastFail::local(CAST, 0x12)], false)
        );
        assert_eq!(
            run(Some(held), 1 << 6),
            (vec![CastFail::local(CAST, 0x12)], false)
        );
    }

    /// The send's `0x803500` helper reads the target's states and aura spells and the caster's aura-262 table, without waiving target aura spells.
    #[test]
    fn the_send_target_check_reads_the_bound_target_and_the_owner_chains_aura() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_protocol::ObjectFields;
        const AURA: u32 = 26200;
        let aura_spell = |mask| SpellDisplay {
            spell_family: 7,
            effect_apply_aura: [262, 0, 0],
            effect_spell_class_mask: [[mask, 0, 0], [0; 3], [0; 3]],
            ..Default::default()
        };
        let owned = |fields: &[(u16, u32)]| {
            let mut pairs = vec![
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            ];
            pairs.extend_from_slice(fields);
            benilla_session::net::ObjectStore(ObjectFields::from_pairs(&pairs))
        };
        let held: &'static crate::units::unit_auras::UnitAuras = Box::leak(Box::new(
            crate::units::unit_auras::UnitAuras::of(1, &[(0, AURA, 1)]),
        ));
        let target = owned(&[(benilla_protocol::field::FIELD_UNIT_AURASTATE, 0x2)]);
        let me = owned(&[]);
        let mob = 0x80u64;
        let run = |d: &SpellDisplay, caster_auras: Option<&crate::units::unit_auras::UnitAuras>| {
            let spells = crate::frames::action::Spells {
                catalog: SpellCatalog::from_displays(
                    [(AURA, aura_spell(1 << 5))].into_iter().collect(),
                ),
                ..crate::frames::action::Spells::empty_for_tests()
            };
            let rel = cast_target::TargetRelations {
                target_store: Some(&target),
                self_store: Some(&me),
                ..cast_target::TargetRelations {
                    target_store: None,
                    target_owner_store: None,
                    self_store: None,
                    factions: None,
                    reputations: &EMPTY_REPUTATIONS,
                    types: Default::default(),
                    group: Default::default(),
                }
            };
            let ctx = cast_target::CastContext {
                selection_guid: Some(mob),
                target_auras: None,
                difficulty: None,
                self_auras: None,
                self_owner_auras: caster_auras,
                rel,
                ..ctx()
            };
            send_target_refusal(Some(d), Some(&spells), &ctx, Some(mob))
        };
        // Required target state missing on a target that holds state 2: waived by 262, not without.
        let need_state = SpellDisplay {
            spell_family: 7,
            spell_family_flags: 1 << 5,
            target_aura_state: 1,
            ..Default::default()
        };
        assert_eq!(
            run(&need_state, None),
            Some(benilla_protocol::messages::wotlk_cast_fail_shared(0x6f))
        );
        assert_eq!(run(&need_state, Some(held)), None);
        // Target aura spell is not waived at the send.
        let need_spell = SpellDisplay {
            spell_family: 7,
            spell_family_flags: 1 << 5,
            target_aura_spell: 6788,
            ..Default::default()
        };
        assert_eq!(
            run(&need_spell, Some(held)),
            Some(benilla_protocol::messages::wotlk_cast_fail_shared(0x6f))
        );
    }

    /// A send refused at `0x803500` still returns true (`0x80c8ad`), so its tail starts auto-attack at the bound unit (`0x80d8ef`-`0x80d9b0`).
    #[test]
    fn a_send_target_refusal_still_runs_the_attack_tail() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_protocol::ObjectFields;
        const STRIKE: u32 = 9103;
        const TARGET: u64 = 0xF130_0000_0000_00F1;
        let (mut world, rx, _me) = sender_world();
        let mut spells = Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(
            [(
                STRIKE,
                SpellDisplay {
                    targets: 0x2,
                    attributes: 0x404,
                    target_aura_state: 1,
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        let count = world.resource::<crate::spell::PendingCast>().next_count();
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let target = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                ]));
                let rel = cast_target::TargetRelations {
                    target_store: Some(&target),
                    ..cast_target::TargetRelations {
                        target_store: None,
                        target_owner_store: None,
                        self_store: None,
                        factions: None,
                        reputations: &EMPTY_REPUTATIONS,
                        types: Default::default(),
                        group: Default::default(),
                    }
                };
                let ctx = cast_target::CastContext {
                    selection_guid: Some(TARGET),
                    self_guid: Some(SENDER),
                    rel,
                    ..ctx()
                };
                ladder.send(STRIKE, &ctx, CastCommit::Spell);
            })
            .expect("the ladder runs as a one-shot system");
        {
            let waiting = world
                .resource::<crate::frames::cast::PressEdges>()
                .waiting();
            assert!(
                matches!(
                    waiting,
                    [
                        crate::frames::cast::CastBarEdge::CastSound(_),
                        crate::frames::cast::CastBarEdge::Refused { .. },
                        crate::frames::cast::CastBarEdge::RefusalFinish(finish),
                        crate::frames::cast::CastBarEdge::SendTail(_)
                    ] if finish.gate && finish.unit.is_none()
                ),
                "the refusal line, the finish, then the attempt tail: {waiting:?}"
            );
        }
        crate::frames::cast::PressEdges::run_tails(&mut world);
        assert_eq!(
            crate::frames::action::take_refusals(&mut world),
            [CastFail::local(
                STRIKE,
                benilla_protocol::messages::wotlk_cast_fail_shared(0x6f)
            )]
        );
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
            "no packet: {sent:?}"
        );
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::AttackSwing { guid } if *guid == TARGET)),
            "the attempt tail still starts the swing: {sent:?}"
        );
        assert!(world.resource::<crate::spell::PendingCast>().went(count));
    }

    /// A ranged spell refused at `0x803500` never reaches the visuals' sheath snap (`0x7fa301`) or sends a packet.
    #[test]
    fn a_refused_ranged_spell_draws_nothing() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_protocol::ObjectFields;
        const SHOT: u32 = 9104;
        const TARGET: u64 = 0xF130_0000_0000_00F1;
        let (mut world, rx, me) = sender_world();
        let mut spells = Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(
            [(
                SHOT,
                SpellDisplay {
                    targets: 0x2,
                    attributes: 0x2,
                    target_aura_state: 1,
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        let driver = crate::units::creature_anim::AnimDriver::sheathed_as(1);
        world.entity_mut(me).insert(driver);
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let target = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                ]));
                let rel = cast_target::TargetRelations {
                    target_store: Some(&target),
                    ..cast_target::TargetRelations {
                        target_store: None,
                        target_owner_store: None,
                        self_store: None,
                        factions: None,
                        reputations: &EMPTY_REPUTATIONS,
                        types: Default::default(),
                        group: Default::default(),
                    }
                };
                let ctx = cast_target::CastContext {
                    selection_guid: Some(TARGET),
                    rel,
                    ..ctx()
                };
                ladder.send(SHOT, &ctx, CastCommit::Spell);
            })
            .expect("the ladder runs as a one-shot system");
        crate::frames::cast::PressEdges::run_tails(&mut world);
        assert_eq!(
            crate::frames::action::take_refusals(&mut world),
            [CastFail::local(
                SHOT,
                benilla_protocol::messages::wotlk_cast_fail_shared(0x6f)
            )]
        );
        assert!(!rx.try_iter().any(|c| matches!(
            c,
            ClientCommand::CastSpell { .. } | ClientCommand::SetSheathed { .. }
        )));
    }

    /// `0x80cd3e`: an owner-cast pet spell (`AttributesEx6 0x40000`) refused at `0x803500` runs the tail and the finish's selection update as the owner (`0x80d90f`, `0x8055b5`), a pet's own refused cast starting no swing and selecting nothing.
    #[test]
    fn an_owner_cast_pet_refusal_runs_the_players_attack_tail() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_protocol::ObjectFields;
        const OWNER: u32 = 9105;
        const PET_SPELL: u32 = 9106;
        const TARGET: u64 = 0xF130_0000_0000_00F1;
        const PET: u64 = 0xF140_0000_0000_0020;
        let run = |spell: u32, self_guid: u64| {
            let (mut world, rx, _me) = sender_world();
            let mut spells = Spells::empty_for_tests();
            spells.catalog = SpellCatalog::from_displays(
                [
                    (
                        OWNER,
                        SpellDisplay {
                            targets: 0x2,
                            attributes: 0x404,
                            attributes_ex6: 0x4_0000,
                            target_aura_state: 1,
                            ..Default::default()
                        },
                    ),
                    (
                        PET_SPELL,
                        SpellDisplay {
                            targets: 0x2,
                            attributes: 0x404,
                            target_aura_state: 1,
                            ..Default::default()
                        },
                    ),
                ]
                .into_iter()
                .collect(),
            );
            world.insert_resource(spells);
            let count = world.resource::<crate::spell::PendingCast>().next_count();
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let target = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    ]));
                    let rel = cast_target::TargetRelations {
                        target_store: Some(&target),
                        ..cast_target::TargetRelations {
                            target_store: None,
                            target_owner_store: None,
                            self_store: None,
                            factions: None,
                            reputations: &EMPTY_REPUTATIONS,
                            types: Default::default(),
                            group: Default::default(),
                        }
                    };
                    let ctx = cast_target::CastContext {
                        selection_guid: Some(TARGET),
                        self_guid: Some(self_guid),
                        rel,
                        ..ctx()
                    };
                    // Past the attack pick, which needs the target scan.
                    let count = ladder.pending.take_count();
                    ladder.send_pet_from(spell, &ctx, PET, Some((Rung::AttackPick, count)));
                })
                .expect("the ladder runs as a one-shot system");
            let waiting = world
                .resource::<crate::frames::cast::PressEdges>()
                .waiting()
                .to_vec();
            crate::frames::cast::PressEdges::run_tails(&mut world);
            let sent: Vec<_> = rx.try_iter().collect();
            let refusals = crate::frames::action::take_refusals(&mut world);
            let went = world.resource::<crate::spell::PendingCast>().went(count);
            (sent, refusals, went, waiting)
        };
        let reason = CastFail::local(
            OWNER,
            benilla_protocol::messages::wotlk_cast_fail_shared(0x6f),
        );
        let (sent, refusals, went, waiting) = run(OWNER, SENDER);
        assert_eq!(refusals, [reason]);
        assert!(
            matches!(
                waiting.as_slice(),
                [
                    crate::frames::cast::CastBarEdge::CastSound(_),
                    crate::frames::cast::CastBarEdge::Refused { .. },
                    crate::frames::cast::CastBarEdge::RefusalFinish(finish),
                    crate::frames::cast::CastBarEdge::SendTail(_)
                ] if finish.gate && finish.unit.is_none()
            ),
            "the owner's refusal line, finish as the player, and attempt tail: {waiting:?}"
        );
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::AttackSwing { guid } if *guid == TARGET)),
            "the owner's tail starts the swing: {sent:?}"
        );
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, ClientCommand::PetCastSpell { .. })),
            "{sent:?}"
        );
        assert!(went);
        let reason = CastFail::local(
            PET_SPELL,
            benilla_protocol::messages::wotlk_cast_fail_shared(0x6f),
        );
        let (sent, refusals, went, waiting) = run(PET_SPELL, PET);
        assert_eq!(refusals, [reason]);
        assert!(
            matches!(
                waiting.as_slice(),
                [
                    crate::frames::cast::CastBarEdge::CastSound(_),
                    crate::frames::cast::CastBarEdge::Refused { .. },
                    crate::frames::cast::CastBarEdge::RefusalFinish(finish),
                    crate::frames::cast::CastBarEdge::SendTail(_)
                ] if !finish.gate && finish.unit == Some(PET)
            ),
            "a pet's own refused cast whose caster is not ours fails the gate: {waiting:?}"
        );
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, ClientCommand::AttackSwing { .. })),
            "a pet's own cast starts no player swing: {sent:?}"
        );
        assert!(went);
    }

    /// `0x8054f0`'s end (`0x8055a7`-`0x8055b5`): a pet cast refused at `0x803500` runs the selection update for our controlled unit with a non-zero count, ahead of its attempt tail.
    #[test]
    fn a_refused_pet_cast_selects_for_our_controlled_unit_only() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_protocol::ObjectFields;
        const REFUSED: u32 = 9107;
        const TARGET: u64 = 0xF130_0000_0000_00F1;
        const PET: u64 = 0xF140_0000_0000_0020;
        let run = |charm: Option<u64>, summon: Option<u64>| {
            let (mut world, _rx, me) = sender_world();
            let mut pairs = Vec::new();
            for (base, guid) in [
                (benilla_protocol::field::FIELD_UNIT_CHARM, charm),
                (benilla_protocol::field::FIELD_UNIT_SUMMON, summon),
            ] {
                if let Some(g) = guid {
                    pairs.push((base, g as u32));
                    pairs.push((base + 1, (g >> 32) as u32));
                }
            }
            world
                .entity_mut(me)
                .insert(benilla_session::net::ObjectStore(ObjectFields::from_pairs(
                    &pairs,
                )));
            let mut spells = Spells::empty_for_tests();
            spells.catalog = SpellCatalog::from_displays(
                [(
                    REFUSED,
                    SpellDisplay {
                        targets: 0x2,
                        target_aura_state: 1,
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            );
            world.insert_resource(spells);
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let target = benilla_session::net::ObjectStore(ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    ]));
                    let rel = cast_target::TargetRelations {
                        target_store: Some(&target),
                        ..cast_target::TargetRelations {
                            target_store: None,
                            target_owner_store: None,
                            self_store: None,
                            factions: None,
                            reputations: &EMPTY_REPUTATIONS,
                            types: Default::default(),
                            group: Default::default(),
                        }
                    };
                    let ctx = cast_target::CastContext {
                        selection_guid: Some(TARGET),
                        self_guid: Some(PET),
                        rel,
                        ..ctx()
                    };
                    ladder.send_pet(REFUSED, &ctx, PET);
                })
                .expect("the ladder runs as a one-shot system");
            world
                .resource::<crate::frames::cast::PressEdges>()
                .waiting()
                .to_vec()
        };
        for (name, waiting) in [
            ("our charm", run(Some(PET), None)),
            ("our summon", run(None, Some(PET))),
        ] {
            assert!(
                matches!(
                    waiting.as_slice(),
                    [
                        crate::frames::cast::CastBarEdge::CastSound(_),
                        crate::frames::cast::CastBarEdge::Refused { .. },
                        crate::frames::cast::CastBarEdge::RefusalFinish(finish),
                        crate::frames::cast::CastBarEdge::SendTail(_)
                    ] if finish.gate && finish.unit == Some(PET)
                ),
                "{name}: {waiting:?}"
            );
        }
        for (name, waiting) in [
            ("another charm", run(Some(0x99), Some(PET))),
            ("another summon", run(None, Some(0x99))),
        ] {
            assert!(
                matches!(
                    waiting.as_slice(),
                    [
                        crate::frames::cast::CastBarEdge::CastSound(_),
                        crate::frames::cast::CastBarEdge::Refused { .. },
                        crate::frames::cast::CastBarEdge::RefusalFinish(finish),
                        crate::frames::cast::CastBarEdge::SendTail(_)
                    ] if !finish.gate
                ),
                "{name}: {waiting:?}"
            );
        }
    }

    /// `0x80d8ef`, `0x80d9fa`: a sent pet cast cancels a running wand repeat with no active-player test.
    #[test]
    fn a_sent_pet_cast_cancels_a_running_wand_repeat() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        const SHOUT: u32 = 9110;
        const PET: u64 = 0xF140_0000_0000_0020;
        let (mut world, rx, _me) = sender_world();
        let mut spells = Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(
            [
                (SHOUT, SpellDisplay::default()),
                (
                    SHOOT,
                    SpellDisplay {
                        targets: 0x2,
                        attributes: 0x2,
                        attributes_ex2: 0x20,
                        equipped_item_class: 2,
                        equipped_item_subclass_mask: 1 << 19,
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        world.resource_mut::<AutoRepeatActive>().0 = Some(SHOOT);
        let count = world.resource::<crate::spell::PendingCast>().next_count();
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let ctx = cast_target::CastContext {
                    self_guid: Some(PET),
                    ..ctx()
                };
                ladder.send_pet(SHOUT, &ctx, PET);
            })
            .expect("the ladder runs as a one-shot system");
        crate::frames::cast::PressEdges::run_tails(&mut world);
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(sent.first(), Some(ClientCommand::PetCastSpell { spell_id, .. }) if *spell_id == SHOUT),
            "{sent:?}"
        );
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CancelAutoRepeat)),
            "{sent:?}"
        );
        assert_eq!(world.resource::<AutoRepeatActive>().0, None);
        assert!(world.resource::<crate::spell::PendingCast>().went(count));
    }

    /// `0x80b583` -> `0x805ec3`-`0x805eda` then `0x80c8ad` -> `0x80d8ef`: a sent pet cast's attempt tail runs after its GCD signals, so a wand repeat's end (`0x80d9fa` -> `0x807599`, `0x80760e`) comes after the cooldown flushes.
    #[test]
    fn a_sent_pet_cast_runs_its_gcd_signals_before_the_attempt_tail() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        const SHOUT: u32 = 9112;
        const PET: u64 = 0xF140_0000_0000_0020;
        let (mut world, rx, _me) = sender_world();
        let mut spells = Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(
            [
                (
                    SHOUT,
                    SpellDisplay {
                        start_recovery_category: 133,
                        start_recovery_ms: 1500,
                        ..Default::default()
                    },
                ),
                (
                    SHOOT,
                    SpellDisplay {
                        targets: 0x2,
                        attributes: 0x2,
                        attributes_ex2: 0x20,
                        equipped_item_class: 2,
                        equipped_item_subclass_mask: 1 << 19,
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        world.init_resource::<crate::frames::pet::PetBar>();
        world.resource_mut::<AutoRepeatActive>().0 = Some(SHOOT);
        world.init_resource::<crate::frames::cast::UnitCasts>();
        world.init_resource::<crate::ui_host::script::UiClock>();
        world.init_resource::<crate::units::names::NameCache>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        let script = benilla_ui::script::UiScript::new().expect("a VM");
        script
            .run(
                "SEEN = {} \
                 local f = CreateFrame('Frame') \
                 for _, e in ipairs({'ACTIONBAR_UPDATE_COOLDOWN', 'SPELL_UPDATE_COOLDOWN', \
                                     'PET_BAR_UPDATE_COOLDOWN', 'STOP_AUTOREPEAT_SPELL'}) do \
                     f:RegisterEvent(e) \
                 end \
                 f:SetScript('OnEvent', function(self, event) table.insert(SEEN, event) end)",
            )
            .expect("the listener registers");
        world.insert_non_send_resource(script);
        let count = world.resource::<crate::spell::PendingCast>().next_count();
        world
            .run_system_once(
                move |mut ladder: CastLadder,
                      mut ui: ResMut<crate::ui_host::script::live::UiEvents>| {
                    let ctx = cast_target::CastContext {
                        self_guid: Some(PET),
                        ..ctx()
                    };
                    ladder.send_pet(SHOUT, &ctx, PET);
                    // As the press's caller defers them in the system's body, before its commands apply.
                    ladder.press.defer(&mut ui);
                },
            )
            .expect("the ladder runs as a one-shot system");
        let seen: Vec<String> = {
            let mut script = world.non_send_resource_mut::<benilla_ui::script::UiScript>();
            script.resolve();
            script.eval("return SEEN").expect("the events seen")
        };
        assert_eq!(
            seen,
            [
                "ACTIONBAR_UPDATE_COOLDOWN",
                "SPELL_UPDATE_COOLDOWN",
                "PET_BAR_UPDATE_COOLDOWN",
                "STOP_AUTOREPEAT_SPELL"
            ]
        );
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(sent.first(), Some(ClientCommand::PetCastSpell { spell_id, .. }) if *spell_id == SHOUT),
            "{sent:?}"
        );
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CancelAutoRepeat)),
            "{sent:?}"
        );
        assert_eq!(world.resource::<AutoRepeatActive>().0, None);
        assert!(world.resource::<crate::spell::PendingCast>().went(count));
    }

    /// `0x80d8e5` -> `0x80d8ef`: a pet cast that raises the targeting cursor runs the attempt tail, cancelling a running wand repeat.
    #[test]
    fn a_pet_cursor_cast_cancels_a_running_wand_repeat() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        const AIM: u32 = 9111;
        const PET: u64 = 0xF140_0000_0000_0020;
        let (mut world, rx, _me) = sender_world();
        let mut spells = Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(
            [
                (
                    AIM,
                    SpellDisplay {
                        targets: 0x40,
                        ..Default::default()
                    },
                ),
                (
                    SHOOT,
                    SpellDisplay {
                        targets: 0x2,
                        attributes: 0x2,
                        attributes_ex2: 0x20,
                        equipped_item_class: 2,
                        equipped_item_subclass_mask: 1 << 19,
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        world.resource_mut::<AutoRepeatActive>().0 = Some(SHOOT);
        let count = world.resource::<crate::spell::PendingCast>().next_count();
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let ctx = cast_target::CastContext {
                    self_guid: Some(PET),
                    ..ctx()
                };
                ladder.send_pet(AIM, &ctx, PET);
            })
            .expect("the ladder runs as a one-shot system");
        assert!(world.resource::<crate::spell::SpellTargeting>().active());
        crate::frames::cast::PressEdges::run_tails(&mut world);
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, ClientCommand::PetCastSpell { .. })),
            "the cursor parks the cast: {sent:?}"
        );
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CancelAutoRepeat)),
            "{sent:?}"
        );
        assert_eq!(world.resource::<AutoRepeatActive>().0, None);
        assert!(world.resource::<crate::spell::PendingCast>().went(count));
    }

    /// `0x80adc0`-`0x80ae1b`: the send appends the object target guid and looks it up as a unit, so a GameObject or corpse fails the target legs (`0x6f`) or AttributesEx 0x100 (`0x6e`).
    #[test]
    fn a_bound_object_or_corpse_is_a_counted_null_target_at_the_send() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_protocol::messages::{wotlk_cast_fail_shared as shared, CorpseTarget};
        const GO: u64 = 0xF110_000C_1F00_A3B2;
        const CORPSE: u64 = 0xF101_0000_0000_002A;
        const STATE: u32 = 9101;
        const COMBAT: u32 = 9102;
        let catalog = || {
            SpellCatalog::from_displays(
                [
                    (
                        STATE,
                        SpellDisplay {
                            targets: 0x800,
                            target_aura_state: 1,
                            ..Default::default()
                        },
                    ),
                    (
                        COMBAT,
                        SpellDisplay {
                            targets: 0x800,
                            attributes_ex: 0x100,
                            ..Default::default()
                        },
                    ),
                ]
                .into_iter()
                .collect(),
            )
        };
        // The attempt's caller-bound GameObject (`send_at_object`).
        let (mut world, rx) = world();
        let mut spells = Spells::empty_for_tests();
        spells.catalog = catalog();
        world.insert_resource(spells);
        send_at_go(&mut world, COMBAT, GO);
        assert_eq!(
            crate::frames::action::take_refusals(&mut world),
            vec![CastFail::local(COMBAT, shared(0x6e))],
            "the bound GameObject counts as a null target"
        );
        assert!(rx
            .try_iter()
            .all(|c| !matches!(c, ClientCommand::CastSpellGameObject { .. })));
        // The cursor's click: a GameObject and a corpse both count.
        for (spell, bound, reason) in [
            (STATE, TargetedBind::Object(GO), shared(0x6f)),
            (
                STATE,
                TargetedBind::Corpse(CORPSE, CorpseTarget::Ally),
                shared(0x6f),
            ),
            (COMBAT, TargetedBind::Object(GO), shared(0x6e)),
            (
                COMBAT,
                TargetedBind::Corpse(CORPSE, CorpseTarget::Ally),
                shared(0x6e),
            ),
        ] {
            let (mut world, rx, me) = sender_world();
            let mut spells = Spells::empty_for_tests();
            spells.catalog = catalog();
            world.insert_resource(spells);
            world
                .entity_mut(me)
                .insert(benilla_session::net::ObjectStore(
                    benilla_protocol::ObjectFields::from_pairs(&[
                        (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                        (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    ]),
                ));
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    ladder.commit_targeted(spell, CastCommit::Spell, bound);
                })
                .expect("the commit runs as a one-shot system");
            assert_eq!(
                crate::frames::action::take_refusals(&mut world),
                vec![CastFail::local(spell, reason)],
                "{bound:?}"
            );
            assert!(rx.try_iter().next().is_none(), "{bound:?}");
        }
    }

    /// The shot goes out first (`0x80d727`), then the repeat arm ends the swing (`0x80d99b` -> `0x800a5d`): `CMSG_ATTACKSTOP`, then the strike's cancel with its own count (`0x8062de`).
    #[test]
    fn an_auto_repeat_press_stops_the_attack_and_takes_the_queued_strike_with_it() {
        let (mut world, rx) = combat_world(true);
        world
            .resource_mut::<crate::spell::QueuedMeleeSpell>()
            .arm(RAPTOR_STRIKE, 7);

        send_at(&mut world, AUTO_SHOT, MOB);

        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::CastSpell { spell_id, .. }) if spell_id == AUTO_SHOT),
            "the shot commits first"
        );
        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::AttackStop)),
            "then the repeat arm's StopAttack"
        );
        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::CancelCast { spell_id, count: 7 }) if spell_id == RAPTOR_STRIKE),
            "the StopAttack tail cancels the queued strike with its record's count"
        );
        assert_eq!(
            world.resource::<crate::spell::QueuedMeleeSpell>().current(),
            None,
            "the queue is empty — the strike's checked ring goes dark"
        );
    }

    /// The repeat arm waits for the send's tail after `SENT`'s listeners (`0x80d727`, `0x80d99b`): the ladder leaves the repeat unset and `START_AUTOREPEAT_SPELL` unraised.
    #[test]
    fn the_repeat_arm_waits_for_the_sends_tail() {
        let (mut world, rx) = combat_world(false);
        world
            .run_system_once(|mut ladder: CastLadder| {
                let ctx = cast_target::CastContext {
                    selection_guid: Some(MOB),
                    ..ctx()
                };
                ladder.send(AUTO_SHOT, &ctx, CastCommit::Spell);
            })
            .expect("the ladder runs as a one-shot system");
        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::CastSpell { spell_id, .. }) if spell_id == AUTO_SHOT)
        );
        assert_eq!(
            world.resource::<AutoRepeatActive>().0,
            None,
            "unset at SENT"
        );
        let edges = world
            .resource::<crate::frames::cast::PressEdges>()
            .waiting()
            .to_vec();
        assert!(
            matches!(
                edges.as_slice(),
                [
                    crate::frames::cast::CastBarEdge::CastSound(_),
                    crate::frames::cast::CastBarEdge::Sent { .. },
                    ..
                ]
            ),
            "{edges:?}"
        );
        assert!(
            !edges.iter().any(|e| matches!(
                e,
                crate::frames::cast::CastBarEdge::Signal("START_AUTOREPEAT_SPELL")
            )),
            "{edges:?}"
        );
        crate::frames::cast::PressEdges::run_tails(&mut world);
        assert_eq!(world.resource::<AutoRepeatActive>().0, Some(AUTO_SHOT));
        let raised = world
            .resource::<crate::ui_host::script::live::UiEvents>()
            .cast_edges();
        assert!(
            raised.iter().any(|e| matches!(
                e,
                crate::frames::cast::CastBarEdge::Signal("START_AUTOREPEAT_SPELL")
            )),
            "{raised:?}"
        );
    }

    /// A cast over a wand repeat sends, then cancels the repeat (`0x80d9fa` -> `0x807560`), with no `CMSG_CANCEL_CAST` when no record of it is pending; Auto Shot survives.
    #[test]
    fn a_cast_over_a_wand_repeat_cancels_it_after_the_send() {
        let (mut world, rx) = combat_world(false);
        world.resource_mut::<AutoRepeatActive>().0 = Some(SHOOT);
        send_at(&mut world, SERPENT_STING, MOB);
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        assert!(
            matches!(sent.first(), Some(ClientCommand::CastSpell { spell_id, .. }) if *spell_id == SERPENT_STING),
            "{sent:?}"
        );
        assert!(
            matches!(sent.get(1), Some(ClientCommand::CancelAutoRepeat)),
            "{sent:?}"
        );
        assert!(
            !sent
                .iter()
                .any(|c| matches!(c, ClientCommand::CancelCast { .. })),
            "{sent:?}"
        );
        assert_eq!(world.resource::<AutoRepeatActive>().0, None);

        let (mut world, rx) = combat_world(false);
        world.resource_mut::<AutoRepeatActive>().0 = Some(AUTO_SHOT);
        send_at(&mut world, SERPENT_STING, MOB);
        assert!(!rx
            .try_iter()
            .any(|c| matches!(c, ClientCommand::CancelAutoRepeat)));
        assert_eq!(world.resource::<AutoRepeatActive>().0, Some(AUTO_SHOT));
    }

    /// The cast attempt's records take counts 1, 2, ... (`0x80cda8`, `0x8050dc`); a local cancel names the cancelled record's own count (`0x8062de`), not the spell's latest.
    #[test]
    fn a_cancel_names_its_records_own_count() {
        let (mut world, rx) = combat_world(false);
        send_at(&mut world, RAPTOR_STRIKE, MOB);
        let first = rx.try_iter().find_map(|c| match c {
            ClientCommand::CastSpell { count, .. } => Some(count),
            _ => None,
        });
        assert_eq!(first, Some(1));
        assert_eq!(
            world.resource::<crate::spell::QueuedMeleeSpell>().count(),
            Some(1)
        );
        send_at(&mut world, SERPENT_STING, MOB);
        let second = rx.try_iter().find_map(|c| match c {
            ClientCommand::CastSpell { count, .. } => Some(count),
            _ => None,
        });
        assert_eq!(second, Some(2));
        assert_eq!(
            world.resource::<crate::spell::QueuedMeleeSpell>().count(),
            Some(1),
            "the strike keeps its record's count"
        );
    }

    /// The melee leave's gate (`0x6d5f8c`-`0x6d5f9c`, the attack-target test or the swing-sent flag
    /// `[+0xa28]`): with no swing running nothing is sent and the queued strike survives.
    #[test]
    fn an_auto_repeat_press_with_no_swing_running_stops_nothing() {
        let (mut world, rx) = combat_world(false);
        world
            .resource_mut::<crate::spell::QueuedMeleeSpell>()
            .arm(RAPTOR_STRIKE, 1);

        send_at(&mut world, AUTO_SHOT, MOB);

        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::CastSpell { spell_id, .. }) if spell_id == AUTO_SHOT),
            "the shot, and only the shot"
        );
        assert!(rx.try_recv().is_err(), "no ATTACKSTOP, no CANCEL_CAST");
        assert_eq!(
            world.resource::<crate::spell::QueuedMeleeSpell>().current(),
            Some(RAPTOR_STRIKE)
        );
    }

    /// A strike pressed while engaged never reaches the attack start, so a running auto-repeat
    /// survives. Unreachable in play, since starting Auto Shot stops the swing.
    #[test]
    fn a_strike_pressed_while_already_swinging_reaches_no_attack_start_at_all() {
        let (mut world, rx) = combat_world(true);
        world.resource_mut::<AutoRepeatActive>().0 = Some(AUTO_SHOT);

        send_at(&mut world, RAPTOR_STRIKE, MOB);

        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::CastSpell { spell_id, .. }) if spell_id == RAPTOR_STRIKE)
        );
        assert!(
            rx.try_recv().is_err(),
            "no ATTACKSWING and no CANCEL_AUTO_REPEAT — skipped the whole attack-start"
        );
        assert_eq!(
            world.resource::<AutoRepeatActive>().0,
            Some(AUTO_SHOT),
            "the repeat survives: the reference cancels it via the attack it STARTS, and it started none"
        );
        assert_eq!(
            world.resource::<crate::spell::QueuedMeleeSpell>().current(),
            Some(RAPTOR_STRIKE),
            "the strike still queues — only the attack-start was skipped"
        );
    }

    /// Not yet swinging: the tail fires, the attack start runs, and it cancels the repeat.
    #[test]
    fn a_strike_pressed_before_the_swing_starts_kills_the_auto_repeat() {
        let (mut world, rx) = combat_world(false);
        world.resource_mut::<AutoRepeatActive>().0 = Some(AUTO_SHOT);

        send_at(&mut world, RAPTOR_STRIKE, MOB);

        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::CastSpell { spell_id, .. }) if spell_id == RAPTOR_STRIKE)
        );
        // The swing send, the repeat cancel after it.
        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::AttackSwing { guid }) if guid == MOB),
            "the swing goes out first"
        );
        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::CancelAutoRepeat)),
            "then the attack-start tail's"
        );
        assert_eq!(
            world.resource::<AutoRepeatActive>().0,
            None,
            "Auto Shot's ring goes dark"
        );
    }

    /// An item use raises `UNIT_SPELLCAST_SENT` first, on the send's shared tail (`0x80b2dc` -> `0x80b348`, `0x80b514`, `0x80b556`).
    #[test]
    fn an_item_use_raises_sent_ahead_of_its_tail() {
        let (mut world, _rx) = world();
        world
            .run_system_once(|mut ladder: CastLadder| {
                ladder.send(HEARTHSTONE, &ctx(), HEARTH_COMMIT);
            })
            .expect("the ladder runs as a one-shot system");
        let edges = world
            .resource::<crate::frames::cast::PressEdges>()
            .waiting()
            .to_vec();
        assert!(
            matches!(
                edges.first(),
                Some(crate::frames::cast::CastBarEdge::Sent {
                    spell_id: HEARTHSTONE,
                    ..
                })
            ),
            "{edges:?}"
        );
    }

    /// An unanswered item use keeps its record with no deadline (`0x805180`); its re-click with nothing cooling and a different spell go out, with no local `0x61`.
    #[test]
    fn an_unanswered_item_use_blocks_no_press() {
        let (mut world, rx) = world();
        let uses = |rx: &Receiver<ClientCommand>| {
            rx.try_iter()
                .filter(|c| matches!(c, ClientCommand::UseItem { .. }))
                .count()
        };
        send(&mut world, HEARTHSTONE, HEARTH_COMMIT);
        assert_eq!(uses(&rx), 1);
        let item = world.resource::<crate::spell::PendingCast>().records()[0];
        assert_eq!((item.caster, item.item), (HEARTH_GUID, Some(6948)));
        send(&mut world, HEARTHSTONE, HEARTH_COMMIT);
        assert_eq!(uses(&rx), 1, "the re-click goes out");
        send(&mut world, MOUNT, HEARTH_COMMIT);
        assert_eq!(uses(&rx), 1, "a different spell goes out");
        assert!(crate::frames::action::take_refusals(&mut world).is_empty());
    }

    /// The not-ready rung forks: an item refuses 0x28 "Item is not ready yet." (`609549`), a spell
    /// 0x3c (`609616`).
    #[test]
    fn the_not_ready_reason_forks_on_item_present() {
        let (mut world, rx) = world();
        plain_rows(&mut world, &[HEARTHSTONE]);
        let use_spell = benilla_protocol::messages::ItemUseSpell {
            spell_id: HEARTHSTONE,
            cooldown_ms: 1_800_000,
            category: 0,
            category_cooldown_ms: 0,
        };
        world.resource_mut::<crate::spell::Cooldowns>().start_item(
            6948,
            &use_spell,
            None,
            Instant::now(),
        );

        send(&mut world, HEARTHSTONE, HEARTH_COMMIT);
        assert!(rx.try_recv().is_err(), "an item on cooldown never sends");
        assert_eq!(
            crate::frames::action::take_refusals(&mut world),
            vec![CastFail::local(HEARTHSTONE, 0x28)]
        );

        // The record is keyed (use-spell, entry); a spell press queries (spell, 0) and passes.
        crate::frames::action::take_refusals(&mut world);
        world.insert_resource(crate::spell::PendingCast::default());
        send(&mut world, HEARTHSTONE, CastCommit::Spell);
        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::CastSpell { .. })),
            "the item-keyed record never not-readies a bare spell press"
        );
        assert!(crate::frames::action::take_refusals(&mut world).is_empty());
    }

    /// The cast send: two opcodes, one targets block; a key's lock rides it as
    /// `TARGET_FLAG_GAMEOBJECT|LOCKED`.
    #[test]
    fn the_commit_picks_the_opcode_and_the_block() {
        use benilla_protocol::messages::UseItemTarget;
        let (mut world, rx) = world();

        send(&mut world, HEARTHSTONE, CastCommit::Spell);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpell {
                spell_id: HEARTHSTONE,
                target: None,
                ..
            })
        ));

        // Reset the in-flight guard the previous send armed.
        world.insert_resource(crate::spell::PendingCast::default());
        send(&mut world, HEARTHSTONE, HEARTH_COMMIT);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::UseItem {
                bag_index: 255,
                slot: 24,
                spell_id: HEARTHSTONE,
                item_guid: HEARTH_GUID,
                target: UseItemTarget::SelfImplicit,
                ..
            })
        ));

        world.insert_resource(crate::spell::PendingCast::default());
        send(
            &mut world,
            HEARTHSTONE,
            CastCommit::Item {
                bag_index: 255,
                slot: 81,
                entry: 6948,
                item_guid: HEARTH_GUID,
                on_object: Some(0xF110_000C_1F00_A3B2),
            },
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::UseItem {
                slot: 81,
                target: UseItemTarget::Object(0xF110_000C_1F00_A3B2),
                ..
            })
        ));
    }

    /// The power gate: an unaffordable spell refuses 0x4d locally; an item press skips it.
    #[test]
    fn an_unaffordable_press_refuses_locally_and_items_skip_the_gate() {
        use benilla_formats::SpellDisplay;
        use benilla_protocol::ObjectFields;
        use benilla_session::net::ObjectStore;

        let (mut world, rx) = world();
        let mut displays = std::collections::HashMap::new();
        displays.insert(
            HEARTHSTONE,
            SpellDisplay {
                power_type: 0,
                mana_cost: 500,
                ..Default::default()
            },
        );
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(displays);
        world.insert_resource(spells);
        // 100 mana (field 23 = UNIT_FIELD_POWER1). Leaked: the one-shot closure must be 'static.
        let store: &'static ObjectStore =
            Box::leak(Box::new(ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100u32),
                (benilla_protocol::field::FIELD_UNIT_POWER1, 100),
            ]))));

        let base = ctx();
        let with_store = cast_target::CastContext {
            rel: cast_target::TargetRelations {
                self_store: Some(store),
                ..base.rel
            },
            ..base
        };
        world
            .run_system_once(move |mut ladder: CastLadder| {
                ladder.send(HEARTHSTONE, &with_store, CastCommit::Spell);
            })
            .expect("one-shot");
        assert!(rx.try_recv().is_err(), "an unaffordable press never sends");
        assert_eq!(
            crate::frames::action::take_refusals(&mut world),
            vec![CastFail::local(HEARTHSTONE, 0x4d)]
        );

        crate::frames::action::take_refusals(&mut world);
        let base = ctx();
        let with_store = cast_target::CastContext {
            rel: cast_target::TargetRelations {
                self_store: Some(store),
                ..base.rel
            },
            ..base
        };
        world
            .run_system_once(move |mut ladder: CastLadder| {
                ladder.send(HEARTHSTONE, &with_store, HEARTH_COMMIT);
            })
            .expect("one-shot");
        assert!(
            matches!(rx.try_recv(), Ok(ClientCommand::UseItem { .. })),
            "an item press is never power-gated"
        );
        assert!(crate::frames::action::take_refusals(&mut world).is_empty());
    }

    /// The power gate (`0x8017e0`) reads the totem call's summed bar cost (`0x8012f0`), and a press short of it is refused 0x4d.
    #[test]
    fn a_totem_call_press_pays_the_summed_bar_cost() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_protocol::messages::{ActionButton, ACTION_KIND_SPELL};
        use benilla_protocol::ObjectFields;
        use benilla_session::net::ObjectStore;
        const CALL: u32 = 900_301;
        const A: u32 = 900_302;
        const B: u32 = 900_303;
        const C: u32 = 900_304;
        let (mut world, rx) = world();
        let totem = |id: u32, mana_cost: u32| {
            (
                id,
                SpellDisplay {
                    id,
                    mana_cost,
                    attributes_ex7: 0x20,
                    ..Default::default()
                },
            )
        };
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(
            [
                (
                    CALL,
                    SpellDisplay {
                        id: CALL,
                        mana_cost: 10,
                        effects: [97, 0, 0],
                        effect_misc_value: [0, 0, 0],
                        effect_misc_value_b: [2, 0, 0],
                        ..Default::default()
                    },
                ),
                totem(A, 30),
                totem(B, 20),
                totem(C, 60),
            ]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        let mut actions = crate::frames::action::ActionSlots::default();
        for (slot, id) in [(132u8, A), (133, B)] {
            actions.buttons.insert(
                slot,
                ActionButton {
                    slot,
                    action: id,
                    kind: ACTION_KIND_SPELL,
                },
            );
        }
        world.insert_resource(actions);
        world.init_resource::<crate::frames::macros::MacroBoundSpells>();
        let store: &'static ObjectStore =
            Box::leak(Box::new(ObjectStore(ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100u32),
                (benilla_protocol::field::FIELD_UNIT_POWER1, 65),
            ]))));
        let press = |world: &mut World, rx: &Receiver<ClientCommand>| {
            let base = ctx();
            let with_store = cast_target::CastContext {
                rel: cast_target::TargetRelations {
                    self_store: Some(store),
                    ..base.rel
                },
                ..base
            };
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    ladder.send(CALL, &with_store, CastCommit::Spell);
                })
                .expect("one-shot");
            let sent = rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. }));
            (sent, crate::frames::action::take_refusals(world))
        };
        let (sent, refuses) = press(&mut world, &rx);
        assert!(sent, "60 mana pays the 60-mana call with 65");
        assert!(refuses.is_empty(), "{refuses:?}");
        world.insert_resource(crate::spell::PendingCast::default());
        world
            .resource_mut::<crate::frames::action::ActionSlots>()
            .buttons
            .insert(
                133,
                ActionButton {
                    slot: 133,
                    action: C,
                    kind: ACTION_KIND_SPELL,
                },
            );
        let (sent, refuses) = press(&mut world, &rx);
        assert!(!sent, "a 100-mana call refuses 65 mana");
        assert_eq!(refuses, vec![CastFail::local(CALL, 0x4d)]);
    }

    /// What a ground spell's click sends and refuses, pressed with our descriptor fields `press` and
    /// clicked with them `click`; `form_aura` is on us, `setup` sets the CVars.
    fn click_under_cursor(
        press: &[(u16, u32)],
        click: &[(u16, u32)],
        form_aura: Option<u32>,
        setup: impl FnOnce(&mut World),
    ) -> (Vec<ClientCommand>, Vec<CastFail>) {
        use benilla_formats::SpellDisplay;
        use benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE;
        use benilla_protocol::ObjectFields;
        use benilla_session::net::{Embodied, ObjectStore};
        const GROUND: u32 = 10;
        let (mut world, rx) = world();
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (
                    GROUND,
                    SpellDisplay {
                        targets: 0x40,
                        attributes: 0x0001_0000,
                        ..Default::default()
                    },
                ),
                (
                    form_aura.unwrap_or(0),
                    SpellDisplay {
                        shapeshift_form: Some(15),
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        let healthy = [
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
        ];
        let fields =
            |extra: &[(u16, u32)]| ObjectFields::from_pairs(&[&healthy[..], extra].concat());
        let me = ctx().self_guid.expect("a self guid");
        let body = world
            .spawn((SelfPlayer, Embodied, Transform::default()))
            .insert(crate::player::LocalControl)
            .id();
        world.insert_resource(benilla_session::net::SelfGuid(Some(me)));
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(me, body);
        world.init_resource::<crate::player::Player>();
        setup(&mut world);

        let at_press: &'static ObjectStore = Box::leak(Box::new(ObjectStore(fields(press))));
        world.entity_mut(body).insert(ObjectStore(fields(press)));
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let base = ctx();
                let ctx = cast_target::CastContext {
                    rel: cast_target::TargetRelations {
                        self_store: Some(at_press),
                        ..base.rel
                    },
                    ..base
                };
                ladder.send(GROUND, &ctx, CastCommit::Spell);
            })
            .expect("one-shot");
        crate::frames::cast::PressEdges::run_tails(&mut world);
        assert!(world.resource::<crate::spell::SpellTargeting>().active());
        assert!(rx.try_recv().is_err(), "the cursor going up sends nothing");

        world.entity_mut(body).insert(ObjectStore(fields(click)));
        if let Some(aura) = form_aura {
            world
                .entity_mut(body)
                .insert(crate::units::unit_auras::UnitAuras::of(
                    1,
                    &[(0, aura, AURA_UPDATE_FLAG_CANCELABLE | 1)],
                ));
        }
        world
            .run_system_once(|mut ladder: CastLadder| {
                ladder.commit_targeted(
                    GROUND,
                    CastCommit::Spell,
                    TargetedBind::Dest(benilla_protocol::messages::TargetPoint {
                        transport: 0,
                        pos: [1.0, 2.0, 3.0],
                    }),
                );
            })
            .expect("one-shot");
        crate::frames::cast::PressEdges::run_tails(&mut world);
        apply_refusals(&mut world);
        assert!(
            !world.resource::<crate::spell::SpellTargeting>().active(),
            "sent or refused, the click ends the cursor"
        );
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        let refused = crate::frames::action::take_refusals(&mut world);
        assert_eq!(
            world.resource::<crate::spell::PendingCast>().in_flight(),
            refused.is_empty(),
            "a refused click leaves nothing pending"
        );
        (sent, refused)
    }

    const SEATED: (u16, u32) = (benilla_protocol::field::FIELD_UNIT_BYTES_1, 1);
    const MOUNTED: (u16, u32) = (benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID, 2410);
    const SHIFTED: (u16, u32) = (benilla_protocol::field::FIELD_UNIT_BYTES_2, 15 << 24);

    /// Sitting under the cursor: the click stands us ahead of its cast (`0x80aed6`), or with
    /// auto-stand off refuses it (`0x80aeae`).
    #[test]
    fn a_click_reads_the_stand_state_as_it_is_then() {
        let (sent, refused) = click_under_cursor(&[], &[SEATED], None, |_| {});
        assert!(
            matches!(
                sent.as_slice(),
                [
                    ClientCommand::StandStateChange { state: 0 },
                    ClientCommand::CastSpellAtDest { .. }
                ]
            ),
            "{sent:?}"
        );
        assert!(refused.is_empty());

        let (sent, refused) = click_under_cursor(&[], &[SEATED], None, |w| {
            w.insert_resource(cast_target::AutoPosture {
                stand: false,
                unshift: true,
            })
        });
        assert!(sent.is_empty(), "{sent:?}");
        assert_eq!(refused, [CastFail::local(10, 0x3e)]);
    }

    /// The click reads our own copy of the stand state (`[player+0x1920]`, `0x6d64e0`), which a sit
    /// or a stand sets as it is sent: neither waits for the server's echo.
    #[test]
    fn a_click_reads_the_stand_state_ahead_of_its_echo() {
        let committed = |state: u8, auto_stand: bool| {
            move |w: &mut World| {
                w.resource_mut::<crate::player::Player>()
                    .commit_stand_for_tests(state);
                w.insert_resource(cast_target::AutoPosture {
                    stand: auto_stand,
                    unshift: true,
                });
            }
        };
        let (sent, refused) = click_under_cursor(&[], &[], None, committed(1, true));
        assert!(
            matches!(
                sent.as_slice(),
                [
                    ClientCommand::StandStateChange { state: 0 },
                    ClientCommand::CastSpellAtDest { .. }
                ]
            ),
            "{sent:?}"
        );
        assert!(refused.is_empty());

        let (sent, refused) = click_under_cursor(&[], &[], None, committed(1, false));
        assert!(sent.is_empty(), "{sent:?}");
        assert_eq!(refused, [CastFail::local(10, 0x3e)]);

        let (sent, refused) = click_under_cursor(&[], &[SEATED], None, committed(0, false));
        assert!(
            matches!(sent.as_slice(), [ClientCommand::CastSpellAtDest { .. }]),
            "{sent:?}"
        );
        assert!(refused.is_empty());
    }

    /// Mounting under the cursor: the click dismounts (`0x80af40`) or refuses (`0x80af18`).
    #[test]
    fn a_click_reads_the_mount_as_it_is_then() {
        let (sent, refused) = click_under_cursor(&[], &[MOUNTED], None, |_| {});
        assert!(
            matches!(
                sent.as_slice(),
                [
                    ClientCommand::CancelMountAura,
                    ClientCommand::CastSpellAtDest { .. }
                ]
            ),
            "{sent:?}"
        );
        assert!(refused.is_empty());

        let (sent, refused) = click_under_cursor(&[], &[MOUNTED], None, |w| {
            w.insert_resource(cast_target::AutoDismount {
                ground: false,
                flying: false,
            })
        });
        assert!(sent.is_empty(), "{sent:?}");
        assert_eq!(refused, [CastFail::local(10, 0x39)]);
    }

    /// Shifting under the cursor: the click leaves the form (`0x80af88`) or refuses (`0x80afa7`).
    #[test]
    fn a_click_reads_the_form_as_it_is_then() {
        const AURA: u32 = 27545;
        let (sent, refused) = click_under_cursor(&[], &[SHIFTED], Some(AURA), |_| {});
        assert!(
            matches!(
                sent.as_slice(),
                [
                    ClientCommand::CancelAura { spell_id: AURA },
                    ClientCommand::CastSpellAtDest { .. }
                ]
            ),
            "{sent:?}"
        );
        assert!(refused.is_empty());

        let (sent, refused) = click_under_cursor(&[], &[SHIFTED], Some(AURA), |w| {
            w.insert_resource(cast_target::AutoPosture {
                stand: true,
                unshift: false,
            })
        });
        assert!(sent.is_empty(), "{sent:?}");
        assert_eq!(refused.len(), 1, "{refused:?}");
    }

    /// Seated as the cursor went up and standing at the click: no stand goes out. Unchanged and
    /// standing: the cast alone.
    #[test]
    fn a_click_keeps_nothing_from_the_cursor_going_up() {
        for press in [&[SEATED][..], &[MOUNTED][..], &[]] {
            let (sent, refused) = click_under_cursor(press, &[], None, |_| {});
            assert!(
                matches!(sent.as_slice(), [ClientCommand::CastSpellAtDest { .. }]),
                "{press:?}: {sent:?}"
            );
            assert!(refused.is_empty());
        }
    }

    /// The targeting commit over its commit × bind grid; every cell arms the guard and clears the
    /// word.
    #[test]
    fn the_targeting_commit_tail_covers_every_seam() {
        use benilla_protocol::messages::UseItemTarget;
        const DEST: benilla_protocol::messages::TargetPoint =
            benilla_protocol::messages::TargetPoint {
                transport: 0,
                pos: [1.0, 2.0, 3.0],
            };
        const ITEM: u64 = 0xF150_0000_0000_ABCD;
        const GO: u64 = 0xF110_000C_1F00_A3B2;
        let (mut world, rx) = world();
        let commit = |world: &mut World, commit: CastCommit, bound: TargetedBind| {
            world.insert_resource(crate::spell::PendingCast::default());
            world
                .resource_mut::<crate::spell::SpellTargeting>()
                // The lock word, which answers both the bag and the world click.
                .enter(HEARTHSTONE, commit, 0x4800);
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    ladder.commit_targeted(HEARTHSTONE, commit, bound);
                })
                .expect("the tail runs as a one-shot system");
        };

        commit(&mut world, CastCommit::Spell, TargetedBind::Dest(DEST));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpellAtDest { dest: DEST, .. })
        ));
        assert!(
            !world.resource::<crate::spell::SpellTargeting>().active(),
            "the commit clears the one word"
        );
        assert!(
            world.resource::<crate::spell::PendingCast>().in_flight(),
            "and arms the in-flight guard the click owes"
        );

        commit(&mut world, CastCommit::Spell, TargetedBind::Item(ITEM));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpellItem {
                item_guid: ITEM,
                ..
            })
        ));

        commit(&mut world, HEARTH_COMMIT, TargetedBind::Dest(DEST));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::UseItem {
                bag_index: 255,
                slot: 24,
                target: UseItemTarget::Dest(DEST),
                ..
            })
        ));

        commit(&mut world, HEARTH_COMMIT, TargetedBind::Item(ITEM));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::UseItem {
                bag_index: 255,
                slot: 24,
                target: UseItemTarget::Item(ITEM),
                ..
            })
        ));

        // The world click: the GameObject block, the same builder as the right-click OPEN_LOCK.
        commit(&mut world, CastCommit::Spell, TargetedBind::Object(GO));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpellGameObject { go_guid: GO, .. })
        ));

        commit(&mut world, HEARTH_COMMIT, TargetedBind::Object(GO));
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::UseItem {
                bag_index: 255,
                slot: 24,
                target: UseItemTarget::Object(GO),
                ..
            })
        ));
    }

    const ENCHANTED_ITEM: u64 = 0x4000_0000_0000_0099;
    const ENCHANTED_ENTRY: u32 = 2361;

    /// A spell book or item cast of `def` clicked on an item of `(item level, required level)`,
    /// `None` for an uncached record: the refusal's key, or `None` for a send.
    fn click_on_item(
        def: benilla_formats::SpellDisplay,
        levels: Option<(u32, u32)>,
        commit: CastCommit,
        bound: TargetedBind,
        has_object: bool,
    ) -> Option<&'static str> {
        const SPELL: u32 = 7418;
        let (mut world, rx) = world();
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog =
            benilla_formats::SpellCatalog::from_displays([(SPELL, def)].into_iter().collect());
        world.insert_resource(spells);
        world.insert_resource(benilla_session::net::SelfGuid(ctx().self_guid));
        // The finish ends the cursor for a caster the world holds.
        let store = benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(
            &[(benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19)],
        ));
        let body = world.spawn((SelfPlayer, store)).id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ctx().self_guid.expect("a self guid"), body);
        if has_object {
            crate::items::test_spawn_item(
                &mut world,
                ENCHANTED_ITEM,
                benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x3),
                    (benilla_protocol::field::FIELD_OBJECT_ENTRY, ENCHANTED_ENTRY),
                ]),
                false,
            );
        }
        if let Some((item_level, required_level)) = levels {
            let mut t = crate::items::test_template("Gear");
            t.item_level = item_level;
            t.required_level = required_level;
            world
                .resource_mut::<Items>()
                .insert_template(ENCHANTED_ENTRY, Some(t));
        }
        world
            .resource_mut::<crate::spell::SpellTargeting>()
            .enter(SPELL, commit, 0x10);
        world
            .resource_mut::<crate::spell::SpellTargeting>()
            .count_at_commit(1);
        world
            .run_system_once(move |mut ladder: CastLadder| {
                ladder.commit_targeted(SPELL, commit, bound);
            })
            .expect("one-shot");
        crate::frames::cast::PressEdges::run_tails(&mut world);
        apply_refusals(&mut world);
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        let refused = crate::frames::action::take_refusals(&mut world);
        assert_eq!(sent.len() + refused.len(), 1, "{sent:?} {refused:?}");
        assert!(!world.resource::<crate::spell::SpellTargeting>().active());
        refused.first().map(|fail| {
            benilla_ui::frames::action::cast_fail::CAST_FAIL_KEYS[usize::from(fail.reason)]
        })
    }

    /// An enchant of `effect` for items of level `base` to `max`.
    fn enchant(effect: u32, base: u32, max: u32) -> benilla_formats::SpellDisplay {
        benilla_formats::SpellDisplay {
            effects: [0, effect, 0],
            base_level: base,
            max_level: max,
            ..Default::default()
        }
    }

    const LOW: Option<&str> = Some("SPELL_FAILED_LOWLEVEL");
    const HIGH: Option<&str> = Some("SPELL_FAILED_HIGHLEVEL");

    fn on_bag_item(
        def: benilla_formats::SpellDisplay,
        levels: (u32, u32),
        commit: CastCommit,
    ) -> Option<&'static str> {
        let bound = TargetedBind::Item(ENCHANTED_ITEM);
        click_on_item(def, Some(levels), commit, bound, true)
    }

    /// `0x7ffac0`: the required level, else the item level, against `BaseLevel`.
    #[test]
    fn an_item_under_the_enchants_base_level_is_refused_before_the_send() {
        let spell = CastCommit::Spell;
        for effect in [53, 54, 156] {
            let def = || enchant(effect, 35, 0);
            assert_eq!(on_bag_item(def(), (34, 0), spell), LOW, "{effect}");
            assert_eq!(on_bag_item(def(), (35, 0), spell), None, "{effect}");
        }
        assert_eq!(on_bag_item(enchant(24, 35, 0), (1, 0), spell), None);
        // The required level takes the item level's place, either way.
        assert_eq!(on_bag_item(enchant(53, 35, 0), (60, 34), spell), LOW);
        assert_eq!(on_bag_item(enchant(53, 35, 0), (1, 35), spell), None);
    }

    /// `0x7ffb45`: `MaxLevel` above 0, against the item level, for an item's cast alone.
    #[test]
    fn an_items_cast_on_an_item_over_the_max_level_is_refused() {
        let def = |max| enchant(54, 1, max);
        assert_eq!(on_bag_item(def(30), (31, 0), HEARTH_COMMIT), HIGH);
        assert_eq!(on_bag_item(def(30), (30, 0), HEARTH_COMMIT), None);
        assert_eq!(on_bag_item(def(30), (31, 1), HEARTH_COMMIT), HIGH);
        assert_eq!(on_bag_item(def(30), (30, 40), HEARTH_COMMIT), None);
        assert_eq!(on_bag_item(def(0), (80, 0), HEARTH_COMMIT), None);
        assert_eq!(on_bag_item(def(30), (31, 0), CastCommit::Spell), None);
    }

    /// `0x7ffb32`: the attribute passes a low item and skips the `MaxLevel` test with it.
    #[test]
    fn attributes_ex_b_8_passes_a_low_item_and_skips_the_max_level() {
        let def = || benilla_formats::SpellDisplay {
            attributes_ex2: 0x8,
            ..enchant(54, 35, 30)
        };
        assert_eq!(on_bag_item(def(), (34, 0), HEARTH_COMMIT), None);
        // Past the base level the attribute says nothing about the max.
        assert_eq!(on_bag_item(def(), (36, 0), HEARTH_COMMIT), HIGH);
        // A required level under the base takes that exit even with the item level over the max.
        assert_eq!(on_bag_item(def(), (50, 1), HEARTH_COMMIT), None);
    }

    /// `0x7ffb9f`, `0x7ffbcf`, `0x80ae71`: no object refuses whatever the effect; an uncached
    /// record and the trade slot pass.
    #[test]
    fn a_bound_item_without_object_or_record_and_the_trade_slot() {
        let spell = CastCommit::Spell;
        let bound = TargetedBind::Item(ENCHANTED_ITEM);
        for effect in [53, 24] {
            assert_eq!(
                click_on_item(enchant(effect, 35, 0), None, spell, bound, false),
                Some("SPELL_FAILED_NO_VALID_TARGETS"),
            );
        }
        assert_eq!(
            click_on_item(enchant(53, 35, 0), None, spell, bound, true),
            None
        );
        let traded = TargetedBind::TradeItem;
        assert_eq!(
            click_on_item(enchant(53, 35, 0), Some((1, 0)), spell, traded, false),
            None
        );
    }

    /// The press's own bind, the equipped-item imbue, runs the same tests (`0x80ae84`).
    #[test]
    fn an_equipped_item_imbue_is_refused_on_a_low_weapon() {
        const IMBUE: u32 = 8017;
        for (item_level, refusal) in [(1, LOW), (10, None)] {
            let (mut world, rx) = world();
            let def = benilla_formats::SpellDisplay {
                targets: 0x10,
                attributes: 0x0005_0200,
                ..enchant(54, 10, 0)
            };
            let mut spells = crate::frames::action::Spells::empty_for_tests();
            spells.catalog =
                benilla_formats::SpellCatalog::from_displays([(IMBUE, def)].into_iter().collect());
            world.insert_resource(spells);
            crate::items::test_spawn_item(
                &mut world,
                ENCHANTED_ITEM,
                benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x3),
                    (benilla_protocol::field::FIELD_OBJECT_ENTRY, ENCHANTED_ENTRY),
                ]),
                false,
            );
            let mut t = crate::items::test_template("Mace");
            t.item_level = item_level;
            world
                .resource_mut::<Items>()
                .insert_template(ENCHANTED_ENTRY, Some(t));
            let slot = benilla_protocol::field::player_inv_slot_field(15);
            let me: &'static benilla_session::net::ObjectStore = Box::leak(Box::new(
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                    (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                    (slot, ENCHANTED_ITEM as u32),
                    (slot + 1, (ENCHANTED_ITEM >> 32) as u32),
                ])),
            ));
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let base = ctx();
                    let ctx = cast_target::CastContext {
                        rel: cast_target::TargetRelations {
                            self_store: Some(me),
                            ..base.rel
                        },
                        ..base
                    };
                    ladder.send(IMBUE, &ctx, CastCommit::Spell);
                })
                .expect("one-shot");
            crate::frames::cast::PressEdges::run_tails(&mut world);
            apply_refusals(&mut world);
            let sent: Vec<ClientCommand> = rx.try_iter().collect();
            let refused = crate::frames::action::take_refusals(&mut world);
            let keys: Vec<_> = refused
                .iter()
                .map(|f| {
                    benilla_ui::frames::action::cast_fail::CAST_FAIL_KEYS[usize::from(f.reason)]
                })
                .collect();
            assert_eq!(
                keys,
                refusal.into_iter().collect::<Vec<_>>(),
                "{item_level}"
            );
            assert_eq!(sent.len(), usize::from(refusal.is_none()), "{sent:?}");
        }
    }

    /// Renew's ranks 2 and 3 (`Spell.dbc`): spell levels 14 and 20, aura 8, implicit target 21.
    const RENEW_2: u32 = 6074;
    const RENEW_3: u32 = 6075;
    const ALLY: u64 = 0x11;

    /// A press of Renew rank 3 by a level-20 priest at `ally_level`, the ally a player of our own
    /// faction: what went out, and what the in-flight guard holds for the go to clear.
    fn renew_at(ally_level: u32, at_self: bool) -> (Option<ClientCommand>, Option<u32>) {
        use benilla_formats::{FactionCatalog, FactionTemplate, SpellCatalog, SpellDisplay};
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH,
            FIELD_UNIT_LEVEL,
        };
        use std::collections::HashMap;
        let (mut world, rx) = world();
        let renew = |id, spell_level| SpellDisplay {
            id,
            name: "Renew".into(),
            spell_level,
            implicit_target_a1: 21,
            effect_apply_aura: [8, 0, 0],
            ..Default::default()
        };
        world.insert_resource(Spells {
            catalog: SpellCatalog::from_displays(HashMap::from([
                (RENEW_2, renew(RENEW_2, 14)),
                (RENEW_3, renew(RENEW_3, 20)),
            ])),
            ..Spells::empty_for_tests()
        });
        world.insert_resource(crate::frames::action::PlayerActions {
            spells: [RENEW_2, RENEW_3].into(),
            ..Default::default()
        });
        world.spawn(SelfPlayer);
        // A live, player-controlled player of faction template 1, which assists its own kind.
        let player = |level: u32| {
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, 0x19),
                (FIELD_UNIT_FACTIONTEMPLATE, 1),
                (FIELD_UNIT_FLAGS, 0x8),
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_UNIT_LEVEL, level),
            ]))
        };
        let (me, ally) = (player(20), player(ally_level));
        let factions = crate::target::Factions::from_catalog(FactionCatalog::from_rows(
            HashMap::from([(
                1,
                FactionTemplate {
                    faction: 1,
                    group_mask: 3,
                    friend_group_mask: 2,
                    enemy_group_mask: 12,
                    enemies: [0; 4],
                    friends: [0; 4],
                },
            )]),
            HashMap::new(),
        ));
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let base = ctx();
                let ctx = cast_target::CastContext {
                    selection_guid: Some(if at_self { 0x7 } else { ALLY }),
                    rel: cast_target::TargetRelations {
                        target_store: Some(if at_self { &me } else { &ally }),
                        self_store: Some(&me),
                        factions: Some(&factions),
                        ..base.rel
                    },
                    ..base
                };
                ladder.send(RENEW_3, &ctx, CastCommit::Spell);
            })
            .expect("the ladder runs as a one-shot system");
        let sent = rx
            .try_iter()
            .find(|c| matches!(c, ClientCommand::CastSpell { .. }));
        let armed = world.resource::<crate::spell::PendingCast>().committed();
        (sent, armed)
    }

    /// The reported bug: Renew on an ally more than ten levels below it went out at the pressed
    /// rank while the server cast the rank the ally takes, so the go never matched the guard and
    /// every press for five seconds read "Another action is in progress". The send's rank pick
    /// (`0x53d9d0`) now sends and guards the rank the ally takes; within ten levels, and on
    /// ourselves, the pressed rank stands.
    #[test]
    fn a_buff_on_a_low_ally_sends_and_guards_the_rank_it_takes() {
        let (sent, armed) = renew_at(9, false);
        assert!(
            matches!(
                sent,
                Some(ClientCommand::CastSpell {
                    spell_id: RENEW_2,
                    target: Some(ALLY),
                    ..
                })
            ),
            "rank 2 goes out at the ally: {sent:?}"
        );
        assert_eq!(
            armed,
            Some(RENEW_2),
            "the guard names the rank the go will name"
        );

        let (sent, armed) = renew_at(10, false);
        assert!(
            matches!(
                sent,
                Some(ClientCommand::CastSpell {
                    spell_id: RENEW_3,
                    ..
                })
            ),
            "within ten levels: {sent:?}"
        );
        assert_eq!(armed, Some(RENEW_3));

        let (sent, _) = renew_at(9, true);
        assert!(
            matches!(
                sent,
                Some(ClientCommand::CastSpell {
                    spell_id: RENEW_3,
                    ..
                })
            ),
            "ourselves at our own level: {sent:?}"
        );
    }

    /// Cleanse on ourselves (implicit target 1), and a dispel at a hostile creature or a friendly
    /// player, at the press and at the cursor's click: with nothing to remove, the refusal and no packet.
    #[test]
    fn a_dispel_with_nothing_to_remove_is_never_sent() {
        use benilla_formats::{FactionCatalog, FactionTemplate, SpellCatalog, SpellDisplay};
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH,
        };
        use std::collections::HashMap;
        const SELF_CLEANSE: u32 = 9201;
        const DISPEL: u32 = 9202;
        const BUFF: u32 = 9203;
        const OTHER: u64 = 0x42;
        // Template 1 is a player like us; template 2 a hostile creature.
        let player = |faction: u32| {
            let (kind, flags) = if faction == 1 { (0x19, 0x8) } else { (0x9, 0) };
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, kind),
                (FIELD_UNIT_FACTIONTEMPLATE, faction),
                (FIELD_UNIT_FLAGS, flags),
                (FIELD_UNIT_HEALTH, 100),
            ]))
        };
        let catalog = || {
            let dispel = |id, target| SpellDisplay {
                id,
                effects: [38, 0, 0],
                effect_misc_value: [1, 0, 0],
                implicit_target_a1: target,
                effect_implicit_target_a: [target, 0, 0],
                targets: if target == 1 { 0 } else { 0x2 },
                ..Default::default()
            };
            SpellCatalog::from_displays(HashMap::from([
                (SELF_CLEANSE, dispel(SELF_CLEANSE, 1)),
                (DISPEL, dispel(DISPEL, 25)),
                (
                    BUFF,
                    SpellDisplay {
                        dispel: 1,
                        effects: [6, 0, 0],
                        ..Default::default()
                    },
                ),
            ]))
        };
        fn template(faction: u32, group_mask: u32) -> FactionTemplate {
            FactionTemplate {
                faction,
                group_mask,
                friend_group_mask: group_mask,
                enemy_group_mask: 12 & !group_mask,
                enemies: [0; 4],
                friends: [0; 4],
            }
        }
        let factions = || {
            crate::target::Factions::from_catalog(FactionCatalog::from_rows(
                HashMap::from([(1u32, template(1, 2)), (2, template(2, 4))]),
                HashMap::new(),
            ))
        };
        // Whether the press or the click sent the cast, and what it refused.
        let cast = |spell: u32, faction: u32, auras: &[(u8, u32, u8)], click: bool| {
            let (mut world, rx) = world();
            world.insert_resource(Spells {
                catalog: catalog(),
                ..Spells::empty_for_tests()
            });
            world.insert_resource(factions());
            world.init_resource::<benilla_session::net::Reputations>();
            world.insert_resource(benilla_session::net::SelfGuid(Some(SENDER)));
            let table = crate::units::unit_auras::UnitAuras::of(SENDER, auras);
            let self_cast = spell == SELF_CLEANSE;
            let none = crate::units::unit_auras::UnitAuras::default;
            let me = world
                .spawn((
                    SelfPlayer,
                    player(1),
                    if self_cast { table } else { none() },
                ))
                .id();
            let table = crate::units::unit_auras::UnitAuras::of(OTHER, auras);
            let other = world.spawn((player(faction), table)).id();
            let mut index = world.resource_mut::<benilla_session::net::GuidIndex>();
            index.0.insert(SENDER, me);
            index.0.insert(OTHER, other);
            let auras = auras.to_vec();
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    if click {
                        ladder.commit_targeted(spell, CastCommit::Spell, TargetedBind::Unit(OTHER));
                        return;
                    }
                    let (me, it, factions) = (player(1), player(faction), factions());
                    let table = crate::units::unit_auras::UnitAuras::of(OTHER, &auras);
                    let base = ctx();
                    let ctx = cast_target::CastContext {
                        selection_guid: Some(OTHER),
                        self_guid: Some(SENDER),
                        self_auras: Some(&table),
                        target_auras: Some(&table),
                        rel: cast_target::TargetRelations {
                            target_store: Some(&it),
                            self_store: Some(&me),
                            factions: Some(&factions),
                            ..base.rel
                        },
                        ..base
                    };
                    ladder.send(spell, &ctx, CastCommit::Spell);
                })
                .expect("the ladder runs as a one-shot system");
            let sent = rx
                .try_iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. }));
            (sent, crate::frames::action::take_refusals(&mut world))
        };
        let refused = |spell| {
            let reason = benilla_protocol::messages::wotlk_cast_fail_shared(0x56);
            (false, vec![CastFail::local(spell, reason)])
        };
        let buff = [(0, BUFF, 1)];
        let debuff = [(0, BUFF, 0x81)];
        let sent = (true, Vec::new());
        assert_eq!(cast(SELF_CLEANSE, 1, &[], false), refused(SELF_CLEANSE));
        assert_eq!(cast(SELF_CLEANSE, 1, &debuff, false), sent);
        for click in [false, true] {
            // A hostile player: its buff counts, its debuff does not.
            assert_eq!(cast(DISPEL, 2, &[], click), refused(DISPEL), "{click}");
            assert_eq!(cast(DISPEL, 2, &debuff, click), refused(DISPEL), "{click}");
            assert_eq!(cast(DISPEL, 2, &buff, click), sent, "{click}");
            // A friendly one: its debuff counts.
            assert_eq!(cast(DISPEL, 1, &[], click), refused(DISPEL), "{click}");
            assert_eq!(cast(DISPEL, 1, &debuff, click), sent, "{click}");
        }
    }

    /// `0x80d42a`-`0x80d445`: a cast from an item whose template flags hold `0x10000000` skips the token check whole, while the same item without the flag refuses its reagent `0x5c`.
    #[test]
    fn an_items_no_reagent_cost_flag_skips_the_token_check_on_the_cast() {
        use benilla_formats::SpellDisplay;
        use benilla_protocol::ObjectFields;
        use benilla_session::net::ObjectStore;
        const ITEM_SPELL: u32 = 9371;
        const ITEM_ENTRY: u32 = 4000;
        let (mut world, rx) = world();
        let store = Box::leak(Box::new(ObjectStore(ObjectFields::from_pairs(&[(
            benilla_protocol::field::FIELD_UNIT_HEALTH,
            100,
        )]))));
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                ITEM_SPELL,
                SpellDisplay {
                    name: "Item Spell".into(),
                    reagents: [
                        (17056, 1),
                        (0, 0),
                        (0, 0),
                        (0, 0),
                        (0, 0),
                        (0, 0),
                        (0, 0),
                        (0, 0),
                    ],
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        let template = |flags| {
            let mut t = crate::items::test_template("Waiver item");
            t.flags = flags;
            t
        };
        world
            .resource_mut::<crate::items::Items>()
            .insert_template(ITEM_ENTRY, Some(template(0x1000_0000)));
        let cast = |world: &mut World| {
            let base = ctx();
            let with_store = cast_target::CastContext {
                rel: cast_target::TargetRelations {
                    self_store: Some(store),
                    ..base.rel
                },
                ..base
            };
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    ladder.send(
                        ITEM_SPELL,
                        &with_store,
                        CastCommit::Item {
                            bag_index: 0,
                            slot: 0,
                            entry: ITEM_ENTRY,
                            item_guid: 1,
                            on_object: None,
                        },
                    );
                })
                .expect("one-shot");
        };
        cast(&mut world);
        assert!(
            matches!(
                rx.try_recv(),
                Ok(ClientCommand::UseItem {
                    spell_id: ITEM_SPELL,
                    ..
                })
            ),
            "the flagged item's cast goes out"
        );
        assert!(crate::frames::action::take_refusals(&mut world).is_empty());
        world
            .resource_mut::<crate::items::Items>()
            .insert_template(ITEM_ENTRY, Some(template(0)));
        cast(&mut world);
        assert!(rx.try_recv().is_err(), "the unflagged cast sends nothing");
        assert_eq!(
            crate::frames::action::take_refusals(&mut world),
            vec![CastFail::local(ITEM_SPELL, 0x5c)]
        );
    }

    /// Run a ranged-slot spell's cast attempt: `weapon` is `(entry, class, subclass, ammo_type,
    /// instance flags, template flags, (durability, max))`; `arrow` `(entry, class, subclass)` in
    /// the backpack.
    #[allow(clippy::type_complexity)]
    fn ranged_attempt(
        def: benilla_formats::SpellDisplay,
        weapon: Option<(u32, u32, u32, u32, u32, u32, (u32, u32))>,
        ammo_id: u32,
        arrow: Option<(u32, u32, u32)>,
        sub_classes: Option<benilla_formats::ItemSubClassCatalog>,
    ) -> (Vec<CastFail>, Vec<ClientCommand>) {
        ranged_attempt_inner(def, weapon, ammo_id, arrow, sub_classes, true)
    }

    /// [`ranged_attempt`] with the weapon's template left uncached, the `Item.dbc` row alone present.
    #[allow(clippy::type_complexity)]
    fn ranged_attempt_uncached(
        def: benilla_formats::SpellDisplay,
        weapon: Option<(u32, u32, u32, u32, u32, u32, (u32, u32))>,
        ammo_id: u32,
        arrow: Option<(u32, u32, u32)>,
        sub_classes: Option<benilla_formats::ItemSubClassCatalog>,
    ) -> (Vec<CastFail>, Vec<ClientCommand>) {
        ranged_attempt_inner(def, weapon, ammo_id, arrow, sub_classes, false)
    }

    #[allow(clippy::type_complexity)]
    fn ranged_attempt_inner(
        def: benilla_formats::SpellDisplay,
        weapon: Option<(u32, u32, u32, u32, u32, u32, (u32, u32))>,
        ammo_id: u32,
        arrow: Option<(u32, u32, u32)>,
        sub_classes: Option<benilla_formats::ItemSubClassCatalog>,
        cache_weapon_template: bool,
    ) -> (Vec<CastFail>, Vec<ClientCommand>) {
        use benilla_protocol::field::{
            FIELD_ITEM_DURABILITY, FIELD_ITEM_FLAGS, FIELD_ITEM_MAXDURABILITY, FIELD_OBJECT_ENTRY,
            FIELD_OBJECT_TYPE, FIELD_PLAYER_AMMO_ID, FIELD_PLAYER_INV_SLOT_HEAD,
            FIELD_PLAYER_PACK_SLOT_1, FIELD_UNIT_HEALTH,
        };
        use benilla_session::net::ObjectStore;
        const RANGED_SPELL: u32 = 5001;
        const BOW_GUID: u64 = 0x4000_0000_0000_00b0;
        const ARROW_GUID: u64 = 0x4000_0000_0000_00a1;
        let (mut world, rx) = world();
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(RANGED_SPELL, def)].into_iter().collect(),
        );
        world.insert_resource(spells);
        if let Some(cat) = sub_classes {
            world.insert_resource(crate::frames::items::ItemSubClasses(cat));
        }
        let slot_ranged = FIELD_PLAYER_INV_SLOT_HEAD + 2 * 17;
        let mut pairs = vec![(FIELD_OBJECT_TYPE, 0x19), (FIELD_UNIT_HEALTH, 100)];
        let mut item_dbc = std::collections::HashMap::new();
        if let Some((entry, class, subclass, ammo_type, flags, template_flags, (dur, max))) = weapon
        {
            pairs.push((slot_ranged, BOW_GUID as u32));
            pairs.push((slot_ranged + 1, (BOW_GUID >> 32) as u32));
            crate::items::test_spawn_item(
                &mut world,
                BOW_GUID,
                benilla_protocol::ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_TYPE, 0x2),
                    (FIELD_OBJECT_ENTRY, entry),
                    (FIELD_ITEM_FLAGS, flags),
                    (FIELD_ITEM_DURABILITY, dur),
                    (FIELD_ITEM_MAXDURABILITY, max),
                ]),
                false,
            );
            if cache_weapon_template {
                // Another class and subclass than the row's: the check must not read them.
                let mut t = crate::items::test_template("Bow");
                t.class = class + 1;
                t.subclass = subclass + 1;
                t.ammo_type = ammo_type;
                t.flags = template_flags;
                world
                    .resource_mut::<Items>()
                    .insert_template(entry, Some(t));
            }
            item_dbc.insert(
                entry,
                benilla_formats::ItemDbcRow {
                    class: class as u8,
                    subclass: subclass as u8,
                    ..Default::default()
                },
            );
        }
        if let Some((entry, class, subclass)) = arrow {
            pairs.push((FIELD_PLAYER_PACK_SLOT_1, ARROW_GUID as u32));
            pairs.push((FIELD_PLAYER_PACK_SLOT_1 + 1, (ARROW_GUID >> 32) as u32));
            crate::items::test_spawn_item(
                &mut world,
                ARROW_GUID,
                benilla_protocol::ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_TYPE, 0x2),
                    (FIELD_OBJECT_ENTRY, entry),
                ]),
                false,
            );
            item_dbc.insert(
                entry,
                benilla_formats::ItemDbcRow {
                    class: class as u8,
                    subclass: subclass as u8,
                    ..Default::default()
                },
            );
        }
        let mut displays = crate::units::entities::ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        );
        displays.item_dbc = item_dbc;
        world.insert_resource(displays);
        if ammo_id != 0 {
            pairs.push((FIELD_PLAYER_AMMO_ID, ammo_id));
        }
        let store: &'static ObjectStore = Box::leak(Box::new(ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&pairs),
        )));
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let mut c = ctx();
                c.rel.self_store = Some(&*store);
                ladder.send(RANGED_SPELL, &c, CastCommit::Spell);
            })
            .expect("the ladder runs as a one-shot system");
        (
            crate::frames::action::take_refusals(&mut world),
            rx.try_iter().collect(),
        )
    }

    /// The ranged-slot spell's equipped-item and ammo legs (`0x8093d0`, `0x80d47f`): a missing or
    /// broken ranged weapon, no ammo selected and none carried refuse; a carried arrow of the
    /// weapon's ammo subtype sends. The worn flags read the item instance (`0x6de2b6`).
    #[test]
    fn a_ranged_spell_needs_its_ranged_item_and_its_ammo() {
        let def = || benilla_formats::SpellDisplay {
            attributes: 0x2,
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << 2,
            ..Default::default()
        };
        let bow = |ammo_type, dur| Some((3001, 2, 2, ammo_type, 0, 0, dur));
        let bowed = |ammo_type, flags, template_flags, dur| {
            Some((3001, 2, 2, ammo_type, flags, template_flags, dur))
        };
        const AMMO: u32 = 2512;
        let refused = |(refusals, sent): (Vec<CastFail>, Vec<ClientCommand>), reason: u8| {
            assert!(
                sent.is_empty(),
                "no packet on refusal: {sent:?} {refusals:?}"
            );
            assert!(
                refusals.iter().any(|r| r.reason == reason),
                "refusal {reason:#x}: {refusals:?}"
            );
        };
        refused(
            ranged_attempt(def(), None, 0, None, None),
            benilla_protocol::messages::wotlk_cast_fail_shared(0x1d),
        );
        refused(
            ranged_attempt(def(), bow(2, (0, 45)), 0, None, None),
            benilla_protocol::messages::wotlk_cast_fail_shared(0x1d),
        );
        refused(
            ranged_attempt(def(), bowed(2, 0, 0x8, (0, 45)), 0, None, None),
            benilla_protocol::messages::wotlk_cast_fail_shared(0x1d),
        );
        refused(
            ranged_attempt(def(), bow(2, (45, 45)), 0, None, None),
            benilla_protocol::messages::wotlk_cast_fail_shared(0x34),
        );
        refused(
            ranged_attempt(def(), bow(2, (45, 45)), AMMO, None, None),
            benilla_protocol::messages::wotlk_cast_fail_shared(0x34),
        );
        refused(
            ranged_attempt(
                def(),
                bowed(2, 0x10, 0, (45, 45)),
                AMMO,
                Some((AMMO, 6, 2)),
                None,
            ),
            benilla_protocol::messages::wotlk_cast_fail_shared(0x1d),
        );
        refused(
            ranged_attempt(def(), bow(2, (45, 45)), AMMO, Some((AMMO, 6, 3)), None),
            benilla_protocol::messages::wotlk_cast_fail_shared(0x34),
        );
        let (refusals, sent) =
            ranged_attempt(def(), bow(2, (45, 45)), AMMO, Some((AMMO, 6, 2)), None);
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 5001, .. })),
            "{sent:?}"
        );
        let (refusals, sent) = ranged_attempt(
            def(),
            bowed(2, 0x8, 0, (0, 45)),
            AMMO,
            Some((AMMO, 6, 2)),
            None,
        );
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 5001, .. })),
            "{sent:?}"
        );
    }

    /// The equipped-item search needs no template: the worn class and subclass come from `Item.dbc` (`0x6de2e5`, `0x6de2f7` -> `0x707220`, `0x707250`).
    #[test]
    fn the_ranged_attempt_reads_the_worn_class_and_subclass_from_item_dbc_without_a_template() {
        let def = || benilla_formats::SpellDisplay {
            attributes: 0x2,
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << 2,
            ..Default::default()
        };
        let reason = benilla_protocol::messages::wotlk_cast_fail_shared(0x1d);
        let refused = |(refusals, sent): (Vec<CastFail>, Vec<ClientCommand>)| {
            assert!(sent.is_empty(), "{sent:?} {refusals:?}");
            assert_eq!(refusals, vec![CastFail::local(5001, reason)]);
        };
        refused(ranged_attempt_uncached(
            def(),
            Some((3001, 2, 3, 2, 0, 0, (45, 45))),
            0,
            None,
            None,
        ));
        refused(ranged_attempt(
            def(),
            Some((3001, 2, 3, 2, 0, 0, (45, 45))),
            0,
            None,
            None,
        ));
        refused(ranged_attempt_uncached(
            def(),
            Some((3001, 2, 2, 2, 0, 0, (0, 45))),
            0,
            None,
            None,
        ));
        refused(ranged_attempt_uncached(
            def(),
            Some((3001, 2, 2, 2, 0x10, 0, (45, 45))),
            0,
            None,
            None,
        ));
        let (refusals, sent) =
            ranged_attempt_uncached(def(), Some((3001, 2, 2, 2, 0, 0, (45, 45))), 0, None, None);
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 5001, .. })),
            "{sent:?}"
        );
    }

    /// A thrown or wand weapon subclass (`ItemSubClass` flags `0x10`) needs no ammo in the attempt
    /// (`0x809540`); the same weapon without the catalog row refuses `0x34`.
    #[test]
    fn a_thrown_or_wand_subclass_attempt_needs_no_ammo() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let sub_classes = benilla_formats::load_item_sub_classes(&mut chain).expect("subclasses");
        let subclass = (0..32)
            .find(|&s| sub_classes.flags(2, s) & 0x10 != 0)
            .expect("a weapon subclass flagged 0x10");
        let def = || benilla_formats::SpellDisplay {
            attributes: 0x2,
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << subclass,
            ..Default::default()
        };
        let weapon = Some((3001, 2, subclass, 2, 0, 0, (45, 45)));
        let (refusals, sent) = ranged_attempt(def(), weapon, 0, None, Some(sub_classes));
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 5001, .. })),
            "{sent:?}"
        );
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let sub_classes = benilla_formats::load_item_sub_classes(&mut chain).expect("subclasses");
        let (refusals, sent) = ranged_attempt_uncached(def(), weapon, 0, None, Some(sub_classes));
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 5001, .. })),
            "{sent:?}"
        );
        let (refusals, sent) = ranged_attempt(def(), weapon, 0, None, None);
        assert!(sent.is_empty(), "{sent:?}");
        assert_eq!(
            refusals,
            vec![CastFail::local(
                5001,
                benilla_protocol::messages::wotlk_cast_fail_shared(0x34)
            )]
        );
    }

    /// A ranged-slot spell with no equipped-item requirement still needs a usable item in slot 17
    /// (`0x80d47f`-`0x80d4e1`), refusal `0x1c` converted to shared `0x18`.
    #[test]
    fn a_ranged_slot_spell_without_a_class_requirement_checks_slot_17() {
        let def = || benilla_formats::SpellDisplay {
            attributes: 0x2,
            equipped_item_class: -1,
            equipped_item_subclass_mask: 0,
            ..Default::default()
        };
        let reason = benilla_protocol::messages::wotlk_cast_fail_shared(0x1c);
        let item = |dur| Some((3001, 2, 2, 0, 0, 0, dur));
        let (refusals, sent) = ranged_attempt(def(), None, 0, None, None);
        assert!(sent.is_empty());
        assert_eq!(refusals, vec![CastFail::local(5001, reason)]);
        let (refusals, sent) = ranged_attempt(def(), item((0, 45)), 0, None, None);
        assert!(sent.is_empty());
        assert_eq!(refusals, vec![CastFail::local(5001, reason)]);
        let (refusals, sent) = ranged_attempt(def(), item((45, 45)), 0, None, None);
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 5001, .. })),
            "{sent:?}"
        );
    }

    /// Another caster (`0x80d5af`) needs its ranged virtual item (`0x71f440`) and no ranged disarm
    /// (`UNIT_FIELD_FLAGS_2 & 0x400`).
    #[test]
    fn a_pet_ranged_attempt_needs_its_virtual_ranged_item() {
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_FLAGS_2, FIELD_UNIT_HEALTH,
            FIELD_UNIT_VIRTUAL_ITEM_SLOT_ID,
        };
        use benilla_session::net::ObjectStore;
        const PET: u64 = 0x2a;
        let def = || benilla_formats::SpellDisplay {
            attributes: 0x2,
            ..Default::default()
        };
        let run = |displays: Option<crate::units::entities::ItemDisplays>,
                   item: u32,
                   flags2: u32| {
            let (mut world, rx) = world();
            let mut spells = Spells::empty_for_tests();
            spells.catalog =
                benilla_formats::SpellCatalog::from_displays([(5001, def())].into_iter().collect());
            world.insert_resource(spells);
            if let Some(d) = displays {
                world.insert_resource(d);
            }
            let pet: &'static ObjectStore = Box::leak(Box::new(ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(&[
                    (FIELD_OBJECT_TYPE, 0x9),
                    (FIELD_UNIT_HEALTH, 100),
                    (FIELD_UNIT_VIRTUAL_ITEM_SLOT_ID + 2, item),
                    (FIELD_UNIT_FLAGS_2, flags2),
                ]),
            )));
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let mut c = ctx();
                    c.self_guid = Some(PET);
                    c.rel.self_store = Some(&*pet);
                    ladder.send_pet(5001, &c, PET);
                })
                .expect("the ladder runs as a one-shot system");
            (
                crate::frames::action::take_refusals(&mut world),
                rx.try_iter().collect::<Vec<_>>(),
            )
        };
        let displays = || {
            let mut d = crate::units::entities::ItemDisplays::icons_for_tests(
                benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
            );
            d.item_dbc.insert(
                3001,
                benilla_formats::ItemDbcRow {
                    display: 8106,
                    ..Default::default()
                },
            );
            d
        };
        let reason = benilla_protocol::messages::wotlk_cast_fail_shared(0x1c);
        for (name, (refusals, sent)) in [
            ("no displays", run(None, 3001, 0)),
            ("disarmed", run(Some(displays()), 3001, 0x400)),
        ] {
            assert!(sent.is_empty(), "{name}: no packet: {sent:?} {refusals:?}");
            assert_eq!(refusals, vec![CastFail::local(5001, reason)], "{name}");
        }
        let (refusals, _) = run(Some(displays()), 3001, 0);
        assert!(
            refusals.is_empty(),
            "the virtual ranged item passes: {refusals:?}"
        );
    }

    /// A player store with a mount field and any shadow state the caller sets.
    fn fly_store(
        mount: u32,
        shadow: impl FnOnce(&mut benilla_protocol::ObjectFields),
    ) -> benilla_session::net::ObjectStore {
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_HEALTH, FIELD_UNIT_MOUNTDISPLAYID,
        };
        let mut fields = benilla_protocol::ObjectFields::from_pairs(&[
            (FIELD_OBJECT_TYPE, 0x19),
            (FIELD_UNIT_HEALTH, 100),
            (FIELD_UNIT_MOUNTDISPLAYID, mount),
        ]);
        shadow(&mut fields);
        benilla_session::net::ObjectStore(fields)
    }

    /// The send's flying leg (`0x80afe3`-`0x80b0ae`) at its own door: the flying bit, the mount
    /// copy and held bit, the form suppression and both refusal arms, each passed with one fact
    /// missing.
    #[test]
    fn flying_refusal_reads_the_mount_form_and_both_arms() {
        use crate::units::creature_anim::move_flags::{MoveFlags, FLYING};
        use benilla_formats::{SpellCastTime, SpellCastTimeCatalog, SpellDisplay};
        let mut spells = Spells::empty_for_tests();
        spells.cast_times = SpellCastTimeCatalog::from_rows([
            (
                7,
                SpellCastTime {
                    base_ms: 1500,
                    per_level_ms: 0,
                    minimum_ms: 0,
                },
            ),
            (
                8,
                SpellCastTime {
                    base_ms: 0,
                    per_level_ms: 0,
                    minimum_ms: 0,
                },
            ),
        ]);
        let mods = crate::spell::SpellModifiers::default();
        let check = |def: &SpellDisplay,
                     store: &benilla_session::net::ObjectStore,
                     flags: MoveFlags,
                     copy_gone,
                     suppressed,
                     player: bool| {
            let caster = crate::spell::CastTimeCaster {
                level: 0,
                cast_speed: 1.0,
                ranged_attack_time: 0,
                ranged_item_delay: 0,
                is_pet: !player,
            };
            flying_refusal(
                def,
                store,
                flags,
                copy_gone,
                suppressed,
                Some(&spells),
                &mods,
                &caster,
            )
        };
        let channel = SpellDisplay {
            attributes_ex: 0x44,
            channel_interrupt_flags: 0x18,
            ..Default::default()
        };
        let no_attr = SpellDisplay {
            channel_interrupt_flags: 0x18,
            ..Default::default()
        };
        let no_channel = SpellDisplay {
            attributes_ex: 0x44,
            ..Default::default()
        };
        let other_channel = SpellDisplay {
            attributes_ex: 0x44,
            channel_interrupt_flags: 0x40,
            ..Default::default()
        };
        let mounted = fly_store(2404, |_| {});
        assert!(!check(
            &channel,
            &mounted,
            MoveFlags::empty(),
            false,
            false,
            true
        ));
        assert!(!check(&channel, &mounted, FLYING, false, false, true));
        assert!(check(&channel, &mounted, FLYING, true, false, true));
        assert!(!check(&no_attr, &mounted, FLYING, true, false, true));
        assert!(!check(&no_channel, &mounted, FLYING, true, false, true));
        assert!(!check(&other_channel, &mounted, FLYING, true, false, true));
        let dropped = fly_store(2404, |f| {
            assert!(f.drop_mount());
        });
        assert!(check(&channel, &dropped, FLYING, false, false, true));
        let held = fly_store(2404, |f| f.hold_mount(2404));
        assert!(check(&channel, &held, FLYING, false, false, true));
        let bare = fly_store(0, |_| {});
        assert!(!check(&channel, &bare, FLYING, false, false, true));
        assert!(check(&channel, &bare, FLYING, false, true, true));
        let suppressed = fly_store(0, |f| f.suppress_form());
        assert!(check(&channel, &suppressed, FLYING, false, false, true));

        let timed = || SpellDisplay {
            interrupt_flags: 0x1,
            casting_time_index: 7,
            ..Default::default()
        };
        assert!(check(&timed(), &mounted, FLYING, true, false, true));
        let zero_time = SpellDisplay {
            casting_time_index: 8,
            ..timed()
        };
        assert!(!check(&zero_time, &mounted, FLYING, true, false, true));
        let aura_only = SpellDisplay {
            interrupt_flags: 0x1,
            aura_interrupt_flags: 0x18,
            ..Default::default()
        };
        assert!(check(&aura_only, &mounted, FLYING, true, false, true));
        let aura_no_interrupt = SpellDisplay {
            interrupt_flags: 0,
            casting_time_index: 7,
            aura_interrupt_flags: 0x18,
            ..Default::default()
        };
        assert!(!check(
            &aura_no_interrupt,
            &mounted,
            FLYING,
            true,
            false,
            true
        ));
        let no_time_row = SpellDisplay {
            casting_time_index: 99,
            ..timed()
        };
        assert!(!check(&no_time_row, &mounted, FLYING, true, false, true));
        let no_interrupt = SpellDisplay {
            interrupt_flags: 0,
            ..timed()
        };
        assert!(!check(&no_interrupt, &mounted, FLYING, true, false, true));
        let repeating = SpellDisplay {
            attributes_ex2: 0x20,
            ..timed()
        };
        assert!(!check(&repeating, &mounted, FLYING, true, false, true));
        let repeating_aura = SpellDisplay {
            attributes_ex2: 0x20,
            aura_interrupt_flags: 0x18,
            ..timed()
        };
        assert!(!check(&repeating_aura, &mounted, FLYING, true, false, true));
        let ranged_zero = SpellDisplay {
            attributes: 0x2,
            ..timed()
        };
        let ranged_zero = SpellDisplay {
            casting_time_index: 8,
            ..ranged_zero
        };
        assert!(check(&ranged_zero, &mounted, FLYING, true, false, true));
        assert!(check(&ranged_zero, &mounted, FLYING, true, false, false));
        let ranged_no_row = SpellDisplay {
            casting_time_index: 99,
            ..ranged_zero
        };
        assert!(!check(&ranged_no_row, &mounted, FLYING, true, false, true));
    }

    /// The send's flying leg end to end on the player's cast attempt: a flying channel spell on
    /// a mount that would dismount refuses `0x2e` after the dismount request, while the same
    /// cast standing still sends, and an unmounted caster passes.
    #[test]
    fn a_flying_mounted_cast_is_refused_at_the_send() {
        use crate::units::creature_anim::move_flags::{MoveFlags, FLYING};
        use benilla_formats::SpellDisplay;
        const SPELL: u32 = 5102;
        let channel = || SpellDisplay {
            attributes_ex: 0x44,
            channel_interrupt_flags: 0x18,
            ..Default::default()
        };
        let run = |def: SpellDisplay,
                   store: &'static benilla_session::net::ObjectStore,
                   flags: MoveFlags| {
            let (mut world, rx) = world();
            let mut spells = Spells::empty_for_tests();
            spells.catalog =
                benilla_formats::SpellCatalog::from_displays([(SPELL, def)].into_iter().collect());
            world.insert_resource(spells);
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let mut c = ctx();
                    c.rel.self_store = Some(&*store);
                    c.self_move_flags = flags;
                    ladder.send(SPELL, &c, CastCommit::Spell);
                })
                .expect("the ladder runs as a one-shot system");
            (
                crate::frames::action::take_refusals(&mut world),
                rx.try_iter().collect::<Vec<_>>(),
            )
        };
        let mounted: &'static _ = Box::leak(Box::new(fly_store(2404, |_| {})));
        let unmounted: &'static _ = Box::leak(Box::new(fly_store(0, |_| {})));
        let (refusals, sent) = run(channel(), mounted, FLYING);
        assert_eq!(refusals, vec![CastFail::local(SPELL, 0x2e)]);
        assert!(
            sent.iter()
                .all(|c| !matches!(c, ClientCommand::CastSpell { .. })),
            "no cast packet on a flying refusal: {sent:?}"
        );
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CancelMountAura)),
            "the send dismounted first: {sent:?}"
        );
        let (refusals, sent) = run(channel(), mounted, MoveFlags::empty());
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
            "{sent:?}"
        );
        let (refusals, sent) = run(channel(), unmounted, FLYING);
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
            "{sent:?}"
        );
    }

    /// A held mount is not one the send dismounts (`0x80aee7`), so a flying channel spell on it
    /// refuses without a dismount request, and the same held mount on the ground casts.
    #[test]
    fn a_held_mount_is_not_dismounted_and_a_flying_cast_on_it_refuses() {
        use crate::units::creature_anim::move_flags::{MoveFlags, FLYING};
        use benilla_formats::SpellDisplay;
        const SPELL: u32 = 5103;
        let channel = || SpellDisplay {
            attributes_ex: 0x44,
            channel_interrupt_flags: 0x18,
            ..Default::default()
        };
        let run = |flags: MoveFlags| {
            let (mut world, rx) = world();
            let mut spells = Spells::empty_for_tests();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [(SPELL, channel())].into_iter().collect(),
            );
            world.insert_resource(spells);
            let store: &'static _ = Box::leak(Box::new(fly_store(2404, |f| f.hold_mount(2404))));
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let mut c = ctx();
                    c.rel.self_store = Some(&*store);
                    c.self_move_flags = flags;
                    ladder.send(SPELL, &c, CastCommit::Spell);
                })
                .expect("the ladder runs as a one-shot system");
            (
                crate::frames::action::take_refusals(&mut world),
                rx.try_iter().collect::<Vec<_>>(),
            )
        };
        let (refusals, sent) = run(FLYING);
        assert_eq!(refusals, vec![CastFail::local(SPELL, 0x2e)]);
        assert!(
            sent.iter().all(|c| !matches!(
                c,
                ClientCommand::CancelMountAura | ClientCommand::CastSpell { .. }
            )),
            "{sent:?}"
        );
        let (refusals, sent) = run(MoveFlags::empty());
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { .. })),
            "{sent:?}"
        );
        assert!(
            sent.iter()
                .all(|c| !matches!(c, ClientCommand::CancelMountAura)),
            "{sent:?}"
        );
    }

    /// A dropped mount copy with its field still set refuses a flying channel spell without a
    /// dismount, and a suppressed form on an unmounted caster does too.
    #[test]
    fn a_flying_cast_refuses_on_a_dropped_mount_or_a_suppressed_form() {
        use crate::units::creature_anim::move_flags::FLYING;
        use benilla_formats::SpellDisplay;
        const SPELL: u32 = 5104;
        let run = |store: &'static benilla_session::net::ObjectStore| {
            let (mut world, rx) = world();
            let mut spells = Spells::empty_for_tests();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [(
                    SPELL,
                    SpellDisplay {
                        attributes_ex: 0x44,
                        channel_interrupt_flags: 0x18,
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            );
            world.insert_resource(spells);
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let mut c = ctx();
                    c.rel.self_store = Some(&*store);
                    c.self_move_flags = FLYING;
                    ladder.send(SPELL, &c, CastCommit::Spell);
                })
                .expect("the ladder runs as a one-shot system");
            (
                crate::frames::action::take_refusals(&mut world),
                rx.try_iter().collect::<Vec<_>>(),
            )
        };
        for (name, store) in [
            (
                "dropped mount",
                fly_store(2404, |f| {
                    f.drop_mount();
                }),
            ),
            ("suppressed form", fly_store(0, |f| f.suppress_form())),
        ] {
            let leaked: &'static _ = Box::leak(Box::new(store));
            let (refusals, sent) = run(leaked);
            assert_eq!(refusals, vec![CastFail::local(SPELL, 0x2e)], "{name}");
            assert!(
                sent.iter().all(|c| !matches!(
                    c,
                    ClientCommand::CancelMountAura | ClientCommand::CastSpell { .. }
                )),
                "{name}: {sent:?}"
            );
        }
    }

    /// The pet's send takes the same flying leg on its own store and flags (`0x80afe3`): a
    /// flying pet with a dropped mount copy refuses its channel spell, and standing still sends.
    #[test]
    fn a_flying_pet_cast_is_refused_at_its_send() {
        use crate::units::creature_anim::move_flags::{MoveFlags, FLYING};
        use benilla_formats::SpellDisplay;
        const SPELL: u32 = 5105;
        const PET: u64 = 0x2a;
        let run = |flags: MoveFlags| {
            let (mut world, rx) = world();
            let mut spells = Spells::empty_for_tests();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [(
                    SPELL,
                    SpellDisplay {
                        attributes_ex: 0x44,
                        channel_interrupt_flags: 0x18,
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            );
            world.insert_resource(spells);
            let pet: &'static _ = Box::leak(Box::new(fly_store(2404, |f| {
                f.drop_mount();
            })));
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    let mut c = ctx();
                    c.self_guid = Some(PET);
                    c.rel.self_store = Some(&*pet);
                    c.self_move_flags = flags;
                    ladder.send_pet(SPELL, &c, PET);
                })
                .expect("the ladder runs as a one-shot system");
            (
                crate::frames::action::take_refusals(&mut world),
                rx.try_iter().collect::<Vec<_>>(),
            )
        };
        let (refusals, sent) = run(FLYING);
        assert_eq!(refusals, vec![CastFail::local(SPELL, 0x2e)]);
        assert!(
            sent.iter()
                .all(|c| !matches!(c, ClientCommand::PetCastSpell { .. })),
            "{sent:?}"
        );
        let (refusals, sent) = run(MoveFlags::empty());
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::PetCastSpell { .. })),
            "{sent:?}"
        );
    }

    /// The pet cursor commit takes the same flying leg on the pet's own store and flags
    /// (`0x80afe3`-`0x80b0ae`): a flying mounted pet's channel click refuses `0x2e`, standing sends.
    #[test]
    fn a_flying_pet_cursor_commit_is_refused_at_the_send() {
        use crate::units::creature_anim::move_flags::{MoveFlags, FLYING};
        use benilla_formats::SpellDisplay;
        const SPELL: u32 = 5107;
        const PET: u64 = 0x2a;
        let run = |flags: MoveFlags| {
            let (mut world, rx, _me) = sender_world();
            let mut spells = Spells::empty_for_tests();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [(
                    SPELL,
                    SpellDisplay {
                        attributes_ex: 0x44,
                        channel_interrupt_flags: 0x18,
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            );
            world.insert_resource(spells);
            let pet = world
                .spawn((
                    fly_store(2404, |f| {
                        f.drop_mount();
                    }),
                    crate::net::RemoteMotion {
                        wow_pos: [0.0; 3],
                        orientation: 0.0,
                        flags,
                        pitch: 0.0,
                        speed: 0.0,
                        base_speed: None,
                        vertical_velocity: 0.0,
                        air: None,
                        jump_xy_vel: [0.0; 2],
                        fall_start_z: None,
                        fall: None,
                        pending: Default::default(),
                        relay: Default::default(),
                        last_apply_ms: 0.0,
                        last_apply_pos: [0.0; 3],
                    },
                ))
                .id();
            world
                .resource_mut::<benilla_session::net::GuidIndex>()
                .0
                .insert(PET, pet);
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    ladder.commit_targeted(
                        SPELL,
                        CastCommit::Pet { caster: PET },
                        TargetedBind::Unit(0x99),
                    );
                })
                .expect("the commit runs as a one-shot system");
            (
                crate::frames::action::take_refusals(&mut world),
                rx.try_iter().collect::<Vec<_>>(),
            )
        };
        let (refusals, sent) = run(FLYING);
        assert_eq!(refusals, vec![CastFail::local(SPELL, 0x2e)]);
        assert!(
            sent.iter()
                .all(|c| !matches!(c, ClientCommand::PetCastSpell { .. })),
            "{sent:?}"
        );
        let (refusals, sent) = run(MoveFlags::empty());
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::PetCastSpell { .. })),
            "{sent:?}"
        );
    }

    /// The pet cursor commit runs the send's stand, mount and form legs (`0x80ae90`-`0x80afa7`)
    /// on the pet with the auto checks false (`0x71b090`, `0x71b0c0`, `0x71b130` answer for the
    /// active player alone): seated refuses 0x3e, mounted 0x39, and the form its own reason;
    /// `Attributes` 0x8000000 and 0x1000000 waive the first two (`0x80ae90`, `0x80aedb`).
    #[test]
    fn a_pet_cursor_commit_reads_the_send_stand_mount_and_form_legs() {
        use benilla_formats::SpellDisplay;
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_BYTES_1, FIELD_UNIT_BYTES_2, FIELD_UNIT_HEALTH,
            FIELD_UNIT_MOUNTDISPLAYID,
        };
        const SPELL: u32 = 5001;
        const PET: u64 = 0x2a;
        let run = |def: SpellDisplay, extra: &[(u16, u32)]| {
            let (mut world, rx, _me) = sender_world();
            let mut spells = Spells::empty_for_tests();
            spells.catalog =
                benilla_formats::SpellCatalog::from_displays([(SPELL, def)].into_iter().collect());
            world.insert_resource(spells);
            let mut pairs = vec![(FIELD_OBJECT_TYPE, 0x19), (FIELD_UNIT_HEALTH, 100)];
            pairs.extend_from_slice(extra);
            let pet = world
                .spawn(benilla_session::net::ObjectStore(
                    benilla_protocol::ObjectFields::from_pairs(&pairs),
                ))
                .id();
            world
                .resource_mut::<benilla_session::net::GuidIndex>()
                .0
                .insert(PET, pet);
            world
                .run_system_once(move |mut ladder: CastLadder| {
                    ladder.commit_targeted(
                        SPELL,
                        CastCommit::Pet { caster: PET },
                        TargetedBind::Unit(0x99),
                    );
                })
                .expect("the commit runs as a one-shot system");
            (
                crate::frames::action::take_refusals(&mut world),
                rx.try_iter().collect::<Vec<_>>(),
            )
        };
        let plain = || SpellDisplay::default();
        let refused = |(refusals, sent): (Vec<CastFail>, Vec<ClientCommand>), reason: u8| {
            assert_eq!(refusals, vec![CastFail::local(SPELL, reason)]);
            assert!(
                sent.iter()
                    .all(|c| !matches!(c, ClientCommand::PetCastSpell { .. })),
                "{sent:?}"
            );
        };
        let sent_cast = |(refusals, sent): (Vec<CastFail>, Vec<ClientCommand>)| {
            assert!(refusals.is_empty(), "{refusals:?}");
            assert!(
                sent.iter()
                    .any(|c| matches!(c, ClientCommand::PetCastSpell { .. })),
                "{sent:?}"
            );
        };
        // Seated: refusal 0x3e with the auto-stand check off for a pet.
        refused(run(plain(), &[(FIELD_UNIT_BYTES_1, 1)]), 0x3e);
        sent_cast(run(plain(), &[]));
        // Mounted: refusal 0x39 with the auto-dismount check off for a pet.
        refused(run(plain(), &[(FIELD_UNIT_MOUNTDISPLAYID, 2410)]), 0x39);
        let waives = |attributes| SpellDisplay {
            attributes,
            ..Default::default()
        };
        sent_cast(run(waives(0x0800_0000), &[(FIELD_UNIT_BYTES_1, 1)]));
        sent_cast(run(
            waives(0x0100_0000),
            &[(FIELD_UNIT_MOUNTDISPLAYID, 2410)],
        ));
        // Shaped: the form check's own refusal (`NotShapeshift`, 0x3d) with auto-unshift off.
        let shifted = [(FIELD_UNIT_BYTES_2, 15u32 << 24)];
        refused(
            run(
                SpellDisplay {
                    stances_not: 1 << 14,
                    ..Default::default()
                },
                &shifted,
            ),
            0x3d,
        );
        sent_cast(run(
            SpellDisplay {
                stances: 1 << 14,
                ..Default::default()
            },
            &shifted,
        ));
    }

    /// A mounted pet whose creature record has type flag 0x800 casts mounted (`0x715f70`), in the attempt (`0x739e86`) and at the cursor's send (`0x80aef8`); without the flag it is refused.
    #[test]
    fn a_pet_that_fights_mounted_casts_from_its_mount() {
        use benilla_protocol::field::{
            FIELD_OBJECT_ENTRY, FIELD_OBJECT_TYPE, FIELD_UNIT_HEALTH, FIELD_UNIT_MOUNTDISPLAYID,
        };
        const SPELL: u32 = 5001;
        const PET: u64 = 0x2a;
        const ENTRY: u32 = 28605;
        for cursor in [true, false] {
            for type_flags in [0x800, 0] {
                let (mut world, rx, _me) = sender_world();
                let mut spells = Spells::empty_for_tests();
                spells.catalog = benilla_formats::SpellCatalog::from_displays(
                    [(SPELL, benilla_formats::SpellDisplay::default())]
                        .into_iter()
                        .collect(),
                );
                world.insert_resource(spells);
                world.init_resource::<crate::units::names::NameCache>();
                world
                    .resource_mut::<crate::units::names::NameCache>()
                    .insert_creature(
                        ENTRY,
                        Some(crate::units::names::CreatureRecord {
                            type_flags,
                            ..Default::default()
                        }),
                    );
                let store = || {
                    benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(
                        &[
                            (FIELD_OBJECT_TYPE, 0x9),
                            (FIELD_OBJECT_ENTRY, ENTRY),
                            (FIELD_UNIT_HEALTH, 100),
                            (FIELD_UNIT_MOUNTDISPLAYID, 2410),
                        ],
                    ))
                };
                let pet = world.spawn(store()).id();
                world
                    .resource_mut::<benilla_session::net::GuidIndex>()
                    .0
                    .insert(PET, pet);
                let leaked: &'static _ = Box::leak(Box::new(store()));
                world
                    .run_system_once(move |mut ladder: CastLadder| {
                        if cursor {
                            ladder.commit_targeted(
                                SPELL,
                                CastCommit::Pet { caster: PET },
                                TargetedBind::Unit(0x99),
                            );
                        } else {
                            let mut c = ctx();
                            c.self_guid = Some(PET);
                            c.auto_dismount = false;
                            c.rel.self_store = Some(leaked);
                            ladder.send_pet(SPELL, &c, PET);
                        }
                    })
                    .expect("the cast runs as a one-shot system");
                let refusals = crate::frames::action::take_refusals(&mut world);
                let casts = rx
                    .try_iter()
                    .filter(|c| matches!(c, ClientCommand::PetCastSpell { .. }))
                    .count();
                if type_flags == 0 {
                    assert_eq!(refusals, vec![CastFail::local(SPELL, 0x39)], "{cursor}");
                    assert_eq!(casts, 0, "{cursor}");
                } else {
                    assert!(refusals.is_empty(), "{cursor}: {refusals:?}");
                    assert_eq!(casts, 1, "{cursor}");
                }
            }
        }
    }

    /// The cursor's send (`0x80ac90` at its click) takes the flying leg too: with the mover
    /// flying and auto-dismount on for flight, a mounted channel click refuses `0x2e`.
    #[test]
    fn a_flying_cursor_commit_is_refused_at_the_send() {
        use crate::units::creature_anim::move_flags::FLYING;
        use benilla_formats::SpellDisplay;
        const SPELL: u32 = 5106;
        let (mut world, rx, me) = sender_world();
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                SPELL,
                SpellDisplay {
                    attributes_ex: 0x44,
                    channel_interrupt_flags: 0x18,
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        world.insert_resource(spells);
        world.insert_resource(crate::player::Player::with_move_flags(FLYING));
        world.insert_resource(cast_target::AutoDismount {
            ground: true,
            flying: true,
        });
        world.entity_mut(me).insert(fly_store(2404, |_| {}));
        world
            .run_system_once(move |mut ladder: CastLadder| {
                ladder.commit_targeted(SPELL, CastCommit::Spell, TargetedBind::Unit(0x99));
            })
            .expect("the commit runs as a one-shot system");
        assert_eq!(
            crate::frames::action::take_refusals(&mut world),
            vec![CastFail::local(SPELL, 0x2e)]
        );
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            sent.iter()
                .all(|c| !matches!(c, ClientCommand::CastSpell { .. })),
            "{sent:?}"
        );
    }

    /// The cursor's send drops a flight form and then the flying leg refuses (`0x80af88` before
    /// `0x80afe3`): the form's aura cancel goes out and no cast follows.
    #[test]
    fn a_flying_cursor_commit_dropping_its_form_sends_the_cancel_then_refuses() {
        use crate::units::creature_anim::move_flags::FLYING;
        use benilla_formats::{SpellCastTime, SpellCastTimeCatalog, SpellDisplay};
        const SPELL: u32 = 5107;
        const FORM: u32 = 27;
        const FORM_SPELL: u32 = 33943;
        let (mut world, rx, me) = sender_world();
        let mut spells = Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (
                    SPELL,
                    SpellDisplay {
                        attributes: 0x0001_0000,
                        interrupt_flags: 0x1,
                        casting_time_index: 7,
                        ..Default::default()
                    },
                ),
                (
                    FORM_SPELL,
                    SpellDisplay {
                        shapeshift_form: Some(FORM),
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        spells.cast_times = SpellCastTimeCatalog::from_rows([(
            7,
            SpellCastTime {
                base_ms: 1500,
                per_level_ms: 0,
                minimum_ms: 0,
            },
        )]);
        world.insert_resource(spells);
        world.insert_resource(crate::player::Player::with_move_flags(FLYING));
        world.insert_resource(cast_target::AutoDismount {
            ground: true,
            flying: true,
        });
        let auras = crate::units::unit_auras::UnitAuras::of(
            1,
            &[(
                0,
                FORM_SPELL,
                benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE | 1,
            )],
        );
        world.entity_mut(me).insert((
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_MAXHEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_BYTES_2, FORM << 24),
            ])),
            auras,
        ));
        world
            .run_system_once(move |mut ladder: CastLadder| {
                ladder.commit_targeted(SPELL, CastCommit::Spell, TargetedBind::Unit(0x99));
            })
            .expect("the commit runs as a one-shot system");
        let reasons: Vec<u8> = crate::frames::action::take_refusals(&mut world)
            .iter()
            .map(|r| r.reason)
            .collect();
        crate::frames::cast::PressEdges::run_tails(&mut world);
        assert_eq!(reasons, [0x2e]);
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(
                sent.as_slice(),
                [ClientCommand::CancelAura { spell_id }] if *spell_id == FORM_SPELL
            ),
            "the form's cancel alone: {sent:?}"
        );
    }

    /// One held item for [`geared_cast`]: its guid's low word, the player field its guid sits in, or
    /// the container's slot, and the template and instance words the rungs read.
    #[derive(Clone, Copy)]
    struct Gear {
        low: u32,
        at: GearAt,
        entry: u32,
        class: u32,
        subclass: u32,
        ammo_type: u32,
        flags: u32,
        durability: (u32, u32),
    }

    #[derive(Clone, Copy, PartialEq)]
    enum GearAt {
        /// An index of the player's 0-based slot array, as `PLAYER_FIELD_INV_SLOT_HEAD` counts it.
        Player(u16),
        /// Inside the quiver worn in the first bag slot.
        Quiver,
    }

    const RANGED_AT: GearAt = GearAt::Player(17);

    fn gear(low: u32, at: GearAt, entry: u32, class: u32, subclass: u32) -> Gear {
        Gear {
            low,
            at,
            entry,
            class,
            subclass,
            ammo_type: 0,
            flags: 0,
            durability: (0, 0),
        }
    }

    /// The player's cast attempt of spell 5200 wearing `worn`, with `extra` fields over its own.
    fn geared_cast(
        def: benilla_formats::SpellDisplay,
        worn: &[Gear],
        extra: &[(u16, u32)],
    ) -> (Vec<u8>, usize) {
        use benilla_protocol::field as f;
        const SPELL: u32 = 5200;
        const HIGH: u32 = 0x4000_0000;
        const QUIVER: u32 = 0x99;
        let guid = |low: u32| (u64::from(HIGH) << 32) | u64::from(low);
        let (mut world, rx) = world();
        let mut spells = Spells::empty_for_tests();
        spells.catalog =
            benilla_formats::SpellCatalog::from_displays([(SPELL, def)].into_iter().collect());
        world.insert_resource(spells);
        let mut mine = vec![
            (f::FIELD_OBJECT_TYPE, 0x19),
            (f::FIELD_UNIT_HEALTH, 100),
            (f::FIELD_UNIT_MAXHEALTH, 100),
        ];
        let slot = |mine: &mut Vec<(u16, u32)>, slot: u16, low: u32| {
            mine.push((f::FIELD_PLAYER_INV_SLOT_HEAD + 2 * slot, low));
            mine.push((f::FIELD_PLAYER_INV_SLOT_HEAD + 2 * slot + 1, HIGH));
        };
        let mut quiver = vec![
            (f::FIELD_OBJECT_TYPE, 0x6),
            (f::FIELD_CONTAINER_NUM_SLOTS, 16),
        ];
        for g in worn {
            match g.at {
                GearAt::Player(at) => slot(&mut mine, at, g.low),
                GearAt::Quiver => {
                    quiver.push((f::FIELD_CONTAINER_SLOT_1, g.low));
                    quiver.push((f::FIELD_CONTAINER_SLOT_1 + 1, HIGH));
                }
            }
            crate::items::test_spawn_item(
                &mut world,
                guid(g.low),
                benilla_protocol::ObjectFields::from_pairs(&[
                    (f::FIELD_OBJECT_TYPE, 0x2),
                    (f::FIELD_OBJECT_ENTRY, g.entry),
                    (f::FIELD_ITEM_FLAGS, g.flags),
                    (f::FIELD_ITEM_DURABILITY, g.durability.0),
                    (f::FIELD_ITEM_MAXDURABILITY, g.durability.1),
                ]),
                false,
            );
            let mut t = crate::items::test_template("Gear");
            t.class = g.class;
            t.subclass = g.subclass;
            t.ammo_type = g.ammo_type;
            world
                .resource_mut::<Items>()
                .insert_template(g.entry, Some(t));
        }
        if worn.iter().any(|g| g.at == GearAt::Quiver) {
            slot(&mut mine, 19, QUIVER);
            crate::items::test_spawn_item(
                &mut world,
                guid(QUIVER),
                benilla_protocol::ObjectFields::from_pairs(&quiver),
                true,
            );
        }
        let mut displays = crate::units::entities::ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        );
        for g in worn {
            displays.item_dbc.insert(
                g.entry,
                benilla_formats::ItemDbcRow {
                    class: g.class as u8,
                    subclass: g.subclass as u8,
                    ..Default::default()
                },
            );
        }
        world.insert_resource(displays);
        mine.extend_from_slice(extra);
        let store: &'static benilla_session::net::ObjectStore = Box::leak(Box::new(
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&mine)),
        ));
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let mut c = ctx();
                c.rel.self_store = Some(store);
                ladder.send(SPELL, &c, CastCommit::Spell);
            })
            .expect("the ladder runs as a one-shot system");
        let refused = crate::frames::action::take_refusals(&mut world);
        let sent = rx
            .try_iter()
            .filter(|c| matches!(c, ClientCommand::CastSpell { .. }))
            .count();
        (refused.iter().map(|r| r.reason).collect(), sent)
    }

    /// A ranged-slot spell's weapon search reads slot 17 alone (`0x809434`-`0x809442`): the class it
    /// asks for in the main hand refuses it, where the same spell without the bit casts.
    #[test]
    fn a_ranged_spells_weapon_is_not_found_in_the_main_hand() {
        let spell = |attributes| benilla_formats::SpellDisplay {
            attributes,
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << 7,
            ..Default::default()
        };
        let sword = gear(0xb0, GearAt::Player(15), 3001, 2, 7);
        let no_weapon = benilla_protocol::messages::wotlk_cast_fail_shared(0x1d);
        assert_eq!(geared_cast(spell(0x2), &[sword], &[]), (vec![no_weapon], 0));
        assert_eq!(geared_cast(spell(0), &[sword], &[]), (vec![], 1));
    }

    /// The slot 17 item test (`0x80d4da` -> `0x6d71a0`): item flag `0x10` refuses a sound item
    /// (`0x6d71c2`) and flag `0x8` lets a broken one pass (`0x6d71ab`).
    #[test]
    fn the_ranged_slots_item_flags_decide_a_broken_and_a_barred_item() {
        let spell = || benilla_formats::SpellDisplay {
            attributes: 0x2,
            equipped_item_class: -1,
            ..Default::default()
        };
        let bow = |flags, durability| Gear {
            flags,
            durability,
            ..gear(0xb0, RANGED_AT, 3001, 2, 2)
        };
        let refused = benilla_protocol::messages::wotlk_cast_fail_shared(0x1c);
        for (flags, durability, passes) in [
            (0, (45, 45), true),
            (0, (0, 45), false),
            (0x8, (0, 45), true),
            (0x10, (45, 45), false),
            (0x18, (0, 45), false),
            // No maximum is no durability at all (`0x6d71b0`).
            (0, (0, 0), true),
        ] {
            let expect = if passes {
                (vec![], 1)
            } else {
                (vec![refused], 0)
            };
            assert_eq!(
                geared_cast(spell(), &[bow(flags, durability)], &[]),
                expect,
                "flags {flags:#x}, durability {durability:?}"
            );
        }
    }

    /// The ammo search (`0x8095b2` -> `0x7ffd60`) walks the bags for the selected entry itself:
    /// arrows in the quiver count, and other arrows of the same kind do not (`0x7ffd8c`).
    #[test]
    fn the_selected_ammo_itself_is_looked_for_in_the_bags() {
        use benilla_protocol::field::FIELD_PLAYER_AMMO_ID;
        const SELECTED: u32 = 2512;
        const OTHER: u32 = 2515;
        let shot = || benilla_formats::SpellDisplay {
            attributes: 0x2,
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << 2,
            ..Default::default()
        };
        let bow = Gear {
            ammo_type: 2,
            ..gear(0xb0, RANGED_AT, 3001, 2, 2)
        };
        let arrows = |at, entry| gear(0xa1, at, entry, 6, 2);
        let ammo = [(FIELD_PLAYER_AMMO_ID, SELECTED)];
        let no_ammo = benilla_protocol::messages::wotlk_cast_fail_shared(0x34);
        assert_eq!(
            geared_cast(shot(), &[bow, arrows(GearAt::Quiver, SELECTED)], &ammo),
            (vec![], 1),
            "the selected arrows in the quiver"
        );
        assert_eq!(
            geared_cast(shot(), &[bow, arrows(GearAt::Player(23), SELECTED)], &ammo),
            (vec![], 1),
            "the selected arrows in the backpack"
        );
        assert_eq!(
            geared_cast(shot(), &[bow, arrows(GearAt::Player(23), OTHER)], &ammo),
            (vec![no_ammo], 0),
            "other arrows carried, the selected ones gone"
        );
        // Selected arrows whose record is known, only the other kind left in the quiver.
        let elsewhere = gear(0xa2, GearAt::Player(39), SELECTED, 6, 2);
        assert_eq!(
            geared_cast(
                shot(),
                &[bow, arrows(GearAt::Quiver, OTHER), elsewhere],
                &ammo
            ),
            (vec![no_ammo], 0),
            "the selected arrows in the bank"
        );
    }

    /// The ammo search reads the carried item's class and subclass from `Item.dbc`
    /// (`0x7ffd60` -> `0x707220`/`0x707250`): the selected arrows with an `Item.dbc` row alone send.
    #[test]
    fn a_carried_selected_ammo_with_a_dbc_row_and_no_template_passes() {
        const AMMO: u32 = 2512;
        let def = || benilla_formats::SpellDisplay {
            attributes: 0x2,
            equipped_item_class: 2,
            equipped_item_subclass_mask: 1 << 2,
            ..Default::default()
        };
        let (refusals, sent) = ranged_attempt(
            def(),
            Some((3001, 2, 2, 2, 0, 0, (45, 45))),
            AMMO,
            Some((AMMO, 6, 2)),
            None,
        );
        assert!(refusals.is_empty(), "{refusals:?}");
        assert!(
            sent.iter()
                .any(|c| matches!(c, ClientCommand::CastSpell { spell_id: 5001, .. })),
            "{sent:?}"
        );
    }

    /// The ranged legs run ahead of crowd control (`0x80d47f` before `0x80d6d1`): a stunned caster
    /// with an empty ranged slot reads the item refusal, and with the item the stun's.
    #[test]
    fn an_empty_ranged_slot_is_named_ahead_of_a_stun() {
        use benilla_protocol::field::FIELD_UNIT_FLAGS;
        let spell = || benilla_formats::SpellDisplay {
            attributes: 0x2,
            equipped_item_class: -1,
            ..Default::default()
        };
        let stunned = [(FIELD_UNIT_FLAGS, 0x0004_0000)];
        let item = benilla_protocol::messages::wotlk_cast_fail_shared(0x1c);
        assert_eq!(geared_cast(spell(), &[], &stunned), (vec![item], 0));
        let (refused, sent) = geared_cast(spell(), &[gear(0xb0, RANGED_AT, 3001, 2, 2)], &stunned);
        assert_eq!((refused.len(), sent), (1, 0), "the stun refuses");
        assert_ne!(refused, [item]);
    }

    /// Our cast attempt in the air: `def` as spell 5300 with cast time row 7 of 1.5 s and row 8 of
    /// none, on `store`; the refusals and the packets that left.
    fn airborne_cast(
        def: benilla_formats::SpellDisplay,
        others: Vec<(u32, benilla_formats::SpellDisplay)>,
        store: &'static benilla_session::net::ObjectStore,
        auras: Option<&'static crate::units::unit_auras::UnitAuras>,
    ) -> (Vec<u8>, Vec<ClientCommand>) {
        use crate::units::creature_anim::move_flags::FLYING;
        const SPELL: u32 = 5300;
        let (mut world, rx) = world();
        let mut spells = Spells::empty_for_tests();
        let row = |base_ms| benilla_formats::SpellCastTime {
            base_ms,
            per_level_ms: 0,
            minimum_ms: 0,
        };
        spells.cast_times =
            benilla_formats::SpellCastTimeCatalog::from_rows([(7, row(1500)), (8, row(0))]);
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            others.into_iter().chain([(SPELL, def)]).collect(),
        );
        world.insert_resource(spells);
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let mut c = ctx();
                c.rel.self_store = Some(store);
                c.self_auras = auras;
                c.self_move_flags = FLYING;
                ladder.send(SPELL, &c, CastCommit::Spell);
            })
            .expect("the ladder runs as a one-shot system");
        let refused = crate::frames::action::take_refusals(&mut world);
        crate::frames::cast::PressEdges::run_tails(&mut world);
        (
            refused.iter().map(|r| r.reason).collect(),
            rx.try_iter().collect(),
        )
    }

    /// The send's interruptible arm in the air (`0x80b056`-`0x80b0ae`), through the cast attempt on a
    /// flying mount: a cast time or an aura the flight breaks refuses, and each exemption casts.
    #[test]
    fn a_flying_rider_casts_only_what_flight_does_not_interrupt() {
        use benilla_formats::SpellDisplay;
        let mounted: &'static _ = Box::leak(Box::new(fly_store(2404, |_| {})));
        let timed = || SpellDisplay {
            interrupt_flags: 0x1,
            casting_time_index: 7,
            ..Default::default()
        };
        let instant = || SpellDisplay {
            casting_time_index: 8,
            ..timed()
        };
        for (name, def, refused) in [
            ("a cast time", timed(), true),
            ("instant", instant(), false),
            (
                "an instant aura flight breaks",
                SpellDisplay {
                    aura_interrupt_flags: 0x8,
                    ..instant()
                },
                true,
            ),
            (
                "an instant aura something else breaks",
                SpellDisplay {
                    aura_interrupt_flags: 0x4,
                    ..instant()
                },
                false,
            ),
            (
                "a repeating shot",
                SpellDisplay {
                    attributes_ex2: 0x20,
                    ..timed()
                },
                false,
            ),
            (
                "a cast movement leaves alone",
                SpellDisplay {
                    interrupt_flags: 0,
                    ..timed()
                },
                false,
            ),
        ] {
            let (reasons, sent) = airborne_cast(def, vec![], mounted, None);
            let casts = sent
                .iter()
                .filter(|c| matches!(c, ClientCommand::CastSpell { .. }))
                .count();
            let expect = if refused {
                (vec![0x2e], 0)
            } else {
                (vec![], 1)
            };
            assert_eq!((reasons, casts), expect, "{name}");
        }
    }

    /// The caster and the time facts of one [`timed_cast`].
    #[derive(Clone, Copy)]
    struct Timed {
        attributes: u32,
        base_ms: i32,
        per_level_ms: i32,
        /// Our cast speed, then the pet's.
        speeds: (f32, f32),
        /// Our ranged attack time, over a worn delay of 3000.
        attack_ms: u32,
        /// Our skill in the spell's line.
        skill: u32,
        /// The pet's `UNIT_FIELD_PETNUMBER`.
        pet_number: u32,
        /// The worn sword's weapon subclass for the `0x6d4920` skill swap, `None` for no sword.
        weapon: Option<u32>,
    }

    const TIMED: Timed = Timed {
        attributes: 0,
        base_ms: 1500,
        per_level_ms: 0,
        speeds: (1.0, 1.0),
        attack_ms: 0,
        skill: 0,
        pet_number: 7,
        weapon: None,
    };

    /// Where a cast reads its time: the attempt's moving leg or the send's flying leg.
    #[derive(Clone, Copy, Debug)]
    enum TimedLeg {
        Running,
        Flying,
        FlyingClick,
    }

    const TIMED_LEGS: [TimedLeg; 3] = [TimedLeg::Running, TimedLeg::Flying, TimedLeg::FlyingClick];

    /// Whether our cast, or with `by_pet` our pet's, is refused `0x2e` on `leg`; anything but that or one sent cast fails.
    fn timed_cast(t: Timed, leg: TimedLeg, by_pet: bool) -> bool {
        use crate::units::creature_anim::move_flags::{FLYING, FORWARD};
        use benilla_formats::{SpellCastTime, SpellCastTimeCatalog, SpellDisplay};
        use benilla_protocol::field as f;
        const SPELL: u32 = 5310;
        const LINE: u32 = 200;
        const PET: u64 = 0xF140_0000_0000_0020;
        const BOW: u64 = 0x4000_0000_0000_0042;
        const BOW_ENTRY: u32 = 3000;
        const WEAPON_SKILL: u32 = 900_090;
        const WEAPON_LINE: u32 = 201;
        const SWORD: u64 = 0x4000_0000_0000_0043;
        const SWORD_ENTRY: u32 = 3001;
        let (mut world, rx, me) = sender_world();
        let mut spells = Spells::empty_for_tests();
        let mut defs = std::collections::HashMap::from([(
            SPELL,
            SpellDisplay {
                attributes: t.attributes,
                interrupt_flags: 0x1,
                casting_time_index: 7,
                equipped_item_class: if t.weapon.is_some() { 2 } else { -1 },
                equipped_item_subclass_mask: t.weapon.map_or(0, |sub| 1 << sub),
                ..Default::default()
            },
        )]);
        if let Some(sub) = t.weapon {
            defs.insert(
                WEAPON_SKILL,
                SpellDisplay {
                    attributes: 0x40,
                    equipped_item_class: 2,
                    equipped_item_subclass_mask: 1 << sub,
                    max_level: 60,
                    ..Default::default()
                },
            );
        }
        spells.catalog = benilla_formats::SpellCatalog::from_displays(defs);
        spells.cast_times = SpellCastTimeCatalog::from_rows([(
            7,
            SpellCastTime {
                base_ms: t.base_ms,
                per_level_ms: t.per_level_ms,
                minimum_ms: -10_000,
            },
        )]);
        world.insert_resource(spells);
        let mut lines = vec![(SPELL, LINE)];
        if t.weapon.is_some() {
            lines.push((WEAPON_SKILL, WEAPON_LINE));
        }
        world.insert_resource(crate::frames::spellbook::SkillLines {
            catalog: std::sync::Arc::new(benilla_formats::SkillLineCatalog::from_spell_lines(
                lines,
            )),
        });
        world.init_resource::<crate::frames::pet::PetBar>();
        world
            .resource_mut::<crate::frames::pet::PetBar>()
            .spells
            .pet_guid = PET;
        world.insert_resource(cast_target::AutoDismount {
            ground: true,
            flying: true,
        });
        let mut bow = crate::items::test_template("Bow");
        bow.delay_ms = 3000;
        world
            .resource_mut::<Items>()
            .insert_template(BOW_ENTRY, Some(bow));
        crate::items::test_spawn_item(
            &mut world,
            BOW,
            benilla_protocol::ObjectFields::from_pairs(&[
                (f::FIELD_OBJECT_TYPE, 0x3),
                (f::FIELD_OBJECT_ENTRY, BOW_ENTRY),
            ]),
            false,
        );
        if let Some(sub) = t.weapon {
            let mut sword = crate::items::test_template("Sword");
            sword.class = 2;
            sword.subclass = sub;
            world
                .resource_mut::<Items>()
                .insert_template(SWORD_ENTRY, Some(sword));
            crate::items::test_spawn_item(
                &mut world,
                SWORD,
                benilla_protocol::ObjectFields::from_pairs(&[
                    (f::FIELD_OBJECT_TYPE, 0x3),
                    (f::FIELD_OBJECT_ENTRY, SWORD_ENTRY),
                ]),
                false,
            );
        }
        let mut displays = crate::units::entities::ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(Default::default()),
        );
        displays.item_dbc.insert(
            BOW_ENTRY,
            benilla_formats::ItemDbcRow {
                display: 8106,
                ..Default::default()
            },
        );
        if let Some(sub) = t.weapon {
            displays.item_dbc.insert(
                SWORD_ENTRY,
                benilla_formats::ItemDbcRow {
                    class: 2,
                    subclass: sub as u8,
                    ..Default::default()
                },
            );
        }
        world.insert_resource(displays);
        let flying = !matches!(leg, TimedLeg::Running);
        let slot =
            f::FIELD_PLAYER_INV_SLOT_HEAD + 2 * u16::from(crate::items::EQUIPMENT_SLOT_RANGED);
        // A flown caster keeps a dropped mount, which the flying leg takes and the mounted one passes.
        let body = |type_mask: u32, speed: f32, more: &[(u16, u32)]| {
            let mut fields = vec![
                (f::FIELD_OBJECT_TYPE, type_mask),
                (f::FIELD_UNIT_HEALTH, 100),
                (f::FIELD_UNIT_LEVEL, 80),
                (f::FIELD_UNIT_MOD_CAST_SPEED, speed.to_bits()),
                (f::FIELD_UNIT_MOUNTDISPLAYID, if flying { 2404 } else { 0 }),
            ];
            fields.extend(more);
            let mut fields = benilla_protocol::ObjectFields::from_pairs(&fields);
            if flying {
                fields.drop_mount();
            }
            benilla_session::net::ObjectStore(fields)
        };
        let mut own = vec![
            (f::FIELD_UNIT_SUMMON, PET as u32),
            (f::FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            (f::FIELD_UNIT_RANGEDATTACKTIME, t.attack_ms),
            (slot, BOW as u32),
            (slot + 1, (BOW >> 32) as u32),
            (f::FIELD_PLAYER_SKILL_INFO_1_1, LINE),
            (f::FIELD_PLAYER_SKILL_INFO_1_1 + 1, t.skill | 400 << 16),
        ];
        if t.weapon.is_some() {
            let main = f::FIELD_PLAYER_INV_SLOT_HEAD
                + 2 * u16::from(crate::items::EQUIPMENT_SLOT_MAINHAND);
            own.push((main, SWORD as u32));
            own.push((main + 1, (SWORD >> 32) as u32));
            own.push((f::FIELD_PLAYER_SKILL_INFO_1_1 + 3, WEAPON_LINE));
            own.push((f::FIELD_PLAYER_SKILL_INFO_1_1 + 4, 400 | 400 << 16));
            own.push((
                benilla_protocol::field::player_visible_item_entry_field(15),
                SWORD_ENTRY,
            ));
        }
        let ours = body(0x19, t.speeds.0, &own);
        let pets = body(
            0x9,
            t.speeds.1,
            &[
                (f::FIELD_UNIT_PETNUMBER, t.pet_number),
                // A pet's ranged attempt needs its virtual ranged item (`0x80d5af`).
                (f::FIELD_UNIT_VIRTUAL_ITEM_SLOT_ID + 2, BOW_ENTRY),
            ],
        );
        let flags = if flying { FLYING } else { FORWARD };
        world.insert_resource(crate::player::Player::with_move_flags(flags));
        world.entity_mut(me).insert(ours.clone());
        let pet = world
            .spawn((
                pets.clone(),
                crate::net::RemoteMotion {
                    wow_pos: [0.0; 3],
                    orientation: 0.0,
                    flags,
                    pitch: 0.0,
                    speed: 0.0,
                    base_speed: None,
                    vertical_velocity: 0.0,
                    air: None,
                    jump_xy_vel: [0.0; 2],
                    fall_start_z: None,
                    fall: None,
                    pending: Default::default(),
                    relay: Default::default(),
                    last_apply_ms: 0.0,
                    last_apply_pos: [0.0; 3],
                },
            ))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(PET, pet);
        let caster: &'static _ = Box::leak(Box::new(if by_pet { pets } else { ours }));
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let mut c = ctx();
                c.self_guid = Some(if by_pet { PET } else { SENDER });
                c.rel.self_store = Some(caster);
                c.self_move_flags = flags;
                let commit = if by_pet {
                    CastCommit::Pet { caster: PET }
                } else {
                    CastCommit::Spell
                };
                match (leg, by_pet) {
                    (TimedLeg::FlyingClick, _) => {
                        ladder.commit_targeted(SPELL, commit, TargetedBind::Unit(0x99));
                    }
                    (_, true) => ladder.send_pet(SPELL, &c, PET),
                    (_, false) => ladder.send(SPELL, &c, commit),
                }
            })
            .expect("the ladder runs as a one-shot system");
        let reasons: Vec<u8> = crate::frames::action::take_refusals(&mut world)
            .iter()
            .map(|r| r.reason)
            .collect();
        crate::frames::cast::PressEdges::run_tails(&mut world);
        let sent = rx
            .try_iter()
            .filter(|c| {
                matches!(
                    c,
                    ClientCommand::CastSpell { .. } | ClientCommand::PetCastSpell { .. }
                )
            })
            .count();
        match (reasons.as_slice(), sent) {
            ([0x2e], 0) => true,
            ([], 1) => false,
            other => panic!("{leg:?}, by the pet {by_pet}: {other:?}"),
        }
    }

    /// `0x73a0bb`, `0x80b081`: our cast on the move refuses by the whole cast time, its haste, skill level, ranged 500 ms and weapon scale read, and one at or below zero goes.
    #[test]
    fn our_cast_on_the_move_is_refused_by_its_live_cast_time() {
        for (name, t, refused) in [
            ("a cast time", TIMED, true),
            (
                "one hasted to nothing",
                Timed {
                    base_ms: 1,
                    speeds: (0.3, 1.0),
                    ..TIMED
                },
                false,
            ),
            (
                "the same exempt from haste",
                Timed {
                    base_ms: 1,
                    speeds: (0.3, 1.0),
                    attributes: 0x10,
                    ..TIMED
                },
                true,
            ),
            (
                "below zero",
                Timed {
                    base_ms: -100,
                    ..TIMED
                },
                false,
            ),
            (
                "a ranged instant",
                Timed {
                    base_ms: 0,
                    attributes: 0x2,
                    ..TIMED
                },
                true,
            ),
            (
                "a ranged instant its weapon scales to nothing",
                Timed {
                    base_ms: 0,
                    attributes: 0x2,
                    attack_ms: 1,
                    ..TIMED
                },
                false,
            ),
            (
                "a per-level time at skill 0",
                Timed {
                    base_ms: 0,
                    per_level_ms: 100,
                    ..TIMED
                },
                false,
            ),
            (
                "a per-level time at skill 5",
                Timed {
                    base_ms: 0,
                    per_level_ms: 100,
                    skill: 5,
                    ..TIMED
                },
                true,
            ),
        ] {
            for leg in TIMED_LEGS {
                assert_eq!(timed_cast(t, leg, false), refused, "{name}, {leg:?}");
            }
        }
    }

    /// `0x6d4920`, `0x6dc34f`-`0x6dc386`: a moving press reads the worn sword's proficiency line at 400 over the row's maxLevel, not the spell's own line at 0.
    #[test]
    fn a_moving_press_of_a_weapon_spell_reads_the_worn_weapons_skill_line() {
        let sword = Timed {
            base_ms: 0,
            per_level_ms: 100,
            skill: 0,
            weapon: Some(7),
            ..TIMED
        };
        let bare = Timed {
            weapon: None,
            ..sword
        };
        for leg in TIMED_LEGS {
            assert!(timed_cast(sword, leg, false), "{leg:?}");
            assert!(!timed_cast(bare, leg, false), "{leg:?}");
        }
    }

    /// `0x73a0b2`, `0x80b072`: a pet's cast on the move reads its own speed and level and no weapon while its pet number is set, and ours without one.
    #[test]
    fn a_pets_cast_on_the_move_reads_its_own_facts_by_its_pet_number() {
        let hasted_pet = Timed {
            base_ms: 1,
            speeds: (1.0, 0.3),
            ..TIMED
        };
        let hasted_player = Timed {
            speeds: (0.3, 1.0),
            ..hasted_pet
        };
        let ranged = Timed {
            base_ms: 0,
            attributes: 0x2,
            attack_ms: 1,
            ..TIMED
        };
        let by_level = Timed {
            base_ms: 0,
            per_level_ms: 100,
            ..TIMED
        };
        let unnumbered = |t: Timed| Timed { pet_number: 0, ..t };
        for (name, t, refused) in [
            ("its haste", hasted_pet, false),
            ("not our haste", hasted_player, true),
            ("not our weapon", ranged, true),
            ("its level", by_level, true),
            ("unnumbered, not its haste", unnumbered(hasted_pet), true),
            ("unnumbered, our haste", unnumbered(hasted_player), false),
            ("unnumbered, our weapon", unnumbered(ranged), false),
            ("unnumbered, our skill", unnumbered(by_level), false),
        ] {
            for leg in TIMED_LEGS {
                assert_eq!(timed_cast(t, leg, true), refused, "{name}, {leg:?}");
            }
        }
    }

    /// `0x809fcc`-`0x809fe1`: a flown aim with a missile takes the trajectory mark, and so no cast state, when its unclamped cast time is at or below zero.
    #[test]
    fn a_flown_aim_is_a_trajectory_by_its_live_cast_time() {
        use benilla_formats::{SpellCastTime, SpellCastTimeCatalog, SpellDisplay};
        use benilla_protocol::field as f;
        use std::collections::HashMap;
        const AIM: u32 = 901;
        const VISUAL: u32 = 77;
        const PET: u64 = 0xF140_0000_0000_0020;
        // Our speed, the pet's, and the caster's pet number.
        for (name, base_ms, attributes, speeds, pet_number, trajectory) in [
            ("a cast time", 1500, 0, (1.0f32, 1.0f32), 0, false),
            ("below zero", -100, 0, (1.0, 1.0), 0, true),
            ("hasted to nothing", 1, 0, (0.3, 1.0), 0, true),
            ("a ranged instant", 0, 0x2, (1.0, 1.0), 0, false),
            ("a numbered caster, our haste", 1, 0, (0.3, 1.0), 7, false),
            ("a numbered caster, its haste", 1, 0, (1.0, 0.3), 7, true),
        ] {
            let (mut world, _rx, me) = sender_world();
            world.insert_resource(crate::units::creature_anim::SpellVisuals(
                benilla_formats::SpellVisualCatalog::from_tables(
                    HashMap::from([(
                        VISUAL,
                        benilla_formats::VisualStages {
                            missile_gate: 1,
                            ..Default::default()
                        },
                    )]),
                    HashMap::new(),
                ),
            ));
            let mut spells = Spells::empty_for_tests();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(HashMap::from([(
                AIM,
                SpellDisplay {
                    visual: VISUAL,
                    flies_aim: true,
                    casting_time_index: 7,
                    attributes,
                    ..Default::default()
                },
            )]));
            spells.cast_times = SpellCastTimeCatalog::from_rows([(
                7,
                SpellCastTime {
                    base_ms,
                    per_level_ms: 0,
                    minimum_ms: -1000,
                },
            )]);
            world.insert_resource(spells);
            let store = |pairs: &[(u16, u32)]| {
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(pairs))
            };
            world.entity_mut(me).insert(store(&[
                (f::FIELD_OBJECT_TYPE, 0x19),
                (f::FIELD_UNIT_PETNUMBER, pet_number),
                (f::FIELD_UNIT_MOD_CAST_SPEED, speeds.0.to_bits()),
                (f::FIELD_UNIT_SUMMON, PET as u32),
                (f::FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]));
            let pet = world
                .spawn(store(&[
                    (f::FIELD_OBJECT_TYPE, 0x9),
                    (f::FIELD_UNIT_MOD_CAST_SPEED, speeds.1.to_bits()),
                ]))
                .id();
            world
                .resource_mut::<benilla_session::net::GuidIndex>()
                .0
                .insert(PET, pet);
            world
                .run_system_once(move |mut ecs: Commands| {
                    start_sent_cast(&mut ecs, None, AIM, 1, true);
                })
                .expect("one-shot");
            assert_eq!(
                world
                    .get::<crate::units::creature_anim::Casting>(me)
                    .is_none(),
                trajectory,
                "{name}"
            );
        }
    }

    /// A druid in the air whose cast leaves the flight form: the form's cancel goes out
    /// (`0x80af88`), then its suppressed form refuses the cast time (`0x80b01a`) and no cast follows.
    #[test]
    fn a_cast_that_drops_the_flight_form_is_refused_after_the_cancel() {
        use benilla_formats::SpellDisplay;
        use benilla_protocol::field as f;
        const FORM: u32 = 27;
        const FORM_SPELL: u32 = 33943;
        let flying: &'static _ = Box::leak(Box::new(benilla_session::net::ObjectStore(
            benilla_protocol::ObjectFields::from_pairs(&[
                (f::FIELD_OBJECT_TYPE, 0x19),
                (f::FIELD_UNIT_HEALTH, 100),
                (f::FIELD_UNIT_MAXHEALTH, 100),
                (f::FIELD_UNIT_BYTES_2, FORM << 24),
            ]),
        )));
        let auras: &'static _ = Box::leak(Box::new(crate::units::unit_auras::UnitAuras::of(
            1,
            &[(
                0,
                FORM_SPELL,
                benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE | 1,
            )],
        )));
        let form = SpellDisplay {
            shapeshift_form: Some(FORM),
            ..Default::default()
        };
        // `Attributes 0x10000`: not while shapeshifted.
        let timed = SpellDisplay {
            attributes: 0x0001_0000,
            interrupt_flags: 0x1,
            casting_time_index: 7,
            ..Default::default()
        };
        let (reasons, sent) = airborne_cast(timed, vec![(FORM_SPELL, form)], flying, Some(auras));
        assert_eq!(reasons, [0x2e]);
        assert!(
            matches!(
                sent.as_slice(),
                [ClientCommand::CancelAura {
                    spell_id: FORM_SPELL
                }]
            ),
            "the form's cancel alone: {sent:?}"
        );
    }

    /// One equipped item for the `Attributes & 0x200` press tests.
    #[derive(Clone, Copy)]
    struct PressHand {
        guid: u64,
        entry: u32,
        class: u8,
        subclass: u8,
        enchant: u32,
        duration: u32,
        template_flags: u32,
        flags: u32,
        owner: u64,
        created: u32,
        streamed: bool,
    }

    impl PressHand {
        fn weapon(guid: u64, entry: u32) -> Self {
            Self {
                guid,
                entry,
                class: 2,
                subclass: 0,
                enchant: 0,
                duration: 0,
                template_flags: 0,
                flags: 0,
                owner: PRESS_ME,
                created: 0,
                streamed: true,
            }
        }
        fn with_enchant(mut self, id: u32, duration: u32) -> Self {
            self.enchant = id;
            self.duration = duration;
            self
        }
        fn with_class(mut self, class: u8, subclass: u8) -> Self {
            self.class = class;
            self.subclass = subclass;
            self
        }
        fn tradeable(mut self) -> Self {
            self.flags = 0x101;
            self
        }
        fn with_flags(mut self, flags: u32) -> Self {
            self.flags = flags;
            self
        }
        fn with_owner(mut self, owner: u64) -> Self {
            self.owner = owner;
            self
        }
        fn with_created(mut self, created: u32) -> Self {
            self.created = created;
            self
        }
        fn unstreamed(mut self) -> Self {
            self.streamed = false;
            self
        }
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum PressKind {
        Spell,
        ItemUse,
    }

    struct PressOutcome {
        sent: Vec<ClientCommand>,
        refusals: Vec<CastFail>,
        parked: Option<(u32, u64)>,
    }

    const PRESS_SPELL: u32 = 8017;
    const PRESS_ME: u64 = 7;
    const TEMP_ENCHANT: u32 = benilla_formats::SPELL_EFFECT_ENCHANT_ITEM_TEMPORARY;

    /// One press of `def` with the player wearing `main` and `off`: what went out, the refusals and the parked trade confirm.
    fn press_imbue(
        def: benilla_formats::SpellDisplay,
        main: Option<PressHand>,
        off: Option<PressHand>,
        kind: PressKind,
    ) -> PressOutcome {
        press_imbue_at(def, main, off, kind, None)
    }

    /// [`press_imbue`] with the played clock set, for the two-hour trade-window test.
    fn press_imbue_at(
        def: benilla_formats::SpellDisplay,
        main: Option<PressHand>,
        off: Option<PressHand>,
        kind: PressKind,
        played: Option<u32>,
    ) -> PressOutcome {
        use benilla_protocol::field as f;
        let (mut world, rx) = world();
        let mut spells = crate::frames::action::Spells::empty_for_tests();
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(PRESS_SPELL, def)].into_iter().collect(),
        );
        world.insert_resource(spells);
        world.init_resource::<crate::frames::socket::SpellEnchantConfirm>();
        // Enchant 99 binds the item; the other ids the tests use name no row.
        world.insert_resource(crate::items::Enchants(
            benilla_formats::EnchantCatalog::from_rows(
                std::collections::HashMap::new(),
                std::collections::HashMap::new(),
                std::collections::HashMap::from([(99u32, 1u32)]),
            ),
            Default::default(),
        ));
        let mut item_dbc = std::collections::HashMap::new();
        let mut pairs = vec![
            (f::FIELD_OBJECT_TYPE, 0x19),
            (f::FIELD_UNIT_HEALTH, 100),
            (f::FIELD_UNIT_MAXHEALTH, 100),
        ];
        let mut put = |world: &mut World, slot: u8, hand: Option<PressHand>| {
            let Some(hand) = hand else { return };
            let slot_field = f::player_inv_slot_field(slot);
            pairs.push((slot_field, hand.guid as u32));
            pairs.push((slot_field + 1, (hand.guid >> 32) as u32));
            item_dbc.insert(
                hand.entry,
                benilla_formats::ItemDbcRow {
                    class: hand.class,
                    subclass: hand.subclass,
                    ..Default::default()
                },
            );
            let mut template = crate::items::test_template("Press weapon");
            template.flags = hand.template_flags;
            world
                .resource_mut::<Items>()
                .insert_template(hand.entry, Some(template));
            if !hand.streamed {
                return;
            }
            let enchant_id = f::item_enchant_field(1).expect("enchant slot 1");
            let mut fields = vec![
                (f::FIELD_OBJECT_TYPE, 0x3),
                (f::FIELD_OBJECT_ENTRY, hand.entry),
                (f::FIELD_ITEM_FLAGS, hand.flags),
            ];
            if hand.enchant != 0 {
                fields.push((enchant_id, hand.enchant));
            }
            if hand.duration != 0 {
                fields.push((enchant_id + 1, hand.duration));
            }
            if hand.created != 0 {
                fields.push((f::FIELD_ITEM_CREATE_PLAYED_TIME, hand.created));
            }
            fields.push((f::FIELD_ITEM_OWNER, hand.owner as u32));
            fields.push((f::FIELD_ITEM_OWNER + 1, (hand.owner >> 32) as u32));
            crate::items::test_spawn_item(
                world,
                hand.guid,
                benilla_protocol::ObjectFields::from_pairs(&fields),
                false,
            );
        };
        put(&mut world, 15, main);
        put(&mut world, 16, off);
        if let Some(played) = played {
            world.insert_resource(benilla_session::net::PlayedClock(Some((
                played,
                Instant::now(),
            ))));
        }
        let me: &'static benilla_session::net::ObjectStore = Box::leak(Box::new(
            benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&pairs)),
        ));
        let mut displays = crate::units::entities::ItemDisplays::icons_for_tests(
            benilla_formats::ItemDisplayCatalog::from_displays(std::collections::HashMap::new()),
        );
        displays.item_dbc = item_dbc;
        world.insert_resource(displays);
        world
            .run_system_once(move |mut ladder: CastLadder| {
                let base = ctx();
                let ctx = cast_target::CastContext {
                    self_guid: Some(PRESS_ME),
                    rel: cast_target::TargetRelations {
                        self_store: Some(me),
                        ..base.rel
                    },
                    ..base
                };
                match kind {
                    PressKind::Spell => ladder.send_spell(PRESS_SPELL, &ctx, None),
                    PressKind::ItemUse => ladder.send(
                        PRESS_SPELL,
                        &ctx,
                        CastCommit::Item {
                            bag_index: 0,
                            slot: 0,
                            entry: 0x9000,
                            item_guid: 0x9001,
                            on_object: None,
                        },
                    ),
                }
            })
            .expect("the ladder runs as a one-shot system");
        crate::frames::cast::PressEdges::run_tails(&mut world);
        let sent: Vec<ClientCommand> = rx.try_iter().collect();
        let refusals = crate::frames::action::take_refusals(&mut world);
        let parked = world
            .resource::<crate::frames::socket::SpellEnchantConfirm>()
            .parked;
        PressOutcome {
            sent,
            refusals,
            parked,
        }
    }

    /// The item guid a press sent: `CastSpellItem` or `UseItem`'s `Item` target.
    fn sent_item_guid(outcome: &PressOutcome) -> Option<u64> {
        outcome.sent.iter().find_map(|c| match c {
            ClientCommand::CastSpellItem { item_guid, .. } => Some(*item_guid),
            ClientCommand::UseItem {
                target: benilla_protocol::messages::UseItemTarget::Item(guid),
                ..
            } => Some(*guid),
            _ => None,
        })
    }

    fn imbue_def(
        targets: u32,
        effects: [u32; 3],
        misc: [i32; 3],
        class: i32,
        mask: u32,
    ) -> benilla_formats::SpellDisplay {
        benilla_formats::SpellDisplay {
            targets,
            attributes: 0x0005_0200,
            effects,
            effect_misc_value: misc,
            equipped_item_class: class,
            equipped_item_subclass_mask: mask,
            ..Default::default()
        }
    }

    /// One `Targets 0x10` imbue row with effect 54 in slot 0 and misc 5.
    fn imbue_5() -> benilla_formats::SpellDisplay {
        imbue_def(0x10, [TEMP_ENCHANT, 0, 0], [5, 0, 0], 2, 0)
    }

    /// The pick on the press path: bare hands, one enchanted, the matching enchant and its duration, the slot-15 fallback (`0x80c990`-`0x80cadc`).
    #[test]
    fn an_imbue_picks_the_hand_12340_picks_on_the_press() {
        let main = PressHand::weapon(0x4000_0000_0000_0a01, 0x1000);
        let off = PressHand::weapon(0x4000_0000_0000_0a02, 0x1001);
        let run = |main, off| press_imbue(imbue_5(), main, off, PressKind::Spell);
        let guid_of = |outcome: &PressOutcome| {
            assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
            sent_item_guid(outcome)
        };
        assert_eq!(
            guid_of(&run(Some(main), Some(off))),
            Some(main.guid),
            "both enchant slots bare: main"
        );
        assert_eq!(
            guid_of(&run(Some(main.with_enchant(7, 10)), Some(off))),
            Some(off.guid),
            "main enchanted, off bare: off"
        );
        for (main_dur, off_dur, want) in [
            (20u32, 10u32, off.guid),
            (10, 10, main.guid),
            (10, 20, main.guid),
            (u32::MAX, 0, main.guid),
        ] {
            assert_eq!(
                guid_of(&run(
                    Some(main.with_enchant(5, main_dur)),
                    Some(off.with_enchant(5, off_dur))
                )),
                Some(want),
                "this enchant on both, durations main {main_dur}, off {off_dur}"
            );
        }
        assert_eq!(
            guid_of(&run(
                Some(main.with_enchant(5, 10)),
                Some(off.with_enchant(7, 10))
            )),
            Some(main.guid),
            "this enchant on main alone: main"
        );
        assert_eq!(
            guid_of(&run(
                Some(main.with_enchant(7, 10)),
                Some(off.with_enchant(5, 10))
            )),
            Some(off.guid),
            "this enchant on off alone: off"
        );
        let both_other = run(
            Some(main.with_enchant(7, 10)),
            Some(off.with_enchant(8, 10)),
        );
        assert!(both_other.parked.is_none());
        assert_eq!(
            guid_of(&both_other),
            Some(main.guid),
            "both with another enchant: slot 15 by the fallback"
        );
    }

    /// The pick's class and subclass mask, empty hands, the effect order and the mask-0 exemption (`0x80c9c3`-`0x80ca12`, `0x80ca97`).
    #[test]
    fn an_imbue_filters_hands_and_walks_each_effect_54() {
        let main = PressHand::weapon(0x4000_0000_0000_0b01, 0x1100);
        let off = PressHand::weapon(0x4000_0000_0000_0b02, 0x1101);
        let weapon_mask = 1u32 << 0;
        let def = || imbue_def(0x10, [TEMP_ENCHANT, 0, 0], [5, 0, 0], 2, weapon_mask);
        // The main is enchanted, so an off hand the mask keeps bare would win the pick.
        for (class, subclass) in [(4u8, 6u8), (4, 0), (2, 15)] {
            let mismatched =
                PressHand::weapon(0x4000_0000_0000_0b03, 0x1102).with_class(class, subclass);
            let outcome = press_imbue(
                def(),
                Some(main.with_enchant(5, 10)),
                Some(mismatched),
                PressKind::Spell,
            );
            assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
            assert_eq!(
                sent_item_guid(&outcome),
                Some(main.guid),
                "an off hand the mask drops (class {class}, subclass {subclass}) leaves the enchanted main"
            );
        }
        let outcome = press_imbue(def(), None, Some(off), PressKind::Spell);
        assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
        assert_eq!(
            sent_item_guid(&outcome),
            Some(off.guid),
            "a fitting off hand with an empty main is picked"
        );
        let outcome = press_imbue(def(), None, None, PressKind::Spell);
        assert!(sent_item_guid(&outcome).is_none(), "{:?}", outcome.sent);
        assert_eq!(
            outcome.refusals,
            vec![CastFail::local(
                PRESS_SPELL,
                cast_target::ERR_MAINHAND_EMPTY
            )],
            "both hands empty: the weapon-hand-empty refusal"
        );
        // Mask 0 drops neither hand, whatever the class: a class-4 main stays the main.
        let mask_zero = imbue_def(0x10, [TEMP_ENCHANT, 0, 0], [5, 0, 0], 2, 0);
        let armour = PressHand::weapon(0x4000_0000_0000_0b04, 0x1103).with_class(4, 6);
        let outcome = press_imbue(mask_zero, Some(armour), Some(off), PressKind::Spell);
        assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
        assert_eq!(
            sent_item_guid(&outcome),
            Some(armour.guid),
            "mask 0 keeps a class-mismatched hand"
        );
        // Effect 54 in slot 1 reads slot 1's misc value; slot 0 is no effect 54, though its misc value would match the main hand.
        let second = imbue_def(0x10, [1, TEMP_ENCHANT, 0], [7, 5, 0], 2, 0);
        let outcome = press_imbue(
            second,
            Some(main.with_enchant(7, 10)),
            Some(off.with_enchant(5, 10)),
            PressKind::Spell,
        );
        assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
        assert_eq!(
            sent_item_guid(&outcome),
            Some(off.guid),
            "effect 54 in the second slot uses that slot's misc value"
        );
        // Two 54 slots: the first matches neither hand; the second matches off.
        let two = imbue_def(0x10, [TEMP_ENCHANT, TEMP_ENCHANT, 0], [99, 5, 0], 2, 0);
        let outcome = press_imbue(
            two,
            Some(main.with_enchant(7, 10)),
            Some(off.with_enchant(5, 10)),
            PressKind::Spell,
        );
        assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
        assert_eq!(
            sent_item_guid(&outcome),
            Some(off.guid),
            "two effect-54 slots: only the second matches"
        );
    }

    /// A lure from a bag picks the fishing pole; over a sword the slot-15 fallback sends it (`0x80c9d3`-`0x80ca10`, `0x80cae2`-`0x80cb40`).
    #[test]
    fn a_lure_from_the_bag_picks_the_pole_and_falls_back_to_the_sword() {
        let lure = || imbue_def(0x10, [TEMP_ENCHANT, 0, 0], [5, 0, 0], 2, 1 << 20);
        let pole = PressHand::weapon(0x4000_0000_0000_0c01, 0x1200).with_class(2, 20);
        let sword = PressHand::weapon(0x4000_0000_0000_0c02, 0x1201).with_class(2, 0);
        let outcome = press_imbue(lure(), Some(pole), None, PressKind::ItemUse);
        assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
        assert_eq!(
            sent_item_guid(&outcome),
            Some(pole.guid),
            "a lure with a fishing pole lands on the pole"
        );
        assert!(matches!(
            outcome.sent.as_slice(),
            [ClientCommand::UseItem { .. }]
        ));
        // The mask drops the sword in the main hand, so the pole in slot 16 is picked.
        let outcome = press_imbue(lure(), Some(sword), Some(pole), PressKind::ItemUse);
        assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
        assert_eq!(
            sent_item_guid(&outcome),
            Some(pole.guid),
            "a lure with a sword main and a fishing pole off picks the pole"
        );
        assert!(matches!(
            outcome.sent.as_slice(),
            [ClientCommand::UseItem { .. }]
        ));
        let outcome = press_imbue(lure(), Some(sword), None, PressKind::ItemUse);
        assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
        assert_eq!(
            sent_item_guid(&outcome),
            Some(sword.guid),
            "a lure with a sword sends the sword by the slot-15 fallback"
        );
        assert!(matches!(
            outcome.sent.as_slice(),
            [ClientCommand::UseItem { .. }]
        ));
        // With no effect 54 the spell takes the fallback, so the tradeable sword is not asked about.
        let no_54 = imbue_def(0x10, [6, 0, 0], [0, 0, 0], 2, 0);
        let outcome = press_imbue(no_54, Some(sword.tradeable()), None, PressKind::Spell);
        assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
        assert_eq!(
            outcome.parked, None,
            "no effect 54: the fallback asks nothing"
        );
        assert_eq!(sent_item_guid(&outcome), Some(sword.guid));
    }

    /// The `0x80ca9f` trade popup is asked of a picked hand only, never of the slot-15 fallback.
    #[test]
    fn the_trade_popup_is_asked_of_a_picked_hand_only() {
        let main = PressHand::weapon(0x4000_0000_0000_0d01, 0x1300).tradeable();
        let off = PressHand::weapon(0x4000_0000_0000_0d02, 0x1301);
        let outcome = press_imbue(imbue_5(), Some(main), None, PressKind::Spell);
        assert!(outcome.sent.is_empty(), "{:?}", outcome.sent);
        assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
        assert_eq!(
            outcome.parked,
            Some((PRESS_SPELL, main.guid)),
            "a picked bound-tradeable item parks the cast and asks"
        );
        // Both hands enchanted with another id: the fallback is slot 15, and it asks nothing.
        let outcome = press_imbue(
            imbue_5(),
            Some(main.with_enchant(7, 10)),
            Some(off.with_enchant(8, 10)),
            PressKind::Spell,
        );
        assert_eq!(outcome.parked, None, "the fallback never asks the popup");
        assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
        assert_eq!(
            sent_item_guid(&outcome),
            Some(main.guid),
            "the fallback sends slot 15's raw guid"
        );
    }

    /// The `0x80ca9f` gate: bound (`0x708520`), and not for good (`0x708b40`): flag 0x100, ours, window open.
    #[test]
    fn the_trade_popup_reads_bound_from_a_binding_enchant_too() {
        let binding = PressHand::weapon(0x4000_0000_0000_0d11, 0x1310).with_enchant(99, 10);
        let outcome = press_imbue(
            imbue_5(),
            Some(binding.with_flags(0x100)),
            None,
            PressKind::Spell,
        );
        assert!(outcome.sent.is_empty(), "{:?}", outcome.sent);
        assert_eq!(
            outcome.parked,
            Some((PRESS_SPELL, binding.guid)),
            "a binding enchant with flag 0x100 and no bound bit still asks the popup"
        );
        let outcome = press_imbue(imbue_5(), Some(binding.tradeable()), None, PressKind::Spell);
        assert!(outcome.sent.is_empty(), "{:?}", outcome.sent);
        assert_eq!(
            outcome.parked,
            Some((PRESS_SPELL, binding.guid)),
            "and the bound bit with a binding enchant still asks it"
        );
        // Flag 0x100 clear: the item is permanently bound for trade, so no popup.
        let outcome = press_imbue(
            imbue_5(),
            Some(binding.with_flags(0)),
            None,
            PressKind::Spell,
        );
        assert_eq!(outcome.parked, None, "no 0x100 trade-window flag");
        assert_eq!(sent_item_guid(&outcome), Some(binding.guid));
        // Another player's item: permanently bound.
        let theirs = binding.with_flags(0x100).with_owner(PRESS_ME + 1);
        let outcome = press_imbue(imbue_5(), Some(theirs), None, PressKind::Spell);
        assert_eq!(outcome.parked, None, "not ours");
        assert_eq!(sent_item_guid(&outcome), Some(theirs.guid));
        // The two-hour window: at exactly 7200 seconds it is shut, one second inside it is open.
        let shut = binding.with_flags(0x100).with_created(100);
        let outcome = press_imbue_at(imbue_5(), Some(shut), None, PressKind::Spell, Some(7_300));
        assert_eq!(outcome.parked, None, "two hours over: permanently bound");
        assert_eq!(sent_item_guid(&outcome), Some(shut.guid));
        let open = binding.with_flags(0x100).with_created(101);
        let outcome = press_imbue_at(imbue_5(), Some(open), None, PressKind::Spell, Some(7_300));
        assert_eq!(
            outcome.parked,
            Some((PRESS_SPELL, open.guid)),
            "one second inside the window still asks"
        );
        // The template's petition flag 0x2000 stops the binding-enchant scan (`0x7073fe`).
        let mut petition_binding = binding.with_flags(0x100);
        petition_binding.template_flags = benilla_protocol::messages::ITEM_FLAG_PETITION;
        let outcome = press_imbue(imbue_5(), Some(petition_binding), None, PressKind::Spell);
        assert_eq!(
            outcome.parked, None,
            "a petition template's enchant does not bind"
        );
        assert_eq!(sent_item_guid(&outcome), Some(petition_binding.guid));
        // A plain enchant (not binding) with flag 0x100 is not bound.
        let plain = PressHand::weapon(0x4000_0000_0000_0d12, 0x1311).with_enchant(7, 10);
        let outcome = press_imbue(
            imbue_5(),
            Some(plain.with_flags(0x100)),
            None,
            PressKind::Spell,
        );
        assert_eq!(
            outcome.parked, None,
            "neither bound bit nor binding enchant"
        );
        assert_eq!(sent_item_guid(&outcome), Some(plain.guid));
    }

    /// An off-hand guid with no streamed object is no candidate (`0x80c9a9`, `0x80c9b4`).
    #[test]
    fn an_unstreamed_off_hand_item_is_no_candidate() {
        let main = PressHand::weapon(0x4000_0000_0000_0e01, 0x1400);
        let off = PressHand::weapon(0x4000_0000_0000_0e02, 0x1401)
            .with_enchant(5, 10)
            .unstreamed();
        let outcome = press_imbue(imbue_5(), Some(main), Some(off), PressKind::Spell);
        assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
        assert_eq!(
            sent_item_guid(&outcome),
            Some(main.guid),
            "the unstreamed off hand is ignored, leaving main"
        );
        let outcome = press_imbue(imbue_5(), None, Some(off), PressKind::Spell);
        assert!(sent_item_guid(&outcome).is_none(), "{:?}", outcome.sent);
        assert_eq!(
            outcome.refusals,
            vec![CastFail::local(
                PRESS_SPELL,
                cast_target::ERR_MAINHAND_EMPTY
            )],
            "no streamed hand and an empty slot 15 refuses"
        );
    }

    /// A petition item's readers answer no enchant (`0x518b36`, `0x5e82a5`).
    #[test]
    fn a_petition_weapons_enchants_read_zero() {
        let main = PressHand::weapon(0x4000_0000_0000_0f01, 0x1500).with_enchant(5, 10);
        let mut petition = PressHand::weapon(0x4000_0000_0000_0f02, 0x1501).with_enchant(5, 10);
        petition.template_flags = benilla_protocol::messages::ITEM_FLAG_PETITION;
        let outcome = press_imbue(imbue_5(), Some(main), Some(petition), PressKind::Spell);
        assert!(outcome.refusals.is_empty(), "{:?}", outcome.refusals);
        assert_eq!(
            sent_item_guid(&outcome),
            Some(petition.guid),
            "a petition off hand reads no enchant, so the enchanted main's equal-duration off is bare and picked"
        );
    }

    // ── The inhibit check's legs (`0x739650`) through the press ──

    /// What one press of a leg's spell did.
    #[derive(Debug, Default, PartialEq)]
    struct Pressed {
        /// The refusals' reasons, as the wire numbers them on 12340.
        reasons: Vec<u8>,
        lines: Vec<benilla_ui::frames::action::errors::UiError>,
        sent: bool,
    }

    const LEG: u32 = 9300;
    const TAUGHT: u32 = 9301;
    const ME: u64 = 0x0000_0000_0000_0007;
    const MY_PET: u64 = 0xF140_0000_0000_0030;

    fn wire(reason: u8) -> u8 {
        benilla_protocol::messages::wotlk_cast_fail_shared(reason)
    }

    fn unit_guid(field: u16, guid: u64) -> [(u16, u32); 2] {
        [(field, guid as u32), (field + 1, (guid >> 32) as u32)]
    }

    /// Press `LEG`, whose row is `def`, as us or as our pet. `mine` adds to our descriptor and
    /// `pet` to the pet's; `seat` adds the tables the leg reads.
    fn press_leg(
        as_pet: bool,
        def: impl Fn() -> benilla_formats::SpellDisplay,
        mine: &[(u16, u32)],
        pet: &[(u16, u32)],
        seat: impl FnOnce(&mut World, Entity),
    ) -> Pressed {
        press_leg_as(as_pet, CastCommit::Spell, def, mine, pet, seat)
    }

    fn press_leg_as(
        as_pet: bool,
        commit: CastCommit,
        def: impl Fn() -> benilla_formats::SpellDisplay,
        mine: &[(u16, u32)],
        pet: &[(u16, u32)],
        seat: impl FnOnce(&mut World, Entity),
    ) -> Pressed {
        use benilla_protocol::field::{FIELD_OBJECT_TYPE, FIELD_UNIT_HEALTH};
        use benilla_protocol::ObjectFields;
        let store = |object_type: u32, extra: &[(u16, u32)]| {
            let mut pairs = std::collections::BTreeMap::from([
                (FIELD_OBJECT_TYPE, object_type),
                (FIELD_UNIT_HEALTH, 100),
            ]);
            pairs.extend(extra.iter().copied());
            let pairs: Vec<_> = pairs.into_iter().collect();
            benilla_session::net::ObjectStore(ObjectFields::from_pairs(&pairs))
        };
        let (mut world, rx) = world();
        let me = world.spawn((SelfPlayer, store(0x19, mine))).id();
        let pet_entity = world.spawn(store(0x9, pet)).id();
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        let mut index = world.resource_mut::<benilla_session::net::GuidIndex>();
        index.0.insert(ME, me);
        index.0.insert(MY_PET, pet_entity);
        let mut spells = Spells::empty_for_tests();
        let taught = benilla_formats::SpellDisplay {
            name: "Taught".into(),
            ..Default::default()
        };
        spells.catalog = benilla_formats::SpellCatalog::from_displays(
            [(LEG, def()), (TAUGHT, taught)].into_iter().collect(),
        );
        world.insert_resource(spells);
        seat(&mut world, if as_pet { pet_entity } else { me });
        let caster = if as_pet { pet_entity } else { me };
        world
            .run_system_once(
                move |mut ladder: CastLadder, stores: Query<&benilla_session::net::ObjectStore>| {
                    let guid = if as_pet { MY_PET } else { ME };
                    let ctx = cast_target::CastContext {
                        self_guid: Some(guid),
                        rel: cast_target::TargetRelations {
                            self_store: stores.get(caster).ok(),
                            ..ctx().rel
                        },
                        ..ctx()
                    };
                    if as_pet {
                        ladder.send_pet(LEG, &ctx, MY_PET);
                    } else {
                        ladder.send(LEG, &ctx, commit);
                    }
                },
            )
            .expect("the ladder runs as a one-shot system");
        let lines = world
            .resource::<crate::frames::cast::PressEdges>()
            .waiting()
            .iter()
            .filter_map(|e| match e {
                crate::frames::cast::CastBarEdge::Line(line) => Some(line.clone()),
                _ => None,
            })
            .collect();
        let reasons = crate::frames::action::take_refusals(&mut world)
            .into_iter()
            .map(|f| f.reason)
            .collect();
        let sent = rx.try_iter().any(|c| {
            matches!(c, ClientCommand::CastSpell { spell_id, .. }
                | ClientCommand::PetCastSpell { spell_id, .. }
                | ClientCommand::UseItem { spell_id, .. } if spell_id == LEG)
        });
        Pressed {
            reasons,
            lines,
            sent,
        }
    }

    fn sends() -> Pressed {
        Pressed {
            sent: true,
            ..Default::default()
        }
    }

    fn refuses(reason: u8) -> Pressed {
        Pressed {
            reasons: vec![wire(reason)],
            ..Default::default()
        }
    }

    fn row() -> benilla_formats::SpellDisplay {
        Default::default()
    }

    fn no_seat(_: &mut World, _: Entity) {}

    fn knows(ids: &'static [u32]) -> impl FnOnce(&mut World, Entity) {
        move |world, _| {
            world.insert_resource(crate::frames::action::PlayerActions {
                spells: ids.iter().copied().collect(),
                ..Default::default()
            });
        }
    }

    /// `0x7397e5`-`0x739880`: a learn of a known spell shows `ERR_SPELL_ALREADY_KNOWN_S` and no
    /// cast failure; without a trigger spell it reads the item's learn-trigger block.
    #[test]
    fn a_learn_of_a_known_spell_is_refused_with_its_line_alone() {
        let already = Pressed {
            lines: vec![benilla_ui::frames::action::errors::UiError::s(
                "ERR_SPELL_ALREADY_KNOWN_S",
                "Taught",
            )],
            ..Default::default()
        };
        let learn = |trigger| {
            move || benilla_formats::SpellDisplay {
                effects: [36, 0, 0],
                effect_trigger_spell: [trigger, 0, 0],
                ..row()
            }
        };
        let run = |known| press_leg(false, learn(TAUGHT), &[], &[], knows(known));
        assert_eq!(run(&[TAUGHT]), already);
        assert_eq!(run(&[]), sends());

        const ENTRY: u32 = 7000;
        let recipe = CastCommit::Item {
            bag_index: 255,
            slot: 24,
            entry: ENTRY,
            item_guid: 0x4000_0000_0000_0043,
            on_object: None,
        };
        let from_item = |known: &'static [u32]| {
            press_leg_as(false, recipe, learn(0), &[], &[], |world, me| {
                knows(known)(world, me);
                let block = |index, spell_id, trigger| benilla_protocol::messages::ItemSpellEntry {
                    index,
                    spell_id,
                    trigger,
                    charges: 0,
                    cooldown_ms: -1,
                    category: 0,
                    category_cooldown_ms: -1,
                };
                let mut info = crate::items::test_template("Recipe");
                info.spells = vec![block(0, LEG, 0), block(1, TAUGHT, 6)];
                world
                    .resource_mut::<Items>()
                    .insert_template(ENTRY, Some(info));
            })
        };
        assert_eq!(from_item(&[TAUGHT]), already);
        assert_eq!(from_item(&[]), sends());
    }

    /// `0x739892`-`0x7398c6`: a summon, tame, charm or possess with a charm or summon held, on the
    /// casting unit, unless `AttributesEx & 0x1`.
    #[test]
    fn a_control_effect_is_refused_while_a_unit_is_held() {
        use benilla_protocol::field::{FIELD_UNIT_CHARM, FIELD_UNIT_SUMMON};
        let summon = || benilla_formats::SpellDisplay {
            effects: [56, 0, 0],
            ..row()
        };
        let tame = || benilla_formats::SpellDisplay {
            effects: [0, 55, 0],
            ..row()
        };
        let charm = || benilla_formats::SpellDisplay {
            effect_apply_aura: [0, 0, 6],
            ..row()
        };
        let possess = || benilla_formats::SpellDisplay {
            effect_apply_aura: [2, 0, 0],
            ..row()
        };
        let summoned = unit_guid(FIELD_UNIT_SUMMON, MY_PET);
        let charmed = unit_guid(FIELD_UNIT_CHARM, 0x99);
        for as_pet in [false, true] {
            let run = |def: &dyn Fn() -> benilla_formats::SpellDisplay, held: &[(u16, u32)]| {
                let (mine, pet): (&[_], &[_]) = if as_pet { (&[], held) } else { (held, &[]) };
                press_leg(as_pet, def, mine, pet, no_seat)
            };
            let defs: [&dyn Fn() -> benilla_formats::SpellDisplay; 4] =
                [&summon, &tame, &charm, &possess];
            for def in defs {
                assert_eq!(run(def, &[]), sends(), "nothing held, pet {as_pet}");
                assert_eq!(run(def, &summoned), refuses(0x07), "pet {as_pet}");
                assert_eq!(run(def, &charmed), refuses(0x06), "pet {as_pet}");
            }
            let dismisses = || benilla_formats::SpellDisplay {
                attributes_ex: 0x1,
                ..summon()
            };
            assert_eq!(run(&dismisses, &summoned), sends());
        }
        // The casting unit's own fields: our summon says nothing of the pet's.
        assert_eq!(press_leg(true, summon, &summoned, &[], no_seat), sends());
    }

    /// `0x7398cc`-`0x739a4d`: an implicit pet target with no pet.
    #[test]
    fn a_pet_target_without_a_pet_is_refused() {
        use benilla_protocol::field::FIELD_UNIT_SUMMON;
        let def = || benilla_formats::SpellDisplay {
            effect_implicit_target_b: [0, 5, 0],
            ..row()
        };
        let summoned = unit_guid(FIELD_UNIT_SUMMON, MY_PET);
        assert_eq!(press_leg(false, def, &[], &[], no_seat), refuses(0x54));
        assert_eq!(press_leg(false, def, &summoned, &[], no_seat), sends());
        assert_eq!(press_leg(true, def, &summoned, &[], no_seat), refuses(0x54));
        assert_eq!(press_leg(true, def, &[], &summoned, no_seat), sends());
    }

    /// `0x7398fd`-`0x739a96`: a pet learn the pet has no ability row for, or knows.
    #[test]
    fn a_pet_learn_is_refused_when_the_pet_cannot_or_need_not_learn() {
        use benilla_protocol::field::FIELD_UNIT_SUMMON;
        let def = || benilla_formats::SpellDisplay {
            name: "Teach".into(),
            effects: [36, 0, 0],
            effect_implicit_target_a: [5, 0, 0],
            effect_trigger_spell: [TAUGHT, 0, 0],
            ..row()
        };
        let summoned = unit_guid(FIELD_UNIT_SUMMON, MY_PET);
        let run = |has_row: bool, known: bool| {
            press_leg(false, def, &summoned, &[], |world, _| {
                let ability = benilla_formats::SlaInfo {
                    skill_id: 1,
                    req_skill_value: 0,
                    forward_spell_id: 0,
                    trivial_low: 0,
                    trivial_high: 0,
                };
                let rows = has_row.then_some((TAUGHT, ability));
                world.insert_resource(crate::frames::spellbook::SkillLines {
                    catalog: std::sync::Arc::new(
                        benilla_formats::SkillLineCatalog::from_abilities(rows),
                    ),
                });
                let mut bar = crate::frames::pet::PetBar::default();
                if known {
                    bar.spells.spells =
                        vec![benilla_protocol::messages::PetActionEntry { packed: TAUGHT }];
                }
                world.insert_resource(bar);
            })
        };
        assert_eq!(run(true, false), sends());
        assert_eq!(run(false, false), refuses(0x6b));
        assert_eq!(
            run(true, true),
            Pressed {
                lines: vec![benilla_ui::frames::action::errors::UiError::s(
                    "ERR_PET_SPELL_ALREADY_KNOWN_S",
                    "Teach",
                )],
                ..refuses(0x1b)
            }
        );
    }

    /// `0x739992`-`0x7399b4`: a living player's `PLAYER_FIELD_BYTES & 0x4`; a pet has no such bit.
    #[test]
    fn a_player_with_a_spell_in_progress_is_refused() {
        use benilla_protocol::field::{FIELD_PLAYER_FIELD_BYTES, FIELD_UNIT_HEALTH};
        let busy = [(FIELD_PLAYER_FIELD_BYTES, 0x4)];
        assert_eq!(press_leg(false, row, &busy, &[], no_seat), refuses(0x69));
        assert_eq!(press_leg(false, row, &[], &[], no_seat), sends());
        let dead = [(FIELD_PLAYER_FIELD_BYTES, 0x4), (FIELD_UNIT_HEALTH, 0)];
        assert!(!press_leg(false, row, &dead, &[], no_seat)
            .reasons
            .contains(&wire(0x69)));
        assert_eq!(press_leg(true, row, &busy, &busy, no_seat), sends());
    }

    /// `0x739d86`-`0x739df6`: weapons put away, by the casting unit's own driver.
    #[test]
    fn a_sheathed_caster_is_refused_a_spell_that_sheathing_interrupts() {
        let aura = || benilla_formats::SpellDisplay {
            aura_interrupt_flags: 0x200,
            ..row()
        };
        let channel = || benilla_formats::SpellDisplay {
            attributes_ex: 0x4,
            channel_interrupt_flags: 0x200,
            ..row()
        };
        let sheath = |state: u8| {
            move |world: &mut World, caster: Entity| {
                world
                    .entity_mut(caster)
                    .insert(crate::units::creature_anim::AnimDriver::sheathed_as(state));
            }
        };
        for as_pet in [false, true] {
            let defs: [&dyn Fn() -> benilla_formats::SpellDisplay; 2] = [&aura, &channel];
            for def in defs {
                let run = |state| press_leg(as_pet, def, &[], &[], sheath(state));
                assert_eq!(run(0), refuses(0x48), "pet {as_pet}");
                assert_eq!(run(1), sends(), "pet {as_pet}");
            }
        }
    }

    /// `0x739df9`-`0x739e67`: a spell that dismounting interrupts, cast on foot.
    #[test]
    fn an_unmounted_caster_is_refused_a_mounted_only_spell() {
        use benilla_protocol::field::FIELD_UNIT_MOUNTDISPLAYID;
        // `0x01000000` keeps the mounted block from dismounting the mounted press.
        let aura = || benilla_formats::SpellDisplay {
            attributes: 0x0100_0000,
            aura_interrupt_flags: 0x40,
            ..row()
        };
        let channel = || benilla_formats::SpellDisplay {
            attributes: 0x0100_0000,
            attributes_ex: 0x4,
            channel_interrupt_flags: 0x40,
            ..row()
        };
        let mounted = [(FIELD_UNIT_MOUNTDISPLAYID, 2404)];
        for as_pet in [false, true] {
            let defs: [&dyn Fn() -> benilla_formats::SpellDisplay; 2] = [&aura, &channel];
            for def in defs {
                let run = |held: &[(u16, u32)]| press_leg(as_pet, def, held, held, no_seat);
                assert_eq!(run(&[]), refuses(0x5b), "pet {as_pet}");
                assert_eq!(run(&mounted), sends(), "pet {as_pet}");
            }
        }
    }

    /// `0x739efc`-`0x739f67` with day from 05:30 to 21:00 (`0x4c9850`), on the game clock.
    #[test]
    fn the_time_of_day_legs_read_the_game_clock_at_their_boundary_minutes() {
        let day_only = || benilla_formats::SpellDisplay {
            attributes: 0x1000,
            ..row()
        };
        let night_only = || benilla_formats::SpellDisplay {
            attributes: 0x2000,
            ..row()
        };
        let at = |hour, minute| {
            move |world: &mut World, _: Entity| {
                world.insert_resource(crate::frames::minimap::ClientGameTime::at(
                    benilla_ui::script::WowTime {
                        minute,
                        hour,
                        ..benilla_ui::script::WowTime::decode(0)
                    },
                ));
            }
        };
        for as_pet in [false, true] {
            for (hour, minute, day) in [
                (5, 29, false),
                (5, 30, true),
                (20, 59, true),
                (21, 0, false),
            ] {
                let run = |def: &dyn Fn() -> benilla_formats::SpellDisplay| {
                    press_leg(as_pet, def, &[], &[], at(hour, minute))
                };
                let (day_spell, night_spell) = if day {
                    (sends(), refuses(0x5c))
                } else {
                    (refuses(0x59), sends())
                };
                assert_eq!(run(&day_only), day_spell, "{hour}:{minute} pet {as_pet}");
                assert_eq!(
                    run(&night_only),
                    night_spell,
                    "{hour}:{minute} pet {as_pet}"
                );
            }
        }
        // An unset clock is not judged.
        assert_eq!(press_leg(false, day_only, &[], &[], no_seat), sends());
    }

    /// `0x73a2a4`-`0x73a2e6`: our standing under `MinReputation`'s floor, whoever casts.
    #[test]
    fn a_standing_below_the_required_rank_is_refused() {
        const FACTION: u32 = 570;
        let seat = |world: &mut World, _: Entity| {
            let catalog =
                benilla_formats::FactionCatalog::from_rows(Default::default(), Default::default())
                    .with_faction(FACTION, None);
            world.insert_resource(crate::target::Factions::from_catalog(catalog));
            world.insert_resource(Reputations(
                Vec::new(),
                Vec::new(),
                benilla_session::net::FactionSlots::ZERO,
            ));
        };
        // Standing 0 is Neutral, rank 3.
        let needs = |rank| {
            move || benilla_formats::SpellDisplay {
                min_faction_id: FACTION,
                min_reputation: rank,
                ..row()
            }
        };
        for as_pet in [false, true] {
            assert_eq!(press_leg(as_pet, needs(4), &[], &[], seat), refuses(0x95));
            assert_eq!(press_leg(as_pet, needs(3), &[], &[], seat), sends());
        }
        assert_eq!(press_leg(false, needs(4), &[], &[], no_seat), sends());
    }

    /// A current map of `instance_type`.
    fn on_map(instance_type: u32) -> impl FnOnce(&mut World, Entity) {
        move |world, _| {
            world.insert_resource(benilla_world::world_map::CurrentMap(1));
            world.insert_resource(benilla_assets::MapCatalogRes(
                benilla_formats::MapCatalog::from_instance_types([(1, instance_type)]),
            ));
        }
    }

    /// `0x73a443`-`0x73a4c8`: battleground-only spells elsewhere, and spells barred in a raid.
    #[test]
    fn the_map_legs_read_the_instance_type() {
        let battleground = || benilla_formats::SpellDisplay {
            attributes_ex3: 0x800,
            ..row()
        };
        let no_raid = || benilla_formats::SpellDisplay {
            attributes_ex6: 0x800,
            ..row()
        };
        for as_pet in [false, true] {
            let run = |def: &dyn Fn() -> benilla_formats::SpellDisplay, kind| {
                press_leg(as_pet, def, &[], &[], on_map(kind))
            };
            assert_eq!(run(&battleground, 0), refuses(0x8e), "pet {as_pet}");
            assert_eq!(run(&battleground, 3), sends(), "pet {as_pet}");
            assert_eq!(run(&no_raid, 2), refuses(0xa7), "pet {as_pet}");
            assert_eq!(run(&no_raid, 1), sends(), "pet {as_pet}");
        }
    }

    /// `0x73a4cb`-`0x73a500`: our tame with `PLAYER_FIELD_BYTES & 0x1` shows `PETTAME_` reason 2.
    #[test]
    fn a_failing_tame_is_refused_with_its_line() {
        use benilla_protocol::field::FIELD_PLAYER_FIELD_BYTES;
        let def = || benilla_formats::SpellDisplay {
            attributes_ex2: 0x1_0000,
            ..row()
        };
        let flagged = [(FIELD_PLAYER_FIELD_BYTES, 0x1)];
        assert_eq!(
            press_leg(false, def, &flagged, &[], no_seat),
            Pressed {
                lines: vec![crate::frames::pet::tame_failure_line(2)],
                ..refuses(0x1b)
            }
        );
        assert_eq!(press_leg(false, def, &[], &[], no_seat), sends());
        assert_eq!(press_leg(true, def, &flagged, &flagged, no_seat), sends());
    }

    /// Where two legs refuse at once the earlier one answers: the effect loop ahead of crowd
    /// control, crowd control ahead of the mount-required leg, and that ahead of time of day and
    /// the map legs.
    #[test]
    fn the_legs_refuse_in_the_references_order() {
        use benilla_protocol::field::{FIELD_UNIT_FLAGS, FIELD_UNIT_SUMMON};
        let def = || benilla_formats::SpellDisplay {
            effects: [56, 0, 0],
            aura_interrupt_flags: 0x40,
            attributes: 0x1000,
            attributes_ex3: 0x800,
            ..row()
        };
        let night = |world: &mut World, caster: Entity| {
            on_map(0)(world, caster);
            world.insert_resource(crate::frames::minimap::ClientGameTime::at(
                benilla_ui::script::WowTime::decode(0),
            ));
        };
        let stunned = (FIELD_UNIT_FLAGS, 0x4_0000);
        let mut both = unit_guid(FIELD_UNIT_SUMMON, MY_PET).to_vec();
        both.push(stunned);
        for as_pet in [false, true] {
            let run = |held: &[(u16, u32)]| press_leg(as_pet, def, held, held, night);
            // A pet's own summon field names a unit too: the leg reads only that it is set.
            assert_eq!(run(&both), refuses(0x07), "pet {as_pet}");
            assert_eq!(run(&[stunned]), refuses(0x6c), "pet {as_pet}");
            assert_eq!(run(&[]), refuses(0x5b), "pet {as_pet}");
        }
    }
}
