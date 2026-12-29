//! A cast refusal's line, shown in its caller's turn: the display (`0x808200`) runs inside the refusing press or handler, so a press fires it at its step with the `World` lent, a handler in its turn.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use std::time::Instant;

use benilla_ui::script::UiScript;

use crate::items::Items;
use crate::net::{NetCommands, ObjectStore, SelfGuid, SelfPlayer};

use super::errors::{first_missing_totem, first_short_reagent};
use super::{cast_fail, CastFail, Caster, Shown, Spells};

/// Where a cast refusal goes: into the caller's ordered stream, shown in turn with the signals
/// around it.
pub(crate) trait CastRefusals {
    fn refuse(&mut self, fail: CastFail);

    /// A [`CastFail::local`] refusal.
    fn push_local(&mut self, spell_id: u32, reason: u8) {
        self.refuse(CastFail::local(spell_id, reason));
    }

    /// A client-local refusal with an argument word: the crowd-control `0x8d`, the missing tool
    /// category `0x9c`.
    fn push_local_arg(&mut self, spell_id: u32, reason: u8, arg: u32) {
        self.refuse(CastFail {
            arg: Some(arg),
            ..CastFail::local(spell_id, reason)
        });
    }

    /// The pet's `SMSG_PET_CAST_FAILED` refusal; its handler (`0x806c30`) passes both argument words to the pet's display (`0x806d60`).
    fn push_pet(&mut self, spell_id: u32, reason: u8, arg: Option<u32>, arg2: Option<u32>) {
        self.refuse(CastFail {
            arg,
            arg2,
            caster: Caster::Pet,
            ..CastFail::local(spell_id, reason)
        });
    }
}

impl CastRefusals for crate::ui_script::live::UiEvents {
    fn refuse(&mut self, fail: CastFail) {
        self.cast_edge(crate::ui_cast::CastBarEdge::Refused { fail, tail: None });
    }
}

/// A test's record of the refusals raised, in order.
impl CastRefusals for Vec<CastFail> {
    fn refuse(&mut self, fail: CastFail) {
        self.push(fail);
    }
}

/// Where a refusal that names an uncached item links its callback on the item's record, in ask
/// order with every subsystem's: the record waits the caller holds.
pub(crate) trait WaitRecord {
    fn wait_record(&mut self, entry: u32, wait: crate::items::RecordWait);
}

impl WaitRecord for crate::items::RecordWaits {
    fn wait_record(&mut self, entry: u32, wait: crate::items::RecordWait) {
        self.wait(entry, wait, false);
    }
}

/// A harness with no record store links nothing.
impl WaitRecord for () {
    fn wait_record(&mut self, _: u32, _: crate::items::RecordWait) {}
}

/// A test's record of the links, for a rig with no loan.
#[cfg(test)]
impl WaitRecord for Vec<(u32, crate::items::RecordWait)> {
    fn wait_record(&mut self, entry: u32, wait: crate::items::RecordWait) {
        self.push((entry, wait));
    }
}

/// The DBC name tables the cast-fail argument arms read, each absent without game data. The
/// shapeshift forms ride [`Spells`].
#[derive(SystemParam)]
pub(crate) struct FailNameTables<'w> {
    /// `SpellFocusObject.dbc`, for `0x5e`.
    focus: Option<Res<'w, crate::ui_tradeskill::SpellFocus>>,
    /// `AreaTable.dbc`, for `0x5d`.
    areas: Option<Res<'w, crate::area::AreaTableRes>>,
    /// `SpellMechanic.dbc`, for `0x8d`.
    mechanics: Option<Res<'w, super::SpellMechanics>>,
    /// `SkillLine.dbc`, for `0x90`.
    skill_lines: Option<Res<'w, crate::ui_spellbook::SkillLines>>,
    /// `TotemCategory.dbc`, for `0x9c`.
    totems: Option<Res<'w, crate::ui_totem::TotemCategories>>,
    /// `ItemLimitCategory.dbc`, for `0x77`.
    limits: Option<Res<'w, crate::ui_trade::ItemLimitCategories>>,
}

impl FailNameTables<'_> {
    /// A `SkillLine.dbc` row's display name.
    fn skill_name(&self, line_id: u32) -> Option<&str> {
        let lines = self.skill_lines.as_deref()?;
        lines.catalog.line(line_id).map(|l| l.name.as_str())
    }

    fn args<'a>(&'a self, spells: Option<&'a Spells>) -> cast_fail::FailArgs<'a> {
        cast_fail::FailArgs {
            arg: None,
            focus: self.focus.as_deref().map(|f| &f.catalog),
            areas: self.areas.as_deref().map(|a| &a.0),
            mechanics: self.mechanics.as_deref().map(|m| &m.catalog),
            forms: spells.map(|s| &s.forms),
            totems: self.totems.as_deref().map(|t| &t.0),
            power_displays: spells.map(|s| &s.power_displays),
            own_power: None,
            item_name: None,
        }
    }
}

/// The refusals shown, in order, for tests that run without the VM.
#[derive(Resource, Default)]
pub(crate) struct RefusalsSeen(pub(crate) Vec<CastFail>);

