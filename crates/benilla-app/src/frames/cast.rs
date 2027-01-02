//! Every unit's cast and channel edges, off its packets, the cast send and the local cancel: each
//! applies to the caster's cast state in the turn of the handler or press that made it and fires
//! the `UNIT_SPELLCAST_*` events 3.3.5a's `CastingBarFrame.lua:6-15` registers for, fanned out over
//! the tokens naming the caster (`0x60bf60`: unit, name, rank, castCount). `UnitCastingInfo` and
//! `UnitChannelInfo` read the state through the live view when called. The own-cast lifecycle it
//! reads is `crate::spell`'s.
//!
//! A cast's end runs one path in the reference (`0x7fecc0`): `SUCCEEDED` for a launch (result
//! `0xbb`), else `FAILED_QUIET`, `INTERRUPTED` or `FAILED` by reason, then `STOP` when it was the
//! unit's running cast (`castCount` and spell, `+0xa5c`/`+0xa6c`).

use std::collections::HashMap;

use benilla_formats::SpellDisplay;
use bevy::prelude::*;

use benilla_ui::script::{ScriptValue, UiScript, UnitCast};

use crate::frames::action::Spells;
use crate::ui_host::script::live::UiEvents;
use benilla_session::net::{GuidIndex, NetCommands, ObjectStore, SelfGuid};

/// The pending record a local refusal ends and finishes (`0x808200`): its caster unit guid
/// (`[record+0x10]`, `0x808b5e`), cast count (`[record+0x24]`), the chained cast's unit
/// (`0x80558d`, the pet or the player), the finish's selection gate (`0x805501`) and the
/// record's bound target (`[record+0x30]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RefusalTail {
    pub(crate) caster: u64,
    pub(crate) count: u8,
    pub(crate) unit: Option<u64>,
    pub(crate) gate: bool,
    pub(crate) target: u64,
}

/// The cast attempt's effect-0x4e branch (`0x80d209` -> `0x72c2b0`): the attack icon press and
/// the record `0x80d222` ends with 0xbb when it returns 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AttackIconCall {
    pub caster: Option<u64>,
    pub spell_id: u32,
    pub cast_count: u8,
    /// The caster gate of the record's finish (`0x805501`).
    pub gate: bool,
    /// The attempt's target, `None` the selection.
    pub target: Option<u64>,
}

/// One edge of a unit's cast, queued by the spell's packet handlers, the cast send and the
/// local cancel.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum CastBarEdge {
    /// The cast attempt's effect-0x4e branch: press the attack icon at its target and end the
    /// record with 0xbb when the press returns 1.
    AttackIcon(AttackIconCall),
    /// Our `CMSG_CAST_SPELL` went out (`UNIT_SPELLCAST_SENT`, `0x80b556`), at the bound target or none.
    Sent { spell_id: u32, target: Option<u64> },
    /// `SMSG_SPELL_START`; an instant (`cast_time_ms == 0`) opens no cast (`0x805409`).
    Start {
        caster: u64,
        spell_id: u32,
        cast_count: u8,
        cast_time_ms: u32,
        /// The cast's target guid (`+0xa70`), read by `UnitCastingInfo` for lock-cast text (`0x611df0`).
        target: Option<u64>,
        /// The `CAST_FLAG_IMMUNITY` pair, `(school, mechanic)`, kept on the caster until the next.
        immunities: Option<(u32, u32)>,
        /// `castFlags & 1`: the immunities are kept, nothing else runs (`0x80694e`).
        hidden: bool,
    },
    /// `SMSG_SPELL_GO`: the cast launched; `cast_flags & 1` fires nothing (`0x80e747`).
    Go {
        caster: u64,
        spell_id: u32,
        cast_count: u8,
        cast_flags: u32,
    },
    /// `SMSG_CAST_FAILED`, `SMSG_SPELL_FAILURE`, `SMSG_SPELL_FAILED_OTHER`, or our own cancel;
    /// `reason` in the shared numbering.
    Failed {
        caster: u64,
        spell_id: u32,
        cast_count: u8,
        reason: u8,
    },
    /// A cast attempt ended with result `0xbb` before any send (`0x8055c0`): the profession opener (`0x80d0be`) signals `UNIT_SPELLCAST_SUCCEEDED` through `0x7fecc0` and finishes (`0x8054f0`).
    Succeeded {
        caster: u64,
        spell_id: u32,
        cast_count: u8,
    },
    /// Our cancel (`0x806200`) of a record by its reason (`0x7fedd0`): quiet for Esc's `0x1b` (`0x809aa8`), interrupted for a move's `0x28` (`0x8066ce`).
    Cancelled {
        caster: u64,
        spell_id: u32,
        cast_count: u8,
        reason: u8,
    },
    /// The targeting cursor's cast cancelled (`0x809a60` -> `0x806200`, reason `0x1b`), its caster `None` for the active player: the end and the finish when the caster resolves (`0x806345`), then the repeat stop (`0x806375`).
    CursorStop {
        caster: Option<u64>,
        /// The stopped record, which the VM's reads and verbs still find at the end's signal (`0x7fee2c`).
        record: crate::spell::targeting::CursorRecord,
        /// `false` for a stop of the record whose end is signalling, whose nested end is not signalled again (docs/DEVIATIONS.md).
        signal: bool,
    },
    /// `SMSG_SPELL_DELAYED`: pushback moves the running cast's start and end out by `delay_ms`.
    Delayed { caster: u64, delay_ms: u32 },
    /// `MSG_CHANNEL_START`.
    ChannelStart {
        caster: u64,
        spell_id: u32,
        duration_ms: u32,
    },
    /// `MSG_CHANNEL_UPDATE`: the time left, 0 when the channel is over.
    ChannelUpdate { caster: u64, remaining_ms: u32 },
    /// `SMSG_RESUME_CAST_BAR`: a cast or channel already running, ending `remaining_ms` from now
    /// after `total_ms` in all.
    Resume {
        caster: u64,
        /// The packet's target guid, which `0x72ac50` stores at `+0xa70` as the start does.
        target: Option<u64>,
        spell_id: u32,
        remaining_ms: u32,
        total_ms: u32,
    },
    /// The send's GCD start armed (`0x805d70`), after its `SENT`: the spellbook's cooldown
    /// signals, then the usable update for an on-hold spell (`0x805ec3`, `0x805ed1`).
    CooldownStart { on_hold: bool },
    /// Our cast's start visuals or its finish ran the selection update (`0x53b480`).
    Selection,
    /// A plain signal a write inside the press raised, such as the auto-repeat spell's.
    Signal(&'static str),
    /// A signal with its arguments, raised inside the press.
    Event(&'static str, Vec<benilla_ui::script::ScriptValue>),
    /// A held item unlocked inside the press (`0x513770`).
    ItemUnlocked(u64),
    /// A looted game object set ready inside the press (`0x70f7d0` at `0x58971c`).
    GameObjectReady(u64),
    /// Our loot closed inside the press, whose clear re-picks our base (`0x6cede1`).
    LootRepick,
    /// A cancelled cast's item, which the trade's enchanting item is released against, ahead of the cancel's send and end (`0x806258`).
    CastItemCancelled(u64),
    /// A refusal's line, shown where it is raised (`0x808200`), and with a record its cast's end
    /// (`0x808b75`).
    Refused {
        fail: crate::frames::action::CastFail,
        tail: Option<RefusalTail>,
    },
    /// A line the press raised through the message display (`0x5216f0`), such as an attack
    /// refusal.
    Line(benilla_ui::frames::action::errors::UiError),
    /// The cast send's rest after its `SENT` (`0x80b573`, `0x80b583`), run at its step.
    SendTail(crate::spell::SendTail),
    /// A refused cast's finish (`0x8054f0`): the `modalNextSpell` chain, the record's release and
    /// the selection update, at its step ahead of the attempt tail.
    RefusalFinish(crate::spell::RefusalFinish),
    /// The cast attempt's rungs below the targeting cursor's stop, run after the stop's selection update (`0x80d3ce`, `0x8054f0`).
    LadderRest(crate::spell::LadderRest),
    /// The cast attempt's attack pick (`0x80d661`), its rest queued behind its setter's signals.
    AttackPick(crate::spell::LadderRest),
    /// The pending send from its form drop on: the drop's aura cancels, the packet and what follows it, after the drop's listeners (`0x80324d`, `0x803458`, `0x80b4ee`).
    SendCommit(crate::spell::SendCommit),
    /// The attempt's click at its step (`0x80d6de`-`0x80d70f`).
    CastSound(crate::spell::CastSound),
    /// The attempt's pending bail: the refusal kit, with `Sound_EnableErrorSpeech` on (`0x80d385`-`0x80d3c1`).
    PendingBail,
    /// Our aura cancel's early form drop for this spell (`0x80324d` -> `0x721cf0`).
    FormCancel(u32),
    /// Our aura cancel whole: its form drop, then `CMSG_CANCEL_AURA` after the drop's listeners (`0x80324d`, `0x803458`).
    AuraCancel(u32),
    /// The item use's rest after its form leave (`0x709338` -> `0x726ce0`): the bind deferral and the cast (`0x70933d`), after the drop's listeners.
    ItemUseRest(benilla_ui::frames::items::ItemUseRest),
    /// A profession opener's open of the crafting list (`0x80d0ab` -> `0x5de120`), at the press's step.
    TradeSkillOpen(u32),
    /// A cancel's repeat stop, its caller passing it on (`0x806375` -> `0x5d9ff0`): a waiting craft repeat cleared with `UPDATE_TRADESKILL_RECAST`.
    RecastStop,
    /// Cancel every pending record of `spell_id` but `except` at this edge's turn (`0x806440` -> `0x806200`, reason `0x1b`).
    AutoRepeatRecords {
        spell_id: u32,
        except: Option<(u32, u8)>,
    },
    /// The auto-repeat cancel's tail after the record cancel's handlers (`0x8075ea`-`0x80763c`): the repeat clears (`0x8075fb`), `STOP_AUTOREPEAT_SPELL` fires (`0x807609`) and the melee leave waits for its handlers (`0x807616`).
    AutoRepeatFinish,
    /// `0x807616` -> `0x6d5f70`: a stop handler restarted the repeat, the melee leave.
    AutoRepeatMeleeLeave,
    /// The form drop's aura cancels after its listeners (`0x803458`), when the send stops at the flying leg (`0x80afe3`).
    CancelAuras(Vec<u32>),
    /// The targeting cursor's arm re-walks the mouse focus on the next layer update (`0x80d8e5`).
    TargetingRepick,
}

impl CastBarEdge {
    /// A press's rest that runs as a step of its own after the listeners before it.
    #[cfg(test)]
    pub(crate) fn is_step(&self) -> bool {
        matches!(
            self,
            Self::SendTail(_)
                | Self::RefusalFinish(_)
                | Self::LadderRest(_)
                | Self::AttackPick(_)
                | Self::AttackIcon(_)
                | Self::SendCommit(_)
                | Self::ItemUseRest(_)
                | Self::AutoRepeatRecords { .. }
                | Self::AutoRepeatFinish
                | Self::AutoRepeatMeleeLeave
                | Self::CancelAuras(_)
        )
    }
}

/// The kit the pending bail plays (`0x80d3b2`).
const PENDING_BAIL_KIT: &str = "igPlayerInviteDecline";

/// A press's signal joins its edges, in order with the send's and the cancel's.
impl crate::frames::action::signals::SignalSink for PressSignals<'_> {
    fn signal(&mut self, event: &'static str) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::Signal(event));
        }
    }

    fn fire(&mut self, event: &'static str, args: Vec<benilla_ui::script::ScriptValue>) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::Event(event, args));
        }
    }

    fn unlock_item(&mut self, guid: u64) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::ItemUnlocked(guid));
        }
    }

    fn ready_game_object(&mut self, guid: u64) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::GameObjectReady(guid));
        }
    }

    fn loot_repicks(&mut self) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::LootRepick);
        }
    }

    fn line(&mut self, line: benilla_ui::frames::action::errors::UiError) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::Line(line));
        }
    }

    fn cancel_auto_repeat_records(&mut self, spell_id: u32, except: Option<(u32, u8)>) -> bool {
        let Some(edges) = self.edges.as_mut() else {
            return false;
        };
        edges
            .0
            .push(CastBarEdge::AutoRepeatRecords { spell_id, except });
        edges.0.push(CastBarEdge::AutoRepeatFinish);
        true
    }
}

impl crate::ui_host::script::live::QueuedStep for CastBarEdge {
    fn run(self: Box<Self>, world: &mut World) {
        apply_edge(world, *self);
    }

    #[cfg(test)]
    fn name(&self) -> &'static str {
        "<cast edge>"
    }
}

impl UiEvents {
    /// Apply a cast or channel edge to its caster in turn with the events around it, as the
    /// handler or press that made it does; its `UNIT_SPELLCAST_*` events fire next.
    pub(crate) fn cast_edge(&mut self, edge: CastBarEdge) {
        self.step(edge);
    }

    /// The cast refusals queued, taken.
    #[cfg(test)]
    pub(crate) fn take_refusals(&mut self) -> Vec<crate::frames::action::CastFail> {
        self.take_steps(|e| matches!(e, CastBarEdge::Refused { .. }))
            .into_iter()
            .filter_map(|e| match e {
                CastBarEdge::Refused { fail, .. } => Some(fail),
                _ => None,
            })
            .collect()
    }

    /// The press steps queued (a send's rest, an attempt's rest), taken in order.
    #[cfg(test)]
    pub(crate) fn take_press_steps(&mut self) -> Vec<CastBarEdge> {
        self.take_steps(CastBarEdge::is_step)
    }

    /// The cast edges queued, in order.
    #[cfg(test)]
    pub(crate) fn cast_edges(&self) -> Vec<CastBarEdge> {
        self.steps::<CastBarEdge>().cloned().collect()
    }
}

/// A press's refusal joins its edges, in order with its signals.
impl crate::frames::action::CastRefusals for PressSignals<'_> {
    fn refuse(&mut self, fail: crate::frames::action::CastFail) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::Refused { fail, tail: None });
        }
    }
}

