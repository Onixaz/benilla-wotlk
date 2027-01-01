//! The spell, as the reference's spell system: the cast ladder and commit ([`cast_send`], the cast
//! attempt and the cast send), the target bind ([`cast_target`], the target resolve and the target
//! bind), the party and raid relations its arms ask ([`group_relation`]), the requirement validator
//! ([`validator`]), the usable walk ([`usable`], the usability check), the targeting cursor
//! ([`targeting`]), the in-flight slot, the cooldowns, the talent modifiers and their packet
//! handlers ([`net`]).

use bevy::prelude::*;

use benilla_session::char_select::ClientState;

#[cfg(test)]
mod aura_state_waiver_tests;
pub(crate) mod aura_visual;
pub(crate) mod aura_waiver;
pub(crate) mod auto_combat;
mod bind_gates;
mod cast_send;
pub(crate) mod cast_target;
pub(crate) mod combat_log;
pub(crate) mod combo;
pub(crate) mod cooldowns;
mod dest_loc;
mod dispel_leg;
pub(crate) mod group_relation;
mod inflight;
mod item_level;
pub(crate) mod learn_place;
mod mods;
pub(crate) mod multicast;
pub(crate) mod net;
#[cfg(test)]
mod power_cost_tests;
mod range_check;
mod range_units;
mod rank_pick;
#[cfg(test)]
mod reagent_waiver_tests;
#[cfg(test)]
mod shapeshift_waiver_tests;
/// The melee swing refusal's latch + 4 s repeat (`SMSG_ATTACKSWING_*`).
pub(crate) mod swing_refusal;
pub(crate) mod targeting;
pub(crate) mod text_caster;
pub(crate) mod usable;
pub(crate) mod validator;

// The one cast path: every caster takes [`CastLadder`] and commits through [`CastCommit`];
// `send_spell_cast` is private to `cast_send`, so no second send path can exist.
pub(crate) use cast_send::{
    attack_pick_step, cast_speed, corpse_range, finishes_for, owner_casts, run_ladder_rest,
    run_send_commit, run_send_tail, selects_unit, start_pet_gcd, stop_for_cast, CastCommit,
    CastLadder, CastSound, HeldCast, HeldForPick, LadderRest, RefusalFinish, SendCommit, SendTail,
    TargetedBind,
};
pub(crate) use cast_target::{
    AutoChecks, AutoDismount, AutoPosture, AutoSelfCast, SecureAbilityToggle,
};
pub(crate) use combo::ComboPoints;
pub(crate) use cooldowns::{CooldownList, Cooldowns};
pub(crate) use inflight::{
    auto_repeat_finish, auto_repeat_melee_leave, cancel_auto_repeat_records_and_tail,
    cancel_auto_repeat_records_started, cancel_auto_repeat_world, cancel_casts_at,
    cancel_ranged_casts, cast_interrupted_by_combat, end_ranged_mode, inflight, pet_setter_cancel,
    press_cancel_auto_repeat, ranged_cast_pending, ActiveChannel, AutoRepeatActive, PendingCast,
    PendingRecord, QueuedMeleeSpell, SelfCancel, SPELL_INTERRUPT_MOVEMENT,
};
pub(crate) use mods::{SpellModifiers, OP_CAST_TIME, OP_COST, OP_DURATION, OP_GCD, OP_RADIUS};
#[cfg(test)]
pub(crate) use mods::{OP_COOLDOWN, OP_RANGE};
pub(crate) use range_check::{range_check, RangeFacts};
pub(crate) use range_units::{RangeUnits, DEFAULT_REACH};
// `TargetingWants` is exported for the ground reticle, which draws for the location word alone.
pub(crate) use targeting::{
    ground_cast_radius, CorpsePick, GroundTrack, PicksSelf, ScriptCursor, SpellTargeting,
    TargetingWants,
};

