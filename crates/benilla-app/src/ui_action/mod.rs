//! The app side of the action bar: the action table, the spell catalogs and the plugin. [`feed`]
//! pushes each slot's identity into the VM and [`state`] its per-frame cooldown, usability, range
//! and checked state; [`drain`] sends `UseAction` as a cast, swing, item use or macro, and
//! `PickupAction`/`PlaceAction` as `CMSG_SET_ACTION_BUTTON`.

use std::collections::{BTreeSet, HashMap};

use bevy::prelude::*;

use benilla_formats::SpellCatalog;
use benilla_protocol::messages::ActionButton;

use crate::ui_unit::UnitFeed;
use benilla_assets::{AssetSet, LockRecover, WorldAssets};

pub(crate) mod bonus;
pub(crate) mod cast_fail;
mod cast_refusal;
mod drain;
pub(crate) use drain::cast_go_opener;
pub(crate) mod equipment_sets;
// A `UseAction` press, applied in call order by `crate::script_calls`.
pub(crate) use drain::{
    attack_icon_in_world, attack_nearest_probe, use_action, ActionPress, AttackPress, UseOutcome,
};
#[cfg(test)]
mod cast_time_tests;
#[cfg(test)]
mod drain_tests;
pub(crate) mod drop_item;
mod errors;
#[cfg(test)]
mod feed_tests;
mod net;
mod ranks;
pub(crate) mod signals;
pub(crate) mod slots;
pub(crate) mod toggle;
pub(crate) mod usable_cache;
#[cfg(test)]
mod verb_tests;
mod weapon_icon;

/// The rank pass over the bar's spell slots, which a local slot writer follows.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ActionRanks;

pub(crate) use cast_refusal::{
    cancel_repeat_on_refusal, note_dont_report, play_refusal_fizzle, refusal_unit_present,
    refuse_then_end, show_refusal, show_refusal_edge, CastRefusals, LastFailure, RepeatState,
};
#[cfg(test)]
pub(crate) use cast_refusal::{take_refusals, RefusalsSeen};
#[cfg(test)]
pub(crate) use errors::take_lines_in_turn;
pub(crate) use errors::{
    attack_actor_blocked, attack_actor_refusal, reagent_totem_refusal, show_at_step,
    show_custom_fail_in_world, show_in_turn, show_in_turn_then, show_line_in_world,
    show_line_with_vm, ui_error_text, CastFail, Caster, FillArg, Shown, TextSink, ToolCheck,
    UiError,
};
pub(crate) use weapon_icon::{auto_attack_icon, melee_auto_attack_icon, ranged_weapon_icon};

/// `Attack`, the auto-attack pseudo-spell: the cast attempt keys on `SPELL_EFFECT_ATTACK`, which
/// only 6603 carries; test fixtures name its id.
#[cfg(test)]
pub(crate) const SPELL_ATTACK: u32 = 6603;

/// A slot word's pet-action kind, `0x10000000 | index` (`0x5a78c0`): the temporary bar's slots
/// name the pet bar's actions by index, never stored on the server.
pub(crate) const ACTION_KIND_PET: u8 = 0x10;

/// The first temporary bar slot (wire 120, `0x5ab800`), twelve long.
pub(crate) const TEMP_BAR_FIRST_SLOT: u8 = 120;

/// The bar's pages, which the verbs read at the call ([`bonus`]).
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TempActionBar {
    /// The temporary bar's owners `[0xc1e5a0]` (`0x5a7c20`): bit `0x1` the pet's bar
    /// (`0x5d4ad0`), `0x2` a form's preset bar (`0x5abac0`), `0x4` the override bar (`0x5abb40`).
    /// Any set pages the bonus bar to 5 (`0x5a83c0`) and pins `GetActionBarPage` to 1
    /// (`0x5a7fd0`).
    pub(crate) flags: u32,
    /// The bonus offset `[0xc1e59c]` the bonus update stores (`0x5a83c0`), `GetBonusBarOffset`.
    pub(crate) bonus_offset: u8,
}

/// The pet bar's temporary-bar flag.
pub(crate) const TEMP_BAR_PET: u32 = 0x1;