/// Our last spell failure's spell, reason and async-clock time (`0xd397c4`, `0xd397c0`,
/// `0xd397bc`), and the auto-ranged spell's last failure reason (`0xd397c8`); world entry zeroes the
/// spell and resets the reason (`0x8102f9`, `0x8102ef`).
#[derive(Resource)]
pub(crate) struct LastFailure {
    spell: u32,
    reason: u8,
    at_ms: u32,
    /// `[0xd397c8]`: the auto-ranged spell's last failure reason, `0xbb` when cleared (`0x7fe190`).
    auto_ranged_reason: u32,
    clock: AsyncClock,
}

/// The auto-ranged reason's cleared value (`0x7fe190`), no failure reason.
const AUTO_RANGED_CLEARED: u32 = 0xbb;

impl Default for LastFailure {
    fn default() -> Self {
        Self {
            spell: 0,
            reason: 0,
            at_ms: 0,
            auto_ranged_reason: AUTO_RANGED_CLEARED,
            clock: AsyncClock::Os(Instant::now()),
        }
    }
}

/// The async clock the repeat test calls (`0x80840b` -> `0x86ae20`): the OS clock read at the
/// call, or a set time for tests.
enum AsyncClock {
    Os(Instant),
    #[cfg(test)]
    Set(u32),
}

impl LastFailure {
    /// The kept spell and reason, for a test of what leaves them be.
    #[cfg(test)]
    pub(crate) fn kept(&self) -> (u32, u8) {
        (self.spell, self.reason)
    }

    /// `0x8083eb`-`0x808448` at the clock's time now, `auto_ranged` the auto-ranged spell
    /// (`[0xd397cc]`).
    pub(crate) fn repeats_now(&mut self, spell: u32, reason: u8, auto_ranged: Option<u32>) -> bool {
        let now = match self.clock {
            AsyncClock::Os(epoch) => epoch.elapsed().as_millis() as u32,
            #[cfg(test)]
            AsyncClock::Set(ms) => ms,
        };
        let ranged = self.repeats_auto_ranged(spell, reason, auto_ranged);
        // Either test makes a repeat (`0x8083fe`, `0x808433`); the second runs regardless.
        self.repeats(spell, reason, now) | ranged
    }

    /// `0x8083eb`-`0x808405`: the auto-ranged spell failing on its kept reason repeats, at any
    /// time; its reason is kept. Another spell leaves the cell alone (`0x8083f4`).
    fn repeats_auto_ranged(&mut self, spell: u32, reason: u8, auto_ranged: Option<u32>) -> bool {
        if auto_ranged.unwrap_or(0) != spell {
            return false;
        }
        let repeat = u32::from(reason) == self.auto_ranged_reason;
        self.auto_ranged_reason = u32::from(reason);
        repeat
    }

    /// `0x7fe190`: the auto-ranged spell's kept reason cleared to `0xbb`.
    pub(crate) fn clear_auto_ranged_reason(&mut self) {
        self.auto_ranged_reason = AUTO_RANGED_CLEARED;
    }

    /// Sets the async clock the repeat test reads.
    #[cfg(test)]
    pub(crate) fn set_clock_ms(&mut self, ms: u32) {
        self.clock = AsyncClock::Set(ms);
    }

    /// `0x80840b`-`0x808448`: whether `spell` failing on `reason` at `now_ms` repeats the kept
    /// pair less than 3000 ms after the last failure; a new pair is kept, the time on every call.
    pub(crate) fn repeats(&mut self, spell: u32, reason: u8, now_ms: u32) -> bool {
        let repeat = if spell == self.spell && reason == self.reason {
            (now_ms.wrapping_sub(self.at_ms).wrapping_sub(3000) as i32) < 0
        } else {
            self.spell = spell;
            self.reason = reason;
            false
        };
        self.at_ms = now_ms;
        repeat
    }

    /// A go's reset on its way to the cast's end (`0x80e759`): the kept spell is zeroed.
    pub(crate) fn clear_spell(&mut self) {
        self.spell = 0;
    }
}

/// A refusal resolved: the silent exit, the combat log's text and the line to show.
type Refused = (bool, Option<String>, Option<Shown>);

/// Everything a refusal's line reads.
#[derive(SystemParam)]
pub(crate) struct CastFailShow<'w, 's> {
    spells: Option<Res<'w, Spells>>,
    self_q: Query<'w, 's, &'static ObjectStore, With<SelfPlayer>>,
    objects: crate::net::Objects<'w, 's>,
    items: Res<'w, Items>,
    commands: Res<'w, NetCommands>,
    sub_classes: Option<Res<'w, crate::ui_items::ItemSubClasses>>,
    name_tables: FailNameTables<'w>,
    last: Option<ResMut<'w, LastFailure>>,
    /// The auto-ranged spell the repeat test compares (`[0xd397cc]`, `0x8083eb`).
    auto_repeat: Option<Res<'w, crate::spell::AutoRepeatActive>>,
}

