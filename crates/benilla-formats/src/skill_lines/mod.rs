//! The skill tables: a spell's skill line, a line's name and icon, and the per-race/class routing
//! the spellbook tabs and the skills pane read, in their 12340 layouts, each column matched by value.
//!
//! - `SkillLine.dbc`, 56 fields: `ID`, `categoryId`, `skillCostID`, the name (3-19), the
//!   description (20-36), `spellIcon` (37), the alternate verb (38-54) and `canLink`.
//! - `SkillLineAbility.dbc`, 14 fields: every row of a spell, resolved per race and class as the
//!   reference's ability lookup (`0x812410`) does; `forward_spellid` is the first non-zero across
//!   the spell's rows, as in vmangos's `SpellMgr::GetSpellBookSuccessorSpellId`.
//! - `SkillRaceClassInfo.dbc`, `SkillRaceClassInfofmt = "diiiiiix"`: the row admitting the player's
//!   race and class, which the reference resolves; here the first such row. With flag `0x80`, or
//!   with no such row, a spell's tab is General.
//! - `SkillLineCategory.dbc`, 19 fields read off the raw file: the skills-pane headers in
//!   `displayOrder`. `Not Displayed` (12) is an ordinary header; the reference hides
//!   `GENERIC (DND)` by `SkillRaceClassInfo.flags & 0x2`, not by category.

use std::collections::HashMap;

use anyhow::{Context, Result};
use benilla_dbc::{FieldType, Schema, SchemaField};

use crate::dbc::{parse, str_at, u32_at};
use crate::Chain;

const SKILL_LINE: &str = "DBFilesClient\\SkillLine.dbc";
const SKILL_LINE_ABILITY: &str = "DBFilesClient\\SkillLineAbility.dbc";
const SKILL_RACE_CLASS_INFO: &str = "DBFilesClient\\SkillRaceClassInfo.dbc";
const SKILL_COSTS_DATA: &str = "DBFilesClient\\SkillCostsData.dbc";
const SKILL_TIERS: &str = "DBFilesClient\\SkillTiers.dbc";

const SKILL_LINE_FIELDS: usize = 56;
const COL_SL_NAME_ENUS: usize = 3;
const COL_SL_DESC_ENUS: usize = 20;
const COL_SL_SPELL_ICON: usize = 37;
const COL_SL_ALT_VERB_ENUS: usize = 38;
const COL_SL_CAN_LINK: usize = 55;

const SKILL_LINE_ABILITY_FIELDS: usize = 14;
const COL_SLA_SKILL_ID: usize = 1;
const COL_SLA_SPELL_ID: usize = 2;
const COL_SLA_RACE_MASK: usize = 3;
const COL_SLA_CLASS_MASK: usize = 4;
const COL_SLA_EXCLUDE_RACE: usize = 5;
const COL_SLA_EXCLUDE_CLASS: usize = 6;
const COL_SLA_REQ_SKILL_VALUE: usize = 7;
const COL_SLA_FORWARD_SPELL: usize = 8;
const COL_SLA_ACQUIRE_METHOD: usize = 9;
const COL_SLA_TRIVIAL_HIGH: usize = 10;
const COL_SLA_TRIVIAL_LOW: usize = 11;

/// Cap on a rank-chain walk; the shipped data is acyclic, so only a bad DBC hits it.
const MAX_RANK_CHAIN: usize = 16;

const SKILL_LINE_CATEGORY: &str = "DBFilesClient\\SkillLineCategory.dbc";
/// `ID`, the name over sixteen locales and a mask, then `displayOrder`.
const SKILL_LINE_CATEGORY_FIELDS: usize = 19;
const COL_SLC_NAME_ENUS: usize = 1;
const COL_SLC_ORDER: usize = 18;

const SKILL_RACE_CLASS_INFO_FIELDS: usize = 8;
const COL_SRCI_SKILL_ID: usize = 1;
const COL_SRCI_RACE_MASK: usize = 2;
const COL_SRCI_CLASS_MASK: usize = 3;
const COL_SRCI_FLAGS: usize = 4;
const COL_SRCI_MIN_LEVEL: usize = 5;
const COL_SRCI_TIER: usize = 6;
const COL_SRCI_COST_INDEX: usize = 7;
const SKILL_COSTS_FIELDS: usize = 5;
const SKILL_TIERS_FIELDS: usize = 33;
/// `SkillTiers.dbc`'s `Cost[16]`; the `Value[16]` after it is unread.
const SKILL_TIER_COSTS: usize = 16;

/// Flag `0x80` (cmangos `SKILL_FLAG_DISPLAY_SORTED`), which the tab classifier reads as the low
/// byte's sign: the line's spells go to the General tab.
const SKILL_FLAG_DISPLAY_SORTED: u32 = 0x80;