/// The known spells and the saved equipment sets, which the packet handlers write.
#[derive(Resource, Default)]
pub(crate) struct PlayerActions {
    /// The spell book (`SMSG_INITIAL_SPELLS`), ordered on purpose: the reference's first-hit scans
    /// pick between equal spells, 6478 and 22810 "Opening", by array order, which is ascending id:
    /// the server sends the book from a `std::map`.
    pub spells: BTreeSet<u32>,
    /// The saved equipment sets (`SMSG_EQUIPMENT_SET_LIST`), which a set slot names by id.
    pub equipment_sets: Vec<benilla_protocol::messages::EquipmentSet>,
    /// A list has arrived this session, empty or not: a new VM starts loaded from it.
    pub equipment_sets_listed: bool,
    /// Set by every book change, cleared by the rank pass ([`ranks`]) that it wakes.
    pub dirty: bool,
}

/// The action slots (wire 0..143), lent to every VM holder: the verbs read them at the call and
/// the bar verbs write them in it ([`ActionSlots::write_slot`]). The bar is client-authoritative:
/// the server stores a slot without a reply.
#[derive(Resource, Default)]
pub(crate) struct ActionSlots {
    /// Wire slot (0-based) to its packed action; the Lua action id is slot + 1.
    pub buttons: HashMap<u8, ActionButton>,
    /// Set by every bar change, cleared by the rank pass ([`ranks`]) that it wakes.
    pub dirty: bool,
    /// The last `SMSG_ACTION_BUTTONS` table (`0xad9f6c`), which the player's init puts on the bar.
    pub table: Option<Vec<ActionButton>>,
    /// `SMSG_ACTION_BUTTONS` state 2's lock (`[player+0x1954]`): the slot writers refuse until the
    /// next state 1 (`0x5aaac2`, `0x5aaec1`).
    pub locked: bool,
}

impl ActionSlots {
    /// A local write that the server never hears of, as the temporary bar's (`0x5ab800`); returns
    /// whether the slot moved.
    pub(crate) fn set_local(&mut self, slot: u8, packed: u32) -> bool {
        let fresh = (packed != 0).then_some(ActionButton {
            slot,
            action: packed & 0x00FF_FFFF,
            kind: (packed >> 24) as u8,
        });
        if self.buttons.get(&slot) == fresh.as_ref() {
            return false;
        }
        match fresh {
            Some(b) => {
                self.buttons.insert(slot, b);
            }
            None => {
                self.buttons.remove(&slot);
            }
        }
        self.dirty = true;
        true
    }

    /// One button write (`0x5aae80`, `0x5aaa90` for 0, then `CMSG_SET_ACTION_BUTTON`): the store,
    /// `dirty` for the rank pass, and the send; whether it was written, as a locked bar refuses
    /// (`0x5aaec1`, `0x5aaac2`). The caller signals `ACTIONBAR_SLOT_CHANGED`. AzerothCore stores
    /// the slot without a reply.
    pub(crate) fn write_slot(
        &mut self,
        slot: u8,
        packed: u32,
        net: &crate::net::NetCommands,
    ) -> bool {
        if self.locked {
            debug!("ui_action: bar locked — slot {slot} write refused");
            return false;
        }
        if packed == 0 {
            self.buttons.remove(&slot);
        } else {
            self.buttons.insert(
                slot,
                ActionButton {
                    slot,
                    action: packed & 0x00FF_FFFF,
                    kind: (packed >> 24) as u8,
                },
            );
        }
        self.dirty = true;
        let _ = net.0.send(crate::net::ClientCommand::SetActionButton {
            button: slot,
            packed,
        });
        true
    }
}

/// A right-click's resolved opener ([`crate::target::click::resolve_go_action`]).
#[derive(Clone, Copy, Debug)]
pub(crate) enum GoOpener {
    /// A known `OPEN_LOCK` spell, cast with a GameObject target block.
    Spell { spell_id: u32, go_guid: u64 },
    /// A carried key: `CMSG_USE_ITEM` with `TARGET_FLAG_GAMEOBJECT`, the object's guid in
    /// [`crate::ui_items::ItemUse::on_object`].
    Key(crate::ui_items::ItemUse),
}