impl CastFailShow<'_, '_> {
    /// `fail`'s line for its caller to show; a line naming an item not yet cached waits for the
    /// answer. Whether the display took its silent exit (`0x8086ff`), which ends the cast quietly,
    /// the text the combat log's spell-failure entry takes after the line (`0x751ad0`), and the line.
    pub(crate) fn show(
        &mut self,
        script: Option<&UiScript>,
        fail: CastFail,
        records: &mut dyn WaitRecord,
    ) -> Refused {
        let Some(script) = script else {
            return (false, None, None);
        };
        // With our player present, the repeat test runs on every call before any arm (`0x80834b`, `0x80840b`); the record's callback is not this handler.
        let repeat = fail.caster == Caster::Player && !fail.redisplay && self.repeats(fail);
        let mut wait = None;
        let line = self.resolve(script, fail, &mut wait);
        // The first pass shows nothing; the record's answer shows it (`0x808200`'s callbacks,
        // linked each time), and the cast ends by the silent exit (`0x8086db`, `0x80876f`).
        if let Some(entry) = wait {
            records.wait_record(
                entry,
                crate::items::RecordWait::CastFailure(fail.requeued()),
            );
            return (true, None, None);
        }
        let quiet = fail.caster == Caster::Player && !fail.redisplay && self.quiet(script, fail);
        // The reason, its wire word and the resolved buffers, so a declined arm is readable from
        // a probe run.
        debug!(
            "ui_action: cast fail — {:?} spell {} reason {:#04x} arg {:?} → {line:?}",
            fail.caster, fail.spell_id, fail.reason, fail.arg
        );
        let Some(line) = line else {
            return (quiet, None, None);
        };
        // A repeat skips the shared tail's line and log (`0x808af2`); the custom arm and 129's row show their own (`0x7fef4f`, `0x808aa5`).
        if repeat && !shows_itself(fail.reason, &line) {
            return (quiet, None, None);
        }
        let logged = (line.logs && fail.caster == Caster::Player && !fail.redisplay)
            .then(|| line.logged().to_string());
        // The log entry takes the shown text; nothing for a redisplay, the pet or a custom line.
        (false, logged, Some(Shown::keyed(line.key, line.text)))
    }

    /// `0x8083eb`-`0x808448` for our failure, when our player is present (`0x80834b`).
    fn repeats(&mut self, fail: CastFail) -> bool {
        if self.self_q.iter().next().is_none() {
            return false;
        }
        let auto_ranged = self.auto_repeat.as_deref().and_then(|a| a.ranged());
        self.last
            .as_deref_mut()
            .is_some_and(|last| last.repeats_now(fail.spell_id, fail.reason, auto_ranged))
    }

    /// The player's arms that end in the silent exit with no line ([`cast_fail::exits_quietly`]).
    fn quiet(&self, script: &UiScript, fail: CastFail) -> bool {
        let spells = self.spells.as_deref();
        let d = spells.and_then(|s| s.catalog.get(fail.spell_id));
        let get = |key: &str| script.lua().globals().get::<String>(key).ok();
        let args = cast_fail::FailArgs {
            arg: fail.arg,
            own_power: self.self_q.iter().next().map(|s| s.0.unit_power_type()),
            ..self.name_tables.args(spells)
        };
        cast_fail::exits_quietly(fail.reason, d, args, &get)
    }

