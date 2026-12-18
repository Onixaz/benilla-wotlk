//! Arena opponents: 12340's five opponent slots (`0xbe9f48`) and their pet slots (`0xbe9ef8`, the
//! pet then its owner), behind the `arenaN` and `arenapetN` tokens, `GetNumArenaOpponents` and
//! `ARENA_OPPONENT_UPDATE(token, what)`.
//!
//! An opponent comes from `SMSG_PARTY_MEMBER_STATS_FULL`'s arena byte (`0x6cf9fa`), its pet guid
//! with it (`0x6cfc45`), or from a player of the other arena side streaming in while the active
//! battlefield is an arena (`0x6e8300`, `0x6e1dbd`). A slot keeps its guid until a world entry
//! clears them all (`0x54cb69`); `SMSG_ARENA_UNIT_DESTROYED` announces `"destroyed"` (`0x54ad10`),
//! and out-of-range object removal announces `"unseen"` (`0x4d72ce` -> `0x54abf0`). Each signal
//! fires from the handler that raised it.

use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_ui::script::ScriptValue;
use bevy::prelude::*;

use crate::net::{GuidIndex, NetHandlerApp, ObjectStore};
use crate::ui_battlefield::BattlefieldQueue;
use crate::ui_script::live::UiEvents;

/// The opponent and pet slots.
pub(crate) const ARENA_SLOTS: usize = 5;

pub(crate) const ARENA_TOKENS: [&str; ARENA_SLOTS] =
    ["arena1", "arena2", "arena3", "arena4", "arena5"];

pub(crate) const ARENA_PET_TOKENS: [&str; ARENA_SLOTS] = [
    "arenapet1",
    "arenapet2",
    "arenapet3",
    "arenapet4",
    "arenapet5",
];

/// The slots and the `ARENA_OPPONENT_UPDATE`s the call in hand raised, in 12340's order.
#[derive(Resource, Default)]
pub(crate) struct ArenaOpponents {
    opponents: [u64; ARENA_SLOTS],
    /// `(pet, owner)`: a pet whose owner holds no opponent slot.
    pets: [(u64, u64); ARENA_SLOTS],
    /// Forced full-stats dispatch per opponent slot (`0xbe9ee0`), armed on arena player init
    /// (`0x6e8356`) and re-enable (`0x6e1de7`), consumed on the next stats packet (`0x6cfda4`).
    force_refresh: [bool; ARENA_SLOTS],
    /// Each opponent slot's own stats record (`0xbe8f90 + slot * 0x310`, read by `0x5497c0`),
    /// apart from the party's: patched by every stats packet for the slot's guid and emptied
    /// only when another guid takes the slot (`0x54b840`).
    stats: [benilla_protocol::messages::PartyMemberStatsInfo; ARENA_SLOTS],
    owed: Vec<(&'static str, &'static str)>,
}

/// The object manager's unit lookup as these functions use it: `None` when the guid names no
/// held unit, else that unit's pet, `UNIT_FIELD_CHARM` or, when zero, `UNIT_FIELD_SUMMON`.
type PetOf<'a> = &'a dyn Fn(u64) -> Option<u64>;

impl ArenaOpponents {
    /// Queue the raised events; each handler reads the slot just written through the resolver at the call (`0x608180`).
    fn flush(&mut self, ui: &mut UiEvents) {
        if self.owed.is_empty() {
            return;
        }
        for (token, what) in self.owed.drain(..) {
            ui.fire(
                "ARENA_OPPONENT_UPDATE",
                vec![
                    ScriptValue::Str(token.into()),
                    ScriptValue::Str(what.into()),
                ],
            );
        }
    }

    /// A player's init or re-enable inside an arena (`0x6e8300`, `0x6e1dbd`): one of the other
    /// side takes a slot and arms its forced stats refresh (`0x6e8356`, `0x6e1de7`).
    pub(crate) fn streamed_player(
        &mut self,
        side: u8,
        arena: &ArenaInstance,
        guid: u64,
        pet_of: PetOf,
        ui: &mut UiEvents,
    ) {
        if arena.active() && side != arena.arena_faction() {
            self.add(guid, pet_of);
            if let Some(slot) = self.opponents.iter().position(|&g| g == guid) {
                self.force_refresh[slot] = true;
            }
            self.flush(ui);
        }
    }

    /// Consume the forced full-stats flag for `guid` (`0x6cfda4`-`0x6cfdd2`).
    pub(crate) fn take_force_refresh(&mut self, guid: u64) -> bool {
        let Some(slot) = (guid != 0)
            .then(|| self.opponents.iter().position(|&g| g == guid))
            .flatten()
        else {
            return false;
        };
        std::mem::take(&mut self.force_refresh[slot])
    }

