//! The player's cooldowns, the client's spell history list (handlers `0x806dd0`).
//!
//! - A record holds three timers: the spell's recovery, its category's recovery and the GCD
//!   (`startRecoveryCategory`, `startRecoveryTime`); `on_hold` parks the first two until
//!   `SMSG_COOLDOWN_EVENT` (`SPELL_ATTR_COOLDOWN_ON_EVENT`: Stealth, Feign Death).
//! - The GCD starts at cast send, and again at the go of a unit we control (the pet's list); the
//!   spell's recovery is computed from `Spell.dbc` when our own
//!   `SMSG_SPELL_GO` arrives. vmangos sends no cooldown packet for a plain cast;
//!   `SMSG_SPELL_COOLDOWN` is its override path.
//! - A failed cast clears the GCD armed at send and, unless the reason is 0x3c, removes a
//!   cooldown-on-event spell's parked record.
//!
//! Every mutation the reference flushes bumps [`Cooldowns::generation`], the edge of the flush
//! makes (`ACTIONBAR_UPDATE_COOLDOWN`, `SPELL_UPDATE_COOLDOWN`); a natural expiry does not, since
//! the stock `Cooldown.lua` frame hides itself at the end.

use std::time::{Duration, Instant};

use bevy::prelude::*;

use super::{SpellModifiers, OP_GCD};
use benilla_formats::SpellDisplay;
use benilla_protocol::messages::ItemUseSpell;

/// `SMSG_SPELL_COOLDOWN` flag bit 0: each entry also starts its spell's GCD (`0x806f8c`).
pub(crate) const WIRE_INCLUDE_GCD: u8 = 0x1;
/// `SMSG_SPELL_COOLDOWN` flag bit 1: no entry parks for `SMSG_COOLDOWN_EVENT` (`0x806ee8`).
pub(crate) const WIRE_IGNORE_ON_EVENT: u8 = 0x2;
/// `SMSG_SPELL_GO` `castFlags` bit: the go arms no GCD in the pet's list (`0x80fd31`).
const CAST_FLAG_NO_GCD: u32 = 0x4_0000;

/// The list a server-sent cooldown lands in, which picks the category adjustment's legs
/// (`0x7fef60`, its third argument).
#[derive(Clone, Copy)]
pub(crate) enum CooldownList {
    /// Ours, with `UNIT_FIELD_RANGEDATTACKTIME`, added for a ranged spell alone.
    Player {
        ranged_attack_time_ms: u32,
    },
    Pet,
}

impl CooldownList {
    /// The spell's `(recovery, category recovery)` for this list.
    fn cooldowns(self, spell: &SpellDisplay, mods: &SpellModifiers) -> (u32, u32) {
        match self {
            CooldownList::Player {
                ranged_attack_time_ms,
            } => mods.spell_cooldowns(
                spell,
                if spell.ranged_speed_cooldown() {
                    ranged_attack_time_ms
                } else {
                    0
                },
            ),
            CooldownList::Pet => mods.pet_cooldowns(spell),
        }
    }
}

/// The wire's remainders `(recovery, category)` as back-dated full timers (`0x805b10`): see
/// [`Cooldowns::seed_initial`].
fn seeded_timers(
    spell: &SpellDisplay,
    use_spell: Option<&ItemUseSpell>,
    mods: &SpellModifiers,
    list: CooldownList,
    (spell_left, category_left): (i32, i32),
    now: Instant,
) -> (Timer, Timer) {
    let recovery = if spell_left > 0 {
        let base = use_spell
            .map(|u| u.cooldown_ms)
            .filter(|&ms| ms >= 0)
            .unwrap_or(spell.recovery_ms as i32);
        let full = mods.apply(spell, super::mods::OP_COOLDOWN, base.max(spell_left));
        back_dated(full, spell_left, now)
    } else {
        Timer::none(now)
    };
    let category_recovery = if category_left > 0 {
        let full = use_spell
            .map(|u| u.category_cooldown_ms)
            .filter(|&ms| ms >= 0)
            .unwrap_or_else(|| list.cooldowns(spell, mods).1 as i32);
        back_dated(full.max(category_left), category_left, now)
    } else {
        Timer::none(now)
    };
    (recovery, category_recovery)
}

/// A `full` ms timer with `left` ms to run: started `full - left` ago, or later when op 11 cut
/// `full` below `left` (`0x805c1a`).
fn back_dated(full: i32, left: i32, now: Instant) -> Timer {
    let full = full.max(0);
    let ago = i64::from(full) - i64::from(left);
    let by = Duration::from_millis(ago.unsigned_abs());
    let start = if ago >= 0 {
        now.checked_sub(by)
    } else {
        now.checked_add(by)
    };
    match start {
        Some(start) => Timer {
            start,
            duration: Duration::from_millis(full as u64),
        },
        // A start before the process clock: the same remainder, from a shorter duration.
        None => Timer {
            start: now,
            duration: Duration::from_millis(left.max(0) as u64),
        },
    }
}

/// Whether the caster's cast speed scales the GCD: category 133 at 1500 ms on a spell that is
/// neither melee nor ranged and has neither `Attributes` bit 0x2 nor 0x10.
fn standard_gcd(spell: &SpellDisplay) -> bool {
    spell.start_recovery_category == 133
        && spell.start_recovery_ms == 1500
        && !matches!(spell.dmg_class, 2 | 3)
        && spell.attributes & 0x12 == 0
}

/// `gcd_ms` by `UNIT_MOD_CAST_SPEED`, as `0x805e00` and `0x80fd90` round it.
#[allow(clippy::cast_possible_truncation)] // a GCD-sized product fits i32
fn speed_scaled(gcd_ms: i32, cast_speed: f32) -> i32 {
    // The product is stored as an `f32`, then `x − 0.5` rounds to nearest even.
    let scaled = (f64::from(gcd_ms) * f64::from(cast_speed)) as f32;
    (f64::from(scaled) - 0.5).round_ties_even() as i32
}

/// `ms` held to 1000..=1500.
fn held_gcd(ms: i32) -> i32 {
    if (ms.wrapping_sub(1000) as u32) <= 500 {
        ms
    } else if ms < 1000 {
        1000
    } else {
        1500
    }
}

/// The send's GCD after op 21: a [`standard_gcd`] is scaled and held (`0x805dd3`-`0x805e3e`); any
/// other is `gcd_ms` as it stands.
fn hasted_gcd(spell: &SpellDisplay, gcd_ms: i32, cast_speed: f32) -> i32 {
    if !standard_gcd(spell) {
        return gcd_ms;
    }
    held_gcd(speed_scaled(gcd_ms, cast_speed))
}

/// The `(category, ms)` GCD a go puts in the pet's list (`0x80fd31`-`0x80fe10`). Unlike the
/// send's, the cast speed scales before op 21, and every GCD is held to 1000..=1500 ms.
fn go_gcd(
    spell: &SpellDisplay,
    cast_flags: u32,
    mods: &SpellModifiers,
    cast_speed: f32,
) -> (u32, u32) {
    if cast_flags & CAST_FLAG_NO_GCD != 0
        || (spell.start_recovery_category == 0 && spell.start_recovery_ms == 0)
    {
        return (0, 0);
    }
    let mut ms = spell.start_recovery_ms as i32;
    if standard_gcd(spell) {
        ms = speed_scaled(ms, cast_speed);
    }
    let ms = held_gcd(mods.apply(spell, OP_GCD, ms));
    (spell.start_recovery_category, ms as u32)
}

/// One timer; a zero duration is untracked.
#[derive(Clone, Copy, Debug)]
struct Timer {
    start: Instant,
    duration: Duration,
}

impl Timer {
    fn none(now: Instant) -> Self {
        Self {
            start: now,
            duration: Duration::ZERO,
        }
    }

    fn remaining(&self, now: Instant) -> Duration {
        (self.start + self.duration).saturating_duration_since(now)
    }
}

/// One spell history node.
#[derive(Clone, Debug)]
struct Record {
    spell_id: u32,
    /// The cast item's entry, 0 for a spell: records match on the spell and item pair.
    item_id: u32,
    recovery: Timer,
    category: u32,
    /// The category's `SpellCategory` row has flags bit 0x2, so it matches every query; wand
    /// Shoot's 351 is the only one.
    category_wildcard: bool,
    category_recovery: Timer,
    /// The recovery timers hold their durations but have not started.
    on_hold: bool,
    gcd_category: u32,
    gcd: Timer,
    /// When the record was inserted, the stamp the recent-cast test reads.
    time: Instant,
}

/// One action's cooldown read (`GetActionCooldown`): the winning timer's start, duration and
/// remainder, and `enabled == false` for an on-hold record, which `CooldownFrame_SetTimer` hides.
/// The start is what the cooldown query returns, so two arms never alias.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CooldownInfo {
    /// For an on-hold record, when it was inserted.
    pub start: Instant,
    pub remaining_ms: u32,
    pub duration_ms: u32,
    pub enabled: bool,
}

impl CooldownInfo {
    /// `(start_ms on the GetTime clock, duration_ms, enabled)`, or `None` when cold. `anchor` and
    /// `ui_now` must be the frame's one clock pair ([`crate::ui_host::script::UiClock`]), so one
    /// arm derives the same start every frame; a fresh `Instant::now()` here would jitter it.
    /// The start is capped at this frame's `GetTime()` ms: 12340 stamps and reads one live clock
    /// (`0x6081f0`), and a later start wraps the widget's unsigned `now − start` (`0x5ec91b`).
    pub(crate) fn ui_triple(&self, anchor: Instant, ui_now: f64) -> Option<(i64, u32, bool)> {
        (self.remaining_ms > 0).then(|| {
            // A timer armed after the anchor sample reads as `GetTime()` until the next frame's.
            let start = ui_now - anchor.saturating_duration_since(self.start).as_secs_f64();
            #[allow(clippy::cast_possible_truncation)] // session-clock ms fit i64
            (
                // Floored: the widget truncates `GetTime()` (`0x86ae20`).
                ((start * 1000.0).round() as i64).min((ui_now * 1000.0).floor() as i64),
                self.duration_ms,
                self.enabled,
            )
        })
    }
}

