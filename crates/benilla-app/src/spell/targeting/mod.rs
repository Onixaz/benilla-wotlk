//! The targeting cursor: a cast waiting for the click that binds its target. The reference's
//! targeting mode is a nonzero flag_word (the targeting check); [`SpellTargeting`] holds that word
//! and each click seam asks it its own mask test ([`TargetingWants`]).
//!
//! - [`cursor`]: the hover verdict per seam. Terrain is the reference's ground range check; a
//!   GameObject, a unit or a corpse is its object verdict ([`SpellTargeting::can_target_unit`] or
//!   [`SpellTargeting::can_target_corpse`], then range), and a word no seam handles is UnableCast.
//! - [`world`]: the world-click dispatcher, its terrain leg (the location bind) and its object leg
//!   (the selection set → the target bind), whose unit arm [`bind_target_unit`] shares with
//!   `SpellTargetUnit` ([`ScriptCursor::spell_target_unit`]), and whose corpse arm is [`corpse`]'s.
//! - [`pick`]: the world pick's unit and player filter, the reference's flags from the word and
//!   each candidate's, so a unit the word cannot take is out of the hover and the click.
//! - [`item`]: the bag click (`PickupContainerItem`) and the paper-doll click, both asking the
//!   targeting check and the item-wanted test, then the item verdict, whose confirm popups park the
//!   clicked guid with the word still standing.
//!
//! Every seam commits through [`crate::spell::CastLadder::commit_targeted`] (the cast send). Only
//! the unit and corpse arms have a range gate ([`merge`]): the terrain and GameObject clicks send
//! and the server judges range, and the ground range check only colours the cursor. While
//! targeting, the pick flags come from the word alone, so a click over a unit with a dest-only word
//! commits on the ground behind it.
//!
//! Cancels: ESC through `UIParent.lua:1490` (`SpellStopTargeting`,
//! [`ScriptCursor::stop_targeting`]), the right-button down edge
//! ([`cancel_targeting_on_right_press`]), a new spell's press, which aborts and proceeds (the cast
//! attempt), and the bar's re-press of the same spell (`UseAction`). Each is the stop
//! ([`SpellTargeting::stop`]): the word cleared, nothing sent, the cursor's cast ended quietly and
//! a craft repeat stopped. Movement never cancels.

mod corpse;
mod cursor;
mod item;
mod pick;
mod world;

#[cfg(test)]
pub(crate) use corpse::fixture as corpse_fixture;
pub(crate) use corpse::{
    bind_arm, corpse_pick_admits, publish_corpse_pick, CorpseFacts, CorpsePick,
};
pub(crate) use cursor::{drive_targeting_cursor, ground_cast_radius, GroundTrack};
pub(crate) use item::{commit_item_pick, EnchantConfirmItem};
pub(crate) use pick::{publish_unit_pick, PickChecks, UnitPick};
pub(crate) use world::{
    commit_ground_cast_on_click, commit_object_cast_on_click, location_cast_takes,
};

use bevy::prelude::*;

/// The inputs of the target bind's unit and corpse arms and of their read-only mirror
/// ([`SpellTargeting::can_target_unit`], [`bind_target_unit`],
/// [`SpellTargeting::can_target_corpse`], [`corpse::bind_target_corpse`]): the gates and relation
/// checks the cast arm's selection bind runs ([`super::cast_target::unit_binds`]), the corpse's two
/// facts, and the pre-send range gate's inputs ([`super::cast_target::RangeInputs`]), read as
/// [`super::cast_target::CastTargeting`] reads them.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct BindChecks<'w, 's> {
    stores: Query<'w, 's, &'static benilla_session::net::ObjectStore>,
    index: Option<Res<'w, benilla_session::net::GuidIndex>>,
    self_q: Query<
        'w,
        's,
        (Entity, Option<&'static benilla_session::net::ObjectStore>),
        With<benilla_session::net::SelfPlayer>,
    >,
    guids: Query<'w, 's, &'static benilla_session::net::Guid>,
    factions: Option<Res<'w, crate::target::Factions>>,
    reputations: Res<'w, benilla_session::net::Reputations>,
    /// The party slots and raid roster as the frame began; a harness without them has no group.
    roster: Option<Res<'w, super::group_relation::GroupRoster>>,
    names: Option<Res<'w, crate::units::names::NameCache>>,
    /// The range leg's positions: the pose the hover picks against, as last frame drew it,
    /// so the VM feed, the cursor and both binds read one pose. Never the camera's, which
    /// `set_world_camera` rewrites mid-frame.
    poses: Query<'w, 's, &'static GlobalTransform, Without<benilla_world::view::WorldCamera>>,
    spells: Option<Res<'w, crate::windows::action::Spells>>,
    spell_mods: Res<'w, super::SpellModifiers>,
    /// The caster, a unit and the caster's auto-attack target (`[caster+0xa20]`, which the range
    /// lookup reads) as the range compare reads them.
    range_units: super::RangeUnits<'w, 's>,
}

impl BindChecks<'_, '_> {
    fn is_self(&self, entity: Entity) -> bool {
        self.self_q
            .iter()
            .next()
            .is_some_and(|(me, _)| me == entity)
    }

    /// The target bind's unit branch: whether this unit binds the word under this spell, its gates
    /// and then its relation checks ([`super::cast_target::unit_binds`]). An unknown spell has no
    /// row to gate on.
    fn unit_binds(&self, spell_id: u32, word: u32, entity: Entity) -> bool {
        let def = self.spells.as_deref().and_then(|s| s.catalog.get(spell_id));
        super::cast_target::unit_binds(def, word, self.is_self(entity), &self.relations(entity))
    }

    /// Whether the player may assist this unit (`0x7293d0`), the send's rank pick's gate.
    fn assists(&self, entity: Entity) -> bool {
        self.relations(entity).assistable(self.is_self(entity))
    }

    /// The unit's descriptor fields, once it has streamed.
    fn fields(&self, entity: Entity) -> Option<&benilla_protocol::messages::ObjectFields> {
        self.stores.get(entity).ok().map(|s| &s.0)
    }

    /// The player's relations toward this unit, as the bind's checks read them.
    fn relations(&self, entity: Entity) -> super::cast_target::TargetRelations<'_> {
        let target_store = self.stores.get(entity).ok();
        let owner_store =
            |store| super::cast_target::owner_store(store, self.index.as_deref(), &self.stores);
        let me = self.self_q.iter().next();
        let self_store = me.and_then(|(_, store)| store);
        super::cast_target::TargetRelations {
            target_store,
            target_owner_store: owner_store(target_store),
            self_store,
            factions: self.factions.as_deref(),
            reputations: &self.reputations,
            types: crate::units::creature_type::CreatureTypeSources {
                names: self.names.as_deref(),
                forms: self.spells.as_deref().map(|s| &s.forms),
            },
            group: super::group_relation::GroupInputs {
                self_guid: me
                    .and_then(|(me, _)| self.guids.get(me).ok())
                    .map(|guid| guid.0),
                target_guid: self.guids.get(entity).ok().map(|guid| guid.0),
                self_owner_store: owner_store(self_store),
                roster: self.roster.as_deref(),
            },
        }
    }

    /// The spell's min/max range against this unit, through the one compare the pre-send gate
    /// asks ([`super::cast_target::RangeInputs::refusal`]); our own body is distance 0. An
    /// unknown spell or a missing row passes.
    fn range_refusal(&self, spell_id: u32, entity: Entity) -> Option<u8> {
        let mut range = self.range_inputs(entity);
        range.target = self.range_units.unit(entity);
        self.refusal(spell_id, range)
    }

    /// The same compare against a corpse. The range lookup pads a corpse's bounds as a unit's, but
    /// with no unit to read the second reach from it reads the caster's again, and the pair is the
    /// spell's own kind's (`0x801692`). On the ranged arm, which the corpse spells use, no unit
    /// means no moving bonus; a melee row would fall back to the auto-attack target.
    fn corpse_range_refusal(&self, spell_id: u32, entity: Entity) -> Option<u8> {
        let mut range = self.range_inputs(entity);
        let assist = self
            .spells
            .as_deref()
            .and_then(|s| s.catalog.get(spell_id))
            .is_some_and(benilla_formats::SpellDisplay::is_helpful);
        range.target = Some(benilla_formats::RangeUnit {
            assist,
            ..benilla_formats::RangeUnit::still(range.caster.reach)
        });
        self.refusal(spell_id, range)
    }

    /// Our position, reach and motion and the candidate's position, each position the pose the
    /// hover picks against.
    fn range_inputs(&self, entity: Entity) -> super::cast_target::RangeInputs {
        let me = self.self_q.iter().next();
        super::cast_target::RangeInputs {
            self_pos: me
                .and_then(|(e, _)| self.poses.get(e).ok())
                .map(GlobalTransform::translation),
            target_pos: self
                .poses
                .get(entity)
                .ok()
                .map(GlobalTransform::translation),
            caster: self.range_units.caster(),
            target: None,
        }
    }

    fn refusal(&self, spell_id: u32, range: super::cast_target::RangeInputs) -> Option<u8> {
        let spells = self.spells.as_deref()?;
        let def = spells.catalog.get(spell_id)?;
        range.refusal(def, spells.ranges.get(def.range_index), &self.spell_mods)
    }

    /// What the corpse legs read of this corpse: `CORPSE_FLAG_BONES` and the reaction gate. A
    /// corpse whose store has not streamed binds nothing.
    fn corpse_facts(&self, entity: Entity) -> Option<corpse::CorpseFacts> {
        Some(corpse::CorpseFacts::of(
            self.stores.get(entity).ok()?,
            self.factions.as_deref(),
            self.self_q.iter().next().and_then(|(_, s)| s),
        ))
    }
}

/// A click seam's mask test on the flag_word, one per reference predicate:
///
/// - `Location`: the location-wanted test, `word & 0x60`, the terrain click.
/// - `Item`: the item-wanted test, `word & 0x4010`, the bag and paper-doll clicks.
/// - `GameObject`: the object-wanted test, `word & 0x4800`, the world object click.
/// - `Unit`: `SpellCanTargetUnit`, the unit arm of the world click.
/// - `Corpse`, `word & 0x8600`, the pick's corpse flag `0x40` ([`corpse`]).
/// - `Glyph`: `SpellCanTargetGlyph 0x7fdd60`, `word & 0x20000`, the glyph frame's socket click.
///
/// The masks overlap on `TARGET_FLAG_LOCKED`, so a lock spell answers both the item and the
/// GameObject seam; the reference settles it only at the click, where the target bind picks its arm
/// by the clicked object's typemask.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TargetingWants {
    Location,
    Item,
    GameObject,
    Unit,
    Corpse,
    Glyph,
}

