//! The world pick's unit, player and GameObject filter while a word stands. The pick flags come
//! from the word alone (the flag builder's targeting arm), and each unit and player the trace
//! finds meets them in the candidate filter, where the pick's unit and player arms send it. A unit
//! the spell cannot take is no candidate, so the cursor and the click reach the one behind it, and
//! a word that takes no GameObject puts none in the pick at all.
//!
//! - [`PickFlags`]: the unit-shaped bits of the flags and the GameObject bit, [`PickFlags::of`],
//!   the legs of the reference's candidate filter the unit bits switch on, [`PickFlags::admits`],
//!   and the whole GameObject pick the other one gates, [`PickFlags::takes_objects`].
//! - [`UnitPick`]: the flags as the frame began, [`publish_unit_pick`], beside
//!   [`super::PicksSelf`] (flag `0x20`) and [`super::CorpsePick`] (flag `0x40`), which own the
//!   other two bits the flags carry for these arms.
//! - [`PickChecks`]: what the hover reads per candidate, the relation checks the bind runs
//!   ([`crate::spell::cast_target::TargetRelations`]), the party leg among them.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::SpellTargeting;
use crate::spell::bind_gates::unit_alive;
use crate::spell::cast_target::{owner_store, takes_immune_unit, TargetRelations};
use crate::spell::group_relation::{GroupInputs, GroupRoster};
use crate::target::Factions;
use benilla_session::net::{Guid, GuidIndex, ObjectStore, Reputations, SelfGuid, SelfPlayer};

/// Flags `0x8` and `0x10`, which the pick's unit and player arms test and the flag builder sets
/// together (`or esi,0x18`) for a word with unit bits.
const UNITS: u32 = 0x18;
/// Flag `0x4`, which the pick's GameObject arm tests (`0x4f7530`).
const OBJECTS: u32 = 0x4;
/// The relation flags, the party test, the assist check and the attack check, of which the
/// candidate filter needs one.
const PARTY: u32 = 0x1_0000;
const ASSIST: u32 = 0x2_0000;
const ATTACK: u32 = 0x4_0000;
const RELATIONS: u32 = PARTY | ASSIST | ATTACK;
/// The liveness flags: the word takes a living candidate, or a dead one.
const ALIVE: u32 = 0x10_0000;
const DEAD: u32 = 0x20_0000;
const LIVENESS: u32 = ALIVE | DEAD;

/// `UNIT_FLAG_IMMUNE_TO_PLAYER` (vmangos `UnitDefines.h:553`): the `[desc+0xa0]` bit 8 that the
/// reference refuses while targeting.
const UNIT_FLAG_IMMUNE_TO_PLAYER: u32 = 0x100;
/// `AttributesEx6` bit 24 (`0x801b10`): a targeting spell carrying it bypasses object highlight
/// tests at `0x4f96dd`.
const ATTR_EX6_ALLOWS_TERRAIN: u32 = 0x0100_0000;
/// `SPELL_EFFECT_OPEN_LOCK` (`0x70f0a0`).
const SPELL_EFFECT_OPEN_LOCK: u32 = 33;

/// The unit-shaped bits of the pick flags the reference builds from the standing word, and the
/// GameObject bit. The terrain (`0x3`), self (`0x20`) and corpse (`0x40`) bits belong to their own
/// arms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PickFlags(u32);

impl PickFlags {
    /// The reference's targeting arm over the word (`0x4f7650`):
    ///
    /// - GameObjects (`0x4`) for a word in `0x4800` (`0x7fd730`);
    /// - units and players (`0x18`) for a word in `0x878e`, and inside that arm the relation flags
    ///   for a word in `0x40c` (party), `0x500` (assist) and `0x480` (enemy), then the liveness
    ///   flag: dead for a word in `0x8600` (with the corpse flag, `0x200040`), else alive
    ///   (`0x100000`);
    /// - after it, the ally corpse bit `0x8000` adds the assist flag and the enemy corpse bit
    ///   `0x200` the attack flag (`0x20040`, `0x40040`).
    pub(crate) fn of(word: u32) -> Self {
        let mut flags = 0;
        if word & 0x4800 != 0 {
            flags |= OBJECTS;
        }
        if word & 0x878e != 0 {
            flags |= UNITS;
            if word & 0x040c != 0 {
                flags |= PARTY;
            }
            if word & 0x0500 != 0 {
                flags |= ASSIST;
            }
            if word & 0x0480 != 0 {
                flags |= ATTACK;
            }
            flags |= if word & 0x8600 != 0 { DEAD } else { ALIVE };
        }
        if word & 0x8000 != 0 {
            flags |= ASSIST;
        }
        if word & 0x0200 != 0 {
            flags |= ATTACK;
        }
        Self(flags)
    }