/// The spell DBC catalogs, absent without client data; the cast-visual router shares the catalog.
#[derive(Resource, Clone)]
pub(crate) struct Spells {
    pub(crate) catalog: SpellCatalog,
    /// Form id to its `SpellShapeshiftForm.dbc` row: `BonusActionBar` pages the bar
    /// (`GetBonusBarOffset`), `flags1` holds the stance and cancel bits.
    pub(crate) forms: std::collections::HashMap<u32, benilla_formats::ShapeshiftForm>,
    /// `SpellRange.dbc`, the range lookup's inputs; empty on a failed load.
    pub(crate) ranges: benilla_formats::SpellRangeCatalog,
    /// `SpellCastTimes.dbc`, read through `CastingTimeIndex` by the cast-time lookup.
    pub(crate) cast_times: benilla_formats::SpellCastTimeCatalog,
    /// `PowerDisplay.dbc`, the alternate power names; empty on a failed load.
    pub(crate) power_displays: benilla_formats::PowerDisplayCatalog,
    /// `SpellDifficulty.dbc`; empty on a failed load.
    pub(crate) difficulties: benilla_formats::SpellDifficultyCatalog,
    /// The current map's difficulty index plus one, 0 outside a dungeon or raid.
    pub(crate) instance_difficulty: std::sync::Arc<std::sync::atomic::AtomicU32>,
    /// `SpellDuration.dbc`: the `$d`/`$o` tokens' source, through the duration lookup.
    pub(crate) durations: benilla_formats::SpellDurationCatalog,
    /// `SpellRadius.dbc`: the `$a` token's yards.
    pub(crate) radii: benilla_formats::SpellRadiusCatalog,
}

impl Spells {
    /// `0x802850`: `id`, or its variant for the current map's difficulty.
    pub(crate) fn for_difficulty(&self, id: u32) -> u32 {
        use std::sync::atomic::Ordering::Relaxed;
        let index = self.instance_difficulty.load(Relaxed).checked_sub(1);
        match self.catalog.get(id) {
            Some(d) if d.difficulty_id != 0 => {
                self.difficulties.variant(d.difficulty_id, id, index)
            }
            _ => id,
        }
    }

    /// The cast-time getter `0x7ff180`: the `0x7ff070` level-scaled `CastingTimeIndex` row raised to
    /// its minimum (`0x7ff1eb`), spell-mod op 10 (`0x7ff1f5`), the cast-speed multiply rounded to
    /// the nearest integer ties-to-even unless `Attributes & 0x30` or `AttributesEx3` bit
    /// `0x20000000` clears it or the time is not positive (`0x7ff215`-`0x7ff295`), then the ranged
    /// `Attributes & 0x2` 500 ms (`0x7ff2a5`) and a non-pet player's ranged weapon scale
    /// (`0x7ff2df`-`0x7ff354`); `allow_negative` false clamps a result at or below zero to 0
    /// (`0x7ff35b`-`0x7ff36b`). A missing row is 0 before everything (`0x7ff18e`, `0x7ff1ba`).
    pub(crate) fn cast_time(
        &self,
        def: &benilla_formats::SpellDisplay,
        mods: &crate::spell::SpellModifiers,
        caster: &crate::spell::CastTimeCaster,
        allow_negative: bool,
    ) -> i32 {
        let Some(row) = self.cast_times.get(def.casting_time_index) else {
            return 0;
        };
        let mut time = row.resolved_ms(caster.level, def.base_level);
        time = mods.apply(def, crate::spell::OP_CAST_TIME, time);
        // `0x482900`'s tolerance: |speed - 1.0| below 2.3841858e-7 (2^-22) is no speed (NaN is).
        const SPEED_EPSILON: f32 = 2.384_185_8e-7;
        let speed_diff = (caster.cast_speed - 1.0).abs();
        if def.attributes & 0x30 == 0
            && def.attributes_ex3 & 0x2000_0000 == 0
            && time > 0
            && (speed_diff.is_nan() || speed_diff >= SPEED_EPSILON)
        {
            time = (time as f32 * caster.cast_speed).round_ties_even() as i32;
        }
        if def.attributes & 0x2 != 0 {
            time = time.wrapping_add(500);
            if !caster.is_pet && caster.ranged_item_delay != 0 && caster.ranged_attack_time != 0 {
                let attack = f64::from(caster.ranged_attack_time);
                time = (attack / f64::from(caster.ranged_item_delay) * f64::from(time)) as i32;
            }
        }
        if allow_negative {
            time
        } else {
            time.max(0)
        }
    }

