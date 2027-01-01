//! `GetSpellInfo`'s answers (`0x540a30`) and the spell reads beside it: the app's spell tables,
//! and the casters (the player and its pet) and the player's cast state as the call is made. The
//! live view answers through [`Answers`] over its own reads; before a view is lent (the UI load,
//! where 12340's `GetSpellInfo(id)` already reads the spell DBC) the source installed on the VM
//! answers from the tables alone. The cost, cast time and range are the spell tooltip's numbers,
//! from the same fields and modifier tables.

use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use bevy::prelude::*;

use benilla_formats::{
    RangeTargets, RangeUnit, SkillLineCatalog, SummonPropertiesCatalog, TalentCatalog,
};
use benilla_ui::script::{SpellInfo, SpellInfoSource, SpellStatEffect, SpellStatEffects, UiScript};

use crate::net::ObjectStore;
use crate::spell::{usable, SpellModifiers};
use crate::ui_action::Spells;

/// One caster as the cost, cast and range terms read it at the call.
pub(crate) struct Caster<'a> {
    pub(crate) guid: u64,
    pub(crate) pos: Vec3,
    pub(crate) store: &'a ObjectStore,
    /// The level the cost and cast terms scale by.
    pub(crate) level: u32,
    pub(crate) unit: RangeUnit,
}

/// The player's cast state the current-spell test (`0x806030`) reads, at the call.
pub(crate) struct CastNow<'a> {
    /// Every pending spell, the running cast and the queued strike (`0x805f30`).
    pub(crate) pending: Vec<u32>,
    /// The item entries whose uses are pending (`0x805fc0`).
    pub(crate) items: Vec<u32>,
    /// The auto-repeating spell (`0x7fe130`).
    pub(crate) auto_repeat: Option<u32>,
    /// The auto-ranged-combat spell (`0x7fe180`).
    pub(crate) auto_ranged: Option<u32>,
    /// Auto-attacking (`[player+0xa20]`).
    pub(crate) attacking: bool,
    /// The open trade-skill line (`[0xc235a4]`); a linked book is never open here.
    pub(crate) trade_line: Option<u32>,
    pub(crate) race_class: (u8, u8),
    /// The player as the active test reads it (`0x802cb0`), `None` with no player object.
    pub(crate) unit: Option<crate::ui_action::toggle::ActiveUnit<'a>>,
    /// The player's guid and known spells, a trade link's reads.
    pub(crate) guid: u64,
    pub(crate) known: &'a BTreeSet<u32>,
    pub(crate) summons: &'a SummonPropertiesCatalog,
}

/// No known spells, for a read with no action store.
pub(crate) static NO_SPELLS: BTreeSet<u32> = BTreeSet::new();

impl CastNow<'_> {
    /// No player: nothing pending, known or worn.
    pub(crate) fn none() -> CastNow<'static> {
        CastNow {
            pending: Vec::new(),
            items: Vec::new(),
            auto_repeat: None,
            auto_ranged: None,
            attacking: false,
            trade_line: None,
            race_class: (0, 0),
            unit: None,
            guid: 0,
            known: &NO_SPELLS,
            summons: &crate::ui_companion::EMPTY_SUMMONS,
        }
    }
}

/// The spells the current-spell test finds (`0x805f30`): the pending list alone, not the unit's cast state, so a held cast whose pending cast was released is not current.
pub(crate) fn pending_spells(
    pending: &crate::spell::PendingCast,
    queued_melee: &crate::spell::QueuedMeleeSpell,
    casting: Option<&crate::creature_anim::Casting>,
) -> Vec<u32> {
    let started = casting.filter(|c| c.listed).map(|c| c.spell_id);
    pending
        .records()
        .iter()
        .map(|r| r.spell_id)
        .chain(started)
        .chain(queued_melee.current())
        .collect()
}