/// The edges presses made and not yet fired, shared by every ladder and cancel.
#[derive(Resource, Default)]
pub(crate) struct PressEdges(Vec<CastBarEdge>);

impl PressEdges {
    /// Run every waiting send's rest and ladder rest in order, as their steps would after the listeners before them: a harness that runs the ladder as a one-shot system and fires nothing.
    #[cfg(test)]
    pub(crate) fn run_tails(world: &mut World) {
        loop {
            let step = world.get_resource_mut::<PressEdges>().and_then(|mut e| {
                let at = e.0.iter().position(CastBarEdge::is_step)?;
                Some(e.0.remove(at))
            });
            let Some(step) = step else { return };
            world.get_resource_or_init::<UiEvents>();
            match step {
                CastBarEdge::SendTail(tail) => world
                    .run_system_cached_with(crate::spell::run_send_tail, tail)
                    .expect("the tail runs"),
                CastBarEdge::RefusalFinish(finish) => {
                    crate::spell::net::finish_refused(world, finish)
                }
                CastBarEdge::LadderRest(rest) => world
                    .run_system_cached_with(crate::spell::run_ladder_rest, rest)
                    .expect("the ladder's rest runs"),
                CastBarEdge::AttackPick(rest) => crate::spell::attack_pick_step(world, rest),
                CastBarEdge::AttackIcon(call) => apply_attack_icon(world, call),
                CastBarEdge::SendCommit(commit) => world
                    .run_system_cached_with(crate::spell::run_send_commit, commit)
                    .expect("the send's commit runs"),
                step @ (CastBarEdge::AutoRepeatRecords { .. }
                | CastBarEdge::AutoRepeatFinish
                | CastBarEdge::AutoRepeatMeleeLeave
                | CastBarEdge::CancelAuras(_)) => apply_edge(world, step),
                _ => unreachable!(),
            }
            // A step the step queued runs next; its other raises wait on the queue unfired.
            let steps = world.resource_mut::<UiEvents>().take_press_steps();
            if let Some(mut edges) = world.get_resource_mut::<PressEdges>() {
                for (i, step) in steps.into_iter().enumerate() {
                    edges.0.insert(i, step);
                }
            }
        }
    }

    /// The edges waiting, in order.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> &[CastBarEdge] {
        &self.0
    }

    /// The press steps waiting, taken in order; the other edges stay.
    #[cfg(test)]
    pub(crate) fn take_steps(&mut self) -> Vec<CastBarEdge> {
        let (steps, rest) = std::mem::take(&mut self.0)
            .into_iter()
            .partition(CastBarEdge::is_step);
        self.0 = rest;
        steps
    }

    /// The refusal edges waiting, taken whole so a test can apply them.
    #[cfg(test)]
    pub(crate) fn take_refused_edges(&mut self) -> Vec<CastBarEdge> {
        let mut out = Vec::new();
        self.0.retain(|e| match e {
            CastBarEdge::Refused { .. } => {
                out.push(e.clone());
                false
            }
            _ => true,
        });
        out
    }

    /// The refusals waiting, taken.
    #[cfg(test)]
    pub(crate) fn take_refusals(&mut self) -> Vec<crate::frames::action::CastFail> {
        let mut out = Vec::new();
        self.0.retain(|e| match e {
            CastBarEdge::Refused { fail, .. } => {
                out.push(*fail);
                false
            }
            _ => true,
        });
        out
    }
}

/// The edges a press makes (`SENT` `0x80b556`, the cancel's end `0x806200`, a refusal's line `0x808200`), fired in order as the press returns with the `World` lent ([`apply_edge`]); a handler defers them ([`Self::defer`]).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct PressSignals<'w> {
    // `Option`: a ladder runs in harnesses without the cast plugin, which signal nothing.
    edges: Option<ResMut<'w, PressEdges>>,
    macro_casts: Option<Res<'w, MacroCasts>>,
}

/// The VM's macro run ([`benilla_ui::script::MacroRun`]), set as the `World` is lent to it.
#[derive(Resource)]
pub(crate) struct MacroCasts(pub(crate) benilla_ui::script::MacroRun);

impl MacroCasts {
    /// `0x7fd410`, `0x8085b1`: a refused or abandoned cast of a spell with both start-recovery
    /// fields closes the running macro's global-cooldown casts.
    pub(crate) fn refused(&self, def: Option<&SpellDisplay>) {
        if def.is_some_and(|d| d.start_recovery_category != 0 && d.start_recovery_ms != 0) {
            self.0.close_gcd_cast();
        }
    }
}

impl PressSignals<'_> {
    /// `0x80d06f` -> `0x50f4d0(2)`: whether the attempt goes on, which a spell with a
    /// start-recovery time does not after a refused one in the same macro run.
    pub(crate) fn macro_allows(&self, def: Option<&SpellDisplay>) -> bool {
        def.is_none_or(|d| d.start_recovery_ms == 0)
            || self
                .macro_casts
                .as_ref()
                .is_none_or(|m| m.0.gcd_cast_open())
    }

    /// [`MacroCasts::refused`].
    pub(crate) fn macro_refused(&self, def: Option<&SpellDisplay>) {
        if let Some(m) = self.macro_casts.as_ref() {
            m.refused(def);
        }
    }

    /// `CMSG_CAST_SPELL` went out at `target`, or none: `UNIT_SPELLCAST_SENT` (`0x80b556`), then
    /// the start visuals' selection update (`0x80b573`).
    pub(crate) fn sent(&mut self, spell_id: u32, target: Option<u64>) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::Sent { spell_id, target });
            edges.0.push(CastBarEdge::Selection);
        }
    }

    /// The send's GCD start armed: its signals after the send's events (`0x805ec3`, `0x805ed1`).
    pub(crate) fn cooldown_start(&mut self, on_hold: bool) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::CooldownStart { on_hold });
        }
    }

    /// The targeting cursor's arm re-walks the mouse focus (`0x80d8e5`).
    pub(crate) fn targeting_repick(&mut self) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::TargetingRepick);
        }
    }

    /// The selection update a press runs in place: the targeting cursor's arm (`0x80d806`), or its
    /// pending cast ended without a send (`0x806366`, `0x8054f0`).
    pub(crate) fn selection(&mut self) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::Selection);
        }
    }

    /// A refused cast's finish (`0x8054f0`), run at the press's step ahead of the attempt tail.
    pub(crate) fn finish_refused(&mut self, finish: crate::spell::RefusalFinish) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::RefusalFinish(finish));
        }
    }

    /// A local refusal with its record's tail (`0x808200`): the line, then the cast's end, and the
    /// finish the caller queues behind it (`0x8054f0`).
    pub(crate) fn refuse_cast(&mut self, fail: crate::frames::action::CastFail, tail: RefusalTail) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::Refused {
                fail,
                tail: Some(tail),
            });
        }
    }

    /// A cast attempt ended with result `0xbb` before any send (`0x8055c0`): its `SUCCEEDED` signal.
    pub(crate) fn succeeded(&mut self, caster: u64, spell_id: u32, cast_count: u8) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::Succeeded {
                caster,
                spell_id,
                cast_count,
            });
        }
    }

    /// A cast is being cancelled (`0x806200`): the item that cast it, when one did (`0x80624d`).
    pub(crate) fn cast_item_cancelled(&mut self, item: Option<u64>) {
        if let (Some(edges), Some(item)) = (self.edges.as_mut(), item.filter(|&g| g != 0)) {
            edges.0.push(CastBarEdge::CastItemCancelled(item));
        }
    }

    /// The targeting stop's edges ([`crate::spell::SpellTargeting::stop`]), in order with the press's other edges.
    pub(crate) fn cursor_stop(&mut self, stop: Vec<CastBarEdge>) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.extend(stop);
        }
    }

    /// Our cancelled record (`0x806200`) by its caller's `reason`: its end, then the shared finish (`0x806366` -> `0x8054f0`) or the selection update alone without a record, then the repeat stop when the caller asks it (`0x806375`).
    pub(crate) fn cancelled(
        &mut self,
        caster: u64,
        spell_id: u32,
        cast_count: u8,
        reason: u8,
        stop_recast: bool,
        finish: Option<crate::spell::RefusalFinish>,
    ) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::Cancelled {
                caster,
                spell_id,
                cast_count,
                reason,
            });
            match finish {
                Some(finish) => edges.0.push(CastBarEdge::RefusalFinish(finish)),
                None => edges.0.push(CastBarEdge::Selection),
            }
            if stop_recast {
                edges.0.push(CastBarEdge::RecastStop);
            }
        }
    }

    /// A cancel's repeat stop alone (`0x806375`), for a cancelled record with no cast to end.
    pub(crate) fn recast_stop(&mut self) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::RecastStop);
        }
    }

    /// Our aura cancel of `spell_id` (`0x802f80`): its early form drop at the step, in order with the press's other edges (`0x80324d`).
    pub(crate) fn form_cancel(&mut self, spell_id: u32) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::FormCancel(spell_id));
        }
    }

    /// The form drop's aura cancels after its listeners (`0x803458`), when the send stops at the flying leg (`0x80afe3`).
    pub(crate) fn cancel_auras(&mut self, spell_ids: Vec<u32>) {
        if let (Some(edges), false) = (self.edges.as_mut(), spell_ids.is_empty()) {
            edges.0.push(CastBarEdge::CancelAuras(spell_ids));
        }
    }

    /// Our aura cancel of `spell_id` (`0x802f80`): its form drop, then its send after the drop's listeners (`0x80324d`, `0x803458`).
    pub(crate) fn aura_cancel(&mut self, spell_id: u32) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::AuraCancel(spell_id));
        }
    }

    /// The item use's rest after its form leave (`0x709338`), run after the drop's listeners.
    pub(crate) fn item_use_rest(&mut self, rest: benilla_ui::frames::items::ItemUseRest) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::ItemUseRest(rest));
        }
    }

    /// The attempt's click, if it has one.
    pub(crate) fn cast_sound(&mut self, sound: Option<crate::spell::CastSound>) {
        if let (Some(edges), Some(sound)) = (self.edges.as_mut(), sound) {
            edges.0.push(CastBarEdge::CastSound(sound));
        }
    }

    /// The attempt's pending bail (`0x80d385`): its sound at the step.
    pub(crate) fn pending_bail(&mut self) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::PendingBail);
        }
    }

    /// Whether the edges fire at a step with the `World` lent, so the send's rest can wait for its `SENT` listeners; a harness without the cast plugin runs it in place.
    pub(crate) fn raises_at_step(&self) -> bool {
        self.edges.is_some()
    }

    /// The cast send's rest, run after the `SENT` raised before it (`0x80b556`, `0x80b573`).
    pub(crate) fn tail(&mut self, tail: crate::spell::SendTail) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::SendTail(tail));
        }
    }

    /// A profession opener's open (`0x80d0ab` -> `0x5de120`), run at the press's step.
    pub(crate) fn trade_skill_open(&mut self, spell_id: u32) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::TradeSkillOpen(spell_id));
        }
    }

    /// The cast attempt's rungs after the cursor's stop, run after its selection update.
    pub(crate) fn ladder_rest(&mut self, rest: crate::spell::LadderRest) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::LadderRest(rest));
        }
    }

    /// The cast attempt's attack pick, then its rungs below after the setter's listeners.
    pub(crate) fn attack_pick(&mut self, rest: crate::spell::LadderRest) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::AttackPick(rest));
        }
    }

    /// The cast attempt's effect-0x4e attack icon press (`0x80d209`).
    pub(crate) fn attack_icon(&mut self, call: AttackIconCall) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::AttackIcon(call));
        }
    }

    /// The pending send's packet and what follows it, after its form drop's listeners.
    pub(crate) fn send_commit(&mut self, commit: crate::spell::SendCommit) {
        if let Some(edges) = self.edges.as_mut() {
            edges.0.push(CastBarEdge::SendCommit(commit));
        }
    }

    fn take(&mut self) -> Vec<CastBarEdge> {
        self.edges
            .as_mut()
            .map(|e| std::mem::take(&mut e.0))
            .unwrap_or_default()
    }

    /// Hand the edges to the queue a packet handler fires in its turn.
    pub(crate) fn defer(&mut self, ui: &mut UiEvents) {
        for edge in self.take() {
            ui.cast_edge(edge);
        }
    }

    /// Hand the edges to the queue and fire it once the calling system's commands apply: a system
    /// without the VM.
    #[cfg(test)]
    pub(crate) fn flush(&mut self, ecs: &mut Commands) {
        let edges = self.take();
        if edges.is_empty() {
            return;
        }
        ecs.queue(move |world: &mut World| {
            if let Some(mut ui) = world.get_resource_mut::<UiEvents>() {
                for edge in edges {
                    ui.cast_edge(edge);
                }
            }
            crate::ui_host::script::live::fire_handler_events(world);
        });
    }

    /// The edges waiting, in order.
    #[cfg(test)]
    pub(crate) fn pending(&self) -> &[CastBarEdge] {
        self.edges.as_ref().map_or(&[], |e| &e.0)
    }
}

/// Each unit's running cast and channel as the unit holds them: `(spell, castCount)` and the
/// window on the `GetTime` clock in ms. Every loan of the live view owns it: the edges and the
/// aura path write it in turn, and the units' feed re-reads a new target's bit.
#[derive(Resource, Default)]
pub(crate) struct UnitCasts {
    casts: HashMap<u64, Running>,
    channels: HashMap<u64, Running>,
    /// Each unit's state bit `+0xa34 & 8`, set by the reference's not-interruptible evaluation
    /// (`0x7262e0`) and kept until its next evaluation.
    not_interruptible: HashMap<u64, bool>,
    /// Each caster's last cast immunities, `(school, mechanic)` (`+0xa64`, `+0xa68`).
    immunities: HashMap<u64, (u32, u32)>,
}

impl UnitCasts {
    /// The reference's not-interruptible test (`0x71ab20`): the unit's bit, and any of the player's
    /// masks, the two specials only against a non-player.
    fn reads_not_interruptible(&self, caster: u64, schools: InterruptSchools) -> bool {
        self.not_interruptible
            .get(&caster)
            .copied()
            .unwrap_or(false)
            && schools.against(is_player(caster)).any()
    }