/// A script cast's inputs, the cast tail the action bar uses, for the spellbook's and the stance
/// bar's calls ([`crate::ui_host::script_calls`]).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ScriptCast<'w, 's> {
    pub(crate) targeting: cast_target::CastTargeting<'w, 's>,
    pub(crate) ladder: CastLadder<'w, 's>,
    /// Resolves a cast verb's unit token where the call takes effect.
    pub(crate) tokens: crate::windows::unit::UnitTokens<'w, 's>,
}

pub(crate) struct SpellPlugin;

/// `SummonProperties.dbc`, the learn registrar's companion test (`0x8009b0`); empty without data.
#[derive(Resource, Default)]
pub(crate) struct SummonSlots(pub(crate) benilla_formats::SummonPropertiesCatalog);

fn load_summon_slots(mut commands: Commands, assets: Option<Res<benilla_assets::WorldAssets>>) {
    use benilla_assets::LockRecover;
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_summon_properties(&mut chain)
    };
    match loaded {
        Ok(catalog) => commands.insert_resource(SummonSlots(catalog)),
        Err(e) => {
            warn!("spell: SummonProperties.dbc failed — no learn reads as a companion: {e:#}")
        }
    }
}

impl Plugin for SpellPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PendingCast>()
            .init_resource::<QueuedMeleeSpell>()
            .init_resource::<ActiveChannel>()
            .init_resource::<AutoRepeatActive>()
            .init_resource::<Cooldowns>()
            .init_resource::<ComboPoints>()
            .init_resource::<SpellModifiers>()
            .init_resource::<AutoSelfCast>()
            .init_resource::<AutoDismount>()
            .init_resource::<AutoPosture>()
            .init_resource::<SecureAbilityToggle>()
            .init_resource::<SpellTargeting>()
            .init_resource::<GroundTrack>()
            .init_resource::<HeldForPick>()
            .init_resource::<targeting::EnchantConfirmItem>()
            .init_resource::<targeting::PicksSelf>()
            .init_resource::<targeting::CorpsePick>()
            .init_resource::<targeting::UnitPick>()
            .init_resource::<group_relation::GroupRoster>()
            .add_observer(cast_target::on_cvar)
            // The cursor's picks, in the world frame's update before the hover reads them: the hit
            // test reads the targeting state live (`0x4fa0c8`, `0x4fa0d1`), so a cursor a frame
            // later in the walk arms is picked by the next frame's.
            .add_systems(
                crate::game_loop::WorldFrameWork,
                (
                    targeting::publish_picks_self,
                    targeting::publish_corpse_pick,
                    targeting::publish_unit_pick,
                )
                    .before(crate::target::WorldPick),
            )
            .add_systems(
                Update,
                (
                    // After the packets, so the next press's casts read this frame's cost inputs.
                    (mods::track_class_family, mods::track_cost_inputs)
                        .chain()
                        .in_set(crate::game_loop::NetStep::Handlers),
                    // The party slots and raid roster the party and raid words read, after the
                    // packets.
                    group_relation::publish_group_roster
                        .in_set(crate::game_loop::NetStep::Handlers),
                ),
            )
            .add_systems(OnEnter(ClientState::InWorld), mods::clear_on_world_enter)
            .add_systems(OnEnter(ClientState::InWorld), combo::clear_combo_points)
            .add_systems(OnExit(ClientState::InWorld), inflight::clear_on_world_leave)
            .init_resource::<SummonSlots>()
            .init_resource::<multicast::MultiCastLists>()
            .add_systems(
                Startup,
                load_summon_slots.after(benilla_assets::AssetSet::Open),
            );
        net::register(app);
        dest_loc::register(app);
        combo::register(app);
    }
}