    /// `0x4d72ce` -> `0x54abf0`: an arena opponent, a held opponent's live pet, or a stored arena
    /// pet leaving view announces `"unseen"` without clearing its slot.
    pub(crate) fn mark_left_view(
        &mut self,
        guid: u64,
        arena: &ArenaInstance,
        pet_of: PetOf,
        ui: &mut UiEvents,
    ) {
        if !arena.active() {
            return;
        }
        self.mark_unseen(guid, pet_of);
        self.flush(ui);
    }

    /// `0x54abf0`'s two passes: opponent slots (+ live pet via `CHARM`/`SUMMON`), then pet table.
    fn mark_unseen(&mut self, guid: u64, pet_of: PetOf) {
        if guid == 0 {
            return;
        }
        for (i, &opponent) in self.opponents.iter().enumerate() {
            if opponent == guid {
                self.owed.push((ARENA_TOKENS[i], "unseen"));
                return;
            }
            if opponent != 0 && pet_of(opponent) == Some(guid) {
                self.owed.push((ARENA_PET_TOKENS[i], "unseen"));
                return;
            }
        }
        if let Some(i) = self.pets.iter().position(|&(pet, _)| pet == guid) {
            self.owed.push((ARENA_PET_TOKENS[i], "unseen"));
        }
    }

    /// Whether `guid` occupies an arena opponent slot (`0x5497c0`).
    pub(crate) fn has_opponent(&self, guid: u64) -> bool {
        guid != 0 && self.opponents.contains(&guid)
    }

    /// Patch `guid`'s slot record, when it holds a slot, as the stats handler patches the arena
    /// record (`0x6cf9b0` -> `0x5497c0`).
    pub(crate) fn merge_stats(
        &mut self,
        guid: u64,
        full: bool,
        info: &benilla_protocol::messages::PartyMemberStatsInfo,
    ) {
        if let Some(slot) = self.slot_of(guid) {
            crate::ui_party::merge_stats(&mut self.stats[slot], full, info.clone());
        }
    }

    /// The slot holding `guid` as an opponent.
    fn slot_of(&self, guid: u64) -> Option<usize> {
        (guid != 0)
            .then(|| self.opponents.iter().position(|&g| g == guid))
            .flatten()
    }

    /// An opponent's own stats record (`0x5497c0`).
    pub(crate) fn opponent_stats(
        &self,
        guid: u64,
    ) -> Option<&benilla_protocol::messages::PartyMemberStatsInfo> {
        self.slot_of(guid).map(|slot| &self.stats[slot])
    }

    /// The record whose pet is `pet_guid` (`0x549810`, `0x549860`): a slot holding an opponent
    /// whose stats record names that pet, with the owner's guid.
    pub(crate) fn pet_record(
        &self,
        pet_guid: u64,
    ) -> Option<(u64, &benilla_protocol::messages::PartyMemberStatsInfo)> {
        (pet_guid != 0)
            .then(|| {
                (0..ARENA_SLOTS)
                    .find(|&i| self.opponents[i] != 0 && self.stats[i].pet_guid == Some(pet_guid))
            })
            .flatten()
            .map(|i| (self.opponents[i], &self.stats[i]))
    }

    /// `0x54d100`: the slot whose pet entry names the guid as owner, else the first slot with no
    /// pet that is free or already this guid's.
    fn add(&mut self, guid: u64, pet_of: PetOf) {
        if let Some(slot) = self.pets.iter().position(|&(_, owner)| owner == guid) {
            self.add_to_slot(guid, slot, pet_of);
            return;
        }
        let slot = (0..ARENA_SLOTS).find(|&i| {
            self.pets[i].0 == 0 && (self.opponents[i] == guid || self.opponents[i] == 0)
        });
        if let Some(slot) = slot {
            self.add_to_slot(guid, slot, pet_of);
        }
    }

    /// `0x54b840`: fills the slot, then `"seen"`, and `"unseen"` too when the unit is not held.
    fn add_to_slot(&mut self, guid: u64, slot: usize, pet_of: PetOf) {
        if self.opponents[slot] != guid {
            self.stats[slot] = Default::default();
        }
        self.opponents[slot] = guid;
        self.owed.push((ARENA_TOKENS[slot], "seen"));
        if pet_of(guid).is_none() {
            self.owed.push((ARENA_TOKENS[slot], "unseen"));
        }
    }