/// One cooldown list, the client's spell history: the player's is this resource, the pet's is
/// [`crate::windows::pet::PetBar::cooldowns`], which the pet bar, the pet book and the pet's
/// `SMSG_SPELL_GO` leg read and write. Each site that writes a list signals it
/// ([`crate::windows::action::signals`]).
#[derive(Resource, Default, Clone)]
pub(crate) struct Cooldowns {
    records: Vec<Record>,
    /// Bumped on every mutation the reference flushes, the flush's edge. Only counts up, across
    /// [`Self::clear_silent`] too, so a watcher reads a reset as no mutation.
    pub(crate) generation: u64,
    /// When the next spell go collects both lists (`0xd3f608`), `None` before the first.
    next_collect: Option<Instant>,
}

/// What the rune leg of [`Cooldowns::with_rune_leg`] reads: the rune table and costs, the
/// spell catalog for each record's rune cost, and the cost modifiers.
pub(crate) struct RuneLeg<'a> {
    pub(crate) runes: super::usable::RuneCheck<'a>,
    pub(crate) catalog: &'a benilla_formats::SpellCatalog,
    pub(crate) mods: &'a SpellModifiers,
}

/// The spacing of the history collection a spell go runs (`0x80fe5a`, 120 000 ms).
const COLLECT_EVERY: Duration = Duration::from_secs(120);