    /// The line for `fail` through [`cast_fail`]. The arms that need our bags or the item cache
    /// live here: `0x78` and `0x5c` name the failing slot's item, found as the pre-send check
    /// finds it; on a cache miss `wait` takes the entry.
    fn resolve(
        &self,
        script: &UiScript,
        fail: CastFail,
        wait: &mut Option<u32>,
    ) -> Option<cast_fail::CastFailLine> {
        let CastFail {
            spell_id,
            reason,
            caster,
            ..
        } = fail;
        let pet = caster == Caster::Pet;
        let spells = self.spells.as_deref();
        let d = spells.and_then(|s| s.catalog.get(spell_id));
        let get = |key: &str| script.lua().globals().get::<String>(key).ok();
        let sub_classes = &self.sub_classes;
        let self_store = self.self_q.iter().next();
        let objects = &self.objects;
        let items = &*self.items;
        let commands = &*self.commands;
        let name_tables = &self.name_tables;
        // 176's casting item (`0x808a0a`): an item object's template name, never waited on, else the spell's.
        let item_name = (!pet)
            .then_some(fail.item)
            .flatten()
            .and_then(|guid| objects.object(guid))
            .filter(|o| o.type_mask() & 0x2 != 0)
            .and_then(|o| o.object_entry())
            .and_then(|entry| items.template(entry, 0, commands))
            .map(|i| i.name.clone());
        let fail_args = cast_fail::FailArgs {
            own_power: self_store.map(|s| s.0.unit_power_type()),
            item_name: item_name.as_deref(),
            ..name_tables.args(spells)
        };
        let template = |key: &str| get(key).filter(|s| !s.is_empty());
        // 29-31 (`0x8085dd`): the class and mask the wire's two words name, through `ItemSubClassMask.dbc` on the exact pair, else the first masked subclass (`0x7fea30`); a local refusal passes the spell's own. No name shows the template as is.
        if let (0x19..=0x1b, Some(subs)) = (reason, sub_classes.as_deref()) {
            let pair = match (fail.arg, fail.arg2) {
                (Some(class), Some(mask)) => Some((class, mask)),
                _ => d
                    .filter(|d| d.equipped_item_class >= 0)
                    .map(|d| (d.equipped_item_class as u32, d.equipped_item_subclass_mask)),
            };
            if let Some(name) = pair.and_then(|(c, m)| subs.0.requirement_display_name(c, m)) {
                let key = cast_fail::CAST_FAIL_KEYS[reason as usize];
                return template(key)
                    .map(|t| cast_fail::CastFailLine::passthrough(t.replace("%s", &name)));
            }
            // The pet's arm shows nothing with no name (`0x8057bb` -> `0x80581c`).
            if pet {
                return None;
            }
        }
        // 54 (`0x80865d`): the first subclass of class 6 (Projectile) under `1 << word`, the shift masked to five bits as x86 `shl` masks it, with no mask-group stage. The player's arm only.
        if let (false, 0x31, Some(arg), Some(subs)) =
            (pet, reason, fail.arg, sub_classes.as_deref())
        {
            const ITEM_CLASS_PROJECTILE: u32 = 6;
            if let Some(name) = subs
                .0
                .first_masked_display_name(ITEM_CLASS_PROJECTILE, 1u32 << (arg & 31))
            {
                let key = cast_fail::CAST_FAIL_KEYS[reason as usize];
                return template(key)
                    .map(|t| cast_fail::CastFailLine::passthrough(t.replace("%s", name)));
            }
        }
        // 100's word `-2` (`0x80869a`): message 0, `ERR_INV_FULL`, with an empty argText, so the log reads the shown line (`0x808b23`).
        if !pet && reason == 0x5c && fail.arg == Some(0xFFFF_FFFE) {
            return template("ERR_INV_FULL").map(|text| cast_fail::CastFailLine {
                key: "ERR_INV_FULL",
                text,
                arg_text: String::new(),
                logs: true,
            });
        }
        // 129 (`0x808a86`): a positive word names an `ItemLimitCategory.dbc` row, shown on message `0x272` with its quantity and name (`0x8080b1`, `0x808aa5`), the log reading the shown line.
        if let (false, 0x77, Some(id)) = (pet, reason, fail.arg.filter(|&a| a as i32 > 0)) {
            let row = name_tables.limits.as_deref().and_then(|l| l.0.get(id));
            if let Some(row) = row {
                const KEY: &str = "ERR_ITEM_MAX_LIMIT_CATEGORY_COUNT_EXCEEDED_IS";
                return template(KEY).map(|t| cast_fail::CastFailLine {
                    key: KEY,
                    text: benilla_ui::strings::fill(
                        &t,
                        &[
                            benilla_ui::strings::Arg::D(i64::from(row.quantity)),
                            benilla_ui::strings::Arg::S(&row.name),
                        ],
                    ),
                    arg_text: String::new(),
                    logs: true,
                });
            }
        }
        // 131 and 100 (`0x808695`), the player's arms only: the item the wire's word names; a local refusal names the first missing tool or short reagent, as the pre-send check finds it.
        if !pet && (reason == 0x78 || reason == 0x5c) {
            let d = d?;
            let failing = match fail.arg {
                Some(item) => item,
                None if reason == 0x78 => self_store
                    .and_then(|s| first_missing_totem(d, s, objects))
                    // No self store yet: name the first tool.
                    .or_else(|| d.totems.iter().copied().find(|&t| t != 0))?,
                None => self_store
                    .and_then(|s| first_short_reagent(spell_id, d, s, objects, items))
                    .or_else(|| d.reagents.iter().map(|&(id, _)| id).find(|&id| id != 0))?,
            };
            let cached = items.template(failing, 0, commands).map(|i| i.name.clone());
            let name = match cached {
                Some(name) => name,
                // Answered unknown: the reference's callback literal.
                None if items.template_answered_unknown(failing) => "UNKNOWN".to_string(),
                None => {
                    // Pending: the silent exit (`0x8086db`); the answer's callback redisplays it, unlogged.
                    *wait = Some(failing);
                    return None;
                }
            };
            let key = if reason == 0x78 {
                "SPELL_FAILED_TOTEMS"
            } else {
                "SPELL_FAILED_REAGENTS"
            };
            return template(key)
                .map(|t| cast_fail::CastFailLine::passthrough(t.replace("%s", &name)));
        }
        // `0x97` NEED_MORE_ITEMS and `0x90` MIN_SKILL (12340's 55 and 150, `0x808200`),
        // the player's arms only: the first word names the item or skill line, the second
        // the count or the value, "Requires %d %s." and "Requires %s (%d).". A pending
        // item waits as `0x5c` does; an unknown one prints 0 "UNKNOWN" (`0x7feb50`).
        if !pet && (reason == 0x97 || reason == 0x90) {
            let key = cast_fail::CAST_FAIL_KEYS[reason as usize];
            let second = fail.arg2.map_or(-1, |n| n as i32);
            let (count, name) = if reason == 0x90 {
                let name = fail.arg.and_then(|id| name_tables.skill_name(id));
                (second, name.unwrap_or("UNKNOWN").to_string())
            } else {
                let cached = fail
                    .arg
                    .and_then(|id| items.template(id, 0, commands).map(|i| i.name.clone()));
                match (cached, fail.arg) {
                    (Some(name), _) => (second, name),
                    (None, Some(id)) if !items.template_answered_unknown(id) => {
                        *wait = Some(id);
                        return None;
                    }
                    (None, _) => (0, "UNKNOWN".to_string()),
                }
            };
            return get(key).filter(|s| !s.is_empty()).map(|t| {
                cast_fail::CastFailLine::passthrough(t.replacen("%s", &name, 1).replacen(
                    "%d",
                    &count.to_string(),
                    1,
                ))
            });
        }
        cast_fail::cast_fail_text(
            caster,
            reason,
            d,
            cast_fail::FailArgs {
                arg: fail.arg,
                ..fail_args
            },
            &get,
        )
    }
}