/// What a spell answer reads of the world as the call is made.
pub(crate) trait CallReads {
    /// The player, or with `pet` its pet, `None` while it is not streamed.
    fn caster(&self, pet: bool) -> Option<Caster<'_>>;
    fn mods(&self) -> Option<&SpellModifiers>;
    /// The weapon face the action bar's attack read (`0x5a84d0`) picks, or with `ranged` its
    /// ranged read (`0x5a85e0`); `None` without one.
    fn weapon_icon(&self, ranged: bool) -> Option<String>;
    fn cast_now(&self) -> CastNow<'_>;
    /// A unit as the range check reads it, `None` before it streams.
    fn unit_facts(&self, guid: u64) -> Option<crate::spell::RangeFacts>;
    /// The usable walk with no target and the power check (`0x541680`), on the player or with
    /// `pet` its pet; `None` without the walk's state.
    fn spell_usable(&self, _spell_id: u32, _pet: bool) -> Option<(bool, bool)> {
        None
    }
    /// A trade link's line for our name record (`0x5db0df` -> `0x5da5f0`); `None` with no active
    /// player (`0x5db08c`).
    fn link_line(&self, _spell_id: u32) -> Option<u32> {
        None
    }
    /// The haste unit's cast speed (`0x7ff22c`-`0x7ff24f`), our ranged attack time (`0x7ff336`) and our
    /// ranged item's delay (`0x7ff323`); `(1.0, 0, 0)` without one.
    fn cast_time_state(&self, _is_pet: bool) -> (f32, u32, u32) {
        (1.0, 0, 0)
    }
    /// The item cache the `0x6dc330` weapon-skill swap (`0x6d4920`) reads, `None` without one.
    fn items(&self) -> Option<&crate::items::Items> {
        None
    }
    /// The power cost's live inputs (its totem branch's bar and catalog), `NONE` with no bar.
    fn cost_ctx(&self) -> usable::PowerCostCtx<'_> {
        usable::PowerCostCtx::NONE
    }
}

/// The spell tables an answer reads.
#[derive(Clone, Copy)]
pub(crate) struct Tables<'a> {
    pub(crate) spells: &'a Spells,
    pub(crate) skill_lines: Option<&'a SkillLineCatalog>,
    pub(crate) talents: Option<&'a TalentCatalog>,
}

/// The VM's spell answers over `tables` and the world as `reads` sees it.
pub(crate) struct Answers<'a, R: ?Sized> {
    pub(crate) tables: Tables<'a>,
    pub(crate) reads: &'a R,
}

/// `SPELL_EFFECT_ATTACK`, the melee auto-attack's first effect.
const EFFECT_ATTACK: u32 = 78;
/// `SPELL_AURA_MOD_SHAPESHIFT`.
const AURA_SHAPESHIFT: u32 = 36;

/// The active test (`0x802cb0`) on the player, false with none (`0x802cbf`).
pub(crate) fn active_spell(
    spell_id: u32,
    d: &benilla_formats::SpellDisplay,
    now: &CastNow,
    catalog: &benilla_formats::SpellCatalog,
) -> bool {
    now.unit.is_some_and(|unit| {
        crate::ui_action::toggle::is_active_spell(spell_id, d, unit, catalog, now.summons)
    })
}