/// Flag `0x20` (vmangos `SKILL_FLAG_UNLEARNABLE`), the unlearn button's gate: the server drops and
/// flags a `CMSG_UNLEARN_SKILL` for a line without it (`SkillHandler.cpp`).
const SKILL_FLAG_UNLEARNABLE: u32 = 0x20;

/// Flag `0x1`: the Skills tab lists the line even at rank 0; unnamed in mangos.
const SKILL_FLAG_ALWAYS_DISPLAY: u32 = 0x1;

/// Flag `0x2`: the Skills tab drops the line; it also silences skill-ups, hence mangos's name,
/// `SKILL_FLAG_NO_SKILLUP_MESSAGE`.
const SKILL_FLAG_HIDDEN: u32 = 0x2;

/// Flag `0x4`: an untrained line shows from the row's `reqLevel`; unnamed in mangos.
const SKILL_FLAG_TRAINABLE_AT_LEVEL: u32 = 0x4;

/// Flag `0x400` (vmangos `SKILL_FLAG_MONO_VALUE`): `GetSkillLineInfo` returns `skillMaxRank` 1
/// whatever the descriptor says, so `SkillFrame.lua` draws a proficiency bar.
const SKILL_FLAG_MONO_VALUE: u32 = 0x400;

/// A skill line's display: the spellbook tab's name and icon, and its skills-pane category.
#[derive(Clone, Debug, PartialEq)]
pub struct SkillLineInfo {
    pub name: String,
    /// `categoryId`, column 1: the skills-pane group ([`SkillLineCatalog::category`]).
    pub category_id: u32,
    /// The tab icon's extensionless path (`Interface\Icons\…`), from `spellIcon`, column 37.
    pub icon: Option<String>,
    /// enUS `description_lang`, column 20: `GetSkillLineInfo`'s 13th return.
    pub description: String,
    /// enUS `alternateVerb_lang`, column 38: the crafting book's verb for a recipe that makes no
    /// item ("Enchant"), possibly empty.
    pub alternate_verb: String,
    /// `canLink`, column 55: the crafting book offers a `|Htrade:` link.
    pub can_link: bool,
    /// `skillCostsID`, column 2: the `SkillCostsData.dbc` run its rank costs read.
    pub costs_id: u32,
}

/// One row of a linkable line's `SkillLineAbility.dbc` run, a bit of its `|Htrade:` link.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkAbility {
    pub spell_id: u32,
    /// `racemask`, column 3; 0 admits every race.
    pub race_mask: u32,
    /// `classmask`, column 4; 0 admits every class.
    pub class_mask: u32,
    /// `trivialSkillLineRankLow`, column 11 (`0x5dd96b`).
    pub trivial_low: u32,
    /// `trivialSkillLineRankHigh`, column 10 (`0x5dd968`).
    pub trivial_high: u32,
}

impl LinkAbility {
    /// The race and class match (`0x810320`) with no exclusions: a zero mask admits all.
    pub fn admits(&self, race: u8, class: u8) -> bool {
        let bit = |n: u8| 1u32.wrapping_shl(u32::from(n).wrapping_sub(1));
        (self.race_mask == 0 || self.race_mask & bit(race) != 0)
            && (self.class_mask == 0 || self.class_mask & bit(class) != 0)
    }
}

/// One `SkillRaceClassInfo.dbc` row: the race and class masks, and its [`SkillRaceClass`].
#[derive(Clone, Copy, Debug)]
struct SrciRow {
    race_mask: u32,
    class_mask: u32,
    row: SkillRaceClass,
}

/// The `SkillRaceClassInfo.dbc` fields the reference's Skills tab reads for a line, race and class
/// (`GetSkillLineInfo`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkillRaceClass {
    /// `flags`, column 4.
    pub flags: u32,
    /// `reqLevel`, column 5: the level an untrained `0x4` line starts showing at.
    pub min_level: u32,
    /// `skillCostID`, column 7: `GetSkillLineInfo`'s 12th return is this plus one.
    pub cost_index: u32,
    /// `SkillTierID`, column 6: the `SkillTiers.dbc` row a tier costs read.
    pub tier_id: u32,
}

impl SkillRaceClass {
    /// Whether the Skills tab drops the line: this keeps `Dual Wield`, the racials, the riding
    /// lines and `GENERIC (DND)` off the pane though the server sends them like any other.
    pub fn hidden(self) -> bool {
        self.flags & SKILL_FLAG_HIDDEN != 0
    }

    /// Whether the line is single-rank ([`SKILL_FLAG_MONO_VALUE`]).
    pub fn mono(self) -> bool {
        self.flags & SKILL_FLAG_MONO_VALUE != 0
    }

    /// Whether a rank change prints no skill-up line: the reference's watcher skips it when the
    /// flags carry `0x402`, tested on the row resolves, never on a `SkillLine.dbc` field.
    pub fn skill_up_silent(self) -> bool {
        self.flags & (SKILL_FLAG_MONO_VALUE | SKILL_FLAG_HIDDEN) != 0
    }