/// The unit-shaped bits of the flag_word (`0x1878e`, `0x7fd655`), the first gate `SpellCanTargetUnit`
/// tests before it runs the candidate through the unit arm's relation and liveness checks.
const UNIT_WORD_BITS: u32 =
    0x0002 | 0x0004 | 0x0008 | 0x0080 | 0x0100 | 0x0200 | 0x0400 | 0x8000 | 0x1_0000;

impl TargetingWants {
    fn matches(self, word: u32) -> bool {
        let mask = match self {
            Self::Location => 0x0060,
            Self::Item => 0x4010,
            Self::GameObject => 0x4800,
            Self::Unit => UNIT_WORD_BITS,
            Self::Corpse => 0x8600,
            Self::Glyph => super::cast_target::TF_GLYPH_SLOT,
        };
        word & mask != 0
    }
}

/// The word bits lets the world pick take the local player for: unit, raid, party, assist, the
/// explicit gate and the ally corpse, never enemy (`0x80`) or enemy corpse (`0x200`).
const SELF_PICK_BITS: u32 = 0x850e;

/// The unit leg of [`SpellTargeting::can_target_unit`]: `word` binds the unit and no range refusal stands.
fn unit_in_reach(checks: &BindChecks, spell_id: u32, word: u32, entity: Entity) -> bool {
    checks.unit_binds(spell_id, word, entity) && checks.range_refusal(spell_id, entity).is_none()
}

/// The targeting mode, `Some` while the flag_word is nonzero. Entered by the cast-send path
/// ([`super::cast_target::CastWireTarget::Targeting`]), cleared by a commit or a cancel. The third
/// field is a stopped cursor's record while its end signals (`0x7fee2c` before `0x7fee85`), the
/// fourth whether the first is that record standing again for a verb called inside the end.
#[derive(Resource, Default)]
pub(crate) struct SpellTargeting(Option<CursorRecord>, u32, Option<CursorRecord>, bool);

/// The cursor's pending cast record, `[0xd3f4e4]`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CursorRecord {
    spell_id: u32,
    /// The whole pending cast survives the cursor, the cast item's guid included, so the reference
    /// still sends `CMSG_USE_ITEM` for a grenade, a poison bottle or a key.
    commit: super::cast_send::CastCommit,
    /// The standing flag_word; more than one seam can answer yes to it.
    word: u32,
    /// The pending record's `castCount`, which the click's commit sends (`0x80cda4`).
    count: u8,
}

impl CursorRecord {
    pub(crate) fn spell_id(&self) -> u32 {
        self.spell_id
    }

    pub(crate) fn count(&self) -> u8 {
        self.count
    }
}

impl SpellTargeting {
    /// The targeting check: a word stands.
    pub(crate) fn active(&self) -> bool {
        self.0.is_some()
    }

    /// The targeting-spell lookup, whatever the word wants: for the bar's checked state, the
    /// re-press toggle and the `CURRENT_SPELL_CAST_CHANGED` edge. A seam reads [`Self::spell_for`].
    pub(crate) fn spell(&self) -> Option<u32> {
        self.0.as_ref().map(|t| t.spell_id)
    }

    /// Whether the standing word answers `wants`' mask test.
    pub(crate) fn wants(&self, wants: TargetingWants) -> bool {
        self.0.as_ref().is_some_and(|t| wants.matches(t.word))
    }

    /// The spell and word the VM's reads of `0xd3f4e4` answer from: the standing cursor's, else a stopped one's while its end signals (`0x7fee2c` before `0x7fee85`).
    fn script_word(&self) -> Option<(u32, u32)> {
        self.0
            .as_ref()
            .or(self.2.as_ref())
            .map(|t| (t.spell_id, t.word))
    }

    /// `SpellIsTargeting`'s test (`0x7fd620`), a stopped cursor's word still standing at its end's signal.
    pub(crate) fn script_active(&self) -> bool {
        self.script_word().is_some()
    }

    /// [`Self::wants`] as the VM reads it, through [`Self::script_word`].
    pub(crate) fn script_wants(&self, wants: TargetingWants) -> bool {
        self.script_word()
            .is_some_and(|(_, word)| wants.matches(word))
    }

    /// [`Self::can_target_unit`] as the VM reads it, through [`Self::script_word`].
    pub(crate) fn script_can_target_unit(&self, entity: Entity, checks: &BindChecks) -> bool {
        self.script_word()
            .is_some_and(|(spell_id, word)| unit_in_reach(checks, spell_id, word, entity))
    }

    /// Whether `caster`'s ended record `(spell_id, count)` is the cursor's pending cast (`0x7fee74`):
    /// the record itself, cast by the active player or its pet (`0x80cdd1`, `0x80cd3e`).
    pub(crate) fn is_cursor_record(
        &self,
        caster: u64,
        spell_id: u32,
        count: u8,
        spells: Option<&crate::windows::action::Spells>,
        active: Option<u64>,
    ) -> bool {
        let Some(t) = self.0.as_ref() else {
            return false;
        };
        if t.spell_id != spell_id || t.count != count {
            return false;
        }
        let def = spells.and_then(|s| s.catalog.get(t.spell_id));
        match super::cast_send::casts_as_pet(t.commit, def) {
            Some(pet) => pet == caster,
            None => active == Some(caster),
        }
    }

    /// Hold a stopped cursor's record for its end's signal (`0x7fee2c`), the word not yet cleared (`0x7fee85`).
    pub(crate) fn hold_while_ending(&mut self, record: CursorRecord) {
        self.2 = Some(record);
    }

    /// The end clears the stopped cursor's word (`0x7fee7c`-`0x7fee85`).
    pub(crate) fn end_stopped(&mut self) {
        self.2 = None;
    }

    /// A verb that acts on `[0xd3f4e4]` called inside a stopped cursor's end finds the record still there (`0x80dc43`, `0x8007f5`, `0x5e8ac9`): it stands again for the call; the arm count to hand [`Self::park_ending`].
    pub(crate) fn resume_ending(&mut self) -> Option<u32> {
        if self.0.is_some() {
            return None;
        }
        self.0 = Some(self.2.take()?);
        self.3 = true;
        Some(self.1)
    }

    /// After that call: a record still standing is held for the end again; one the call sent or cleared is gone, as is one a new arm replaced, so the end leaves the word alone (`0x7fee74`).
    pub(crate) fn park_ending(&mut self, arms: u32) {
        if self.3 && self.1 == arms {
            self.2 = self.0.take();
        }
        self.3 = false;
    }

    /// `SpellCanTargetUnit`'s predicate, its unit leg, with the range flag both callers pass (the
    /// Lua `SpellCanTargetUnit`): the target bind's gates and relation checks, then min² ≤ d² ≤
    /// max², so a unit inside the minimum is out too. There is no line-of-sight test.
    pub(crate) fn can_target_unit(&self, entity: Entity, checks: &BindChecks) -> bool {
        self.0
            .as_ref()
            .is_some_and(|t| unit_in_reach(checks, t.spell_id, t.word, entity))
    }

    /// Whether the world pick takes the local player, the pick flag `0x20` that the reference
    /// tests. Never outside targeting (`480638`); while targeting, a word in `0x850e` whose spell
    /// lacks `AttributesEx & 0x80000`. An unknown spell passes.
    pub(crate) fn picks_self(&self, spells: Option<&crate::windows::action::Spells>) -> bool {
        self.0.as_ref().is_some_and(|t| {
            t.word & SELF_PICK_BITS != 0
                && !spells
                    .and_then(|s| s.catalog.get(t.spell_id))
                    .is_some_and(|d| d.excludes_caster())
        })
    }

    /// The pending cast and its standing word, whatever seam it wants.
    fn pending(&self) -> Option<(u32, super::cast_send::CastCommit, u32)> {
        self.0.as_ref().map(|t| (t.spell_id, t.commit, t.word))
    }

    /// The pending spell when the standing word answers `wants`. A surface that draws or binds for
    /// one seam reads this, never [`Self::spell`], or an armed lockpick gets an AoE reticle.
    pub(crate) fn spell_for(&self, wants: TargetingWants) -> Option<u32> {
        self.0
            .as_ref()
            .filter(|t| wants.matches(t.word))
            .map(|t| t.spell_id)
    }

    /// The standing location cast as the placement preview reads it: the arm, the spell and, for a
    /// pet's cast, its caster (else we cast it).
    pub(crate) fn location_arm(&self) -> Option<(u32, u32, Option<u64>)> {
        let t = self
            .0
            .as_ref()
            .filter(|t| TargetingWants::Location.matches(t.word))?;
        let pet = match t.commit {
            super::cast_send::CastCommit::Pet { caster } => Some(caster),
            _ => None,
        };
        Some((self.1, t.spell_id, pet))
    }

    /// How many times the cursor has armed, each arm writing the Cast base mode over any other
    /// (`0x80d7f7`), so repair mode armed before the latest arm has ended.
    pub(crate) fn arms(&self) -> u32 {
        self.1
    }

    pub(crate) fn enter(&mut self, spell_id: u32, commit: super::cast_send::CastCommit, word: u32) {
        self.1 = self.1.wrapping_add(1);
        // The arm writes `[0xd3f4e4]` (`0x80d7f1`) over a stopped record its end still held.
        self.2 = None;
        self.3 = false;
        self.0 = Some(CursorRecord {
            spell_id,
            commit,
            word,
            count: 0,
        });
    }

    /// Hold the standing cast's record `castCount` for its commit: the click re-enters the cast attempt with the record, which keeps its count (`0x80cda4`).
    pub(crate) fn count_at_commit(&mut self, count: u8) {
        if let Some(t) = &mut self.0 {
            t.count = count;
        }
    }

    /// Rewrite the standing record's spell to the rank the send's pick chose (`0x80ad73` bumps record+0x20), so a refusal of the picked rank still ends the cursor (`0x7fee74`).
    pub(crate) fn rebind_spell(&mut self, spell_id: u32) {
        if let Some(t) = &mut self.0 {
            t.spell_id = spell_id;
        }
    }