/// The player's skill in `spell_id`'s own line, the input of every per-level term: the reference
/// hops spell to SkillLineAbility line, then reads that line's `PLAYER_SKILL_INFO` slot. Every
/// missing input reads 0, like the reference's null paths.
pub(crate) fn spell_skill_value(
    me: Option<&benilla_session::net::ObjectStore>,
    skill_lines: Option<&benilla_formats::SkillLineCatalog>,
    spell_id: u32,
) -> u32 {
    let (race, class) = race_class(me);
    let Some(line) = skill_lines.and_then(|c| c.spell_to_line(spell_id, race, class)) else {
        return 0;
    };
    skill_line_value(me, line)
}

/// The player's race and class bytes, which the ability lookup (`0x812410`) keys on; 0/0 before the
/// descriptor.
pub(crate) fn race_class(me: Option<&benilla_session::net::ObjectStore>) -> (u8, u8) {
    me.map_or((0, 0), |s| {
        (s.0.unit_race().unwrap_or(0), s.0.unit_class().unwrap_or(0))
    })
}

/// The player's skill in `line`, [`spell_skill_value`]'s second half: 0 without a player or a
/// slot for it.
pub(crate) fn skill_line_value(me: Option<&benilla_session::net::ObjectStore>, line: u32) -> u32 {
    let Some(store) = me else { return 0 };
    line_skill_value(
        (0..benilla_protocol::messages::PLAYER_SKILL_SLOTS)
            .filter_map(|slot| store.0.player_skill(slot)),
        line,
    )
}

/// The reference's sum on the line's first slot: the value, plus the bonus word's high half read
/// unsigned when the value is positive, plus its low half read signed, floored at 0.
fn line_skill_value(
    slots: impl Iterator<Item = benilla_protocol::messages::PlayerSkillSlot>,
    line: u32,
) -> u32 {
    for s in slots {
        if u32::from(s.skill_id) == line {
            let mut v = i32::from(s.value);
            if v > 0 {
                v += i32::from(s.perm_bonus as u16);
            }
            return (v + i32::from(s.temp_bonus)).max(0) as u32;
        }
    }
    0
}

/// Each skill slot's line and effective value, all [`spell_skill_value`] reads: a text built
/// against one snapshot is rebuilt when the next differs.
pub(crate) type SkillSnapshot =
    [(u16, u32); benilla_protocol::messages::PLAYER_SKILL_SLOTS as usize];

/// The [`SkillSnapshot`] of the player; all zeros without one.
pub(crate) fn skill_snapshot(me: Option<&benilla_session::net::ObjectStore>) -> SkillSnapshot {
    std::array::from_fn(|slot| {
        me.and_then(|s| s.0.player_skill(slot as u8))
            .map_or((0, 0), |s| {
                (
                    s.skill_id,
                    line_skill_value(std::iter::once(s), s.skill_id.into()),
                )
            })
    })
}

/// The live caster facts `0x7ff180` reads past the spell row, gathered at the call site: the
/// `0x7ff070` level and is-pet argument, the haste unit's `UNIT_MOD_CAST_SPEED`, and the active
/// player's ranged slot facts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CastTimeCaster {
    /// `0x7ff070`'s level: the caster unit's spell rank over five, capped at `maxLevel`.
    pub(crate) level: u32,
    /// `UNIT_MOD_CAST_SPEED` of the unit the haste multiply reads: the active player, or with
    /// `is_pet` its charm else summon unit (`0x7ff22c`-`0x7ff24f`); 1.0 without one.
    pub(crate) cast_speed: f32,
    /// The active player's `UNIT_FIELD_RANGEDATTACKTIME` (`0x7ff336`).
    pub(crate) ranged_attack_time: u32,
    /// The active player's ranged slot item delay (`0x7ff323`), 0 without one.
    pub(crate) ranged_item_delay: u32,
    /// The is-pet selector: the pet's level and cast speed, and the ranged weapon scale's skip.
    pub(crate) is_pet: bool,
}