    /// The cast time in ms as the reference's cast-time lookup returns it for argument 1, the
    /// tooltip's: the level-scaled `CastingTimeIndex` row, then spell-mod op 10, with no clamp, so
    /// row 18's negative time survives. A missing row returns 0 before the modifier. The cast-speed
    /// multiply is not applied.
    pub(crate) fn cast_time_unclamped_ms(
        &self,
        def: &benilla_formats::SpellDisplay,
        caster_level: u32,
        mods: &crate::spell::SpellModifiers,
    ) -> i32 {
        self.cast_times
            .get(def.casting_time_index)
            .map_or(0, |row| {
                let resolved = row.resolved_ms(caster_level, def.base_level);
                mods.apply(def, crate::spell::OP_CAST_TIME, resolved)
            })
    }

    /// Whether a caster's own cast-time getter gives more than 0: a unit's (`0x71ad20`), for which a
    /// ranged slot always does, or a player's (`0x6d68d0`), which adds 500 ms to one (`0x6d69d0`) and
    /// `mods` for our own (`0x6d696e`). Haste scales a time and never ends it.
    pub(crate) fn has_cast_time(
        &self,
        def: &benilla_formats::SpellDisplay,
        caster_level: u32,
        player: bool,
        mods: Option<&crate::spell::SpellModifiers>,
    ) -> bool {
        // No row is no time, ranged or not (`0x71ad5e`, `0x6d6912`).
        let Some(row) = self.cast_times.get(def.casting_time_index) else {
            return false;
        };
        let ranged = def.attributes & 0x2 != 0;
        if ranged && !player {
            return true;
        }
        let mut time = row.resolved_ms(caster_level, def.base_level);
        if let Some(mods) = mods {
            time = mods.apply(def, crate::spell::OP_CAST_TIME, time);
        }
        time.saturating_add(if ranged { 500 } else { 0 }) > 0
    }

    /// The learned spell the spell book's learn hook keeps for an `Effect[0]` (`0x5420a5`), each
    /// learn overwriting it, so the book's last in ascending id order.
    pub(crate) fn learned_with_effect(&self, learned: &BTreeSet<u32>, effect: u32) -> Option<u32> {
        learned.iter().rev().copied().find(|id| {
            self.catalog
                .get(*id)
                .is_some_and(|s| s.effects[0] == effect)
        })
    }
}

#[cfg(test)]
impl Spells {
    pub(crate) fn empty_for_tests() -> Self {
        Spells {
            catalog: SpellCatalog::from_displays(HashMap::new()),
            forms: HashMap::new(),
            ranges: benilla_formats::SpellRangeCatalog::default(),
            cast_times: Default::default(),
            power_displays: Default::default(),
            difficulties: Default::default(),
            instance_difficulty: Default::default(),
            durations: Default::default(),
            radii: Default::default(),
        }
    }
}

impl Spells {
    /// Every spell table off `chain`, the set the startup load reads; `Err` on the first that fails.
    pub(crate) fn load(chain: &mut benilla_formats::Chain) -> anyhow::Result<Self> {
        Ok(Spells {
            catalog: benilla_formats::load_spell_catalog(chain)?,
            forms: benilla_formats::load_shapeshift_forms(chain)?,
            ranges: benilla_formats::load_spell_ranges(chain)?,
            cast_times: benilla_formats::load_spell_cast_times(chain)?,
            power_displays: benilla_formats::load_power_displays(chain)?,
            difficulties: benilla_formats::load_spell_difficulties(chain)?,
            instance_difficulty: Default::default(),
            durations: benilla_formats::load_spell_durations(chain)?,
            radii: benilla_formats::load_spell_radii(chain)?,
        })
    }
}

/// The 12340 spell data; `None` skips where the install is absent.
#[cfg(test)]
pub(crate) fn real_spells() -> Option<Spells> {
    let data = benilla_formats::wow_data_or_skip!(None);
    let mut chain = benilla_formats::open_chain(&data).expect("open chain");
    Some(Spells::load(&mut chain).expect("the spell tables"))
}