    /// The unit's cast, or with `channel` its channel, as `UnitCastingInfo` and `UnitChannelInfo`
    /// read it at the call.
    pub(crate) fn live_cast(
        &self,
        guid: u64,
        channel: bool,
        spells: Option<&Spells>,
        schools: InterruptSchools,
        lock_sources: LockTextSources<'_, '_>,
    ) -> Option<UnitCast> {
        let run = *if channel {
            self.channels.get(&guid)
        } else {
            self.casts.get(&guid)
        }?;
        Some(unit_cast(
            spells,
            run,
            channel,
            self.reads_not_interruptible(guid, schools),
            Some(&lock_sources),
        ))
    }

    /// What the plate's cast setter reads off `guid` (`0x720e50`): its channel first, else its
    /// cast.
    pub(crate) fn plate_source(
        &self,
        guid: u64,
        schools: InterruptSchools,
    ) -> Option<crate::units::vplates::CastSource> {
        let (run, channel) = match (self.channels.get(&guid), self.casts.get(&guid)) {
            (Some(r), _) => (r, true),
            (None, Some(r)) => (r, false),
            (None, None) => return None,
        };
        Some(crate::units::vplates::CastSource {
            spell_id: run.spell_id,
            channel,
            start_ms: run.start_ms,
            end_ms: run.end_ms,
            not_interruptible: self.reads_not_interruptible(guid, schools),
        })
    }
}

/// A unit guid of the player kind.
fn is_player(guid: u64) -> bool {
    benilla_protocol::guid::is_player(guid)
}

/// The spell book update's four school masks (`0x53cd48`-`0x53ce75`) over the known spells: an
/// interrupt (effect 68), a silence (an aura 27), and the `AttributesEx7` specials `0x800` and
/// `0x1000`. The book's handlers rebuild them as the book changes ([`book_updated`]).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InterruptSchools {
    interrupt: u32,
    silence: u32,
    interrupt_special: u32,
    silence_special: u32,
}

impl InterruptSchools {
    pub(crate) fn of<'a>(known: impl IntoIterator<Item = &'a SpellDisplay>) -> Self {
        let mut m = Self::default();
        for d in known {
            for j in 0..3 {
                match d.effects[j] {
                    6 if d.effect_apply_aura[j] == 27 => m.silence |= d.school_mask,
                    68 => m.interrupt |= d.school_mask,
                    _ => {}
                }
            }
            if d.attributes_ex7 & 0x800 != 0 {
                m.interrupt_special |= d.school_mask;
            }
            if d.attributes_ex7 & 0x1000 != 0 {
                m.silence_special |= d.school_mask;
            }
        }
        m
    }

    /// The masks against a caster: the specials count only against a non-player (`0x71ab30`).
    fn against(mut self, caster_is_player: bool) -> Self {
        if caster_is_player {
            self.interrupt_special = 0;
            self.silence_special = 0;
        }
        self
    }

    fn any(self) -> bool {
        self.interrupt | self.silence | self.interrupt_special | self.silence_special != 0
    }

    fn clear_interrupt(&mut self) {
        self.interrupt = 0;
        self.interrupt_special = 0;
    }

    fn clear_silence(&mut self) {
        self.silence = 0;
        self.silence_special = 0;
    }

    fn clear_schools(&mut self, schools: u32) {
        self.interrupt &= !schools;
        self.interrupt_special &= !schools;
        self.silence &= !schools;
        self.silence_special &= !schools;
    }
}

/// The reference's not-interruptible evaluation (`0x7262e0`): the bit for a cast of `d`. Never
/// under `AttributesEx7 & 0x2000`; always for a spell no silence prevents (`PreventionType != 1`);
/// otherwise when the player's masks against the caster are left empty by its cast immunities
/// (mechanic 26 interrupt, 9 silence, else the school mask) and its aura immunities (37 to 68, 38
/// to 27, 39 by school, 77 to 9 or 26). Masks empty from the start leave the bit clear.
fn not_interruptible_bit<'a>(
    d: &SpellDisplay,
    schools: InterruptSchools,
    have_player: bool,
    (school_imm, mechanic_imm): (u32, u32),
    aura_spells: impl IntoIterator<Item = &'a SpellDisplay>,
) -> bool {
    if d.attributes_ex7 & 0x2000 != 0 {
        return false;
    }
    if !have_player || d.prevention_type != 1 {
        return true;
    }
    let mut m = schools;
    if !m.any() {
        return false;
    }
    if mechanic_imm & 0x0400_0000 != 0 {
        m.clear_interrupt();
    } else if school_imm != 0 {
        m.interrupt &= !school_imm;
        m.interrupt_special &= !school_imm;
    }
    if mechanic_imm & 0x200 != 0 {
        m.clear_silence();
    } else if school_imm != 0 {
        m.silence &= !school_imm;
        m.silence_special &= !school_imm;
    }
    for aura in aura_spells {
        if !m.any() {
            break;
        }
        for j in 0..3 {
            let misc = aura.effect_misc_value[j];
            match aura.effect_apply_aura[j] {
                37 if misc == 68 => m.clear_interrupt(),
                38 if misc == 27 => m.clear_silence(),
                39 => m.clear_schools(misc as u32),
                77 if misc == 9 => m.clear_silence(),
                77 if misc == 26 => m.clear_interrupt(),
                _ => {}
            }
        }
    }
    !m.any()
}

/// What `UnitCastingInfo` (`0x611df0`) reads to resolve a lock cast's open/close text off its
/// target GameObject.
pub(crate) struct LockTextSources<'a, 's> {
    pub(crate) index: Option<&'a GuidIndex>,
    pub(crate) stores: &'a Query<'a, 's, &'static ObjectStore>,
    pub(crate) go_templates: Option<&'a crate::game_world::go_templates::GameObjectTemplates>,
    pub(crate) locks: Option<&'a crate::game_world::go_templates::Locks>,
}

impl LockTextSources<'_, '_> {
    /// `UnitCastingInfo` (`0x611df0`): when the cast targets a held GameObject whose `Lock.dbc`
    /// row has a `LOCK_KEY_SKILL` (2) entry matching an `OPEN_LOCK` (33) effect's misc value,
    /// returns the GameObject's open text (`0x70ba70`) for action 0 or 1, or close text
    /// (`0x70ba90`) for action 2, when non-empty.
    fn lock_text(&self, target_guid: u64, display: &SpellDisplay) -> Option<String> {
        let entity = *self.index?.0.get(&target_guid)?;
        let store = self.stores.get(entity).ok()?;
        if !matches!(
            store.0.object_type(),
            Some(benilla_protocol::messages::ObjectType::GameObject)
        ) {
            return None;
        }
        let tpl = self.go_templates?.get(target_guid)?;
        if tpl.lock_id == 0 {
            return None;
        }
        let slots = self.locks?.0.slots(tpl.lock_id)?;
        let mut text = "";
        for (&effect, &misc) in display.effects.iter().zip(&display.effect_misc_value) {
            if effect != 0x21 {
                continue;
            }
            for slot in slots {
                if slot.key_type == benilla_formats::LOCK_KEY_SKILL && misc == slot.index as i32 {
                    match slot.action {
                        0 | 1 => text = &tpl.open_text,
                        2 => text = &tpl.close_text,
                        _ => {}
                    }
                    break;
                }
            }
        }
        (!text.is_empty()).then(|| text.to_string())
    }
}

#[derive(Clone, Copy, Debug)]
struct Running {
    spell_id: u32,
    cast_count: u8,
    start_ms: f64,
    end_ms: f64,
    target_guid: Option<u64>,
}

/// Whether a cast or channel raises its events, the gate both the start (`0x80540f`) and the
/// channel handlers (`0x801cf3`, `0x801e27`) apply: `AttributesEx4 & 0x8000000` always passes,
/// `Attributes & 2` (a ranged-slot spell) never does, the active player passes, and anyone else
/// fails on `Attributes & 0x180` or `AttributesEx4 & 1`, and a channel also on
/// `AttributesEx3 & 0x2000`.
pub(crate) fn raises_events(d: &SpellDisplay, is_self: bool, channel: bool) -> bool {
    if d.attributes_ex4 & 0x0800_0000 != 0 {
        return true;
    }
    if d.attributes & 0x2 != 0 {
        return false;
    }
    if is_self {
        return true;
    }
    d.attributes & 0x180 == 0
        && d.attributes_ex4 & 0x1 == 0
        && !(channel && d.attributes_ex3 & 0x2000 != 0)
}

/// The event an ended cast raises by its reason (`0x7fedd0`-`0x7fee0f`): `DONT_REPORT`,
/// `SPELL_IN_PROGRESS` and `CHARMED` are quiet, the two interrupts are `INTERRUPTED`, the rest
/// `FAILED`.
fn end_event(reason: u8) -> &'static str {
    match benilla_ui::frames::action::cast_fail::CAST_FAIL_KEYS
        .get(usize::from(reason))
        .copied()
        .unwrap_or("")
    {
        "SPELL_FAILED_DONT_REPORT" | "SPELL_FAILED_SPELL_IN_PROGRESS" | "SPELL_FAILED_CHARMED" => {
            "UNIT_SPELLCAST_FAILED_QUIET"
        }
        "SPELL_FAILED_INTERRUPTED" | "SPELL_FAILED_INTERRUPTED_COMBAT" => {
            "UNIT_SPELLCAST_INTERRUPTED"
        }
        _ => "UNIT_SPELLCAST_FAILED",
    }
}

/// `AttributesEx` bit 2, the channel test the resume handler applies (`0x80215e`).
const ATTR_EX_CHANNELED_1: u32 = 0x4;

/// A local cancel's end event by the 12340 wire reason its caller passes to `0x806200`.
fn cancel_event(reason: u8) -> &'static str {
    end_event(benilla_protocol::messages::wotlk_cast_fail_shared(reason))
}

/// The spell's `(name, rank)`, `("", "")` for an id with no row.
fn name_rank(spells: Option<&Spells>, id: u32) -> (String, String) {
    spells
        .and_then(|s| s.catalog.get(id))
        .map(|d| (d.name.clone(), d.rank.clone().unwrap_or_default()))
        .unwrap_or_default()
}

/// The event arguments after the token: name, rank, castCount.
fn spell_args(spells: Option<&Spells>, id: u32, cast_count: u8) -> Vec<ScriptValue> {
    let (name, rank) = name_rank(spells, id);
    vec![
        ScriptValue::Str(name),
        ScriptValue::Str(rank),
        ScriptValue::Int(i64::from(cast_count)),
    ]
}

/// The cast as `UnitCastingInfo`/`UnitChannelInfo` read it. A cast's text is its name, empty under
/// `AttributesEx3 & 4` (`0x611e81`); a channel's, as the `"player"` token reads it, is its name
/// only with `AttributesEx` bit 29 (`0x612151`), else the Lua global `CHANNELING`, which the verb
/// reads.
fn unit_cast(
    spells: Option<&Spells>,
    run: Running,
    channel: bool,
    not_interruptible: bool,
    lock_sources: Option<&LockTextSources<'_, '_>>,
) -> UnitCast {
    let display = spells.and_then(|s| s.catalog.get(run.spell_id));
    let (name, rank) = name_rank(spells, run.spell_id);
    let mut text = match display {
        Some(d) if !channel && d.no_casting_bar_text() => String::new(),
        _ => name.clone(),
    };
    if !channel {
        if let (Some(target), Some(d), Some(sources)) = (run.target_guid, display, lock_sources) {
            if let Some(lock_text) = sources.lock_text(target, d) {
                text = lock_text;
            }
        }
    }
    UnitCast {
        channeling_text: channel && display.is_some_and(|d| !d.channel_bar_own_name()),
        name,
        rank,
        text,
        texture: display.and_then(|d| d.icon.clone()),
        start_ms: run.start_ms,
        end_ms: run.end_ms,
        // `Attributes & 0x20` (`0x611fa8`).
        trade_skill: display.is_some_and(|d| d.attributes & 0x20 != 0),
        cast_count: run.cast_count,
        not_interruptible,
    }
}

/// What names `UNIT_SPELLCAST_SENT`'s target.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct SentTarget<'w, 's> {
    names: Res<'w, crate::units::names::NameCache>,
    commands: Res<'w, NetCommands>,
    stores: Query<'w, 's, &'static ObjectStore>,
    auras: Query<'w, 's, &'static crate::units::unit_auras::UnitAuras>,
    spells: Option<Res<'w, Spells>>,
    go_templates: Option<Res<'w, crate::game_world::go_templates::GameObjectTemplates>>,
    script: Option<NonSend<'w, UiScript>>,
}

impl SentTarget<'_, '_> {
    /// `0x74d750`'s object name: GameObject template (`0x74d856`), unit name cache with aura-279 follow (`0x74d891` -> `0x72a000`), `None` for a corpse or uncached name (`0x74d8ef`).
    fn object_name(&self, guid: u64, index: &GuidIndex) -> Option<String> {
        let held = |g: u64| index.0.get(&g).and_then(|&e| self.stores.get(e).ok());
        let held_auras = |g: u64| index.0.get(&g).and_then(|&e| self.auras.get(e).ok());
        let effect_auras = |id: u32| {
            self.spells
                .as_deref()
                .and_then(|s| s.catalog.get(id))
                .map(|d| d.effect_apply_aura)
        };
        crate::units::nameplates::OwnerName::resolve(
            guid,
            held,
            held_auras,
            effect_auras,
            &self.names,
            self.go_templates.as_deref(),
            &self.commands,
        )
        .text_or_none()
    }

    /// The by-guid name's text for an object it cannot name: the string lookup of `UNKNOWNOBJECT`,
    /// else the literal (`0x74d8ef`-`0x74d90b`).
    fn unknown_object(&self) -> String {
        self.script
            .as_deref()
            .map_or_else(|| "UKNOWNOBJECT".to_owned(), UiScript::unknown_object)
    }

