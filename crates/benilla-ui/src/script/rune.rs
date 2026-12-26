//! The rune table, 12340's rune state (`0xc24304`-`0xc24388`), and its verbs `GetRuneType`
//! (`0x6131e0`), `GetRuneCooldown` (`0x613020`) and `GetRuneCount` (`0x613140`), which read the
//! table and the active player's `PLAYER_RUNE_REGEN` rates through the lent view when called. Times
//! are milliseconds on the `GetTime` clock, as the reference keeps millisecond OS clock stamps; a
//! last-used time of 0 is a ready rune.

use mlua::{Lua, MultiValue, Value};

use super::binding_abi::number_arg;

/// The slots the rune verbs index.
pub const MAX_RUNES: usize = 8;

/// The rune kinds, each with its own regen rate: blood, unholy, frost, death.
pub const RUNE_KINDS: usize = 4;

/// What a rune change tells the UI, in the order the reference fires it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuneEvent {
    /// `RUNE_POWER_UPDATE(rune, usable)`, the rune 1-based.
    Power { rune: u8, usable: bool },
    /// `RUNE_TYPE_UPDATE(rune)`, the rune 1-based.
    Type { rune: u8 },
    /// `ACTIONBAR_UPDATE_COOLDOWN`, once after `SMSG_ADD_RUNE_POWER` (`0x5ee598`).
    ActionBarCooldown,
    /// The spellbook's usable update (`0x53cf10`): the usable state reads the runes again.
    Usable,
}

/// The player's runes.
#[derive(Clone, Debug, PartialEq)]
pub struct RuneState {
    /// Each slot's kind (0 blood, 1 unholy, 2 frost, 3 death).
    pub kinds: [u8; MAX_RUNES],
    /// The kinds the last resync set, the base runes.
    pub base_kinds: [u8; MAX_RUNES],
    /// How many slots are live; 0 makes every slot valid.
    pub count: u32,
    /// The ready-rune mask (`0xc24388`), all set until a cast reports otherwise.
    pub ready: u32,
    /// When each rune's recharge began, 0 for a ready rune (`0xc24364`).
    pub last_used_ms: [u32; MAX_RUNES],
    /// When each rune comes ready, 0 for none (`0xc24344`).
    pub recharge_ms: [u32; MAX_RUNES],
}

/// `PLAYER_RUNE_REGEN_1..4`, runes of each kind regained per second, read off the active player
/// whenever a rate is needed (`0x5ee140`, `0x613020`).
pub type RuneRegen = [f32; RUNE_KINDS];

/// The table every game starts with, any class (`0x5edef0`): six runes, two each of blood,
/// unholy and frost, all ready.
impl Default for RuneState {
    fn default() -> Self {
        let kinds = [0, 0, 1, 1, 2, 2, 0, 0];
        Self {
            kinds,
            base_kinds: kinds,
            count: 6,
            ready: u32::MAX,
            last_used_ms: [0; MAX_RUNES],
            recharge_ms: [0; MAX_RUNES],
        }
    }
}

/// A wire progress byte as the share of the recharge passed, capped at 1 (`0xa45564`, 1/255).
fn progress_of(byte: u8) -> f32 {
    (f32::from(byte) * (1.0 / 255.0)).min(1.0)
}

/// `now` less `share` of the reference's fixed ten-second window (`0x9ea4c8`), truncated; the
/// product is wide, as the x87 forms it.
fn started_ago(now_ms: u32, share: f32) -> u32 {
    now_ms.wrapping_sub((f64::from(share) * 10_000.0) as i64 as u32)
}

impl RuneState {
    /// A slot below the live count, or any of the eight while none is set.
    pub fn valid(&self, index: usize) -> bool {
        index < MAX_RUNES && (self.count == 0 || index < self.count as usize)
    }

    /// The game start's table (`0x5edef0`), run by a game start and each world entry (`0x528294`):
    /// the first six slots back to blood, unholy and frost in pairs in both kind tables, every
    /// rune ready with no recharge. Slots 7 and 8 keep their kinds.
    pub fn initialize_game(&mut self) {
        let fresh = Self::default();
        self.kinds[..6].copy_from_slice(&fresh.kinds[..6]);
        self.base_kinds[..6].copy_from_slice(&fresh.base_kinds[..6]);
        self.count = fresh.count;
        self.ready = fresh.ready;
        self.last_used_ms = fresh.last_used_ms;
        self.recharge_ms = fresh.recharge_ms;
    }