    /// Whether GameObjects are candidates of the pick under this word.
    pub(crate) fn takes_objects(self) -> bool {
        self.0 & OBJECTS != 0
    }

    /// Whether a unit or player is a candidate of the pick: the pick's arms need the unit flags,
    /// then the candidate filter's three legs:
    ///
    /// - With a relation flag set, one of the set relations must hold. The party leg is
    ///   `in_party`, run only when asked.
    /// - With a liveness flag set, a living candidate needs `0x100000` and a dead one `0x200000`.
    ///   Alive is the signed `UNIT_FIELD_HEALTH` above 0 (`setg`), the bind's own test
    ///   ([`unit_alive`]), and a candidate with no descriptor reads dead.
    /// - While targeting, `UNIT_FIELD_FLAGS & 0x100` refuses, unless the spell `takes_immune` units
    ///   (`0x4f74af`-`0x4f74f9`).
    ///
    /// The self exclusions that come first are the caller's.
    pub(crate) fn admits(
        self,
        is_self: bool,
        rel: &TargetRelations,
        takes_immune: bool,
        in_party: impl FnOnce() -> bool,
    ) -> bool {
        let flags = self.0;
        if flags & UNITS == 0 {
            return false;
        }
        let related = flags & RELATIONS == 0
            || flags & PARTY != 0 && in_party()
            || flags & ASSIST != 0 && rel.assistable(is_self)
            || flags & ATTACK != 0 && rel.attackable(is_self);
        if !related {
            return false;
        }
        if flags & LIVENESS != 0 {
            let alive = rel.target_store.is_some_and(|s| unit_alive(&s.0));
            let needed = if alive { ALIVE } else { DEAD };
            if flags & needed == 0 {
                return false;
            }
        }
        takes_immune
            || rel
                .target_store
                .is_none_or(|s| s.0.unit_flags() & UNIT_FLAG_IMMUNE_TO_PLAYER == 0)
    }
}

/// The pick's flags as the frame began, for its units, players and GameObjects, which
/// [`crate::target`]'s hover reads: `None` outside targeting, where they carry `0x5c`, so every
/// GameObject is a candidate and the filter's three legs never run. The press
/// latches the hover's pick, so both read this.
#[derive(Resource, Default)]
pub(crate) struct UnitPick {
    pub(crate) flags: Option<PickFlags>,
    /// The standing targeting spell id (`[0xd3f4e4]+0x20`), for `0x7fff20` / `0x70f010`.
    pub(crate) spell_id: Option<u32>,
    /// The cast item's guid (`[0xd3f4e4]+0x08`) for an item-raised targeting cursor.
    pub(crate) cast_item: Option<u64>,
    /// Whether the standing targeting spell carries `AttributesEx6 & 0x1000000` (`0x801b10`),
    /// bypassing the object highlight test at `0x4f96dd`.
    pub(crate) allows_terrain: bool,
    /// Whether the standing targeting spell takes a unit immune to players (`0x4f74e3`, `0x4f74ef`).
    pub(crate) takes_immune: bool,
}

/// Publish [`UnitPick`] before the input pass, beside [`super::PicksSelf`].
pub(crate) fn publish_unit_pick(
    targeting: Res<SpellTargeting>,
    spells: Option<Res<crate::windows::action::Spells>>,
    mut pick: ResMut<UnitPick>,
) {
    let flags = targeting
        .0
        .as_ref()
        .map(|targeting| PickFlags::of(targeting.word));
    let (spell_id, cast_item) = targeting
        .active_spell()
        .map_or((None, None), |(id, item)| (Some(id), item));
    let def = spell_id.and_then(|id| spells.as_deref()?.catalog.get(id));
    let allows_terrain = def.is_some_and(|def| def.attributes_ex6 & ATTR_EX6_ALLOWS_TERRAIN != 0);
    let takes_immune = def.is_some_and(takes_immune_unit);
    if pick.flags != flags
        || pick.spell_id != spell_id
        || pick.cast_item != cast_item
        || pick.allows_terrain != allows_terrain
        || pick.takes_immune != takes_immune
    {
        pick.flags = flags;
        pick.spell_id = spell_id;
        pick.cast_item = cast_item;
        pick.allows_terrain = allows_terrain;
        pick.takes_immune = takes_immune;
    }
}

