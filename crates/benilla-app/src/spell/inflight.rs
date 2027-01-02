//! The player's own cast state: the pending cast (`SPELLCAST` and the inflight id), the queued
//! on-next-swing strike, the running channel, the auto-repeat key, and the local abort on a move,
//! jump or Esc (the cast abort).

use std::time::{Duration, Instant};

use bevy::prelude::*;

use crate::frames::action::Spells;
use crate::units::creature_anim::{CastEvent, CastEventKind, Casting, PlaySeq};
use benilla_session::net::{ClientCommand, GuidIndex, NetCommands, SelfGuid};

/// The pending-spell list (`[0xaf5254]`): a record per sent attempt keyed by count, spell and caster, released by its answer alone (`0x805180`, `0x809af0`, `0x809c70`, `0x806200`) or the teardown (`0x807526`).
#[derive(Resource, Default)]
pub(crate) struct PendingCast {
    records: Vec<PendingRecord>,
    /// The `castCount` each cast attempt's record takes (`0x8050dc`-`0x8050ec`).
    counts: benilla_protocol::messages::CastCounter,
    /// Each count whose attempt went, sent or armed the cursor (`0x80d9b0`, `0x80da1a`).
    went: [u64; 4],
}

#[cfg(test)]
impl PendingCast {
    /// The newest record's spell, of any class.
    pub(crate) fn committed(&self) -> Option<u32> {
        self.records.last().map(|r| r.spell_id)
    }

    /// File a player record of `spell_id` with `count`, its caster unknown.
    pub(crate) fn arm(&mut self, spell_id: u32, count: u8) {
        self.file(PendingRecord::player(spell_id, count, 0));
    }
}

/// One pending-spell record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PendingRecord {
    pub(crate) spell_id: u32,
    /// The record's `castCount`, which its answer and its cancel name (`0x805180`, `0x8062de`).
    pub(crate) count: u8,
    /// The casting object (`[record+0x8]`): the player, the pet, or for an item use the item; 0 where the guid is not known.
    pub(crate) caster: u64,
    /// Sent by the pet's ladder: the player's own tests skip it.
    pub(crate) pet: bool,
    /// The entry of the item that started it, which the current-item test (`0x805fc0`) reads.
    pub(crate) item: Option<u32>,
    /// The unit it was cast at (`[record+0x30]`), 0 for none.
    pub(crate) target: u64,
}

impl PendingRecord {
    /// A record of the player's own cast.
    pub(crate) fn player(spell_id: u32, count: u8, caster: u64) -> Self {
        Self {
            spell_id,
            count,
            caster,
            pet: false,
            item: None,
            target: 0,
        }
    }
}

impl PendingCast {
    /// The `castCount` a new cast attempt's record takes: 1 to 255, never 0 (`0x80cda8`, `0x8050dc`).
    pub(crate) fn take_count(&mut self) -> u8 {
        let count = self.counts.take();
        self.went[usize::from(count / 64)] &= !(1 << (count % 64));
        count
    }

    /// The attempt that took `count` went: its own true return (`0x80d9b0`, `0x80da1a`).
    pub(crate) fn mark_went(&mut self, count: u8) {
        self.went[usize::from(count / 64)] |= 1 << (count % 64);
    }

    /// Whether the attempt that took `count` went, whatever its listeners did after.
    pub(crate) fn went(&self, count: u8) -> bool {
        self.went[usize::from(count / 64)] & (1 << (count % 64)) != 0
    }

    /// The `castCount` the next cast attempt takes, left untaken.
    pub(crate) fn next_count(&self) -> u8 {
        self.counts.peek()
    }

    /// File a sent attempt's record at the list's end.
    pub(crate) fn file(&mut self, record: PendingRecord) {
        self.records.push(record);
    }

    /// Every record, oldest first.
    pub(crate) fn records(&self) -> &[PendingRecord] {
        &self.records
    }

    /// A record of `spell_id` cast by `caster`, any caster for 0 (`0x805f60`): the attempt's pending bail. A record filed without its caster's guid matches any.
    pub(crate) fn listed_for(&self, spell_id: u32, caster: u64) -> bool {
        self.records
            .iter()
            .any(|r| r.spell_id == spell_id && (caster == 0 || r.caster == 0 || r.caster == caster))
    }

    /// Any record cast by `caster` (`0x805ef0`): the pet setter's modal test. A record filed without its caster's guid is the player's and never a pet's.
    pub(crate) fn caster_has(&self, caster: u64) -> bool {
        caster != 0 && self.records.iter().any(|r| r.caster == caster)
    }

    /// The newest record of the player's own, the one its cancel and its ring name.
    pub(crate) fn current(&self) -> Option<&PendingRecord> {
        self.records.iter().rev().find(|r| !r.pet)
    }

    /// Whether the player has any record pending.
    pub(crate) fn in_flight(&self) -> bool {
        self.current().is_some()
    }

    /// The record an answer names by spell and `castCount` (`0x805180`).
    pub(crate) fn find(&self, spell_id: u32, count: u8) -> Option<&PendingRecord> {
        self.records
            .iter()
            .find(|r| r.spell_id == spell_id && r.count == count)
    }

    /// The answer's release of the record it names (`0x805180`); a record of another spell or count stays.
    pub(crate) fn release(&mut self, spell_id: u32, count: u8) -> Option<PendingRecord> {
        let at = self
            .records
            .iter()
            .position(|r| r.spell_id == spell_id && r.count == count)?;
        Some(self.records.remove(at))
    }

    /// Release the record of `spell_id` and `count` cast by `caster` (`0x805180`'s three-key match, then
    /// `0x805100`): an answer to a unit's cast releases that unit's record alone, never one filed for
    /// the player without a guid.
    pub(crate) fn release_of(
        &mut self,
        spell_id: u32,
        count: u8,
        caster: u64,
    ) -> Option<PendingRecord> {
        let at = self.records.iter().position(|r| {
            caster != 0 && r.spell_id == spell_id && r.count == count && r.caster == caster
        })?;
        Some(self.records.remove(at))
    }

    /// Release every record cast by `caster`, oldest first (`0x806390`'s walk); none for 0.
    pub(crate) fn release_caster(&mut self, caster: u64) -> Vec<PendingRecord> {
        if caster == 0 {
            return Vec::new();
        }
        self.release_where(|r| r.caster == caster)
    }

    /// Release every record of `spell_id`, oldest first (`0x806440`'s walk).
    #[cfg(test)]
    pub(crate) fn release_spell(&mut self, spell_id: u32) -> Vec<PendingRecord> {
        self.release_where(|r| r.spell_id == spell_id)
    }

    /// Release every record of `spell_id` but `except`, oldest first (`0x806440`, leaving the record a refusal displays to its own display).
    pub(crate) fn release_spell_except(
        &mut self,
        spell_id: u32,
        except: Option<(u32, u8)>,
    ) -> Vec<PendingRecord> {
        self.release_where(|r| r.spell_id == spell_id && except != Some((r.spell_id, r.count)))
    }

    /// Release every record cast at `target`, oldest first (`0x8063e0`'s walk); none for 0.
    pub(crate) fn release_target(&mut self, target: u64) -> Vec<PendingRecord> {
        if target == 0 {
            return Vec::new();
        }
        self.release_where(|r| r.target == target)
    }

    fn release_where(&mut self, pick: impl Fn(&PendingRecord) -> bool) -> Vec<PendingRecord> {
        let (out, keep) = std::mem::take(&mut self.records)
            .into_iter()
            .partition(|r| pick(r));
        self.records = keep;
        out
    }

    /// Release one record, the one a local cancel ended.
    pub(crate) fn release_record(&mut self, record: &PendingRecord) {
        if let Some(at) = self.records.iter().position(|r| r == record) {
            self.records.remove(at);
        }
    }

    /// Drop every record, answered or not; the `castCount` counter runs on (`0x807526`).
    fn clear(&mut self) {
        self.records.clear();
    }
}

/// The world's teardown empties the pending-spell list (`0x406510` -> `0x742bb0` -> `0x8073a0`, `0x807526`).
pub(crate) fn clear_on_world_leave(world: &mut World) {
    if let Some(mut pending) = world.get_resource_mut::<PendingCast>() {
        pending.clear();
    }
}

/// The cast cancel (`0x806200`) of each released record: `CMSG_CANCEL_CAST` with its count when its unit has a cast time for it (`0x6d68d0` for the player, `0x71ad20` for a pet), started or not, or it is on-next-swing (`0x8062a6`-`0x8062fe`), the enchanting item's release (`0x806258`), the cast end (`0x806358`), the whole finish (`0x806366` -> `0x8054f0`: chain, release, gated selection), then the repeat stop where `stops_repeat` asks it (`0x8063c5`, `0x80646b` -> `0x806375`). A missing spell row ends nothing (`0x80622d`), and a caster that does not resolve to a unit skips the end and the finish (`0x806345`).
pub(crate) fn cancel_records(
    world: &mut World,
    records: &[(PendingRecord, u64)],
    wire_reason: u8,
    stops_repeat: bool,
) {
    let active = world.get_resource::<SelfGuid>().and_then(|g| g.0);
    let controlled = world
        .query_filtered::<&benilla_session::net::ObjectStore, With<benilla_session::net::SelfPlayer>>()
        .iter(world)
        .next()
        .and_then(|s| s.0.unit_pet_guid());
    for &(record, unit) in records {
        if world
            .get_resource::<Spells>()
            .is_some_and(|s| s.catalog.get(record.spell_id).is_none())
        {
            continue;
        }
        let entity = world.resource::<GuidIndex>().0.get(&unit).copied();
        let sends = world
            .get_resource::<Spells>()
            .and_then(|s| s.catalog.get(record.spell_id).map(|def| (s, def)))
            .is_some_and(|(spells, def)| {
                def.attributes & 0x404 != 0
                    || entity.is_some_and(|e| {
                        let mods = world.get_resource::<crate::spell::SpellModifiers>();
                        let level = crate::spell::unit_spell_level(
                            def,
                            world.get::<benilla_session::net::ObjectStore>(e),
                            world.get::<benilla_session::net::SelfPlayer>(e).is_some(),
                            world
                                .get_resource::<crate::frames::spellbook::SkillLines>()
                                .map(|s| &*s.catalog),
                            Some(&spells.catalog),
                            world.get_resource::<crate::items::Items>(),
                        );
                        spells.has_cast_time(def, level, !record.pet, mods.filter(|_| !record.pet))
                    })
            });
        if sends {
            if let Some(net) = world.get_resource::<NetCommands>() {
                let _ = net.0.send(ClientCommand::CancelCast {
                    spell_id: record.spell_id,
                    count: record.count,
                });
            }
        }
        let unit_present = crate::frames::action::refusal_unit_present(world, unit);
        if record.item.is_some() && record.caster != 0 {
            if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>()
            {
                ui.cast_edge(crate::frames::cast::CastBarEdge::CastItemCancelled(
                    record.caster,
                ));
            }
        }
        if let Some(e) = entity {
            let ended = world
                .get::<Casting>(e)
                .is_some_and(|c| c.ended_by(record.spell_id, record.count));
            if ended {
                world.entity_mut(e).remove::<Casting>();
                if Some(unit) == active {
                    crate::player::cast_track::cast_ended(world, record.spell_id);
                }
            }
            let seq = world.get_resource_or_init::<PlaySeq>().next();
            world.write_message(CastEvent {
                entity: e,
                spell_id: record.spell_id,
                kind: CastEventKind::Fail {
                    interrupt: false,
                    wire_reason,
                    ends_cast: ended,
                },
                cast_count: if ended { record.count } else { 0 },
                seq,
            });
        }
        if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
            if unit_present {
                // The end names the cancelled record's own spell and count (`0x7fee19`, `0x7fee2c`).
                ui.cast_edge(crate::frames::cast::CastBarEdge::Failed {
                    caster: unit,
                    spell_id: record.spell_id,
                    cast_count: record.count,
                    reason: benilla_protocol::messages::wotlk_cast_fail_shared(wire_reason),
                });
                // `0x806366` -> `0x8054f0`: the whole finish, chain, release and gated selection.
                ui.cast_edge(crate::frames::cast::CastBarEdge::RefusalFinish(
                    crate::spell::RefusalFinish {
                        spell_id: record.spell_id,
                        cast_count: record.count,
                        caster: unit,
                        unit: (Some(unit) != active).then_some(unit),
                        gate: crate::spell::finishes_for(active, controlled, Some(unit)),
                        target: record.target,
                    },
                ));
            }
            if stops_repeat {
                ui.cast_edge(crate::frames::cast::CastBarEdge::RecastStop);
            }
        }
    }
}