/// The reference's learned-ability latches: at learn time the spell book's learn hook (`0x542030`)
/// stores a spell's id by its `Effect[0]` (switch `0x54209e`), and unlearning clears it
/// (`0x53fb37`..`0x53fb77`). The skin cursor and click read the slots through the skinning lookup
/// (`0x53bce0`, [`Self::skinning_spell`]), so a corpse whose slot is empty gets neither.
#[derive(Resource, Default, PartialEq, Debug)]
pub(crate) struct LearnedAbilities {
    /// `[0xbe5d6c + 4 × EffectMiscValue[0]]` (`0x5420c7`): the known `SPELL_EFFECT_SKINNING` spell
    /// of each [`skinning_type`], leather (the Skinning ranks), herb (32605), rock (32606) and
    /// bolts (49383).
    pub(crate) skinning: [Option<u32>; 4],
    /// `[0xbe5d7c]` (`0x5420d6`): the known `SPELL_EFFECT_SKIN_PLAYER_CORPSE` spell, Remove
    /// Insignia, the slot a player or corpse reads.
    pub(crate) skin_player_corpse: Option<u32>,
    /// The known `SPELL_EFFECT_FEED_PET` spell, latched; gate 3 of [`drop_item::drop_item_on_unit`]
    /// and the spell it casts.
    pub(crate) feed_pet: Option<u32>,
    /// `[0xbe5d84]` (`0x542286`): the known `AttributesEx4 & 0x1000000` spell, the one the
    /// auto-ranged combat mode repeats (Auto Shot).
    pub(crate) auto_ranged: Option<u32>,
}

/// The auto-ranged spell's attribute (`0x54227c`).
const ATTR_EX4_AUTO_RANGED: u32 = 0x100_0000;

/// What the skinning lookup (`0x53bce0`) tells apart by the object's type mask.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SkinSubject {
    /// Mask `0x90`, a player or a corpse: the Remove Insignia slot.
    PlayerOrCorpse,
    /// Mask `0x08`, a creature, with its cached template's type flags.
    Creature { type_flags: u32 },
}

impl SkinSubject {
    /// The subject `store` is; a creature without a cached template reads no type flags.
    pub(crate) fn of(
        store: &crate::net::ObjectStore,
        names: Option<&crate::names::NameCache>,
    ) -> Self {
        use benilla_protocol::messages::ObjectType;
        match store.0.object_type() {
            Some(ObjectType::Player | ObjectType::Corpse) => Self::PlayerOrCorpse,
            _ => Self::Creature {
                type_flags: store
                    .0
                    .object_entry()
                    .and_then(|e| names?.creature_record(e))
                    .map_or(0, |r| r.type_flags),
            },
        }
    }
}

/// The unit's skinning type (`0x715e50`): the creature template's type flags `0x100` herb (1),
/// `0x200` rock (2), `0x8000` bolts (3), in that order, otherwise leather (0).
pub(crate) fn skinning_type(type_flags: u32) -> usize {
    if type_flags & 0x100 != 0 {
        1
    } else if type_flags & 0x200 != 0 {
        2
    } else if type_flags & 0x8000 != 0 {
        3
    } else {
        0
    }
}

/// The GlobalString of the tooltip's skinnable line by [`skinning_type`] (`0x620ee0`).
pub(crate) fn skinnable_text_key(type_flags: u32) -> &'static str {
    [
        "UNIT_SKINNABLE_LEATHER",
        "UNIT_SKINNABLE_HERB",
        "UNIT_SKINNABLE_ROCK",
        "UNIT_SKINNABLE_BOLTS",
    ][skinning_type(type_flags)]
}

impl LearnedAbilities {
    /// The skinning lookup (`0x53bce0`): the spell the skin cursor, click and tooltip read for
    /// `subject`, `None` when its slot is empty.
    pub(crate) fn skinning_spell(&self, subject: SkinSubject) -> Option<u32> {
        match subject {
            SkinSubject::PlayerOrCorpse => self.skin_player_corpse,
            SkinSubject::Creature { type_flags } => self.skinning[skinning_type(type_flags)],
        }
    }
}

/// The "Remove Insignia" effect, latched into `[0xbe5d7c]` (`0x5420d6`).
const SPELL_EFFECT_SKIN_PLAYER_CORPSE: u32 = 0x74;

/// The effect the reference latches at learn time; only Feed Pet 6991 has it.
const SPELL_EFFECT_FEED_PET: u32 = 0x65;