    /// The regen rate of slot `index`'s kind.
    fn rate(&self, index: usize, regen: &RuneRegen) -> f32 {
        regen
            .get(usize::from(self.kinds[index]))
            .copied()
            .unwrap_or(0.0)
    }

    /// The rune recharge time (`0x5ee140`): due `(1 - progress) / rate` seconds from now, or
    /// never below 0.01 runes a second; without the player object (`regen` `None`) it is left as
    /// it was. The x87 keeps the quotient wide and truncates, so a fresh
    /// rune at 0.1 a second is due in 9999 ms.
    fn compute_recharge(
        &mut self,
        index: usize,
        progress: f32,
        now_ms: u32,
        regen: Option<&RuneRegen>,
    ) {
        let Some(regen) = regen else {
            return;
        };
        let rate = self.rate(index, regen);
        self.recharge_ms[index] = if rate >= 0.01 {
            let wait = (1.0 / f64::from(rate)) * (1.0 - f64::from(progress)) * -1000.0;
            now_ms.wrapping_sub(wait as i64 as u32)
        } else {
            0
        };
    }

    /// `GetRuneCooldown`'s duration: one rune's recharge in seconds, 0 at or below 0.01 a second.
    pub fn duration(&self, index: usize, regen: &RuneRegen) -> f32 {
        let rate = self.rate(index, regen);
        if rate > 0.01 {
            1.0 / rate
        } else {
            0.0
        }
    }

    /// Run the whole of `change`, its events in order, with no listener between its steps.
    fn run(&mut self, mut change: RuneChange) -> Vec<RuneEvent> {
        std::iter::from_fn(|| change.step(self)).collect()
    }

    /// [`RuneChange::convert`], run whole.
    pub fn convert(&mut self, rune: u8, kind: u8) -> Vec<RuneEvent> {
        self.run(RuneChange::convert(rune, kind))
    }

    /// [`RuneChange::resync`], run whole.
    pub fn resync(
        &mut self,
        count: u32,
        runes: &[(u8, u8)],
        now_ms: u32,
        regen: Option<&RuneRegen>,
    ) -> Vec<RuneEvent> {
        self.run(RuneChange::resync(
            count,
            runes.to_vec(),
            now_ms,
            regen.copied(),
        ))
    }

    /// [`RuneChange::add_power`], run whole.
    pub fn add_power(
        &mut self,
        mask: u32,
        now_ms: u32,
        regen: Option<&RuneRegen>,
    ) -> Vec<RuneEvent> {
        self.run(RuneChange::add_power(mask, now_ms, regen.copied()))
    }

    /// [`RuneChange::predict`], run whole.
    pub fn set_predicted(
        &mut self,
        before: u32,
        after: u32,
        progress: Option<&[u8]>,
        now_ms: u32,
        regen: &RuneRegen,
    ) -> Vec<RuneEvent> {
        self.run(RuneChange::predict(before, after, progress, now_ms, *regen))
    }

    /// The death knight's regen tick (`0x728aa6`-`0x728af8`): every rune not ready whose
    /// recharge time has come joins the ready mask, through [`RuneChange::predict`]; `None` when
    /// none has.
    pub fn due(&self, now_ms: u32, regen: &RuneRegen) -> Option<RuneChange> {
        let mut ready = self.ready;
        for i in 0..MAX_RUNES {
            let bit = 1 << i;
            if self.ready & bit == 0 && now_ms.wrapping_sub(self.recharge_ms[i]) as i32 >= 0 {
                ready |= bit;
            }
        }
        (ready != self.ready).then(|| RuneChange::predict(self.ready, ready, None, now_ms, *regen))
    }

    /// The predicted-runes count by type (`0x5ee3d0`): live ready runes of `kind`.
    pub fn ready_of_kind(&self, kind: u8) -> u32 {
        (0..(self.count as usize).min(MAX_RUNES))
            .filter(|&i| self.kinds[i] == kind && self.ready & (1 << i) != 0)
            .count() as u32
    }
}