/// The per-object lock check (`0x70f010` -> `0x70ef90`): whether `spell` (with optional key item
/// `cast_item_entry`) has an `OPEN_LOCK` effect matching one of `slots` whose action applies to
/// the object's current `(go_state, flag_locked)`.
pub(crate) fn object_matches_open_lock(
    spell: &benilla_formats::SpellDisplay,
    cast_item_entry: Option<u32>,
    slots: &[benilla_formats::LockSlot; benilla_formats::MAX_LOCK_SLOTS],
    go_state: u32,
    flag_locked: bool,
) -> bool {
    for i in 0..3 {
        if spell.effects[i] != SPELL_EFFECT_OPEN_LOCK {
            continue;
        }
        for slot in slots {
            let matched = match slot.key_type {
                benilla_formats::LOCK_KEY_ITEM => cast_item_entry == Some(slot.index),
                benilla_formats::LOCK_KEY_SKILL => spell.effect_misc_value[i] as u32 == slot.index,
                benilla_formats::LOCK_KEY_SPELL => spell.id == slot.index,
                _ => false,
            };
            if matched && slot.available(go_state, flag_locked) {
                return true;
            }
        }
    }
    false
}

/// What the hover asks while a word stands: of a unit or player candidate the bind's relation
/// checks over the same inputs and the party leg, and of the GameObjects whether the word takes
/// any.
#[derive(SystemParam)]
pub(crate) struct PickChecks<'w, 's> {
    pick: Res<'w, UnitPick>,
    stores: Query<'w, 's, &'static ObjectStore>,
    index: Option<Res<'w, GuidIndex>>,
    self_q: Query<'w, 's, (Entity, Option<&'static ObjectStore>), With<SelfPlayer>>,
    factions: Option<Res<'w, Factions>>,
    reputations: Res<'w, Reputations>,
    self_guid: Res<'w, SelfGuid>,
    guids: Query<'w, 's, &'static Guid>,
    /// The party slots and raid roster as the frame began; a harness without them has no group.
    roster: Option<Res<'w, GroupRoster>>,
}

impl PickChecks<'_, '_> {
    /// Whether a spell awaits its click (`0x4f81b3`), so the pick runs under its word.
    pub(crate) fn targeting(&self) -> bool {
        self.pick.flags.is_some()
    }

    /// Whether the standing targeting spell bypasses the object highlight test (`0x801b10`).
    pub(crate) fn allows_terrain(&self) -> bool {
        self.pick.allows_terrain
    }

    /// Whether GameObjects are candidates of the pick: always outside targeting, whose flags carry
    /// `0x4`, otherwise under a word in `0x4800` only (`0x7fd730`), so a unit word reaches the
    /// unit behind a chest.
    pub(crate) fn admits_objects(&self) -> bool {
        self.pick.flags.is_none_or(PickFlags::takes_objects)
    }

    /// The per-object test under a targeting word (`0x7fff20` -> `0x70f010` -> `0x70ef90`):
    /// outside targeting always passes; while targeting, checks that the standing spell's
    /// `OPEN_LOCK` effect matches a valid slot of the GameObject's lock. When either catalog is
    /// absent (minimal test harness), falls back to [`Self::admits_objects`].
    pub(crate) fn admits_object(
        &self,
        lock_id: Option<u32>,
        go_state: u32,
        flag_locked: bool,
        locks: Option<&crate::game_world::go_templates::Locks>,
        spells: Option<&crate::windows::action::Spells>,
    ) -> bool {
        let Some(flags) = self.pick.flags else {
            return true;
        };
        if !flags.takes_objects() {
            return false;
        }
        let (Some(locks), Some(spells)) = (locks, spells) else {
            return true;
        };
        let Some(slots) = lock_id
            .filter(|&id| id != 0)
            .and_then(|id| locks.0.slots(id))
        else {
            return false;
        };
        let Some(def) = self.pick.spell_id.and_then(|id| spells.catalog.get(id)) else {
            return false;
        };
        let cast_item_entry = self
            .pick
            .cast_item
            .and_then(|guid| self.index.as_deref()?.0.get(&guid).copied())
            .and_then(|entity| self.stores.get(entity).ok()?.0.object_entry());
        object_matches_open_lock(def, cast_item_entry, slots, go_state, flag_locked)
    }