impl<R: CallReads + ?Sized> SpellInfoSource for Answers<'_, R> {
    fn spell_usable(&self, spell_id: u32, pet: bool) -> Option<(bool, bool)> {
        self.reads.spell_usable(spell_id, pet)
    }

    fn spell_has_range(&self, spell_id: u32, pet: bool) -> bool {
        let spells = self.tables.spells;
        let (Some(caster), Some(mods), Some(d)) = (
            self.reads.caster(pet),
            self.reads.mods(),
            spells.catalog.get(spell_id),
        ) else {
            return false;
        };
        let row = spells.ranges.get(d.range_index);
        mods.min_max_range(d, row, caster.unit, RangeTargets::default())
            .is_some_and(|(min, max)| min.abs() > f32::EPSILON || max.abs() > f32::EPSILON)
    }

    fn spell_in_range(&self, spell_id: u32, pet: bool, target: u64) -> Option<bool> {
        let spells = self.tables.spells;
        let caster = self.reads.caster(pet)?;
        let mods = self.reads.mods()?;
        let d = spells.catalog.get(spell_id)?;
        let pet_guid = if pet {
            Some(caster.guid)
        } else {
            self.reads.caster(true).map(|p| p.guid)
        };
        crate::spell::range_check(
            d,
            spells.ranges.get(d.range_index),
            mods,
            (caster.unit, caster.pos),
            target,
            pet_guid,
            |guid| self.reads.unit_facts(guid),
        )
    }

    fn spell_stat_effects(&self, spell_id: u32) -> Option<SpellStatEffects> {
        let d = self.tables.spells.catalog.get(spell_id)?;
        Some(SpellStatEffects {
            attributes: d.attributes,
            effects: std::array::from_fn(|i| SpellStatEffect {
                effect: d.effects[i],
                aura: d.effect_apply_aura[i],
                misc_value: d.effect_misc_value[i],
                base_points: d.effect_base_points[i],
            }),
            has_reagents: d.reagents.iter().any(|&(id, n)| id != 0 && n > 0),
            reagents: d.reagents,
            item_type: d.effect_item_type[0],
            helpful: d.is_helpful(),
            harmful: d.is_harmful(),
        })
    }

    fn is_auto_repeat_spell(&self, spell_id: u32) -> bool {
        let now = self.reads.cast_now();
        now.auto_repeat == Some(spell_id) || now.auto_ranged == Some(spell_id)
    }

    fn is_current_item(&self, item_id: u32) -> bool {
        self.reads.cast_now().items.contains(&item_id)
    }

    fn talent_rank_spell(&self, talent_id: u32, rank: i32) -> Option<(u32, u32)> {
        self.tables
            .talents?
            .rank_spell(talent_id, usize::try_from(rank).ok()?)
    }

    /// `GetSpellLink` (`0x5408e0`): a row hidden by attributes `0x80` and `0x100` together has
    /// none; the trade link needs a linkable line and an active player (`0x5db060`).
    fn spell_link(
        &self,
        spell_id: u32,
        skill: &dyn Fn(u32) -> Option<(u32, u32)>,
    ) -> Option<(String, Option<String>)> {
        let d = self.tables.spells.catalog.get(spell_id)?;
        if d.attributes & 0x180 == 0x180 {
            return None;
        }
        let now = self.reads.cast_now();
        let (race, class) = now.race_class;
        let trade = self.tables.skill_lines.and_then(|lines| {
            let line = self.reads.link_line(spell_id)?;
            crate::ui_tradeskill::list_link(
                d,
                line,
                lines,
                now.known,
                (race, class, now.guid),
                skill(line)?,
            )
        });
        Some((d.name.clone(), trade))
    }

    /// The current-spell test (`0x806030`): no row is nil; the pending cast; the auto-attack
    /// while attacking; a trade-skill opener while its line's book is open; a critter, mount or
    /// shapeshift by [`active_spell`].
    fn is_current_spell(&self, spell_id: u32) -> bool {
        let Some(d) = self.tables.spells.catalog.get(spell_id) else {
            return false;
        };
        let now = self.reads.cast_now();
        if now.pending.contains(&spell_id) {
            return true;
        }
        if self.reads.caster(false).is_none() {
            return false;
        }
        match d.effects[0] {
            EFFECT_ATTACK => return now.attacking,
            benilla_formats::SPELL_EFFECT_TRADE_SKILL => {
                let (race, class) = now.race_class;
                let line = self
                    .tables
                    .skill_lines
                    .and_then(|c| c.spell_to_line(spell_id, race, class));
                return line.is_some() && line == now.trade_line;
            }
            _ => {}
        }
        if d.companion_kind(now.summons).is_none()
            && !d.effect_apply_aura.contains(&AURA_SHAPESHIFT)
        {
            return false;
        }
        active_spell(spell_id, d, &now, &self.tables.spells.catalog)
    }

    fn spell_info(&self, spell_id: u32, pet: bool) -> Option<SpellInfo> {
        let spells = self.tables.spells;
        let d = spells.catalog.get(spell_id)?;
        let caster = self.reads.caster(pet);
        let no_mods = SpellModifiers::default();
        let mods = self.reads.mods().unwrap_or(&no_mods);
        let texture = if d.is_melee_auto_attack() {
            self.reads.weapon_icon(false)
        } else if d.ranged_icon_substitution() {
            self.reads.weapon_icon(true)
        } else {
            Some(d.icon.clone().unwrap_or_default())
        };
        // The power-cost and per-second-cost reads (`0x7ff100`) over the shared display divisor; a
        // positive per-second cost is the funnel's. The per-level term scales by the caster's
        // spell rank over five (`0x6dc330`, `0x71aa70`).
        let skill_level = match (pet, caster.as_ref()) {
            (false, Some(c)) => crate::spell::player_spell_level(
                d,
                spell_id,
                Some(c.store),
                self.tables.skill_lines,
                Some(&self.tables.spells.catalog),
                self.reads.items(),
            ),
            (true, Some(c)) => crate::spell::pet_spell_level(d, Some(c.level)),
            _ => 0,
        };
        let cost_ctx = self.reads.cost_ctx();
        // No caster unit is `0x8012f0`'s -1 (`0x8012fd`-`0x801301`); both columns divide unsigned
        // (`0x540be7`, `0x540bfe`) and are tested as signed (`0x540c08`, `0x540c1f`).
        let cost = caster.as_ref().map_or(u32::MAX, |c| {
            usable::power_cost_at(d, &c.store.0, skill_level, mods, &cost_ctx)
        });
        let per_second = caster.as_ref().map_or(0, |_| {
            usable::power_cost_per_second_at(d, skill_level, mods)
        });
        let div = benilla_protocol::messages::power_display_scale(d.power_type);
        let cost = (cost / div) as i32;
        let per_second = (per_second as u32 / div) as i32;
        let (cost, funnel) = if per_second <= 0 {
            (i64::from(cost), false)
        } else {
            (i64::from(per_second), true)
        };
        // The cast-time read, `(spell, pet, 0, 1)`: 0 for an `Attributes & 0x40` spell (`0x540c4b`),
        // else `0x7ff180` unclamped, its signed dword pushed as 12340's `fild` does (`0x540c72`).
        let (cast_speed, ranged_attack_time, ranged_item_delay) = self.reads.cast_time_state(pet);
        let cast_facts = crate::spell::CastTimeCaster {
            level: skill_level,
            cast_speed,
            ranged_attack_time,
            ranged_item_delay,
            is_pet: pet,
        };
        let cast_ms = if d.attributes & 0x40 != 0 {
            0
        } else {
            spells.cast_time(d, mods, &cast_facts, true)
        };
        // The range needs the player and the caster: a melee row is 0, 0; else the min/max range
        // read with no target, and a minimum-range row's floor `5 + min` (`0x7ff400`).
        let player_too = !pet || self.reads.caster(false).is_some();
        let range = caster.as_ref().filter(|_| player_too).map(|c| {
            let row = spells.ranges.get(d.range_index);
            if row.is_some_and(|r| r.is_melee()) {
                return (0.0, 0.0);
            }
            let targets = RangeTargets {
                target: None,
                attack_target: None,
            };
            let (mut min, max) = mods
                .min_max_range(d, row, c.unit, targets)
                .unwrap_or((0.0, 0.0));
            if let Some(r) = row.filter(|r| r.flags & 2 != 0) {
                min = 5.0 + r.pair(d.is_helpful()).0;
            }
            (min, max)
        });
        Some(SpellInfo {
            name: d.name.clone(),
            rank: d.rank.clone().unwrap_or_default(),
            texture,
            cost,
            funnel,
            power_type: i64::from(d.power_type as i32),
            cast_ms,
            range,
        })
    }
}