impl Cooldowns {
    fn bump(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// How many records the list holds, elapsed ones included.
    #[cfg(test)]
    pub(crate) fn record_count(&self) -> usize {
        self.records.len()
    }

    /// The cooldown add: always appends, never matching by id, so one spell holds separate nodes
    /// for its cast-send GCD and its SPELL_GO recovery. Replacing by id would let the GO insert
    /// wipe the running GCD. Elapsed records stay until [`Self::collect`]; whether the insert
    /// stored anything is returned.
    fn add(
        &mut self,
        now: Instant,
        spell_id: u32,
        item_id: u32,
        recovery: Timer,
        category: u32,
        category_wildcard: bool,
        category_recovery: Timer,
        on_hold: bool,
        gcd_category: u32,
        gcd: Timer,
    ) -> bool {
        // The client's early-out when nothing is tracked.
        if recovery.duration.is_zero()
            && category_recovery.duration.is_zero()
            && !on_hold
            && gcd.duration.is_zero()
        {
            return false;
        }
        self.records.push(Record {
            spell_id,
            item_id,
            recovery,
            category,
            category_wildcard,
            category_recovery,
            on_hold,
            gcd_category,
            gcd,
            time: now,
        });
        self.bump();
        true
    }

    /// The recent-cast test (`0x807d40`): a record of the spell and item inserted under 1500 ms
    /// ago.
    pub(crate) fn recently_cast(&self, spell_id: u32, item_id: u32, now: Instant) -> bool {
        self.records.iter().any(|r| {
            r.spell_id == spell_id
                && r.item_id == item_id
                && now.saturating_duration_since(r.time) < Duration::from_millis(1500)
        })
    }

    /// The history sweep (`0x802b00`): drop every record not on hold whose own and category
    /// recoveries have run out. The GCD is not read, so a record holding only a running GCD goes
    /// too.
    pub(crate) fn collect(&mut self, now: Instant) {
        self.records.retain(|r| {
            r.on_hold
                || !r.recovery.remaining(now).is_zero()
                || !r.category_recovery.remaining(now).is_zero()
        });
    }

    /// Whether a spell go collects the history now: the first one does, then one every 120 s
    /// (`0x80fe50`-`0x80fe60`). The player's list keeps the clock for both lists.
    pub(crate) fn collect_due(&mut self, now: Instant) -> bool {
        if self.next_collect.is_some_and(|next| now < next) {
            return false;
        }
        self.next_collect = Some(now + COLLECT_EVERY);
        true
    }

    /// A spell's own cooldown from `Spell.dbc` (the cooldown start), without a GCD.
    ///
    /// `ranged_attack_time_ms` is `UNIT_FIELD_RANGEDATTACKTIME` when
    /// [`SpellDisplay::ranged_speed_cooldown`], else 0, added to the category timer: the Throw and
    /// wand Shoot sweep. Category 0 (Auto Shot) never surfaces it. `mods` gives the player's pair
    /// ([`SpellModifiers::spell_cooldowns`]); `None` inserts the DBC values.
    pub(crate) fn start_spell(
        &mut self,
        spell_id: u32,
        spell: &SpellDisplay,
        ranged_attack_time_ms: u32,
        now: Instant,
        mods: Option<&SpellModifiers>,
    ) {
        let times = mods.map_or_else(
            || {
                (
                    spell.recovery_ms,
                    spell
                        .category_recovery_ms
                        .saturating_add(ranged_attack_time_ms),
                )
            },
            |mods| mods.spell_cooldowns(spell, ranged_attack_time_ms),
        );
        self.insert_spell(spell_id, spell, times, (0, 0), now);
    }

    /// The go's insert into the pet's list: [`SpellModifiers::pet_cooldowns`] and, in the same
    /// record, [`go_gcd`] (`0x80fcda`-`0x80fe36`). Answers the GCD's ms, 0 for none.
    pub(crate) fn start_pet_spell(
        &mut self,
        spell_id: u32,
        spell: &SpellDisplay,
        cast_flags: u32,
        cast_speed: f32,
        now: Instant,
        mods: &SpellModifiers,
    ) -> u32 {
        let gcd = go_gcd(spell, cast_flags, mods, cast_speed);
        self.insert_spell(spell_id, spell, mods.pet_cooldowns(spell), gcd, now);
        gcd.1
    }

    fn insert_spell(
        &mut self,
        spell_id: u32,
        spell: &SpellDisplay,
        (recovery_ms, category_ms): (u32, u32),
        (gcd_category, gcd_ms): (u32, u32),
        now: Instant,
    ) {
        let stored = self.add(
            now,
            spell_id,
            0,
            Timer {
                start: now,
                duration: Duration::from_millis(u64::from(recovery_ms)),
            },
            spell.category,
            spell.category_wildcard,
            Timer {
                start: now,
                duration: Duration::from_millis(u64::from(category_ms)),
            },
            spell.cooldown_on_event(),
            gcd_category,
            Timer {
                start: now,
                duration: Duration::from_millis(u64::from(gcd_ms)),
            },
        );
        // The go's flush follows the insert whatever it stored (`0x80fa30`, `0x80fe3b`).
        if !stored {
            self.bump();
        }
    }

    /// An item use's cooldown (the cooldown start): the item's values, a negative one falling back
    /// to the spell's `Spell.dbc` value.
    pub(crate) fn start_item(
        &mut self,
        item_entry: u32,
        use_spell: &ItemUseSpell,
        spell: Option<&SpellDisplay>,
        now: Instant,
    ) {
        let recovery_ms = if use_spell.cooldown_ms >= 0 {
            use_spell.cooldown_ms as u32
        } else {
            spell.map_or(0, |s| s.recovery_ms)
        };
        let category_ms = if use_spell.category_cooldown_ms >= 0 {
            use_spell.category_cooldown_ms as u32
        } else {
            spell.map_or(0, |s| s.category_recovery_ms)
        };
        let stored = self.add(
            now,
            use_spell.spell_id,
            item_entry,
            Timer {
                start: now,
                duration: Duration::from_millis(u64::from(recovery_ms)),
            },
            use_spell.category,
            // Resolved through the spell only when the categories agree; no item carries 351.
            spell.is_some_and(|s| s.category == use_spell.category && s.category_wildcard),
            Timer {
                start: now,
                duration: Duration::from_millis(u64::from(category_ms)),
            },
            spell.is_some_and(|s| s.cooldown_on_event()),
            0,
            Timer::none(now),
        );
        // The go's flush follows the insert whatever it stored (`0x80fc32`).
        if !stored {
            self.bump();
        }
    }

    /// Arm the GCD at cast send (the GCD start) for any cast or item use, and at a pet-bar spell
    /// press (into the pet's list), unless `startRecoveryCategory` and `startRecoveryTime` are both
    /// 0, then with op 21 applied and nothing armed for a zero result. A negative one arms nothing
    /// either, where the reference inserts a record no reader shows. `on_hold` is Attributes
    /// bit 25. `cast_speed` is the caster's `UNIT_MOD_CAST_SPEED`, which scales the standard GCD.
    /// Answers whether it armed: an on-hold start runs the usable update only then (`0x805e42`).
    pub(crate) fn start_gcd(
        &mut self,
        spell_id: u32,
        spell: &SpellDisplay,
        now: Instant,
        mods: &SpellModifiers,
        cast_speed: f32,
    ) -> bool {
        if spell.start_recovery_category == 0 && spell.start_recovery_ms == 0 {
            return false;
        }
        // The GCD start: op 21 before the zero-duration exit.
        let duration_ms = hasted_gcd(
            spell,
            mods.apply(spell, OP_GCD, spell.start_recovery_ms as i32),
            cast_speed,
        );
        if duration_ms <= 0 {
            return false;
        }
        if benilla_assets::trace::enabled() {
            benilla_assets::trace::line(
                "cd",
                &format!(
                    "arm-gcd spell={spell_id} gcdcat={} dur={}ms (cast-send)",
                    spell.start_recovery_category, duration_ms
                ),
            );
        }
        self.add(
            now,
            spell_id,
            0,
            Timer::none(now),
            0,
            false,
            Timer::none(now),
            spell.cooldown_on_event(),
            spell.start_recovery_category,
            Timer {
                start: now,
                duration: Duration::from_millis(duration_ms as u64),
            },
        );
        true
    }

    /// Clear the GCD of a spell's records on a failed cast and, when one matched, collect the history and answer true for the spellbook's flush (`0x804748`-`0x80476d`).
    pub(crate) fn clear_gcd(&mut self, spell_id: u32, now: Instant) -> bool {
        let mut touched = false;
        for r in &mut self.records {
            // Any record of the spell matches, its start cooldown armed or not (`0x804748`, `0x804756`).
            if r.spell_id == spell_id {
                r.gcd_category = 0;
                r.gcd = Timer::none(now);
                touched = true;
            }
        }
        if touched {
            if benilla_assets::trace::enabled() {
                benilla_assets::trace::line(
                    "cd",
                    &format!("clear-gcd spell={spell_id} (cast-fail)"),
                );
            }
            self.collect(now);
            self.bump();
        }
        touched
    }

    /// Whether any record names `spell_id`, which [`Self::clear_gcd`] would clear.
    pub(crate) fn has_spell(&self, spell_id: u32) -> bool {
        self.records.iter().any(|r| r.spell_id == spell_id)
    }

    /// `SMSG_COOLDOWN_EVENT` (force 0): an on-hold record's timers start now.
    pub(crate) fn cooldown_event(&mut self, spell_id: u32, now: Instant) {
        let mut touched = false;
        for r in &mut self.records {
            if r.spell_id == spell_id && r.on_hold {
                r.recovery.start = now;
                r.category_recovery.start = now;
                r.on_hold = false;
                touched = true;
            }
        }
        if touched {
            self.bump();
        }
    }

    /// `SMSG_CLEAR_COOLDOWN` and the cast-fail revert (force 1).
    pub(crate) fn clear_spell(&mut self, spell_id: u32) {
        let before = self.records.len();
        self.records.retain(|r| r.spell_id != spell_id);
        if self.records.len() != before {
            self.bump();
        }
    }

    /// `SMSG_MODIFY_COOLDOWN` (`0x802a10`): every record of the spell has its recovery and category
    /// starts moved by `delay_ms`, negative sooner; the GCD stays. Its wrapper (`0x802bf0`) flushes
    /// whether or not a record matched.
    pub(crate) fn delay(&mut self, spell_id: u32, delay_ms: i32) {
        let by = Duration::from_millis(u64::from(delay_ms.unsigned_abs()));
        let shift = |t: &mut Timer| {
            if delay_ms >= 0 {
                t.start += by;
            } else if let Some(start) = t.start.checked_sub(by) {
                t.start = start;
            } else {
                // A start before the process clock: the same remainder, from a shorter duration.
                t.duration = t.duration.saturating_sub(by);
            }
        };
        for r in self.records.iter_mut().filter(|r| r.spell_id == spell_id) {
            shift(&mut r.recovery);
            shift(&mut r.category_recovery);
        }
        self.bump();
    }

    /// `SMSG_COOLDOWN_CHEAT`.
    pub(crate) fn wipe(&mut self) {
        if !self.records.is_empty() {
            self.records.clear();
            self.bump();
        }
    }

    /// Empty the list with no flush: `SMSG_PET_SPELLS` clears the pet's list before it seeds it
    /// again, or for a teardown leaves it empty, and the packet calls no. The counters keep their
    /// place, so a watcher never reads the reset as a mutation.
    pub(crate) fn clear_silent(&mut self) {
        self.records.clear();
    }

    /// Session end ([`crate::net::session::disconnected`]): `SMSG_INITIAL_SPELLS` re-sends every
    /// running cooldown at world entry and [`Self::seed_initial`] appends, so a surviving record
    /// would outlive the fresh one.
    pub(crate) fn clear_session(&mut self) {
        self.wipe();
    }

    /// One `SMSG_SPELL_COOLDOWN` entry (`0x806dd0`): a nonzero duration is the recovery with no
    /// category timer; zero means the spell's own `Spell.dbc` pair, adjusted as `list`'s cast
    /// would be. No `Spell.dbc` row skips the entry. An on-event spell parks unless the packet's
    /// [`WIRE_IGNORE_ON_EVENT`] is set; a running one carries its op-21 GCD only under
    /// [`WIRE_INCLUDE_GCD`].
    pub(crate) fn apply_wire_cooldown(
        &mut self,
        spell_id: u32,
        cooldown_ms: u32,
        flags: u8,
        spell: Option<&SpellDisplay>,
        mods: &SpellModifiers,
        list: CooldownList,
        now: Instant,
    ) {
        let Some(spell) = spell else {
            return;
        };
        let on_hold = flags & WIRE_IGNORE_ON_EVENT == 0 && spell.cooldown_on_event();
        let (recovery_ms, category_ms) = if cooldown_ms != 0 {
            (cooldown_ms, 0)
        } else {
            list.cooldowns(spell, mods)
        };
        let (gcd_category, gcd_ms) = if flags & WIRE_INCLUDE_GCD != 0 && !on_hold {
            (
                spell.start_recovery_category,
                mods.apply(spell, OP_GCD, spell.start_recovery_ms as i32)
                    .max(0) as u32,
            )
        } else {
            (0, 0)
        };
        self.add(
            now,
            spell_id,
            0,
            Timer {
                start: now,
                duration: Duration::from_millis(u64::from(recovery_ms)),
            },
            spell.category,
            spell.category_wildcard,
            Timer {
                start: now,
                duration: Duration::from_millis(u64::from(category_ms)),
            },
            on_hold,
            gcd_category,
            Timer {
                start: now,
                duration: Duration::from_millis(u64::from(gcd_ms)),
            },
        );
    }

    /// A bare recovery of `recovery_ms` starting now, with no category and no GCD: one ranged
    /// spell's record from `SMSG_RESET_RANGED_COMBAT_TIMER` (`0x80734f`). Zero stores nothing.
    pub(crate) fn start_recovery(&mut self, spell_id: u32, recovery_ms: u32, now: Instant) {
        self.add(
            now,
            spell_id,
            0,
            Timer {
                start: now,
                duration: Duration::from_millis(u64::from(recovery_ms)),
            },
            0,
            false,
            Timer::none(now),
            false,
            0,
            Timer::none(now),
        );
    }

    /// `SMSG_ITEM_COOLDOWN`: the client's hardcoded 30 s on the item's on-use spell.
    pub(crate) fn apply_wire_item_cooldown(
        &mut self,
        item_entry: u32,
        spell_id: u32,
        now: Instant,
    ) {
        self.add(
            now,
            spell_id,
            item_entry,
            Timer {
                start: now,
                duration: Duration::from_millis(30_000),
            },
            0,
            false,
            Timer::none(now),
            false,
            0,
            Timer::none(now),
        );
    }

    /// One `SMSG_INITIAL_SPELLS` cooldown (`0x805b10`): the wire carries each timer's remainder,
    /// and the record holds the full recovery started that much ago. Bit 31 of the category time
    /// is the on-hold flag (`0x6df16d`). No `Spell.dbc` row stores nothing.
    ///
    /// - Recovery: the item's per-spell cooldown when `use_spell` names the spell, else the
    ///   spell's, raised to the remainder, then op 11 (`0x805bbe`-`0x805c1a`).
    /// - Category: the item's category cooldown, else the spell's after the category adjustment
    ///   (`0x7fef60`), raised to the remainder (`0x805c2a`-`0x805c67`).
    pub(crate) fn seed_initial(
        &mut self,
        cd: &benilla_protocol::messages::SpellCooldown,
        spell: Option<&SpellDisplay>,
        use_spell: Option<&ItemUseSpell>,
        mods: &SpellModifiers,
        ranged_attack_time_ms: u32,
        now: Instant,
    ) {
        let Some(spell) = spell else {
            return;
        };
        let use_spell = use_spell.filter(|u| u.spell_id == cd.spell_id);
        let on_hold = cd.category_cd_ms & 0x8000_0000 != 0;
        let category_left = (cd.category_cd_ms & 0x7FFF_FFFF) as i32;
        let (recovery, category_recovery) = seeded_timers(
            spell,
            use_spell,
            mods,
            CooldownList::Player {
                ranged_attack_time_ms,
            },
            (cd.spell_cd_ms as i32, category_left),
            now,
        );
        let category = u32::from(cd.category);
        self.add(
            now,
            cd.spell_id,
            u32::from(cd.item_id),
            recovery,
            category,
            spell.category == category && spell.category_wildcard,
            category_recovery,
            on_hold,
            0,
            Timer::none(now),
        );
    }

    /// One `SMSG_PET_SPELLS` cooldown, seeded as [`Self::seed_initial`]'s are (`0x5d6d40` calls
    /// `0x805b10`) with the pet's adjustment. The category duration's [`PET_COOLDOWN_PERMANENT`]
    /// flag is stripped, or it would read as a 24-day sweep. No `Spell.dbc` row stores nothing.
    ///
    /// The handler seeds through the cooldown start, which calls no flush, so the insert leaves
    /// [`Self::generation`] where it was.
    pub(crate) fn seed_pet(
        &mut self,
        cd: &benilla_protocol::messages::PetSpellCooldown,
        spell: Option<&SpellDisplay>,
        mods: &SpellModifiers,
        now: Instant,
    ) {
        use benilla_protocol::messages::PET_COOLDOWN_PERMANENT;
        let Some(spell) = spell else {
            return;
        };
        let category_left = (cd.category_cd_ms & !PET_COOLDOWN_PERMANENT) as i32;
        let (recovery, category_recovery) = seeded_timers(
            spell,
            None,
            mods,
            CooldownList::Pet,
            (cd.spell_cd_ms as i32, category_left),
            now,
        );
        let category = u32::from(cd.category);
        let generation = self.generation;
        self.add(
            now,
            cd.spell_id,
            0,
            recovery,
            category,
            spell.category == category && spell.category_wildcard,
            category_recovery,
            false,
            0,
            Timer::none(now),
        );
        self.generation = generation;
    }

    /// The cooldown read's rune leg (`0x807c37`-`0x807cfe`) on the timers' triple at `now_ms`: a
    /// rune spell that lacks runes, with a record of itself or of a spell sharing a rune kind in
    /// the history, reads the ten seconds before its runes' ready time (`0x807cf3`) once that is
    /// the latest end. The enable flag is the timers'.
    pub(crate) fn with_rune_leg(
        &self,
        spell_id: u32,
        spell: &SpellDisplay,
        triple: Option<(i64, u32, bool)>,
        leg: &RuneLeg,
        now_ms: i64,
    ) -> Option<(i64, u32, bool)> {
        let Some(cost) = leg.runes.costs.get(spell.rune_cost_id) else {
            return triple;
        };
        let shares = |r: &Record| {
            r.spell_id == spell_id
                || leg
                    .catalog
                    .get(r.spell_id)
                    .filter(|o| o.rune_cost_id != 0)
                    .and_then(|o| leg.runes.costs.get(o.rune_cost_id))
                    .is_some_and(|o| {
                        (cost.blood != 0 && o.blood != 0)
                            || (cost.unholy != 0 && o.unholy != 0)
                            || (cost.frost != 0 && o.frost != 0)
                    })
        };
        if !self.records.iter().any(shares) {
            return triple;
        }
        let Some(ready) = leg.runes.rune_ready_ms(spell, leg.mods).map(i64::from) else {
            return triple;
        };
        let latest = triple.map_or(now_ms, |(start, duration, _)| {
            (start + i64::from(duration)).max(now_ms)
        });
        if ready <= now_ms || ready < latest {
            return triple;
        }
        Some((ready - 10_000, 10_000, triple.is_none_or(|t| t.2)))
    }

    /// The client's on-cooldown test, which despite its name is true only for an on-hold record; it
    /// feeds the usable check's grey-while-parked leg.
    ///
    /// Keyed on spell and item: the action bar's item gate passes the item entry, every other
    /// caller 0. `category` is the item's for an item (the reference takes it from the item's spell
    /// slot), else the spell's.
    pub(crate) fn has_on_hold_record(&self, spell_id: u32, item_entry: u32, category: u32) -> bool {
        self.records.iter().any(|r| {
            r.on_hold
                && ((r.spell_id == spell_id && r.item_id == item_entry)
                    || (category != 0
                        && r.category == category
                        && !r.category_recovery.duration.is_zero()))
        })
    }

    /// The cast validator's first check: refused while [`Self::info`] reads any remainder, so a
    /// press sharing the running GCD's category is refused whatever its own `startRecoveryTime`.
    /// The caller picks the reason: 0x28 for an item, 0x3c for a spell. Refusing locally matters:
    /// the server's NOT_READY failure would clear the running GCD.
    pub(crate) fn not_ready(
        &self,
        spell_id: u32,
        item_entry: u32,
        spell: Option<&SpellDisplay>,
        now: Instant,
    ) -> bool {
        self.info(spell_id, item_entry, spell, now).remaining_ms > 0
    }

    /// The cooldown query (`0x807980`): the longest remainder over every record's three legs.
    ///
    /// - `spell` is the queried id's `Spell.dbc` row; with none (spell 0 included) the read is
    ///   cold at once, before any record is looked at (`0x8079bf`), so neither a record of that
    ///   id nor a GCD of category 0 shows.
    /// - `Effect[0]` of ATTACK or TRADE_SKILL always reads cold.
    /// - Spell leg: id and item match; a parked record reads its full duration, disabled.
    /// - Category leg: equal category, or any query for a wildcard row; parked likewise.
    /// - GCD leg: the node's GCD category equals the query's `startRecoveryCategory` and the node's
    ///   time is nonzero; it ignores on-hold.
    pub(crate) fn info(
        &self,
        spell_id: u32,
        item_entry: u32,
        spell: Option<&SpellDisplay>,
        now: Instant,
    ) -> CooldownInfo {
        let mut best = CooldownInfo {
            start: now,
            remaining_ms: 0,
            duration_ms: 0,
            enabled: true,
        };
        let Some(spell) = spell.filter(|s| !s.cooldown_query_excluded()) else {
            return best;
        };
        let category = spell.category;
        let start_recovery_category = spell.start_recovery_category;
        let mut consider = |timer: &Timer, remaining: Duration, enabled: bool| {
            let remaining_ms = remaining.as_millis().min(u128::from(u32::MAX)) as u32;
            if remaining_ms > best.remaining_ms {
                best = CooldownInfo {
                    start: timer.start,
                    remaining_ms,
                    duration_ms: timer.duration.as_millis().min(u128::from(u32::MAX)) as u32,
                    enabled,
                };
            }
        };
        for r in &self.records {
            if r.spell_id == spell_id && r.item_id == item_entry {
                if r.on_hold {
                    // Parked: full duration, disabled (enable 0 hides the sweep).
                    consider(&r.recovery, r.recovery.duration, false);
                } else {
                    consider(&r.recovery, r.recovery.remaining(now), true);
                }
            }
            if (r.category != 0 && r.category == category) || r.category_wildcard {
                if r.on_hold {
                    consider(&r.category_recovery, r.category_recovery.duration, false);
                } else {
                    consider(
                        &r.category_recovery,
                        r.category_recovery.remaining(now),
                        true,
                    );
                }
            }
            if r.gcd_category == start_recovery_category && !r.gcd.duration.is_zero() {
                consider(&r.gcd, r.gcd.remaining(now), true);
            }
        }
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spell(
        category: u32,
        recovery_ms: u32,
        category_recovery_ms: u32,
        gcd: (u32, u32),
        attributes: u32,
    ) -> SpellDisplay {
        SpellDisplay {
            category,
            recovery_ms,
            category_recovery_ms,
            start_recovery_category: gcd.0,
            start_recovery_ms: gcd.1,
            attributes,
            ..Default::default()
        }
    }

    const OURS: CooldownList = CooldownList::Player {
        ranged_attack_time_ms: 0,
    };

    /// Fireball-shaped: no own cooldown, the ordinary 133/1500 GCD.
    fn fireball() -> SpellDisplay {
        spell(0, 0, 0, (133, 1500), 0x10000)
    }

    /// Our press's GCD and then its go's are two records, and the later end is read
    /// (`0x807bc9`-`0x807be8`).
    #[test]
    fn a_pets_go_restarts_the_gcd_its_press_started() {
        let d = fireball();
        let mods = SpellModifiers::default();
        let pressed = Instant::now();
        let go = pressed + Duration::from_millis(200);
        let mut cds = Cooldowns::default();
        cds.start_gcd(133, &d, pressed, &mods, 1.0);
        cds.start_pet_spell(133, &d, 0, 1.0, go, &mods);
        assert_eq!(cds.record_count(), 2);
        let read = cds.info(133, 0, Some(&d), go);
        assert_eq!((read.start, read.remaining_ms), (go, 1500));
    }

    #[test]
    fn gcd_uses_op_21_before_arming() {
        let mut d = fireball();
        d.spell_family = 3;
        d.spell_family_flags = 1 << 5;
        let mut mods = SpellModifiers::default();
        mods.set_class_family(3);
        mods.set(false, 5, OP_GCD, -50);
        let now = Instant::now();
        let mut cds = Cooldowns::default();
        cds.start_gcd(133, &d, now, &mods, 1.0);
        // The standard GCD is held to 1000 ms past op 21; a melee one is not.
        assert_eq!(cds.info(133, 0, Some(&d), now).duration_ms, 1000);
        d.dmg_class = 2;
        let mut cds = Cooldowns::default();
        cds.start_gcd(133, &d, now, &mods, 1.0);
        assert_eq!(cds.info(133, 0, Some(&d), now).duration_ms, 750);

        d.start_recovery_ms = 0;
        mods.set(true, 5, OP_GCD, 1000);
        let mut cds = Cooldowns::default();
        cds.start_gcd(133, &d, now, &mods, 1.0);
        assert_eq!(cds.info(133, 0, Some(&d), now).duration_ms, 500);
    }

    #[test]
    fn the_standard_gcd_scales_by_cast_speed_within_one_to_one_and_a_half_seconds() {
        let gcd = |d: &SpellDisplay, speed: f32| {
            let now = Instant::now();
            let mut cds = Cooldowns::default();
            cds.start_gcd(133, d, now, &SpellModifiers::default(), speed);
            cds.info(133, 0, Some(d), now).duration_ms
        };
        let d = fireball();
        // `x · speed − 0.5`, rounded to nearest even: 1200 − 0.5 ties down to 1200.
        assert_eq!(gcd(&d, 0.8), 1200);
        assert_eq!(gcd(&d, 1.0 / 1.3), 1153);
        assert_eq!(gcd(&d, 0.5), 1000, "held at one second");
        assert_eq!(gcd(&d, 1.2), 1500, "a slowed cast never lengthens it");
        // Melee, ranged, `Attributes` 0x2 or 0x10, or another pair: unscaled.
        for (class, attrs) in [(2, 0), (3, 0), (1, 0x2), (1, 0x10)] {
            let mut e = fireball();
            e.dmg_class = class;
            e.attributes |= attrs;
            assert_eq!(gcd(&e, 0.8), 1500, "class {class} attrs {attrs:#x}");
        }
        let mut cat_form = fireball();
        cat_form.start_recovery_ms = 1000;
        assert_eq!(gcd(&cat_form, 0.8), 1000);
    }

    #[test]
    fn spell_cooldown_applies_op_11_to_both_timers_after_the_ranged_pad() {
        let mut d = spell(44, 8_000, 5_000, (0, 0), 0);
        d.spell_family = 3;
        d.spell_family_flags = 1 << 5;
        let mut mods = SpellModifiers::default();
        mods.set_class_family(3);
        mods.set(true, 5, super::super::OP_COOLDOWN, -1_500);
        assert_eq!(mods.spell_cooldowns(&d, 0), (6_500, 3_500));
        assert_eq!(mods.spell_cooldowns(&d, 2_000), (6_500, 5_500));

        let now = Instant::now();
        let mut cds = Cooldowns::default();
        cds.start_spell(2136, &d, 2_000, now, Some(&mods));
        assert_eq!(cds.info(2136, 0, Some(&d), now).duration_ms, 6_500);
        let sibling = spell(44, 0, 0, (0, 0), 0);
        assert_eq!(cds.info(999, 0, Some(&sibling), now).duration_ms, 5_500);
        let mut cds = Cooldowns::default();
        cds.start_spell(2136, &d, 2_000, now, None);
        assert_eq!(cds.info(2136, 0, Some(&d), now).duration_ms, 8_000);
        assert_eq!(cds.info(999, 0, Some(&sibling), now).duration_ms, 7_000);

        // Endurance 2/2: Sprint's five-minute recovery loses 30%.
        d.recovery_ms = 300_000;
        d.category_recovery_ms = 0;
        mods.set(true, 5, super::super::OP_COOLDOWN, 0);
        mods.set(false, 5, super::super::OP_COOLDOWN, -30);
        assert_eq!(mods.spell_cooldowns(&d, 0), (210_000, 0));
    }

    /// Charge-shaped: category 44, 15 s category cooldown, NO GCD pair.
    fn charge() -> SpellDisplay {
        spell(44, 0, 15_000, (0, 0), 0)
    }

    #[test]
    fn the_gcd_spreads_to_every_spell_sharing_the_start_recovery_category() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        cds.start_gcd(133, &fireball(), t0, &super::SpellModifiers::default(), 1.0);

        // Any spell with the same startRecoveryCategory reads the GCD; Charge has none.
        let mid = t0 + Duration::from_millis(500);
        let fb = cds.info(133, 0, Some(&fireball()), mid);
        assert_eq!(
            (fb.remaining_ms, fb.duration_ms, fb.enabled),
            (1000, 1500, true)
        );
        let frostbolt = fireball(); // same shape, different id
        let other = cds.info(116, 0, Some(&frostbolt), mid);
        assert_eq!((other.remaining_ms, other.duration_ms), (1000, 1500));
        let ch = cds.info(100, 0, Some(&charge()), mid);
        assert_eq!(ch.remaining_ms, 0, "no startRecoveryCategory — no GCD read");

        // The press gate reads the same getter; stays false with nothing parked.
        assert!(cds.not_ready(133, 0, Some(&fireball()), mid));
        assert!(!cds.has_on_hold_record(133, 0, fireball().category));
    }

    /// The SPELL_GO insert (the cooldown start, no GCD) is its own node beside the cast-send GCD.
    #[test]
    fn a_go_self_insert_never_wipes_the_running_gcd() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        // Frost-Nova-shaped: own 25 s recovery, category 35, the ordinary 133/1500 GCD pair.
        let frost_nova = spell(35, 25_000, 0, (133, 1500), 0);
        cds.start_gcd(122, &frost_nova, t0, &super::SpellModifiers::default(), 1.0); // the cast-send arm
        cds.start_spell(122, &frost_nova, 0, t0 + Duration::from_millis(100), None); // the GO insert

        let mid = t0 + Duration::from_millis(200);
        // Every GCD sibling still reads the running GCD.
        let fb = cds.info(133, 0, Some(&fireball()), mid);
        assert_eq!(
            (fb.remaining_ms, fb.duration_ms),
            (1300, 1500),
            "the GO self-insert must not eat the GCD node"
        );
        assert!(
            cds.not_ready(133, 0, Some(&fireball()), mid),
            "the local lock holds too"
        );
        // Frost Nova's own button reads the longer, its own cooldown.
        let own = cds.info(122, 0, Some(&frost_nova), mid);
        assert_eq!((own.remaining_ms, own.duration_ms), (24_900, 25_000));
    }