    /// `0x54d1c0`: the owner's opponent slot or the slot whose pet entry it owns, else the first
    /// slot with neither an opponent nor a pet.
    fn add_pet(&mut self, pet: u64, owner: u64, pet_of: PetOf) {
        let slot = (0..ARENA_SLOTS)
            .find(|&i| self.opponents[i] == owner || self.pets[i].1 == owner)
            .or_else(|| (0..ARENA_SLOTS).find(|&i| self.opponents[i] == 0 && self.pets[i].0 == 0));
        if let Some(slot) = slot {
            // `0x54b920`.
            self.pets[slot] = (pet, owner);
            self.owed.push((ARENA_PET_TOKENS[slot], "seen"));
            if pet_of(pet).is_none() {
                self.owed.push((ARENA_PET_TOKENS[slot], "unseen"));
            }
        }
    }

    /// `0x54ad10`: an opponent, or a held opponent's live pet, announces `"destroyed"` and keeps
    /// its slot; otherwise a pet entry naming the guid is cleared and announces it.
    fn destroyed(&mut self, guid: u64, pet_of: PetOf) {
        for (i, &opponent) in self.opponents.iter().enumerate() {
            if opponent == guid {
                self.owed.push((ARENA_TOKENS[i], "destroyed"));
                return;
            }
            if opponent != 0 && pet_of(opponent) == Some(guid) {
                self.owed.push((ARENA_PET_TOKENS[i], "destroyed"));
                return;
            }
        }
        if let Some(i) = self.pets.iter().position(|&(pet, _)| pet == guid) {
            self.pets[i] = (0, 0);
            self.owed.push((ARENA_PET_TOKENS[i], "destroyed"));
        }
    }

    /// The world-entry clear (`0x54cb69`): every slot, then `"cleared"` for `arenaN` and
    /// `arenapetN` in turn.
    fn clear(&mut self) {
        self.opponents = [0; ARENA_SLOTS];
        self.pets = [(0, 0); ARENA_SLOTS];
        for (arena, pet) in ARENA_TOKENS.into_iter().zip(ARENA_PET_TOKENS) {
            self.owed.push((arena, "cleared"));
            self.owed.push((pet, "cleared"));
        }
    }

    /// `GetNumArenaOpponents` (`0x549630`): the leading slots holding an opponent or a pet.
    pub(crate) fn count(&self) -> usize {
        (0..ARENA_SLOTS)
            .take_while(|&i| self.opponents[i] != 0 || self.pets[i].0 != 0)
            .count()
    }

    /// `arenaN`'s guid, slot N-1 (`0x608180`).
    pub(crate) fn opponents(&self) -> [u64; ARENA_SLOTS] {
        self.opponents
    }

    /// `arenapetN`'s guid (`0x60a2f0`): a held opponent's live pet, else the slot's pet entry.
    pub(crate) fn pets(&self, pet_of: PetOf) -> [u64; ARENA_SLOTS] {
        std::array::from_fn(|i| pet_of(self.opponents[i]).unwrap_or(self.pets[i].0))
    }
}

/// A held unit's pet as `0x60a2f0` reads it: `UNIT_FIELD_CHARM`, else `UNIT_FIELD_SUMMON`; `None` for no unit.
pub(crate) fn pet_of_store(store: &ObjectStore) -> Option<u64> {
    if !store.is_unit() {
        return None;
    }
    let charm = store.0.unit_charm().unwrap_or(0);
    Some(if charm != 0 {
        charm
    } else {
        store.0.unit_summon().unwrap_or(0)
    })
}

/// [`pet_of_store`] by guid through the object manager.
pub(crate) fn pet_of<'a, 'w, 's, 'd>(
    index: &'a GuidIndex,
    stores: &'a Query<'w, 's, &'d ObjectStore>,
) -> impl Fn(u64) -> Option<u64> + use<'a, 'w, 's, 'd> {
    move |guid| pet_of_store(index.0.get(&guid).and_then(|&e| stores.get(e).ok())?)
}

/// Whether the active battlefield is an arena: the active map's `Map.dbc` instance type, which the
/// active status records.
fn in_arena(queue: &BattlefieldQueue) -> bool {
    queue.in_arena()
}

/// The active battlefield's arena test (`[0xbea570] == 4`) for a system outside this module: the
/// selection colour resolver (`0x521ec2`) drops the PvP flag inside an arena.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct ArenaInstance<'w> {
    queue: Option<Res<'w, BattlefieldQueue>>,
}