/// The player's arms that show their line themselves, past the repeat's gate: the custom error
/// (`0x808528` -> `0x7fef4f`) and 129 on an `ItemLimitCategory.dbc` row (`0x808a86`, `0x808aa5`).
fn shows_itself(reason: u8, line: &cast_fail::CastFailLine) -> bool {
    reason == cast_fail::CUSTOM_ERROR
        || (reason == 0x77 && line.key == "ERR_ITEM_MAX_LIMIT_CATEGORY_COUNT_EXCEEDED_IS")
}

/// `DONT_REPORT`'s pass through `0x808200`: the repeat tests keep their reason, pair and time with
/// our player present (`0x80834b`, `0x8083eb`-`0x808448`) before the handler's early end (`0x80844d`).
pub(crate) fn note_dont_report(world: &mut World, spell_id: u32, reason: u8) {
    let present = world
        .query_filtered::<(), (With<ObjectStore>, With<SelfPlayer>)>()
        .iter(world)
        .next()
        .is_some();
    let auto_ranged = world
        .get_resource::<crate::spell::AutoRepeatActive>()
        .and_then(|a| a.ranged());
    if let (true, Some(mut last)) = (present, world.get_resource_mut::<LastFailure>()) {
        last.repeats_now(spell_id, reason, auto_ranged);
    }
}

/// Show `fail` from a world step: a handler's refusal in its turn. Whether the display took its silent exit (`0x8086ff`).
pub(crate) fn show_refusal(world: &mut World, fail: CastFail) -> bool {
    if let Some(mut seen) = world.get_resource_mut::<RefusalsSeen>() {
        seen.0.push(fail);
    }
    let mut vm = world
        .get_non_send_resource::<UiScript>()
        .map(UiScript::share);
    let reads = vm.as_ref().map(UiScript::share);
    let (quiet, logged, line) = match world.run_system_cached_with(resolve_refusal, (fail, reads)) {
        Ok(shown) => shown,
        Err(e) => {
            warn!("ui_action: a cast refusal was not shown: {e}");
            (false, None, None)
        }
    };
    // The line's sound and event inside the refusal (`0x808200` -> `0x5216f0`).
    if let (Some(vm), Some(line)) = (vm.as_mut(), line) {
        super::show_at_step(world, vm, "ui_action", line);
    }
    // `0x808200` shows the line, then logs the spell failure with its text (`0x751ad0`), in turn
    // behind the line.
    if let Some(reason) = logged {
        #[cfg(test)]
        if let Some(mut seen) = world.get_resource_mut::<FailuresLogged>() {
            seen.0.push((fail.spell_id, reason.clone()));
        }
        let spell = fail.spell_id;
        match world.get_resource_mut::<crate::ui_script::live::UiEvents>() {
            Some(mut ui) => {
                ui.world(move |world| crate::combat_log::spell_fail(world, spell, reason))
            }
            None => crate::combat_log::spell_fail(world, spell, reason),
        }
    }
    quiet
}

/// The spell failures handed to the combat log, in order, for tests that run without it.
#[cfg(test)]
#[derive(Resource, Default)]
pub(crate) struct FailuresLogged(pub(crate) Vec<(u32, String)>);

/// [`show_refusal`]'s reads over the engine's state, `script` a handle on the VM for its strings.
fn resolve_refusal(
    In((fail, script)): In<(CastFail, Option<UiScript>)>,
    mut waits: Option<NonSendMut<crate::items::RecordWaits>>,
    show: Option<CastFailShow>,
) -> Refused {
    let Some(mut show) = show else {
        return (false, None, None);
    };
    match waits.as_deref_mut() {
        Some(waits) => show.show(script.as_ref(), fail, waits),
        None => show.show(script.as_ref(), fail, &mut ()),
    }
}

/// `0x808200`'s tail's unit lookup (`0x808b5e`): the streamed object at `guid` carries the unit
/// type bit `0x8`; a missing or non-unit caster skips the end and the finish (`0x808b68`).
pub(crate) fn refusal_unit_present(world: &World, guid: u64) -> bool {
    if guid == 0 {
        return false;
    }
    let Some(entity) = world
        .get_resource::<crate::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied())
    else {
        return false;
    };
    world
        .get::<crate::net::ObjectStore>(entity)
        .is_some_and(|s| s.0.is_unit())
}

/// `0x808325`-`0x808334`: our active player gets the spell's school fizzle sound on any refusal but `DONT_REPORT`.
pub(crate) fn play_refusal_fizzle(world: &mut World, spell_id: u32) {
    let Some(guid) = world.get_resource::<SelfGuid>().and_then(|g| g.0) else {
        return;
    };
    let Some(entity) = world
        .get_resource::<crate::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied())
    else {
        return;
    };
    if world.get::<crate::net::ObjectStore>(entity).is_none() {
        return;
    }
    let sound_id = world.get_resource::<Spells>().and_then(|s| {
        s.catalog
            .get(spell_id)
            .and_then(|d| s.catalog.fizzle_sound(d))
    });
    let Some(sound_id) = sound_id else {
        return;
    };
    if let Some(mut messages) = world.get_resource_mut::<Messages<crate::net::ServerSoundMessage>>()
    {
        messages.write(crate::net::ServerSoundMessage {
            kind: crate::net::ServerSoundKind::ObjectSound { pushed: false },
            sound_id,
            source: Some(entity),
        });
    }
}