    /// Whether the line can be unlearned; the reference also requires a nonzero skill step, which
    /// the descriptor carries.
    pub fn unlearnable(self) -> bool {
        self.flags & SKILL_FLAG_UNLEARNABLE != 0
    }

    /// Whether a rank-0 line gets a row at `player_level`; a trained line never asks.
    pub fn displays_untrained(self, player_level: u32) -> bool {
        self.flags & SKILL_FLAG_ALWAYS_DISPLAY != 0
            || (self.flags & SKILL_FLAG_TRAINABLE_AT_LEVEL != 0 && player_level >= self.min_level)
    }
}

/// A spell's `SkillLineAbility.dbc` row: its line, required rank, and the trivial ranks the
/// crafting book's difficulty colours band on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlaInfo {
    /// `skillId`, column 1.
    pub skill_id: u32,
    /// `req_skill_value`, column 7: the line rank the ability needs.
    pub req_skill_value: u32,
    /// `forward_spellid`, column 8: the next rank, or 0. Only the abilities the server supersedes
    /// carry it (vmangos `Player::AddSpell`); caster ranks carry 0 and all stay castable.
    pub forward_spell_id: u32,
    /// `min_value`, column 11: yellow from here, orange below.
    pub trivial_low: u32,
    /// `max_value`, column 10: gray from here, green from the low/high midpoint; 0 on non-recipes.
    pub trivial_high: u32,
}

/// One `SkillLineAbility.dbc` row of a spell, with the masks its lookup admits it by.
#[derive(Clone, Copy, Debug)]
struct SlaRow {
    info: SlaInfo,
    race_mask: u32,
    class_mask: u32,
    /// `ExcludeRace`/`ExcludeClass`, columns 5-6: the mask names who is refused.
    exclude_race: bool,
    exclude_class: bool,
}

impl SlaRow {
    fn any(info: SlaInfo) -> Self {
        Self {
            info,
            race_mask: 0,
            class_mask: 0,
            exclude_race: false,
            exclude_class: false,
        }
    }

    /// The race and class match (`0x810320`): an exclude flag inverts its mask, a zero mask
    /// admits all.
    fn admits(&self, race: u8, class: u8) -> bool {
        let bit = |n: u8| 1u32.wrapping_shl(u32::from(n).wrapping_sub(1));
        let race_mask = if self.exclude_race {
            !self.race_mask
        } else {
            self.race_mask
        };
        let class_mask = if self.exclude_class {
            !self.class_mask
        } else {
            self.class_mask
        };
        (race_mask == 0 || race_mask & bit(race) != 0)
            && (class_mask == 0 || class_mask & bit(class) != 0)
    }
}

/// The skill tables joined: a spell's line, a line's display, and the per-race/class routing.
pub struct SkillLineCatalog {
    lines: HashMap<u32, SkillLineInfo>,
    /// Every row of a spell, in file order.
    abilities: HashMap<u32, Vec<SlaRow>>,
    /// `SkillLineCategory.dbc`: id to (enUS name, displayOrder).
    categories: HashMap<u32, (String, u32)>,
    /// Skill line id to its `SkillRaceClassInfo` rows; empty if the DBC failed to load.
    race_class: HashMap<u32, Vec<SrciRow>>,
    /// `SkillCostsData.dbc`: a `skillCostsID` to one row of three costs per rank, in file order.
    rank_costs: HashMap<u32, Vec<[u32; 3]>>,
    /// `SkillTiers.dbc`: a tier id to its sixteen step costs.
    tiers: HashMap<u32, [u32; SKILL_TIER_COSTS]>,
    /// `forward_spellid` inverted, next rank to previous; injective on the 5875 data.
    rank_prev: HashMap<u32, u32>,
    /// Each linkable line's first contiguous run of rows in file order (`0x812030`).
    link_runs: HashMap<u32, Vec<LinkAbility>>,
    /// Each line's spells of the rows with no `forward_spellid` and acquire method 2, in file
    /// order (`0x620dd6`-`0x620de0`).
    auto_abilities: HashMap<u32, Vec<u32>>,
}

impl SkillLineCatalog {
    /// The spells of `line` the unit tooltip's ability list draws on (`0x620d30`-`0x620e3e`).
    pub fn auto_abilities(&self, line: u32) -> &[u32] {
        self.auto_abilities.get(&line).map_or(&[], Vec::as_slice)
    }

    /// A catalog of line displays only, for tests and fixtures.
    pub fn from_lines(lines: impl IntoIterator<Item = (u32, SkillLineInfo)>) -> Self {
        Self {
            lines: lines.into_iter().collect(),
            ..Self::from_spell_lines([])
        }
    }