    /// The standing cast's record `castCount`.
    pub(crate) fn count(&self) -> u8 {
        self.0.as_ref().map_or(0, |t| t.count)
    }

    /// The standing targeting spell and, for an item cast, the cast item's guid (`[0xd3f4e4]`).
    pub(crate) fn active_spell(&self) -> Option<(u32, Option<u64>)> {
        let t = self.0.as_ref()?;
        let item = match t.commit {
            super::cast_send::CastCommit::Item { item_guid, .. } if item_guid != 0 => {
                Some(item_guid)
            }
            _ => None,
        };
        Some((t.spell_id, item))
    }

    /// The pending cast when the standing word answers `wants`, so no commit fires on a word its
    /// seam cannot bind.
    fn pending_for(&self, wants: TargetingWants) -> Option<(u32, super::cast_send::CastCommit)> {
        self.0
            .as_ref()
            .filter(|t| wants.matches(t.word))
            .map(|t| (t.spell_id, t.commit))
    }

    /// The location bind's fork: SOURCE (`0x20`) is tested before DEST (`0x40`). The reference
    /// takes a second click for a word carrying both; no 1.12 spell does, so only the precedence is
    /// built.
    fn location_bind(
        &self,
        point: benilla_protocol::messages::TargetPoint,
    ) -> Option<super::cast_send::TargetedBind> {
        let word = self.0.as_ref()?.word;
        if word & 0x0020 != 0 {
            Some(super::cast_send::TargetedBind::Source(point))
        } else if word & 0x0040 != 0 {
            Some(super::cast_send::TargetedBind::Dest(point))
        } else {
            None
        }
    }

    pub(crate) fn clear(&mut self) {
        self.0 = None;
        self.3 = false;
    }

    /// The targeting stop (`0x809a60` -> `0x806200`, reason `0x1b`), the word cleared: its edges in order, none for an idle cursor.
    pub(crate) fn stop(&mut self) -> Vec<crate::windows::cast::CastBarEdge> {
        use crate::windows::cast::CastBarEdge;
        // A stop called inside a stopped cursor's end finds that record still in `[0xd3f4e4]` (`0x809e41`, `0x809a60`) and cancels it again (`0x809e5b`, `0x5e8ac4` -> `0x806200`).
        let (t, signal) = match (self.0.take(), self.3) {
            (Some(t), resumed) => (t, !resumed),
            (None, _) => match self.2.take() {
                Some(t) => (t, false),
                None => return Vec::new(),
            },
        };
        self.3 = false;
        // The guid of the item whose use raised the cursor, which the cancel hands on (`0x809a70` -> `0x80624d`).
        let item = match t.commit {
            super::cast_send::CastCommit::Item { item_guid, .. } => Some(item_guid),
            _ => None,
        }
        .filter(|&g| g != 0);
        let caster = match t.commit {
            super::cast_send::CastCommit::Pet { caster } => Some(caster),
            _ => None,
        };
        // The trade's enchanting item is released first (`0x806258`); the cursor's cast skips the send (`0x806260`).
        item.map(CastBarEdge::CastItemCancelled)
            .into_iter()
            .chain([CastBarEdge::CursorStop {
                caster,
                record: t,
                signal,
            }])
            .collect()
    }
}

/// The world frame's right mouse-down stops targeting (`0x809a60` at `0x51fb25`), sending
/// nothing, its edges fired as the step returns ([`crate::player::camera::world_right_press`]).
/// The rotate-placement arm, for a targeting spell with effect 81 (`0x80d865`, read by `0x7fd7f0`
/// at `0x51fb15`), is not built.
pub(crate) fn cancel_targeting_on_right_press(world: &mut World) {
    crate::ui_host::script_calls::raising_step(world, cancel_targeting_on_right_press_body);
}

/// [`cancel_targeting_on_right_press`]'s body: what it raises fires as the step returns.
fn cancel_targeting_on_right_press_body(
    targeting: Option<ResMut<SpellTargeting>>,
    ui: Option<ResMut<crate::ui_host::script::live::UiEvents>>,
) {
    let Some(mut targeting) = targeting.filter(|t| t.active()) else {
        return;
    };
    debug!("ui_action: targeting cancelled (right-click)");
    let edges = targeting.stop();
    if let Some(mut ui) = ui {
        for edge in edges {
            ui.cast_edge(edge);
        }
    }
}

/// The targeting stop (`0x809a60`) over the world, its edges fired in turn: the game's destroy ahead of the object manager's (`0x6b21b0`/`0x4daa8e` -> `0x406510` (`0x4065fc`)) and a new world's load (`0x403b9d`), with our player still held.
pub(crate) fn stop_targeting_in_world(world: &mut World) {
    let Some(mut targeting) = world.get_resource_mut::<SpellTargeting>() else {
        return;
    };
    let edges = targeting.stop();
    if edges.is_empty() {
        return;
    }
    if let Some(mut ui) = world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
        for edge in edges {
            ui.cast_edge(edge);
        }
    }
    crate::ui_host::script::live::fire_handler_events(world);
}

/// Run `call`, a verb that acts on `[0xd3f4e4]`, on a stopped cursor's record when it is made inside that cursor's end, as 12340's record is still set there (`0x7fee2c` before `0x7fee85`): `SpellTargetUnit` (`0x80dc43`), `SpellTargetItem` (`0x8007f5`) and `UseInventoryItem` (`0x5e8ab2`, `0x5e8ac9`).
pub(crate) fn on_held_record<R>(world: &mut World, call: impl FnOnce(&mut World) -> R) -> R {
    let ending = world
        .get_resource::<SpellTargeting>()
        .is_some_and(|t| t.0.is_none() && t.2.is_some());
    let arms = ending
        .then(|| world.resource_mut::<SpellTargeting>().resume_ending())
        .flatten();
    let out = call(world);
    if let Some(arms) = arms {
        world.resource_mut::<SpellTargeting>().park_ending(arms);
    }
    out
}

/// The cast cancel by our caster (`0x809ac0` -> `0x806390`) over the cursor's record: it matches the record's caster, the item for an item's use and the unit for a spell (`0x80cdc1`-`0x80cdd1`), so only our own spell's cursor ends, as a stop does (`0x8063c1`-`0x8063c8`); the list links new records at its head (`0x8050ac`), so it ends ahead of any older cast.
pub(crate) fn stop_own_spell_cursor_in_world(world: &mut World) {
    let own = world
        .get_resource::<SpellTargeting>()
        .and_then(|t| t.0.as_ref())
        .is_some_and(|t| matches!(t.commit, super::cast_send::CastCommit::Spell));
    if own {
        stop_targeting_in_world(world);
    }
}

/// [`SpellTargeting::picks_self`] as the frame began, which the world pick reads
/// ([`crate::target`]'s hover): the word the VM's `SpellIsTargeting` answers from, in a declared
/// order against every cast drain that arms or ends the cursor after the input pass.
#[derive(Resource, Default)]
pub(crate) struct PicksSelf(pub(crate) bool);

/// Publish [`PicksSelf`] before the input pass.
pub(crate) fn publish_picks_self(
    targeting: Res<SpellTargeting>,
    spells: Option<Res<crate::windows::action::Spells>>,
    mut picks: ResMut<PicksSelf>,
) {
    let now = targeting.picks_self(spells.as_deref());
    if picks.0 != now {
        picks.0 = now;
    }
}

/// The cursor's click on a unit (`0x80bc80` with the unit, 0) as the selection setter makes it in
/// place of its write (`0x524ce9`): the target bind's unit arm, its edges fired at its step.
pub(crate) fn click_unit_in_world(world: &mut World, entity: Entity, guid: u64) {
    crate::ui_host::script_calls::press_step(world, click_unit_step, (entity, guid));
}

fn click_unit_step(
    In((entity, guid)): In<(Entity, u64)>,
    checks: BindChecks,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    mut ladder: crate::spell::CastLadder,
) {
    if !ladder.ground.active() {
        return;
    }
    bind_target_unit(&mut ladder, &checks, entity, guid);
    ladder.press.defer(&mut ui);
}

/// [`click_unit_in_world`] for a GameObject or corpse (`0x80bc80`); other kinds are left alone.
pub(crate) fn click_object_in_world(world: &mut World, entity: Entity) {
    crate::ui_host::script_calls::press_step(world, click_object_step, entity);
}

fn click_object_step(
    In(entity): In<Entity>,
    kinds: Query<(
        &benilla_session::net::Guid,
        &benilla_session::net::NetEntity,
    )>,
    checks: BindChecks,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    mut ladder: crate::spell::CastLadder,
) {
    let Ok((guid, net)) = kinds.get(entity) else {
        return;
    };
    match net.kind {
        benilla_protocol::EntityKind::GameObject => world::bind_target_object(&mut ladder, guid.0),
        benilla_protocol::EntityKind::Corpse => {
            corpse::bind_target_corpse(&mut ladder, &checks, entity, guid.0);
        }
        _ => return,
    }
    ladder.press.defer(&mut ui);
}

/// The target bind's unit arm, for the world click and `SpellTargetUnit`: a unit the gates or the
/// relation checks refuse binds nothing and the cursor stays up; otherwise the merge. The player's
/// selection never moves.
fn bind_target_unit(
    ladder: &mut crate::spell::CastLadder,
    checks: &BindChecks,
    entity: Entity,
    guid: u64,
) {
    let held = ladder.ground.pending();
    let Some((spell_id, commit, word)) = held else {
        return;
    };
    if !checks.unit_binds(spell_id, word, entity) {
        return;
    }
    let range = checks.range_refusal(spell_id, entity);
    // The send's rank pick (`0x53d9d0`) on the bound unit. The player's assist check stands in for
    // a pet caster's: the bind's relations are the player's.
    let picked = match (range, commit) {
        (None, super::cast_send::CastCommit::Spell) => ladder.rank_for(
            spell_id,
            None,
            checks.fields(entity),
            checks.assists(entity),
        ),
        (None, super::cast_send::CastCommit::Pet { caster }) => ladder.rank_for(
            spell_id,
            Some(caster),
            checks.fields(entity),
            checks.assists(entity),
        ),
        _ => spell_id,
    };
    if range.is_none() && picked != spell_id {
        ladder.ground.rebind_spell(picked);
    }
    let spell_id = picked;
    merge(
        ladder,
        spell_id,
        commit,
        range,
        super::cast_send::TargetedBind::Unit(guid),
    );
}