/// Re-derives [`LearnedAbilities`] whenever the book changes, standing in for learn-time writes.
fn track_learned_abilities(
    actions: Res<PlayerActions>,
    spells: Option<Res<Spells>>,
    mut learned: ResMut<LearnedAbilities>,
) {
    let Some(spells) = spells else { return };
    if !actions.is_changed() && !spells.is_changed() {
        return;
    }
    // The last match in id order: each learned rank overwrites the reference's latch, and a rank
    // chain ascends by id (Skinning 8613, 8617, 8618, 10768).
    let last_with = |effect: u32, misc: Option<i32>| {
        actions.spells.iter().copied().rfind(|&id| {
            spells.catalog.get(id).is_some_and(|d| {
                d.effects[0] == effect && misc.is_none_or(|m| d.effect_misc_value[0] == m)
            })
        })
    };
    let (skinning, skin_player_corpse, feed_pet) = (
        [0, 1, 2, 3].map(|kind| last_with(benilla_formats::SPELL_EFFECT_SKINNING, Some(kind))),
        last_with(SPELL_EFFECT_SKIN_PLAYER_CORPSE, None),
        last_with(SPELL_EFFECT_FEED_PET, None),
    );
    let auto_ranged = actions.spells.iter().copied().rfind(|&id| {
        spells
            .catalog
            .get(id)
            .is_some_and(|d| d.attributes_ex4 & ATTR_EX4_AUTO_RANGED != 0)
    });
    let next = LearnedAbilities {
        skinning,
        skin_player_corpse,
        feed_pet,
        auto_ranged,
    };
    if next != *learned {
        *learned = next;
    }
}

/// `SpellMechanic.dbc`: the name in `SPELL_FAILED_PREVENTED_BY_MECHANIC`'s `%s` (reason `0x8d`).
#[derive(Resource)]
pub(crate) struct SpellMechanics {
    pub(crate) catalog: benilla_formats::SpellMechanicCatalog,
}

fn load_spell_mechanics(mut commands: Commands, assets: Option<Res<benilla_assets::WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = benilla_assets::LockRecover::lock_recover(&*assets.chain);
        benilla_formats::load_spell_mechanic_catalog(&mut chain)
    };
    match loaded {
        Ok(catalog) => {
            debug!("ui_action: {} spell-mechanic name(s)", catalog.len());
            commands.insert_resource(SpellMechanics { catalog });
        }
        Err(e) => warn!(
            "ui_action: SpellMechanic.dbc failed to load — the crowd-control refusal drops the \
             mechanic name: {e:#}"
        ),
    }
}

pub(crate) struct UiActionPlugin;

impl Plugin for UiActionPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        equipment_sets::register(app);
        app.init_resource::<PlayerActions>()
            .init_resource::<ActionSlots>()
            .init_resource::<usable_cache::UsableCaches>()
            .init_resource::<TempActionBar>()
            .init_resource::<LearnedAbilities>()
            .add_systems(Startup, load_spells.after(AssetSet::Open))
            .add_systems(Startup, load_spell_mechanics.after(AssetSet::Open))
            .add_systems(
                Update,
                (
                    // The rank pass writes the store every lent view reads, right after the packets
                    // that dirty it. The drains follow the input pass, in any order: a gesture
                    // fills only one of their queues.
                    ranks::normalize_action_ranks
                        .in_set(ActionRanks)
                        .after(benilla_world::schedule::WorldStage::Net)
                        .before(crate::ui_script::UiFeed),
                    // The latches must be current before the target chain's cursor reads them.
                    track_learned_abilities.in_set(UnitFeed),
                ),
            );
    }
}