    /// A catalog of spell-to-line pairs only, for tests and fixtures.
    pub fn from_spell_lines(pairs: impl IntoIterator<Item = (u32, u32)>) -> Self {
        Self {
            abilities: pairs
                .into_iter()
                .map(|(spell, line)| {
                    (
                        spell,
                        vec![SlaRow::any(SlaInfo {
                            skill_id: line,
                            req_skill_value: 0,
                            forward_spell_id: 0,
                            trivial_low: 0,
                            trivial_high: 0,
                        })],
                    )
                })
                .collect(),
            lines: HashMap::new(),
            categories: HashMap::new(),
            race_class: HashMap::new(),
            rank_costs: HashMap::new(),
            tiers: HashMap::new(),
            rank_prev: HashMap::new(),
            link_runs: HashMap::new(),
            auto_abilities: HashMap::new(),
        }
    }

    /// The skill line of a spell for a 1-based `race` and `class`, through [`Self::ability`].
    pub fn spell_to_line(&self, spell_id: u32, race: u8, class: u8) -> Option<u32> {
        self.ability(spell_id, race, class).map(|a| a.skill_id)
    }

    /// A spell's `SkillLineAbility` row for a 1-based `race` and `class`: the last row in file
    /// order whose line has a `SkillRaceClassInfo` row admitting the pair and whose own masks admit
    /// it, the bucket head the ability lookup (`0x812410`) returns, since each admitted row
    /// links at the head (`0x811cc0`). Before the descriptor (race or class 0), the first row.
    pub fn ability(&self, spell_id: u32, race: u8, class: u8) -> Option<&SlaInfo> {
        let rows = self.abilities.get(&spell_id)?;
        if !(1..=32).contains(&race) || !(1..=32).contains(&class) {
            return rows.first().map(|r| &r.info);
        }
        rows.iter()
            .rev()
            .find(|r| {
                r.admits(race, class)
                    && (self.race_class.is_empty()
                        || self.srci_row(r.info.skill_id, race, class).is_some())
            })
            .map(|r| &r.info)
    }

    /// The next rank of `spell_id`, as vmangos's `SpellMgr::GetSpellBookSuccessorSpellId`.
    pub fn rank_successor(&self, spell_id: u32) -> Option<u32> {
        self.abilities
            .get(&spell_id)
            .and_then(|rows| forward_of(rows))
    }

    /// The first rank of `spell_id`'s chain, `spell_id` itself when it has none.
    fn chain_head(&self, spell_id: u32) -> u32 {
        let mut head = spell_id;
        for _ in 0..MAX_RANK_CHAIN {
            match self.rank_prev.get(&head) {
                Some(&prev) if prev != head => head = prev,
                _ => break,
            }
        }
        head
    }

    /// The next rank the higher-rank walk reads: the admitted row's `forward_spellid` (`0x71a670`) while positive (`0x726179`).
    fn next_rank(&self, spell_id: u32, race: u8, class: u8) -> Option<u32> {
        self.ability(spell_id, race, class)
            .map(|a| a.forward_spell_id)
            .filter(|&id| id as i32 > 0)
    }

    /// Every chained spell's next rank for a 1-based `race` and `class`, the table the UI's item tests walk.
    pub fn next_ranks(&self, race: u8, class: u8) -> HashMap<u32, u32> {
        self.abilities
            .iter()
            .filter(|(_, rows)| forward_of(rows).is_some())
            .filter_map(|(&id, _)| Some((id, self.next_rank(id, race, class)?)))
            .collect()
    }

    /// Whether a higher rank of `spell_id` is known (`0x726160`), ORed with plain known-ness by its callers.
    pub fn higher_rank_known(
        &self,
        spell_id: u32,
        race: u8,
        class: u8,
        known: &std::collections::BTreeSet<u32>,
    ) -> bool {
        self.higher_rank_known_by(spell_id, race, class, |s| known.contains(&s))
    }

    /// [`Self::higher_rank_known`] asking `known` of each later rank (`0x726180`).
    pub fn higher_rank_known_by(
        &self,
        spell_id: u32,
        race: u8,
        class: u8,
        known: impl Fn(u32) -> bool,
    ) -> bool {
        let mut cur = spell_id;
        for _ in 0..MAX_RANK_CHAIN {
            let Some(next) = self.next_rank(cur, race, class) else {
                return false;
            };
            if known(next) {
                return true;
            }
            cur = next;
        }
        false
    }

    /// A pet's ability row for `spell_id` (`0x71a670`): over the family's two skill lines in order
    /// (`0x71a6b0`), the first row in file order naming that line and the spell (`0x810410`).
    pub fn pet_ability(&self, spell_id: u32, lines: [u32; 2]) -> Option<&SlaInfo> {
        let rows = self.abilities.get(&spell_id)?;
        lines
            .iter()
            .find_map(|&line| rows.iter().find(|r| r.info.skill_id == line))
            .map(|r| &r.info)
    }