/// A spell of the ranged slot, `Attributes & 0x2`; one without a row is none (`0x8065e9`).
fn is_ranged(spells: &Spells, spell_id: u32) -> bool {
    spells
        .catalog
        .get(spell_id)
        .is_some_and(|d| d.attributes & 0x2 != 0)
}

/// Whether [`cancel_ranged_casts`] has a cast to cancel.
pub(crate) fn ranged_cast_pending(pending: Option<&PendingCast>, spells: Option<&Spells>) -> bool {
    pending
        .zip(spells)
        .is_some_and(|(p, s)| p.records().iter().any(|r| is_ranged(s, r.spell_id)))
}

/// The melee enter's cast walk (`0x806550`): every pending cast of a ranged spell, whoever casts it, ends through `0x806200` with reason `0x1b`, leaving a tradeskill repeat running (`0x8065f2`-`0x8065f9`).
pub(crate) fn cancel_ranged_casts(world: &mut World) {
    let me = world.get_resource::<SelfGuid>().and_then(|g| g.0);
    let records = world.resource_scope(|world, mut pending: Mut<PendingCast>| {
        let spells = world.get_resource::<Spells>();
        pending.release_where(|r| spells.is_some_and(|s| is_ranged(s, r.spell_id)))
    });
    if let Some(mut strike) = world.get_resource_mut::<QueuedMeleeSpell>() {
        for record in &records {
            strike.clear_record(record.spell_id, record.count);
        }
    }
    // The casting unit, as `cancel_casts_at` names it.
    let records: Vec<_> = records
        .into_iter()
        .map(|r| (r, if r.pet { r.caster } else { me.unwrap_or(0) }))
        .collect();
    cancel_records(world, &records, MELEE_START_REASON, false);
}

/// The melee enter's cancel reason (`0x8065f2`).
const MELEE_START_REASON: u8 = 0x1b;

/// The death's cast walk (`0x8063e0`): every pending cast aimed at `target`, whoever casts it, ends through `0x806200` with reason `0x6d`.
pub(crate) fn cancel_casts_at(world: &mut World, target: u64) {
    let Some(me) = world.get_resource::<SelfGuid>().and_then(|g| g.0) else {
        return;
    };
    let Some(mut pending) = world.get_resource_mut::<PendingCast>() else {
        return;
    };
    let records = pending.release_target(target);
    if let Some(mut strike) = world.get_resource_mut::<QueuedMeleeSpell>() {
        for record in &records {
            strike.clear_record(record.spell_id, record.count);
        }
    }
    // The casting unit (`[record+0x10]`): the pet for its casts, else the player, an item use's too.
    let records: Vec<_> = records
        .into_iter()
        .map(|r| (r, if r.pet { r.caster } else { me }))
        .collect();
    cancel_records(world, &records, TARGET_DEAD_REASON, true);
}

/// The death's cancel reason (`0x7292e1`), `TARGETS_DEAD`.
const TARGET_DEAD_REASON: u8 = 0x6d;

/// The pet setter's modal test and cancel (`0x5d6afb`-`0x5d6b24`): a record of the new head, a changed guid or an empty head cancels the handed guid's records (`0x806390`, reason `0x1b` at `0x8063c1`).
pub(crate) fn pet_setter_cancel(world: &mut World, changed: bool, handed: u64) {
    let head = world
        .get_resource::<crate::frames::pet::PetList>()
        .and_then(|l| l.head());
    let Some(mut pending) = world.get_resource_mut::<PendingCast>() else {
        return;
    };
    if !pending.caster_has(head.unwrap_or(0)) {
        return;
    }
    if !changed && head.is_some_and(|h| h != 0) {
        return;
    }
    let records: Vec<_> = pending
        .release_caster(handed)
        .into_iter()
        .map(|r| (r, handed))
        .collect();
    cancel_records(world, &records, PET_CHANGE_REASON, true);
}

/// The pet setter's cancel reason (`0x8063c1`).
const PET_CHANGE_REASON: u8 = 0x1b;

/// Our queued on-next-swing spell (Heroic Strike, Cleave: `Attributes & 0x404`). The reference
/// keeps it in the inflight id, and a new cast nests around it (the nested-cast push and pop); this
/// second slot beside [`PendingCast`] gives the same observable.
///
/// No deadline: cleared, keyed on the id, by `SMSG_SPELL_GO` when the swing fires or by the failing
/// `SMSG_CAST_RESULT` and `SMSG_SPELL_FAILED_OTHER` vmangos sends when the melee slot dies. The
/// reference clears it on a matching `SMSG_CAST_RESULT` alone (its GO handler never touches it);
/// vmangos sends the OK result just before the GO (`Spell.cpp:3681`, `Spell.cpp:3715`). A re-arm
/// replaces it (the server's one `CURRENT_MELEE_SPELL`). Re-pressing the queued spell bails
/// silently; it un-queues through the StopAttack chain (the queued-cast cancel), which an
/// auto-repeat press also runs, or through Esc, which cancels it as the inflight spell
/// (`SpellStopCasting`).
#[derive(Resource, Default)]
pub(crate) struct QueuedMeleeSpell(Option<(u32, u8)>);

impl QueuedMeleeSpell {
    pub(crate) fn current(&self) -> Option<u32> {
        self.0.map(|(id, _)| id)
    }

    /// The queued strike's record `castCount`, which its cancel names (`0x8062de`).
    pub(crate) fn count(&self) -> Option<u8> {
        self.0.map(|(_, count)| count)
    }

    pub(crate) fn arm(&mut self, spell_id: u32, count: u8) {
        self.0 = Some((spell_id, count));
    }

    pub(crate) fn clear_if(&mut self, spell_id: u32) {
        if self.current() == Some(spell_id) {
            self.0 = None;
        }
    }

    /// The queued strike's record unlinked (`0x805100`): only the record of this spell and count.
    pub(crate) fn clear_record(&mut self, spell_id: u32, count: u8) {
        if self.0 == Some((spell_id, count)) {
            self.0 = None;
        }
    }
}

/// What the reference's one inflight id holds, joined from our two slots: the in-flight check and
/// the cast abort treat a cast and a queued strike alike.
///
/// A cast started over a queued strike pushes it into the save, so the cast comes first and the
/// first Esc takes it, the second the strike. Deviation: the reference's second Esc re-asserts the
/// strike from the save it never clears, where ours clears, because vmangos drops the melee slot on
/// the first cancel whatever its id (`HandleCancelCastOpcode`) and both clients converge on that
/// echo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Inflight {
    /// An ordinary cast, with a guard, a bar and a `Casting` to reap.
    Cast(u32),
    /// A queued on-next-swing strike: no bar and no [`Casting`], so a cancel is the wire message
    /// and the slot.
    Strike(u32),
}

impl Inflight {
    /// What a cancel names on the wire.
    pub(crate) fn spell_id(self) -> u32 {
        match self {
            Self::Cast(id) | Self::Strike(id) => id,
        }
    }
}

/// The reference's inflight slot from our two. `started` is the self [`Casting`] spell id, which
/// covers a started cast that never armed the send guard.
pub(crate) fn inflight(
    pending: &PendingCast,
    queued_melee: &QueuedMeleeSpell,
    started: Option<u32>,
) -> Option<Inflight> {
    pending
        .current()
        .map(|r| r.spell_id)
        .or(started)
        .map(Inflight::Cast)
        .or_else(|| queued_melee.current().map(Inflight::Strike))
}

/// `InterruptFlags` bit 0x8 (`SpellRec+0x7c`): a combat start interrupts the cast (`0x80399b`).
const INTERRUPT_COMBAT: u32 = 0x8;
/// `ChannelInterruptFlags` bit 0x1000 (`SpellRec+0x84`): a combat start interrupts the channel (`0x803a25`).
const CHANNEL_INTERRUPT_COMBAT: u32 = 0x1000;

/// Whether a combat start interrupts our cast (`0x8038f0`): a pending record of ours whose spell
/// holds `InterruptFlags & 0x8`, else our `UNIT_CHANNEL_SPELL` holding `ChannelInterruptFlags &
/// 0x1000`. An uncataloged spell matches nothing, as a missing row does there.
pub(crate) fn cast_interrupted_by_combat(
    pending: Option<&PendingCast>,
    channel_spell: u32,
    spells: Option<&Spells>,
) -> bool {
    let row = |id: u32| spells.and_then(|s| s.catalog.get(id));
    let cast = pending.is_some_and(|p| {
        p.records().iter().any(|r| {
            !r.pet && row(r.spell_id).is_some_and(|d| d.interrupt_flags & INTERRUPT_COMBAT != 0)
        })
    });
    cast || (channel_spell != 0
        && row(channel_spell)
            .is_some_and(|d| d.channel_interrupt_flags & CHANNEL_INTERRUPT_COMBAT != 0))
}

/// Slack past the named channel end, so a lost `MSG_CHANNEL_UPDATE(0)` cannot pin the ring on.
const CHANNEL_SLACK: Duration = Duration::from_secs(2);

/// Our running channel, as the client keeps it: `IsCurrentAction` keeps a channeled spell's button
/// checked while it runs. `MSG_CHANNEL_UPDATE(0)` ends it, finished or interrupted.
#[derive(Resource, Default)]
pub(crate) struct ActiveChannel(Option<(u32, Instant)>);

impl ActiveChannel {
    pub(crate) fn current(&self, now: Instant) -> Option<u32> {
        self.0
            .filter(|&(_, until)| now < until)
            .map(|(spell, _)| spell)
    }

    /// `MSG_CHANNEL_START`.
    pub(crate) fn start(&mut self, spell_id: u32, duration_ms: u32, now: Instant) {
        self.0 = Some((
            spell_id,
            now + Duration::from_millis(u64::from(duration_ms)) + CHANNEL_SLACK,
        ));
    }

    /// `MSG_CHANNEL_UPDATE`: 0 ends the channel, anything else re-times it (pushback shortens).
    pub(crate) fn update(&mut self, remaining_ms: u32, now: Instant) {
        if remaining_ms == 0 {
            self.0 = None;
        } else if let Some((_, until)) = &mut self.0 {
            *until = now + Duration::from_millis(u64::from(remaining_ms)) + CHANNEL_SLACK;
        }
    }
}