    /// `("player", name, rank, target)`, the target's name (`0x74d750`) or `""` (`0x80b533`).
    fn args(
        &self,
        index: &GuidIndex,
        spells: Option<&Spells>,
        spell_id: u32,
        target: Option<u64>,
    ) -> Vec<ScriptValue> {
        let target = match target.filter(|&g| g != 0) {
            Some(g) => self
                .object_name(g, index)
                .unwrap_or_else(|| self.unknown_object()),
            None => String::new(),
        };
        let (name, rank) = name_rank(spells, spell_id);
        vec![
            ScriptValue::Str("player".into()),
            ScriptValue::Str(name),
            ScriptValue::Str(rank),
            ScriptValue::Str(target),
        ]
    }
}

/// Apply `edge` to its caster's cast state and queue its `UNIT_SPELLCAST_*` events, with the
/// `World` lent between the events around it.
pub(crate) fn apply_edge(world: &mut World, edge: CastBarEdge) {
    match edge {
        CastBarEdge::Refused { fail, tail } => {
            crate::frames::action::show_refusal_edge(world, fail, tail);
            return;
        }
        CastBarEdge::Line(line) => {
            crate::frames::action::show_line_in_world(world, "ui_cast", line);
            return;
        }
        _ => {}
    }
    if let CastBarEdge::ItemUnlocked(guid) = edge {
        crate::frames::loot::unlock_item_now(world, guid);
        return;
    }
    if let CastBarEdge::GameObjectReady(guid) = edge {
        crate::game_world::go_anim::ready_looted_go(world, guid);
        return;
    }
    if matches!(edge, CastBarEdge::LootRepick) {
        crate::units::creature_anim::repick_ours(world);
        return;
    }
    if let CastBarEdge::TradeSkillOpen(spell_id) = edge {
        crate::frames::tradeskill::set_trade_skill(world, spell_id);
        return;
    }
    if let CastBarEdge::CursorStop {
        caster,
        record,
        signal,
    } = edge
    {
        cursor_stop(world, caster, record, signal);
        return;
    }
    if let CastBarEdge::RecastStop = edge {
        if let Some(mut ui) = world.get_resource_mut::<UiEvents>() {
            ui.world(crate::frames::tradeskill::stop_recast);
        }
        return;
    }
    if let CastBarEdge::AutoRepeatRecords { spell_id, except } = edge {
        crate::spell::cancel_auto_repeat_records_started(world, spell_id, except);
        return;
    }
    if let CastBarEdge::AutoRepeatFinish = edge {
        crate::spell::auto_repeat_finish(world);
        return;
    }
    if let CastBarEdge::AutoRepeatMeleeLeave = edge {
        crate::spell::auto_repeat_melee_leave(world);
        return;
    }
    if let CastBarEdge::CancelAuras(spell_ids) = edge {
        for spell_id in spell_ids {
            if let Some(net) = world.get_resource::<NetCommands>() {
                let _ = net
                    .0
                    .send(benilla_session::net::ClientCommand::CancelAura { spell_id });
            }
        }
        return;
    }
    if let CastBarEdge::CastItemCancelled(item) = edge {
        if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
            ui.write(move |script| script.cast_item_cancelled(item));
        }
        return;
    }
    if let CastBarEdge::SendTail(tail) = edge {
        let ran = world.run_system_cached_with(crate::spell::run_send_tail, tail);
        step_ran(ran, "a cast send's tail");
        return;
    }
    if let CastBarEdge::RefusalFinish(finish) = edge {
        crate::spell::net::finish_refused(world, finish);
        return;
    }
    if let CastBarEdge::LadderRest(rest) = edge {
        let ran = world.run_system_cached_with(crate::spell::run_ladder_rest, rest);
        step_ran(ran, "a cast attempt's rest");
        return;
    }
    if let CastBarEdge::AttackPick(rest) = edge {
        crate::spell::attack_pick_step(world, rest);
        return;
    }
    if let CastBarEdge::AttackIcon(call) = edge {
        apply_attack_icon(world, call);
        return;
    }
    if let CastBarEdge::SendCommit(commit) = edge {
        let ran = world.run_system_cached_with(crate::spell::run_send_commit, commit);
        step_ran(ran, "a cast send's commit");
        return;
    }
    if let CastBarEdge::FormCancel(spell_id) = edge {
        crate::frames::shapeshift::preempt_form_cancel(world, spell_id);
        return;
    }
    if let CastBarEdge::AuraCancel(spell_id) = edge {
        crate::frames::shapeshift::cancel_aura_step(world, spell_id);
        return;
    }
    if let CastBarEdge::ItemUseRest(rest) = edge {
        let ran = world.run_system_cached_with(crate::frames::items::run_item_use_rest, rest);
        step_ran(ran, "an item use's rest");
        return;
    }
    if let CastBarEdge::CastSound(sound) = edge {
        sound.play(world);
        return;
    }
    if let CastBarEdge::PendingBail = edge {
        let speech = world
            .get_resource::<crate::sound::SoundConfig>()
            .is_none_or(|c| c.error_speech);
        if speech {
            crate::sound::ui::play_request(
                world,
                benilla_ui::script::SoundRequest::KitName(PENDING_BAIL_KIT.to_string()),
            );
        }
        return;
    }
    if let CastBarEdge::CooldownStart { on_hold } = edge {
        if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
            crate::frames::action::signals::cooldown_site(
                &mut ui,
                on_hold,
                crate::frames::action::signals::Tail::None,
            );
        }
        return;
    }
    let focus = focus_of(world);
    if let Err(e) = world.run_system_cached_with(edge_system, (edge, focus)) {
        warn!("ui_cast: a cast edge did not apply: {e}");
    }
}

/// The cast attempt's effect-0x4e branch (`0x80d209` -> `0x72c2b0`): press the attack icon at the
/// attempt's target; when it returns 1 the record ends with 0xbb (`0x80d222` -> `0x8055c0`), else
/// the record is released with no event (`0x80d24b`), after the macro's bit (`0x80d241`).
pub(crate) fn apply_attack_icon(world: &mut World, call: AttackIconCall) {
    if !crate::frames::action::AttackPress::attack_icon_edge(world, call.target) {
        // `0x80d241`: the press that returns 0.
        macro_refused_in_world(world, call.spell_id);
        return;
    }
    let Some(caster) = call.caster else {
        return;
    };
    if let Some(mut ui) = world.get_resource_mut::<UiEvents>() {
        ui.cast_edge(CastBarEdge::Succeeded {
            caster,
            spell_id: call.spell_id,
            cast_count: call.cast_count,
        });
        ui.cast_edge(CastBarEdge::RefusalFinish(crate::spell::RefusalFinish {
            spell_id: call.spell_id,
            cast_count: call.cast_count,
            caster,
            unit: None,
            gate: call.gate,
            target: 0,
        }));
    }
}

/// [`MacroCasts::refused`] for a step that holds the `World`.
pub(crate) fn macro_refused_in_world(world: &World, spell_id: u32) {
    if let Some(m) = world.get_resource::<MacroCasts>() {
        let spells = world.get_resource::<Spells>();
        m.refused(spells.and_then(|s| s.catalog.get(spell_id)));
    }
}

/// The targeting cursor's cancel past its send (`0x806327`-`0x806375`): with its caster held, the end's `UNIT_SPELLCAST_FAILED_QUIET` to the caster's tokens with the word still up (`0x806358` -> `0x7fee2c`), the word's clear (`0x7fee85`) and the finish's selection update for our player or our pet (`0x806366` -> `0x8055b5`); then the repeat stop (`0x806375` -> `0x5d9ff0`).
fn cursor_stop(
    world: &mut World,
    caster: Option<u64>,
    record: crate::spell::targeting::CursorRecord,
    signal: bool,
) {
    let (spell_id, cast_count) = (record.spell_id(), record.count());
    // Our object, and its pet: `UNIT_FIELD_CHARM`, else `UNIT_FIELD_SUMMON` (`0x7fe8f2`-`0x7fe91e`).
    let me = world
        .query_filtered::<(
            &benilla_session::net::Guid,
            Option<&benilla_session::net::ObjectStore>,
        ), With<benilla_session::net::SelfPlayer>>()
        .iter(world)
        .next()
        .map(|(g, store)| (g.0, store.and_then(crate::frames::arena::pet_of_store)));
    let active = world
        .get_resource::<SelfGuid>()
        .and_then(|s| s.0)
        .or(me.map(|(g, _)| g));
    let spell_def = world
        .get_resource::<Spells>()
        .and_then(|s| s.catalog.get(spell_id));
    // The record's caster guid (`[record+0x10]`, `0x80cdd4`): an `0x40000` spell's owner (`0x80cd3e`), else the pet; the object lookup (`0x80633b`) resolves it, else there is no caster (`0x806345`).
    let resolved = match caster {
        None => me.map(|(g, _)| g),
        Some(pet) => {
            let caster = if crate::spell::owner_casts(spell_def) {
                world
                    .get_resource::<GuidIndex>()
                    .and_then(|i| i.0.get(&pet).copied())
                    .and_then(|e| world.get::<ObjectStore>(e))
                    .and_then(|s| s.0.unit_owner(benilla_protocol::OwnerFallback::CreatedBy))
            } else {
                Some(pet)
            };
            caster.filter(|&g| {
                world
                    .get_resource::<GuidIndex>()
                    .is_some_and(|i| i.0.contains_key(&g))
            })
        }
    };
    // The finish's selection gate: the active player (`0x805504`), else our pet with our object held (`0x7fe8d0`).
    let selects = resolved.is_some_and(|g| {
        Some(g) == active
            || me
                .and_then(|(_, pet)| pet)
                .is_some_and(|p| p != 0 && p == g)
    });
    let args = spell_args(world.get_resource::<Spells>(), spell_id, cast_count);
    // Deviation: a stop of the record whose end is signalling runs its nested end unsignalled; 12340 signals it again (`0x7fee2c`), whose listener's stop recurses without bound (docs/DEVIATIONS.md).
    let signal = signal && resolved.is_some();
    if signal {
        if let Some(mut t) = world.get_resource_mut::<crate::spell::SpellTargeting>() {
            t.hold_while_ending(record);
        }
    }
    let Some(mut ui) = world.get_resource_mut::<UiEvents>() else {
        if let Some(mut t) = world.get_resource_mut::<crate::spell::SpellTargeting>() {
            t.end_stopped();
        }
        return;
    };
    // Deviation: with no caster 12340 skips the end (`0x806345` -> `0x80636e`), leaving the word up until a pick's send clears it (`0x80ad1f`-`0x80ad27`) or a press re-arms it (`0x80d7f1`); ours is gone at the stop (docs/DEVIATIONS.md).
    if resolved.is_some() {
        // The end's `STOP` needs the unit's running cast (`0x7fee38`), which a cursor's cast never is.
        if let Some(guid) = resolved.filter(|_| signal) {
            ui.write(move |script| {
                script.fire_unit_event(guid, "UNIT_SPELLCAST_FAILED_QUIET", args);
            });
            ui.world(|world| {
                if let Some(mut t) = world.get_resource_mut::<crate::spell::SpellTargeting>() {
                    t.end_stopped();
                }
            });
        }
        // The finish for the caster its gate takes: the next-spell chain cast as the resolved caster when not the active player (`0x80635d`, `0x80558d`), then the selection update (`0x8054f0`); the count gate (`0x8055ab`) passes, a record's count never 0 (`0x80cda8`).
        if selects {
            let unit = resolved.filter(|&g| Some(g) != active);
            ui.world(move |world| crate::spell::net::finish_stopped_cursor(world, spell_id, unit));
        }
    }
    ui.world(crate::frames::tradeskill::stop_recast);
}

/// A press step that did not run loses the rest of its press (the GCD arm, the send): a hard failure in a debug build.
pub(crate) fn step_ran<E: std::fmt::Display>(ran: Result<(), E>, what: &str) {
    if let Err(e) = ran {
        if cfg!(debug_assertions) {
            panic!("ui_cast: {what} did not run: {e}");
        }
        warn!("ui_cast: {what} did not run: {e}");
    }
}

/// The focus guid the VM holds (`FocusUnit` sets it), read off the world between calls into Lua.
fn focus_of(world: &World) -> Option<u64> {
    world
        .get_non_send_resource::<UiScript>()
        .map(UiScript::focus_guid)
        .filter(|&g| g != 0)
}

/// The target and the focus, whom every setter and the aura reader evaluate the bit for
/// (`0xbd07b0`, `0xbd07d0`).
fn watched(shield: &ShieldInputs, focus: Option<u64>) -> [Option<u64>; 2] {
    let target = shield.selection.as_ref().and_then(|s| s.guid);
    [target, focus]
}

/// An arena opponent's guid, held in any of the five opponent slots (`0x6cf670`).
fn arena_opponent(shield: &ShieldInputs, guid: u64) -> bool {
    shield
        .arena
        .as_ref()
        .is_some_and(|a| a.opponents().contains(&guid))
}