/// The target bind's merge: a bind whose mask meets `0x18202` (`0x80c28b`), a unit or a corpse, runs the range test; out of range raises the line through `0x808200` with the clicked unit on the record (`0x80c2de`, zeroed after at `0x80c2e9`), the cast's end clearing the cursor (`0x7fee74`-`0x7fee85`).
fn merge(
    ladder: &mut crate::spell::CastLadder,
    spell_id: u32,
    commit: super::cast_send::CastCommit,
    range: Option<u8>,
    bound: super::cast_send::TargetedBind,
) {
    if let Some(reason) = range {
        debug!("ui_action: cast {spell_id} not bound at {bound:x?} — range ({reason:#x})");
        let target = match bound {
            super::cast_send::TargetedBind::Unit(guid)
            | super::cast_send::TargetedBind::Object(guid)
            | super::cast_send::TargetedBind::Corpse(guid, _) => Some(guid),
            _ => None,
        };
        ladder.refuse_targeted(
            spell_id,
            commit,
            target,
            crate::windows::action::CastFail::local(spell_id, reason),
        );
        return;
    }
    debug!("ui_action: cast {spell_id} committed at {bound:x?}");
    ladder.commit_targeted(spell_id, commit, bound);
}

/// The targeting cursor's script calls, applied in call order by [`crate::ui_host::script_calls`].
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ScriptCursor<'w, 's> {
    tokens: crate::windows::unit::UnitTokens<'w, 's>,
    /// Read beside the press appliers' own write of it, at each call.
    selection: Option<Res<'w, crate::target::Selection>>,
    checks: BindChecks<'w, 's>,
    ladder: crate::spell::CastLadder<'w, 's>,
}

impl ScriptCursor<'_, '_> {
    /// `SpellTargetUnit(unit)`. The binding already raised the usage and unknown-token errors and
    /// dropped a call made while not targeting. Here a token that names no unit raises "Out of
    /// range." (0x59) and ends targeting, as the reference's abort clears the word, and a unit goes
    /// to [`bind_target_unit`].
    pub(crate) fn spell_target_unit(&mut self, token: &str, vm: &benilla_ui::script::UiScript) {
        // An earlier call may have bound or ended the cast: not targeting, no-op.
        let held = self.ladder.ground.spell();
        let Some(spell_id) = held else {
            return;
        };
        let selection = self.selection.as_deref().cloned().unwrap_or_default();
        match self
            .tokens
            .resolve(token, &selection, crate::windows::unit::VmUnits::of(vm))
        {
            Some((entity, guid)) => bind_target_unit(&mut self.ladder, &self.checks, entity, guid),
            None => {
                debug!("ui_action: SpellTargetUnit({token}) names no unit — cast {spell_id} ends");
                let commit = self
                    .ladder
                    .ground
                    .pending()
                    .map_or(super::cast_send::CastCommit::Spell, |(_, c, _)| c);
                self.ladder.refuse_targeted(
                    spell_id,
                    commit,
                    None,
                    crate::windows::action::CastFail::local(
                        spell_id,
                        super::validator::ERR_OUT_OF_RANGE,
                    ),
                );
                // The refusal's end clears the cursor, while its signal still finds it (`0x7fee2c` before `0x7fee85`).
            }
        }
    }

    /// The ESC chain's `SpellStopTargeting()`: the targeting stop, word cleared, no packet.
    pub(crate) fn stop_targeting(&mut self) {
        debug!("ui_action: targeting cancelled (ESC chain)");
        // The verb's own call of the stop's cancel (`0x809e5b` -> `0x806200`, reason `0x1b`).
        let stop = self.ladder.ground.stop();
        self.ladder.press.cursor_stop(stop);
    }