impl CastTimeCaster {
    /// Gathers the facts: `player` is the active player, `lookup` the object-pointer lookup
    /// (`0x4d4db0`) and `items` the item cache (`0x67ca30`).
    pub(crate) fn gather<'a>(
        level: u32,
        is_pet: bool,
        player: Option<&benilla_session::net::ObjectStore>,
        lookup: &dyn Fn(u64) -> Option<&'a benilla_protocol::ObjectFields>,
        items: Option<&crate::items::Items>,
    ) -> Self {
        let fields = player.map(|s| &s.0);
        let (ranged_attack_time, ranged_item_delay) = ranged_cast_facts(fields, lookup, items);
        CastTimeCaster {
            level,
            cast_speed: haste_cast_speed(fields, lookup, is_pet),
            ranged_attack_time,
            ranged_item_delay,
            is_pet,
        }
    }
}

/// The haste unit's cast speed, ours or with `is_pet` our charm's else summon's (`0x7ff22c`-`0x7ff24f`);
/// 1.0 without a unit (`0x7ff257`) or while the server has not sent the field.
pub(crate) fn haste_cast_speed<'a>(
    player: Option<&benilla_protocol::ObjectFields>,
    lookup: &dyn Fn(u64) -> Option<&'a benilla_protocol::ObjectFields>,
    is_pet: bool,
) -> f32 {
    let Some(player) = player else {
        return 1.0;
    };
    if is_pet {
        return player
            .unit_pet_guid()
            .and_then(lookup)
            .filter(|unit| unit.type_mask() & 0x8 != 0)
            .and_then(|unit| unit.unit_mod_cast_speed())
            .unwrap_or(1.0);
    }
    player.unit_mod_cast_speed().unwrap_or(1.0)
}

/// The active player's ranged facts for `0x7ff180`'s weapon scale: its
/// `UNIT_FIELD_RANGEDATTACKTIME` (`0x7ff336`) and the ranged slot item's delay (`0x7ff323`), 0
/// without the slot, the item object (`0x4d4db0`, type 0x2), the template (`0x67ca30`) or a delay.
pub(crate) fn ranged_cast_facts<'a>(
    player: Option<&benilla_protocol::ObjectFields>,
    lookup: &dyn Fn(u64) -> Option<&'a benilla_protocol::ObjectFields>,
    items: Option<&crate::items::Items>,
) -> (u32, u32) {
    let Some(player) = player else {
        return (0, 0);
    };
    let attack = player.unit_ranged_attack_time().unwrap_or(0);
    let delay = player
        .player_inv_slot(crate::items::EQUIPMENT_SLOT_RANGED)
        .filter(|&g| g != 0)
        .and_then(lookup)
        .filter(|item| item.type_mask() & 0x2 != 0)
        .and_then(|item| item.object_entry())
        .and_then(|entry| items.and_then(|i| i.template_cached(entry)))
        .map_or(0, |template| template.delay_ms);
    (attack, delay)
}