/// The live auto-repeat spell, as the client keeps it: set at cast send for `AttributesEx2 & 0x20`,
/// cleared by `SMSG_CANCEL_AUTO_REPEAT` and a matching cast failure. `IsAutoRepeatAction` and the
/// button flash read it; the sticky `creature_anim::AutoRepeatArmed` is the idle gate.
///
/// The reference's auto-repeating spell (`[0xd397d0]`, `0x800a00`), then its auto-ranged-combat
/// spell (`[0xd397cc]`, `0x7fe140`), which only the auto-ranged combat mode sets. Each cell's write
/// signals only while the other is empty (`0x800a0e`, `0x7fe14e`, the cancel's `0x8075f4`): a new
/// spell `START_AUTOREPEAT_SPELL`, a clear `STOP_AUTOREPEAT_SPELL`, fired in turn into the sink.
/// The third cell is a cancel in flight (`0x807560`): its spell and whether the record cancel's
/// handlers' turn has come (`0x8075e2`); `0x8075fb`'s clear runs after those handlers, so a press's
/// later reads see the repeat off while the handlers still read it on (`0x7fe130`).
#[derive(Resource, Default)]
pub(crate) struct AutoRepeatActive(
    pub Option<u32>,
    pub Option<u32>,
    pub(crate) Option<(u32, bool)>,
);

impl AutoRepeatActive {
    /// Set the spell (`0x800a00`): a new one signals the start while no auto-ranged spell is set;
    /// the same one returns false (`0x800a0c`), leaving the melee mode alone.
    pub(crate) fn set(
        &mut self,
        spell_id: u32,
        sink: &mut dyn crate::frames::action::signals::SignalSink,
    ) -> bool {
        if self.0 == Some(spell_id) {
            return false;
        }
        self.0 = Some(spell_id);
        if self.1.is_none() {
            sink.signal("START_AUTOREPEAT_SPELL");
        }
        true
    }

    /// Clear it (`0x807560`): a held spell signals the stop while no auto-ranged spell is set.
    /// Whether one was held.
    #[cfg(test)]
    pub(crate) fn clear(
        &mut self,
        sink: &mut dyn crate::frames::action::signals::SignalSink,
    ) -> bool {
        let held = self.0.take().is_some();
        if held && self.1.is_none() {
            sink.signal("STOP_AUTOREPEAT_SPELL");
        }
        held
    }

    /// The auto-ranged-combat spell (`0x7fe180`).
    pub(crate) fn ranged(&self) -> Option<u32> {
        self.1
    }

    /// Set or clear the auto-ranged-combat spell (`0x7fe140`): a change signals while no spell
    /// auto-repeats, the start for a spell, the stop for a clear.
    pub(crate) fn set_ranged(
        &mut self,
        spell_id: Option<u32>,
        sink: &mut dyn crate::frames::action::signals::SignalSink,
    ) {
        if self.1 == spell_id {
            return;
        }
        self.1 = spell_id;
        if self.0.is_none() {
            sink.signal(if spell_id.is_some() {
                "START_AUTOREPEAT_SPELL"
            } else {
                "STOP_AUTOREPEAT_SPELL"
            });
        }
    }
}

/// Every pending record of `spell_id` but `except` released and cancelled (`0x806440` ->
/// `0x806200`, reason `0x1b`).
pub(crate) fn cancel_auto_repeat_records(
    world: &mut World,
    spell_id: u32,
    except: Option<(u32, u8)>,
) {
    let me = world.get_resource::<SelfGuid>().and_then(|g| g.0);
    let records = {
        let Some(mut pending) = world.get_resource_mut::<PendingCast>() else {
            return;
        };
        pending.release_spell_except(spell_id, except)
    };
    if records.is_empty() {
        return;
    }
    let records: Vec<_> = records
        .into_iter()
        .map(|r| (r, if r.pet { r.caster } else { me.unwrap_or(0) }))
        .collect();
    cancel_records(world, &records, STOP_CANCEL_REASON, true);
}

fn auto_repeat_entity(world: &World) -> Option<Entity> {
    let guid = world.get_resource::<SelfGuid>().and_then(|g| g.0)?;
    world
        .get_resource::<GuidIndex>()
        .and_then(|i| i.0.get(&guid).copied())
}

/// `0x715ac0`, `0x72afe0`: the active player's casting repeat, ranged mode and nock drop.
pub(crate) fn end_ranged_mode(world: &mut World) {
    let Some(entity) = auto_repeat_entity(world) else {
        return;
    };
    if let Ok(mut e) = world.get_entity_mut(entity) {
        e.remove::<(
            crate::units::creature_anim::AutoRepeatArmed,
            crate::units::creature_anim::RangedHold,
            crate::units::creature_anim::NockedAmmo,
            crate::units::creature_anim::NockLatch,
        )>();
    }
}

/// `0x8075e2` -> `0x806440` with the record-cancel handlers' turn marked: they still read the
/// repeat running (`0x7fe130`), while a cancel they invoke clears it (`0x8075fb`).
pub(crate) fn cancel_auto_repeat_records_started(
    world: &mut World,
    spell_id: u32,
    except: Option<(u32, u8)>,
) {
    if let Some(mut active) = world.get_resource_mut::<AutoRepeatActive>() {
        active.2 = Some((spell_id, true));
    }
    cancel_auto_repeat_records(world, spell_id, except);
}

/// `0x8075ea`-`0x80763c`: the record cancel's handlers have run; a cleared repeat ends the cancel
/// (`0x8075ea`), else it clears (`0x8075fb`) and `STOP_AUTOREPEAT_SPELL` fires unless an
/// auto-ranged spell is set (`0x8075f4`-`0x807609`), the melee leave waiting for the stop's
/// handlers (`0x807616`).
pub(crate) fn auto_repeat_finish(world: &mut World) {
    let stop = {
        let Some(mut active) = world.get_resource_mut::<AutoRepeatActive>() else {
            return;
        };
        active.2 = None;
        if active.0.is_none() {
            return;
        }
        active.0 = None;
        active.1.is_none()
    };
    if !stop {
        return;
    }
    if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
        ui.fire("STOP_AUTOREPEAT_SPELL", Vec::new());
        ui.cast_edge(crate::frames::cast::CastBarEdge::AutoRepeatMeleeLeave);
    }
}

/// `0x807616` -> `0x6d5f70`: a stop handler restarted the repeat.
pub(crate) fn auto_repeat_melee_leave(world: &mut World) {
    let restarted = world
        .get_resource::<AutoRepeatActive>()
        .is_some_and(|a| a.0.is_some());
    if restarted {
        crate::spell::auto_combat::melee_leave_now(world);
    }
}

/// The record cancel (`0x8075e2`) with the tail queued after its events ([`auto_repeat_finish`]).
pub(crate) fn cancel_auto_repeat_records_and_tail(
    world: &mut World,
    spell_id: u32,
    except: Option<(u32, u8)>,
) {
    cancel_auto_repeat_records_started(world, spell_id, except);
    schedule_auto_repeat_finish(world);
}

fn schedule_auto_repeat_finish(world: &mut World) {
    match world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
        Some(mut ui) => ui.cast_edge(crate::frames::cast::CastBarEdge::AutoRepeatFinish),
        None => auto_repeat_finish(world),
    }
}

/// The cancel's start (`0x807566`-`0x8075db`): the repeating spell, or none when no repeat runs or
/// a same-step cancel already waits.
fn begin_auto_repeat_cancel(active: &mut AutoRepeatActive) -> Option<u32> {
    let spell_id = active.0?;
    if matches!(active.2, Some((_, false))) {
        return None;
    }
    active.2 = Some((spell_id, false));
    Some(spell_id)
}

/// The cancel's tail after [`begin_auto_repeat_cancel`] (`0x8075e2`-`0x80763c`): the record cancel
/// and its handlers (`0x806440` -> `0x806200`), the `0x8075ea` recheck, the clear (`0x8075fb`),
/// `STOP_AUTOREPEAT_SPELL` (`0x807609`) and the melee leave (`0x807616`), one turn each with the
/// `World` lent; a world with no event queue runs them in place.
fn finish_auto_repeat_cancel(world: &mut World, spell_id: u32, except: Option<(u32, u8)>) {
    if world
        .get_resource::<crate::ui_host::script::live::UiEvents>()
        .is_some()
    {
        if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
            ui.cast_edge(crate::frames::cast::CastBarEdge::AutoRepeatRecords { spell_id, except });
            ui.cast_edge(crate::frames::cast::CastBarEdge::AutoRepeatFinish);
        }
        crate::ui_host::script::live::fire_handler_events(world);
        return;
    }
    cancel_auto_repeat_records_started(world, spell_id, except);
    auto_repeat_finish(world);
    auto_repeat_melee_leave(world);
}

/// The auto-repeat cancel (`0x807560`-`0x80763c`) for a world step: `except` leaves the refusing
/// cast's own record to its own display.
pub(crate) fn cancel_auto_repeat_world(
    world: &mut World,
    send: bool,
    except: Option<(u32, u8)>,
) -> bool {
    let Some(spell_id) = world
        .get_resource_mut::<AutoRepeatActive>()
        .and_then(|mut active| begin_auto_repeat_cancel(&mut active))
    else {
        return false;
    };
    if send {
        if let Some(net) = world.get_resource::<NetCommands>() {
            let _ = net.0.send(ClientCommand::CancelAutoRepeat);
        }
    }
    end_ranged_mode(world);
    finish_auto_repeat_cancel(world, spell_id, except);
    true
}

/// The auto-repeat cancel (`0x807560`-`0x80763c`) for a press: `sink` carries its record cancel
/// and tail in turn with the press's other edges.
pub(crate) fn press_cancel_auto_repeat(
    send: bool,
    entity: Option<Entity>,
    auto_repeat: &mut AutoRepeatActive,
    commands: &mut Commands,
    net: Option<&NetCommands>,
    sink: &mut dyn crate::frames::action::signals::SignalSink,
) -> bool {
    let Some(spell_id) = begin_auto_repeat_cancel(auto_repeat) else {
        return false;
    };
    if send {
        if let Some(net) = net {
            let _ = net.0.send(ClientCommand::CancelAutoRepeat);
        }
    }
    press_cancel_tail(spell_id, entity, commands, sink);
    true
}

/// [`press_cancel_auto_repeat`] for a step whose earlier sends wait on `commands`: its own send goes
/// out behind them.
pub(crate) fn queue_cancel_auto_repeat(
    entity: Option<Entity>,
    auto_repeat: &mut AutoRepeatActive,
    commands: &mut Commands,
    sink: &mut dyn crate::frames::action::signals::SignalSink,
) {
    let Some(spell_id) = begin_auto_repeat_cancel(auto_repeat) else {
        return;
    };
    commands.queue(|world: &mut World| {
        if let Some(net) = world.get_resource::<NetCommands>() {
            let _ = net.0.send(ClientCommand::CancelAutoRepeat);
        }
    });
    press_cancel_tail(spell_id, entity, commands, sink);
}

/// The press's cancel past its send: the ranged mode's end, then the record cancel and its tail.
fn press_cancel_tail(
    spell_id: u32,
    entity: Option<Entity>,
    commands: &mut Commands,
    sink: &mut dyn crate::frames::action::signals::SignalSink,
) {
    if let Some(e) = entity {
        commands.entity(e).remove::<(
            crate::units::creature_anim::AutoRepeatArmed,
            crate::units::creature_anim::RangedHold,
            crate::units::creature_anim::NockedAmmo,
            crate::units::creature_anim::NockLatch,
        )>();
    }
    if !sink.cancel_auto_repeat_records(spell_id, None) {
        // A sink with no event queue runs the same cancel and tail once its commands apply.
        commands.queue(move |world: &mut World| {
            finish_auto_repeat_cancel(world, spell_id, None);
        });
    }
}

/// The per-spell movement gates of the local self-cancel, tested. The move keybinds' dispatcher
/// cancels on mask `0x10f0` (forward, back, strafe, autorun; not turn or pitch) and the jump verb
/// likewise, both calling the cast abort for `CMSG_CANCEL_CAST` and the cast's end events.
pub(crate) const SPELL_INTERRUPT_MOVEMENT: u32 = 0x1; // SpellRec+0x7c InterruptFlags (SPELL_INTERRUPT_FLAG_MOVEMENT)
const CHANNEL_INTERRUPT_MOVING: u32 = 0x8; // SpellRec+0x84 ChannelInterruptFlags (AURA_INTERRUPT_MOVING_CANCELS)