/// The source installed on the VM, for a call with no view lent: the tables alone, no caster.
struct Installed {
    spells: Spells,
    skill_lines: Option<Arc<SkillLineCatalog>>,
    talents: Option<Arc<TalentCatalog>>,
    mods: Option<SpellModifiers>,
}

impl CallReads for Installed {
    fn caster(&self, _: bool) -> Option<Caster<'_>> {
        None
    }

    fn mods(&self) -> Option<&SpellModifiers> {
        self.mods.as_ref()
    }

    fn weapon_icon(&self, _: bool) -> Option<String> {
        None
    }

    fn cast_now(&self) -> CastNow<'_> {
        CastNow::none()
    }

    fn unit_facts(&self, _: u64) -> Option<crate::spell::RangeFacts> {
        None
    }
}

impl Installed {
    fn answers(&self) -> Answers<'_, Self> {
        Answers {
            tables: Tables {
                spells: &self.spells,
                skill_lines: self.skill_lines.as_deref(),
                talents: self.talents.as_deref(),
            },
            reads: self,
        }
    }
}

impl SpellInfoSource for Installed {
    fn spell_info(&self, spell_id: u32, pet: bool) -> Option<SpellInfo> {
        self.answers().spell_info(spell_id, pet)
    }

    fn is_current_spell(&self, spell_id: u32) -> bool {
        self.answers().is_current_spell(spell_id)
    }

    fn spell_has_range(&self, spell_id: u32, pet: bool) -> bool {
        self.answers().spell_has_range(spell_id, pet)
    }

    fn spell_stat_effects(&self, spell_id: u32) -> Option<SpellStatEffects> {
        self.answers().spell_stat_effects(spell_id)
    }

    fn talent_rank_spell(&self, talent_id: u32, rank: i32) -> Option<(u32, u32)> {
        self.answers().talent_rank_spell(talent_id, rank)
    }

    fn spell_link(
        &self,
        spell_id: u32,
        skill: &dyn Fn(u32) -> Option<(u32, u32)>,
    ) -> Option<(String, Option<String>)> {
        self.answers().spell_link(spell_id, skill)
    }
}