/// The spell whose row and skill line a rank reads (`0x6d4920`): a weapon spell's is the worn matching
/// weapon's proficiency spell (`0x6e0340`); `None` when that spell has no row (`0x6dc36e`).
pub(crate) fn rank_spell<'a>(
    def: &'a benilla_formats::SpellDisplay,
    spell_id: u32,
    player: &benilla_session::net::ObjectStore,
    catalog: &'a benilla_formats::SpellCatalog,
    items: Option<&crate::items::Items>,
) -> Option<(u32, &'a benilla_formats::SpellDisplay)> {
    let swaps = def.targets & 0x10 == 0
        && def.attributes_ex2 & 0x0800_0000 == 0
        && def.effects[0] != 0x19
        && def.equipped_item_class == 2
        && def.equipped_item_subclass_mask != 0;
    let Some(items) = items.filter(|_| swaps) else {
        return Some((spell_id, def));
    };
    // The visible item of slot 15 (main hand, `0x6e0537`-`0x6e054c`), 16 (off hand,
    // `0x6e0516`-`0x6e0535`) and 17 (ranged, `0x6e04ee`-`0x6e050e`), and the disarm hiding each
    // (`0x718fc0`; ranged by `UNIT_FIELD_FLAGS2 & 0x400`).
    let slot_item = |slot: u8| {
        player
            .0
            .player_visible_item_entry(slot)
            .filter(|&e| e != 0 && (e as i32) > 0)
            .and_then(|e| items.template_cached(e))
    };
    let main = slot_item(15);
    let off = slot_item(16);
    let disarmed = player.0.unit_flags() & crate::units::creature_anim::UNIT_FLAG_DISARMED != 0;
    let disarm_offhand =
        player.0.unit_flags2() & crate::units::creature_anim::UNIT_FLAG2_DISARM_OFFHAND != 0;
    let hand = |h, disarmed| {
        crate::units::creature_anim::hand_disarmed(
            h,
            disarmed,
            disarm_offhand,
            main.map(|t| t.class as u8),
            off.map(|t| t.class as u8),
        )
    };
    let ranged_disarmed =
        player.0.unit_flags2() & crate::units::creature_anim::UNIT_FLAG2_DISARM_RANGED != 0;
    for (hidden, template) in [
        (hand(0, disarmed), main),
        (hand(1, disarmed), off),
        (ranged_disarmed, slot_item(17)),
    ] {
        if hidden {
            continue;
        }
        let Some(t) = template else { continue };
        let subclass = t.subclass;
        if t.class as i32 != def.equipped_item_class
            || subclass >= 32
            || def.equipped_item_subclass_mask & (1u32 << subclass) == 0
        {
            continue;
        }
        let weapon = catalog.weapon_skill_spell(subclass);
        if weapon != 0 {
            return catalog.get(weapon).map(|d| (weapon, d));
        }
    }
    Some((spell_id, def))
}

/// `0x7ff070`'s player arm: the active player's spell rank in `spell_id`'s skill line over five,
/// capped at the spell's `maxLevel`, after the `0x6d4920` weapon-skill swap (`0x6dc330`).
pub(crate) fn player_spell_level(
    def: &benilla_formats::SpellDisplay,
    spell_id: u32,
    player: Option<&benilla_session::net::ObjectStore>,
    skill_lines: Option<&benilla_formats::SkillLineCatalog>,
    catalog: Option<&benilla_formats::SpellCatalog>,
    items: Option<&crate::items::Items>,
) -> u32 {
    let Some(player) = player else { return 0 };
    let (rank_id, rank_def) = match catalog {
        Some(catalog) => match rank_spell(def, spell_id, player, catalog, items) {
            Some(pair) => pair,
            None => return 0,
        },
        None => (spell_id, def),
    };
    rank_def.skill_level(spell_skill_value(Some(player), skill_lines, rank_id))
}

/// The inspect target's spell rank over five (`0x7ff073`-`0x7ff092`): only our own object has skill
/// slots to read (`0x6dc1e9`), so any other player's rank is 0.
pub(crate) fn inspect_spell_level(
    def: &benilla_formats::SpellDisplay,
    spell_id: u32,
    inspect: Option<&benilla_protocol::ObjectFields>,
    player: Option<&benilla_session::net::ObjectStore>,
    skill_lines: Option<&benilla_formats::SkillLineCatalog>,
    catalog: Option<&benilla_formats::SpellCatalog>,
    items: Option<&crate::items::Items>,
) -> u32 {
    let Some(unit) = inspect else { return 0 };
    let active = player.and_then(|p| p.0.object_guid());
    match (unit.object_guid(), active) {
        (Some(guid), Some(me)) if guid == me => {
            player_spell_level(def, spell_id, player, skill_lines, catalog, items)
        }
        _ => 0,
    }
}