/// The wire reason the movement cancel ends the cast with (`0x8066ce`): `INTERRUPTED`.
const MOVE_CANCEL_REASON: u8 = 0x28;
/// The reason Esc (`0x809aa8`) and the controls clear (`0x5194cc` -> `0x8063c1`) cancel with: `FAILED_QUIET` (`0x7fee0f`).
const STOP_CANCEL_REASON: u8 = 0x1b;

/// What asked [`SelfCancel`] to cancel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CancelBy {
    Esc,
    Moved,
    Controls,
}

/// What the cancels read and write: the move verbs' and the Esc cancel, each a script call
/// (`SpellStopCasting`) and lands in call order ([`crate::ui_host::script_calls`]).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SelfCancel<'w, 's> {
    pending: ResMut<'w, PendingCast>,
    queued_melee: ResMut<'w, QueuedMeleeSpell>,
    channel: Res<'w, ActiveChannel>,
    auto_repeat: ResMut<'w, AutoRepeatActive>,
    /// The cancel's bar end, fired by the caller inside the press (`0x806200`).
    pub(crate) press: crate::frames::cast::PressSignals<'w>,
    spells: Option<Res<'w, Spells>>,
    mods: Option<Res<'w, crate::spell::SpellModifiers>>,
    // The cast-time test's spell rank: the skill lines and the worn weapons' templates.
    skill_lines: Option<Res<'w, crate::frames::spellbook::SkillLines>>,
    items: Option<Res<'w, crate::items::Items>>,
    stores: Query<'w, 's, &'static benilla_session::net::ObjectStore>,
    net: Res<'w, NetCommands>,
    self_guid: Res<'w, SelfGuid>,
    index: Res<'w, GuidIndex>,
    casting: Query<'w, 's, &'static Casting>,
    cast_events: MessageWriter<'w, CastEvent>,
    play_seq: ResMut<'w, PlaySeq>,
    pub(crate) ecs: Commands<'w, 's>,
}

impl SelfCancel<'_, '_> {
    /// `SpellStopCasting()`, the ESC chain's cast rung.
    pub(crate) fn stop_casting(&mut self) {
        self.cancel(CancelBy::Esc);
    }

    /// A move verb's cast abort inside its call (`0x5faa40` -> `0x806620` -> `0x806200`, then the
    /// channel's at `0x5faac0`).
    pub(crate) fn cancel_by_movement(&mut self) {
        self.cancel(CancelBy::Moved);
    }

    /// The client-controls clear's cancel of our casts (`0x5194cc` -> `0x809ac0` -> `0x806390`): each ends through `0x806200` with its send set, as Esc's cast rung does, with no auto-repeat rung and no interrupt-flag test.
    pub(crate) fn cancel_player_spells(&mut self) {
        self.cancel(CancelBy::Controls);
    }