/// One edge, in the turn of the handler or press that made it.
#[allow(clippy::too_many_arguments)]
fn edge_system(
    In((edge, focus)): In<(CastBarEdge, Option<u64>)>,
    mut units: ResMut<UnitCasts>,
    spells: Option<Res<Spells>>,
    self_guid: Res<SelfGuid>,
    index: Res<GuidIndex>,
    sent: SentTarget,
    shield: ShieldInputs,
    clock: Res<crate::ui_host::script::UiClock>,
    mut ui: ResMut<UiEvents>,
    last_failure: Option<ResMut<crate::frames::action::LastFailure>>,
    targeting: Option<ResMut<crate::spell::SpellTargeting>>,
) {
    if *benilla_session::net::CAST_TRACE {
        info!("cast-trace: UNIT_SPELLCAST edge {edge:?}");
    }
    let spells = spells.as_deref();
    let now_ms = clock.ui_now * 1000.0;
    let is_self = |guid: u64| self_guid.0 == Some(guid);
    let watched = watched(&shield, focus);
    let have_player = self_guid.0.is_some();
    let units = &mut *units;
    match edge {
        // Run by `apply_edge` before this system.
        CastBarEdge::CooldownStart { .. }
        | CastBarEdge::Refused { .. }
        | CastBarEdge::Line(_)
        | CastBarEdge::CastItemCancelled(_)
        | CastBarEdge::SendTail(_)
        | CastBarEdge::RefusalFinish(_)
        | CastBarEdge::LadderRest(_)
        | CastBarEdge::AttackPick(_)
        | CastBarEdge::AttackIcon(_)
        | CastBarEdge::SendCommit(_)
        | CastBarEdge::FormCancel(_)
        | CastBarEdge::AuraCancel(_)
        | CastBarEdge::ItemUseRest(_)
        | CastBarEdge::ItemUnlocked(_)
        | CastBarEdge::GameObjectReady(_)
        | CastBarEdge::LootRepick
        | CastBarEdge::TradeSkillOpen(_)
        | CastBarEdge::CursorStop { .. }
        | CastBarEdge::RecastStop
        | CastBarEdge::AutoRepeatRecords { .. }
        | CastBarEdge::AutoRepeatFinish
        | CastBarEdge::AutoRepeatMeleeLeave
        | CastBarEdge::CancelAuras(_)
        | CastBarEdge::CastSound(_)
        | CastBarEdge::PendingBail => {}
        CastBarEdge::TargetingRepick => ui.write(|s| s.request_hover_repick()),
        CastBarEdge::Selection => crate::frames::action::signals::selection(&mut ui),
        CastBarEdge::Signal(event) => ui.fire(event, Vec::new()),
        CastBarEdge::Event(event, args) => ui.fire(event, args),
        CastBarEdge::Sent { spell_id, target } => {
            ui.fire(
                "UNIT_SPELLCAST_SENT",
                sent.args(&index, spells, spell_id, target),
            );
        }
        CastBarEdge::Start {
            caster,
            spell_id,
            cast_count,
            cast_time_ms,
            target,
            immunities,
            hidden,
        } => {
            // Stored before any gate, and kept until the next start that carries a pair.
            if let Some(pair) = immunities {
                units.immunities.insert(caster, pair);
            }
            let raises = spells
                .and_then(|s| s.catalog.get(spell_id))
                .is_none_or(|d| raises_events(d, is_self(caster), false));
            if hidden || cast_time_ms == 0 || !raises {
                return;
            }
            let run = Running {
                spell_id,
                cast_count,
                start_ms: now_ms,
                end_ms: now_ms + f64::from(cast_time_ms),
                target_guid: target,
            };
            // The cast setter (`0x72ab60`) sets the cast, evaluates the bit for the target, the
            // focus and an arena opponent (`0x72aba5`-`0x72ac0c`), and clears the channel
            // (`0x72ac1e`-`0x72ac2a`).
            units.casts.insert(caster, run);
            units.channels.remove(&caster);
            if watched.contains(&Some(caster)) || arena_opponent(&shield, caster) {
                shield.evaluate(units, spells, &index, have_player, caster, spell_id);
            }
            unit_event(
                &mut ui,
                caster,
                "UNIT_SPELLCAST_START",
                spells,
                spell_id,
                cast_count,
            );
        }
        CastBarEdge::Go {
            caster,
            spell_id,
            cast_count,
            cast_flags,
        } => {
            if cast_flags & 1 != 0 {
                return;
            }
            // The failure repeat's kept spell is zeroed before the end (`0x80e759`).
            if let Some(mut last) = last_failure {
                last.clear_spell();
            }
            end_cast(
                &mut ui,
                units,
                spells,
                caster,
                spell_id,
                cast_count,
                "UNIT_SPELLCAST_SUCCEEDED",
            );
            end_cursor_record(
                &mut ui,
                targeting.as_deref(),
                self_guid.0,
                spells,
                caster,
                spell_id,
                cast_count,
            );
        }
        CastBarEdge::Failed {
            caster,
            spell_id,
            cast_count,
            reason,
        } => {
            end_cast(
                &mut ui,
                units,
                spells,
                caster,
                spell_id,
                cast_count,
                end_event(reason),
            );
            end_cursor_record(
                &mut ui,
                targeting.as_deref(),
                self_guid.0,
                spells,
                caster,
                spell_id,
                cast_count,
            );
        }
        CastBarEdge::Succeeded {
            caster,
            spell_id,
            cast_count,
        } => {
            end_cast(
                &mut ui,
                units,
                spells,
                caster,
                spell_id,
                cast_count,
                "UNIT_SPELLCAST_SUCCEEDED",
            );
            end_cursor_record(
                &mut ui,
                targeting.as_deref(),
                self_guid.0,
                spells,
                caster,
                spell_id,
                cast_count,
            );
        }
        CastBarEdge::Cancelled {
            caster,
            spell_id,
            cast_count,
            reason,
        } => {
            end_cast(
                &mut ui,
                units,
                spells,
                caster,
                spell_id,
                cast_count,
                cancel_event(reason),
            );
            end_cursor_record(
                &mut ui,
                targeting.as_deref(),
                self_guid.0,
                spells,
                caster,
                spell_id,
                cast_count,
            );
        }
        CastBarEdge::Delayed { caster, delay_ms } => {
            let Some(run) = units.casts.get_mut(&caster) else {
                return;
            };
            // The delay moves start and end alike and clears the channel (`0x726246`, `0x72624c`, `0x726254`-`0x726260`).
            run.start_ms += f64::from(delay_ms);
            run.end_ms += f64::from(delay_ms);
            let run = *run;
            units.channels.remove(&caster);
            unit_event(
                &mut ui,
                caster,
                "UNIT_SPELLCAST_DELAYED",
                spells,
                run.spell_id,
                run.cast_count,
            );
        }
        CastBarEdge::ChannelStart {
            caster,
            spell_id,
            duration_ms,
        } => {
            // No `Spell.dbc` row, no event (`0x801ced`).
            let raises = spells
                .and_then(|s| s.catalog.get(spell_id))
                .is_some_and(|d| raises_events(d, is_self(caster), true));
            if !raises {
                return;
            }
            let run = Running {
                spell_id,
                cast_count: 0,
                start_ms: now_ms,
                end_ms: now_ms + f64::from(duration_ms),
                target_guid: None,
            };
            // The channel setter (`0x72ad20`) sets the channel, evaluates the bit for the target,
            // the focus and an arena opponent, and clears the cast.
            units.channels.insert(caster, run);
            units.casts.remove(&caster);
            if watched.contains(&Some(caster)) || arena_opponent(&shield, caster) {
                shield.evaluate(units, spells, &index, have_player, caster, spell_id);
            }
            unit_event(
                &mut ui,
                caster,
                "UNIT_SPELLCAST_CHANNEL_START",
                spells,
                spell_id,
                0,
            );
        }
        // `0x8020c0`: no attribute gate; a channel by AttributesEx `0x4` (`0x80215e`), each direct
        // setter clearing the other's window and evaluating the bit for the target and the focus
        // alone (`0x72ac50`, `0x72ae00`), with cast count 0.
        CastBarEdge::Resume {
            caster,
            target,
            spell_id,
            remaining_ms,
            total_ms,
        } => {
            let Some(d) = spells.and_then(|s| s.catalog.get(spell_id)) else {
                return;
            };
            // `AttributesEx & 4` alone (`0x80215e`).
            let channel = d.attributes_ex & ATTR_EX_CHANNELED_1 != 0;
            let end_ms = now_ms + f64::from(remaining_ms);
            let run = Running {
                spell_id,
                cast_count: 0,
                start_ms: end_ms - f64::from(total_ms),
                end_ms,
                target_guid: target,
            };
            let (mine, other) = if channel {
                (&mut units.channels, &mut units.casts)
            } else {
                (&mut units.casts, &mut units.channels)
            };
            mine.insert(caster, run);
            other.remove(&caster);
            if watched.contains(&Some(caster)) {
                shield.evaluate(units, spells, &index, have_player, caster, spell_id);
            }
            let event = if channel {
                "UNIT_SPELLCAST_CHANNEL_START"
            } else {
                "UNIT_SPELLCAST_START"
            };
            unit_event(&mut ui, caster, event, spells, spell_id, 0);
        }
        // `0x801e85`: nonzero re-times the channel, zero ends it; either clears the cast (`0x7262ad`-`0x7262b9`).
        CastBarEdge::ChannelUpdate {
            caster,
            remaining_ms,
        } => {
            let Some(run) = units.channels.get(&caster).copied() else {
                return;
            };
            units.casts.remove(&caster);
            if remaining_ms == 0 {
                units.channels.remove(&caster);
                unit_event(
                    &mut ui,
                    caster,
                    "UNIT_SPELLCAST_CHANNEL_STOP",
                    spells,
                    run.spell_id,
                    0,
                );
            } else {
                // The update keeps the length: end = now + left, start = end - length (`0x726287`-`0x7262a5`).
                let end_ms = now_ms + f64::from(remaining_ms);
                let run = Running {
                    start_ms: end_ms - (run.end_ms - run.start_ms),
                    end_ms,
                    ..run
                };
                units.channels.insert(caster, run);
                unit_event(
                    &mut ui,
                    caster,
                    "UNIT_SPELLCAST_CHANNEL_UPDATE",
                    spells,
                    run.spell_id,
                    0,
                );
            }
        }
    }
    units.bound(watched);
}

/// Queue `event` to every token naming `caster`, with the spell's name, rank and `castCount`.
fn unit_event(
    ui: &mut UiEvents,
    caster: u64,
    event: &'static str,
    spells: Option<&Spells>,
    spell_id: u32,
    cast_count: u8,
) {
    let args = spell_args(spells, spell_id, cast_count);
    ui.write(move |script| script.fire_unit_event(caster, event, args));
}

impl UnitCasts {
    /// The bits outlive their casts, as on the unit; bound them by the units still in play.
    fn bound(&mut self, watched: [Option<u64>; 2]) {
        if self.not_interruptible.len() <= 256 {
            return;
        }
        let Self {
            casts,
            channels,
            not_interruptible,
            immunities,
        } = self;
        let keep = |g: &u64| {
            casts.contains_key(g) || channels.contains_key(g) || watched.contains(&Some(*g))
        };
        not_interruptible.retain(|g, _| keep(g));
        immunities.retain(|g, _| keep(g));
    }

    /// The unit's running cast first, else its channel.
    fn running(&self, guid: u64) -> Option<Running> {
        self.casts
            .get(&guid)
            .or_else(|| self.channels.get(&guid))
            .copied()
    }
}

/// The aura reader's re-read (`0x72fd30`): a packet that changed an aura of the target or the focus
/// (`0x72fb6e`, `0x72fbce`-`0x72fbef`), or any packet for an arena opponent (`0x72fbf1`), re-reads
/// the bit of the unit's cast, else its channel, when no silence prevents it (`PreventionType` 1),
/// and fires `UNIT_SPELLCAST_(NOT_)INTERRUPTIBLE` on a change (`0x72fdbb`); queued by the aura
/// handler, after its changes apply.
pub(crate) fn auras_changed(world: &mut World, guid: u64, changed: bool) {
    let focus = focus_of(world);
    if let Err(e) = world.run_system_cached_with(aura_reread, (guid, focus, changed)) {
        warn!("ui_cast: the aura re-read did not run: {e}");
    }
}

fn aura_reread(
    In((guid, focus, changed)): In<(u64, Option<u64>, bool)>,
    mut units: ResMut<UnitCasts>,
    spells: Option<Res<Spells>>,
    self_guid: Res<SelfGuid>,
    index: Res<GuidIndex>,
    shield: ShieldInputs,
    mut ui: ResMut<UiEvents>,
) {
    let watched = changed && watched(&shield, focus).contains(&Some(guid));
    if !watched && !arena_opponent(&shield, guid) {
        return;
    }
    let spells = spells.as_deref();
    let Some(run) = units.running(guid) else {
        return;
    };
    let silenceable = spells
        .and_then(|s| s.catalog.get(run.spell_id))
        .is_some_and(|d| d.prevention_type == 1);
    if !silenceable {
        return;
    }
    let schools = shield.schools();
    let before = units.reads_not_interruptible(guid, schools);
    shield.evaluate(
        &mut units,
        spells,
        &index,
        self_guid.0.is_some(),
        guid,
        run.spell_id,
    );
    let after = units.reads_not_interruptible(guid, schools);
    if before != after {
        let event = if after {
            "UNIT_SPELLCAST_NOT_INTERRUPTIBLE"
        } else {
            "UNIT_SPELLCAST_INTERRUPTIBLE"
        };
        ui.write(move |script| script.fire_unit_event(guid, event, vec![]));
    }
}

/// The new target's re-read (`0x524dbc`): its running cast's bit evaluated again, with no event.
/// The units' feed runs it beside `PLAYER_TARGET_CHANGED`, which it fires on the change (#1289).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct TargetReread<'w, 's> {
    units: ResMut<'w, UnitCasts>,
    spells: Option<Res<'w, Spells>>,
    self_guid: Res<'w, SelfGuid>,
    index: Res<'w, GuidIndex>,
    shield: ShieldInputs<'w, 's>,
}

impl TargetReread<'_, '_> {
    pub(crate) fn reread(&mut self, target: u64) {
        let Some(run) = self.units.running(target) else {
            return;
        };
        self.shield.evaluate(
            self.units.as_mut(),
            self.spells.as_deref(),
            &self.index,
            self.self_guid.0.is_some(),
            target,
            run.spell_id,
        );
    }
}

/// What the not-interruptible bit reads beyond the cast state: the book's school masks, the
/// target, and the casters' auras.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ShieldInputs<'w, 's> {
    schools: Option<Res<'w, InterruptSchools>>,
    selection: Option<Res<'w, crate::target::Selection>>,
    arena: Option<Res<'w, crate::frames::arena::ArenaOpponents>>,
    auras: Query<'w, 's, &'static crate::units::unit_auras::UnitAuras>,
}

impl ShieldInputs<'_, '_> {
    fn schools(&self) -> InterruptSchools {
        self.schools.as_deref().copied().unwrap_or_default()
    }