/// The rank over five a unit's own cast-time getter reads (`0x6d6926`, `0x71ad69`): our player's
/// ([`player_spell_level`]), 0 for another player, which has no skill slots to read (`0x6dc1e9`),
/// and a unit's level capped at `maxLevel` (`0x71aa70`). `own` is whether `unit` is our player.
pub(crate) fn unit_spell_level(
    def: &benilla_formats::SpellDisplay,
    unit: Option<&benilla_session::net::ObjectStore>,
    own: bool,
    skill_lines: Option<&benilla_formats::SkillLineCatalog>,
    catalog: Option<&benilla_formats::SpellCatalog>,
    items: Option<&crate::items::Items>,
) -> u32 {
    if own {
        return player_spell_level(def, def.id, unit, skill_lines, catalog, items);
    }
    match unit {
        Some(u) if u.0.object_type() != Some(benilla_protocol::messages::ObjectType::Player) => {
            pet_spell_level(def, u.0.unit_level())
        }
        _ => 0,
    }
}

/// `0x7ff070`'s pet arm: the pet's level times five, capped at `maxLevel` and divided by five
/// (`0x71aa70`).
pub(crate) fn pet_spell_level(def: &benilla_formats::SpellDisplay, pet_level: Option<u32>) -> u32 {
    pet_level.map_or(0, |level| def.skill_level(level.saturating_mul(5)))
}

/// `0x7ff180`'s caster facts for a unit cast whose is-pet is the casting unit's
/// `UNIT_FIELD_PETNUMBER != 0` (`0x73a0b2`, `0x809fcc`, `0x80b072`): `0x7ff070` reads the pet
/// info's pet (`pet_guid`, `0x7ff09a`) for a pet and the active player's spell skill otherwise.
pub(crate) fn unit_cast_facts<'a>(
    def: &benilla_formats::SpellDisplay,
    spell_id: u32,
    caster_pet_number: u32,
    player: Option<&benilla_session::net::ObjectStore>,
    pet_guid: u64,
    skill_lines: Option<&benilla_formats::SkillLineCatalog>,
    catalog: Option<&benilla_formats::SpellCatalog>,
    lookup: &dyn Fn(u64) -> Option<&'a benilla_protocol::ObjectFields>,
    items: Option<&crate::items::Items>,
) -> CastTimeCaster {
    let is_pet = caster_pet_number != 0;
    let level = if is_pet {
        // A charmed player in the pet's place answers 0 (`0x7ff0df` -> `0x6dc1e9`).
        let pet_level = lookup(pet_guid)
            .filter(|unit| unit.type_mask() & 0x18 == 0x8)
            .and_then(|unit| unit.unit_level());
        pet_spell_level(def, pet_level)
    } else {
        player_spell_level(def, spell_id, player, skill_lines, catalog, items)
    };
    CastTimeCaster::gather(level, is_pet, player, lookup, items)
}

#[cfg(test)]
mod tests {
    use benilla_protocol::messages::PlayerSkillSlot;

    fn slot(value: u16, temp_bonus: i16, perm_bonus: i16) -> PlayerSkillSlot {
        PlayerSkillSlot {
            skill_id: 43,
            step: 0,
            value,
            max: 300,
            temp_bonus,
            perm_bonus,
        }
    }

    /// The high bonus half counts only over a positive value, and unsigned; the low half is
    /// signed and always counts; the sum floors at 0.
    #[test]
    fn the_skill_value_reads_its_bonus_halves_as_the_reference_does() {
        let value = |s: PlayerSkillSlot| super::line_skill_value(std::iter::once(s), 43);
        assert_eq!(value(slot(100, 0, 5)), 105);
        assert_eq!(value(slot(0, 0, 5)), 0);
        assert_eq!(value(slot(0, 7, 5)), 7);
        assert_eq!(value(slot(100, -20, 0)), 80);
        assert_eq!(value(slot(10, -20, 0)), 0);
        assert_eq!(value(slot(1, 0, -1)), 65536);
        assert_eq!(
            super::line_skill_value(std::iter::once(slot(100, 0, 0)), 44),
            0
        );
    }
}