/// One change of the rune table, run a slot at a time: the reference writes a slot and signals it
/// before it touches the next (`0x5ee240`, `0x5ee440`, `0x5ee520`), so a listener reads the later
/// slots as they were.
#[derive(Clone, Debug)]
pub struct RuneChange {
    kind: ChangeKind,
    now_ms: u32,
    /// The active player's rates; `None` without the player object.
    regen: Option<RuneRegen>,
    /// The slot the next step starts at; [`MAX_RUNES`] is the closing event, past it the end.
    next: usize,
}

/// What a [`RuneChange`] writes.
#[derive(Clone, Debug)]
enum ChangeKind {
    Convert {
        rune: u8,
        kind: u8,
    },
    Resync {
        count: u32,
        runes: Vec<(u8, u8)>,
    },
    AddPower {
        mask: u32,
    },
    Predict {
        before: u32,
        after: u32,
        progress: [u8; MAX_RUNES],
    },
}

impl RuneChange {
    fn new(kind: ChangeKind, now_ms: u32, regen: Option<RuneRegen>) -> Self {
        Self {
            kind,
            now_ms,
            regen,
            next: 0,
        }
    }

    /// `SMSG_CONVERT_RUNE` (`0x5ee020`): the slot takes `kind`; the reference does not check the
    /// wire's slot, so one past the table is dropped here.
    pub fn convert(rune: u8, kind: u8) -> Self {
        Self::new(ChangeKind::Convert { rune, kind }, 0, None)
    }

    /// `SMSG_RESYNC_RUNES` (`0x5ee440`): the count, then each listed rune's kind in both tables and
    /// its recharge restarted from the progress byte. A full rune keeps a last-used time ten
    /// seconds back, and the ready mask is left alone.
    pub fn resync(count: u32, runes: Vec<(u8, u8)>, now_ms: u32, regen: Option<RuneRegen>) -> Self {
        Self::new(ChangeKind::Resync { count, runes }, now_ms, regen)
    }

    /// `SMSG_ADD_RUNE_POWER` (`0x5ee520`): each masked live rune not already ready gets a finished
    /// recharge; the ready mask is left to the regen tick.
    pub fn add_power(mask: u32, now_ms: u32, regen: Option<RuneRegen>) -> Self {
        Self::new(ChangeKind::AddPower { mask }, now_ms, regen)
    }

    /// The predicted-runes set (`0x5ee240`): `after` becomes the ready mask. A rune ready in
    /// `before` and spent in `after` starts its recharge from its progress byte, unless already
    /// started; one coming ready, or ready with a start left over, clears.
    pub fn predict(
        before: u32,
        after: u32,
        progress: Option<&[u8]>,
        now_ms: u32,
        regen: RuneRegen,
    ) -> Self {
        let mut shares = [0; MAX_RUNES];
        for (to, from) in shares.iter_mut().zip(progress.unwrap_or_default()) {
            *to = *from;
        }
        Self::new(
            ChangeKind::Predict {
                before,
                after,
                progress: shares,
            },
            now_ms,
            Some(regen),
        )
    }

    /// Run the change up to its next event, which the caller fires before the next step; `None`
    /// once it is done.
    pub fn step(&mut self, runes: &mut RuneState) -> Option<RuneEvent> {
        while self.next < MAX_RUNES {
            let slot = self.next;
            self.next += 1;
            if let Some(event) = self.write(slot, runes) {
                return Some(event);
            }
        }
        if self.next > MAX_RUNES {
            return None;
        }
        self.next += 1;
        match self.kind {
            ChangeKind::Convert { rune, .. } => {
                (usize::from(rune) < MAX_RUNES).then_some(RuneEvent::Usable)
            }
            ChangeKind::Resync { .. } => None,
            ChangeKind::AddPower { .. } => Some(RuneEvent::ActionBarCooldown),
            ChangeKind::Predict { .. } => Some(RuneEvent::Usable),
        }
    }