    /// Run the not-interruptible evaluation for `caster`'s cast of `spell_id` into its bit.
    fn evaluate(
        &self,
        units: &mut UnitCasts,
        spells: Option<&Spells>,
        index: &GuidIndex,
        have_player: bool,
        caster: u64,
        spell_id: u32,
    ) {
        let Some((spells, d)) = spells.and_then(|s| Some((s, s.catalog.get(spell_id)?))) else {
            return;
        };
        let auras = index.0.get(&caster).and_then(|&e| self.auras.get(e).ok());
        let aura_spells = auras
            .iter()
            .flat_map(|a| a.iter())
            .filter_map(|a| spells.catalog.get(a.spell_id));
        let bit = not_interruptible_bit(
            d,
            self.schools().against(is_player(caster)),
            have_player,
            units.immunities.get(&caster).copied().unwrap_or((0, 0)),
            aura_spells,
        );
        units.not_interruptible.insert(caster, bit);
    }
}

/// `0x7fee74`-`0x7fee85`: when the ended record is the cursor's, its word and mode clear in a step
/// behind the end's listeners, which still read the word (`0x7fee2c` before `0x7fee85`), and still
/// matching the cursor's record then.
fn end_cursor_record(
    ui: &mut UiEvents,
    targeting: Option<&crate::spell::SpellTargeting>,
    active: Option<u64>,
    spells: Option<&Spells>,
    caster: u64,
    spell_id: u32,
    cast_count: u8,
) {
    if !targeting.is_some_and(|t| t.is_cursor_record(caster, spell_id, cast_count, spells, active))
    {
        return;
    }
    ui.world(move |world| {
        let active = world.get_resource::<SelfGuid>().and_then(|g| g.0);
        let matched = {
            let spells = world.get_resource::<Spells>();
            world
                .get_resource::<crate::spell::SpellTargeting>()
                .is_some_and(|t| t.is_cursor_record(caster, spell_id, cast_count, spells, active))
        };
        if matched {
            if let Some(mut t) = world.get_resource_mut::<crate::spell::SpellTargeting>() {
                t.clear();
            }
        }
    });
}

/// `0x7fecc0`: the ending event for any cast, then, when it was the unit's running one, the unit's
/// cast cleared and `STOP` (`0x7fee38`-`0x7fee6c`): the ending event's handlers still read it.
fn end_cast(
    ui: &mut UiEvents,
    units: &UnitCasts,
    spells: Option<&Spells>,
    caster: u64,
    spell_id: u32,
    cast_count: u8,
    event: &'static str,
) {
    unit_event(ui, caster, event, spells, spell_id, cast_count);
    let running = units
        .casts
        .get(&caster)
        .is_some_and(|r| r.spell_id == spell_id && r.cast_count == cast_count);
    if running {
        ui.world(move |world| {
            if let Some(mut units) = world.get_resource_mut::<UnitCasts>() {
                units.casts.remove(&caster);
            }
        });
        unit_event(
            ui,
            caster,
            "UNIT_SPELLCAST_STOP",
            spells,
            spell_id,
            cast_count,
        );
    }
}

/// The book update's mask rebuild (`0x53cd48`-`0x53ce75`), run by each handler that changes the
/// known spells.
pub(crate) fn book_updated(
    schools: &mut InterruptSchools,
    known: &std::collections::BTreeSet<u32>,
    spells: Option<&Spells>,
) {
    let Some(spells) = spells else {
        return;
    };
    *schools = InterruptSchools::of(known.iter().filter_map(|&id| spells.catalog.get(id)));
}

/// The cast state and the masks; nothing runs by frame.
pub(crate) struct UiCastPlugin;

impl Plugin for UiCastPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<UnitCasts>()
            .init_resource::<InterruptSchools>()
            .init_resource::<PressEdges>()
            .init_resource::<UiEvents>();
    }
}

#[cfg(test)]
impl UnitCasts {
    /// A cast of `spell_id` at `cast_count` running on `caster` with no end, for a test.
    pub(crate) fn run_for_test(&mut self, caster: u64, spell_id: u32, cast_count: u8) {
        self.casts.insert(
            caster,
            Running {
                spell_id,
                cast_count,
                start_ms: 0.0,
                end_ms: f64::MAX,
                target_guid: None,
            },
        );
    }