    #[test]
    fn a_failed_cast_clears_the_gcd_and_the_optimistic_recovery() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        let fd = spell(0, 30_000, 0, (133, 1500), 0); // Feign-Death-shaped minus on-event
        cds.start_gcd(5384, &fd, t0, &super::SpellModifiers::default(), 1.0);
        cds.start_spell(5384, &fd, 0, t0, None);
        let mid = t0 + Duration::from_millis(100);
        assert!(cds.not_ready(5384, 0, Some(&fd), mid));

        // The fail path: GCD cleared, the record removed.
        cds.clear_gcd(5384, mid);
        cds.clear_spell(5384);
        assert!(!cds.not_ready(5384, 0, Some(&fd), mid));
        assert_eq!(cds.info(5384, 0, Some(&fd), mid).remaining_ms, 0);
    }

    #[test]
    fn category_cooldowns_reach_category_siblings_but_not_others() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        cds.start_spell(100, &charge(), 0, t0, None); // Charge: category 44, 15 s

        let mid = t0 + Duration::from_secs(5);
        // Another spell in category 44 reads the shared remainder.
        let sibling = spell(44, 0, 15_000, (0, 0), 0);
        let s = cds.info(999, 0, Some(&sibling), mid);
        assert_eq!((s.remaining_ms, s.duration_ms), (10_000, 15_000));
        assert!(
            cds.not_ready(999, 0, Some(&sibling), mid),
            "category lock is a not-ready"
        );
        // An unrelated spell reads nothing.
        assert_eq!(cds.info(133, 0, Some(&fireball()), mid).remaining_ms, 0);
    }

    #[test]
    fn an_on_event_cooldown_parks_until_the_event_starts_it() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        // Feign Death: 30 s recovery, SPELL_ATTR_COOLDOWN_ON_EVENT (bit 25).
        let fd = spell(0, 30_000, 0, (0, 0), 0x0200_0000);
        cds.start_spell(5384, &fd, 0, t0, None);

        // Parked: full duration, disabled, and still not ready.
        let parked = cds.info(5384, 0, Some(&fd), t0 + Duration::from_secs(60));
        assert_eq!(
            (parked.remaining_ms, parked.enabled),
            (30_000, false),
            "an on-hold record never elapses on its own"
        );
        assert!(cds.not_ready(5384, 0, Some(&fd), t0 + Duration::from_secs(60)));
        assert!(
            cds.has_on_hold_record(5384, 0, fd.category),
            "the corrected: an on-hold record — the usable walk's grey-while-parked"
        );

        // SMSG_COOLDOWN_EVENT starts the clocks now.
        let event_at = t0 + Duration::from_secs(60);
        cds.cooldown_event(5384, event_at);
        let running = cds.info(5384, 0, Some(&fd), event_at + Duration::from_secs(10));
        assert_eq!(
            (running.remaining_ms, running.duration_ms, running.enabled),
            (20_000, 30_000, true)
        );
    }

    #[test]
    fn wire_cooldowns_take_the_server_duration_or_fall_back_to_the_dbc() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        // A school lockout: nonzero wire ms is the recovery verbatim.
        let mods = SpellModifiers::default();
        cds.apply_wire_cooldown(133, 8_000, 0, Some(&fireball()), &mods, OURS, t0);
        let locked = cds.info(133, 0, Some(&fireball()), t0 + Duration::from_secs(3));
        assert_eq!((locked.remaining_ms, locked.duration_ms), (5_000, 8_000));

        // Zero wire ms: the spell's own Spell.dbc recovery/category pair.
        let mut cds = Cooldowns::default();
        cds.apply_wire_cooldown(100, 0, 0, Some(&charge()), &mods, OURS, t0);
        let ch = cds.info(100, 0, Some(&charge()), t0 + Duration::from_secs(5));
        assert_eq!((ch.remaining_ms, ch.duration_ms), (10_000, 15_000));
    }

    /// A mage spell with a -50% op-11 modifier: 8 s recovery, 10 s category 44.
    fn modified() -> (SpellDisplay, SpellModifiers) {
        let mut d = spell(44, 8_000, 10_000, (0, 0), 0);
        d.spell_family = 3;
        d.spell_family_flags = 1 << 5;
        let mut mods = SpellModifiers::default();
        mods.set_class_family(3);
        mods.set(false, 5, super::super::OP_COOLDOWN, -50);
        (d, mods)
    }

    /// The remainder of the spell's own timer and of a category sibling's.
    fn timers(cds: &Cooldowns, d: &SpellDisplay, now: Instant) -> (u32, u32) {
        let sibling = spell(d.category, 0, 0, (0, 0), 0);
        (
            cds.info(1, 0, Some(d), now).duration_ms,
            cds.info(2, 0, Some(&sibling), now).duration_ms,
        )
    }

    #[test]
    fn a_zero_length_wire_entry_takes_op_11_on_both_times() {
        let (mut d, mods) = modified();
        // No own recovery beside a shorter category would hide it behind the longer one.
        d.recovery_ms = 24_000;
        let now = Instant::now();
        let mut cds = Cooldowns::default();
        cds.apply_wire_cooldown(1, 0, 0, Some(&d), &mods, OURS, now);
        assert_eq!(timers(&cds, &d, now), (12_000, 5_000));
    }

    #[test]
    fn a_wire_ranged_spell_adds_our_attack_time_and_not_the_pets() {
        let shot = spell(44, 0, 10_000, (0, 0), 0x2);
        let mods = SpellModifiers::default();
        let now = Instant::now();
        let ours = CooldownList::Player {
            ranged_attack_time_ms: 1_500,
        };
        let mut cds = Cooldowns::default();
        cds.apply_wire_cooldown(1, 0, 0, Some(&shot), &mods, ours, now);
        assert_eq!(timers(&cds, &shot, now).1, 11_500);
        let mut cds = Cooldowns::default();
        cds.apply_wire_cooldown(1, 0, 0, Some(&shot), &mods, CooldownList::Pet, now);
        assert_eq!(timers(&cds, &shot, now).1, 10_000);
        // A spell that is not ranged takes no pad.
        let cast = spell(44, 0, 10_000, (0, 0), 0);
        let mut cds = Cooldowns::default();
        cds.apply_wire_cooldown(1, 0, 0, Some(&cast), &mods, ours, now);
        assert_eq!(timers(&cds, &cast, now).1, 10_000);
    }

    #[test]
    fn a_wire_entry_for_an_unknown_spell_stores_nothing() {
        let now = Instant::now();
        let mut cds = Cooldowns::default();
        cds.apply_wire_cooldown(1, 8_000, 0, None, &SpellModifiers::default(), OURS, now);
        assert_eq!(cds.info(1, 0, None, now).duration_ms, 0);
    }

    /// A pet's remainders back-date a full timer through op 11 (`0x805b10`), as ours do.
    #[test]
    fn a_pet_seed_is_the_modified_full_time_started_earlier() {
        let (mut d, mods) = modified();
        d.recovery_ms = 24_000;
        let wire = benilla_protocol::messages::PetSpellCooldown {
            spell_id: 1,
            category: 44,
            spell_cd_ms: 3_000,
            category_cd_ms: 2_000,
        };
        let now = Instant::now();
        let mut cds = Cooldowns::default();
        cds.seed_pet(&wire, Some(&d), &mods, now);
        let own = cds.info(1, 0, Some(&d), now);
        assert_eq!((own.remaining_ms, own.duration_ms), (3_000, 12_000));
        let sibling = spell(44, 0, 0, (0, 0), 0);
        let shared = cds.info(2, 0, Some(&sibling), now);
        assert_eq!((shared.remaining_ms, shared.duration_ms), (2_000, 5_000));
    }

    #[test]
    fn the_wire_flags_gate_the_gcd_and_the_on_event_hold() {
        let t0 = Instant::now();
        let mid = t0 + Duration::from_millis(500);
        let mods = SpellModifiers::default();
        let gcd = |cds: &Cooldowns| cds.info(133, 0, Some(&fireball()), mid).duration_ms;

        // No flags: the recovery alone, no GCD.
        let mut cds = Cooldowns::default();
        cds.apply_wire_cooldown(116, 8_000, 0, Some(&fireball()), &mods, OURS, t0);
        assert_eq!(gcd(&cds), 0);

        // 0x1: the spell's GCD runs beside it, through op 21.
        let mut d = fireball();
        d.spell_family = 3;
        d.spell_family_flags = 1 << 5;
        let mut halved = SpellModifiers::default();
        halved.set_class_family(3);
        halved.set(false, 5, OP_GCD, -50);
        let mut cds = Cooldowns::default();
        cds.apply_wire_cooldown(116, 8_000, WIRE_INCLUDE_GCD, Some(&d), &halved, OURS, t0);
        assert_eq!(gcd(&cds), 750);

        // An on-event spell parks with no GCD; 0x2 runs it now, and 0x1 then carries the GCD.
        let fd = spell(0, 30_000, 0, (133, 1500), 1 << 25);
        let flags = WIRE_INCLUDE_GCD;
        let mut cds = Cooldowns::default();
        cds.apply_wire_cooldown(5384, 0, flags, Some(&fd), &mods, OURS, t0);
        let parked = cds.info(5384, 0, Some(&fd), mid);
        assert_eq!((parked.enabled, gcd(&cds)), (false, 0));
        let mut cds = Cooldowns::default();
        cds.apply_wire_cooldown(
            5384,
            0,
            flags | WIRE_IGNORE_ON_EVENT,
            Some(&fd),
            &mods,
            OURS,
            t0,
        );
        let running = cds.info(5384, 0, Some(&fd), mid);
        assert_eq!(
            (running.enabled, running.remaining_ms, gcd(&cds)),
            (true, 29_500, 1500)
        );
    }

    #[test]
    fn a_session_end_empties_the_list_so_the_next_logins_wire_is_the_whole_truth() {
        use benilla_protocol::messages::SpellCooldown;
        let wire = |ms| SpellCooldown {
            spell_id: 12975, // Last Stand: 10 minutes, no category
            item_id: 0,
            category: 0,
            spell_cd_ms: ms,
            category_cd_ms: 0,
        };
        let last_stand = spell(0, 600_000, 0, (0, 0), 0);
        let mods = SpellModifiers::default();
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();

        // Login one: 600 s still to run.
        cds.seed_initial(&wire(600_000), Some(&last_stand), None, &mods, 0, t0);
        assert_eq!(
            cds.info(12975, 0, Some(&last_stand), t0).duration_ms,
            600_000
        );

        // Relog six seconds later: the server now says 594 s.
        let t1 = t0 + Duration::from_secs(6);
        cds.clear_session();
        assert!(cds.records.is_empty(), "the list dies with the session");
        cds.seed_initial(&wire(594_000), Some(&last_stand), None, &mods, 0, t1);

        let read = cds.info(12975, 0, Some(&last_stand), t1);
        assert_eq!(
            (cds.records.len(), read.duration_ms, read.remaining_ms),
            (1, 600_000, 594_000),
            "one record, the second login's — a surviving first-login record would answer 600 s \
             left and go on answering it for the whole cooldown"
        );
    }

    /// `0x805b10`: the remainder becomes a full recovery started that long ago; the item's own
    /// cooldown, when its slot names the spell, replaces the spell's; a remainder above the full
    /// recovery raises it; bit 31 of the category time parks the record.
    #[test]
    fn an_initial_cooldown_is_back_dated_to_its_full_recovery_and_keeps_its_hold() {
        use benilla_protocol::messages::SpellCooldown;
        let wire = |spell_cd_ms, category, category_cd_ms| SpellCooldown {
            spell_id: 100,
            item_id: 0,
            category,
            spell_cd_ms,
            category_cd_ms,
        };
        let mods = SpellModifiers::default();
        let t0 = Instant::now() + Duration::from_secs(3600);
        let read = |cds: &Cooldowns, d: &SpellDisplay| {
            let i = cds.info(100, 0, Some(d), t0);
            (i.duration_ms, i.remaining_ms, i.enabled)
        };

        // Spell leg: 60 s of a 600 s recovery, started 540 s ago.
        let d = spell(0, 600_000, 0, (0, 0), 0);
        let mut cds = Cooldowns::default();
        cds.seed_initial(&wire(60_000, 0, 0), Some(&d), None, &mods, 0, t0);
        assert_eq!(read(&cds, &d), (600_000, 60_000, true));
        assert_eq!(
            cds.info(100, 0, Some(&d), t0).start,
            t0 - Duration::from_secs(540)
        );

        // Category leg: the spell's category recovery, back-dated the same way.
        let potion = spell(4, 0, 120_000, (0, 0), 0);
        let mut cds = Cooldowns::default();
        cds.seed_initial(&wire(0, 4, 30_000), Some(&potion), None, &mods, 0, t0);
        assert_eq!(read(&cds, &potion), (120_000, 30_000, true));

        // The item's per-spell cooldown wins over the spell's when its slot names the spell.
        let use_spell = ItemUseSpell {
            spell_id: 100,
            cooldown_ms: 300_000,
            category: 0,
            category_cooldown_ms: -1,
        };
        let mut cds = Cooldowns::default();
        cds.seed_initial(
            &wire(60_000, 0, 0),
            Some(&d),
            Some(&use_spell),
            &mods,
            0,
            t0,
        );
        assert_eq!(read(&cds, &d), (300_000, 60_000, true));

        // A remainder past the full recovery is the full recovery.
        let short = spell(0, 10_000, 0, (0, 0), 0);
        let mut cds = Cooldowns::default();
        cds.seed_initial(&wire(20_000, 0, 0), Some(&short), None, &mods, 0, t0);
        assert_eq!(read(&cds, &short), (20_000, 20_000, true));

        // The hold bit parks the record: full duration, disabled, not a 1 ms cooldown.
        let stealth = spell(0, 10_000, 0, (0, 0), 0x0200_0000);
        let mut cds = Cooldowns::default();
        cds.seed_initial(&wire(1, 0, 0x8000_0000), Some(&stealth), None, &mods, 0, t0);
        assert!(cds.has_on_hold_record(100, 0, 0));
        assert_eq!(read(&cds, &stealth), (10_000, 10_000, false));

        // No `Spell.dbc` row stores nothing.
        let mut cds = Cooldowns::default();
        cds.seed_initial(&wire(60_000, 0, 0), None, None, &mods, 0, t0);
        assert_eq!(cds.record_count(), 0);
    }

    /// `SMSG_RESET_RANGED_COMBAT_TIMER`'s record: a bare recovery, no category, no GCD.
    #[test]
    fn a_ranged_reset_starts_a_bare_recovery() {
        let shoot = spell(76, 0, 0, (133, 1500), 0x2);
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        cds.start_recovery(5019, 0, t0);
        assert_eq!(cds.record_count(), 0, "zero stores nothing");
        cds.start_recovery(5019, 2_000, t0);
        let i = cds.info(5019, 0, Some(&shoot), t0);
        assert_eq!((i.duration_ms, i.remaining_ms), (2_000, 2_000));
        let sibling = spell(76, 0, 0, (133, 1500), 0x2);
        assert_eq!(
            cds.info(5020, 0, Some(&sibling), t0).remaining_ms,
            0,
            "no category timer reaches a sibling"
        );
    }

    /// The reference matches the spell and item pair; only the item gate passes an entry.
    #[test]
    fn an_on_hold_record_is_findable_only_under_the_key_that_armed_it() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        // An on-event on-use spell, category 0 so the category leg cannot answer.
        let use_spell = ItemUseSpell {
            spell_id: 5384,
            cooldown_ms: 30_000,
            category: 0,
            category_cooldown_ms: 0,
        };
        let on_event = spell(0, 30_000, 0, (0, 0), 0x0200_0000);
        cds.start_item(1487, &use_spell, Some(&on_event), t0);

        assert!(
            cds.has_on_hold_record(5384, 1487, 0),
            "the ITEM gate's own query — the reference passes the entry as itemId"
        );
        assert!(
            !cds.has_on_hold_record(5384, 0, 0),
            "the spell-slot form must not reach an item's record: itemId is part of the match"
        );
        assert!(
            !cds.has_on_hold_record(5384, 999, 0),
            "and not another item's entry either"
        );
    }

    #[test]
    fn item_use_cooldowns_key_on_the_item_and_respect_the_wire_triple() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        // A potion: category 4 for 60 s; the use cooldown -1 falls back to the spell's (none).
        let use_spell = ItemUseSpell {
            spell_id: 439,
            cooldown_ms: -1,
            category: 4,
            category_cooldown_ms: 60_000,
        };
        let potion_spell = spell(4, 0, 60_000, (133, 1500), 0);
        cds.start_item(118, &use_spell, Some(&potion_spell), t0);

        let mid = t0 + Duration::from_secs(15);
        // Spell 439 as cast from item 118 reads the category remainder.
        let info = cds.info(439, 118, Some(&potion_spell), mid);
        assert_eq!((info.remaining_ms, info.duration_ms), (45_000, 60_000));
        // So does any other category-4 potion.
        let other = cds.info(440, 929, Some(&potion_spell), mid);
        assert_eq!(other.remaining_ms, 45_000);
    }

    /// The history sweep (`0x802b00`) keeps a running recovery and a parked record, and drops the
    /// rest, a record holding only a running GCD among them.
    #[test]
    fn a_collection_drops_all_but_running_recoveries_and_parked_records() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        let mods = super::SpellModifiers::default();
        let parked = || spell(9, 1_000, 0, (0, 0), 1 << 25);
        cds.start_spell(100, &charge(), 0, t0, None);
        cds.start_spell(300, &parked(), 0, t0, None);
        cds.start_spell(400, &spell(0, 2_000, 0, (0, 0), 0), 0, t0, None);
        let later = t0 + Duration::from_secs(5);
        cds.start_gcd(133, &fireball(), later, &mods, 1.0);
        cds.collect(later);
        let kept: Vec<u32> = cds.records.iter().map(|r| r.spell_id).collect();
        assert_eq!(
            kept,
            [100, 300],
            "the elapsed recovery and the GCD-only record go"
        );
    }

    /// The first spell go collects, then one every 120 s (`0x80fe50`).
    #[test]
    fn a_collection_falls_due_every_two_minutes() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        assert!(cds.collect_due(t0));
        assert!(!cds.collect_due(t0 + Duration::from_secs(119)));
        assert!(cds.collect_due(t0 + Duration::from_secs(120)));
        assert!(!cds.collect_due(t0 + Duration::from_secs(121)));
    }

    /// A go of a spell with no recovery stores nothing and still flushes (`0x80fa30`).
    #[test]
    fn a_go_with_nothing_to_store_still_flushes() {
        let mut cds = Cooldowns::default();
        let generation = cds.generation;
        cds.start_spell(133, &fireball(), 0, Instant::now(), None);
        assert_eq!((cds.record_count(), cds.generation), (0, generation + 1));
    }

    /// The rune leg (`0x807c37`): a rune spell short of runes, with a history record sharing a
    /// rune kind, reads the ten seconds before its runes' ready time; with runes ready, or no such
    /// record, the timers' answer stands.
    #[test]
    fn a_rune_spell_short_of_runes_reads_its_runes_ready_time() {
        use benilla_formats::{SpellCatalog, SpellRuneCost, SpellRuneCostCatalog};
        use benilla_ui::script::{RuneState, RUNE_KINDS};

        let costs = SpellRuneCostCatalog::from_rows([
            SpellRuneCost {
                id: 1,
                frost: 1,
                ..Default::default()
            },
            SpellRuneCost {
                id: 2,
                unholy: 1,
                ..Default::default()
            },
        ]);
        let rune_spell = |cost| SpellDisplay {
            power_type: super::super::usable::POWER_RUNE,
            rune_cost_id: cost,
            start_recovery_category: 133,
            start_recovery_ms: 1_500,
            ..Default::default()
        };
        const ICY_TOUCH: u32 = 45477;
        const HOWLING_BLAST: u32 = 49184;
        const PLAGUE_STRIKE: u32 = 45462;
        let catalog = SpellCatalog::from_displays(std::collections::HashMap::from([
            (ICY_TOUCH, rune_spell(1)),
            (HOWLING_BLAST, rune_spell(1)),
            (PLAGUE_STRIKE, rune_spell(2)),
        ]));
        let mods = SpellModifiers::default();
        // Both frost runes spent, at 50.0 s and 52.0 s, ten seconds a rune.
        let mut state = RuneState::default();
        let regen = [0.1; RUNE_KINDS];
        state.set_predicted(0x3f, 0x2f, None, 50_000, &regen);
        state.set_predicted(0x2f, 0x0f, None, 52_000, &regen);
        let leg = RuneLeg {
            runes: super::super::usable::RuneCheck {
                state: &state,
                costs: &costs,
                player: &benilla_protocol::ObjectFields::default(),
            },
            catalog: &catalog,
            mods: &mods,
        };
        let read = |cds: &Cooldowns, spell: u32| {
            cds.with_rune_leg(spell, catalog.get(spell).unwrap(), None, &leg, 53_000)
        };

        let mut cds = Cooldowns::default();
        assert_eq!(read(&cds, ICY_TOUCH), None, "no history record");
        cds.start_gcd(
            PLAGUE_STRIKE,
            catalog.get(PLAGUE_STRIKE).unwrap(),
            Instant::now(),
            &mods,
            1.0,
        );
        assert_eq!(
            read(&cds, ICY_TOUCH),
            None,
            "an unholy spell shares no frost"
        );
        cds.start_gcd(
            HOWLING_BLAST,
            catalog.get(HOWLING_BLAST).unwrap(),
            Instant::now(),
            &mods,
            1.0,
        );
        // The first frost rune is due at 59.999 s.
        assert_eq!(read(&cds, ICY_TOUCH), Some((49_999, 10_000, true)));
        assert_eq!(
            read(&cds, PLAGUE_STRIKE),
            None,
            "its unholy runes are ready"
        );
        // A later timer end wins over the runes.
        let long = Some((52_000, 20_000, true));
        assert_eq!(
            cds.with_rune_leg(
                ICY_TOUCH,
                catalog.get(ICY_TOUCH).unwrap(),
                long,
                &leg,
                53_000
            ),
            long
        );
    }

    /// `SMSG_MODIFY_COOLDOWN` moves the recovery's start both ways, leaves the duration, and
    /// flushes even when no record matches (`0x802a10`, `0x802bf0`).
    #[test]
    fn a_delay_moves_the_recovery_start_and_flushes() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        cds.start_spell(100, &charge(), 0, t0, None);
        let at = |cds: &Cooldowns| cds.info(100, 0, Some(&charge()), t0);
        let before = at(&cds);
        let generation = cds.generation;

        cds.delay(100, -5_000);
        let sooner = at(&cds);
        assert_eq!(sooner.duration_ms, before.duration_ms);
        assert_eq!(sooner.remaining_ms, before.remaining_ms - 5_000);
        assert!(cds.generation > generation);

        cds.delay(100, 5_000);
        assert_eq!(at(&cds).remaining_ms, before.remaining_ms);

        let generation = cds.generation;
        cds.delay(999, 1_000);
        assert!(
            cds.generation > generation,
            "an unmatched spell still flushes"
        );
    }

    /// Elapsed records stay until a collection: a GCD every 2 s for a minute leaves every record.
    #[test]
    fn elapsed_records_stay_until_a_collection() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        let mods = super::SpellModifiers::default();
        // Charge's 15 s category timer, then a 1.5 s GCD every 2 s for a minute.
        cds.start_spell(100, &charge(), 0, t0, None);
        for i in 0..30u64 {
            let now = t0 + Duration::from_secs(2 * i);
            cds.start_gcd(133, &fireball(), now, &mods, 1.0);
        }
        assert_eq!(cds.record_count(), 31);
        cds.collect(t0 + Duration::from_secs(58));
        assert_eq!(cds.record_count(), 0, "nothing but a running GCD was left");
    }

    /// An insert changes no other read: a running timer and a parked record answer as before, and
    /// the insert is the one mutation.
    #[test]
    fn an_insert_keeps_a_running_and_a_parked_record_and_changes_no_read() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        let mods = super::SpellModifiers::default();
        let brief = || spell(7, 2_000, 0, (0, 0), 0);
        // Parked: `Attributes` bit 25, its timers wait for `SMSG_COOLDOWN_EVENT`.
        let parked = || spell(9, 1_000, 0, (0, 0), 1 << 25);
        cds.start_gcd(133, &fireball(), t0, &mods, 1.0);
        cds.start_spell(100, &brief(), 0, t0, None);
        cds.start_spell(200, &charge(), 0, t0, None);
        cds.start_spell(300, &parked(), 0, t0, None);
        assert_eq!(cds.record_count(), 4);

        let now = t0 + Duration::from_secs(5);
        let asks = [
            (133, fireball()),
            (100, brief()),
            (200, charge()),
            (201, spell(44, 0, 0, (0, 0), 0)),
            (300, parked()),
            (301, spell(9, 0, 0, (0, 0), 0)),
            (999, spell(0, 0, 0, (0, 0), 0)),
        ];
        let reads = |cds: &Cooldowns| {
            asks.iter()
                .map(|(id, d)| cds.info(*id, 0, Some(d), now))
                .collect::<Vec<_>>()
        };
        let before = reads(&cds);
        assert_eq!(before[2].remaining_ms, 10_000, "Charge runs");
        assert!(!before[4].enabled, "and the parked spell reads disabled");
        let generation = cds.generation;

        // A spell of no category the others share.
        cds.start_spell(500, &spell(99, 5_000, 0, (0, 0), 0), 0, now, None);

        assert_eq!(
            reads(&cds),
            before,
            "the records that stay read as they did"
        );
        assert_eq!(
            cds.generation,
            generation + 1,
            "one mutation, the insert's own"
        );
    }

    /// A fail-clear and re-arm between two feeds must still read as a new start.
    #[test]
    fn the_ui_triple_is_stable_per_arm_and_distinct_across_arms() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        cds.start_gcd(772, &fireball(), t0, &super::SpellModifiers::default(), 1.0);

        // Two reads of one arm, frames apart, with both clocks in lockstep.
        let read1 = cds
            .info(772, 0, Some(&fireball()), t0 + Duration::from_millis(16))
            .ui_triple(t0 + Duration::from_millis(16), 10.016);
        let read2 = cds
            .info(772, 0, Some(&fireball()), t0 + Duration::from_millis(160))
            .ui_triple(t0 + Duration::from_millis(160), 10.160);
        assert_eq!(read1, Some((10_000, 1500, true)));
        assert_eq!(read1, read2, "one arm reads one start, every frame");

        // The fail clears the GCD and a re-press re-arms 200 ms later, unseen by the feed.
        cds.clear_gcd(772, t0 + Duration::from_millis(200));
        cds.start_gcd(
            772,
            &fireball(),
            t0 + Duration::from_millis(200),
            &super::SpellModifiers::default(),
            1.0,
        );
        let rearmed = cds
            .info(772, 0, Some(&fireball()), t0 + Duration::from_millis(216))
            .ui_triple(t0 + Duration::from_millis(216), 10.216);
        assert_eq!(
            rearmed,
            Some((10_200, 1500, true)),
            "a re-arm never aliases"
        );
    }

    /// A start past `GetTime()` is a finished sweep (`0x5ec91b`), so a mid-frame arm reads as the
    /// frame's `GetTime()` in whole ms, then settles on its own start.
    #[test]
    fn a_mid_frame_arm_never_reads_ahead_of_get_time() {
        let anchor0 = Instant::now();
        let mut cds = Cooldowns::default();
        // Armed 4 ms after this frame's anchor sample.
        cds.start_gcd(
            133,
            &fireball(),
            anchor0 + Duration::from_millis(4),
            &super::SpellModifiers::default(),
            1.0,
        );

        // Frame 1 converts through the pre-arm pair, frames 2 and 3 through the next ones.
        let read = |at: u64, ui_now: f64| {
            cds.info(
                133,
                0,
                Some(&fireball()),
                anchor0 + Duration::from_millis(at + 4),
            )
            .ui_triple(anchor0 + Duration::from_millis(at), ui_now)
        };
        // 10.0006 s: a rounded start would land on 10_001, past the widget's truncated 10_000.
        assert_eq!(read(0, 10.0006), Some((10_000, 1500, true)));
        let settled = read(16, 10.0166);
        assert_eq!(settled, Some((10_005, 1500, true)));
        assert_eq!(read(32, 10.0326), settled, "settled, every frame after");
    }

    /// The GCD leg ignores the pressed spell's own time: a `{133, 0}` scroll press is refused, a
    /// `{0, 0}` press is not.
    #[test]
    fn a_running_gcd_locks_presses_by_category_equality_alone() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        assert!(
            !cds.not_ready(133, 0, Some(&fireball()), t0),
            "no GCD running — nothing locks"
        );

        cds.start_gcd(772, &fireball(), t0, &super::SpellModifiers::default(), 1.0);
        let mid = t0 + Duration::from_millis(200);
        assert!(
            cds.not_ready(133, 0, Some(&fireball()), mid),
            "the spam press 200 ms later is locked — refused, never sent, the GCD lives"
        );
        // Scroll of Armor's shape.
        let scroll = spell(0, 0, 0, (133, 0), 0x10000);
        assert!(
            cds.not_ready(8091, 0, Some(&scroll), mid),
            "a zero-GCD press in the shared category is locked on the reference"
        );
        assert!(!cds.not_ready(100, 0, Some(&charge()), mid));
        assert!(!cds.not_ready(133, 0, Some(&fireball()), t0 + Duration::from_millis(1_501)));
    }

    /// The getter's exclusion.
    #[test]
    fn attack_and_tradeskill_reads_are_always_cold() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        cds.start_gcd(772, &fireball(), t0, &super::SpellModifiers::default(), 1.0);
        let mid = t0 + Duration::from_millis(200);
        let attack = SpellDisplay {
            effects: [78, 0, 0], // SPELL_EFFECT_ATTACK
            start_recovery_category: 133,
            ..Default::default()
        };
        assert_eq!(cds.info(6603, 0, Some(&attack), mid).remaining_ms, 0);
        assert!(!cds.not_ready(6603, 0, Some(&attack), mid));
    }

    /// The wildcard leg: wand Shoot's category 351 sweeps every button.
    #[test]
    fn a_wildcard_category_record_reaches_every_query() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        // Shoot: no DBC recovery; the ranged pad is the category duration.
        let shoot = SpellDisplay {
            category: 351,
            category_wildcard: true,
            attributes: 0x50012,
            ..Default::default()
        };
        cds.start_spell(5019, &shoot, 1500, t0, None);
        let mid = t0 + Duration::from_millis(500);
        // Unrelated Fireball reads the wand swing and is not ready for its duration.
        let fb = cds.info(133, 0, Some(&fireball()), mid);
        assert_eq!((fb.remaining_ms, fb.duration_ms), (1000, 1500));
        assert!(cds.not_ready(133, 0, Some(&fireball()), mid));
        assert!(!cds.not_ready(133, 0, Some(&fireball()), t0 + Duration::from_millis(1_501)));
    }

    #[test]
    fn cheat_wipe_and_clear_bump_the_generation_only_on_change() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        let g0 = cds.generation;
        cds.clear_spell(133);
        cds.wipe();
        assert_eq!(cds.generation, g0);

        cds.start_gcd(133, &fireball(), t0, &super::SpellModifiers::default(), 1.0);
        assert_ne!(cds.generation, g0);
        let g1 = cds.generation;
        cds.wipe();
        assert_ne!(cds.generation, g1);
        assert_eq!(cds.info(133, 0, Some(&fireball()), t0).remaining_ms, 0);
    }

    /// The ranged pad: Throw (category 76, no DBC recovery) sweeps the weapon speed.
    #[test]
    fn throw_sweeps_the_ranged_attack_time_via_its_category() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        let throw = spell(76, 0, 0, (0, 0), 0x410012);
        cds.start_spell(2764, &throw, 2200, t0, None);
        let mid = t0 + Duration::from_millis(1000);
        let info = cds.info(2764, 0, Some(&throw), mid);
        assert_eq!(info.duration_ms, 2200, "the sweep is the weapon speed");
        assert_eq!(info.remaining_ms, 1200);
        assert!(info.enabled, "running, not parked");
        assert!(cds.not_ready(2764, 0, Some(&throw), mid));
        assert!(
            !cds.not_ready(2764, 0, Some(&throw), t0 + Duration::from_millis(2300)),
            "free again after the weapon speed elapses"
        );
    }

    /// Auto Shot's category 0 has no `SpellCategory` row, so its padded timer never surfaces.
    #[test]
    fn auto_shot_category_zero_never_surfaces_its_pad() {
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        let auto_shot = spell(0, 0, 0, (0, 0), 0x50012);
        cds.start_spell(75, &auto_shot, 3200, t0, None);
        let mid = t0 + Duration::from_millis(100);
        assert_eq!(
            cds.info(75, 0, Some(&auto_shot), mid).remaining_ms,
            0,
            "no sweep for a category-0 record"
        );
        assert!(
            !cds.not_ready(75, 0, Some(&auto_shot), mid),
            "no local refusal either"
        );
    }

    /// `0x807980`: a query whose id has no `Spell.dbc` row (`0x4cfd20` fails, `0x8079bf`) reads
    /// cold before any record: not that id's own record (a server's), nor a running GCD of
    /// category 0, which a query with a row and `startRecoveryCategory` 0 does read
    /// (`0x807bba`-`0x807bc7`), nor a wildcard category's recovery. Spell 0, an item with no use
    /// spell, has no row either.
    #[test]
    fn a_query_with_no_spell_row_reads_cold_before_any_record() {
        const BADGE: u32 = 9_159; // one of the stock spells with `startRecoveryCategory` 0 and a GCD
        const NO_ROW: u32 = 11_202; // an item's use spell with no row
        const ITEM: u32 = 3_776;
        let badge = spell(0, 0, 0, (0, 1500), 0);
        let plain = spell(0, 0, 0, (0, 0), 0);
        let mods = SpellModifiers::default();
        let t0 = Instant::now();
        let mut cds = Cooldowns::default();
        assert!(cds.start_gcd(BADGE, &badge, t0, &mods, 1.0));
        cds.start_recovery(NO_ROW, 30_000, t0);
        cds.apply_wire_item_cooldown(ITEM, NO_ROW, t0);
        let mid = t0 + Duration::from_millis(100);
        let cold = CooldownInfo {
            start: mid,
            remaining_ms: 0,
            duration_ms: 0,
            enabled: true,
        };

        assert_eq!(cds.info(NO_ROW, 0, None, mid), cold, "its own record");
        assert_eq!(cds.info(NO_ROW, ITEM, None, mid), cold, "the item's record");
        assert_eq!(
            cds.info(0, ITEM, None, mid),
            cold,
            "spell 0: the category-0 GCD"
        );
        assert!(!cds.not_ready(NO_ROW, ITEM, None, mid));
        assert!(!cds.not_ready(0, 0, None, mid));

        // With a row the same records read: the spell leg, and the GCD leg on category 0.
        let own = cds.info(NO_ROW, ITEM, Some(&plain), mid);
        assert_eq!((own.duration_ms, own.remaining_ms), (30_000, 29_900));
        let gcd = cds.info(999, 0, Some(&plain), mid);
        assert_eq!((gcd.duration_ms, gcd.remaining_ms), (1500, 1400));

        // Wand Shoot's wildcard category reaches every query with a row, none without one.
        let shoot = SpellDisplay {
            category: 351,
            category_wildcard: true,
            attributes: 0x50012,
            ..Default::default()
        };
        let mut wand = Cooldowns::default();
        wand.start_spell(5019, &shoot, 1500, t0, None);
        assert_eq!(
            wand.info(NO_ROW, 0, None, mid),
            cold,
            "the wildcard category"
        );
        assert_eq!(wand.info(999, 0, Some(&plain), mid).remaining_ms, 1400);
    }
}