    /// `PlaceGlyphInSocket(index)` (`0x5b75a0` → the glyph click, `0x80c3e0`), judged by the VM: a
    /// refusal raises its line and ends the cast (the spell-failure handler, `0x808200`); a bind
    /// takes the socket and clears the word's glyph bit, and the emptied word commits (`0x80c596`).
    /// A word without the bit only keeps the socket, which nothing sends.
    pub(crate) fn place_glyph(&mut self, socket: u32, verdict: benilla_ui::script::GlyphPlacement) {
        let held = self.ladder.ground.pending();
        let Some((spell_id, commit, word)) = held else {
            return;
        };
        match verdict {
            benilla_ui::script::GlyphPlacement::Fail(reason) => {
                debug!("ui_action: glyph cast {spell_id} refused at socket {socket} ({reason:#x})");
                let shared = benilla_protocol::messages::wotlk_cast_fail_shared(reason);
                self.ladder.refuse_targeted(
                    spell_id,
                    commit,
                    None,
                    crate::windows::action::CastFail::local(spell_id, shared),
                );
                // The refusal's end clears the cursor, while its signal still finds it (`0x7fee2c` before `0x7fee85`).
            }
            // No 12340 spell carries the glyph bit beside another, so it is the whole word.
            benilla_ui::script::GlyphPlacement::Bind
                if word & !super::cast_target::TF_GLYPH_SLOT == 0 && word != 0 =>
            {
                debug!("ui_action: glyph cast {spell_id} committed at socket {socket}");
                self.ladder.commit_targeted(
                    spell_id,
                    commit,
                    super::cast_send::TargetedBind::Glyph(socket),
                );
            }
            benilla_ui::script::GlyphPlacement::Bind => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_session::net::{ClientCommand, Guid, NetCommands, ObjectStore, SelfPlayer};
    use benilla_ui::script::UiScript;
    use crossbeam_channel::Receiver;
    use std::collections::HashMap;

    const HEAL: u32 = 2050;

    /// The stop's signal flag on each record it can find (docs/DEVIATIONS.md): a standing cursor's
    /// end is signalled; the record whose end is signalling, held or standing again for a verb, is
    /// stopped unsignalled and its word cleared; a record armed inside the end is signalled.
    #[test]
    fn a_stop_signals_every_record_but_the_one_whose_end_signals() {
        let signal = |edges: Vec<crate::windows::cast::CastBarEdge>| match edges.as_slice() {
            [crate::windows::cast::CastBarEdge::CursorStop { signal, .. }] => Some(*signal),
            [] => None,
            other => panic!("{other:?}"),
        };
        let spell = super::super::cast_send::CastCommit::Spell;
        let mut t = SpellTargeting::default();
        assert_eq!(signal(t.stop()), None, "idle");
        t.enter(HEAL, spell, 0x2);
        let Some(crate::windows::cast::CastBarEdge::CursorStop {
            record,
            signal: true,
            ..
        }) = t.stop().pop()
        else {
            panic!("a standing cursor's stop is signalled");
        };
        t.hold_while_ending(record.clone());
        assert!(t.script_active(), "the end's signal reads the word");
        assert_eq!(signal(t.stop()), Some(false), "the held record");
        assert!(!t.script_active(), "the nested stop clears the word");
        t.hold_while_ending(record.clone());
        let arms = t
            .resume_ending()
            .expect("the held record stands for the verb");
        assert_eq!(signal(t.stop()), Some(false), "the record standing again");
        t.park_ending(arms);
        assert!(!t.script_active());
        t.hold_while_ending(record);
        t.enter(BANDED, spell, 0x2);
        assert_eq!(
            signal(t.stop()),
            Some(true),
            "a record armed inside the end"
        );
        assert!(!t.script_active(), "the arm replaced the held record");
    }
    /// A spell that excludes its caster (`AttributesEx & 0x80000`).
    const NOT_SELF: u32 = 2051;
    /// A spell on row 114, 8 to 35 yd, which the reaches pad to 11 to 38.
    const BANDED: u32 = 75;
    const ME: u64 = 0x10;
    const ALLY: u64 = 0xF130_0000_0000_0001;

    /// The cast ladder, the unit-token resolver and a VM, with us at the origin and an ally
    /// selected at `distance`. [`HEAL`] and [`NOT_SELF`] use row 5, 0 to 30 yd, which both 1.5
    /// combat reaches pad to 33.
    fn unit_world(distance: f32) -> (World, Receiver<ClientCommand>, Entity) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut world = World::new();
        world.insert_resource(NetCommands(tx));
        world.init_resource::<crate::items::Items>();
        world.init_resource::<benilla_session::net::GuidIndex>();
        world.insert_resource(benilla_session::net::Reputations::default());
        world.init_resource::<crate::spell::PendingCast>();
        world.init_resource::<crate::spell::QueuedMeleeSpell>();
        world.init_resource::<crate::spell::Cooldowns>();
        world.init_resource::<crate::spell::SpellModifiers>();
        world.init_resource::<crate::windows::action::RefusalsSeen>();
        world.init_resource::<crate::windows::cast::PressEdges>();
        world.init_resource::<crate::spell::AutoRepeatActive>();
        world.init_resource::<SpellTargeting>();
        world.init_resource::<crate::spell::HeldForPick>();
        world.init_resource::<Messages<crate::units::creature_anim::SheathRequest>>();
        world.init_resource::<crate::windows::party::GroupState>();
        // The refusal's end (`0x808200` -> `0x7fecc0`) runs its cast edge against these.
        world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
        world.init_resource::<crate::windows::cast::UnitCasts>();
        world.init_resource::<crate::ui_host::script::live::UiEvents>();
        world.init_resource::<crate::ui_host::script::UiClock>();
        world.init_resource::<crate::units::names::NameCache>();
        let mut spells = crate::windows::action::Spells::empty_for_tests();
        let row5 = |attributes_ex| benilla_formats::SpellDisplay {
            range_index: 5,
            attributes_ex,
            ..Default::default()
        };
        spells.catalog = benilla_formats::SpellCatalog::from_displays(HashMap::from([
            (HEAL, row5(0)),
            (NOT_SELF, row5(0x0008_0000)),
            (
                BANDED,
                benilla_formats::SpellDisplay {
                    range_index: 114,
                    ..Default::default()
                },
            ),
        ]));
        let row = |min, max| benilla_formats::SpellRange {
            min,
            max,
            friendly_min: min,
            friendly_max: max,
            flags: 0,
        };
        spells.ranges = benilla_formats::SpellRangeCatalog::from_rows(HashMap::from([
            (5, row(0.0, 30.0)),
            (114, row(8.0, 35.0)),
        ]));
        world.insert_resource(spells);
        // `UNIT_FIELD_HEALTH` 100: a store with no health reads dead to the target bind's gates; the
        // type bits `0x19` make it a player unit, which the refusal's caster lookup requires (`0x808b5e`).
        let live = || {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
            ]))
        };
        let me = world
            .spawn((SelfPlayer, Guid(ME), GlobalTransform::default(), live()))
            .id();
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ME, me);
        let ally = world
            .spawn((
                Guid(ALLY),
                GlobalTransform::from_translation(Vec3::new(distance, 0.0, 0.0)),
                live(),
            ))
            .id();
        world.insert_resource(crate::target::Selection {
            target: Some(ally),
            guid: Some(ALLY),
            ..Default::default()
        });
        world.insert_non_send_resource(UiScript::new().expect("a VM"));
        (world, rx, ally)
    }

    fn arm(world: &mut World, spell: u32, word: u32) {
        world.resource_mut::<SpellTargeting>().enter(
            spell,
            super::super::cast_send::CastCommit::Spell,
            word,
        );
    }

    /// What the aura feed pushes each frame for the units this world holds, us and the selection:
    /// the resolver's inputs, and the object manager's index of them. `SpellCanTargetUnit`
    /// resolves its token through the inputs, and the feed asks the verdict of each unit they list.
    fn publish_guids(world: &mut World) {
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(world)
            .expect("the player");
        let selection = world.resource::<crate::target::Selection>();
        let selected = selection.target.zip(selection.guid);
        let mut guids = benilla_ui::script::UnitGuids {
            player: ME,
            held: HashMap::from([(ME, 0)]),
            ..Default::default()
        };
        let mut index = world.resource_mut::<benilla_session::net::GuidIndex>();
        index.0.insert(ME, me);
        if let Some((entity, guid)) = selected {
            index.0.insert(guid, entity);
            guids.target = guid;
            guids.held.insert(guid, 0);
        }
        world
            .non_send_resource_mut::<UiScript>()
            .set_unit_guids(&guids);
    }

    /// Queue `SpellTargetUnit(token)` in the VM, then apply it.
    fn spell_target_unit(world: &mut World, token: &str) {
        crate::ui_host::script::live::with_live_world(world, |s| {
            s.run(&format!("SpellTargetUnit({token:?})"))
        })
        .expect("a VM")
        .expect("a known token");
        world
            .run_system_cached(
                |mut script: NonSendMut<UiScript>, mut cursor: ScriptCursor| {
                    for token in script.take_spell_target_unit() {
                        cursor.spell_target_unit(&token, &script);
                    }
                },
            )
            .expect("the applier runs");
    }

    fn errors(world: &mut World) -> Vec<crate::windows::action::CastFail> {
        // The press shows its waiting refusals, each running its cast's end as the press does (`0x808200`).
        let refused = world
            .get_resource_mut::<crate::windows::cast::PressEdges>()
            .map_or_else(Vec::new, |mut edges| edges.take_refused_edges());
        for edge in refused {
            crate::windows::cast::apply_edge(world, edge);
        }
        crate::ui_host::script::live::fire_handler_events(world);
        crate::windows::action::take_refusals(world)
    }

    /// The reference past the binding's checks: a token naming no unit ends the cast with "Out of
    /// range."; a unit goes to the target bind, which waits on a relation failure, raises "Out of
    /// range." through `0x808200` for a unit out of range and ends the cast, and commits otherwise.
    /// The selection never moves.
    #[test]
    fn spell_target_unit_ends_waits_or_binds_as_the_reference() {
        let fail = |reason| vec![crate::windows::action::CastFail::local(HEAL, reason)];

        // The VM queued a token, but the host is no longer targeting: nothing.
        let (mut world, rx, _) = unit_world(10.0);
        spell_target_unit(&mut world, "target");
        assert!(rx.try_recv().is_err());
        assert!(errors(&mut world).is_empty());

        // A known token naming no unit: "Out of range." and targeting ends.
        let (mut world, rx, _) = unit_world(10.0);
        arm(&mut world, HEAL, 0x0002);
        spell_target_unit(&mut world, "party1");
        assert!(rx.try_recv().is_err(), "no send");
        assert_eq!(errors(&mut world), fail(0x59));
        assert!(
            !world.resource::<SpellTargeting>().active(),
            "the cast ends"
        );

        // A unit the relation refuses (assist, neutral with no catalog): silent, still armed.
        let (mut world, rx, _) = unit_world(10.0);
        arm(&mut world, HEAL, 0x0100);
        spell_target_unit(&mut world, "target");
        assert!(rx.try_recv().is_err());
        assert!(errors(&mut world).is_empty(), "no error");
        assert!(world.resource::<SpellTargeting>().active(), "still armed");

        // Ourselves under a spell that excludes its caster: silent, still armed.
        let (mut world, rx, _) = unit_world(10.0);
        arm(&mut world, NOT_SELF, 0x0002);
        spell_target_unit(&mut world, "player");
        assert!(
            rx.try_recv().is_err(),
            "never ourselves under AttributesEx 0x80000"
        );
        assert!(errors(&mut world).is_empty(), "no error");
        assert!(world.resource::<SpellTargeting>().active(), "still armed");

        // In relation but out of range: "Out of range." through `0x808200`, whose end clears the cursor (`0x7fee74`).
        let (mut world, rx, _) = unit_world(40.0);
        arm(&mut world, HEAL, 0x0002);
        spell_target_unit(&mut world, "target");
        assert!(rx.try_recv().is_err());
        assert_eq!(errors(&mut world), fail(0x59));
        assert!(
            !world.resource::<SpellTargeting>().active(),
            "the end clears the cursor"
        );

        // In range: the cast goes to the unit and the cursor comes down.
        let (mut world, rx, ally) = unit_world(10.0);
        arm(&mut world, HEAL, 0x0002);
        spell_target_unit(&mut world, "target");
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpell {
                spell_id: HEAL,
                target: Some(ALLY),
                ..
            })
        ));
        assert!(errors(&mut world).is_empty());
        assert!(!world.resource::<SpellTargeting>().active());
        let selection = world.resource::<crate::target::Selection>();
        assert_eq!((selection.target, selection.guid), (Some(ally), Some(ALLY)));
    }

    /// The cursor's unit bind runs the send's rank pick (`0x53d9d0`) on the bound unit: Renew rank
    /// 3 (level 20) cursor-bound to a level-9 ally of our faction goes out, and guards, as rank 2
    /// (level 14), the rank the server casts and its go names.
    #[test]
    fn the_cursor_bind_sends_the_rank_the_unit_takes() {
        use benilla_formats::{FactionCatalog, FactionTemplate, SpellDisplay};
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH,
            FIELD_UNIT_LEVEL,
        };
        const RENEW_2: u32 = 6074;
        const RENEW_3: u32 = 6075;
        let (mut world, rx, ally) = unit_world(10.0);
        let renew = |id, spell_level| SpellDisplay {
            id,
            name: "Renew".into(),
            spell_level,
            range_index: 5,
            implicit_target_a1: 21,
            effect_apply_aura: [8, 0, 0],
            ..Default::default()
        };
        let mut spells = std::mem::replace(
            &mut *world.resource_mut::<crate::windows::action::Spells>(),
            crate::windows::action::Spells::empty_for_tests(),
        );
        spells.catalog = benilla_formats::SpellCatalog::from_displays(HashMap::from([
            (RENEW_2, renew(RENEW_2, 14)),
            (RENEW_3, renew(RENEW_3, 20)),
        ]));
        world.insert_resource(spells);
        world.insert_resource(crate::windows::action::PlayerActions {
            spells: [RENEW_2, RENEW_3].into(),
            ..Default::default()
        });
        world.insert_resource(crate::target::Factions::from_catalog(
            FactionCatalog::from_rows(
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
            ),
        ));
        // Live, player-controlled players of faction template 1, which assists its own kind.
        let player = |level: u32| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, 0x19),
                (FIELD_UNIT_FACTIONTEMPLATE, 1),
                (FIELD_UNIT_FLAGS, 0x8),
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_UNIT_LEVEL, level),
            ]))
        };
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .expect("the player");
        world.entity_mut(me).insert(player(20));
        world.entity_mut(ally).insert(player(9));
        arm(&mut world, RENEW_3, 0x0100);
        spell_target_unit(&mut world, "target");
        let sent = rx
            .try_iter()
            .find(|c| matches!(c, ClientCommand::CastSpell { .. }));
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
            world.resource::<crate::spell::PendingCast>().committed(),
            Some(RENEW_2)
        );
        assert!(errors(&mut world).is_empty());
    }

    /// The send's rank pick rewrites the cursor's own record (`0x80ad73` on record+0x20), so a
    /// refusal of the picked rank still matches the record (`0x7fee74`) and ends the cursor.
    #[test]
    fn a_refused_cursor_bind_at_the_picked_rank_ends_the_cursor() {
        use benilla_formats::{FactionCatalog, FactionTemplate, SpellDisplay};
        use benilla_protocol::field::{
            FIELD_OBJECT_TYPE, FIELD_UNIT_FACTIONTEMPLATE, FIELD_UNIT_FLAGS, FIELD_UNIT_HEALTH,
            FIELD_UNIT_LEVEL, FIELD_UNIT_MOUNTDISPLAYID,
        };
        const RENEW_2: u32 = 6074;
        const RENEW_3: u32 = 6075;
        let (mut world, rx, ally) = unit_world(10.0);
        let renew = |id, spell_level| SpellDisplay {
            id,
            name: "Renew".into(),
            spell_level,
            range_index: 5,
            implicit_target_a1: 21,
            effect_apply_aura: [8, 0, 0],
            ..Default::default()
        };
        let mut spells = std::mem::replace(
            &mut *world.resource_mut::<crate::windows::action::Spells>(),
            crate::windows::action::Spells::empty_for_tests(),
        );
        spells.catalog = benilla_formats::SpellCatalog::from_displays(HashMap::from([
            (RENEW_2, renew(RENEW_2, 14)),
            (RENEW_3, renew(RENEW_3, 20)),
        ]));
        world.insert_resource(spells);
        world.insert_resource(crate::windows::action::PlayerActions {
            spells: [RENEW_2, RENEW_3].into(),
            ..Default::default()
        });
        world.insert_resource(crate::spell::cast_target::AutoDismount {
            ground: false,
            flying: false,
        });
        world.insert_resource(crate::target::Factions::from_catalog(
            FactionCatalog::from_rows(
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
            ),
        ));
        let player = |level: u32, mount: u32| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, 0x19),
                (FIELD_UNIT_FACTIONTEMPLATE, 1),
                (FIELD_UNIT_FLAGS, 0x8),
                (FIELD_UNIT_HEALTH, 100),
                (FIELD_UNIT_LEVEL, level),
                (FIELD_UNIT_MOUNTDISPLAYID, mount),
            ]))
        };
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .expect("the player");
        world.entity_mut(me).insert(player(20, 14_337));
        world.entity_mut(ally).insert(player(9, 0));
        arm(&mut world, RENEW_3, 0x0100);
        spell_target_unit(&mut world, "target");
        assert!(rx.try_recv().is_err(), "no packet");
        assert_eq!(
            errors(&mut world),
            vec![crate::windows::action::CastFail::local(RENEW_2, 0x39)],
            "the mounted line at the picked rank"
        );
        assert!(
            !world.resource::<SpellTargeting>().active(),
            "the end clears the cursor at the picked rank"
        );
    }

    /// `SpellTargetUnit` takes a `target` chain as the resolver does: `"pettarget"` and
    /// `"playertarget"` bind the unit our pet and we target, where a chain that names no unit still
    /// ends the cast with "Out of range.".
    #[test]
    fn spell_target_unit_follows_a_target_chain() {
        const PET: u64 = 0xF140_0000_0000_0077;
        // `OBJECT_FIELD_TYPE` and `UNIT_FIELD_TARGET`, the latter a 2-field guid.
        let unit = |kind: u32, target: u64| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, kind),
                (benilla_protocol::field::FIELD_UNIT_TARGET, target as u32),
                (
                    benilla_protocol::field::FIELD_UNIT_TARGET + 1,
                    (target >> 32) as u32,
                ),
            ]))
        };
        let seat = |world: &mut World, ally: Entity| {
            // We and our pet target the ally; the ally targets nobody. Our summon names the pet (`0x60acc3`-`0x60acd3`).
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(world)
                .unwrap();
            use benilla_protocol::field::{
                FIELD_OBJECT_TYPE, FIELD_UNIT_SUMMON, FIELD_UNIT_TARGET,
            };
            let ours = ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (FIELD_OBJECT_TYPE, 0x19),
                (FIELD_UNIT_TARGET, ALLY as u32),
                (FIELD_UNIT_TARGET + 1, (ALLY >> 32) as u32),
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]));
            world.entity_mut(me).insert(ours);
            let pet = world.spawn((Guid(PET), unit(0x09, ALLY))).id();
            let mut index = world.resource_mut::<benilla_session::net::GuidIndex>();
            index.0.insert(ME, me);
            index.0.insert(ALLY, ally);
            index.0.insert(PET, pet);
        };
        let fail = vec![crate::windows::action::CastFail::local(HEAL, 0x59)];
        for token in ["pettarget", "playertarget", "PETTARGET"] {
            let (mut world, rx, ally) = unit_world(10.0);
            seat(&mut world, ally);
            arm(&mut world, HEAL, 0x0002);
            spell_target_unit(&mut world, token);
            assert!(
                matches!(
                    rx.try_recv(),
                    Ok(ClientCommand::CastSpell {
                        spell_id: HEAL,
                        target: Some(ALLY),
                        ..
                    })
                ),
                "{token} binds the ally"
            );
            assert!(errors(&mut world).is_empty(), "{token}");
            assert!(!world.resource::<SpellTargeting>().active(), "{token}");
        }

        // The ally targets nobody, so a hop off it names no unit: the cast ends.
        for token in ["pettargettarget", "party1target", "pettargetfoo"] {
            let (mut world, rx, ally) = unit_world(10.0);
            seat(&mut world, ally);
            arm(&mut world, HEAL, 0x0002);
            spell_target_unit(&mut world, token);
            assert!(rx.try_recv().is_err(), "{token}: no send");
            assert_eq!(errors(&mut world), fail, "{token}");
            assert!(!world.resource::<SpellTargeting>().active(), "{token}");
        }
    }

    /// `SpellTargetUnit("npc")` binds the interaction NPC (whose `npc` compare reads), not the
    /// selection; with no window open it names no unit and the cast ends with "Out of range.".
    #[test]
    fn spell_target_unit_binds_the_interaction_npc() {
        use crate::windows::session::InteractTarget;

        let (mut world, rx, ally) = unit_world(10.0);
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ALLY, ally);
        world.insert_resource(InteractTarget::holding(ALLY));
        arm(&mut world, HEAL, 0x0002);
        spell_target_unit(&mut world, "npc");
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CastSpell {
                spell_id: HEAL,
                target: Some(ALLY),
                ..
            })
        ));
        assert!(errors(&mut world).is_empty());
        assert!(!world.resource::<SpellTargeting>().active());

        let (mut world, rx, ally) = unit_world(10.0);
        world
            .resource_mut::<benilla_session::net::GuidIndex>()
            .0
            .insert(ALLY, ally);
        world.init_resource::<InteractTarget>();
        arm(&mut world, HEAL, 0x0002);
        spell_target_unit(&mut world, "npc");
        assert!(rx.try_recv().is_err(), "no window, no send");
        assert_eq!(
            errors(&mut world),
            vec![crate::windows::action::CastFail::local(HEAL, 0x59)]
        );
        assert!(!world.resource::<SpellTargeting>().active());
    }

    /// `SpellCanTargetUnit` resolves a chain as `SpellTargetUnit` does and answers the verdict of
    /// the unit it ends on: the ally we and our pet target, in range of the spell or not, and
    /// nobody past a unit with no target.
    #[test]
    fn spell_can_target_unit_follows_a_target_chain() {
        const PET: u64 = 0xF140_0000_0000_0077;
        // `OBJECT_FIELD_TYPE`, `UNIT_FIELD_HEALTH` and `UNIT_FIELD_TARGET`, the last a 2-field guid.
        let unit = |kind: u32, target: u64| {
            ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, kind),
                (benilla_protocol::field::FIELD_UNIT_HEALTH, 100),
                (benilla_protocol::field::FIELD_UNIT_TARGET, target as u32),
                (
                    benilla_protocol::field::FIELD_UNIT_TARGET + 1,
                    (target >> 32) as u32,
                ),
            ]))
        };
        let can = |distance: f32, token: &str| {
            let (mut world, _rx, ally) = unit_world(distance);
            // We and our pet target the ally; the ally targets nobody.
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(&world)
                .unwrap();
            world.entity_mut(me).insert(unit(0x19, ALLY));
            world.entity_mut(ally).insert(unit(0x09, 0));
            let pet = world
                .spawn((Guid(PET), GlobalTransform::default(), unit(0x09, ALLY)))
                .id();
            let mut bar = crate::windows::pet::PetBar::default();
            bar.spells.pet_guid = PET;
            world.insert_resource(bar);
            let mut index = world.resource_mut::<benilla_session::net::GuidIndex>();
            index.0.insert(PET, pet);
            arm(&mut world, HEAL, 0x0002);
            // The index of us and the ally, then the aura feed's inputs with the chain's units:
            // each held unit and the target it names.
            publish_guids(&mut world);
            world.non_send_resource_mut::<UiScript>().set_unit_guids(
                &benilla_ui::script::UnitGuids {
                    player: ME,
                    pet: PET,
                    target: ALLY,
                    held: HashMap::from([(ME, ALLY), (PET, ALLY), (ALLY, 0)]),
                    ..Default::default()
                },
            );
            crate::ui_host::script::live::with_live_world(&mut world, |s| {
                s.eval::<bool>(&format!("return SpellCanTargetUnit({token:?}) == 1"))
            })
            .expect("a VM")
            .expect("a boolean")
        };
        for token in ["pettarget", "playertarget", "PETTARGET", "target"] {
            assert!(can(10.0, token), "{token}: the ally in range");
            assert!(!can(40.0, token), "{token}: the ally out of range");
        }
        for token in ["pettargettarget", "playertargettarget", "party1target"] {
            assert!(!can(10.0, token), "{token}: past the ally, nobody");
        }
    }

    /// The press (`resolve_cast_target`), the click and `SpellTargetUnit` ([`bind_target_unit`])
    /// and the hover verdict (`SpellCanTargetUnit`) all ask
    /// [`crate::spell::cast_target::unit_binds`], so one table of units decides all three: the
    /// target bind's gates refuse the same units at each, and the control row beside each refusal
    /// binds at each.
    #[test]
    fn the_press_the_click_and_the_hover_bind_the_same_units() {
        use crate::spell::cast_target::{
            cast_target_mask, resolve_cast_target, CastCandidates, CastWireTarget, TargetRelations,
        };
        use crate::units::names::{CreatureRecord, NameCache};
        use benilla_formats::SpellDisplay;
        use benilla_protocol::ObjectFields;

        const SPELL: u32 = 3000;
        /// Absolute descriptor indices: `OBJECT_FIELD_ENTRY`, `UNIT_FIELD_HEALTH`,
        /// `UNIT_FIELD_FLAGS` and `UNIT_DYNAMIC_FLAGS`.
        const ENTRY: u16 = benilla_protocol::field::FIELD_OBJECT_ENTRY;
        const HEALTH: u16 = benilla_protocol::field::FIELD_UNIT_HEALTH;
        const FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
        const DYNAMIC_FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_DYNAMIC_FLAGS;
        const HUMANOID: u32 = 69;
        const BEAST: u32 = 70;

        let make_names = || {
            let mut names = NameCache::default();
            for (entry, creature_type) in [(HUMANOID, 7), (BEAST, 1)] {
                names.insert_creature(
                    entry,
                    Some(CreatureRecord {
                        cursor_name: None,
                        name: String::new(),
                        subname: None,
                        creature_type,
                        pet_family: 0,
                        rank: 0,
                        type_flags: 0,
                        civilian: false,
                        racial_leader: false,
                        display_id: 0,
                        ..Default::default()
                    }),
                );
            }
            names
        };
        fn plain() -> SpellDisplay {
            SpellDisplay {
                targets: 0x2,
                ..Default::default()
            }
        }
        fn hibernate() -> SpellDisplay {
            SpellDisplay {
                target_creature_type: 0x3,
                ..plain()
            }
        }
        fn excluding() -> SpellDisplay {
            SpellDisplay {
                attributes_ex: 0x0008_0000,
                ..plain()
            }
        }
        fn skinning() -> SpellDisplay {
            SpellDisplay {
                targets: 0x402,
                ..Default::default()
            }
        }
        fn raise() -> SpellDisplay {
            SpellDisplay {
                attributes_ex2: 1,
                ..plain()
            }
        }
        fn any_immune() -> SpellDisplay {
            SpellDisplay {
                attributes_ex3: 0x1000_0000,
                ..plain()
            }
        }
        fn past_0x10000() -> SpellDisplay {
            SpellDisplay {
                attributes_ex6: 0x0100_0000,
                ..plain()
            }
        }
        fn resurrect() -> SpellDisplay {
            SpellDisplay {
                targets: 0x8000,
                ..Default::default()
            }
        }
        fn enemy_corpse() -> SpellDisplay {
            SpellDisplay {
                targets: 0x200,
                ..Default::default()
            }
        }
        const TYPE: u16 = benilla_protocol::field::FIELD_OBJECT_TYPE;
        // (label, spell, the caster is the candidate, the candidate's fields, binds)
        #[allow(clippy::type_complexity)]
        let cases: Vec<(&str, fn() -> SpellDisplay, bool, Vec<(u16, u32)>, bool)> = vec![
            ("a live unit", plain, false, vec![(HEALTH, 100)], true),
            ("a dead unit", plain, false, vec![(HEALTH, 0)], false),
            ("no health streamed", plain, false, vec![], false),
            (
                "a dead unit, AttributesEx2 & 1",
                raise,
                false,
                vec![(HEALTH, 0)],
                true,
            ),
            (
                "a dead unit, the dynamic dead flag",
                plain,
                false,
                vec![(HEALTH, 0), (DYNAMIC_FLAGS, 0x20)],
                true,
            ),
            (
                "UNIT_FIELD_FLAGS & 0x10000",
                plain,
                false,
                vec![(HEALTH, 100), (FLAGS, 0x1_0000)],
                false,
            ),
            (
                "a Humanoid under Hibernate's mask",
                hibernate,
                false,
                vec![(HEALTH, 100), (ENTRY, HUMANOID)],
                false,
            ),
            (
                "a Beast under Hibernate's mask",
                hibernate,
                false,
                vec![(HEALTH, 100), (ENTRY, BEAST)],
                true,
            ),
            (
                "the caster, AttributesEx & 0x80000",
                excluding,
                true,
                vec![(HEALTH, 100)],
                false,
            ),
            (
                "another unit, AttributesEx & 0x80000",
                excluding,
                false,
                vec![(HEALTH, 100)],
                true,
            ),
            (
                "a living unit under the 0x400 word",
                skinning,
                false,
                vec![(HEALTH, 100)],
                false,
            ),
            (
                "a dead unit under the 0x400 word",
                skinning,
                false,
                vec![(HEALTH, 0)],
                true,
            ),
            (
                "UNIT_FIELD_FLAGS & 0x100",
                plain,
                false,
                vec![(HEALTH, 100), (FLAGS, 0x100)],
                false,
            ),
            (
                "UNIT_FIELD_FLAGS & 0x100, AttributesEx3 & 0x10000000",
                any_immune,
                false,
                vec![(HEALTH, 100), (FLAGS, 0x100)],
                true,
            ),
            (
                "UNIT_FIELD_FLAGS & 0x10000, AttributesEx6 & 0x1000000",
                past_0x10000,
                false,
                vec![(HEALTH, 100), (FLAGS, 0x1_0000)],
                true,
            ),
            (
                "a dead creature under the ally corpse word",
                resurrect,
                false,
                vec![(TYPE, 0x9), (HEALTH, 0)],
                false,
            ),
            (
                "a dead creature under the enemy corpse word",
                enemy_corpse,
                false,
                vec![(TYPE, 0x9), (HEALTH, 0)],
                false,
            ),
            (
                "a dead unassistable player under the enemy corpse word",
                enemy_corpse,
                false,
                vec![(TYPE, 0x19), (HEALTH, 0)],
                true,
            ),
        ];

        for (label, make_def, on_self, fields, binds) in cases {
            let (mut world, rx, ally) = unit_world(10.0);
            let me = world
                .query_filtered::<Entity, With<SelfPlayer>>()
                .single(&world)
                .expect("the player");
            let (entity, guid, token) = if on_self {
                (me, ME, "player")
            } else {
                (ally, ALLY, "target")
            };
            let store = ObjectStore(ObjectFields::from_pairs(&fields));
            world.entity_mut(entity).insert(store.clone());
            let word = cast_target_mask(&make_def());
            let mut spells = world.resource_mut::<crate::windows::action::Spells>();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(HashMap::from([(
                SPELL,
                SpellDisplay {
                    range_index: 5,
                    ..make_def()
                },
            )]));
            world.insert_resource(make_names());
            arm(&mut world, SPELL, word);

            // The hover verdict.
            publish_guids(&mut world);
            let hover = crate::ui_host::script::live::with_live_world(&mut world, |s| {
                s.eval::<bool>(&format!("return SpellCanTargetUnit({token:?}) == 1"))
            })
            .expect("a VM")
            .expect("a boolean");
            assert_eq!(hover, binds, "{label}: the hover verdict");

            // The click, through `SpellTargetUnit`.
            spell_target_unit(&mut world, token);
            let clicked = matches!(
                rx.try_recv(),
                Ok(ClientCommand::CastSpell {
                    spell_id: SPELL,
                    target: Some(sent),
                    ..
                }) if sent == guid
            );
            assert_eq!(clicked, binds, "{label}: the cursor's click");
            assert_eq!(
                world.resource::<SpellTargeting>().active(),
                !binds,
                "{label}: a bind ends the cursor, a refusal leaves it up"
            );

            // The press, from the same fields, the player a live unit of his own.
            let (def, names) = (make_def(), make_names());
            let own = ObjectStore(ObjectFields::from_pairs(&[(HEALTH, 100)]));
            let pressed = resolve_cast_target(
                Some(&def),
                &CastCandidates {
                    selection: Some(guid),
                    caster: Some(ME),
                    main_hand_item: None,
                },
                false,
                &TargetRelations {
                    target_store: Some(&store),
                    target_owner_store: None,
                    self_store: Some(if on_self { &store } else { &own }),
                    factions: None,
                    reputations: &benilla_session::net::Reputations::default(),
                    types: crate::units::creature_type::CreatureTypeSources {
                        names: Some(&names),
                        forms: None,
                    },
                    group: Default::default(),
                },
            );
            assert_eq!(
                pressed == CastWireTarget::Unit(guid),
                binds,
                "{label}: the press ({pressed:?})"
            );
        }
    }

    /// The party word (target 35) and the raid word (target 57) over the same three surfaces: the
    /// press through [`crate::spell::cast_target::CastTargeting`], the click through
    /// `SpellTargetUnit` and the hover verdict through `SpellCanTargetUnit`, each fed the group
    /// as `GroupState` holds it and the frame publishes it. A party member, and a pet that
    /// answers to one, take both words; a raid member outside the party only the raid word; a
    /// friendly player in no group, a friendly creature and a member we cannot assist neither;
    /// the caster both.
    #[test]
    fn the_press_the_click_and_the_hover_bind_the_same_group_members() {
        use crate::spell::cast_target::{
            cast_target_mask, resolve_cast_target, CastCandidates, CastTargeting, CastWireTarget,
        };
        use crate::spell::group_relation::{fixture as gf, publish_group_roster, GroupRoster};
        use crate::spell::targeting::corpse_fixture as fx;
        use benilla_formats::SpellDisplay;
        use benilla_protocol::messages::GroupMemberEntry;
        use bevy::ecs::system::RunSystemOnce;

        const SPELL: u32 = 3001;
        /// The guid a pet answers to.
        const OWNER: u64 = 0x20;
        #[derive(Clone, Copy)]
        enum Standing {
            None,
            /// In our subgroup, so in a party slot.
            Party,
            /// In the raid roster and another subgroup.
            Raid,
        }
        use Standing::{None as Nowhere, Party, Raid};

        // (label, the candidate, its owner, who stands in the group and where, the caster is
        // the candidate, binds under the party word, under the raid word)
        #[allow(clippy::type_complexity)]
        let cases: Vec<(
            &str,
            ObjectStore,
            Option<ObjectStore>,
            (u64, Standing),
            bool,
            bool,
            bool,
        )> = vec![
            (
                "a party member",
                gf::player(1),
                None,
                (ALLY, Party),
                false,
                true,
                true,
            ),
            (
                "a raid member",
                gf::player(1),
                None,
                (ALLY, Raid),
                false,
                false,
                true,
            ),
            (
                "a player in no group",
                gf::player(1),
                None,
                (ALLY, Nowhere),
                false,
                false,
                false,
            ),
            (
                "a party member's pet",
                gf::pet_of(OWNER, 1, false),
                Some(gf::player(1)),
                (OWNER, Party),
                false,
                true,
                true,
            ),
            (
                "a raid member's pet",
                gf::pet_of(OWNER, 1, true),
                Some(gf::player(1)),
                (OWNER, Raid),
                false,
                false,
                true,
            ),
            (
                "a friendly creature",
                gf::npc(1, gf::PVP),
                None,
                (ALLY, Nowhere),
                false,
                false,
                false,
            ),
            (
                "a party member of the other faction",
                gf::player(2),
                None,
                (ALLY, Party),
                false,
                false,
                false,
            ),
            (
                "the caster",
                gf::player(1),
                None,
                (ME, Nowhere),
                true,
                true,
                true,
            ),
        ];

        for (label, store, owner, (grouped, standing), on_self, party, raid) in cases {
            for (word_label, implicit, binds) in [("party", 35, party), ("raid", 57, raid)] {
                let label = format!("{label}, the {word_label} word");
                let (mut world, rx, ally) = unit_world(10.0);
                let me = world
                    .query_filtered::<Entity, With<SelfPlayer>>()
                    .single(&world)
                    .expect("the player");
                world.entity_mut(me).insert(gf::player(1));
                let (entity, guid, token) = if on_self {
                    (me, ME, "player")
                } else {
                    (ally, ALLY, "target")
                };
                if !on_self {
                    world.entity_mut(ally).insert(store.clone());
                }
                if let Some(owner) = &owner {
                    let owner = world
                        .spawn((Guid(OWNER), GlobalTransform::default(), owner.clone()))
                        .id();
                    world
                        .resource_mut::<benilla_session::net::GuidIndex>()
                        .0
                        .insert(OWNER, owner);
                }
                world.insert_resource(fx::factions());
                world.insert_resource(benilla_session::net::SelfGuid(Some(ME)));
                world.init_resource::<crate::spell::AutoSelfCast>();
                world.init_resource::<GroupRoster>();
                let member = |flags| GroupMemberEntry {
                    name: String::new(),
                    guid: grouped,
                    status: 0,
                    flags,
                    roles: 0,
                };
                {
                    let mut group = world.resource_mut::<crate::windows::party::GroupState>();
                    match standing {
                        Nowhere => {}
                        Party => group.members = vec![member(0)],
                        Raid => {
                            group.group_type = crate::windows::party::GROUPTYPE_RAID;
                            group.members = vec![member(1)];
                        }
                    }
                    group.reseat_party();
                }
                world
                    .run_system_once(publish_group_roster)
                    .expect("the roster publishes");
                world.resource_mut::<crate::target::Selection>().target = Some(entity);
                world.resource_mut::<crate::target::Selection>().guid = Some(guid);

                let def = || SpellDisplay {
                    range_index: 5,
                    implicit_target_a1: implicit,
                    ..Default::default()
                };
                let word = cast_target_mask(&def());
                world
                    .resource_mut::<crate::windows::action::Spells>()
                    .catalog =
                    benilla_formats::SpellCatalog::from_displays(HashMap::from([(SPELL, def())]));
                arm(&mut world, SPELL, word);

                // The hover verdict.
                publish_guids(&mut world);
                let hover = crate::ui_host::script::live::with_live_world(&mut world, |s| {
                    s.eval::<bool>(&format!("return SpellCanTargetUnit({token:?}) == 1"))
                })
                .expect("a VM")
                .expect("a boolean");
                assert_eq!(hover, binds, "{label}: the hover verdict");

                // The click, through `SpellTargetUnit`.
                spell_target_unit(&mut world, token);
                let clicked = matches!(
                    rx.try_recv(),
                    Ok(ClientCommand::CastSpell {
                        spell_id: SPELL,
                        target: Some(sent),
                        ..
                    }) if sent == guid
                );
                assert_eq!(clicked, binds, "{label}: the cursor's click");

                // The press, through the context the action bar builds.
                let def = def();
                let pressed = world
                    .run_system_once(move |targeting: CastTargeting| {
                        resolve_cast_target(
                            Some(&def),
                            &CastCandidates {
                                selection: Some(guid),
                                caster: Some(ME),
                                main_hand_item: None,
                            },
                            false,
                            &targeting.context().rel,
                        )
                    })
                    .expect("the press runs");
                assert_eq!(
                    pressed == CastWireTarget::Unit(guid),
                    binds,
                    "{label}: the press ({pressed:?})"
                );
            }
        }
    }

    /// `SpellCanTargetUnit` asks the reference's unit leg per token: nil out of range, inside the
    /// minimum included, and nil for ourselves under a spell that excludes its caster.
    #[test]
    fn spell_can_target_unit_is_nil_out_of_range() {
        let can = |distance: f32, spell: u32, token: &str| {
            let (mut world, _rx, _) = unit_world(distance);
            arm(&mut world, spell, 0x0002);
            publish_guids(&mut world);
            crate::ui_host::script::live::with_live_world(&mut world, |s| {
                s.eval::<bool>(&format!("return SpellCanTargetUnit({token:?}) == 1"))
            })
            .expect("a VM")
            .expect("a boolean")
        };
        assert!(can(10.0, HEAL, "target"), "in range");
        assert!(!can(40.0, HEAL, "target"), "out of range answers nil");
        assert!(can(40.0, HEAL, "player"), "ourselves at distance 0");
        assert!(
            !can(10.0, NOT_SELF, "player"),
            "never ourselves under AttributesEx 0x80000"
        );
        assert!(can(10.0, NOT_SELF, "target"));
        assert!(can(20.0, BANDED, "target"), "inside the band");
        assert!(
            !can(5.0, BANDED, "target"),
            "inside the minimum answers nil"
        );
    }

    /// The pick takes us only while targeting, for a word in `0x850e` whose spell lacks
    /// `AttributesEx & 0x80000`; [`PicksSelf`] carries it to the picker.
    #[test]
    fn the_pick_takes_us_only_for_a_friendly_word_that_admits_the_caster() {
        let (mut world, _rx, _) = unit_world(10.0);
        let picks = |world: &mut World| {
            world
                .run_system_cached(publish_picks_self)
                .expect("the flag publishes");
            world.resource::<PicksSelf>().0
        };
        world.init_resource::<PicksSelf>();
        assert!(!picks(&mut world), "never outside targeting");
        for word in [0x0002, 0x0004, 0x0008, 0x0100, 0x0400, 0x8000, 0x0102] {
            arm(&mut world, HEAL, word);
            assert!(picks(&mut world), "{word:#06x} takes us");
        }
        for word in [0x0080, 0x0200, 0x0040, 0x0010, 0x4800] {
            arm(&mut world, HEAL, word);
            assert!(!picks(&mut world), "{word:#06x} never takes us");
        }
        arm(&mut world, NOT_SELF, 0x0100);
        assert!(!picks(&mut world), "a spell that excludes its caster");
        world.resource_mut::<SpellTargeting>().clear();
        assert!(!picks(&mut world), "and off again when the cursor ends");
    }

    /// A terrain click while a poison is armed must not ship a DEST block for an item spell.
    #[test]
    fn each_click_seam_only_sees_a_word_it_can_bind() {
        let commit = super::super::cast_send::CastCommit::Spell;
        let mut t = SpellTargeting::default();
        assert_eq!(
            t.pending_for(TargetingWants::Location),
            None,
            "idle binds nothing"
        );
        assert!(!t.wants(TargetingWants::Item), "idle wants nothing");

        // Blizzard, the bare DEST word.
        t.enter(2120, commit, 0x0040);
        assert!(t.active());
        assert_eq!(
            t.pending_for(TargetingWants::Location),
            Some((2120, commit))
        );
        for seam in [TargetingWants::Item, TargetingWants::GameObject] {
            assert_eq!(
                t.pending_for(seam),
                None,
                "{seam:?} cannot commit a Blizzard"
            );
        }

        // Instant Poison, the bare ITEM word.
        t.enter(8679, commit, 0x0010);
        assert_eq!(t.pending_for(TargetingWants::Item), Some((8679, commit)));
        for seam in [TargetingWants::Location, TargetingWants::GameObject] {
            assert_eq!(t.pending_for(seam), None, "{seam:?} cannot commit a poison");
        }
        // The action bar's re-press toggle reads the spell whatever the seam.
        assert_eq!(t.spell(), Some(8679));

        t.clear();
        assert!(!t.active());
    }

    /// A lock word (`LOCKED` plus arm 23's `GAMEOBJECT`) is in both `0x4010` and `0x4800`, so
    /// whichever click lands first binds.
    #[test]
    fn a_lock_word_answers_both_the_bag_and_the_world_seam() {
        let commit = super::super::cast_send::CastCommit::Spell;
        let mut t = SpellTargeting::default();
        // Opening (3365): `Targets 0x4000` + implicit arm 23 ⇒ `0x4800`.
        t.enter(3365, commit, 0x4800);
        assert_eq!(t.pending_for(TargetingWants::Item), Some((3365, commit)));
        assert_eq!(
            t.pending_for(TargetingWants::GameObject),
            Some((3365, commit))
        );
        assert!(t.wants(TargetingWants::Item));
        assert!(t.wants(TargetingWants::GameObject));
        assert_eq!(
            t.pending_for(TargetingWants::Location),
            None,
            "a lock word still has no terrain leg"
        );

        // A bare GAMEOBJECT word (arm 23 over a `Targets`-less row) is the world seam's alone.
        t.enter(3365, commit, 0x0800);
        assert!(t.wants(TargetingWants::GameObject));
        assert!(!t.wants(TargetingWants::Item));
    }

    /// The right press stops the cursor and signals inside its step, before any later system.
    #[test]
    fn the_right_press_signals_the_stop_inside_its_step() {
        let mut rig = crate::ui_host::script_calls::raise_step_tests::RaiseRig::new(
            &["CURRENT_SPELL_CAST_CHANGED"],
            "SpellIsTargeting()",
        );
        rig.world().resource_mut::<SpellTargeting>().enter(
            HEAL,
            super::super::cast_send::CastCommit::Spell,
            0x2,
        );
        let heard = rig.frame(cancel_targeting_on_right_press);
        assert!(!heard.is_empty(), "the stop signals");
        assert!(heard.iter().all(|l| l.ends_with(" 1")), "{heard:?}");
        assert!(!rig.world().resource::<SpellTargeting>().active());
    }

    /// A refused glyph place at the cursor's record reaches `0x808200` with the cursor still set: the ranged mode stays (`0x808363` -> `0x80838c` -> `0x8083eb`) and the end clears the cursor (`0x7fee74`-`0x7fee85`).
    #[test]
    fn a_refused_glyph_place_keeps_the_ranged_mode_and_ends_the_cursor() {
        use benilla_ui::script::GlyphPlacement;
        const SHOOT: u32 = 5019;
        let (mut world, rx, _) = unit_world(10.0);
        let me = world
            .query_filtered::<Entity, With<SelfPlayer>>()
            .single(&world)
            .expect("the player");
        world.entity_mut(me).insert((
            crate::units::creature_anim::AutoRepeatArmed,
            crate::units::creature_anim::NockedAmmo { display_id: 1 },
            crate::units::creature_anim::NockLatch,
        ));
        world.resource_mut::<crate::spell::AutoRepeatActive>().0 = Some(SHOOT);
        arm(&mut world, HEAL, 0x0800);
        world
            .run_system_cached(|mut cursor: ScriptCursor| {
                cursor.place_glyph(0, GlyphPlacement::Fail(0x61));
            })
            .expect("the cursor applier runs");
        assert_eq!(
            errors(&mut world),
            vec![crate::windows::action::CastFail::local(
                HEAL,
                crate::spell::validator::ERR_OUT_OF_RANGE
            )]
        );
        assert!(
            world
                .get::<crate::units::creature_anim::AutoRepeatArmed>(me)
                .is_some(),
            "the ranged mode stays"
        );
        assert!(
            !world.resource::<SpellTargeting>().active(),
            "the end clears the cursor"
        );
        assert!(rx.try_recv().is_err(), "no send");
    }
}