fn load_spells(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_spell_catalog(&mut chain)
    };
    match loaded {
        Ok(catalog) => {
            let forms = {
                let mut chain = assets.chain.lock_recover();
                benilla_formats::load_shapeshift_forms(&mut chain).unwrap_or_else(|e| {
                    warn!("ui_action: SpellShapeshiftForm.dbc failed — stance paging off: {e:#}");
                    Default::default()
                })
            };
            let ranges = {
                let mut chain = assets.chain.lock_recover();
                benilla_formats::load_spell_ranges(&mut chain).unwrap_or_else(|e| {
                    warn!("ui_action: SpellRange.dbc failed — range indicator off: {e:#}");
                    benilla_formats::SpellRangeCatalog::default()
                })
            };
            let cast_times = {
                let mut chain = assets.chain.lock_recover();
                benilla_formats::load_spell_cast_times(&mut chain).unwrap_or_else(|e| {
                    warn!("ui_action: SpellCastTimes.dbc failed — cast-time cell off: {e:#}");
                    Default::default()
                })
            };
            let power_displays = {
                let mut chain = assets.chain.lock_recover();
                benilla_formats::load_power_displays(&mut chain).unwrap_or_else(|e| {
                    warn!("ui_action: PowerDisplay.dbc failed — alternate powers off: {e:#}");
                    Default::default()
                })
            };
            let difficulties = {
                let mut chain = assets.chain.lock_recover();
                benilla_formats::load_spell_difficulties(&mut chain).unwrap_or_else(|e| {
                    warn!(
                        "ui_action: SpellDifficulty.dbc failed — one spell per difficulty: {e:#}"
                    );
                    Default::default()
                })
            };
            let durations = {
                let mut chain = assets.chain.lock_recover();
                benilla_formats::load_spell_durations(&mut chain).unwrap_or_else(|e| {
                    warn!("ui_action: SpellDuration.dbc failed — $d/$o tokens off: {e:#}");
                    Default::default()
                })
            };
            let race_res_sickness = {
                let mut chain = assets.chain.lock_recover();
                benilla_formats::load_race_res_sickness_spells(&mut chain).unwrap_or_else(|e| {
                    warn!(
                        "ui_action: ChrRaces.dbc failed — resurrection sickness defaults to 15007: {e:#}"
                    );
                    Default::default()
                })
            };
            commands.insert_resource(crate::death::RaceResSickness(race_res_sickness));
            let radii = {
                let mut chain = assets.chain.lock_recover();
                benilla_formats::load_spell_radii(&mut chain).unwrap_or_else(|e| {
                    warn!("ui_action: SpellRadius.dbc failed — $a token off: {e:#}");
                    Default::default()
                })
            };
            info!(
                "ui_action: {} spells in the display catalog, {} shapeshift forms, {} range rows, \
                 {} cast times, {} durations, {} radii",
                catalog.len(),
                forms.len(),
                ranges.len(),
                cast_times.len(),
                durations.len(),
                radii.len()
            );
            commands.insert_resource(Spells {
                catalog,
                forms,
                ranges,
                cast_times,
                power_displays,
                difficulties,
                instance_difficulty: Default::default(),
                durations,
                radii,
            });
        }
        Err(e) => warn!("ui_action: Spell.dbc failed to load — bar icons disabled: {e:#}"),
    }
}

#[cfg(test)]
mod learned_tests {
    use super::*;

    /// The install's SKINNING spells file by `EffectMiscValue[0]` (`0x5420c7`): Skinning ranks
    /// leather, 32605 herb, 32606 rock, 49383 bolts; Remove Insignia 22027 its own slot.
    #[test]
    fn learned_skinning_spells_file_by_their_misc_value() {
        let Some(spells) = real_spells() else { return };
        let mut app = App::new();
        app.insert_resource(spells);
        app.insert_resource(PlayerActions {
            spells: [8613, 8617, 22027, 32605, 32606, 49383].into(),
            ..Default::default()
        });
        app.init_resource::<LearnedAbilities>();
        app.add_systems(Update, track_learned_abilities);
        app.update();
        let learned = app.world().resource::<LearnedAbilities>();
        assert_eq!(
            learned.skinning,
            [Some(8617), Some(32605), Some(32606), Some(49383)]
        );
        assert_eq!(learned.skin_player_corpse, Some(22027));
        // A miner without Skinning has an empty leather slot.
        let miner = LearnedAbilities {
            skinning: [None, None, learned.skinning[2], None],
            ..Default::default()
        };
        assert_eq!(
            miner.skinning_spell(SkinSubject::Creature { type_flags: 0 }),
            None
        );
    }

    /// The install's auto-ranged spell carries `AttributesEx4 & 0x1000000` (`0x54227c`): Auto Shot
    /// 75 fills the slot; the wand's Shoot 5019 and the strike Raptor Strike 2973 do not.
    #[test]
    fn the_auto_ranged_spell_files_by_its_attribute() {
        let Some(spells) = real_spells() else { return };
        let mut app = App::new();
        app.insert_resource(spells);
        app.init_resource::<PlayerActions>();
        app.init_resource::<LearnedAbilities>();
        app.add_systems(Update, track_learned_abilities);
        let mut learned = |book: &[u32]| {
            app.world_mut().resource_mut::<PlayerActions>().spells = book.iter().copied().collect();
            app.update();
            app.world().resource::<LearnedAbilities>().auto_ranged
        };
        assert_eq!(learned(&[2973, 75]), Some(75));
        assert_eq!(learned(&[5019]), None);
        assert_eq!(learned(&[2973]), None);
    }
}