    /// Whether the pet knows a higher rank of `spell_id` (`0x726160` on the pet): each positive
    /// `forward_spellid` of [`Self::pet_ability`]'s row in turn, asked of `known` (`0x726180`).
    pub fn pet_higher_rank_known(
        &self,
        spell_id: u32,
        lines: [u32; 2],
        known: impl Fn(u32) -> bool,
    ) -> bool {
        let mut cur = spell_id;
        for _ in 0..MAX_RANK_CHAIN {
            let Some(next) = self
                .pet_ability(cur, lines)
                .map(|a| a.forward_spell_id)
                .filter(|&id| id as i32 > 0)
            else {
                return false;
            };
            if known(next) {
                return true;
            }
            cur = next;
        }
        false
    }

    /// A catalog of ability rows only, for tests.
    pub fn from_abilities(abilities: impl IntoIterator<Item = (u32, SlaInfo)>) -> Self {
        let abilities: HashMap<u32, Vec<SlaRow>> = abilities
            .into_iter()
            .map(|(id, a)| (id, vec![SlaRow::any(a)]))
            .collect();
        let rank_prev = rank_links(&abilities);
        Self {
            abilities,
            lines: HashMap::new(),
            categories: HashMap::new(),
            race_class: HashMap::new(),
            rank_costs: HashMap::new(),
            tiers: HashMap::new(),
            rank_prev,
            link_runs: HashMap::new(),
            auto_abilities: HashMap::new(),
        }
    }

    /// The same catalog with these line displays filed, for tests.
    pub fn with_lines(mut self, lines: impl IntoIterator<Item = (u32, SkillLineInfo)>) -> Self {
        self.lines.extend(lines);
        self
    }

    /// The same catalog with `line_id`'s link run filed, for tests.
    pub fn with_link_run(mut self, line_id: u32, run: Vec<LinkAbility>) -> Self {
        self.link_runs.insert(line_id, run);
        self
    }

    /// One line with its link flag and run, for tests.
    pub fn from_link_run_for_tests(line_id: u32, can_link: bool, run: Vec<LinkAbility>) -> Self {
        let mut s = Self::from_abilities([]);
        s.lines.insert(
            line_id,
            SkillLineInfo {
                name: String::new(),
                category_id: 0,
                icon: None,
                description: String::new(),
                alternate_verb: String::new(),
                can_link,
                costs_id: 0,
            },
        );
        s.link_runs.insert(line_id, run);
        s
    }

    /// A linkable line's rows in link-bit order (`0x8104a0`).
    pub fn link_run(&self, line_id: u32) -> Option<&[LinkAbility]> {
        self.link_runs.get(&line_id).map(Vec::as_slice)
    }

    /// The highest known rank of `spell_id`'s chain, the rank an action-bar slot must hold. It
    /// walks from the chain's head, so a downgrade resolves too; the server keeps one rank of a
    /// chain active (vmangos `Player::AddSpell`).
    pub fn highest_known_rank(
        &self,
        spell_id: u32,
        known: &std::collections::BTreeSet<u32>,
    ) -> Option<u32> {
        let mut cur = self.chain_head(spell_id);
        let mut best = known.contains(&cur).then_some(cur);
        for _ in 0..MAX_RANK_CHAIN {
            let Some(next) = self.rank_successor(cur) else {
                break;
            };
            cur = next;
            if known.contains(&cur) {
                best = Some(cur);
            }
        }
        best
    }

    /// The spellbook tab for a spell and a 1-based `race`/`class`: its skill line, or 0 for
    /// General. An unknown race or class, or no routing data, keeps the raw line.
    pub fn spell_tab(&self, spell_id: u32, race: u8, class: u8) -> u32 {
        let Some(line) = self.spell_to_line(spell_id, race, class) else {
            return 0; // no skill line → General
        };
        if self.race_class.is_empty() || !(1..=32).contains(&race) || !(1..=32).contains(&class) {
            return line;
        }
        match self.srci_row(line, race, class) {
            Some(r) if r.row.flags & SKILL_FLAG_DISPLAY_SORTED == 0 => line,
            _ => 0,
        }
    }

    /// The first row of `line_id` admitting `race`/`class`; a zero mask admits all.
    fn srci_row(&self, line_id: u32, race: u8, class: u8) -> Option<&SrciRow> {
        if !(1..=32).contains(&race) || !(1..=32).contains(&class) {
            return None;
        }
        let race_bit = 1u32 << (race - 1);
        let class_bit = 1u32 << (class - 1);
        self.race_class.get(&line_id).and_then(|rows| {
            rows.iter().find(|r| {
                (r.race_mask == 0 || r.race_mask & race_bit != 0)
                    && (r.class_mask == 0 || r.class_mask & class_bit != 0)
            })
        })
    }

    /// Whether `race`/`class` can unlearn `line_id`, the server's own gate (`SkillHandler.cpp`);
    /// false when unresolved, as the server flags a refused unlearn.
    pub fn abandonable(&self, line_id: u32, race: u8, class: u8) -> bool {
        self.race_class(line_id, race, class)
            .is_some_and(SkillRaceClass::unlearnable)
    }