    /// Whether this unit or player is a candidate of the pick: always outside targeting,
    /// otherwise [`PickFlags::admits`]. `store` is its descriptor, if streamed.
    pub(crate) fn admits_unit(&self, entity: Entity, store: Option<&ObjectStore>) -> bool {
        let Some(flags) = self.pick.flags else {
            return true;
        };
        let is_self = self
            .self_q
            .iter()
            .next()
            .is_some_and(|(me, _)| me == entity);
        let self_store = self.self_q.iter().next().and_then(|(_, store)| store);
        let rel = TargetRelations {
            target_store: store,
            // The assist check's PvP owner chase: charmer, else creator.
            target_owner_store: owner_store(store, self.index.as_deref(), &self.stores),
            self_store,
            factions: self.factions.as_deref(),
            reputations: &self.reputations,
            // The pick reads no creature type.
            types: Default::default(),
            group: GroupInputs {
                self_guid: self.self_guid.0,
                target_guid: self.guids.get(entity).ok().map(|guid| guid.0),
                self_owner_store: owner_store(self_store, self.index.as_deref(), &self.stores),
                roster: self.roster.as_deref(),
            },
        };
        flags.admits(is_self, &rel, self.pick.takes_immune, || {
            rel.in_party(is_self)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spell::group_relation::publish_group_roster;
    use crate::spell::targeting::corpse_fixture as fx;
    use benilla_protocol::messages::GroupMemberEntry;
    use benilla_protocol::ObjectFields;
    use benilla_session::net::{GuidIndex, Reputations};
    use bevy::ecs::system::RunSystemOnce;

    /// Absolute descriptor indices: `OBJECT_FIELD_TYPE`, `UNIT_FIELD_HEALTH`,
    /// `UNIT_FIELD_FLAGS`, `UNIT_FIELD_CHARMEDBY` and `UNIT_FIELD_CREATEDBY`.
    const TYPE: u16 = benilla_protocol::field::FIELD_OBJECT_TYPE;
    const HEALTH: u16 = benilla_protocol::field::FIELD_UNIT_HEALTH;
    const FLAGS: u16 = benilla_protocol::field::FIELD_UNIT_FLAGS;
    const CHARMED_BY: u16 = benilla_protocol::field::FIELD_UNIT_CHARMEDBY;
    const CREATED_BY: u16 = benilla_protocol::field::FIELD_UNIT_CREATEDBY;
    /// `UNIT_FIELD_FACTIONTEMPLATE`, on [`fx::factions`]' rows 1 (Human) and 2 (Orc).
    const TEMPLATE: u16 = benilla_protocol::field::FIELD_UNIT_FACTIONTEMPLATE;
    const PLAYER_TYPE: u32 = 0x19;

    // The words: `TARGET_FLAG_*`.
    const UNIT: u32 = 0x0002;
    const RAID: u32 = 0x0004;
    const PARTY_WORD: u32 = 0x0008;
    const ENEMY: u32 = 0x0080;
    const ASSIST_WORD: u32 = 0x0100;
    const CORPSE_ENEMY: u32 = 0x0200;
    const DEAD_ONLY: u32 = 0x0400;
    const CORPSE_ALLY: u32 = 0x8000;

    fn unit(pairs: &[(u16, u32)]) -> ObjectStore {
        let mut pairs = pairs.to_vec();
        if !pairs.iter().any(|&(index, _)| index == HEALTH) {
            pairs.push((HEALTH, 100));
        }
        ObjectStore(ObjectFields::from_pairs(&pairs))
    }

    /// A player of the caster's faction, which the assist check passes on its player-controlled
    /// arm.
    fn friend(health: u32) -> ObjectStore {
        friend_with(health, 0)
    }

    fn friend_with(health: u32, flags: u32) -> ObjectStore {
        unit(&[(TEMPLATE, 1), (FLAGS, 0x8 | flags), (HEALTH, health)])
    }

    /// An Orc creature: hostile to the human caster and not player-controlled.
    fn foe(health: u32) -> ObjectStore {
        foe_with(health, 0)
    }

    fn foe_with(health: u32, flags: u32) -> ObjectStore {
        unit(&[(TEMPLATE, 2), (FLAGS, flags), (HEALTH, health)])
    }

    fn admits(word: u32, candidate: &ObjectStore) -> bool {
        admits_as(word, false, candidate, || false)
    }

    fn admits_as(
        word: u32,
        is_self: bool,
        candidate: &ObjectStore,
        in_party: impl FnOnce() -> bool,
    ) -> bool {
        let factions = fx::factions();
        let me = fx::caster(1.5);
        let rel = TargetRelations {
            target_store: Some(candidate),
            target_owner_store: None,
            self_store: Some(&me),
            factions: Some(&factions),
            reputations: &Reputations::default(),
            types: Default::default(),
            group: Default::default(),
        };
        PickFlags::of(word).admits(is_self, &rel, false, in_party)
    }

    /// The reference's targeting arm, bit by bit: which unit-shaped flags each word sets.
    #[test]
    fn the_word_builds_the_flags_as_the_chooser_does() {
        let flags = |word| PickFlags::of(word).0;
        assert_eq!(flags(0), 0, "no word, no unit flag");
        for word in [0x0010, 0x0020, 0x0040] {
            assert_eq!(
                flags(word),
                0,
                "{word:#06x} has no unit bit: no unit is picked"
            );
        }
        for word in [0x4000, 0x0800, 0x4800] {
            assert_eq!(
                flags(word),
                OBJECTS,
                "{word:#06x} takes GameObjects and no unit"
            );
        }
        assert_eq!(flags(UNIT), UNITS | ALIVE);
        assert_eq!(flags(ASSIST_WORD), UNITS | ASSIST | ALIVE);
        assert_eq!(flags(ENEMY), UNITS | ATTACK | ALIVE);
        assert_eq!(flags(PARTY_WORD), UNITS | PARTY | ALIVE);
        assert_eq!(
            flags(RAID),
            UNITS | PARTY | ALIVE,
            "a raid word asks the party check too"
        );
        // Resurrection: the ally corpse bit takes the assist flag, and a word in `0x8600` takes the
        // dead flag instead of the alive one.
        assert_eq!(flags(CORPSE_ALLY), UNITS | ASSIST | DEAD);
        assert_eq!(flags(CORPSE_ENEMY), UNITS | ATTACK | DEAD);
        // Skinning's word: all three relations, and dead.
        assert_eq!(
            flags(UNIT | DEAD_ONLY),
            UNITS | PARTY | ASSIST | ATTACK | DEAD
        );
        assert_eq!(flags(ASSIST_WORD | ENEMY), UNITS | ASSIST | ATTACK | ALIVE);
    }

    /// A heal (the assist word) takes a friend and drops a foe.
    #[test]
    fn an_assist_word_drops_the_hostile_unit_and_keeps_the_friendly_one() {
        assert!(admits(ASSIST_WORD, &friend(100)));
        assert!(!admits(ASSIST_WORD, &foe(100)));
        // A plain unit word has no relation flag: a foe is a candidate.
        assert!(admits(UNIT, &foe(100)));
        assert!(admits(UNIT, &friend(100)));
    }

    /// An attack word (the enemy bit) takes a foe and drops a friend.
    #[test]
    fn an_enemy_word_drops_the_friendly_unit_and_keeps_the_hostile_one() {
        assert!(admits(ENEMY, &foe(100)));
        assert!(!admits(ENEMY, &friend(100)));
        // Neither is the caster's own body: never attackable, so never a candidate.
        assert!(!admits_as(ENEMY, true, &friend(100), || false));
    }

    /// A living candidate needs the alive flag, a dead one the dead flag.
    #[test]
    fn a_resurrection_word_drops_the_living_and_keeps_the_dead() {
        assert!(admits(CORPSE_ALLY, &friend(0)), "a dead friend");
        assert!(!admits(CORPSE_ALLY, &friend(100)), "a living friend");
        // The assist flag adds still applies: a dead foe is no ally's corpse.
        assert!(!admits(CORPSE_ALLY, &foe(0)), "a dead foe");
        // The dead-only word: a dead unit of any relation, never a living one.
        assert!(admits(UNIT | DEAD_ONLY, &foe(0)));
        assert!(admits(UNIT | DEAD_ONLY, &friend(0)));
        assert!(!admits(UNIT | DEAD_ONLY, &foe(100)));
        // Every other unit word takes the living only.
        assert!(
            !admits(ASSIST_WORD, &friend(0)),
            "a heal never takes a corpse"
        );
        assert!(!admits(UNIT, &foe(0)));
        // A candidate with no health streamed is dead, as in the bind.
        let bare = unit(&[(TEMPLATE, 1), (FLAGS, 0x8), (HEALTH, 0)]);
        assert!(admits(CORPSE_ALLY, &bare));
    }

    /// The enemy corpse bit: the reference adds the attack flag, so only a dead unit that can be
    /// attacked is a candidate; a dead friend and a living foe are not.
    #[test]
    fn the_enemy_corpse_word_takes_the_dead_that_can_be_attacked() {
        assert!(admits(CORPSE_ENEMY, &foe(0)), "a dead foe");
        assert!(!admits(CORPSE_ENEMY, &friend(0)), "a dead friend");
        assert!(!admits(CORPSE_ENEMY, &foe(100)), "a living foe");
    }

    /// The health field is signed and an absent descriptor is dead, as the bind reads it.
    #[test]
    fn the_alive_test_is_the_binds() {
        let negative = friend(0x8000_0000);
        assert!(admits(CORPSE_ALLY, &negative), "signed health below 0");
        assert!(!admits(ASSIST_WORD, &negative));
        let empty = ObjectStore(ObjectFields::default());
        let factions = fx::factions();
        let me = fx::caster(1.5);
        let rel = TargetRelations {
            target_store: Some(&empty),
            target_owner_store: None,
            self_store: Some(&me),
            factions: Some(&factions),
            reputations: &Reputations::default(),
            types: Default::default(),
            group: Default::default(),
        };
        assert!(!PickFlags::of(UNIT).admits(false, &rel, false, || false));
        assert!(PickFlags::of(UNIT | DEAD_ONLY).admits(false, &rel, false, || true));
    }

    /// While targeting, `UNIT_FIELD_FLAGS & 0x100` is refused, whatever the word, for a spell
    /// without the exemption.
    #[test]
    fn a_unit_immune_to_players_is_never_a_candidate() {
        // The word, and the subject it takes: (friend or foe, health).
        type Make = fn(u32, u32) -> ObjectStore;
        let cases: [(u32, Make, u32); 5] = [
            (UNIT, friend_with, 100),
            (ASSIST_WORD, friend_with, 100),
            (ENEMY, foe_with, 100),
            (CORPSE_ALLY, friend_with, 0),
            (UNIT | DEAD_ONLY, foe_with, 0),
        ];
        for (word, make, health) in cases {
            assert!(admits(word, &make(health, 0)), "{word:#06x}: the control");
            assert!(
                !admits(word, &make(health, UNIT_FLAG_IMMUNE_TO_PLAYER)),
                "{word:#06x}: flagged"
            );
        }
        // Only bit 8: another bit of the same nibble does not.
        let other = unit(&[(TEMPLATE, 1), (FLAGS, 0x0f8)]);
        assert!(admits(UNIT, &other));
    }

    /// The party leg is asked only when its flag is set, and one relation suffices.
    #[test]
    fn one_relation_of_those_asked_is_enough() {
        assert!(admits_as(PARTY_WORD, false, &foe(100), || true));
        assert!(!admits_as(PARTY_WORD, false, &foe(100), || false));
        // The assist relation does not stand in for the party flag alone.
        assert!(!admits_as(PARTY_WORD, false, &friend(100), || false));
        // A word with both flags: either passes.
        assert!(admits_as(
            PARTY_WORD | ASSIST_WORD,
            false,
            &friend(100),
            || false
        ));
        assert!(admits_as(
            PARTY_WORD | ASSIST_WORD,
            false,
            &foe(100),
            || true
        ));
        assert!(!admits_as(
            PARTY_WORD | ASSIST_WORD,
            false,
            &foe(100),
            || false
        ));
        // No party flag, no question asked.
        assert!(admits_as(
            ASSIST_WORD,
            false,
            &friend(100),
            || unreachable!()
        ));
    }

    /// Ourselves: the caster assists himself and never attacks himself, so a heal word takes him
    /// and an enemy word does not.
    #[test]
    fn the_caster_is_his_own_assist_and_never_his_own_attack() {
        assert!(admits_as(ASSIST_WORD, true, &friend(100), || false));
        assert!(!admits_as(ENEMY, true, &friend(100), || false));
    }

    /// The party leg's inputs, standing in a world: us (guid 1) and whoever a case spawns.
    fn party_world() -> (World, Entity) {
        let mut world = World::new();
        world.init_resource::<UnitPick>();
        world.init_resource::<GroupRoster>();
        world.init_resource::<SpellTargeting>();
        world.insert_resource(fx::factions());
        world.insert_resource(Reputations::default());
        world.init_resource::<GuidIndex>();
        world.init_resource::<crate::windows::party::GroupState>();
        world.insert_resource(SelfGuid(Some(1)));
        let me = world
            .spawn((
                benilla_session::net::SelfPlayer,
                Guid(1),
                GlobalTransform::default(),
                unit(&[(TYPE, PLAYER_TYPE), (TEMPLATE, 1), (FLAGS, 0x8)]),
            ))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(1, me);
        (world, me)
    }

    fn spawn(world: &mut World, guid: u64, store: ObjectStore) -> Entity {
        let entity = world
            .spawn((Guid(guid), GlobalTransform::default(), store))
            .id();
        world.resource_mut::<GuidIndex>().0.insert(guid, entity);
        entity
    }

    fn seat(world: &mut World, guid: u64) {
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .members
            .push(GroupMemberEntry {
                name: String::new(),
                guid,
                status: 0,
                flags: 0,
                roles: 0,
            });
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .reseat_party();
    }

    /// The pick under `word` and the roster as it stands, published as a frame does.
    fn asked(world: &mut World, word: u32, entity: Entity) -> bool {
        world.resource_mut::<SpellTargeting>().enter(
            fx::RESURRECTION,
            crate::spell::CastCommit::Spell,
            word,
        );
        world
            .run_system_once(publish_unit_pick)
            .expect("the word publishes");
        world
            .run_system_once(publish_group_roster)
            .expect("the roster publishes");
        world
            .run_system_once(move |checks: PickChecks, stores: Query<&ObjectStore>| {
                checks.admits_unit(entity, stores.get(entity).ok())
            })
            .expect("the checks run")
    }

    fn player(extra: &[(u16, u32)]) -> ObjectStore {
        let mut pairs = vec![(TYPE, PLAYER_TYPE), (TEMPLATE, 1), (FLAGS, 0x8)];
        pairs.extend_from_slice(extra);
        unit(&pairs)
    }

    /// Through the party word: us, a member of our party, our own pet and a member's pet pass; a
    /// stranger, a hostile creature, and a member who is not player-controlled do not.
    #[test]
    fn the_party_word_takes_us_and_the_people_of_our_party() {
        let (mut world, me) = party_world();
        let member = spawn(&mut world, 2, player(&[]));
        let stranger = spawn(&mut world, 3, player(&[]));
        let pet = spawn(&mut world, 4, unit(&[(FLAGS, 0x8), (CREATED_BY, 1)]));
        let member_pet = spawn(&mut world, 5, unit(&[(FLAGS, 0x8), (CHARMED_BY, 2)]));
        let stranger_pet = spawn(&mut world, 6, unit(&[(FLAGS, 0x8), (CREATED_BY, 3)]));
        let npc = spawn(&mut world, 7, foe(100));
        seat(&mut world, 2);

        assert!(asked(&mut world, PARTY_WORD, me), "ourselves");
        assert!(asked(&mut world, PARTY_WORD, member), "a party member");
        assert!(asked(&mut world, PARTY_WORD, pet), "our own pet");
        assert!(asked(&mut world, PARTY_WORD, member_pet), "a member's pet");
        assert!(
            !asked(&mut world, PARTY_WORD, stranger),
            "a player outside the party"
        );
        assert!(!asked(&mut world, PARTY_WORD, stranger_pet), "his pet");
        assert!(!asked(&mut world, PARTY_WORD, npc), "a creature");

        // Not player-controlled on either side: no party relation.
        world.entity_mut(member).insert(player(&[(FLAGS, 0)]));
        assert!(
            !asked(&mut world, PARTY_WORD, member),
            "a member without flag 0x8"
        );
        // A pet whose owner has not streamed answers no controller.
        let orphan = spawn(&mut world, 8, unit(&[(FLAGS, 0x8), (CREATED_BY, 99)]));
        assert!(!asked(&mut world, PARTY_WORD, orphan));
        // The raid word asks the same predicate.
        seat(&mut world, 3);
        assert!(asked(&mut world, RAID, stranger), "seated now");
        // Nobody is anybody's party once the roster is empty.
        world.init_resource::<crate::windows::party::GroupState>();
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .members
            .clear();
        world
            .resource_mut::<crate::windows::party::GroupState>()
            .reseat_party();
        assert!(!asked(&mut world, PARTY_WORD, stranger));
        assert!(
            asked(&mut world, PARTY_WORD, me),
            "but we are still ourselves"
        );
    }

    /// The standing spell's `AttributesEx3 & 0x10000000` or `AttributesEx5 & 0x200000` lets a unit
    /// immune to players through (`0x4f74e3`, `0x4f74ef`).
    #[test]
    fn a_spell_that_takes_immune_units_picks_one() {
        let (mut world, _) = party_world();
        let flagged = spawn(&mut world, 2, unit(&[(FLAGS, UNIT_FLAG_IMMUNE_TO_PLAYER)]));
        let mut ask = |attributes_ex3, attributes_ex5| {
            let def = benilla_formats::SpellDisplay {
                attributes_ex3,
                attributes_ex5,
                ..Default::default()
            };
            world.insert_resource(crate::windows::action::Spells {
                catalog: benilla_formats::SpellCatalog::from_displays(
                    [(fx::RESURRECTION, def)].into(),
                ),
                ..crate::windows::action::Spells::empty_for_tests()
            });
            asked(&mut world, UNIT, flagged)
        };
        assert!(!ask(0, 0));
        assert!(ask(0x1000_0000, 0));
        assert!(ask(0, 0x0020_0000));
        assert!(!ask(!0x1000_0000, !0x0020_0000));
    }

    /// `0x70f010` + `0x70ef90`: key item, skill `LockType` and spell-id slots each match an
    /// `OPEN_LOCK` effect and gate on the object's state and `GO_FLAG_LOCKED`.
    #[test]
    fn open_lock_target_matches_key_skill_spell_and_state() {
        use benilla_formats::{
            LockSlot, SpellDisplay, GO_STATE_ACTIVE, GO_STATE_ACTIVE_ALTERNATIVE, GO_STATE_READY,
            LOCK_KEY_ITEM, LOCK_KEY_SKILL, LOCK_KEY_SPELL, MAX_LOCK_SLOTS,
        };
        let empty = [LockSlot::default(); MAX_LOCK_SLOTS];
        let spell = SpellDisplay {
            id: 1804, // Pick Lock
            effects: [SPELL_EFFECT_OPEN_LOCK, 0, 0],
            effect_misc_value: [1, 0, 0], // LockType 1 = Pick Lock
            ..Default::default()
        };

        // Skill slot with action 1 (unlock): requires READY + flag_locked.
        let mut skill_slots = empty;
        skill_slots[0] = LockSlot {
            key_type: LOCK_KEY_SKILL,
            index: 1,
            skill: 0,
            action: 1,
        };
        assert!(object_matches_open_lock(
            &spell,
            None,
            &skill_slots,
            GO_STATE_READY,
            true
        ));
        assert!(
            !object_matches_open_lock(&spell, None, &skill_slots, GO_STATE_READY, false),
            "action 1 needs GO_FLAG_LOCKED"
        );
        assert!(
            !object_matches_open_lock(&spell, None, &skill_slots, GO_STATE_ACTIVE, true),
            "action 1 needs READY"
        );

        // Wrong LockType skill (Mining = 3) refuses Pick Lock.
        skill_slots[0].index = 3;
        assert!(!object_matches_open_lock(
            &spell,
            None,
            &skill_slots,
            GO_STATE_READY,
            true
        ));

        // Key-item slot (action 0: READY + !locked) requires the matching cast item entry.
        let mut item_slots = empty;
        item_slots[0] = LockSlot {
            key_type: LOCK_KEY_ITEM,
            index: 15869,
            skill: 0,
            action: 0,
        };
        assert!(object_matches_open_lock(
            &spell,
            Some(15869),
            &item_slots,
            GO_STATE_READY,
            false
        ));
        assert!(!object_matches_open_lock(
            &spell,
            Some(99999),
            &item_slots,
            GO_STATE_READY,
            false
        ));
        assert!(!object_matches_open_lock(
            &spell,
            None,
            &item_slots,
            GO_STATE_READY,
            false
        ));

        // Spell-id slot with action 4 (`0x70efd3`): requires GO_STATE_ACTIVE_ALTERNATIVE (2).
        let mut spell_slots = empty;
        spell_slots[0] = LockSlot {
            key_type: LOCK_KEY_SPELL,
            index: 1804,
            skill: 0,
            action: 4,
        };
        assert!(object_matches_open_lock(
            &spell,
            None,
            &spell_slots,
            GO_STATE_ACTIVE_ALTERNATIVE,
            false
        ));
        assert!(
            !object_matches_open_lock(&spell, None, &spell_slots, GO_STATE_READY, false),
            "action 4 matches state 2 alone"
        );
    }
}