    /// Slot `i`'s write and the event it signals; the first slot's step also writes what the
    /// change sets ahead of its walk.
    fn write(&self, i: usize, runes: &mut RuneState) -> Option<RuneEvent> {
        let (bit, rune) = (1u32 << i, i as u8 + 1);
        let (now_ms, regen) = (self.now_ms, self.regen.as_ref());
        let power = |usable| Some(RuneEvent::Power { rune, usable });
        match &self.kind {
            ChangeKind::Convert { rune: slot, kind } => {
                if usize::from(*slot) != i {
                    return None;
                }
                runes.kinds[i] = *kind;
                Some(RuneEvent::Type { rune })
            }
            ChangeKind::Resync { count, runes: wire } => {
                runes.count = *count;
                let &(kind, progress) = wire.get(i)?;
                runes.kinds[i] = kind;
                runes.base_kinds[i] = kind;
                let progress = progress_of(progress);
                runes.last_used_ms[i] = started_ago(now_ms, progress);
                runes.compute_recharge(i, progress, now_ms, regen);
                power(false)
            }
            ChangeKind::AddPower { mask } => {
                if i >= runes.count as usize || mask & bit == 0 || runes.ready & bit != 0 {
                    return None;
                }
                runes.last_used_ms[i] = now_ms.wrapping_sub(10_000);
                runes.compute_recharge(i, 1.0, now_ms, regen);
                power(false)
            }
            ChangeKind::Predict {
                before,
                after,
                progress,
            } => {
                runes.ready = *after;
                if before & bit != 0 && after & bit == 0 {
                    if runes.last_used_ms[i] != 0 {
                        return None;
                    }
                    let share = progress_of(progress[i]);
                    runes.last_used_ms[i] = started_ago(now_ms, share);
                    runes.compute_recharge(i, share, now_ms, regen);
                    power(false)
                } else if after & bit != 0 && (before & bit == 0 || runes.last_used_ms[i] != 0) {
                    runes.last_used_ms[i] = 0;
                    runes.recharge_ms[i] = 0;
                    power(true)
                } else {
                    None
                }
            }
        }
    }
}

/// The rune table and the active player's rates through the lent view; `None` without the
/// active player object, which every rune verb gates on (the object lookup with the player
/// mask, `0x61306f`), or with no view lent.
fn live_runes() -> Option<(RuneState, RuneRegen)> {
    super::live::read_live(|l| l.runes()).flatten()
}