/// The auto-repeat cells a refusal reads: the running repeat (`[0xd397d0]`) and the auto-ranged spell (`[0xd397cc]`), read before a handler clears them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RepeatState {
    pub(crate) repeat: Option<u32>,
    pub(crate) ranged: Option<u32>,
}

impl RepeatState {
    /// The cells as they stand now.
    pub(crate) fn read(world: &World) -> Self {
        world
            .get_resource::<crate::spell::AutoRepeatActive>()
            .map_or(Self::default(), |a| Self {
                repeat: a.0,
                ranged: a.1,
            })
    }
}

/// Whether `reason` (shared numbering) is one of `wire`'s 12340 reasons.
fn shared_reason(reason: u8, wire: &[u8]) -> bool {
    wire.iter()
        .any(|&w| benilla_protocol::messages::wotlk_cast_fail_shared(w) == reason)
}

/// The reasons whose failure ends the ranged mode (`0x808376`-`0x808385`).
const RANGED_MODE_WIRE: [u8; 7] = [0x2f, 0x34, 0x35, 0x36, 0x61, 0x80, 0x86];
/// The auto-ranged failure reasons that cancel the repeat even under `resetCooldown` (`0x8083aa`-`0x8083b9` -> `0x8083c0`-`0x8083c6`).
const AUTO_RANGED_FATAL_WIRE: [u8; 11] = [
    0x0b, 0x0c, 0x17, 0x1c, 0x1d, 0x1e, 0x1f, 0x34, 0x61, 0x80, 0x86,
];
/// The reasons that also call the ranged mode's end after the cancel (`0x8083cb`-`0x8083e6`).
const CANCEL_RANGED_AFTER_WIRE: [u8; 7] = [0x1d, 0x34, 0x35, 0x36, 0x61, 0x80, 0x86];

/// Whether the active player object exists (`0x4d3790`, `0x808346`).
fn active_player_present(world: &mut World) -> bool {
    world
        .query_filtered::<(), (With<ObjectStore>, With<SelfPlayer>)>()
        .iter(world)
        .next()
        .is_some()
}

/// Our player's entity, the unit the ranged mode ends on (`0x8083e4`).
fn self_entity(world: &World) -> Option<Entity> {
    let guid = world.get_resource::<SelfGuid>().and_then(|g| g.0)?;
    world
        .get_resource::<crate::net::GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied())
}

/// `0x72afe0`: the active player's ranged mode ends (the nock latch and the nocked ammo drop).
fn cancel_ranged_mode(world: &mut World) {
    let Some(entity) = self_entity(world) else {
        return;
    };
    if let Ok(mut e) = world.get_entity_mut(entity) {
        e.remove::<(
            crate::creature_anim::AutoRepeatArmed,
            crate::creature_anim::RangedHold,
            crate::creature_anim::NockedAmmo,
            crate::creature_anim::NockLatch,
        )>();
    }
}

/// `0x807560` with its send: `CMSG_CANCEL_AUTO_REPEAT`, the ranged mode's end, `spell_id`'s other pending records cancelled through `0x806440` (`0x806200`, reason `0x1b`), the repeat cleared and `STOP_AUTOREPEAT_SPELL`; `current` is left to its own display.
fn clear_repeat_with_cancel(world: &mut World, spell_id: u32, current: Option<(u32, u8)>) {
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(crate::net::ClientCommand::CancelAutoRepeat);
    }
    cancel_ranged_mode(world);
    let me = world.get_resource::<SelfGuid>().and_then(|g| g.0);
    let records: Vec<_> = world
        .get_resource_mut::<crate::spell::PendingCast>()
        .map_or_else(Vec::new, |mut pending| {
            pending.release_spell_except(spell_id, current)
        });
    if !records.is_empty() {
        let records: Vec<_> = records
            .into_iter()
            .map(|r| {
                let unit = if r.pet { r.caster } else { me.unwrap_or(0) };
                (r, unit)
            })
            .collect();
        crate::spell::cancel_records(world, &records, 0x1b, true);
    }
    let (_, stop) = match world.get_resource_mut::<crate::spell::AutoRepeatActive>() {
        Some(mut a) => {
            let held = a.0.take().is_some();
            (held, held && a.1.is_none())
        }
        None => (false, false),
    };
    if stop {
        if let Some(mut ui) = world.get_resource_mut::<crate::ui_script::live::UiEvents>() {
            ui.fire("STOP_AUTOREPEAT_SPELL", Vec::new());
        }
        crate::ui_script::live::fire_handler_events(world);
    }
}