    /// The client's local cancel on a move, jump or Esc mid-cast (the cast abort):
    ///
    /// - Esc first stops a running auto-repeat (`SpellStopCasting`), and that spends the press; the
    ///   cast survives to the next one.
    /// - The cast: `CMSG_CANCEL_CAST` where it has a cast time or is on-next-swing (`0x8062a8`-`0x8062b6`), `Casting` reaped, the cast ended by its caller's reason ([`CastBarEdge::Cancelled`]); only a move tests `InterruptFlags`.
    /// - The channel, on movement only: `CMSG_CANCEL_CHANNELLING` and nothing local; the bar and
    ///   [`ActiveChannel`] close on `MSG_CHANNEL_UPDATE(0)`. Esc cannot stop a channel: the Esc cancel
    ///   never calls the channel's, and the inflight id is 0 mid-channel.
    ///
    /// 12340's cancel (`0x806200`) ends the cast itself (`0x7fecc0`), ahead of the `SMSG_SPELL_FAILURE` echo the bar ignores.
    fn cancel(&mut self, by: CancelBy) {
        let Self {
            pending,
            queued_melee,
            auto_repeat,
            channel,
            press,
            spells,
            mods,
            skill_lines,
            items,
            stores,
            net,
            self_guid,
            index,
            casting,
            cast_events,
            play_seq,
            ecs,
        } = self;
        let (pending, queued_melee, auto_repeat) = (
            pending.as_mut(),
            queued_melee.as_mut(),
            auto_repeat.as_mut(),
        );
        let now = Instant::now();
        let self_e = self_guid.0.as_ref().and_then(|g| index.0.get(g)).copied();
        let moved = by == CancelBy::Moved;
        let reason = if moved {
            MOVE_CANCEL_REASON
        } else {
            STOP_CANCEL_REASON
        };
        // Esc stops one thing, auto-repeat first.
        let esc = by == CancelBy::Esc;
        let esc = if esc && auto_repeat.0.is_some() {
            if *benilla_session::net::CAST_TRACE {
                info!("cast-trace: LOCAL auto-repeat self-cancel (esc), CMSG_CANCEL_AUTO_REPEAT_SPELL");
            }
            crate::units::creature_anim::cancel_auto_repeat_local(
                self_e,
                auto_repeat,
                ecs,
                net,
                &mut *press,
            );
            false // the press is spent
        } else {
            esc
        };
        let forced = esc || by == CancelBy::Controls;
        if !forced && !moved {
            return;
        }
        let flags_open = |pick: fn(&benilla_formats::SpellDisplay) -> bool, spell_id: u32| {
            // An uncataloged spell cancels, as the server interrupts any ordinary cast.
            spells
                .as_ref()
                .and_then(|s| s.catalog.get(spell_id))
                .is_none_or(pick)
        };
        // The cast abort treats a cast and a queued strike alike; only the local teardown differs.
        // An unlisted held cast still cancels: 12340 hands `0x806200` a null pending cast there.
        let started = self_e.and_then(|e| casting.get(e).ok()).map(|c| c.spell_id);
        if let Some(slot) = inflight(pending, queued_melee, started) {
            let spell_id = slot.spell_id();
            // Movement tests `InterruptFlags`, which spares a queued strike: Heroic Strike 78,
            // Cleave 845 and Raptor Strike 2973 ship 0 (Fireball `0xf`).
            if forced
                || flags_open(
                    |d| d.interrupt_flags & SPELL_INTERRUPT_MOVEMENT != 0,
                    spell_id,
                )
            {
                if *benilla_session::net::CAST_TRACE {
                    info!("cast-trace: LOCAL self-cancel — {slot:?} ({by:?}), CMSG_CANCEL_CAST");
                }
                // The cancel names the cancelled record's own count (`0x8062de`).
                let count = match slot {
                    Inflight::Cast(_) => pending
                        .current()
                        .filter(|r| r.spell_id == spell_id)
                        .map(|r| r.count)
                        .or_else(|| {
                            self_e
                                .and_then(|e| casting.get(e).ok())
                                .map(|c| c.cast_count)
                        })
                        .unwrap_or(0),
                    Inflight::Strike(_) => queued_melee.count().unwrap_or(0),
                };
                // The cast's item releases the trade's enchanting item ahead of the send (`0x806258`): an item record's caster is the item (`0x80624d`).
                let item = match slot {
                    Inflight::Cast(_) => pending
                        .current()
                        .filter(|r| r.spell_id == spell_id && r.item.is_some())
                        .map(|r| r.caster),
                    Inflight::Strike(_) => None,
                };
                press.cast_item_cancelled(item);
                // An instant ends here alone; an uncataloged spell sends, as above.
                let sends = spells.as_ref().is_none_or(|spells| {
                    spells.catalog.get(spell_id).is_none_or(|def| {
                        let store = self_e.and_then(|e| stores.get(e).ok());
                        let level = crate::spell::unit_spell_level(
                            def,
                            store,
                            true,
                            skill_lines.as_deref().map(|s| &*s.catalog),
                            Some(&spells.catalog),
                            items.as_deref(),
                        );
                        def.attributes & 0x404 != 0
                            || spells.has_cast_time(def, level, true, mods.as_deref())
                    })
                });
                if sends {
                    let _ = net.0.send(ClientCommand::CancelCast { spell_id, count });
                }
                match slot {
                    Inflight::Cast(_) => {
                        let record = pending
                            .current()
                            .filter(|r| r.spell_id == spell_id)
                            .copied();
                        if let Some(record) = record {
                            pending.release_record(&record);
                        }
                        // The cancel ends the cast by its caller's reason, then `STOP` (`0x806200`, `0x806349` -> `0x7fedd0`).
                        // Esc and the controls clear stop a craft repeat (`0x809aac`, `0x8063c5`); a move's cancel does not (`0x8066d2`).
                        if let Some(caster) = self_guid.0 {
                            let (recorded, count) =
                                record.map_or((spell_id, count), |r| (r.spell_id, r.count));
                            // `0x806366` -> `0x8054f0`: the record's chain at its target, its release and the gated selection.
                            let finish = record.map(|r| crate::spell::RefusalFinish {
                                spell_id: r.spell_id,
                                cast_count: r.count,
                                caster,
                                unit: None,
                                gate: crate::spell::finishes_for(Some(caster), None, Some(caster)),
                                target: r.target,
                            });
                            press.cancelled(caster, recorded, count, reason, !moved, finish);
                        }
                        // `spell_failed_other`'s self reap, run early so the echo finds it done.
                        if let Some(e) = self_e {
                            let running = casting.get(e).ok().filter(|c| c.spell_id == spell_id);
                            if running.is_some() {
                                ecs.entity(e).remove::<Casting>();
                            }
                            cast_events.write(CastEvent {
                                entity: e,
                                spell_id,
                                kind: CastEventKind::Fail {
                                    interrupt: false,
                                    wire_reason: reason,
                                    ends_cast: running.is_some(),
                                },
                                cast_count: running.map_or(0, |c| c.cast_count),
                                seq: play_seq.next(),
                            });
                        }
                    }
                    Inflight::Strike(_) => {
                        // Clearing the slot darkens the checked ring now; the cancelled record ends
                        // and finishes as the cast's does (`0x806358`, `0x806366`).
                        let count = queued_melee.count().unwrap_or(0);
                        queued_melee.clear_if(spell_id);
                        if let Some(caster) = self_guid.0 {
                            let controlled = self_e
                                .and_then(|e| stores.get(e).ok())
                                .and_then(|s| s.0.unit_pet_guid());
                            let gate =
                                crate::spell::finishes_for(Some(caster), controlled, Some(caster));
                            press.cancelled(
                                caster,
                                spell_id,
                                count,
                                reason,
                                !moved,
                                Some(crate::spell::RefusalFinish {
                                    spell_id,
                                    cast_count: count,
                                    caster,
                                    unit: None,
                                    gate,
                                    target: 0,
                                }),
                            );
                        } else if !moved {
                            press.recast_stop();
                        }
                    }
                }
            }
        }
        // The channel: movement only, and the send only.
        if moved {
            if let Some(spell_id) = channel.current(now) {
                if flags_open(
                    |d| d.channel_interrupt_flags & CHANNEL_INTERRUPT_MOVING != 0,
                    spell_id,
                ) {
                    if *benilla_session::net::CAST_TRACE {
                        info!("cast-trace: LOCAL channel self-cancel — spell {spell_id}, CMSG_CANCEL_CHANNELLING");
                    }
                    let _ = net.0.send(ClientCommand::CancelChannelling { spell_id });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::SpellDisplay;

    const FIREBALL: u32 = 133;
    const ME: u64 = 0x10;

    /// `0x8038f0`: our pending record whose row holds `InterruptFlags & 0x8` (`0x80399b`), or our
    /// channel whose row holds `ChannelInterruptFlags & 0x1000` (`0x803a25`); a pet's record and
    /// other bits match nothing.
    #[test]
    fn combat_interrupts_a_cast_by_its_rows_combat_bits() {
        use benilla_formats::{SpellCatalog, SpellDisplay};
        const CHANNEL: u32 = 5143;
        let row = |interrupt_flags, channel_interrupt_flags| SpellDisplay {
            interrupt_flags,
            channel_interrupt_flags,
            ..Default::default()
        };
        let spells = |cast: SpellDisplay, channel: SpellDisplay| crate::frames::action::Spells {
            catalog: SpellCatalog::from_displays(std::collections::HashMap::from([
                (FIREBALL, cast),
                (CHANNEL, channel),
            ])),
            ..crate::frames::action::Spells::empty_for_tests()
        };
        let mut ours = PendingCast::default();
        ours.file(PendingRecord::player(FIREBALL, 1, ME));
        let combat = spells(row(0x8, 0), row(0, 0x1000));
        assert!(cast_interrupted_by_combat(Some(&ours), 0, Some(&combat)));
        assert!(cast_interrupted_by_combat(None, CHANNEL, Some(&combat)));
        let other = spells(row(0x7, 0), row(0, 0x0fff));
        assert!(!cast_interrupted_by_combat(
            Some(&ours),
            CHANNEL,
            Some(&other)
        ));
        let mut pets = PendingCast::default();
        pets.file(PendingRecord {
            pet: true,
            ..PendingRecord::player(FIREBALL, 1, ME)
        });
        assert!(!cast_interrupted_by_combat(Some(&pets), 0, Some(&combat)));
        assert!(!cast_interrupted_by_combat(Some(&ours), CHANNEL, None));
    }

    /// A channel whose bar is suppressed still arms [`ActiveChannel`]: the reference writes at cast
    /// send and the channel-start handler never touches it.
    #[test]
    fn suppressing_the_channel_bar_does_not_clear_the_channel_mirror() {
        let t0 = Instant::now();
        // Blood Siphon 24322, a suppressed row.
        let mut channel = ActiveChannel::default();
        channel.start(24322, 8_000, t0);
        assert_eq!(
            channel.current(t0 + Duration::from_secs(1)),
            Some(24322),
            "the wire edge arms the mirror regardless of what the bar does with it"
        );
    }

    #[test]
    fn a_fresh_list_is_empty() {
        let g = PendingCast::default();
        assert!(!g.in_flight(), "nothing sent yet");
    }

    /// An answer releases the record it names by spell and count (`0x805180`); a proc's answer, with count 0 or another spell, leaves ours.
    #[test]
    fn an_answer_releases_only_the_record_it_names() {
        let mut g = PendingCast::default();
        g.file(PendingRecord::player(FIREBALL, 3, ME));
        assert_eq!(g.release(FIREBALL, 0), None, "a proc's go names count 0");
        assert_eq!(g.release(FIREBALL + 1, 3), None, "another spell");
        assert!(g.in_flight());
        assert_eq!(g.release(FIREBALL, 3).map(|r| r.count), Some(3));
        assert!(!g.in_flight());
    }

    /// The current-item test reads every pending item use's entry (`0x805fc0`); a spell cast has none, and an item record's caster is the item.
    #[test]
    fn an_item_records_entry_and_caster_are_the_items() {
        const HEARTH_SPELL: u32 = 8690;
        const HEARTHSTONE: u32 = 6948;
        const ITEM: u64 = 0x4000_0000_0000_0001;
        let mut g = PendingCast::default();
        g.file(PendingRecord {
            item: Some(HEARTHSTONE),
            ..PendingRecord::player(HEARTH_SPELL, 1, ITEM)
        });
        g.file(PendingRecord::player(FIREBALL, 2, ME));
        let items: Vec<u32> = g.records().iter().filter_map(|r| r.item).collect();
        assert_eq!(items, [HEARTHSTONE]);
        assert!(!g.listed_for(HEARTH_SPELL, ME), "the item, not the player");
        assert!(g.listed_for(HEARTH_SPELL, ITEM));
    }

    /// No deadline: a record no answer names stays (`0x80fee0`, `0x809af0`, `0x809c70` alone release), however long, and other spells' records come and go beside it.
    #[test]
    fn an_unanswered_record_stays_beside_others() {
        let mut g = PendingCast::default();
        g.file(PendingRecord::player(FIREBALL, 1, ME));
        g.file(PendingRecord::player(FIREBALL + 1, 2, ME));
        g.release(FIREBALL + 1, 2);
        assert!(g.listed_for(FIREBALL, ME));
        assert_eq!(g.records().len(), 1);
    }

    /// The by-caster walk (`0x805ef0`, `0x806390`) finds and releases one caster's records; a record filed without its caster never matches a caster, and 0 releases nothing.
    #[test]
    fn the_by_caster_walk_keeps_other_casters_records() {
        const PET: u64 = 0x2A;
        let mut g = PendingCast::default();
        g.file(PendingRecord {
            pet: true,
            ..PendingRecord::player(FIREBALL, 1, PET)
        });
        g.file(PendingRecord::player(FIREBALL, 2, 0));
        assert!(g.caster_has(PET));
        assert!(!g.caster_has(0));
        assert!(g.release_caster(0).is_empty());
        assert_eq!(g.release_caster(PET).len(), 1);
        assert_eq!(g.records().len(), 1);
        assert_eq!(g.current().map(|r| r.count), Some(2));
    }

    /// The pet setter's modal cancel (`0x5d6afb`-`0x5d6b24`), on a world with the pet streamed.
    #[test]
    fn the_world_leave_drops_a_record_no_answer_named() {
        let mut world = World::new();
        world.init_resource::<PendingCast>();
        let count = {
            let mut pending = world.resource_mut::<PendingCast>();
            let count = pending.take_count();
            pending.file(PendingRecord::player(133, count, 7));
            assert!(pending.in_flight());
            count
        };
        clear_on_world_leave(&mut world);
        let mut pending = world.resource_mut::<PendingCast>();
        assert!(pending.records().is_empty(), "the leave empties the list");
        assert!(pending.current().is_none(), "nothing reads as current");
        assert_ne!(pending.take_count(), count, "the counter runs on");
    }

    mod pet_setter {
        use super::*;
        use crossbeam_channel::Receiver;

        const PET: u64 = 0x2A;
        const OTHER: u64 = 0x2B;
        const CLAW: u32 = 16829;
        const GROWL: u32 = 2649;
        const HEROIC_STRIKE: u32 = 78;
        const SHOOT: u32 = 5019;
        const NO_ROW: u32 = 1;

        /// Claw with a 2000 ms cast here; Growl and the on-next-swing and ranged-slot spells instant.
        fn spells() -> Spells {
            use benilla_formats::{SpellCastTime, SpellCastTimeCatalog, SpellCatalog};
            let def = |casting_time_index, attributes| SpellDisplay {
                casting_time_index,
                attributes,
                ..Default::default()
            };
            let row = |base_ms| SpellCastTime {
                base_ms,
                per_level_ms: 0,
                minimum_ms: 0,
            };
            Spells {
                catalog: SpellCatalog::from_displays(std::collections::HashMap::from([
                    (CLAW, def(5, 0)),
                    (GROWL, def(1, 0)),
                    (HEROIC_STRIKE, def(1, 0x4)),
                    (SHOOT, def(1, 0x2)),
                    (NO_ROW, def(0, 0x2)),
                ])),
                cast_times: SpellCastTimeCatalog::from_rows([(1, row(0)), (5, row(2000))]),
                ..Spells::empty_for_tests()
            }
        }

        fn world(head: &[u64]) -> (World, Receiver<ClientCommand>, Entity) {
            let (tx, rx) = crossbeam_channel::unbounded();
            let mut world = World::new();
            world.insert_resource(NetCommands(tx));
            world.insert_resource(spells());
            world.init_resource::<GuidIndex>();
            world.init_resource::<PendingCast>();
            world.init_resource::<crate::ui_host::script::live::UiEvents>();
            world.insert_resource(crate::frames::pet::PetList(head.to_vec()));
            let pet = world.spawn((
                Casting {
                    spell_id: CLAW,
                    cast_count: 4,
                    until: None,
                    listed: true,
                    hidden: false,
                },
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_OBJECT_TYPE,
                    0x9,
                )])),
            ));
            let pet = pet.id();
            world.resource_mut::<GuidIndex>().0.insert(PET, pet);
            (world, rx, pet)
        }

        fn file(world: &mut World, caster: u64, count: u8) {
            world.resource_mut::<PendingCast>().file(PendingRecord {
                pet: true,
                ..PendingRecord::player(CLAW, count, caster)
            });
        }

        /// A new head with a record of its own cancels it: `CMSG_CANCEL_CAST` with its count (`0x8062a6`, `0x8062de`), its cast end (`0x806358`) and its end edges.
        #[test]
        fn a_new_head_with_a_pending_cast_cancels_it() {
            let (mut world, rx, pet) = world(&[PET]);
            file(&mut world, PET, 4);
            pet_setter_cancel(&mut world, true, PET);
            assert!(matches!(
                rx.try_recv(),
                Ok(ClientCommand::CancelCast {
                    spell_id: CLAW,
                    count: 4
                })
            ));
            assert!(world.resource::<PendingCast>().records().is_empty());
            assert!(world.get::<Casting>(pet).is_none());
            assert_eq!(
                world
                    .resource::<crate::ui_host::script::live::UiEvents>()
                    .cast_edges(),
                [
                    crate::frames::cast::CastBarEdge::Failed {
                        caster: PET,
                        spell_id: CLAW,
                        cast_count: 4,
                        reason: benilla_protocol::messages::wotlk_cast_fail_shared(0x1b)
                    },
                    crate::frames::cast::CastBarEdge::RefusalFinish(crate::spell::RefusalFinish {
                        spell_id: CLAW,
                        cast_count: 4,
                        caster: PET,
                        unit: Some(PET),
                        gate: false,
                        target: 0,
                    }),
                    crate::frames::cast::CastBarEdge::RecastStop
                ]
            );
        }

        /// The same pet re-sent, unchanged and still the head, keeps its record (`0x5d6b0b`).
        #[test]
        fn a_resend_of_the_same_pet_keeps_its_record() {
            let (mut world, rx, _) = world(&[PET]);
            file(&mut world, PET, 4);
            pet_setter_cancel(&mut world, false, PET);
            assert!(rx.try_recv().is_err());
            assert_eq!(world.resource::<PendingCast>().records().len(), 1);
        }

        /// Another caster's record survives the change: the walk ends the handed guid's alone (`0x8063af`).
        #[test]
        fn another_casters_record_survives_the_change() {
            let (mut world, rx, _) = world(&[PET]);
            file(&mut world, PET, 4);
            file(&mut world, OTHER, 5);
            world
                .resource_mut::<PendingCast>()
                .file(PendingRecord::player(133, 6, 0x10));
            pet_setter_cancel(&mut world, true, PET);
            assert!(rx.try_iter().count() == 1);
            let left: Vec<u64> = world
                .resource::<PendingCast>()
                .records()
                .iter()
                .map(|r| r.caster)
                .collect();
            assert_eq!(left, [OTHER, 0x10]);
        }

        /// The teardown cancels nothing: the list is empty and no record's caster is the zero guid (`0x5d6afb` with head 0).
        #[test]
        fn the_teardown_cancels_nothing() {
            let (mut world, rx, _) = world(&[]);
            file(&mut world, PET, 4);
            world
                .resource_mut::<PendingCast>()
                .file(PendingRecord::player(133, 6, 0));
            pet_setter_cancel(&mut world, true, 0);
            assert!(rx.try_recv().is_err());
            assert_eq!(world.resource::<PendingCast>().records().len(), 2);
        }

        /// How many `CMSG_CANCEL_CAST` naming `record` its cancel sends.
        fn cancels(
            world: &mut World,
            rx: &Receiver<ClientCommand>,
            record: PendingRecord,
        ) -> usize {
            cancel_records(world, &[(record, PET)], 0x1b, true);
            rx.try_iter()
                .filter(|c| {
                    matches!(c, ClientCommand::CancelCast { spell_id, count }
                        if *spell_id == record.spell_id && *count == record.count)
                })
                .count()
        }

        /// The packet goes by the cast time (`0x8062a6`), whether or not the cast has started: the
        /// send's own hidden state, none at all, and the server's started one.
        #[test]
        fn a_cast_with_a_cast_time_is_cancelled_before_and_after_its_start() {
            for state in [Some(true), None, Some(false)] {
                let (mut world, rx, unit) = world(&[PET]);
                match state {
                    Some(hidden) => world.get_mut::<Casting>(unit).unwrap().hidden = hidden,
                    None => {
                        world.entity_mut(unit).remove::<Casting>();
                    }
                }
                let record = PendingRecord::player(CLAW, 4, PET);
                assert_eq!(cancels(&mut world, &rx, record), 1, "{state:?}");
            }
        }

        /// An instant sends none (`0x8062aa`), one a modifier makes instant included
        /// (`0x6d696e`); a pet takes no modifier (`0x71ad20`).
        #[test]
        fn an_instant_sends_no_cancel() {
            let (mut world, rx, unit) = world(&[PET]);
            world.entity_mut(unit).insert(Casting {
                spell_id: GROWL,
                cast_count: 4,
                until: None,
                listed: true,
                hidden: false,
            });
            let growl = PendingRecord::player(GROWL, 4, PET);
            assert_eq!(cancels(&mut world, &rx, growl), 0);
            let no_row = PendingRecord::player(NO_ROW, 4, PET);
            assert_eq!(cancels(&mut world, &rx, no_row), 0);

            let mut mods = crate::spell::SpellModifiers::default();
            mods.set_class_family(3);
            mods.set(false, 0, crate::spell::OP_CAST_TIME, -100);
            world.insert_resource(mods);
            let mut spells = spells();
            let mut defs = std::collections::HashMap::new();
            let claw = SpellDisplay {
                casting_time_index: 5,
                spell_family: 3,
                spell_family_flags: 1,
                ..Default::default()
            };
            defs.insert(CLAW, claw);
            spells.catalog = benilla_formats::SpellCatalog::from_displays(defs);
            world.insert_resource(spells);
            let ours = PendingRecord::player(CLAW, 4, PET);
            assert_eq!(cancels(&mut world, &rx, ours), 0);
            let pets = PendingRecord { pet: true, ..ours };
            assert_eq!(cancels(&mut world, &rx, pets), 1);
        }

        /// A unit's cast-time test reads its level capped at `maxLevel` (`0x71ad69`, `0x71aa70`):
        /// 100 ms a level from 10 is no time for a level 80 pet's spell capped at 10.
        #[test]
        fn a_pets_cast_time_is_read_at_its_capped_level() {
            let (mut world, rx, unit) = world(&[PET]);
            let mut spells = spells();
            let claw = SpellDisplay {
                casting_time_index: 5,
                base_level: 10,
                max_level: 10,
                ..Default::default()
            };
            spells.catalog = benilla_formats::SpellCatalog::from_displays([(CLAW, claw)].into());
            spells.cast_times = benilla_formats::SpellCastTimeCatalog::from_rows([(
                5,
                benilla_formats::SpellCastTime {
                    base_ms: 0,
                    per_level_ms: 100,
                    minimum_ms: 0,
                },
            )]);
            world.insert_resource(spells);
            let pet = benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_UNIT_LEVEL,
                80,
            )]);
            world
                .entity_mut(unit)
                .insert(benilla_session::net::ObjectStore(pet));
            let record = PendingRecord {
                pet: true,
                ..PendingRecord::player(CLAW, 4, PET)
            };
            assert_eq!(cancels(&mut world, &rx, record), 0);
        }

        /// A ranged-slot spell has a cast time: ours by its 500 ms (`0x6d69d0`), a pet's always
        /// (`0x71adf2`). An on-next-swing spell sends with none (`0x8062ac`), its unit gone too.
        #[test]
        fn a_ranged_slot_or_on_next_swing_spell_sends_without_a_cast_time() {
            let (mut world, rx, unit) = world(&[PET]);
            for pet in [false, true] {
                let shoot = PendingRecord {
                    pet,
                    ..PendingRecord::player(SHOOT, 4, PET)
                };
                assert_eq!(cancels(&mut world, &rx, shoot), 1, "pet: {pet}");
            }
            world.despawn(unit);
            world.resource_mut::<GuidIndex>().0.clear();
            let strike = PendingRecord::player(HEROIC_STRIKE, 4, PET);
            assert_eq!(cancels(&mut world, &rx, strike), 1);
            let claw = PendingRecord::player(CLAW, 4, PET);
            assert_eq!(cancels(&mut world, &rx, claw), 0, "no unit to ask");
        }
    }

    #[test]
    fn queued_melee_spell_is_wire_cleared_and_single_slot() {
        const HEROIC_STRIKE: u32 = 78;
        const CLEAVE: u32 = 845;
        let mut q = QueuedMeleeSpell::default();
        assert_eq!(q.current(), None);

        q.arm(HEROIC_STRIKE, 1);
        assert_eq!(q.current(), Some(HEROIC_STRIKE), "queued and checked");

        // Rend's GO while Heroic Strike waits.
        q.clear_if(772);
        assert_eq!(q.current(), Some(HEROIC_STRIKE));

        q.arm(CLEAVE, 1);
        assert_eq!(q.current(), Some(CLEAVE));

        q.clear_if(CLEAVE);
        assert_eq!(q.current(), None, "the wire resolution opened the queue");
    }

    /// The move verbs' cancel in a small App, and the Esc cancel: the Esc tests insert a VM, call
    /// the real `SpellStopCasting()` and apply what it queued.
    mod local_cancel {
        use super::*;
        use crate::units::creature_anim::PlaySeq;
        use benilla_formats::{SpellCatalog, SpellDisplay};
        use benilla_session::net::{Guid, GuidIndex, NetCommands, SelfGuid, SelfPlayer};
        use benilla_ui::script::{ScriptCall, UiScript};
        use bevy::ecs::system::RunSystemOnce;
        use std::collections::HashMap;

        const ARCANE_MISSILES: u32 = 5143;
        const HEROIC_STRIKE: u32 = 78;

        /// `SpellStopCasting()` with the world lent, as the press asks it.
        fn stop_casting(app: &mut App) -> Option<i64> {
            crate::ui_host::script::live::with_live_world(app.world_mut(), |s| {
                s.eval::<Option<i64>>("return SpellStopCasting()")
            })
            .expect("a VM")
            .unwrap()
        }

        /// Our cast running on the unit, which the local cancel ends (`0x806200`).
        fn running_cast() -> crate::frames::cast::UnitCasts {
            let mut casts = crate::frames::cast::UnitCasts::default();
            casts.run_for_test(10, FIREBALL, 1);
            casts
        }

        fn harness(
            displays: HashMap<u32, SpellDisplay>,
        ) -> (
            App,
            crossbeam_channel::Receiver<benilla_session::net::ClientCommand>,
        ) {
            let (tx, rx) = crossbeam_channel::unbounded();
            let mut app = App::new();
            app.add_message::<CastEvent>()
                .init_resource::<crate::ui_host::script::live::UiEvents>()
                .init_resource::<crate::frames::cast::PressEdges>()
                .init_resource::<crate::ui_host::script::UiClock>()
                .insert_resource(running_cast())
                .init_resource::<crate::units::names::NameCache>()
                .init_resource::<PendingCast>()
                .init_resource::<QueuedMeleeSpell>()
                .init_resource::<ActiveChannel>()
                .init_resource::<AutoRepeatActive>()
                .init_resource::<GuidIndex>()
                .init_resource::<SelfGuid>()
                .init_resource::<PlaySeq>()
                .insert_resource(NetCommands(tx))
                .insert_resource(crate::frames::action::Spells {
                    catalog: SpellCatalog::from_displays(displays),
                    // Row 0, a default spell's, is a 2000 ms cast; row 1 is the instant one.
                    cast_times: benilla_formats::SpellCastTimeCatalog::from_rows([
                        (0, cast_row(2000)),
                        (1, cast_row(0)),
                    ]),
                    ..crate::frames::action::Spells::empty_for_tests()
                });
            let self_e = app.world_mut().spawn((Guid(10), SelfPlayer)).id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(10, self_e);
            app.world_mut().resource_mut::<SelfGuid>().0 = Some(10);
            (app, rx)
        }

        fn cast_row(base_ms: i32) -> benilla_formats::SpellCastTime {
            benilla_formats::SpellCastTime {
                base_ms,
                per_level_ms: 0,
                minimum_ms: 0,
            }
        }

        /// Esc on an instant not yet answered ends it here and sends nothing (`0x8062a8`-`0x8062b6`); a
        /// timed, an on-next-swing and an uncataloged spell send.
        #[test]
        fn esc_sends_no_cancel_for_an_instant() {
            let spell = |casting_time_index, attributes| SpellDisplay {
                casting_time_index,
                attributes,
                ..Default::default()
            };
            for (def, sends) in [
                (Some(spell(1, 0)), false),
                (Some(spell(0, 0)), true),
                (Some(spell(1, 0x4)), true),
                (None, true),
            ] {
                let known = def.is_some();
                let (mut app, rx) = harness(def.map(|d| (FIREBALL, d)).into_iter().collect());
                app.world_mut()
                    .resource_mut::<PendingCast>()
                    .arm(FIREBALL, 1);
                app.world_mut()
                    .run_system_once(|mut cancel: SelfCancel| {
                        cancel.stop_casting();
                        cancel.press.flush(&mut cancel.ecs);
                    })
                    .unwrap();
                let sent = rx
                    .try_iter()
                    .any(|c| matches!(c, benilla_session::net::ClientCommand::CancelCast { .. }));
                assert_eq!(sent, sends, "known {known}");
                assert!(!app.world().resource::<PendingCast>().in_flight());
            }
        }

        /// Our cast-time test reads our rank over five, not our level (`0x6d6926`, `0x6dc330`):
        /// 100 ms a level from 10 is no time at rank 50 on a level 80, and a time at rank 400 on a
        /// level 1.
        #[test]
        fn our_cast_time_is_read_at_our_rank() {
            use benilla_protocol::messages::FIELD_PLAYER_SKILL_INFO_1_1;
            for (level, rank, sends) in [(80, 50, false), (1, 400, true)] {
                let def = SpellDisplay {
                    id: FIREBALL,
                    base_level: 10,
                    ..Default::default()
                };
                let (mut app, rx) = harness(HashMap::from([(FIREBALL, def)]));
                app.world_mut()
                    .resource_mut::<crate::frames::action::Spells>()
                    .cast_times = benilla_formats::SpellCastTimeCatalog::from_rows([(
                    0,
                    benilla_formats::SpellCastTime {
                        base_ms: 0,
                        per_level_ms: 100,
                        minimum_ms: 0,
                    },
                )]);
                app.world_mut()
                    .insert_resource(crate::frames::spellbook::SkillLines {
                        catalog: std::sync::Arc::new(
                            benilla_formats::SkillLineCatalog::from_spell_lines([(FIREBALL, 8)]),
                        ),
                    });
                let fields = benilla_protocol::ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_UNIT_LEVEL, level),
                    (FIELD_PLAYER_SKILL_INFO_1_1, 8),
                    (FIELD_PLAYER_SKILL_INFO_1_1 + 1, rank | 400 << 16),
                ]);
                let me = app.world().resource::<GuidIndex>().0[&10];
                app.world_mut()
                    .entity_mut(me)
                    .insert(benilla_session::net::ObjectStore(fields));
                app.world_mut()
                    .resource_mut::<PendingCast>()
                    .arm(FIREBALL, 1);
                app.world_mut()
                    .run_system_once(|mut cancel: SelfCancel| {
                        cancel.stop_casting();
                        cancel.press.flush(&mut cancel.ecs);
                    })
                    .unwrap();
                let sent = rx
                    .try_iter()
                    .any(|c| matches!(c, benilla_session::net::ClientCommand::CancelCast { .. }));
                assert_eq!(sent, sends, "level {level}, rank {rank}");
            }
        }

        /// Esc on a queued strike with no pending record or started cast: `0x806200` still ends and finishes the record (`0x806358`, `0x806366`), then the repeat stop.
        #[test]
        fn esc_on_a_queued_strike_ends_and_finishes_it() {
            let (mut app, _rx) = harness(HashMap::from([(
                HEROIC_STRIKE,
                SpellDisplay {
                    name: "Heroic Strike".into(),
                    attributes: 0x404,
                    ..Default::default()
                },
            )]));
            app.world_mut()
                .resource_mut::<QueuedMeleeSpell>()
                .arm(HEROIC_STRIKE, 4);
            let script = UiScript::new().expect("a VM");
            script
                .run(
                    "LOG = {} local f = CreateFrame('Frame') \
                     f:RegisterEvent('UNIT_SPELLCAST_FAILED_QUIET') \
                     f:SetScript('OnEvent', function(_, e, unit, name, _, n) \
                         LOG[#LOG + 1] = e .. ':' .. unit .. ':' .. name .. ':' .. tostring(n) end)",
                )
                .unwrap();
            app.world_mut().insert_non_send_resource(script);
            let edges = app
                .world_mut()
                .run_system_once(|mut cancel: SelfCancel| {
                    cancel.stop_casting();
                    let edges = cancel.press.pending().to_vec();
                    cancel.press.flush(&mut cancel.ecs);
                    edges
                })
                .unwrap();
            assert_eq!(
                edges[0],
                crate::frames::cast::CastBarEdge::Cancelled {
                    caster: 10,
                    spell_id: HEROIC_STRIKE,
                    cast_count: 4,
                    reason: 0x1b,
                }
            );
            assert!(matches!(
                edges[1],
                crate::frames::cast::CastBarEdge::RefusalFinish(_)
            ));
            assert_eq!(edges[2], crate::frames::cast::CastBarEdge::RecastStop);
            assert!(
                app.world()
                    .resource::<QueuedMeleeSpell>()
                    .current()
                    .is_none(),
                "the queued strike unlinks"
            );
            let log = app
                .world()
                .non_send_resource::<UiScript>()
                .eval::<String>("return table.concat(LOG, ',')")
                .unwrap();
            assert_eq!(
                log, "UNIT_SPELLCAST_FAILED_QUIET:player:Heroic Strike:4",
                "the cancelled strike ends for the player"
            );
        }

        /// The `Casting` an `SMSG_SPELL_START` echo leaves on the self player.
        fn mark_casting(app: &mut App, spell_id: u32) {
            let self_e = app.world().resource::<GuidIndex>().0[&10];
            app.world_mut().entity_mut(self_e).insert(Casting {
                spell_id,
                cast_count: 0,
                until: None,
                listed: true,
                hidden: false,
            });
        }

        fn run(app: &mut App, moved: bool) {
            if !moved {
                return;
            }
            app.world_mut()
                .run_system_once(|mut cancel: SelfCancel| {
                    cancel.cancel_by_movement();
                    cancel.press.flush(&mut cancel.ecs);
                })
                .unwrap();
        }

        /// Apply the `SpellStopCasting()` calls the VM queued, as `crate::ui_host::script_calls`
        /// does.
        fn apply_stops(app: &mut App) {
            app.world_mut()
                .run_system_once(
                    |mut script: NonSendMut<UiScript>,
                     mut cancel: SelfCancel,
                     mut ui: ResMut<crate::ui_host::script::live::UiEvents>| {
                        crate::frames::lua_api::calls::in_call_order(&mut script, |_, call| {
                            if call == ScriptCall::SpellStopCasting {
                                cancel.stop_casting();
                                // The cancel's edges, queued in turn as the call returns (`0x806200`).
                                cancel.press.defer(&mut ui);
                            }
                        });
                    },
                )
                .unwrap();
            crate::ui_host::script::live::fire_handler_events(app.world_mut());
        }

        #[test]
        fn a_move_edge_mid_cast_cancels_locally() {
            let (mut app, rx) = harness(HashMap::from([(
                FIREBALL,
                SpellDisplay {
                    interrupt_flags: 0xf, // the ordinary timed-cast mask (movement bit set)
                    ..Default::default()
                },
            )]));
            app.world_mut()
                .resource_mut::<PendingCast>()
                .arm(FIREBALL, 1);
            mark_casting(&mut app, FIREBALL);

            run(&mut app, true);

            assert!(
                matches!(
                    rx.try_recv(),
                    Ok(benilla_session::net::ClientCommand::CancelCast {
                        spell_id: FIREBALL,
                        ..
                    })
                ),
                "the move edge ships CMSG_CANCEL_CAST for the in-flight cast"
            );
            assert!(
                !app.world().resource::<PendingCast>().in_flight(),
                "the in-flight guard opens with the local cancel"
            );
            assert!(
                !app.world()
                    .resource::<crate::frames::cast::UnitCasts>()
                    .casting(10),
                "the cancel ends our running cast locally (`0x806200`): INTERRUPTED, then STOP"
            );
            let self_e = app.world().resource::<GuidIndex>().0[&10];
            assert!(
                app.world().entity(self_e).get::<Casting>().is_none(),
                "the self `Casting` state is reaped, so the server's echo (FAILED_OTHER + \
                 CAST_RESULT) finds nothing to repaint"
            );
        }

        /// `InterruptFlags` without the movement bit keeps casting.
        #[test]
        fn the_interrupt_flags_gate_spares_a_movement_castable_spell() {
            let (mut app, rx) = harness(HashMap::from([(
                FIREBALL,
                SpellDisplay {
                    interrupt_flags: 0xe, // movement bit clear
                    ..Default::default()
                },
            )]));
            app.world_mut()
                .resource_mut::<PendingCast>()
                .arm(FIREBALL, 1);

            run(&mut app, true);

            assert!(rx.try_recv().is_err(), "no wire cancel for a spared spell");
            assert!(
                app.world().resource::<PendingCast>().in_flight(),
                "the guard keeps holding — the cast runs on"
            );
            assert!(app
                .world()
                .resource::<crate::frames::cast::UnitCasts>()
                .casting(10));
        }

        #[test]
        fn an_uncataloged_spell_fails_open() {
            let (mut app, rx) = harness(HashMap::new());
            app.world_mut()
                .resource_mut::<PendingCast>()
                .arm(FIREBALL, 1);

            run(&mut app, true);

            assert!(
                matches!(
                    rx.try_recv(),
                    Ok(benilla_session::net::ClientCommand::CancelCast {
                        spell_id: FIREBALL,
                        ..
                    })
                ),
                "an unknown spell's cast still cancels on movement"
            );
        }

        /// A started cast with no send guard still cancels through its `Casting`.
        #[test]
        fn a_started_item_cast_cancels_without_the_send_guard() {
            let (mut app, rx) = harness(HashMap::from([(
                FIREBALL,
                SpellDisplay {
                    interrupt_flags: 0xf,
                    ..Default::default()
                },
            )]));
            mark_casting(&mut app, FIREBALL); // PendingCast stays empty

            run(&mut app, true);

            assert!(
                matches!(
                    rx.try_recv(),
                    Ok(benilla_session::net::ClientCommand::CancelCast {
                        spell_id: FIREBALL,
                        ..
                    })
                ),
                "the started cast cancels through the `Casting` half of the union"
            );
            let self_e = app.world().resource::<GuidIndex>().0[&10];
            assert!(app.world().entity(self_e).get::<Casting>().is_none());
        }

        #[test]
        fn no_edge_means_no_cancel() {
            let (mut app, rx) = harness(HashMap::from([(
                FIREBALL,
                SpellDisplay {
                    interrupt_flags: 0xf,
                    ..Default::default()
                },
            )]));
            app.world_mut()
                .resource_mut::<PendingCast>()
                .arm(FIREBALL, 1);

            run(&mut app, false);

            assert!(rx.try_recv().is_err());
            assert!(app.world().resource::<PendingCast>().in_flight());
            assert!(app
                .world()
                .resource::<crate::frames::cast::UnitCasts>()
                .casting(10));
        }

        /// Mid-channel `SpellStopCasting()` answers nil and nothing is sent.
        #[test]
        fn esc_cannot_stop_a_channel() {
            let (mut app, rx) = harness(HashMap::new());
            app.insert_non_send_resource(UiScript::new().unwrap());
            let now = Instant::now();
            app.world_mut()
                .resource_mut::<ActiveChannel>()
                .start(ARCANE_MISSILES, 5_000, now);

            assert_eq!(
                stop_casting(&mut app),
                None,
                "mid-channel the binding answers nil — the vanilla /stopcasting quirk"
            );
            apply_stops(&mut app);
            assert!(
                rx.try_recv().is_err(),
                "no wire cancel — channels break only on the movement path"
            );
            assert_eq!(
                app.world().resource::<ActiveChannel>().current(now),
                Some(ARCANE_MISSILES)
            );
        }

        /// `SpellStopCasting` stops the auto-repeat first and spends the press.
        #[test]
        fn esc_cancels_the_auto_repeat_first_and_the_cast_on_the_next_press() {
            const AUTO_SHOT: u32 = 75;
            let (mut app, rx) = harness(HashMap::new());
            app.insert_non_send_resource(UiScript::new().unwrap());
            app.world_mut().resource_mut::<AutoRepeatActive>().0 = Some(AUTO_SHOT);
            app.world_mut()
                .resource_mut::<PendingCast>()
                .arm(FIREBALL, 1);
            mark_casting(&mut app, FIREBALL);

            // Press 1 stops the auto-repeat only.
            assert_eq!(stop_casting(&mut app), Some(1));
            apply_stops(&mut app);
            assert!(
                matches!(
                    rx.try_recv(),
                    Ok(benilla_session::net::ClientCommand::CancelAutoRepeat)
                ),
                "the auto-repeat cancel ships first — the reference's priority branch"
            );
            assert!(rx.try_recv().is_err(), "the cast survives the first press");
            assert!(app.world().resource::<AutoRepeatActive>().0.is_none());
            assert!(
                app.world().resource::<PendingCast>().in_flight(),
                "the send guard still holds — one press stopped one thing"
            );
            assert!(
                app.world()
                    .resource::<crate::frames::cast::UnitCasts>()
                    .casting(10),
                "an auto-repeat cancel paints no bar edge"
            );

            // Press 2 cancels the cast.
            assert_eq!(stop_casting(&mut app), Some(1));
            apply_stops(&mut app);
            assert!(
                matches!(
                    rx.try_recv(),
                    Ok(benilla_session::net::ClientCommand::CancelCast {
                        spell_id: FIREBALL,
                        ..
                    })
                ),
                "the second press reaches the cast half"
            );
        }

        /// The cancel of a cast an item started releases the trade's enchanting item ahead of the cast's end (`0x806258`); another item's cast leaves it locked (`0x80624d`).
        #[test]
        fn cancelling_an_items_cast_releases_the_trades_enchanting_item() {
            use benilla_ui::script::{
                ContainerSlot, ContainerState, TradeCells, TradeItemFacts, TradeTargetItem,
            };
            const SCROLL: u64 = 0x4000_0000_0000_0001;
            let cancelled = |cast_item: u64| {
                let (mut app, _rx) = harness(HashMap::new());
                let mut script = UiScript::new().unwrap();
                let slot = ContainerSlot {
                    guid: SCROLL,
                    item_id: 38_682,
                    count: 1,
                    ..Default::default()
                };
                script.set_container(
                    0,
                    Some(ContainerState {
                        bag_family: 0,
                        name: None,
                        num_slots: 16,
                        slots: HashMap::from([(1, slot)]),
                    }),
                );
                // A partner whose seventh slot holds an item (`0x5d897e`).
                script.open_trade_partner(0x7, false);
                let mut target = [TradeTargetItem::default(); 7];
                target[6].item_id = 6217;
                script.trade_updated(target, TradeCells::default());
                let facts = TradeItemFacts {
                    enchants_on_use: true,
                    ..Default::default()
                };
                script.set_trade_item_facts(0, 1, facts);
                script.run("UseContainerItem(0, 1)").unwrap();
                script.take_script_calls();
                script
                    .run(
                        "LOG = {} local f = CreateFrame('Frame') f:RegisterEvent('ITEM_UNLOCKED') \
                         f:RegisterEvent('UNIT_SPELLCAST_FAILED_QUIET') \
                         f:SetScript('OnEvent', function(_, e) LOG[#LOG + 1] = e end)",
                    )
                    .unwrap();
                app.insert_non_send_resource(script);
                app.world_mut()
                    .resource_mut::<PendingCast>()
                    .file(PendingRecord {
                        item: Some(38_682),
                        ..PendingRecord::player(FIREBALL, 1, cast_item)
                    });
                mark_casting(&mut app, FIREBALL);
                let edges = app
                    .world_mut()
                    .run_system_once(|mut cancel: SelfCancel| {
                        cancel.cancel_player_spells();
                        let edges = cancel.press.pending().to_vec();
                        cancel.press.flush(&mut cancel.ecs);
                        edges
                    })
                    .unwrap();
                let log = app
                    .world()
                    .non_send_resource::<UiScript>()
                    .eval::<String>("return table.concat(LOG, ' ')")
                    .unwrap();
                (edges, log)
            };
            use crate::frames::cast::CastBarEdge;
            let end = [
                // The controls clear's reason (`0x8063c1`).
                CastBarEdge::Cancelled {
                    caster: 10,
                    spell_id: FIREBALL,
                    cast_count: 1,
                    reason: 0x1b,
                },
                CastBarEdge::RefusalFinish(crate::spell::RefusalFinish {
                    spell_id: FIREBALL,
                    cast_count: 1,
                    caster: 10,
                    unit: None,
                    gate: true,
                    target: 0,
                }),
                CastBarEdge::RecastStop,
            ];
            let (edges, log) = cancelled(SCROLL);
            assert_eq!(edges[0], CastBarEdge::CastItemCancelled(SCROLL));
            assert_eq!(edges[1..], end, "the release is ahead of the cast's end");
            assert_eq!(
                log, "ITEM_UNLOCKED UNIT_SPELLCAST_FAILED_QUIET",
                "the unlock fires ahead of the cast's end"
            );
            let (edges, log) = cancelled(SCROLL + 1);
            assert_eq!(edges[0], CastBarEdge::CastItemCancelled(SCROLL + 1));
            assert_eq!(
                log, "UNIT_SPELLCAST_FAILED_QUIET",
                "another item's cast leaves it locked"
            );
        }

        /// The client-controls clear cancels the cast whatever its `InterruptFlags`, and leaves a
        /// running auto-repeat alone.
        #[test]
        fn the_controls_clear_cancels_the_cast_past_auto_repeat_and_flags() {
            const AUTO_SHOT: u32 = 75;
            let (mut app, rx) = harness(HashMap::from([(
                FIREBALL,
                SpellDisplay {
                    interrupt_flags: 0,
                    ..Default::default()
                },
            )]));
            app.world_mut().resource_mut::<AutoRepeatActive>().0 = Some(AUTO_SHOT);
            app.world_mut()
                .resource_mut::<PendingCast>()
                .arm(FIREBALL, 1);
            mark_casting(&mut app, FIREBALL);

            app.world_mut()
                .run_system_once(|mut cancel: SelfCancel| {
                    cancel.cancel_player_spells();
                    cancel.press.flush(&mut cancel.ecs);
                })
                .unwrap();
            assert!(matches!(
                rx.try_recv(),
                Ok(benilla_session::net::ClientCommand::CancelCast {
                    spell_id: FIREBALL,
                    ..
                })
            ));
            assert!(rx.try_recv().is_err(), "no auto-repeat cancel");
            assert_eq!(
                app.world().resource::<AutoRepeatActive>().0,
                Some(AUTO_SHOT)
            );
            assert!(!app
                .world()
                .resource::<crate::frames::cast::UnitCasts>()
                .casting(10));
        }

        /// Esc with a strike queued cancels it and returns 1 (the in-flight check is true), so the
        /// Esc ladder stops before `ClearTarget()`.
        #[test]
        fn esc_unqueues_a_strike_and_eats_the_press() {
            let (mut app, rx) = harness(HashMap::from([(
                HEROIC_STRIKE,
                SpellDisplay {
                    attributes: 0x5_0014, // the shipped row: on-next-swing (`& 0x404`)
                    interrupt_flags: 0,   // no movement bit, also shipped
                    ..Default::default()
                },
            )]));
            app.insert_non_send_resource(UiScript::new().unwrap());
            app.world_mut()
                .resource_mut::<QueuedMeleeSpell>()
                .arm(HEROIC_STRIKE, 1);

            assert_eq!(
                stop_casting(&mut app),
                Some(1),
                "the queued strike sets the in-flight check, so the binding EATS the press — which \
                 is what spares the target three rungs further down the ladder"
            );
            apply_stops(&mut app);
            assert!(
                matches!(
                    rx.try_recv(),
                    Ok(benilla_session::net::ClientCommand::CancelCast {
                        spell_id: HEROIC_STRIKE,
                        ..
                    })
                ),
                "the cast abort names the queued strike on the wire, exactly as it would a cast"
            );
            assert_eq!(
                app.world().resource::<QueuedMeleeSpell>().current(),
                None,
                "the slot opens locally — the checked ring darkens this frame, not one RTT later"
            );
            assert!(
                app.world()
                    .resource::<crate::frames::cast::UnitCasts>()
                    .casting(10),
                "a queued strike opened no cast, so no event ends one"
            );
        }

        /// Heroic Strike's `InterruptFlags` are 0, so movement leaves it queued.
        #[test]
        fn a_move_edge_leaves_a_queued_strike_queued() {
            let (mut app, rx) = harness(HashMap::from([(
                HEROIC_STRIKE,
                SpellDisplay {
                    interrupt_flags: 0,
                    ..Default::default()
                },
            )]));
            app.world_mut()
                .resource_mut::<QueuedMeleeSpell>()
                .arm(HEROIC_STRIKE, 1);

            run(&mut app, true);

            assert!(rx.try_recv().is_err(), "running at the mob cancels nothing");
            assert_eq!(
                app.world().resource::<QueuedMeleeSpell>().current(),
                Some(HEROIC_STRIKE)
            );
        }

        /// A cast nested over a queued strike (the nested-cast push and pop) dies on the first Esc,
        /// the strike on the second; this pins the local order only.
        #[test]
        fn esc_takes_the_cast_first_and_the_strike_on_the_next_press() {
            let (mut app, rx) = harness(HashMap::new());
            app.insert_non_send_resource(UiScript::new().unwrap());
            app.world_mut()
                .resource_mut::<QueuedMeleeSpell>()
                .arm(HEROIC_STRIKE, 1);
            app.world_mut()
                .resource_mut::<PendingCast>()
                .arm(FIREBALL, 1);
            mark_casting(&mut app, FIREBALL);

            assert_eq!(stop_casting(&mut app), Some(1));
            apply_stops(&mut app);
            assert!(
                matches!(
                    rx.try_recv(),
                    Ok(benilla_session::net::ClientCommand::CancelCast {
                        spell_id: FIREBALL,
                        ..
                    })
                ),
                "the nested cast is what sits in the inflight slot — it dies first"
            );
            assert!(rx.try_recv().is_err());
            assert_eq!(
                app.world().resource::<QueuedMeleeSpell>().current(),
                Some(HEROIC_STRIKE),
                "the strike is the SAVE underneath, untouched by the first press"
            );

            // Press 2: the pop put the strike back in the slot.
            assert_eq!(
                stop_casting(&mut app),
                Some(1),
                "still stoppable — so this press is eaten too, and the target still survives"
            );
            apply_stops(&mut app);
            assert!(matches!(
                rx.try_recv(),
                Ok(benilla_session::net::ClientCommand::CancelCast {
                    spell_id: HEROIC_STRIKE,
                    ..
                })
            ));
            assert_eq!(app.world().resource::<QueuedMeleeSpell>().current(), None);
        }

        /// The reference sends the cancel and fires no event, clearing nothing local.
        #[test]
        fn a_move_edge_mid_channel_sends_the_cancel_and_touches_nothing_local() {
            let (mut app, rx) = harness(HashMap::from([(
                ARCANE_MISSILES,
                SpellDisplay {
                    channel_interrupt_flags: 0x7c0c, // the real 5143 mask (moving bit 0x8 set)
                    ..Default::default()
                },
            )]));
            let now = Instant::now();
            app.world_mut()
                .resource_mut::<ActiveChannel>()
                .start(ARCANE_MISSILES, 5_000, now);

            run(&mut app, true);

            assert!(
                matches!(
                    rx.try_recv(),
                    Ok(benilla_session::net::ClientCommand::CancelChannelling {
                        spell_id: ARCANE_MISSILES
                    })
                ),
                "the move edge ships CMSG_CANCEL_CHANNELLING"
            );
            assert_eq!(
                app.world().resource::<ActiveChannel>().current(now),
                Some(ARCANE_MISSILES),
                "the mirror stays live — the server's UPDATE(0) is what clears it"
            );
            assert!(
                app.world()
                    .resource::<crate::frames::cast::UnitCasts>()
                    .casting(10),
                "no local bar edge — the bar closes on the wire's UNIT_SPELLCAST_CHANNEL_STOP"
            );
        }
    }

    #[test]
    fn active_channel_tracks_the_wire_lifecycle() {
        let t0 = Instant::now();
        let mut ch = ActiveChannel::default();
        assert_eq!(ch.current(t0), None);

        ch.start(10, 5_000, t0); // a 5 s channel
        assert_eq!(ch.current(t0), Some(10));
        assert_eq!(
            ch.current(t0 + Duration::from_secs(4)),
            Some(10),
            "still live near the end"
        );
        assert_eq!(
            ch.current(t0 + Duration::from_secs(8)),
            None,
            "the slack deadline self-clears a lost UPDATE(0)"
        );

        // Pushback: an update naming less time moves the deadline in.
        ch.start(10, 5_000, t0);
        ch.update(1_000, t0);
        assert_eq!(ch.current(t0 + Duration::from_secs(4)), None);

        ch.start(10, 5_000, t0);
        ch.update(0, t0);
        assert_eq!(ch.current(t0), None);
    }
}