impl ArenaInstance<'_> {
    /// Whether the active battlefield is an arena.
    pub(crate) fn active(&self) -> bool {
        self.queue.as_deref().is_some_and(in_arena)
    }

    /// Our arena side (`0xbea54a`).
    fn arena_faction(&self) -> u8 {
        self.queue
            .as_deref()
            .map_or(0, BattlefieldQueue::arena_faction)
    }
}

/// `SMSG_PARTY_MEMBER_STATS_FULL`'s arena byte (`0x6cf9fa`): the opponent, signalled, then its pet (`0x6cfc45`).
fn on_party_stats(
    In(ev): In<SessionEvent>,
    mut arena: ResMut<ArenaOpponents>,
    index: Res<GuidIndex>,
    stores: Query<&ObjectStore>,
    mut ui: ResMut<UiEvents>,
) {
    let SessionEvent::PartyMemberStats { guid, info, .. } = ev else {
        return;
    };
    if !info.arena_opponent {
        return;
    }
    arena.add(guid, &pet_of(&index, &stores));
    arena.flush(&mut ui);
    // The pet lands once the opponent's signals have run (`0x54b8ea`, `0x54b90c`, then `0x6cfc45`).
    if let Some(pet) = info.pet_guid.filter(|&p| p != 0) {
        ui.world(move |world| {
            if let Err(e) = world.run_system_cached_with(land_pet, (pet, guid)) {
                warn!("ui_arena: the opponent's pet did not land: {e}");
            }
        });
    }
}

/// The party stats' pet guid into its slot (`0x54d1c0`), signalled.
fn land_pet(
    In((pet, owner)): In<(u64, u64)>,
    mut arena: ResMut<ArenaOpponents>,
    index: Res<GuidIndex>,
    stores: Query<&ObjectStore>,
    mut ui: ResMut<UiEvents>,
) {
    arena.add_pet(pet, owner, &pet_of(&index, &stores));
    arena.flush(&mut ui);
}

/// `SMSG_ARENA_UNIT_DESTROYED` (`0x54b5e0`): read only while the active battlefield is an arena.
fn on_unit_destroyed(
    In(ev): In<SessionEvent>,
    mut arena: ResMut<ArenaOpponents>,
    queue: Res<BattlefieldQueue>,
    index: Res<GuidIndex>,
    stores: Query<&ObjectStore>,
    mut ui: ResMut<UiEvents>,
) {
    let SessionEvent::ArenaUnitDestroyed(guid) = ev else {
        return;
    };
    if in_arena(&queue) {
        arena.destroyed(guid, &pet_of(&index, &stores));
        arena.flush(&mut ui);
    } else {
        debug!("ui_arena: unit {guid:#x} destroyed outside an arena — dropped");
    }
}

/// The world entry's arena part (`0x54cb51`): skipped on a reload, else every slot cleared and `"cleared"` signalled.
pub(crate) fn enter_world(world: &mut World) {
    let reloading = world
        .get_resource::<crate::ui_script::ReloadEntry>()
        .is_some_and(|r| r.0);
    if reloading || !world.contains_resource::<ArenaOpponents>() {
        return;
    }
    world.resource_scope(|world, mut arena: Mut<ArenaOpponents>| {
        arena.clear();
        if let Some(mut ui) = world.get_resource_mut::<UiEvents>() {
            arena.flush(&mut ui);
        }
    });
}

pub(crate) struct UiArenaPlugin;

impl Plugin for UiArenaPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ArenaOpponents>()
            .net_handler(SessionEventKind::PartyMemberStats, on_party_stats)
            .net_handler(SessionEventKind::ArenaUnitDestroyed, on_unit_destroyed);
    }
}