/// `0x808200`'s repeat arms before its line: `0x808234`-`0x808304` cancels a repeating spell holding `AttributesEx3 0x400000` on not-ready or in-progress; `0x808360`-`0x8083e6` cancels the repeat when the refused spell is the running one and ends the ranged mode for the ranged reasons on any other spell; `reset_cooldown` is 12340's argument (true from `0x809bcd`, false locally).
pub(crate) fn cancel_repeat_on_refusal(
    world: &mut World,
    spell_id: u32,
    reason: u8,
    state: RepeatState,
    reset_cooldown: bool,
    cursor_record: bool,
    current: Option<(u32, u8)>,
) {
    // `0x808234`-`0x808304`: the repeat spell's row holds `AttributesEx3 0x400000`.
    let mut repeat = state.repeat;
    if let Some(cached) = repeat {
        if shared_reason(reason, &[0x43, 0x69])
            && world
                .get_resource::<Spells>()
                .and_then(|s| s.catalog.get(cached))
                .is_some_and(|d| d.casting_cancels_autorepeat())
        {
            if let Some(net) = world.get_resource::<NetCommands>() {
                let _ = net.0.send(crate::net::ClientCommand::CancelCast {
                    spell_id: cached,
                    count: 0,
                });
            }
            clear_repeat_with_cancel(world, cached, current);
            repeat = None;
        }
    }
    // `0x808346`: the arms below need the active player object.
    if !active_player_present(world) {
        return;
    }
    // `0x808360`-`0x8083e6`: the targeting record compares its spell alone; the repeating spell's record cancels the repeat; another spell's ranged reasons end the ranged mode.
    let mut auto_repeat = false;
    let mut ranged_mode = false;
    if cursor_record {
        auto_repeat = repeat == Some(spell_id);
    } else if repeat == Some(spell_id) {
        auto_repeat = true;
    } else {
        ranged_mode = shared_reason(reason, &RANGED_MODE_WIRE);
    }
    if auto_repeat {
        let cancel = reason != cast_fail::DONT_REPORT;
        let mut check = true;
        if state.ranged == Some(spell_id) && reset_cooldown {
            check = shared_reason(reason, &AUTO_RANGED_FATAL_WIRE);
        }
        if check && cancel {
            clear_repeat_with_cancel(world, spell_id, current);
            if shared_reason(reason, &CANCEL_RANGED_AFTER_WIRE) {
                cancel_ranged_mode(world);
            }
        }
    } else if ranged_mode {
        cancel_ranged_mode(world);
    }
}

/// A local refusal's display and cast end (`0x808200`): the line and log first, then, with a
/// record, `DONT_REPORT`'s early return (`0x80844d`) or the wire reason through `0x7fecc0`
/// (`0x808b75`) when the record's caster resolves to a unit (`0x808b5e`).
pub(crate) fn show_refusal_edge(
    world: &mut World,
    fail: CastFail,
    tail: Option<crate::ui_cast::RefusalTail>,
) {
    const DONT_REPORT: u8 = cast_fail::DONT_REPORT;
    let current = tail.map(|t| (fail.spell_id, t.count));
    let cursor_record = tail.is_some_and(|t| {
        let spells = world.get_resource::<Spells>();
        let active = world.get_resource::<SelfGuid>().and_then(|g| g.0);
        world
            .get_resource::<crate::spell::SpellTargeting>()
            .is_some_and(|g| {
                g.is_cursor_record(t.caster, fail.spell_id, t.count, spells, active)
            })
    });
    cancel_repeat_on_refusal(
        world,
        fail.spell_id,
        fail.reason,
        RepeatState::read(world),
        false,
        cursor_record,
        current,
    );
    if fail.reason != DONT_REPORT {
        play_refusal_fizzle(world, fail.spell_id);
    }
    let quiet = if fail.reason == DONT_REPORT {
        note_dont_report(world, fail.spell_id, fail.reason);
        false
    } else {
        show_refusal(world, fail)
    };
    let Some(tail) = tail else {
        return;
    };
    if !refusal_unit_present(world, tail.caster) {
        return;
    }
    let reason = if quiet || fail.reason == DONT_REPORT {
        DONT_REPORT
    } else {
        fail.reason
    };
    crate::ui_cast::apply_edge(
        world,
        crate::ui_cast::CastBarEdge::Failed {
            caster: tail.caster,
            spell_id: fail.spell_id,
            cast_count: tail.count,
            reason,
        },
    );
}

/// `0x808200` for our own failure: the line, then the cast's end on the wire reason, or on `DONT_REPORT` (wire 27) when the display took its silent exit (`0x808705`, `0x808b6c`).
pub(crate) fn refuse_then_end(world: &mut World, fail: CastFail, caster: u64, cast_count: u8) {
    const DONT_REPORT: u8 = cast_fail::DONT_REPORT;
    let quiet = show_refusal(world, fail);
    let edge = crate::ui_cast::CastBarEdge::Failed {
        caster,
        spell_id: fail.spell_id,
        cast_count,
        reason: if quiet { DONT_REPORT } else { fail.reason },
    };
    match world.get_resource_mut::<crate::ui_script::live::UiEvents>() {
        Some(mut ui) => ui.cast_edge(edge),
        None => crate::ui_cast::apply_edge(world, edge),
    }
}