    /// Whether `caster` holds a running cast.
    pub(crate) fn casting(&self, caster: u64) -> bool {
        self.casts.contains_key(&caster)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(attributes: u32, attributes_ex3: u32, attributes_ex4: u32) -> SpellDisplay {
        SpellDisplay {
            attributes,
            attributes_ex3,
            attributes_ex4,
            ..Default::default()
        }
    }

    #[test]
    fn the_event_gate_follows_the_start_and_channel_handlers() {
        let plain = display(0, 0, 0);
        assert!(raises_events(&plain, false, false));
        assert!(raises_events(&plain, true, true));
        // A ranged-slot spell (Throw, the shots) never, unless Ex4's override.
        assert!(!raises_events(&display(0x2, 0, 0), true, false));
        assert!(raises_events(&display(0x2, 0, 0x0800_0000), false, false));
        // Hidden attributes stop an observer's event, never the player's.
        assert!(!raises_events(&display(0x100, 0, 0), false, false));
        assert!(raises_events(&display(0x100, 0, 0), true, false));
        assert!(!raises_events(&display(0, 0, 0x1), false, false));
        // `AttributesEx3 & 0x2000` (Blood Siphon) gates a channel only.
        assert!(!raises_events(&display(0, 0x2000, 0), false, true));
        assert!(raises_events(&display(0, 0x2000, 0), false, false));
    }

    const ME: u64 = 10;
    const HEAL: u32 = 2050;

    /// A world with the feed's inputs, us as guid 10 and `player`, and Lesser Heal cataloged.
    fn feed_app() -> App {
        let mut app = App::new();
        let (tx, _rx) = crossbeam_channel::unbounded();
        app.insert_resource(NetCommands(tx))
            .init_resource::<UiEvents>()
            .init_resource::<UnitCasts>()
            .init_resource::<InterruptSchools>()
            .insert_resource(crate::ui_host::script::UiClock { ui_now: 100.0 })
            .init_resource::<SelfGuid>()
            .init_resource::<GuidIndex>()
            .init_resource::<crate::units::names::NameCache>()
            .insert_resource(Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [(
                        HEAL,
                        SpellDisplay {
                            name: "Lesser Heal".into(),
                            rank: Some("Rank 1".into()),
                            ..Default::default()
                        },
                    )]
                    .into_iter()
                    .collect(),
                ),
                ..Spells::empty_for_tests()
            });
        app.world_mut().resource_mut::<SelfGuid>().0 = Some(ME);
        let mut script = UiScript::new().unwrap();
        script.set_unit_guids(&benilla_ui::script::UnitGuids {
            player: ME,
            ..Default::default()
        });
        script.set_now(100.0);
        script
            .run(
                "SEEN = {} local f = CreateFrame('Frame')
                 for _, e in ipairs({'START', 'STOP', 'FAILED', 'INTERRUPTED', 'SUCCEEDED',
                                     'DELAYED', 'FAILED_QUIET'}) do
                     f:RegisterEvent('UNIT_SPELLCAST_' .. e)
                 end
                 f:SetScript('OnEvent', function(self, e, u, n, r, c)
                     table.insert(SEEN, e:sub(16) .. ':' .. u .. ':' .. n .. ':' .. c) end)",
            )
            .unwrap();
        app.insert_non_send_resource(script);
        app
    }

    /// Apply `edges` as one handler's queue and fire what they raised; what the observer saw.
    fn run(app: &mut App, edges: Vec<CastBarEdge>) -> String {
        let mut ui = app.world_mut().resource_mut::<UiEvents>();
        for edge in edges {
            ui.cast_edge(edge);
        }
        crate::ui_host::script::live::fire_handler_events(app.world_mut());
        app.world_mut()
            .non_send_resource::<UiScript>()
            .eval::<String>("local s = table.concat(SEEN, ' ') SEEN = {} return s")
            .unwrap()
    }

    /// `chunk`'s answer with the `World` lent, as a verb reads it.
    fn live<R: mlua::FromLuaMulti>(app: &mut App, chunk: &str) -> R {
        crate::ui_host::script::live::with_live_world(app.world_mut(), |s| s.eval::<R>(chunk))
            .expect("a VM")
            .unwrap()
    }

    /// A cast opens on START, reads back through `UnitCastingInfo`, and its launch fires
    /// `SUCCEEDED` then `STOP`; an interrupt fires `INTERRUPTED` then `STOP`; a refusal of a cast
    /// not running fires `FAILED` alone, so the bar (keyed on `castID`) ignores it.
    #[test]
    fn the_feed_raises_the_reference_sequence() {
        let mut app = feed_app();
        let start = |cast_count| CastBarEdge::Start {
            caster: ME,
            spell_id: HEAL,
            cast_count,
            cast_time_ms: 1500,
            target: None,
            immunities: None,
            hidden: false,
        };
        assert_eq!(run(&mut app, vec![start(7)]), "START:player:Lesser Heal:7");
        assert_eq!(
            live::<String>(
                &mut app,
                r#"local n, r, t, i, a, b, ts, id = UnitCastingInfo("player")
                   return n .. "|" .. r .. "|" .. a .. "|" .. b .. "|" .. id"#
            ),
            "Lesser Heal|Rank 1|100000|101500|7"
        );
        let go = CastBarEdge::Go {
            caster: ME,
            spell_id: HEAL,
            cast_count: 7,
            cast_flags: 0,
        };
        assert_eq!(
            run(&mut app, vec![go]),
            "SUCCEEDED:player:Lesser Heal:7 STOP:player:Lesser Heal:7"
        );
        assert_eq!(
            live::<i64>(&mut app, "return select('#', UnitCastingInfo('player'))"),
            0
        );

        let interrupted = benilla_ui::frames::action::cast_fail::CAST_FAIL_KEYS
            .iter()
            .position(|k| *k == "SPELL_FAILED_INTERRUPTED")
            .unwrap() as u8;
        let failed = |cast_count| CastBarEdge::Failed {
            caster: ME,
            spell_id: HEAL,
            cast_count,
            reason: interrupted,
        };
        assert_eq!(
            run(&mut app, vec![start(8), failed(9), failed(8)]),
            "START:player:Lesser Heal:8 INTERRUPTED:player:Lesser Heal:9 \
             INTERRUPTED:player:Lesser Heal:8 STOP:player:Lesser Heal:8"
        );
        // The movement cancel's `0x28` ends it interrupted (`0x8066ce`, `0x7fedf0`).
        let cancelled = |cast_count, reason| CastBarEdge::Cancelled {
            caster: ME,
            spell_id: HEAL,
            cast_count,
            reason,
        };
        assert_eq!(
            run(&mut app, vec![start(10), cancelled(10, 0x28)]),
            "START:player:Lesser Heal:10 INTERRUPTED:player:Lesser Heal:10 \
             STOP:player:Lesser Heal:10"
        );
        // Esc's `0x1b` ends it quiet (`0x809aa8`, `0x7fee0f`).
        assert_eq!(
            run(&mut app, vec![start(12), cancelled(12, 0x1b)]),
            "START:player:Lesser Heal:12 FAILED_QUIET:player:Lesser Heal:12 \
             STOP:player:Lesser Heal:12"
        );
        // An instant opens nothing; its launch only succeeds.
        let instant = CastBarEdge::Start {
            caster: ME,
            spell_id: HEAL,
            cast_count: 11,
            cast_time_ms: 0,
            target: None,
            immunities: None,
            hidden: false,
        };
        let go11 = CastBarEdge::Go {
            caster: ME,
            spell_id: HEAL,
            cast_count: 11,
            cast_flags: 0,
        };
        assert_eq!(
            run(&mut app, vec![instant, go11]),
            "SUCCEEDED:player:Lesser Heal:11"
        );
        // A hidden start keeps its immunities and opens nothing (`0x80694e`).
        let hidden = CastBarEdge::Start {
            caster: ME,
            spell_id: HEAL,
            cast_count: 12,
            cast_time_ms: 1500,
            target: None,
            immunities: Some((1, 2)),
            hidden: true,
        };
        assert_eq!(run(&mut app, vec![hidden]), "");
        assert_eq!(
            app.world().resource::<UnitCasts>().immunities.get(&ME),
            Some(&(1, 2))
        );
    }

    #[test]
    fn the_reason_picks_the_ending_event() {
        let shared = |key: &str| {
            benilla_ui::frames::action::cast_fail::CAST_FAIL_KEYS
                .iter()
                .position(|k| *k == key)
                .unwrap() as u8
        };
        assert_eq!(
            end_event(shared("SPELL_FAILED_INTERRUPTED")),
            "UNIT_SPELLCAST_INTERRUPTED"
        );
        assert_eq!(
            end_event(shared("SPELL_FAILED_DONT_REPORT")),
            "UNIT_SPELLCAST_FAILED_QUIET"
        );
        assert_eq!(
            end_event(shared("SPELL_FAILED_BAD_TARGETS")),
            "UNIT_SPELLCAST_FAILED"
        );
    }

    /// `0x74d750` names `UNIT_SPELLCAST_SENT`'s target from its template, name cache or aura-279 caster, else `UNKNOWNOBJECT` (`0x74d8ef`-`0x74d90b`), `""` with none (`0x80b533`).
    #[test]
    fn unit_spellcast_sent_names_its_target() {
        use benilla_protocol::guid;
        const CORPSE: u64 = 0xF101_0000_0000_002A;
        const CREATURE: u64 = 0xF130_0000_0000_0042;
        const IMAGE: u64 = 0xF130_0000_0000_0088;
        const MAGE: u64 = 0x1234;
        const MIRROR_SPELL: u32 = 58836;
        let mut app = feed_app();
        let go = (u64::from(guid::HIGH_GAMEOBJECT) << 48) | (7u64 << 24) | 1;
        let mut templates = crate::game_world::go_templates::GameObjectTemplates::default();
        templates.insert(7, 5, 0, "Chest".into(), &[0; 24]);
        app.insert_resource(templates);
        app.world_mut()
            .resource_mut::<crate::units::names::NameCache>()
            .insert_player(MAGE, "Jaina".into(), None);
        {
            let mut spells = app.world_mut().resource_mut::<Spells>();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [
                    (
                        HEAL,
                        SpellDisplay {
                            name: "Lesser Heal".into(),
                            rank: Some("Rank 1".into()),
                            ..Default::default()
                        },
                    ),
                    (
                        MIRROR_SPELL,
                        SpellDisplay {
                            effect_apply_aura: [279, 0, 0],
                            ..Default::default()
                        },
                    ),
                ]
                .into_iter()
                .collect(),
            );
        }
        let image =
            app.world_mut()
                .spawn((
                    benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(
                        &[(benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19)],
                    )),
                    crate::units::unit_auras::UnitAuras::of(MAGE, &[(0, MIRROR_SPELL, 1)]),
                ))
                .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(IMAGE, image);
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(
                "SENT_TARGETS = {} UNKNOWNOBJECT = 'Unknown' \
                 local s = CreateFrame('Frame') \
                 s:RegisterEvent('UNIT_SPELLCAST_SENT') \
                 s:SetScript('OnEvent', function(_, event, unit, name, rank, target) \
                     SENT_TARGETS[#SENT_TARGETS + 1] = target \
                 end)",
            )
            .unwrap();
        let sent = |app: &mut App, target: Option<u64>| -> String {
            let mut ui = app.world_mut().resource_mut::<UiEvents>();
            ui.cast_edge(CastBarEdge::Sent {
                spell_id: HEAL,
                target,
            });
            crate::ui_host::script::live::fire_handler_events(app.world_mut());
            app.world_mut()
                .non_send_resource::<UiScript>()
                .eval::<String>("local t = SENT_TARGETS[#SENT_TARGETS] SENT_TARGETS = {} return t")
                .unwrap()
        };
        assert_eq!(sent(&mut app, Some(go)), "Chest");
        assert_eq!(
            sent(&mut app, Some(IMAGE)),
            "Jaina",
            "an aura-279 holder is its caster"
        );
        assert_eq!(sent(&mut app, Some(CORPSE)), "Unknown");
        assert_eq!(sent(&mut app, Some(CREATURE)), "Unknown");
        assert_eq!(sent(&mut app, None), "", "no object target");
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("UNKNOWNOBJECT = ''")
            .unwrap();
        assert_eq!(sent(&mut app, Some(CORPSE)), "UKNOWNOBJECT");
        // The engine's string lookup (`0x74d8f8` -> `0x819d40`) reads the plural twin first.
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run("UNKNOWNOBJECT_P1 = 'Someone'")
            .unwrap();
        assert_eq!(sent(&mut app, Some(CORPSE)), "Someone");
        // The image's caster is out of view, so the unit name names it by guid (`0x72a18a` ->
        // `0x74d750`): its name joined with its realm (`0x4fd220`).
        app.world_mut()
            .resource_mut::<crate::units::names::NameCache>()
            .set_player_realm(MAGE, "Dalaran".into());
        assert_eq!(sent(&mut app, Some(IMAGE)), "Jaina-Dalaran");
    }

    /// Kick: an interrupt (effect 68) of the physical school.
    fn kick() -> SpellDisplay {
        SpellDisplay {
            effects: [68, 0, 0],
            school_mask: 1,
            ..Default::default()
        }
    }

    /// A silenceable mob cast (`PreventionType` 1).
    fn bolt() -> SpellDisplay {
        SpellDisplay {
            prevention_type: 1,
            ..Default::default()
        }
    }

    /// The not-interruptible evaluation (`0x7262e0`) over its arms.
    #[test]
    fn the_bit_sets_when_the_players_interrupts_cannot_land() {
        let schools = InterruptSchools::of([&kick()]);
        let none: [&SpellDisplay; 0] = [];
        // Interruptible: the player's Kick lands.
        assert!(!not_interruptible_bit(&bolt(), schools, true, (0, 0), none));
        // A mechanic-26 immunity from the cast, or the caster's school immunity, clears Kick.
        assert!(not_interruptible_bit(
            &bolt(),
            schools,
            true,
            (0, 0x0400_0000),
            none
        ));
        assert!(not_interruptible_bit(&bolt(), schools, true, (1, 0), none));
        // An aura immunity to the interrupt effect does the same.
        let immune = SpellDisplay {
            effect_apply_aura: [37, 0, 0],
            effect_misc_value: [68, 0, 0],
            ..Default::default()
        };
        assert!(not_interruptible_bit(
            &bolt(),
            schools,
            true,
            (0, 0),
            [&immune]
        ));
        // A spell nothing silences always sets it; `AttributesEx7 & 0x2000` never does.
        assert!(not_interruptible_bit(
            &SpellDisplay::default(),
            schools,
            true,
            (0, 0),
            none
        ));
        let exempt = SpellDisplay {
            attributes_ex7: 0x2000,
            ..bolt()
        };
        assert!(!not_interruptible_bit(
            &exempt,
            schools,
            true,
            (0, 0x0400_0000),
            none
        ));
        // No interrupt known: the bit stays clear.
        let empty = InterruptSchools::default();
        assert!(!not_interruptible_bit(
            &bolt(),
            empty,
            true,
            (0, 0x0400_0000),
            none
        ));
    }

    /// The target's immune cast reads `notInterruptible`, and a dispelled immunity aura fires
    /// `UNIT_SPELLCAST_INTERRUPTIBLE` and clears it.
    #[test]
    fn the_targets_cast_carries_the_shield_and_its_edges() {
        const MOB: u64 = 0xF130_0000_0000_0042;
        const BOLT: u32 = 9001;
        const IMMUNE: u32 = 9002;
        const KICK: u32 = 1766;
        let mut app = feed_app();
        {
            let mut spells = app.world_mut().resource_mut::<Spells>();
            let immune = SpellDisplay {
                effect_apply_aura: [77, 0, 0],
                effect_misc_value: [26, 0, 0],
                ..Default::default()
            };
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [(KICK, kick()), (BOLT, bolt()), (IMMUNE, immune)]
                    .into_iter()
                    .collect(),
            );
        }
        let known = std::collections::BTreeSet::from([KICK]);
        {
            let spells = app.world().resource::<Spells>().clone();
            book_updated(
                &mut app.world_mut().resource_mut::<InterruptSchools>(),
                &known,
                Some(&spells),
            );
        }
        app.insert_resource(crate::target::Selection {
            guid: Some(MOB),
            ..Default::default()
        });
        let mob = app
            .world_mut()
            .spawn(crate::units::unit_auras::UnitAuras::of(
                MOB,
                &[(0, IMMUNE, 1)],
            ))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(MOB, mob);
        {
            let mut script = app.world_mut().non_send_resource_mut::<UiScript>();
            script.set_unit_guids(&benilla_ui::script::UnitGuids {
                player: ME,
                target: MOB,
                ..Default::default()
            });
            script
                .run(
                    "local g = CreateFrame('Frame')
                     g:RegisterEvent('UNIT_SPELLCAST_INTERRUPTIBLE')
                     g:RegisterEvent('UNIT_SPELLCAST_NOT_INTERRUPTIBLE')
                     g:SetScript('OnEvent', function(self, e, u, n, r, c)
                         table.insert(SEEN, e:sub(16) .. ':' .. u .. ':' .. tostring(n) .. ':'
                             .. tostring(c)) end)",
                )
                .unwrap();
        }
        let start = CastBarEdge::Start {
            caster: MOB,
            spell_id: BOLT,
            cast_count: 0,
            cast_time_ms: 2000,
            target: None,
            immunities: None,
            hidden: false,
        };
        run(&mut app, vec![start]);
        let shield =
            |app: &mut App| live::<bool>(app, r#"return select(9, UnitCastingInfo("target"))"#);
        assert!(shield(&mut app), "the immunity aura shields the cast");
        // The aura goes; the aura handler's re-read clears the shield and says so (`0x72fd30`).
        app.world_mut()
            .entity_mut(mob)
            .insert(crate::units::unit_auras::UnitAuras::default());
        app.world_mut()
            .resource_mut::<UiEvents>()
            .world(|w| auras_changed(w, MOB, true));
        assert_eq!(run(&mut app, vec![]), "INTERRUPTIBLE:target:nil:nil");
        assert!(!shield(&mut app));
    }

    /// The aura reader re-reads the target's bit only for a packet that changed an aura
    /// (`0x72fb6e`), and an arena opponent's for any packet (`0x72fbf1`).
    #[test]
    fn the_aura_reread_needs_a_change_on_the_target_and_none_on_an_arena_opponent() {
        const MOB: u64 = 0xF130_0000_0000_0042;
        const BOLT: u32 = 9001;
        const IMMUNE: u32 = 9002;
        const KICK: u32 = 1766;
        let mut app = feed_app();
        let immune = SpellDisplay {
            effect_apply_aura: [77, 0, 0],
            effect_misc_value: [26, 0, 0],
            ..Default::default()
        };
        app.world_mut().resource_mut::<Spells>().catalog =
            benilla_formats::SpellCatalog::from_displays(
                [(KICK, kick()), (BOLT, bolt()), (IMMUNE, immune)]
                    .into_iter()
                    .collect(),
            );
        let spells = app.world().resource::<Spells>().clone();
        book_updated(
            &mut app.world_mut().resource_mut::<InterruptSchools>(),
            &std::collections::BTreeSet::from([KICK]),
            Some(&spells),
        );
        let mob = app
            .world_mut()
            .spawn(crate::units::unit_auras::UnitAuras::of(
                MOB,
                &[(0, IMMUNE, 1)],
            ))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(MOB, mob);
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(
                "local g = CreateFrame('Frame') g:RegisterEvent('UNIT_SPELLCAST_INTERRUPTIBLE')
                 g:SetScript('OnEvent', function(self, e) table.insert(SEEN, e:sub(16)) end)",
            )
            .unwrap();
        // An arena opponent, not the target: its cast's start sets the bit (`0x72ab60`), and
        // `arena1` names it for the signal's fan-out.
        app.insert_resource(crate::frames::arena::ArenaOpponents::with_opponent_for_test(MOB));
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .set_arena_unit_guids([MOB, 0, 0, 0, 0], [0; 5], 1);
        app.insert_resource(crate::target::Selection::default());
        let start = CastBarEdge::Start {
            caster: MOB,
            spell_id: BOLT,
            cast_count: 0,
            cast_time_ms: 2000,
            target: None,
            immunities: None,
            hidden: false,
        };
        run(&mut app, vec![start]);
        app.world_mut()
            .entity_mut(mob)
            .insert(crate::units::unit_auras::UnitAuras::default());
        app.world_mut()
            .resource_mut::<UiEvents>()
            .world(|w| auras_changed(w, MOB, false));
        assert_eq!(
            run(&mut app, vec![]),
            "INTERRUPTIBLE",
            "any packet for an opponent"
        );

        // The target: an unchanged packet re-reads nothing.
        app.world_mut()
            .entity_mut(mob)
            .insert(crate::units::unit_auras::UnitAuras::of(
                MOB,
                &[(0, IMMUNE, 1)],
            ));
        app.insert_resource(crate::frames::arena::ArenaOpponents::default());
        app.insert_resource(crate::target::Selection {
            guid: Some(MOB),
            ..Default::default()
        });
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .set_unit_guids(&benilla_ui::script::UnitGuids {
                player: ME,
                target: MOB,
                ..Default::default()
            });
        app.world_mut()
            .resource_mut::<UiEvents>()
            .world(|w| auras_changed(w, MOB, true));
        run(&mut app, vec![]);
        app.world_mut()
            .entity_mut(mob)
            .insert(crate::units::unit_auras::UnitAuras::default());
        app.world_mut()
            .resource_mut::<UiEvents>()
            .world(|w| auras_changed(w, MOB, false));
        assert_eq!(run(&mut app, vec![]), "", "no aura changed");
        app.world_mut()
            .resource_mut::<UiEvents>()
            .world(|w| auras_changed(w, MOB, true));
        assert_eq!(run(&mut app, vec![]), "INTERRUPTIBLE");
    }

    /// Each setter clears the other's window: a cast's start ends the unit's channel window
    /// (`0x72ac1e`-`0x72ac2a`) and a channel's start ends its cast's (`0x72ad20`).
    #[test]
    fn a_cast_and_a_channel_each_clear_the_other() {
        let mut app = feed_app();
        let channel = CastBarEdge::ChannelStart {
            caster: ME,
            spell_id: HEAL,
            duration_ms: 5000,
        };
        let start = CastBarEdge::Start {
            caster: ME,
            spell_id: HEAL,
            cast_count: 1,
            cast_time_ms: 1500,
            target: None,
            immunities: None,
            hidden: false,
        };
        let held = |app: &mut App| {
            live::<(i64, i64)>(
                app,
                "return select('#', UnitCastingInfo('player')), select('#', UnitChannelInfo('player'))",
            )
        };
        run(&mut app, vec![channel.clone()]);
        assert_eq!(held(&mut app), (0, 8));
        run(&mut app, vec![start]);
        assert_eq!(held(&mut app), (9, 0), "the cast's start ends the channel");
        run(&mut app, vec![channel]);
        assert_eq!(held(&mut app), (0, 8), "the channel's start ends the cast");
    }

    /// `0x8020c0`: a running cast reopens with its back-dated window and cast count 0; a channel
    /// (AttributesEx `0x4`) opens as one and clears the cast's window.
    #[test]
    fn a_resumed_cast_bar_opens_back_dated() {
        const BLIZZARD: u32 = 10;
        let mut app = feed_app();
        let catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (
                    HEAL,
                    SpellDisplay {
                        name: "Lesser Heal".into(),
                        ..Default::default()
                    },
                ),
                (
                    BLIZZARD,
                    SpellDisplay {
                        name: "Blizzard".into(),
                        attributes_ex: 0x4,
                        ..Default::default()
                    },
                ),
            ]
            .into_iter()
            .collect(),
        );
        app.world_mut().resource_mut::<Spells>().catalog = catalog;
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(
                "local f = CreateFrame('Frame') f:RegisterEvent('UNIT_SPELLCAST_CHANNEL_START')
                 f:SetScript('OnEvent', function(self, e, u, n, r, c)
                     table.insert(SEEN, e:sub(16) .. ':' .. u .. ':' .. n .. ':' .. c) end)",
            )
            .unwrap();
        let resume = |spell_id, remaining_ms, total_ms| CastBarEdge::Resume {
            caster: ME,
            target: None,
            spell_id,
            remaining_ms,
            total_ms,
        };
        let window = |app: &mut App, verb: &str| {
            live::<String>(
                app,
                &format!("local n, r, t, i, a, b = {verb}('player') return a .. '|' .. b"),
            )
        };
        assert_eq!(
            run(&mut app, vec![resume(HEAL, 1_000, 1_500)]),
            "START:player:Lesser Heal:0"
        );
        assert_eq!(window(&mut app, "UnitCastingInfo"), "99500|101000");
        assert_eq!(
            run(&mut app, vec![resume(BLIZZARD, 3_000, 8_000)]),
            "CHANNEL_START:player:Blizzard:0"
        );
        assert_eq!(window(&mut app, "UnitChannelInfo"), "95000|103000");
        assert_eq!(
            live::<i64>(&mut app, "return select('#', UnitCastingInfo('player'))"),
            0,
            "the channel setter clears the cast"
        );
        // No `Spell.dbc` row: nothing.
        assert_eq!(run(&mut app, vec![resume(99, 1_000, 2_000)]), "");
    }

    /// Resume tests `AttributesEx & 4` alone (`0x80215e`); pushback moves start with end (`0x726246`), a channel update keeps its length (`0x726287`).
    #[test]
    fn pushback_and_channel_updates_keep_the_reference_windows() {
        const DRAIN: u32 = 11;
        const ARCANE: u32 = 12;
        let mut app = feed_app();
        let row = |name: &str, rank: Option<&str>, attributes_ex| SpellDisplay {
            name: name.into(),
            rank: rank.map(Into::into),
            attributes_ex,
            ..Default::default()
        };
        let catalog = benilla_formats::SpellCatalog::from_displays(
            [
                (HEAL, row("Lesser Heal", Some("Rank 1"), 0)),
                (DRAIN, row("Drain", None, 0x4)),
                (ARCANE, row("Arcane", None, 0x40)),
            ]
            .into_iter()
            .collect(),
        );
        app.world_mut().resource_mut::<Spells>().catalog = catalog;
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(
                "local f = CreateFrame('Frame')
                 for _, e in ipairs({'START', 'DELAYED', 'CHANNEL_START', 'CHANNEL_UPDATE'}) do
                     f:RegisterEvent('UNIT_SPELLCAST_' .. e)
                 end
                 f:SetScript('OnEvent', function(self, e, u)
                     local v = e:find('CHANNEL') and UnitChannelInfo or UnitCastingInfo
                     local _, _, _, _, a, b = v(u)
                     table.insert(SEEN, e:sub(16) .. '=' .. tostring(a) .. '|' .. tostring(b)) end)",
            )
            .unwrap();
        let start = CastBarEdge::Start {
            caster: ME,
            spell_id: HEAL,
            cast_count: 2,
            cast_time_ms: 2_000,
            target: None,
            immunities: None,
            hidden: false,
        };
        let delayed = CastBarEdge::Delayed {
            caster: ME,
            delay_ms: 500,
        };
        assert_eq!(
            run(&mut app, vec![start, delayed]),
            "START:player:Lesser Heal:2 START=100000|102000 \
             DELAYED:player:Lesser Heal:2 DELAYED=100500|102500"
        );
        let channel = CastBarEdge::ChannelStart {
            caster: ME,
            spell_id: DRAIN,
            duration_ms: 8_000,
        };
        assert_eq!(run(&mut app, vec![channel]), "CHANNEL_START=100000|108000");
        app.world_mut()
            .resource_mut::<crate::ui_host::script::UiClock>()
            .ui_now = 102.0;
        let update = CastBarEdge::ChannelUpdate {
            caster: ME,
            remaining_ms: 3_000,
        };
        assert_eq!(run(&mut app, vec![update]), "CHANNEL_UPDATE=97000|105000");
        let resume = CastBarEdge::Resume {
            caster: ME,
            target: None,
            spell_id: ARCANE,
            remaining_ms: 1_000,
            total_ms: 3_000,
        };
        assert_eq!(
            run(&mut app, vec![resume]),
            "START:player:Arcane:0 START=100000|103000"
        );
    }

    /// A press's cancel fires in its system: Esc's `FAILED_QUIET` with the cast held, then cleared and `STOP` (`0x806200`, `0x7fee0f`).
    #[test]
    fn a_press_cancel_fires_inside_the_holding_system() {
        use bevy::ecs::system::RunSystemOnce;
        let mut app = feed_app();
        app.init_resource::<PressEdges>();
        let start = CastBarEdge::Start {
            caster: ME,
            spell_id: HEAL,
            cast_count: 3,
            cast_time_ms: 1500,
            target: None,
            immunities: None,
            hidden: false,
        };
        assert_eq!(run(&mut app, vec![start]), "START:player:Lesser Heal:3");
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(
                "HELD = {} local f = CreateFrame('Frame')
                 f:RegisterEvent('UNIT_SPELLCAST_INTERRUPTED') f:RegisterEvent('UNIT_SPELLCAST_STOP')
                 f:RegisterEvent('UNIT_SPELLCAST_FAILED_QUIET')
                 f:SetScript('OnEvent', function(_, e)
                     HELD[#HELD + 1] = e:sub(16) .. '=' .. tostring((UnitCastingInfo('player'))) end)",
            )
            .unwrap();
        app.world_mut()
            .run_system_once(|mut press: PressSignals, mut ui: ResMut<UiEvents>| {
                press.cancelled(ME, HEAL, 3, 0x1b, false, None);
                assert_eq!(
                    press.pending(),
                    [
                        CastBarEdge::Cancelled {
                            caster: ME,
                            spell_id: HEAL,
                            cast_count: 3,
                            reason: 0x1b
                        },
                        CastBarEdge::Selection
                    ]
                );
                press.defer(&mut ui);
            })
            .unwrap();
        crate::ui_host::script::live::fire_handler_events(app.world_mut());
        let after = app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<String>("return table.concat(HELD, ' ')")
            .unwrap();
        assert_eq!(after, "FAILED_QUIET=Lesser Heal STOP=nil");
        assert!(!app.world().resource::<UnitCasts>().casting(ME));
    }

    /// Records the signals and the error line the next tests fire, in order.
    const RECORDER: &str = "SPELL_FAILED_ROOTED = 'Rooted' SEEN = {}
        local f = CreateFrame('Frame')
        f:RegisterEvent('UI_ERROR_MESSAGE') f:RegisterEvent('SPELLS_CHANGED')
        f:RegisterEvent('ACTIONBAR_UPDATE_STATE')
        f:SetScript('OnEvent', function(_, e, t) SEEN[#SEEN + 1] = e .. (t and (':' .. t) or '') end)";

    /// A press's refusal shows in its place among the press's signals as the press returns, inside
    /// the system holding the VM (`0x808200`): a signal raised before it fires first, one after it
    /// after.
    #[test]
    fn a_press_refusal_shows_between_the_signals_around_it() {
        use crate::frames::action::signals::SignalSink;
        use crate::frames::action::CastRefusals;
        use bevy::ecs::system::RunSystemOnce;
        let mut app = feed_app();
        // What the refusal's display reads besides the VM.
        app.init_resource::<crate::items::Items>()
            .insert_resource(NetCommands(crossbeam_channel::unbounded().0));
        app.init_resource::<PressEdges>();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(RECORDER)
            .unwrap();
        app.world_mut()
            .run_system_once(|mut press: PressSignals, mut ui: ResMut<UiEvents>| {
                press.signal("SPELLS_CHANGED");
                press.push_local(HEAL, 0x5f);
                press.signal("ACTIONBAR_UPDATE_STATE");
                press.defer(&mut ui);
            })
            .unwrap();
        crate::ui_host::script::live::fire_handler_events(app.world_mut());
        let seen = app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<String>("return table.concat(SEEN, ' ')")
            .unwrap();
        assert_eq!(
            seen,
            "SPELLS_CHANGED UI_ERROR_MESSAGE:Rooted ACTIONBAR_UPDATE_STATE"
        );
    }

    /// A line a press raises shows in its place among the press's signals as the press returns,
    /// inside the system holding the VM (`0x5216f0`).
    #[test]
    fn a_press_line_shows_between_the_signals_around_it() {
        use crate::frames::action::signals::SignalSink;
        use bevy::ecs::system::RunSystemOnce;
        let mut app = feed_app();
        app.init_resource::<PressEdges>()
            .init_resource::<crate::frames::chat::ChatLog>();
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(&format!("ERR_NO_ATTACK_TARGET = 'Nothing' {RECORDER}"))
            .unwrap();
        app.world_mut()
            .run_system_once(|mut press: PressSignals, mut ui: ResMut<UiEvents>| {
                press.signal("SPELLS_CHANGED");
                press.line(benilla_ui::frames::action::errors::UiError::key(
                    "ERR_NO_ATTACK_TARGET",
                ));
                press.signal("ACTIONBAR_UPDATE_STATE");
                press.defer(&mut ui);
            })
            .unwrap();
        crate::ui_host::script::live::fire_handler_events(app.world_mut());
        let seen = app
            .world()
            .non_send_resource::<UiScript>()
            .eval::<String>("return table.concat(SEEN, ' ')")
            .unwrap();
        assert_eq!(
            seen,
            "SPELLS_CHANGED UI_ERROR_MESSAGE:Nothing ACTIONBAR_UPDATE_STATE"
        );
    }

    /// A handler's refusal shows in its turn, in order with the events it queued around it.
    #[test]
    fn a_handler_refusal_shows_in_its_turn_between_its_events() {
        use crate::frames::action::CastRefusals;
        let mut app = feed_app();
        // What the refusal's display reads besides the VM.
        app.init_resource::<crate::items::Items>()
            .insert_resource(NetCommands(crossbeam_channel::unbounded().0));
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .run(RECORDER)
            .unwrap();
        let world = app.world_mut();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        {
            let mut ui = world.resource_mut::<crate::ui_host::script::live::UiEvents>();
            ui.fire("SPELLS_CHANGED", Vec::new());
            ui.push_local(HEAL, 0x5f);
            ui.fire("ACTIONBAR_UPDATE_STATE", Vec::new());
        }
        crate::ui_host::script::live::fire_handler_events(world);
        let seen = world
            .non_send_resource::<UiScript>()
            .eval::<String>("return table.concat(SEEN, ' ')")
            .unwrap();
        assert_eq!(
            seen,
            "SPELLS_CHANGED UI_ERROR_MESSAGE:Rooted ACTIONBAR_UPDATE_STATE"
        );
    }

    /// `UnitCastingInfo` (`0x611df0`): on a cast at a held GameObject whose `Lock.dbc` row has a
    /// skill slot (`LOCK_KEY_SKILL` = 2) matching an `OPEN_LOCK` (33) effect's misc value, the
    /// text return is the GameObject's open text for action 0 or 1 and close text for action 2,
    /// falling back to the spell's name when empty.
    #[test]
    fn unit_casting_info_reads_gameobject_open_and_close_text_for_lock_casts() {
        use benilla_formats::{LockCatalog, LockSlot, LOCK_KEY_SKILL};
        use benilla_protocol::messages::{ObjectFields, ObjectType};

        const CHEST: u64 = 0xF110_0000_7B00_0001;
        const OPEN_SPELL: u32 = 3365;
        const LOCK_OPEN: u32 = 10;
        const LOCK_CLOSE: u32 = 11;

        let make_app = |lock_id: u32, open_text: &str, close_text: &str| {
            let mut app = feed_app();
            let spell = SpellDisplay {
                name: "Opening".into(),
                effects: [0x21, 0, 0],         // OPEN_LOCK
                effect_misc_value: [13, 0, 0], // LockType 13
                ..Default::default()
            };
            app.insert_resource(Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [(OPEN_SPELL, spell)].into_iter().collect(),
                ),
                ..Spells::empty_for_tests()
            });

            let mut open_slots = [LockSlot::default(); 8];
            open_slots[0] = LockSlot {
                key_type: LOCK_KEY_SKILL,
                index: 13,
                skill: 0,
                action: 0,
            };
            let mut close_slots = [LockSlot::default(); 8];
            close_slots[0] = LockSlot {
                key_type: LOCK_KEY_SKILL,
                index: 13,
                skill: 0,
                action: 2,
            };
            app.insert_resource(crate::game_world::go_templates::Locks(
                LockCatalog::from_rows([(LOCK_OPEN, open_slots), (LOCK_CLOSE, close_slots)]),
            ));

            let mut data = [0i32; 24];
            data[0] = lock_id as i32; // CHEST (type 3) lockId at data[0]
            let mut templates = crate::game_world::go_templates::GameObjectTemplates::default();
            templates.insert_with_texts(
                0x7B,
                3,
                0,
                "Chest".into(),
                String::new(),
                open_text.into(),
                close_text.into(),
                &data,
                1.0,
                [0; 6],
            );
            app.insert_resource(templates);

            let go_entity = app
                .world_mut()
                .spawn(ObjectStore(
                    ObjectFields::from_pairs(&[(2, 0x21)]).into_created(ObjectType::GameObject),
                ))
                .id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(CHEST, go_entity);

            run(
                &mut app,
                vec![CastBarEdge::Start {
                    caster: ME,
                    spell_id: OPEN_SPELL,
                    cast_count: 1,
                    cast_time_ms: 2000,
                    target: Some(CHEST),
                    immunities: None,
                    hidden: false,
                }],
            );
            app
        };

        let mut app_open = make_app(LOCK_OPEN, "Unlocking Chest", "Closing Chest");
        assert_eq!(
            live::<String>(
                &mut app_open,
                r#"return select(3, UnitCastingInfo("player"))"#
            ),
            "Unlocking Chest"
        );

        let mut app_close = make_app(LOCK_CLOSE, "Unlocking Chest", "Closing Chest");
        assert_eq!(
            live::<String>(
                &mut app_close,
                r#"return select(3, UnitCastingInfo("player"))"#
            ),
            "Closing Chest"
        );

        let mut app_empty = make_app(LOCK_OPEN, "", "");
        assert_eq!(
            live::<String>(
                &mut app_empty,
                r#"return select(3, UnitCastingInfo("player"))"#
            ),
            "Opening"
        );
    }
}