#[cfg(test)]
impl ArenaOpponents {
    /// `guid` in the first opponent slot, for a test.
    pub(crate) fn with_opponent_for_test(guid: u64) -> Self {
        let mut a = Self::default();
        a.opponents[0] = guid;
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u64 = 0x21;
    const B: u64 = 0x22;
    const PET: u64 = 0xF140_0000_0000_0031;

    fn held(guids: &'static [(u64, u64)]) -> impl Fn(u64) -> Option<u64> {
        move |g| guids.iter().find(|(u, _)| *u == g).map(|&(_, pet)| pet)
    }

    /// `0x54d100`/`0x54b840`: the first free slot, `"seen"`, and `"unseen"` for a unit not held; a
    /// repeat lands on its own slot and announces again.
    #[test]
    fn an_opponent_takes_the_first_free_slot_and_is_seen() {
        let mut arena = ArenaOpponents::default();
        let pet_of = held(&[(A, 0)]);
        arena.add(A, &pet_of);
        arena.add(B, &pet_of);
        arena.add(A, &pet_of);
        assert_eq!(arena.opponents(), [A, B, 0, 0, 0]);
        assert_eq!(arena.count(), 2);
        assert_eq!(
            arena.owed,
            [
                ("arena1", "seen"),
                ("arena2", "seen"),
                ("arena2", "unseen"),
                ("arena1", "seen")
            ]
        );
    }

    /// `0x54d1c0`: a pet whose owner holds no slot takes a free one, its owner then joins that
    /// same slot (`0x54d100`'s owner match), and `arenapetN` reads the slot's pet entry until the
    /// owner is held with a live pet (`0x60a2f0`).
    #[test]
    fn a_pet_ahead_of_its_owner_keeps_the_owners_slot() {
        let mut arena = ArenaOpponents::default();
        let none = held(&[]);
        arena.add(A, &none);
        arena.add_pet(PET, B, &none);
        assert_eq!(arena.count(), 2, "slot 2 holds a pet only");
        arena.add(B, &none);
        assert_eq!(arena.opponents(), [A, B, 0, 0, 0]);
        assert_eq!(arena.pets(&none), [0, PET, 0, 0, 0]);
        assert_eq!(arena.pets(&held(&[(B, 0x99)])), [0, 0x99, 0, 0, 0]);
    }

    /// `0x54ad10`: the opponent's own slot, then a held opponent's live pet, then the pet table,
    /// whose entry alone is cleared.
    #[test]
    fn destroyed_names_the_slot_holding_the_guid() {
        let mut arena = ArenaOpponents::default();
        let pet_of = held(&[(A, PET)]);
        arena.add(A, &pet_of);
        arena.add_pet(0x77, B, &pet_of);
        arena.owed.clear();
        arena.destroyed(A, &pet_of);
        arena.destroyed(PET, &pet_of);
        arena.destroyed(0x77, &pet_of);
        arena.destroyed(0x1234, &pet_of);
        assert_eq!(
            arena.owed,
            [
                ("arena1", "destroyed"),
                ("arenapet1", "destroyed"),
                ("arenapet2", "destroyed")
            ]
        );
        assert_eq!(
            arena.opponents(),
            [A, 0, 0, 0, 0],
            "the opponent keeps its slot"
        );
        assert_eq!(arena.count(), 1, "the pet entry went");
    }

    /// `0x54cb69`: every slot cleared, `"cleared"` for `arenaN` then `arenapetN`, slot by slot.
    #[test]
    fn world_entry_clears_every_slot() {
        let mut arena = ArenaOpponents::default();
        arena.add(A, &held(&[(A, 0)]));
        arena.owed.clear();
        arena.clear();
        assert_eq!(arena.count(), 0);
        assert_eq!(arena.owed.len(), 10);
        assert_eq!(
            arena.owed[..3],
            [
                ("arena1", "cleared"),
                ("arenapet1", "cleared"),
                ("arena2", "cleared")
            ]
        );
    }

    /// `#1301` (`0x54abf0`): an arena opponent, a held opponent's live pet, or a stored arena pet
    /// going out of range raises `"unseen"` without clearing any slot.
    #[test]
    fn left_view_marks_opponent_and_pet_unseen_keeping_slots() {
        let mut arena = ArenaOpponents::default();
        let pet_of = held(&[(A, PET)]);
        arena.add(A, &pet_of);
        arena.add_pet(0x77, B, &pet_of);
        arena.owed.clear();

        arena.mark_unseen(A, &pet_of);
        arena.mark_unseen(PET, &pet_of);
        arena.mark_unseen(0x77, &pet_of);
        arena.mark_unseen(0x1234, &pet_of);

        assert_eq!(
            arena.owed,
            [
                ("arena1", "unseen"),
                ("arenapet1", "unseen"),
                ("arenapet2", "unseen"),
            ]
        );
        assert_eq!(arena.opponents(), [A, 0, 0, 0, 0]);
        assert_eq!(arena.count(), 2, "pet slot is retained across out-of-range");
    }

    /// `#1616` (`0xbe9ee0`): forced refresh arms per opponent slot and clears on first read.
    #[test]
    fn force_refresh_arms_and_consumes_once() {
        let mut arena = ArenaOpponents::default();
        arena.add(A, &held(&[(A, 0)]));
        assert!(!arena.take_force_refresh(A));
        arena.force_refresh[0] = true;
        assert!(arena.take_force_refresh(A));
        assert!(
            !arena.take_force_refresh(A),
            "consumed after first stats packet"
        );
    }
}