/// The refusals raised and not yet shown or shown so far, in order, taken: the waiting press
/// edges, the handler queue and the record of shown ones.
#[cfg(test)]
pub(crate) fn take_refusals(world: &mut World) -> Vec<CastFail> {
    let mut out = world
        .get_resource_mut::<RefusalsSeen>()
        .map(|mut s| std::mem::take(&mut s.0))
        .unwrap_or_default();
    if let Some(mut edges) = world.get_resource_mut::<crate::ui_cast::PressEdges>() {
        out.extend(edges.take_refusals());
    }
    if let Some(mut ui) = world.get_resource_mut::<crate::ui_script::live::UiEvents>() {
        out.extend(ui.take_refusals());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::LastFailure;

    /// `0x80840b`-`0x808448`: the same pair under 3000 ms repeats and keeps the time fresh; a
    /// new spell or reason is kept and shows; the go's reset (`0x80e759`) lets the pair show.
    #[test]
    fn the_repeat_test_keeps_its_pair_and_stamps_every_call() {
        let mut last = LastFailure::default();
        assert!(!last.repeats(133, 0x59, 10_000));
        assert!(last.repeats(133, 0x59, 11_000));
        assert!(
            last.repeats(133, 0x59, 13_500),
            "stamped by the hidden repeat"
        );
        assert!(!last.repeats(133, 0x59, 16_500), "exactly 3000 ms shows");
        assert!(!last.repeats(133, 0x2a, 16_600), "a new reason");
        assert!(!last.repeats(116, 0x2a, 16_700), "a new spell");
        assert!(last.repeats(116, 0x2a, 16_800));
        last.clear_spell();
        assert!(
            !last.repeats(116, 0x2a, 16_900),
            "the go zeroed the kept spell"
        );
        // The clock wraps as a `u32` does.
        let mut last = LastFailure::default();
        assert!(!last.repeats(133, 0x59, u32::MAX - 500));
        assert!(last.repeats(133, 0x59, 1_000));
    }

    /// `0x8083eb`-`0x808405`: the auto-ranged spell failing on its kept reason repeats at any time,
    /// either test making the repeat; another spell leaves the cell alone (`0x8083f4`); the clear
    /// (`0x7fe190`) lets the same reason show.
    #[test]
    fn the_auto_ranged_spells_reason_repeats_until_cleared() {
        const AUTO_SHOT: u32 = 75;
        let mut last = LastFailure::default();
        last.set_clock_ms(10_000);
        assert!(!last.repeats_now(AUTO_SHOT, 0x19, Some(AUTO_SHOT)));
        last.set_clock_ms(20_000);
        assert!(
            last.repeats_now(AUTO_SHOT, 0x19, Some(AUTO_SHOT)),
            "past 3 s the kept reason still repeats"
        );
        last.set_clock_ms(30_000);
        assert!(
            !last.repeats_now(AUTO_SHOT, 0x19, None),
            "not the auto-ranged spell: the timed test alone"
        );
        last.set_clock_ms(40_000);
        assert!(
            !last.repeats_now(133, 0x19, Some(AUTO_SHOT)),
            "another spell"
        );
        last.set_clock_ms(50_000);
        assert!(
            last.repeats_now(AUTO_SHOT, 0x19, Some(AUTO_SHOT)),
            "another spell left the reason kept"
        );
        last.clear_auto_ranged_reason();
        last.set_clock_ms(60_000);
        assert!(
            !last.repeats_now(AUTO_SHOT, 0x19, Some(AUTO_SHOT)),
            "cleared"
        );
        last.set_clock_ms(61_000);
        assert!(
            !last.repeats_now(AUTO_SHOT, 0x2a, Some(AUTO_SHOT)),
            "a new reason shows and is kept"
        );
        last.set_clock_ms(70_000);
        assert!(last.repeats_now(AUTO_SHOT, 0x2a, Some(AUTO_SHOT)));
    }

    /// `0x808325`-`0x808334`: our refusal plays the spell's school fizzle sound on the active player.
    #[test]
    fn the_refusal_fizzle_plays_the_school_sound_on_the_active_player() {
        use bevy::prelude::*;
        let mut world = World::new();
        world.init_resource::<Messages<crate::net::ServerSoundMessage>>();
        world.init_resource::<crate::net::GuidIndex>();
        world.insert_resource(crate::net::SelfGuid(Some(7)));
        let entity = world
            .spawn(crate::net::ObjectStore(
                benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_OBJECT_TYPE,
                    0x19,
                )]),
            ))
            .id();
        world
            .resource_mut::<crate::net::GuidIndex>()
            .0
            .insert(7, entity);
        let catalog = benilla_formats::SpellCatalog::from_displays(
            [(
                133u32,
                benilla_formats::SpellDisplay {
                    school_mask: 1,
                    ..Default::default()
                },
            )]
            .into_iter()
            .collect(),
        )
        .with_fizzle_sounds([Some(1103), None, None, None, None, None, None]);
        world.insert_resource(super::Spells {
            catalog,
            ..super::Spells::empty_for_tests()
        });
        // Through the refusal display (`0x808200`): the fizzle plays on the active player before the line.
        super::show_refusal_edge(&mut world, super::CastFail::local(133, 0x3c), None);
        let sounds: Vec<_> = world
            .resource_mut::<Messages<crate::net::ServerSoundMessage>>()
            .drain()
            .collect();
        assert_eq!(sounds.len(), 1);
        assert_eq!(sounds[0].sound_id, 1103);
        assert_eq!(sounds[0].source, Some(entity));
    }
}