/// The tables-alone source over `spells`, with no skill line, talent or modifier table: what a VM
/// with no world behind it (the addon harness) installs so `GetSpellInfo(id)` answers at file scope.
pub(crate) fn installed_spell_source(spells: Spells) -> Rc<dyn SpellInfoSource> {
    Rc::new(Installed {
        spells,
        skill_lines: None,
        talents: None,
        mods: None,
    })
}

/// 12340's `GetSpellInfo(id)` reads the spell DBC during the UI load, before any view is lent.
pub(crate) fn seed_spell_info_for_vm(world: &World, script: &mut UiScript) {
    let Some(spells) = world.get_resource::<Spells>() else {
        return;
    };
    script.set_spell_info_source(Rc::new(Installed {
        spells: spells.clone(),
        skill_lines: world
            .get_resource::<crate::ui_spellbook::SkillLines>()
            .map(|s| s.catalog.clone()),
        talents: world
            .get_resource::<crate::ui_talent::Talents>()
            .map(|t| t.catalog.clone()),
        mods: world.get_resource::<SpellModifiers>().cloned(),
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::creature_anim::Casting;

    /// The current-spell test reads the pending list alone (`0x805f30`): a held cast whose pending
    /// cast was released is not current.
    #[test]
    fn a_held_cast_is_current_only_while_listed() {
        for (listed, want) in [(true, vec![133]), (false, vec![])] {
            let casting = Casting {
                spell_id: 133,
                cast_count: 0,
                until: None,
                listed,
                hidden: false,
            };
            let got = pending_spells(
                &crate::spell::PendingCast::default(),
                &crate::spell::QueuedMeleeSpell::default(),
                Some(&casting),
            );
            assert_eq!(got, want);
        }
    }

    /// `GetSpellInfo` and `GameTooltip:SetSpellByID` through the VM with the live view lent: both
    /// read the power cost's totem branch (`0x80154a`) off the bar, and again after a slot swap.
    #[test]
    fn the_cost_verbs_sum_the_totem_call_off_the_bar() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_protocol::field as f;
        use benilla_protocol::messages::{ActionButton, ACTION_KIND_SPELL};
        use bevy::prelude::{Transform, World};
        let _data = benilla_formats::wow_data_or_skip!();
        const CALL: u32 = 900_201;
        const TOTEM_A: u32 = 900_202;
        const TOTEM_B: u32 = 900_203;
        const TOTEM_C: u32 = 900_204;
        const ME: u64 = 0x10;
        let totem = |id: u32, mana_cost: u32| {
            (
                id,
                SpellDisplay {
                    id,
                    name: format!("Totem {id}"),
                    mana_cost,
                    attributes_ex7: 0x20,
                    ..Default::default()
                },
            )
        };
        let mut spells = Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(
            [
                (
                    CALL,
                    SpellDisplay {
                        id: CALL,
                        name: "Call".into(),
                        mana_cost: 10,
                        effects: [97, 0, 0],
                        effect_misc_value: [0, 0, 0],
                        effect_misc_value_b: [2, 0, 0],
                        ..Default::default()
                    },
                ),
                totem(TOTEM_A, 30),
                totem(TOTEM_B, 20),
                totem(TOTEM_C, 60),
            ]
            .into_iter()
            .collect(),
        );
        let mut actions = crate::ui_action::ActionSlots::default();
        for (slot, id) in [(132u8, TOTEM_A), (133, TOTEM_B)] {
            actions.buttons.insert(
                slot,
                ActionButton {
                    slot,
                    action: id,
                    kind: ACTION_KIND_SPELL,
                },
            );
        }
        let mut world = World::new();
        world.insert_resource(spells);
        world.insert_resource(SpellModifiers::default());
        world.insert_resource(crate::items::Items::default());
        world.insert_resource(actions);
        let (tx, _rx) = crossbeam_channel::unbounded();
        world.insert_resource(crate::net::NetCommands(tx));
        world.init_resource::<crate::names::NameCache>();
        world.insert_resource(crate::net::SelfGuid(Some(ME)));
        world.init_resource::<crate::net::GuidIndex>();
        let fields = benilla_protocol::ObjectFields::from_pairs(&[
            (f::FIELD_OBJECT_TYPE, 0x19),
            (f::FIELD_OBJECT_GUID, ME as u32),
            (f::FIELD_OBJECT_GUID + 1, (ME >> 32) as u32),
            (f::FIELD_UNIT_HEALTH, 100),
            (f::FIELD_UNIT_MAXHEALTH, 100),
            (f::FIELD_UNIT_LEVEL, 80),
            (f::FIELD_UNIT_POWER1, 100),
        ]);
        let entity = world
            .spawn((
                crate::net::SelfPlayer,
                crate::net::ObjectStore(fields),
                Transform::default(),
            ))
            .id();
        world
            .resource_mut::<crate::net::GuidIndex>()
            .0
            .insert(ME, entity);
        let mut script = UiScript::new().expect("VM");
        crate::ui_script::load_ui_for_test(&script, "Interface\\FrameXML\\GlobalStrings.lua");
        script.set_spellbook(benilla_ui::script::SpellBookState {
            tabs: Vec::new(),
            slots: vec![benilla_ui::script::SpellSlotView {
                spell_id: CALL,
                name: "Call".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        world.insert_non_send_resource(script);
        let read = |world: &mut World, n: u32| -> (f64, String) {
            let lua = format!(
                r#"
                local _, _, _, cost = GetSpellInfo(900201)
                local a = CreateFrame("Button", "SB{n}")
                a:SetPoint("CENTER", 0, 0)
                local tt = CreateFrame("GameTooltip", "TT{n}")
                tt:SetOwner(a, "ANCHOR_RIGHT")
                tt:SetSpellByID(900201)
                local out = {{}}
                for i = 1, tt:NumLines() do
                    out[#out + 1] = (_G["TT{n}TextLeft" .. i]:GetText() or "")
                end
                return cost, table.concat(out, "|")
                "#
            );
            crate::ui_script::live::with_live_world(world, |s| {
                s.eval::<(f64, String)>(&lua).expect("the cost verbs")
            })
            .expect("a VM")
        };
        let (cost, tip) = read(&mut world, 1);
        assert_eq!(cost, 60.0, "10 + 30 + 20");
        assert!(tip.contains("60 Mana"), "{tip}");
        // Swap the second totem slot: both verbs read the new sum at once.
        world
            .resource_mut::<crate::ui_action::ActionSlots>()
            .buttons
            .insert(
                133,
                ActionButton {
                    slot: 133,
                    action: TOTEM_C,
                    kind: ACTION_KIND_SPELL,
                },
            );
        let (cost, tip) = read(&mut world, 2);
        assert_eq!(cost, 100.0, "10 + 30 + 60");
        assert!(tip.contains("100 Mana"), "{tip}");
    }

    /// `GetSpellInfo` pays a spell's per-level cost term at the player's skill rank over five
    /// (`0x6dc330`), not its unit level, capped at `maxLevel`.
    #[test]
    fn the_get_spell_info_cost_reads_the_skill_rank_over_five() {
        use crate::ui_spellbook::SkillLines;
        use benilla_formats::{SkillLineCatalog, SpellCatalog, SpellDisplay};
        use benilla_protocol::field as f;
        use bevy::prelude::{Transform, World};
        use std::sync::Arc;
        const SPELL: u32 = 900_210;
        const LINE: u32 = 65;
        const ME: u64 = 0x10;
        let mut spells = Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(
            [(
                SPELL,
                SpellDisplay {
                    id: SPELL,
                    name: "Ranked".into(),
                    mana_cost: 100,
                    mana_cost_per_level: 3,
                    base_level: 10,
                    max_level: 15,
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        );
        let mut world = World::new();
        world.insert_resource(spells);
        world.insert_resource(SpellModifiers::default());
        world.insert_resource(crate::items::Items::default());
        world.insert_resource(SkillLines {
            catalog: Arc::new(SkillLineCatalog::from_spell_lines([(SPELL, LINE)])),
        });
        let base = f::FIELD_PLAYER_SKILL_INFO_1_1;
        let fields = benilla_protocol::ObjectFields::from_pairs(&[
            (f::FIELD_OBJECT_TYPE, 0x19),
            (f::FIELD_OBJECT_GUID, ME as u32),
            (f::FIELD_OBJECT_GUID + 1, (ME >> 32) as u32),
            (f::FIELD_UNIT_HEALTH, 100),
            (f::FIELD_UNIT_LEVEL, 80),
            (f::FIELD_UNIT_POWER1, 1000),
            (base, LINE),
            (base + 1, 100u32 | 375 << 16),
        ]);
        let entity = world
            .spawn((
                crate::net::SelfPlayer,
                crate::net::ObjectStore(fields),
                Transform::default(),
            ))
            .id();
        world.insert_resource(crate::net::SelfGuid(Some(ME)));
        world.init_resource::<crate::net::GuidIndex>();
        world
            .resource_mut::<crate::net::GuidIndex>()
            .0
            .insert(ME, entity);
        let script = UiScript::new().expect("VM");
        world.insert_non_send_resource(script);
        let cost = crate::ui_script::live::with_live_world(&mut world, |s| {
            s.eval::<f64>("local _, _, _, c = GetSpellInfo(900210) return c")
                .expect("GetSpellInfo")
        })
        .expect("a VM");
        // Skill 100 over five is 20, capped by `maxLevel` 15: 100 + 3 * (15 - 10).
        assert_eq!(cost, 115.0);
    }

    /// `GetSpellInfo`'s per-second read is `0x7ff100`: the per-level part at the skill rank over
    /// five, op 14's percentage when positive, and a zero funnel part with no caster.
    #[test]
    fn the_get_spell_info_per_second_reads_the_rank_and_op_14() {
        use crate::ui_spellbook::SkillLines;
        use benilla_formats::{SkillLineCatalog, SpellCatalog, SpellDisplay};
        use benilla_protocol::field as f;
        use bevy::prelude::{Transform, World};
        use std::sync::Arc;
        const SPELL: u32 = 900_211;
        const LINE: u32 = 65;
        const ME: u64 = 0x10;
        let in_world = |with_caster: bool| -> (f64, bool) {
            let mut spells = Spells::empty_for_tests();
            spells.catalog = SpellCatalog::from_displays(
                [(
                    SPELL,
                    SpellDisplay {
                        id: SPELL,
                        name: "Funnel".into(),
                        mana_cost: 10,
                        mana_per_second: 10,
                        mana_per_second_per_level: 3,
                        base_level: 10,
                        max_level: 15,
                        spell_family: 3,
                        spell_family_flags: 1 << 5,
                        ..Default::default()
                    },
                )]
                .into_iter()
                .collect(),
            );
            let mut mods = SpellModifiers::default();
            mods.set_class_family(3);
            mods.set(true, 5, crate::spell::OP_COST, 100);
            mods.set(false, 5, crate::spell::OP_COST, -50);
            let mut world = World::new();
            world.insert_resource(spells);
            world.insert_resource(mods);
            world.insert_resource(crate::items::Items::default());
            world.insert_resource(SkillLines {
                catalog: Arc::new(SkillLineCatalog::from_spell_lines([(SPELL, LINE)])),
            });
            world.insert_resource(crate::net::SelfGuid(with_caster.then_some(ME)));
            world.init_resource::<crate::net::GuidIndex>();
            if with_caster {
                let base = f::FIELD_PLAYER_SKILL_INFO_1_1;
                let fields = benilla_protocol::ObjectFields::from_pairs(&[
                    (f::FIELD_OBJECT_TYPE, 0x19),
                    (f::FIELD_OBJECT_GUID, ME as u32),
                    (f::FIELD_OBJECT_GUID + 1, (ME >> 32) as u32),
                    (f::FIELD_UNIT_HEALTH, 100),
                    (f::FIELD_UNIT_LEVEL, 80),
                    (f::FIELD_UNIT_POWER1, 1000),
                    (base, LINE),
                    (base + 1, 100u32 | 375 << 16),
                ]);
                let entity = world
                    .spawn((
                        crate::net::SelfPlayer,
                        crate::net::ObjectStore(fields),
                        Transform::default(),
                    ))
                    .id();
                world
                    .resource_mut::<crate::net::GuidIndex>()
                    .0
                    .insert(ME, entity);
            }
            let script = UiScript::new().expect("VM");
            world.insert_non_send_resource(script);
            crate::ui_script::live::with_live_world(&mut world, |s| {
                s.eval::<(f64, bool)>(
                    "local _, _, _, c, f = GetSpellInfo(900211) return c, f and true or false",
                )
                .expect("GetSpellInfo")
            })
            .expect("a VM")
        };
        // Rank 100 over five is 20, capped by maxLevel 15: 10 + 3 * (15 - 10) = 25; op 14's 50%
        // (flat ignored) gives 12, truncating toward zero.
        assert_eq!(in_world(true), (12.0, true));
        // Without a caster the cost is `0x8012f0`'s -1 (`0x8012fd`) and the per-second cost 0
        // (`0x7ff107`), so the funnel flag is off and the signed cost stands alone.
        assert_eq!(in_world(false), (-1.0, false));
    }

    /// The `GetSpellInfo` verb reads `0x7ff180` unclamped with the player's cast speed
    /// (`0x7ff271`), and answers 0 for a passive spell (`0x540c4b`) and the signed negative time
    /// as 12340 pushes it (`0x540c72`).
    #[test]
    fn the_get_spell_info_verb_reads_the_cast_time_getter() {
        use crate::ui_spellbook::SkillLines;
        use benilla_formats::{
            SkillLineCatalog, SpellCastTime, SpellCastTimeCatalog, SpellCatalog, SpellDisplay,
        };
        use benilla_protocol::field as f;
        use bevy::prelude::{Transform, World};
        const HASTED: u32 = 900_101;
        const NEGATIVE: u32 = 900_102;
        const PASSIVE: u32 = 900_103;
        const CRAFT: u32 = 900_104;
        const ROW: u32 = 7;
        const ROW_NEGATIVE: u32 = 8;
        const ME: u64 = 0x10;

        let mut spells = Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(
            [
                (
                    HASTED,
                    SpellDisplay {
                        name: "Hasted".into(),
                        casting_time_index: ROW,
                        ..Default::default()
                    },
                ),
                (
                    NEGATIVE,
                    SpellDisplay {
                        name: "Negative".into(),
                        casting_time_index: ROW_NEGATIVE,
                        ..Default::default()
                    },
                ),
                (
                    PASSIVE,
                    SpellDisplay {
                        name: "Passive".into(),
                        casting_time_index: ROW,
                        attributes: 0x40,
                        ..Default::default()
                    },
                ),
                (
                    CRAFT,
                    SpellDisplay {
                        name: "Craft".into(),
                        casting_time_index: ROW,
                        attributes: 0x20,
                        effects: [24, 0, 0],
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        spells.cast_times = SpellCastTimeCatalog::from_rows([
            (
                ROW,
                SpellCastTime {
                    base_ms: 1500,
                    per_level_ms: 0,
                    minimum_ms: 0,
                },
            ),
            (
                ROW_NEGATIVE,
                SpellCastTime {
                    base_ms: -500,
                    per_level_ms: 0,
                    minimum_ms: -1000,
                },
            ),
        ]);
        let mut world = World::new();
        world.insert_resource(spells);
        world.insert_resource(SpellModifiers::default());
        world.insert_resource(crate::items::Items::default());
        world.insert_resource(SkillLines {
            catalog: std::sync::Arc::new(SkillLineCatalog::from_spell_lines([
                (HASTED, 200),
                (NEGATIVE, 200),
                (PASSIVE, 200),
                (CRAFT, 200),
            ])),
        });
        world.insert_resource(crate::net::SelfGuid(Some(ME)));
        world.init_resource::<crate::net::GuidIndex>();
        let fields = benilla_protocol::ObjectFields::from_pairs(&[
            (f::FIELD_OBJECT_TYPE, 0x19),
            (f::FIELD_OBJECT_GUID, ME as u32),
            (f::FIELD_OBJECT_GUID + 1, (ME >> 32) as u32),
            (f::FIELD_UNIT_HEALTH, 100),
            (f::FIELD_UNIT_MAXHEALTH, 100),
            (f::FIELD_UNIT_LEVEL, 80),
            (f::FIELD_UNIT_MOD_CAST_SPEED, 0.7f32.to_bits()),
        ]);
        let entity = world
            .spawn((
                crate::net::SelfPlayer,
                crate::net::ObjectStore(fields),
                Transform::default(),
            ))
            .id();
        world
            .resource_mut::<crate::net::GuidIndex>()
            .0
            .insert(ME, entity);
        world.insert_non_send_resource(UiScript::new().expect("VM"));
        let cast_of = |world: &mut World, id: u32| -> f64 {
            crate::ui_script::live::with_live_world(world, |s| {
                s.eval::<f64>(&format!(
                    "local _, _, _, _, _, _, c = GetSpellInfo({id}) return c"
                ))
                .expect("the verb")
            })
            .expect("a VM")
        };
        assert_eq!(cast_of(&mut world, HASTED), 1050.0, "1500 ms at 0.7 speed");
        assert_eq!(
            cast_of(&mut world, NEGATIVE),
            -500.0,
            "unclamped and signed"
        );
        assert_eq!(cast_of(&mut world, PASSIVE), 0.0, "a passive spell");
        assert_eq!(
            cast_of(&mut world, CRAFT),
            1500.0,
            "0x540c6a has no craft line gate; 0x20 only skips haste (0x7ff215)"
        );
    }
}