    /// The row the reference resolves for `line_id`, `race` and `class`; with none, its list build
    /// drops the line, and so must the pane.
    /// The rank costs of `line_id` for `cost_index`, the first for rank 1 (`0x810f50`); empty for
    /// a line with none.
    pub fn rank_costs(&self, line_id: u32, cost_index: u32) -> std::sync::Arc<[u32]> {
        let column = cost_index as usize;
        self.lines
            .get(&line_id)
            .and_then(|l| self.rank_costs.get(&l.costs_id))
            .map(|rows| {
                rows.iter()
                    .map(|c| c.get(column).copied().unwrap_or(0))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The cost of tier step `step` (`0x810460`), 0 with no such tier or past the sixteen.
    pub fn tier_cost(&self, tier_id: u32, step: u32) -> u32 {
        self.tiers
            .get(&tier_id)
            .and_then(|t| t.get(step as usize))
            .copied()
            .unwrap_or(0)
    }

    pub fn race_class(&self, line_id: u32, race: u8, class: u8) -> Option<SkillRaceClass> {
        self.srci_row(line_id, race, class).map(|r| r.row)
    }

    /// Whether `line_id` is single-rank for `race`/`class`; unresolved keeps the server's numbers.
    pub fn mono_value(&self, line_id: u32, race: u8, class: u8) -> bool {
        self.race_class(line_id, race, class)
            .is_some_and(SkillRaceClass::mono)
    }

    /// Whether a rank change in `line_id` prints a skill-up line for `race`/`class`; with no
    /// admitting row the reference stays silent too.
    pub fn announces_skill_ups(&self, line_id: u32, race: u8, class: u8) -> bool {
        self.race_class(line_id, race, class)
            .is_some_and(|rc| !rc.skill_up_silent())
    }

    /// A skill line's display, by id.
    pub fn line(&self, line_id: u32) -> Option<&SkillLineInfo> {
        self.lines.get(&line_id)
    }

    /// A `SkillLineCategory.dbc` row's `(name, displayOrder)`, a skills-pane header.
    pub fn category(&self, category_id: u32) -> Option<(&str, u32)> {
        self.categories
            .get(&category_id)
            .map(|(n, o)| (n.as_str(), *o))
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// A spell's next rank: the first non-zero `forward_spellid` across its rows.
fn forward_of(rows: &[SlaRow]) -> Option<u32> {
    rows.iter()
        .map(|r| r.info.forward_spell_id)
        .find(|&id| id != 0)
}

/// `forward_spellid` inverted, next rank to previous.
fn rank_links(abilities: &HashMap<u32, Vec<SlaRow>>) -> HashMap<u32, u32> {
    abilities
        .iter()
        .filter_map(|(&spell, rows)| Some((forward_of(rows)?, spell)))
        .collect()
}

/// Every `SkillLine.dbc` row's enUS display name by id, for the readers that only name a skill.
pub(crate) fn load_skill_names(chain: &mut Chain) -> HashMap<u32, String> {
    let Ok(bytes) = chain.read_file(SKILL_LINE) else {
        return HashMap::new();
    };
    let Ok(rs) = parse(&bytes, skill_line_schema(), "SkillLine") else {
        return HashMap::new();
    };
    rs.records()
        .iter()
        .filter_map(|r| Some((u32_at(r, 0)?, str_at(&rs, r, COL_SL_NAME_ENUS)?)))
        .collect()
}

pub(crate) fn skill_line_schema() -> Schema {
    let mut s = Schema::new("SkillLine");
    for i in 0..SKILL_LINE_FIELDS {
        if i == COL_SL_NAME_ENUS {
            s.add_field(SchemaField::new("NameEnUs", FieldType::String));
        } else if i == COL_SL_DESC_ENUS {
            s.add_field(SchemaField::new("DescEnUs", FieldType::String));
        } else if i == COL_SL_ALT_VERB_ENUS {
            s.add_field(SchemaField::new("AltVerbEnUs", FieldType::String));
        } else {
            s.add_field(SchemaField::new(format!("F{i}"), FieldType::UInt32));
        }
    }
    s
}

pub(crate) fn skill_line_ability_schema() -> Schema {
    let mut s = Schema::new("SkillLineAbility");
    for i in 0..SKILL_LINE_ABILITY_FIELDS {
        s.add_field(SchemaField::new(format!("F{i}"), FieldType::UInt32));
    }
    s
}

pub(crate) fn skill_line_category_schema() -> Schema {
    let mut s = Schema::new("SkillLineCategory");
    for i in 0..SKILL_LINE_CATEGORY_FIELDS {
        let ty = if i == COL_SLC_NAME_ENUS {
            FieldType::String
        } else {
            FieldType::UInt32
        };
        s.add_field(SchemaField::new(format!("F{i}"), ty));
    }
    s
}

/// `SkillLineCategory.dbc`; an unreadable file gives an empty map and the pane one flat group.
fn load_categories(chain: &mut Chain) -> HashMap<u32, (String, u32)> {
    let mut map = HashMap::new();
    let Ok(bytes) = chain.read_file(SKILL_LINE_CATEGORY) else {
        return map;
    };
    let Ok(set) = parse(
        &bytes,
        skill_line_category_schema(),
        "SkillLineCategory.dbc",
    ) else {
        return map;
    };
    for r in set.records() {
        let Some(id) = u32_at(r, 0) else { continue };
        if let Some(name) = str_at(&set, r, COL_SLC_NAME_ENUS) {
            map.insert(id, (name, u32_at(r, COL_SLC_ORDER).unwrap_or(0)));
        }
    }
    map
}

pub(crate) fn skill_costs_data_schema() -> Schema {
    let mut s = Schema::new("SkillCostsData");
    for i in 0..SKILL_COSTS_FIELDS {
        s.add_field(SchemaField::new(format!("F{i}"), FieldType::UInt32));
    }
    s
}

pub(crate) fn skill_tiers_schema() -> Schema {
    let mut s = Schema::new("SkillTiers");
    for i in 0..SKILL_TIERS_FIELDS {
        s.add_field(SchemaField::new(format!("F{i}"), FieldType::UInt32));
    }
    s
}

/// `SkillCostsData.dbc` by `skillCostsID`, in file order; an unreadable file gives an empty map.
fn load_rank_costs(chain: &mut Chain) -> HashMap<u32, Vec<[u32; 3]>> {
    let mut map: HashMap<u32, Vec<[u32; 3]>> = HashMap::new();
    let Ok(bytes) = chain.read_file(SKILL_COSTS_DATA) else {
        return map;
    };
    let Ok(set) = parse(&bytes, skill_costs_data_schema(), "SkillCostsData.dbc") else {
        return map;
    };
    for r in set.records() {
        if let Some(id) = u32_at(r, 1) {
            let cost = |i: usize| u32_at(r, 2 + i).unwrap_or(0);
            map.entry(id).or_default().push([cost(0), cost(1), cost(2)]);
        }
    }
    map
}

/// `SkillTiers.dbc` by id; an unreadable file gives an empty map.
fn load_tiers(chain: &mut Chain) -> HashMap<u32, [u32; SKILL_TIER_COSTS]> {
    let mut map = HashMap::new();
    let Ok(bytes) = chain.read_file(SKILL_TIERS) else {
        return map;
    };
    let Ok(set) = parse(&bytes, skill_tiers_schema(), "SkillTiers.dbc") else {
        return map;
    };
    for r in set.records() {
        if let Some(id) = u32_at(r, 0) {
            map.insert(id, std::array::from_fn(|i| u32_at(r, 1 + i).unwrap_or(0)));
        }
    }
    map
}

pub(crate) fn skill_race_class_info_schema() -> Schema {
    let mut s = Schema::new("SkillRaceClassInfo");
    for i in 0..SKILL_RACE_CLASS_INFO_FIELDS {
        s.add_field(SchemaField::new(format!("F{i}"), FieldType::UInt32));
    }
    s
}

/// `SkillRaceClassInfo.dbc` rows by skill line; an unreadable file gives an empty map.
fn load_race_class_info(chain: &mut Chain) -> HashMap<u32, Vec<SrciRow>> {
    let mut map: HashMap<u32, Vec<SrciRow>> = HashMap::new();
    let bytes = match chain.read_file(SKILL_RACE_CLASS_INFO) {
        Ok(b) => b,
        Err(_) => return map,
    };
    let set = match parse(
        &bytes,
        skill_race_class_info_schema(),
        "SkillRaceClassInfo.dbc",
    ) {
        Ok(s) => s,
        Err(_) => return map,
    };
    for r in set.records() {
        let Some(skill) = u32_at(r, COL_SRCI_SKILL_ID) else {
            continue;
        };
        map.entry(skill).or_default().push(SrciRow {
            race_mask: u32_at(r, COL_SRCI_RACE_MASK).unwrap_or(0),
            class_mask: u32_at(r, COL_SRCI_CLASS_MASK).unwrap_or(0),
            row: SkillRaceClass {
                flags: u32_at(r, COL_SRCI_FLAGS).unwrap_or(0),
                min_level: u32_at(r, COL_SRCI_MIN_LEVEL).unwrap_or(0),
                cost_index: u32_at(r, COL_SRCI_COST_INDEX).unwrap_or(0),
                tier_id: u32_at(r, COL_SRCI_TIER).unwrap_or(0),
            },
        });
    }
    map
}

/// Load the joined skill-line catalog off the patch chain.
pub fn load_skill_line_catalog(chain: &mut Chain) -> Result<SkillLineCatalog> {
    let icons = crate::dbc::load_spell_icon_map(chain)?;

    let sl_bytes = chain
        .read_file(SKILL_LINE)
        .context("reading SkillLine.dbc")?;
    let sl_set = parse(&sl_bytes, skill_line_schema(), "SkillLine.dbc")?;
    let mut lines: HashMap<u32, SkillLineInfo> = HashMap::new();
    for r in sl_set.records() {
        let Some(id) = u32_at(r, 0) else { continue };
        let name = str_at(&sl_set, r, COL_SL_NAME_ENUS).unwrap_or_default();
        let icon = u32_at(r, COL_SL_SPELL_ICON)
            .filter(|&i| i != 0)
            .and_then(|i| icons.get(&i).cloned());
        let category_id = u32_at(r, 1).unwrap_or(0);
        let description = str_at(&sl_set, r, COL_SL_DESC_ENUS).unwrap_or_default();
        let alternate_verb = str_at(&sl_set, r, COL_SL_ALT_VERB_ENUS).unwrap_or_default();
        let can_link = u32_at(r, COL_SL_CAN_LINK).unwrap_or(0) != 0;
        lines.insert(
            id,
            SkillLineInfo {
                name,
                category_id,
                icon,
                description,
                alternate_verb,
                can_link,
                costs_id: u32_at(r, 2).unwrap_or(0),
            },
        );
    }

    let sla_bytes = chain
        .read_file(SKILL_LINE_ABILITY)
        .context("reading SkillLineAbility.dbc")?;
    let sla_set = parse(
        &sla_bytes,
        skill_line_ability_schema(),
        "SkillLineAbility.dbc",
    )?;
    let mut abilities: HashMap<u32, Vec<SlaRow>> = HashMap::new();
    let mut link_runs: HashMap<u32, Vec<LinkAbility>> = HashMap::new();
    let mut auto_abilities: HashMap<u32, Vec<u32>> = HashMap::new();
    // The open run's line; a non-linkable row ends it without starting one (`0x812030`).
    let mut run: Option<u32> = None;
    let mut last_linkable: Option<u32> = None;
    for r in sla_set.records() {
        if let (Some(skill_id), Some(spell_id)) =
            (u32_at(r, COL_SLA_SKILL_ID), u32_at(r, COL_SLA_SPELL_ID))
        {
            let trivial_low = u32_at(r, COL_SLA_TRIVIAL_LOW).unwrap_or(0);
            let trivial_high = u32_at(r, COL_SLA_TRIVIAL_HIGH).unwrap_or(0);
            let row = LinkAbility {
                spell_id,
                race_mask: u32_at(r, COL_SLA_RACE_MASK).unwrap_or(0),
                class_mask: u32_at(r, COL_SLA_CLASS_MASK).unwrap_or(0),
                trivial_low,
                trivial_high,
            };
            if last_linkable == Some(skill_id) {
                if let Some(line) = run {
                    link_runs.entry(line).or_default().push(row);
                }
            } else if lines.get(&skill_id).is_some_and(|l| l.can_link) {
                last_linkable = Some(skill_id);
                // Only the line's first run is ever looked up.
                run = (!link_runs.contains_key(&skill_id)).then_some(skill_id);
                if run.is_some() {
                    link_runs.insert(skill_id, vec![row]);
                }
            } else {
                run = None;
            }
            if u32_at(r, COL_SLA_FORWARD_SPELL) == Some(0)
                && u32_at(r, COL_SLA_ACQUIRE_METHOD) == Some(2)
            {
                auto_abilities.entry(skill_id).or_default().push(spell_id);
            }
            let rows = abilities.entry(spell_id).or_default();
            rows.push(SlaRow {
                info: SlaInfo {
                    skill_id,
                    req_skill_value: u32_at(r, COL_SLA_REQ_SKILL_VALUE).unwrap_or(0),
                    forward_spell_id: u32_at(r, COL_SLA_FORWARD_SPELL).unwrap_or(0),
                    trivial_low: u32_at(r, COL_SLA_TRIVIAL_LOW).unwrap_or(0),
                    trivial_high: u32_at(r, COL_SLA_TRIVIAL_HIGH).unwrap_or(0),
                },
                race_mask: row.race_mask,
                class_mask: row.class_mask,
                exclude_race: u32_at(r, COL_SLA_EXCLUDE_RACE).unwrap_or(0) != 0,
                exclude_class: u32_at(r, COL_SLA_EXCLUDE_CLASS).unwrap_or(0) != 0,
            });
        }
    }
    let rank_prev = rank_links(&abilities);

    let race_class = load_race_class_info(chain);
    let categories = load_categories(chain);
    let rank_costs = load_rank_costs(chain);
    let tiers = load_tiers(chain);

    Ok(SkillLineCatalog {
        lines,
        abilities,
        categories,
        race_class,
        rank_costs,
        tiers,
        rank_prev,
        link_runs,
        auto_abilities,
    })
}

#[cfg(test)]
mod tests;