/// `slot - 1` as the reference's unsigned compare reads it: below 1 wraps past every slot.
fn slot_index(slot: i32) -> usize {
    (slot as u32).wrapping_sub(1) as usize
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    // GetRuneType(slot): nothing without the player object, then the 1-based kind of a valid slot.
    g.set(
        "GetRuneType",
        lua.create_function(|lua, slot: Value| {
            let Some((runes, _)) = live_runes() else {
                return Ok(MultiValue::new());
            };
            let slot = number_arg(lua, slot, "Usage: Script_GetRuneType(slot)")?;
            let index = slot_index(slot);
            if !runes.valid(index) {
                return Ok(MultiValue::new());
            }
            Ok(MultiValue::from_vec(vec![Value::Integer(
                i64::from(runes.kinds[index]) + 1,
            )]))
        })?,
    )?;
    // GetRuneCooldown(slot): start in seconds, duration and ready. A slot past 1..8 raises, no
    // player answers nothing, and the live count is not checked. The duration is the slot kind's
    // `PLAYER_RUNE_REGEN` rate read off the player now (`0x613098`).
    g.set(
        "GetRuneCooldown",
        lua.create_function(|lua, slot: Value| {
            let index = slot_index(number_arg(lua, slot, "Usage: GetRuneCooldown(slot)")?);
            if index >= MAX_RUNES {
                return Err(mlua::Error::RuntimeError("Invalid slot".into()));
            }
            let Some((runes, regen)) = live_runes() else {
                return Ok(MultiValue::new());
            };
            let last = runes.last_used_ms[index];
            Ok(MultiValue::from_vec(vec![
                Value::Number(f64::from(last) * 0.001),
                Value::Number(f64::from(runes.duration(index, &regen))),
                Value::Boolean(last == 0),
            ]))
        })?,
    )?;
    // GetRuneCount(slot): nothing without the player, then 1 for a ready slot and 0 for a spent
    // one; a slot past 1..8 answers nothing.
    g.set(
        "GetRuneCount",
        lua.create_function(|lua, slot: Value| {
            let Some((runes, _)) = live_runes() else {
                return Ok(MultiValue::new());
            };
            let index = slot_index(number_arg(lua, slot, "Usage: GetRuneCount(slot)")?);
            if index >= MAX_RUNES {
                return Ok(MultiValue::new());
            }
            Ok(MultiValue::from_vec(vec![Value::Integer(i64::from(
                runes.ready & (1 << index) != 0,
            ))]))
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::live::TestView;
    use crate::script::UiScript;

    /// Ten seconds a rune for every kind, a death knight's rates.
    const DK: RuneRegen = [0.1; RUNE_KINDS];

    /// The player object held with `runes` and the death knight's rates.
    fn seated_with(runes: RuneState) -> TestView {
        TestView {
            runes: Some((runes, DK)),
            ..Default::default()
        }
    }

    fn seated() -> (UiScript, TestView) {
        (UiScript::new().unwrap(), seated_with(RuneState::default()))
    }

    fn dk() -> RuneState {
        RuneState::default()
    }

    /// The regen tick at `now_ms`, run whole.
    fn tick(r: &mut RuneState, now_ms: u32) -> Vec<RuneEvent> {
        r.due(now_ms, &DK).map_or_else(Vec::new, |c| r.run(c))
    }

    const SPENT_1: RuneEvent = RuneEvent::Power {
        rune: 1,
        usable: false,
    };
    const READY_1: RuneEvent = RuneEvent::Power {
        rune: 1,
        usable: true,
    };

    /// Every character starts on the reference's six runes, blood, unholy and frost in pairs.
    #[test]
    fn a_new_game_reads_two_runes_of_each_kind() {
        let (s, mut live_v) = seated();
        crate::script::live::lending(&mut live_v, || {
            let kinds: Vec<i64> = (1..=6)
                .map(|i| s.eval(&format!("return GetRuneType({i})")).unwrap())
                .collect();
            assert_eq!(kinds, [1, 1, 2, 2, 3, 3]);
        });
    }

    /// A slot past the live six or below 1 answers nothing, as does a call with no player.
    #[test]
    fn an_invalid_slot_or_no_player_answers_nothing() {
        let (s, mut live_v) = seated();
        crate::script::live::lending(&mut live_v, || {
            for slot in [0, 7, 9, -1] {
                assert_eq!(
                    s.arity(&format!("GetRuneType({slot})")).unwrap(),
                    0,
                    "{slot}"
                );
            }
            assert!(s.run("GetRuneType('x')").is_err());
        });

        let bare = UiScript::new().unwrap();
        assert_eq!(bare.arity("GetRuneType('x')").unwrap(), 0);
    }

    /// A spent rune starts its recharge now and comes ready after its kind's period, when the
    /// regen tick clears it (`0x728aa6`). The wire's six-rune masks also clear slots 7 and 8,
    /// which hold no recharge, so the first tick readies them again, as the reference's does.
    #[test]
    fn a_spent_rune_recharges_over_its_kind_s_period() {
        let mut r = dk();
        let spent = r.set_predicted(0x3f, 0x3e, Some(&[0; 6]), 50_000, &DK);
        assert_eq!(spent, [SPENT_1, RuneEvent::Usable]);
        assert_eq!(r.ready, 0x3e);
        assert_eq!(r.last_used_ms[0], 50_000);
        assert_eq!(r.recharge_ms[0], 59_999);
        assert_eq!(r.ready_of_kind(0), 1);
        let spare = |rune| RuneEvent::Power { rune, usable: true };
        assert_eq!(
            tick(&mut r, 50_016),
            [spare(7), spare(8), RuneEvent::Usable]
        );
        assert!(tick(&mut r, 59_998).is_empty());
        assert_eq!(tick(&mut r, 59_999), [READY_1, RuneEvent::Usable]);
        assert_eq!((r.ready & 1, r.last_used_ms[0]), (1, 0));
    }

    /// The game start's table (`0x5edef0`) readies every rune and puts the first six slots back in
    /// both kind tables, leaving slots 7 and 8 as they were.
    #[test]
    fn the_game_start_resets_the_first_six_slots() {
        let mut r = dk();
        r.set_predicted(0xff, 0x3e, None, 50_000, &DK);
        r.convert(0, 3);
        r.convert(6, 3);
        r.count = 4;
        r.initialize_game();
        assert_eq!(r.kinds, [0, 0, 1, 1, 2, 2, 3, 0]);
        assert_eq!((r.ready, r.count), (u32::MAX, 6));
        assert_eq!((r.last_used_ms, r.recharge_ms), ([0; 8], [0; 8]));
    }

    /// A rune spent part-way through its window starts back by the share already passed.
    #[test]
    fn a_progress_byte_moves_the_start_back() {
        let mut r = dk();
        r.set_predicted(0x3f, 0x3b, Some(&[0, 0, 51, 0, 0, 0]), 50_000, &DK);
        assert_eq!(r.last_used_ms[2], 48_000);
        assert_eq!(r.recharge_ms[2], 57_999);
    }

    /// A rune already recharging is not restarted by a cast that reports it spent again.
    #[test]
    fn a_recharging_rune_keeps_its_start() {
        let mut r = dk();
        r.set_predicted(0x3f, 0x3e, None, 50_000, &DK);
        assert!(!r
            .set_predicted(0x3f, 0x3e, None, 52_000, &DK)
            .contains(&SPENT_1));
        assert_eq!(r.last_used_ms[0], 50_000);
    }

    /// `SMSG_CONVERT_RUNE` changes the kind and fires `RUNE_TYPE_UPDATE`; a resync sets both
    /// tables and restarts every rune, a full one ten seconds back.
    #[test]
    fn convert_and_resync_change_kinds() {
        let mut r = dk();
        assert_eq!(
            r.convert(0, 3),
            [RuneEvent::Type { rune: 1 }, RuneEvent::Usable]
        );
        assert_eq!((r.kinds[0], r.base_kinds[0]), (3, 0));
        assert!(r.convert(8, 3).is_empty());
        let wire = [(0, 255), (0, 0), (1, 255), (1, 255), (2, 255), (2, 255)];
        assert_eq!(r.resync(6, &wire, 90_000, Some(&DK)).len(), 6);
        assert_eq!((r.kinds[0], r.base_kinds[0]), (0, 0));
        assert_eq!((r.last_used_ms[0], r.recharge_ms[0]), (80_000, 90_000));
        assert_eq!((r.last_used_ms[1], r.recharge_ms[1]), (90_000, 99_999));
    }

    /// `SMSG_ADD_RUNE_POWER` finishes only spent runes and ends on `ACTIONBAR_UPDATE_COOLDOWN`.
    #[test]
    fn add_rune_power_finishes_spent_runes() {
        let mut r = dk();
        r.set_predicted(0xff, 0xfc, None, 10_000, &DK);
        assert_eq!(
            r.add_power(0x05, 12_000, Some(&DK)),
            [SPENT_1, RuneEvent::ActionBarCooldown]
        );
        assert_eq!(r.recharge_ms[0], 12_000);
        assert_eq!(tick(&mut r, 12_000), [READY_1, RuneEvent::Usable]);
    }

    /// Below 0.01 runes a second there is no recharge time and no duration.
    #[test]
    fn a_slow_rate_never_recharges() {
        let mut r = RuneState::default();
        let slow = [0.0; RUNE_KINDS];
        r.set_predicted(0x3f, 0x3e, None, 50_000, &slow);
        assert_eq!((r.recharge_ms[0], r.duration(0, &slow)), (0, 0.0));
    }

    /// `GetRuneCooldown` answers the start in seconds, the period and the ready flag;
    /// `GetRuneCount` the ready bit.
    #[test]
    fn the_cooldown_and_count_verbs_read_the_table() {
        let s = UiScript::new().unwrap();
        let mut r = dk();
        r.set_predicted(0x3f, 0x3d, None, 50_000, &DK);
        let mut live_v = seated_with(r);
        crate::script::live::lending(&mut live_v, || {
            let (start, duration, ready): (f64, f64, bool) =
                s.eval("return GetRuneCooldown(2)").unwrap();
            assert_eq!((start, duration, ready), (50.0, 10.0, false));
            let (start, ready): (f64, bool) = s
                .eval("local a, _, c = GetRuneCooldown(1) return a, c")
                .unwrap();
            assert_eq!((start, ready), (0.0, true));
            assert_eq!(s.eval::<i64>("return GetRuneCount(1)").unwrap(), 1);
            assert_eq!(s.eval::<i64>("return GetRuneCount(2)").unwrap(), 0);
            assert_eq!(s.arity("GetRuneCount(9)").unwrap(), 0);
            assert!(s.run("GetRuneCooldown(9)").is_err());
            assert!(s.run("GetRuneCooldown()").is_err());
            assert!(s.run("GetRuneCount()").is_err());
        });

        let bare = UiScript::new().unwrap();
        assert_eq!(bare.arity("GetRuneCooldown(1)").unwrap(), 0);
        assert_eq!(bare.arity("GetRuneCount()").unwrap(), 0);
    }
}
