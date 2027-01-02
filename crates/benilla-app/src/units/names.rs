//! Unit-name resolution. Descriptors carry no names: a player's answers `CMSG_NAME_QUERY` (by
//! guid), a creature's `CMSG_CREATURE_QUERY` (by template entry), a pet's or charm's
//! `CMSG_PET_NAME_QUERY` (by pet number), and which one applies is read off the descriptor as the
//! reference's `GetUnitName` reads it. Each key is asked once while in flight, and a negative
//! answer is cached so a bad id never loops; for a player that is an empty name, which the
//! reference evicts instead, so its next read asks again.
//!
//! Creature templates persist, as the reference's `creaturecache.wdb` does; player and pet names
//! are never written to disk and are cleared at world-session start, as the reference does.

use std::collections::HashMap;

use bevy::prelude::*;

use benilla_protocol::guid;

use benilla_session::net::{ClientCommand, NetCommands, ObjectStore};
use benilla_session::query_cache::QueryCache;

/// The creature template's `type_flags` dword from `SMSG_CREATURE_QUERY_RESPONSE`, cached by the
/// reference at `[unit+0x964] + 0xc` (`0x715d7a`). Adjacent bits mean unrelated things, and the
/// reference gives each its own getter, so every consumer names the bit it reads:
///
/// | bit | meaning |
/// |---|---|
/// | `0x1` | TAMEABLE |
/// | `0x2` | VISIBLE_TO_GHOSTS |
/// | `0x4` | [`BOSS`] |
/// | `0x8` | [`DO_NOT_PLAY_WOUND_ANIM`] |
/// | `0x10` | [`NO_FACTION_TOOLTIP`], its getter inverted |
/// | `0x20` | MORE_AUDIBLE, read by the exertion and injury sound group (`0x746b30`) |
/// | `0x40` | SPELL_ATTACKABLE / [`NO_HARMFUL_BODY_COLOUR`] |
/// | `0x80` | INTERACT_WHILE_DEAD |
/// | `0x200000` | [`NO_DEFENSE_ANIM`] |
/// | `0x1000000` | [`NO_DEATH_CRY`] |
/// | `0x2000000` | [`CASTS_NO_BLOB`] |
/// | `0x10000000` | [`NEVER_SHEATHE`] |
///
/// The names of `0x1`-`0x40` follow vmangos `CreatureDefines.h:146-152`.
pub(crate) mod type_flags {
    /// `0x1`: the tooltip's tameable test (`0x620c7a`).
    pub(crate) const TAMEABLE: u32 = 0x1;

    /// `0x10000`: a tameable one reads exotic (`0x620c8d`).
    pub(crate) const EXOTIC: u32 = 0x1_0000;

    /// `0x4`: the boss flag (`0x715d70`), read with no pet-number gate; the plate's elite icon and
    /// skull read it.
    pub(crate) const BOSS: u32 = 0x4;

    /// `0x8`: the reference skips the victim wound flinch for it; the blood spurt and the floating
    /// combat text still play.
    pub(crate) const DO_NOT_PLAY_WOUND_ANIM: u32 = 0x8;

    /// `0x10`: the unit tooltip drops its faction line (which returns it inverted).
    pub(crate) const NO_FACTION_TOOLTIP: u32 = 0x10;

    /// `0x20`: its one reader picks the exertion and injury sound group (`0x746b30`); it sets no
    /// model animating.
    pub(crate) const MORE_AUDIBLE: u32 = 0x20;

    /// `0x40`: a harmful spell's kit neither tints (proc 1, `0x72668c`) nor flashes (proc 13,
    /// `0x72671d`) the unit's body.
    pub(crate) const NO_HARMFUL_BODY_COLOUR: u32 = 0x40;

    /// `0x800`: the creature fights mounted (`0x715f70`).
    pub(crate) const MOUNTED_COMBAT: u32 = 0x800;

    /// `0x200000`: a swing the unit parries, blocks or dodges plays no clip on it (`0x7564fd`,
    /// `0x75653e`, `0x75656c`); a cast's does.
    pub(crate) const NO_DEFENSE_ANIM: u32 = 0x20_0000;

    /// `0x1000000`: the creature dies with no cry (`0x7474c9`-`0x7474d6`).
    pub(crate) const NO_DEATH_CRY: u32 = 0x100_0000;

    /// `0x400000`: the unit head-links the map entity list (`0x743760` passes flag 8 to `0x7c0670`,
    /// read through `0x715d90`) and links into every overlapping interior group (`0x7c2f80`).
    /// The same create flag leaves the unit without a liquid row's flags
    /// ([`crate::units::entities::NoLiquidFlags`]).
    pub(crate) const HEADS_MAP_ENTITY_LIST: u32 = 0x40_0000;

    /// `0x2000000`: the unit's map entity is made without the blob shadow's flag (`0x715db0`, read
    /// at `0x743863`).
    pub(crate) const CASTS_NO_BLOB: u32 = 0x200_0000;

    /// `0x10000000`: the sheath setter `0x736d30` refuses a state change when no-send is 0
    /// (`0x736dde`-`0x736deb`), so a stand-state stow leaves its weapon drawn.
    pub(crate) const NEVER_SHEATHE: u32 = 0x10000000;
}

/// The name cache: players by guid, creatures by template entry, pets by pet number.
#[derive(Resource, Default)]
pub(crate) struct NameCache {
    /// A `None` answer is an empty wire name: the server does not know the guid.
    players: QueryCache<u64, String>,
    /// `(race, class, gender)` from `SMSG_NAME_QUERY_RESPONSE`, the `$`-macro expander's fallback
    /// for an unstreamed subject. Present only when the server answered: a name learned otherwise
    /// (our own, seeded at login) has no entry, never a zero triple.
    player_traits: HashMap<u64, (u8, u8, u8)>,
    /// A non-empty realm from `SMSG_NAME_QUERY_RESPONSE` (the record's `+0x34`): a player from
    /// another realm of the battlegroup.
    player_realms: HashMap<u64, String>,
    /// A `None` answer is an entry the server flagged unknown.
    creatures: QueryCache<u32, CreatureRecord>,
    /// No negative entry: the server answers for a live pet or says nothing.
    pets: QueryCache<u32, String>,
    /// A pet record's name timestamp (`+0x58`); none for a name the stable list seeded.
    pet_stamps: HashMap<u32, u32>,
    /// Bumped by every landed answer and the pet-rename eviction, never by an ask: the gated
    /// feeds re-run when it moves.
    generation: u64,
}

/// Every module's callbacks still linked on a name record, in link order: one list per record
/// (`[record+0x180]`), a resource of its own so the schedule sees every system that files or
/// cancels a wait.
#[derive(Resource, Default)]
pub(crate) struct NameWaits(Vec<(NameKey, NameWait)>);

impl NameWaits {
    /// Link `wait` at the tail of `key`'s record list, as a lookup that misses does (`0x67d880`-`0x67d8fc`).
    pub(crate) fn wait(&mut self, key: NameKey, wait: NameWait) {
        self.0.push((key, wait));
    }

    /// [`Self::wait`] for a callback linked once: the same function and parameter already on the record add none (`0x67d84a`-`0x67d876`).
    pub(crate) fn wait_once(&mut self, key: NameKey, wait: NameWait) {
        if !self.0.contains(&(key, wait)) {
            self.0.push((key, wait));
        }
    }

    /// The callbacks linked on `key`'s record, head to tail, unlinked.
    pub(crate) fn take(&mut self, key: NameKey) -> Vec<NameWait> {
        let mut taken = Vec::new();
        self.0.retain(|&(k, wait)| {
            let hit = k == key;
            if hit {
                taken.push(wait);
            }
            !hit
        });
        taken
    }

    /// Unlink every callback `cancel` names, on any record.
    pub(crate) fn cancel(&mut self, cancel: impl Fn(NameWait) -> bool) {
        self.0.retain(|&(_, wait)| !cancel(wait));
    }

    /// Unlink every callback `cancel` names on `key`'s record.
    pub(crate) fn cancel_on(&mut self, key: NameKey, cancel: impl Fn(NameWait) -> bool) {
        self.0.retain(|&(k, wait)| k != key || !cancel(wait));
    }

    /// Unlink every pending callback (a disconnect, when every in-flight query dies with the
    /// socket).
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    /// Unlink every callback on a player or pet record: matches [`NameCache::clear_world_session`],
    /// which wipes `'WNAM'` and `'WPNM'` at world entry while `'WCRE'` survives.
    pub(crate) fn clear_world_session(&mut self) {
        self.0.retain(|&(k, _)| matches!(k, NameKey::Creature(_)));
    }

    /// The linked callbacks, in link order.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> &[(NameKey, NameWait)] {
        &self.0
    }
}

/// A callback a lookup that missed left on a name record, whichever module asked (`0x67d880`-`0x67d8fc`); [`name_callback`] runs each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameWait {
    /// One of the chat module's (`0x503c80`, `0x503fb0`, `0x6cb990`, `0x4ffe30`).
    Chat(crate::frames::chat::NameWait),
    /// The guild bank log's count-down (`0x5a47d0`).
    GuildBank(crate::frames::guild_bank::Callback),
    /// The item-text reader's, with the object it asked for (`0x58a4e1` -> `0x58a450`).
    ItemText(u64),
    /// An item tooltip's rebuild for a block's creator (`0x626650`).
    ItemTooltip(benilla_ui::widget::FrameHandle),
    /// An achievement tooltip's rebuild (`0x61de50`).
    Achievement(benilla_ui::widget::FrameHandle),
    /// One of the group's (`0x52c3c0`, `0x572d60`, `0x52bbc0`, `0x574d00`, `0x572d90`).
    Party(crate::frames::party::NameWait),
    /// One of the friend list's (`0x6b6760`, `0x6b68b0`, `0x6b69d0`).
    Social(crate::frames::social::NameWait),
    /// The raid browser list's count-down (`0x5528a0`).
    Lfg,
    /// The level grant offer's (`0x513f70`).
    LevelGrant,
    /// A refer-a-friend summon refusal's line, with its code (`0x523210`).
    GrantRefusal(u8),
    /// `GetPlayerInfoByGUID`'s (`0x608370`).
    PlayerInfo,
    /// The corpse plate's (`0x61dd20`).
    Corpse,
    /// The guild event log's count-down (`0x5ca460`).
    GuildEventLog,
    /// A combat-log entry's name, by its wait (`0x74fe90`).
    CombatLog(u32),
    /// An unnamed resurrect offer's (`0x6dbc60`).
    Resurrect,
    /// An auction list row's, with the list it signals (`0x59a380`-`0x59a3c0`).
    Auction(usize),
    /// A battleground join or leave line's (`0x54a530`, `0x54a5c0`).
    BattlefieldPlayer { joined: bool },
    /// A world-map position row's.
    BattlefieldPosition,
    /// A score row's count-down (`0x54ca30`).
    BattlefieldScore,
    /// A master loot candidate's (`0x588150`).
    MasterLoot,
    /// A group loot roll line's, by line id (`0x6facd0`, `0x6fb9b0`).
    RollLine(u32),
    /// A mail read's (`0x56d460`, `0x56d4b0`).
    Mail(crate::frames::mail::NameCallback),
    /// The petition window's signer count-down (`0x5cebf0`).
    Petition,
    /// A trade status line owed on the name, with its key (`0x703c60`).
    TradeLine(&'static str),
    /// A summon offer's summoner name (`0x513c21`).
    Summon,
    /// A totem slot's unit name (`0x728ce3`, `0x72ce73`).
    Totem(u64),
    /// A stable verb's creature family lookup (`0x5a0e80`, `0x5a0ea0`).
    Stable(benilla_ui::script::StableCallback),
    /// The quest log's creature name lookup (`0x5de9fa`).
    QuestLog,
    /// A quest tooltip's creature name rebuild (`0x61de20`).
    QuestTooltip(benilla_ui::widget::FrameHandle),
    /// The companion lists' creature name lookup (`0x53ebc0`).
    Companion,
    /// A linked trade skill's owner name lookup (`0x5de390` -> `0x5d9f50`).
    TradeSkillLink(u32),
}

/// One cached creature template head.
#[derive(Clone, Debug, Default)]
pub(crate) struct CreatureRecord {
    pub(crate) name: String,
    pub(crate) subname: Option<String>,
    /// The template's cursor (`IconName`), which the unit cursor `0x715ea0` resolves by name.
    pub(crate) cursor_name: Option<String>,
    pub(crate) creature_type: u32,
    /// `CreatureFamily.dbc` id, 0 for anything not a tameable beast or warlock minion (the table
    /// has no row 0).
    pub(crate) pet_family: u32,
    /// Elite rank 0..4 as the template declares it; read it through [`gated_rank`].
    pub(crate) rank: u32,
    /// Read bit by bit through [`type_flags`].
    pub(crate) type_flags: u32,
    pub(crate) civilian: bool,
    /// The tooltip's LEADER line.
    pub(crate) racial_leader: bool,
    /// `CreatureDisplayInfo.dbc` id, the first of the template's display ids, 0 when it has none.
    /// The only model for a unit with no world object, such as a stabled pet; an on-screen unit's
    /// own `UNIT_FIELD_DISPLAYID` wins.
    pub(crate) display_id: u32,
    /// The template's second to fourth display ids, 0 where unset (record `+0x28`-`+0x30`).
    pub(crate) other_display_ids: [u32; 3],
    /// The template's health and power multipliers (`0x71b8d0`, `0x71b960`).
    pub(crate) health_modifier: f32,
    pub(crate) power_modifier: f32,
    /// The entries a kill also counts for, 0 for none (`+0x1c`).
    pub(crate) kill_credits: [u32; 2],
    /// The quest items it can drop, up to the first 0 (`+0x40`).
    pub(crate) quest_items: [u32; 6],
    /// `CreatureMovementInfo.dbc` id, the smooth-facing chase rate's row (`0x735f60`).
    pub(crate) movement_id: u32,
}

/// The creature-rank getter (`0x718a00`): 0 before the record is queried and 0 for any unit with a
/// `UNIT_FIELD_PETNUMBER` (a charmed or enslaved unit), else the template rank (record `[+0x18]`).
/// `UnitClassification` (`0x60d970`), the tooltip's rank word (`0x621070`) and the plate's elite
/// icon (`0x98e6e0`) read it; the boss checks read the type flag `0x4` (`0x715d70`) instead.
/// No store reads as not-a-pet.
pub(crate) fn gated_rank(rec: Option<&CreatureRecord>, store: Option<&ObjectStore>) -> u32 {
    match rec {
        Some(rec) if !store.is_some_and(|s| s.0.unit_is_pet_or_charm()) => rec.rank,
        _ => 0,
    }
}

/// Which cache names a unit and under which key: the branch of the reference's `GetUnitName`, which
/// the combat log's name lookup also calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NameKey {
    /// The `OBJECT_FIELD_TYPE` player bit: the name cache by guid.
    Player(u64),
    /// `UNIT_FIELD_PETNUMBER` non-zero: the pet-name cache under that number.
    Pet(u32),
    /// `UNIT_FIELD_PETNUMBER` zero: the creature record under the descriptor's
    /// `OBJECT_FIELD_ENTRY`.
    Creature(u32),
}

impl NameKey {
    /// With a descriptor this is exactly: the pet number and entry are the unit's fields, not the
    /// guid's bits (a vmangos companion pet has a `HIGHGUID_PET` guid but `PETNUMBER` 0; a charmed
    /// creature has a `HIGHGUID_UNIT` guid and a pet number). Without one, a `HIGHGUID_PET` guid's
    /// entry slot is taken as the pet number, right only for a permanent pet.
    pub(crate) fn of(guid_val: u64, unit: Option<&ObjectStore>) -> Option<Self> {
        if guid::is_player(guid_val) {
            return Some(Self::Player(guid_val));
        }
        if !guid::is_creature_or_pet(guid_val) {
            return None;
        }
        match unit {
            Some(unit) => match unit.0.unit_pet_number() {
                0 => unit
                    .0
                    .object_entry()
                    .filter(|&e| e != 0)
                    .or_else(|| guid::entry(guid_val))
                    .map(Self::Creature),
                n => Some(Self::Pet(n)),
            },
            None => guid::pet_number(guid_val)
                .map(Self::Pet)
                .or_else(|| guid::entry(guid_val).map(Self::Creature)),
        }
    }
}

impl NameCache {
    /// The name for a guid with no descriptor in hand; on a miss, asks once and returns `None`.
    /// A caller holding the unit's [`ObjectStore`] uses [`Self::resolve_unit`]: the guid alone
    /// cannot name a companion pet or a guardian. A game object is `None` without a query.
    pub(crate) fn resolve(&self, guid_val: u64, commands: &NetCommands) -> Option<&str> {
        self.resolve_unit(guid_val, None, commands)
    }

    /// The name for a unit keyed off its descriptor, as the reference's unit-name branch keys it;
    /// asks once on a miss.
    pub(crate) fn resolve_unit(
        &self,
        guid_val: u64,
        unit: Option<&ObjectStore>,
        commands: &NetCommands,
    ) -> Option<&str> {
        match NameKey::of(guid_val, unit)? {
            NameKey::Pet(pet_number) => self.resolve_pet(pet_number, unit, guid_val, commands),
            key => self.resolve_key(key, guid_val, commands),
        }
    }

    fn resolve_key(&self, key: NameKey, guid_val: u64, commands: &NetCommands) -> Option<&str> {
        match key {
            NameKey::Player(guid_val) => self
                .players
                .get_or_ask(guid_val, || {
                    debug!("names: asking player name (guid {guid_val})");
                    let _ = commands.0.send(ClientCommand::NameQuery { guid: guid_val });
                })
                .map(String::as_str),
            NameKey::Pet(pet_number) => self.resolve_pet(pet_number, None, guid_val, commands),
            NameKey::Creature(entry) => self.resolve_creature(entry, guid_val, commands),
        }
    }

    /// The answer under `key`, asking once: `None` in flight, `Some(None)` for an empty answer.
    pub(crate) fn answer(
        &self,
        key: NameKey,
        guid_val: u64,
        commands: &NetCommands,
    ) -> Option<Option<&str>> {
        if let Some(name) = self.resolve_key(key, guid_val, commands) {
            return Some(Some(name));
        }
        let answered = match key {
            NameKey::Player(guid_val) => self.players.answered(guid_val),
            NameKey::Pet(pet_number) => {
                self.pets.answered(pet_number) && !self.pet_dropped(pet_number)
            }
            NameKey::Creature(entry) => self.creatures.answered(entry),
        };
        answered.then_some(None)
    }

    /// A pet name asked once per pet number; an empty answer is cached as negative. A held
    /// `unit`'s name takes the record only under the unit's own name timestamp, else drops it and
    /// asks again (`0x72a1f0`-`0x72a248`).
    fn resolve_pet(
        &self,
        pet_number: u32,
        unit: Option<&ObjectStore>,
        guid: u64,
        commands: &NetCommands,
    ) -> Option<&str> {
        let ask = || {
            debug!("names: asking pet name (pet {pet_number})");
            let _ = commands
                .0
                .send(ClientCommand::PetNameQuery { pet_number, guid });
        };
        if self.pets.get(pet_number).is_none() {
            self.pets.get_or_ask(pet_number, ask);
        } else if self.pet_stamp_differs(pet_number, unit) {
            self.pets.ask_over(pet_number, ask);
        }
        self.cached_pet(pet_number)
    }

    /// Whether the record under `pet_number` was dropped as stale, its new answer on the way.
    fn pet_dropped(&self, pet_number: u32) -> bool {
        self.pets.get(pet_number).is_some() && self.pets.is_pending(pet_number)
    }

    /// Whether `unit`'s name timestamp is not the record's, both raw, an unset one 0.
    fn pet_stamp_differs(&self, pet_number: u32, unit: Option<&ObjectStore>) -> bool {
        unit.is_some_and(|unit| {
            self.pet_stamps.get(&pet_number).copied().unwrap_or(0)
                != unit.0.unit_pet_name_timestamp().unwrap_or(0)
        })
    }

    /// The name for a creature template `entry`; `guid` is 0 when no spawn is known, since the
    /// server answers by entry alone.
    pub(crate) fn resolve_creature(
        &self,
        entry: u32,
        guid: u64,
        commands: &NetCommands,
    ) -> Option<&str> {
        self.creatures
            .get_or_ask(entry, || {
                debug!("names: asking creature name (entry {entry})");
                let _ = commands
                    .0
                    .send(ClientCommand::CreatureQuery { entry, guid });
            })
            .map(|r| r.name.as_str())
    }

    /// The cached name for `guid`, with no query on a miss.
    pub(crate) fn peek(&self, guid_val: u64) -> Option<&str> {
        self.peek_unit(guid_val, None)
    }

    /// The cached name for a unit keyed off its descriptor, with no query on a miss.
    pub(crate) fn peek_unit(&self, guid_val: u64, unit: Option<&ObjectStore>) -> Option<&str> {
        match NameKey::of(guid_val, unit)? {
            NameKey::Player(guid_val) => self.players.get(guid_val).map(String::as_str),
            NameKey::Pet(pet_number) if self.pet_stamp_differs(pet_number, unit) => None,
            NameKey::Pet(pet_number) => self.cached_pet(pet_number),
            NameKey::Creature(entry) => self.creatures.get(entry).map(|r| r.name.as_str()),
        }
    }

    /// Record a player-name answer; an empty name is a negative answer. `traits` is `None` for a
    /// name learned without `SMSG_NAME_QUERY_RESPONSE`, and then clears any traits filed for the
    /// guid, since they belonged to the name being replaced.
    pub(crate) fn insert_player(&mut self, guid: u64, name: String, traits: Option<(u8, u8, u8)>) {
        match traits.filter(|_| !name.is_empty()) {
            Some(t) => self.player_traits.insert(guid, t),
            None => self.player_traits.remove(&guid),
        };
        self.player_realms.remove(&guid);
        self.players
            .insert(guid, (!name.is_empty()).then_some(name));
        self.generation = self.generation.wrapping_add(1);
    }

    /// Whether the name cache answered that the server does not know `guid`.
    pub(crate) fn answered_unknown(&self, guid: u64) -> bool {
        self.players.answered_unknown(guid)
    }

    /// The player record by name, without case (`0x4fb580`'s first leg, the cache's reverse
    /// lookup by name).
    pub(crate) fn player_guid_named(&self, name: &str) -> Option<u64> {
        self.players
            .iter()
            .find(|(_, n)| {
                n.as_deref().is_some_and(|n| {
                    benilla_ui::script::cmp_utf8i(n, name) == std::cmp::Ordering::Equal
                })
            })
            .map(|(g, _)| *g)
    }

    /// The player name `guid` holds, never asking: a record lookup with no callback (`0x67d7ae`).
    pub(crate) fn cached_player(&self, guid: u64) -> Option<&str> {
        self.players.get(guid).map(String::as_str)
    }

    /// The pet name held under `pet_number`, never asking.
    pub(crate) fn cached_pet(&self, pet_number: u32) -> Option<&str> {
        if self.pet_dropped(pet_number) {
            return None;
        }
        self.pets.get(pet_number).map(String::as_str)
    }

    /// The name record `guid` holds, as the VM mirrors it.
    pub(crate) fn player_record(&self, guid: u64) -> Option<benilla_ui::script::NameRecord> {
        let name = self.players.get(guid)?.clone();
        let traits = self.player_traits(guid);
        Some(benilla_ui::script::NameRecord {
            name,
            realm: self.player_realms.get(&guid).cloned().unwrap_or_default(),
            class: traits.and_then(|t| crate::runtime::locale_names::class_names(t.1)),
            race: traits.and_then(|t| crate::runtime::locale_names::race_names(t.0)),
            gender: traits.map_or(0, |t| t.2),
        })
    }

    /// The reference's world-session wipe: every record cache whose persistence byte `[cache+0x39]`
    /// is 0 is cleared, which is `'WNAM'` (player names), `'WGLD'`, `'WPNM'` (pet names) and
    /// `'WPTN'`. Called at world entry, before the login seeds our own name.
    pub(crate) fn clear_world_session(&mut self) {
        self.players.clear();
        self.player_traits.clear();
        self.player_realms.clear();
        self.pets.clear();
        self.pet_stamps.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    /// The landed-answer counter.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// `(race, class, gender)` for a player guid the name query has answered for.
    pub(crate) fn player_traits(&self, guid: u64) -> Option<(u8, u8, u8)> {
        self.player_traits.get(&guid).copied()
    }

    /// Record a pet-name answer, keyed by pet number; an empty name is a negative answer, which the
    /// reference's cache denies rather than caching (`0x635365`).
    pub(crate) fn insert_pet(&mut self, pet_number: u32, name: String) {
        // A denied re-ask leaves no record, so the next read asks (`0x635365` -> `0x67a840`).
        let reasked = self.pet_dropped(pet_number);
        self.pet_stamps.remove(&pet_number);
        if reasked && name.is_empty() {
            self.pets.evict(pet_number);
        } else {
            self.pets
                .insert(pet_number, (!name.is_empty()).then_some(name));
        }
        self.generation = self.generation.wrapping_add(1);
    }

    /// Files the answer's name timestamp after [`Self::insert_pet`].
    pub(crate) fn set_pet_stamp(&mut self, pet_number: u32, stamp: u32) {
        self.pet_stamps.insert(pet_number, stamp);
    }

    /// Whether a combat-log read may not take the held record: the held pet's name timestamp
    /// differs, or no unit is held on a first ask (`0x74f7de`-`0x74f7f9`).
    pub(crate) fn pet_record_stale(
        &self,
        pet_number: u32,
        unit: Option<&ObjectStore>,
        first_ask: bool,
    ) -> bool {
        self.cached_pet(pet_number).is_some()
            && match unit {
                Some(_) => self.pet_stamp_differs(pet_number, unit),
                None => first_ask,
            }
    }

    /// Drop a stale record and ask again, once however many reads found it (`0x74f80d`, `0x74f823`).
    pub(crate) fn reask_pet(&mut self, pet_number: u32, guid: u64, commands: &NetCommands) {
        if self.cached_pet(pet_number).is_none() {
            return;
        }
        self.pets.ask_over(pet_number, || {
            let _ = commands
                .0
                .send(ClientCommand::PetNameQuery { pet_number, guid });
        });
        self.generation = self.generation.wrapping_add(1);
    }

    /// Forget a pet's name and its in-flight mark so the next resolve asks again: a rename
    /// arrives only as a bumped `UNIT_FIELD_PET_NAME_TIMESTAMP`, never as the name.
    pub(crate) fn forget_pet(&mut self, pet_number: u32) {
        // Already dropped and asked: evicting would let the next read ask twice.
        if self.pet_dropped(pet_number) {
            return;
        }
        self.pets.evict(pet_number);
        self.generation = self.generation.wrapping_add(1);
    }

    /// Record a creature-name answer; `None` is an unknown entry.
    pub(crate) fn insert_creature(&mut self, entry: u32, record: Option<CreatureRecord>) {
        self.creatures.insert(entry, record);
        self.generation = self.generation.wrapping_add(1);
    }

    /// The cached subname, the title line under a creature's name.
    pub(crate) fn creature_subname(&self, entry: u32) -> Option<&str> {
        self.creatures.get(entry)?.subname.as_deref()
    }

    /// The cached template record. Key it by the descriptor's `OBJECT_FIELD_ENTRY`, never the
    /// guid's entry slot, as the reference does. On `None` each consumer picks its own default as
    /// the reference's getters do: `DO_NOT_PLAY_WOUND_ANIM` fails open.
    pub(crate) fn creature_record(&self, entry: u32) -> Option<&CreatureRecord> {
        self.creatures.get(entry)
    }

    /// The cached `CreatureType.dbc` id; the TAB-target scan treats `None` as targetable.
    pub(crate) fn creature_type(&self, entry: u32) -> Option<u32> {
        Some(self.creatures.get(entry)?.creature_type)
    }

    /// Forget the in-flight asks a disconnect may have dropped; player and creature names stay,
    /// pet names go with the spawns they named.
    pub(crate) fn clear_pending(&mut self) {
        self.players.clear_pending();
        self.creatures.clear_pending();
        self.pets.clear();
        self.pet_stamps.clear();
    }
}

/// `creaturecache.wdb`: the templates; player and pet names never touch disk.
impl crate::runtime::wdb::Persisted for NameCache {
    fn drop_persisted(&mut self) {
        self.creatures.clear();
        self.generation = self.generation.wrapping_add(1);
    }
}

impl benilla_session::query_cache::AskOnce for NameCache {
    fn clear_pending(&mut self) {
        NameCache::clear_pending(self);
    }
}

/// The name a status-3 answer caches (`0x635849`).
pub(crate) const PLACEHOLDER_NAME: &str = "?";

impl NameCache {
    /// A name query answered with no name (`0x635817`). A retry asks again while the ask is still
    /// in flight (`0x67a360`); a placeholder caches `"?"`; a deny caches the negative answer, where
    /// the reference drops the pending record so a later lookup asks again (`0x67a2d0`): names
    /// here are polled every frame, so that would ask every frame.
    pub(crate) fn player_name_miss(
        &mut self,
        guid: u64,
        miss: benilla_protocol::messages::NameQueryMiss,
        commands: &NetCommands,
    ) {
        use benilla_protocol::messages::NameQueryMiss as M;
        debug!("names: player {guid:#x} answered {miss:?}");
        match miss {
            M::Retry => {
                if self.players.is_pending(guid) {
                    let _ = commands.0.send(ClientCommand::NameQuery { guid });
                }
            }
            M::Placeholder => self.insert_player(guid, PLACEHOLDER_NAME.into(), None),
            M::Deny => self.insert_player(guid, String::new(), None),
        }
    }

    /// Drop a player's cached name and traits so the next resolve re-asks: the reference's
    /// remove-by-key for `SMSG_INVALIDATE_PLAYER`.
    pub(crate) fn invalidate_player(&mut self, guid: u64) {
        self.players.evict(guid);
        self.player_traits.remove(&guid);
        self.player_realms.remove(&guid);
        self.generation = self.generation.wrapping_add(1);
    }

    /// Files the answer's realm after [`Self::insert_player`]; an empty one is our own realm,
    /// dropping any realm stored by an earlier answer (`0x72d7c4`, `0x4fd220`).
    pub(crate) fn set_player_realm(&mut self, guid: u64, realm: String) {
        if realm.is_empty() {
            self.player_realms.remove(&guid);
        } else {
            self.player_realms.insert(guid, realm);
        }
    }

    /// The realm a player from another realm answered with; none for our own.
    pub(crate) fn player_realm(&self, guid: u64) -> Option<&str> {
        self.player_realms.get(&guid).map(String::as_str)
    }

    /// A player's full name off the name record (`0x67d770`), asked on a miss and again after a deny (`0x67a2d0`).
    pub(crate) fn full_name_record(&self, guid: u64, commands: &NetCommands) -> Option<String> {
        if self.players.answered_unknown(guid) {
            self.players.ask_again(guid, || {
                let _ = commands.0.send(ClientCommand::NameQuery { guid });
            });
            return None;
        }
        self.full_name(guid, commands)
    }

    /// A player's or pet's name record as the chat add asks it with its callback (`0x67d770`,
    /// `0x67ea30`): a denied answer left no record (`0x67a2d0` deletes it), so a guid denied before
    /// is asked again and waits on the new answer.
    pub(crate) fn chat_record(&self, guid: u64, commands: &NetCommands) -> Option<&str> {
        match NameKey::of(guid, None)? {
            NameKey::Player(g) => {
                self.players.ask_again(g, || {
                    let _ = commands.0.send(ClientCommand::NameQuery { guid: g });
                });
                self.resolve(g, commands)
            }
            NameKey::Pet(n) => {
                self.pets.ask_again(n, || {
                    let _ = commands.0.send(ClientCommand::PetNameQuery {
                        pet_number: n,
                        guid,
                    });
                });
                self.resolve_pet(n, None, guid, commands)
            }
            NameKey::Creature(_) => None,
        }
    }

    /// Whether a player's or pet's guid was answered denied: `0x67a2d0` runs the record's
    /// callbacks with no record, and the chat callback drops the lines naming it (`0x503e5c`).
    pub(crate) fn chat_denied(&self, guid: u64) -> bool {
        match NameKey::of(guid, None) {
            Some(NameKey::Player(g)) => self.players.answered_unknown(g),
            Some(NameKey::Pet(n)) => self.pets.answered_unknown(n),
            _ => false,
        }
    }

    /// The sender name the chat add reads off a cached player record (`0x509e6a` -> `0x4fd220`):
    /// `name-realm` when the record holds a realm, else the bare name.
    pub(crate) fn peek_full_name(&self, guid: u64) -> Option<String> {
        let name = self.players.get(guid)?;
        Some(match self.player_realms.get(&guid) {
            Some(realm) => format!("{name}-{realm}"),
            None => name.clone(),
        })
    }

    /// A player's name as the reference's realm-aware callers format it: `name-realm` when the
    /// record holds a realm (`"%s-%s"`, `0x54b58a`), else the bare name. Asks once on a miss.
    pub(crate) fn full_name(&self, guid: u64, commands: &NetCommands) -> Option<String> {
        let name = self.resolve(guid, commands)?;
        Some(match self.player_realms.get(&guid) {
            Some(realm) => format!("{name}-{realm}"),
            None => name.to_string(),
        })
    }
}

/// A record's answer (`found`), placeholder or denial: its list taken whole and run head to tail (`0x680d03`-`0x680d2c`, `0x67a322`), each callback a step of its own so what it raises fires before the next runs.
pub(crate) fn run_waits(world: &mut World, key: NameKey, found: bool) {
    let Some(waits) = world
        .get_resource_mut::<NameWaits>()
        .map(|mut w| w.take(key))
    else {
        return;
    };
    match world.get_resource_mut::<crate::ui_host::script::live::UiEvents>() {
        Some(mut ui) => {
            for wait in waits {
                ui.world(move |world| name_callback(world, key, found, wait));
            }
        }
        None => {
            for wait in waits {
                name_callback(world, key, found, wait);
            }
        }
    }
}

/// [`run_waits`] with every callback run inline, found when the record holds a name: a test's answer outside a handler.
#[cfg(test)]
pub(crate) fn run_waits_now(world: &mut World, key: NameKey) {
    let found = match key {
        NameKey::Player(guid) => world
            .get_resource::<NameCache>()
            .is_some_and(|n| n.peek(guid).is_some()),
        NameKey::Pet(_) | NameKey::Creature(_) => true,
    };
    let waits = world
        .get_resource_mut::<NameWaits>()
        .map(|mut w| w.take(key))
        .unwrap_or_default();
    for wait in waits {
        name_callback(world, key, found, wait);
    }
}

/// A player name answer cached and its record's list run inline, as the answer's handlers do: a test's answer outside a handler.
#[cfg(test)]
pub(crate) fn answer_now(world: &mut World, ev: &benilla_protocol::SessionEvent) {
    use benilla_protocol::messages::NameQueryMiss;
    use benilla_protocol::SessionEvent;
    let (guid, name) = match ev {
        SessionEvent::PlayerName { guid, name, .. } => (*guid, name.clone()),
        SessionEvent::PlayerNameMiss {
            miss: NameQueryMiss::Retry,
            ..
        } => return,
        SessionEvent::PlayerNameMiss {
            guid,
            miss: NameQueryMiss::Placeholder,
        } => (*guid, PLACEHOLDER_NAME.to_string()),
        SessionEvent::PlayerNameMiss { guid, .. } => (*guid, String::new()),
        _ => return,
    };
    world
        .resource_mut::<NameCache>()
        .insert_player(guid, name, None);
    run_waits_now(world, NameKey::Player(guid));
}

/// One callback on `key`'s record, called with its parameter and the found flag (`0x680d2c`).
fn name_callback(world: &mut World, key: NameKey, found: bool, wait: NameWait) {
    let guid = match key {
        NameKey::Player(guid) => guid,
        NameKey::Pet(_) | NameKey::Creature(_) => 0,
    };
    match wait {
        NameWait::Chat(wait) => crate::frames::chat::name_callback(world, key, wait),
        NameWait::GuildBank(callback) => {
            crate::frames::guild_bank::record_callback(world, callback)
        }
        NameWait::ItemText(item) => crate::frames::item_text::name_callback(world, guid, item),
        NameWait::Achievement(tooltip) => {
            crate::frames::achievement::name_callback(world, tooltip, found);
        }
        NameWait::Party(wait) => crate::frames::party::net::name_callback(world, guid, found, wait),
        NameWait::Social(wait) => {
            crate::frames::social::net::name_callback(world, guid, found, wait)
        }
        NameWait::Lfg => crate::frames::lfg::name_landed(world, guid),
        NameWait::LevelGrant => crate::frames::notices::grant_callback(world, guid, found),
        NameWait::GrantRefusal(code) => {
            crate::frames::notices::refusal_callback(world, guid, found, code);
        }
        NameWait::PlayerInfo => crate::frames::unit::player::player_info_landed(world, guid, found),
        NameWait::Corpse => crate::frames::tooltip::corpse_name_landed(world, found),
        NameWait::GuildEventLog => crate::frames::guild::event_log_callback(world),
        NameWait::CombatLog(wait) => crate::spell::combat_log::record_landed(world, wait),
        NameWait::Resurrect => crate::player::death::resurrect_name_callback(world, guid, found),
        NameWait::Auction(list) => crate::frames::auction::name_callback(world, list, found),
        NameWait::BattlefieldPlayer { joined } => {
            crate::frames::battlefield::player_name_callback(world, guid, joined);
        }
        NameWait::BattlefieldPosition => {
            crate::frames::battlefield_positions::name_callback(world);
        }
        NameWait::BattlefieldScore => crate::frames::battlefield_score::name_callback(world, guid),
        NameWait::MasterLoot => crate::frames::loot::candidate_name_callback(world, found),
        NameWait::RollLine(line_id) => {
            crate::frames::loot_roll::name_callback(world, line_id, found)
        }
        NameWait::Mail(callback) => crate::frames::mail::name_callback(world, callback, found),
        NameWait::Petition => crate::frames::petition::name_callback(world, guid),
        NameWait::TradeLine(line) => crate::frames::trade::name_callback(world, guid, line, found),
        NameWait::Summon => crate::frames::summon::name_callback(world, guid, found),
        NameWait::Totem(unit_guid) => crate::frames::totem::name_callback(world, unit_guid, found),
        NameWait::Stable(callback) => {
            crate::frames::stable::creature_callback(world, callback, found)
        }
        NameWait::QuestLog => crate::frames::quest_log::creature_record_landed(world, found),
        NameWait::ItemTooltip(tooltip) => {
            if found {
                crate::ui_host::script::live::with_live_world(world, |s| {
                    s.item_creator_callback(tooltip);
                });
            }
        }
        NameWait::QuestTooltip(tooltip) => {
            if found {
                crate::ui_host::script::live::with_live_world(world, |s| {
                    s.quest_tooltip_callback(tooltip);
                });
            }
        }
        NameWait::Companion => {
            if let NameKey::Creature(entry) = key {
                crate::frames::companion::creature_callback(world, entry, found);
            }
        }
        NameWait::TradeSkillLink(id) => {
            crate::frames::tradeskill::link_name_callback(world, id, found)
        }
    }
}

/// The three name-query answers and `SMSG_INVALIDATE_PLAYER`.
pub(crate) mod net {
    use benilla_protocol::{SessionEvent, SessionEventKind};
    use bevy::prelude::*;

    use super::{CreatureRecord, NameCache};
    use crate::net::NetHandlerApp;
    use benilla_session::net::NetCommands;

    /// Register the five handlers.
    pub(crate) fn register(app: &mut App) {
        use SessionEventKind as K;
        app.net_handler(K::PlayerName, on_player_name)
            .net_handler(K::PlayerNameMiss, on_player_name_miss)
            .net_handler(K::PetName, on_pet_name)
            .net_handler(K::CreatureName, on_creature_name)
            .net_handler(K::InvalidatePlayer, on_invalidate_player)
            .net_handler(K::Disconnected, on_session_end);
    }

    fn on_session_end(In(_): In<SessionEvent>, mut waits: Option<ResMut<super::NameWaits>>) {
        if let Some(waits) = waits.as_deref_mut() {
            // The disconnect drops every in-flight query with the socket, and their callbacks with them.
            waits.clear();
        }
    }

    pub(crate) fn on_player_name(
        In(ev): In<SessionEvent>,
        mut names: ResMut<NameCache>,
        mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    ) {
        if let SessionEvent::PlayerName {
            guid,
            name,
            realm,
            race,
            class,
            gender,
            declensions,
        } = ev
        {
            // The name cache keeps the declined forms the `|3` rule reads (`0x6357d0`).
            benilla_ui::declension::set_name_forms(
                benilla_ui::declension::NameKind::Player,
                &name,
                declensions,
            );
            player_name(guid, name, race, class, gender, &mut names);
            names.set_player_realm(guid, realm);
            let key = super::NameKey::Player(guid);
            // The record's list, every module's callbacks in link order, each told found (`0x680d03`-`0x680d2c`).
            ui.world(move |world| super::run_waits(world, key, true));
            // The held unit's own callback (`0x728ca0`), its tooltip leg, and the calendar's (`0x5b78d0`, `0x5f1b10`): their lookups link none here, so they run after the list.
            ui.world(move |world| crate::frames::tooltip::unit_name_landed(world, guid));
            ui.world(move |world| crate::frames::calendar::name_landed(world, guid));
        }
    }

    pub(crate) fn on_player_name_miss(
        In(ev): In<SessionEvent>,
        mut names: ResMut<NameCache>,
        commands: Res<NetCommands>,
        mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    ) {
        if let SessionEvent::PlayerNameMiss { guid, miss } = ev {
            names.player_name_miss(guid, miss, &commands);
            // A placeholder or a denial ends the ask, its callbacks told (`0x635849`, `0x63583f`); a retry runs none (`0x67a360`).
            if miss != benilla_protocol::messages::NameQueryMiss::Retry {
                // A placeholder is added as a record, its callbacks told found (`0x680d21`); a denial runs the list not found (`0x67a322`).
                let named = miss == benilla_protocol::messages::NameQueryMiss::Placeholder;
                let key = super::NameKey::Player(guid);
                ui.world(move |world| super::run_waits(world, key, named));
                if named {
                    ui.world(move |world| crate::frames::tooltip::unit_name_landed(world, guid));
                }
                ui.world(move |world| crate::frames::calendar::name_landed(world, guid));
            }
        }
    }

    fn on_pet_name(
        In(ev): In<SessionEvent>,
        mut names: ResMut<NameCache>,
        mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    ) {
        if let SessionEvent::PetName {
            pet_number,
            name,
            name_timestamp,
            declensions,
        } = ev
        {
            // The pet-name cache keeps the declined forms the `|3` rule reads (`0x6352c0`).
            benilla_ui::declension::set_name_forms(
                benilla_ui::declension::NameKind::Pet,
                &name,
                declensions,
            );
            let found = !name.is_empty();
            pet_name(pet_number, name, name_timestamp, &mut names);
            // The pet record's list, the chat's and the combat log's callbacks in link order (`0x680d03`-`0x680d2c`).
            let key = super::NameKey::Pet(pet_number);
            ui.world(move |world| super::run_waits(world, key, found));
        }
    }

    fn on_creature_name(
        In(ev): In<SessionEvent>,
        mut names: ResMut<NameCache>,
        mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
    ) {
        if let SessionEvent::CreatureName {
            entry,
            name,
            subname,
            cursor_name,
            creature_type,
            pet_family,
            rank,
            type_flags,
            display_id,
            other_display_ids,
            civilian,
            racial_leader,
            modifiers,
            kill_credits,
            quest_items,
            movement_id,
        } = ev
        {
            let found = name.is_some();
            creature_name(
                entry,
                name,
                subname,
                cursor_name,
                creature_type,
                pet_family,
                rank,
                type_flags,
                civilian,
                racial_leader,
                ((display_id, other_display_ids), modifiers, movement_id),
                (kill_credits, quest_items),
                &mut names,
            );
            // The asking units' callback on the record (`0x72cde0`), its tooltip leg; a unit's lookup links none here, so it runs ahead of the list as before.
            ui.world(move |world| crate::frames::tooltip::creature_landed(world, entry));
            // The record's list, the combat log's and the mail's callbacks in link order (`0x680d03`-`0x680d2c`).
            let key = super::NameKey::Creature(entry);
            ui.world(move |world| super::run_waits(world, key, found));
        }
    }

    fn on_invalidate_player(
        In(ev): In<SessionEvent>,
        mut names: ResMut<NameCache>,
        commands: Res<NetCommands>,
    ) {
        if let SessionEvent::InvalidatePlayer { guid } = ev {
            invalidate_player(guid, &mut names, &commands);
        }
    }

    /// `SMSG_NAME_QUERY_RESPONSE`: the name plus race, class and gender.
    fn player_name(
        guid: u64,
        name: String,
        race: u32,
        class: u32,
        gender: u32,
        names: &mut NameCache,
    ) {
        names.insert_player(guid, name, Some((race as u8, class as u8, gender as u8)));
    }

    /// `SMSG_PET_NAME_QUERY_RESPONSE`, keyed by pet number.
    fn pet_name(pet_number: u32, name: String, stamp: u32, names: &mut NameCache) {
        names.insert_pet(pet_number, name);
        names.set_pet_stamp(pet_number, stamp);
    }

    /// `SMSG_INVALIDATE_PLAYER`, which vmangos sends after a rename (`CharacterHandler.cpp:839`):
    /// the reference's eviction in a name cache with no TTL; its other, an empty-name answer, is a
    /// cached negative here.
    /// A guild guid is the guild cache's (`0x635442`). The autocomplete refresh reads the name
    /// back at once, which re-asks it (`0x57b5fe`).
    fn invalidate_player(guid: u64, names: &mut NameCache, commands: &NetCommands) {
        if benilla_protocol::guid::is_guild(guid) {
            return;
        }
        debug!("net: invalidating cached name for player {guid:#x}");
        names.invalidate_player(guid);
        let _ = names.resolve(guid, commands);
    }

    /// `SMSG_CREATURE_QUERY_RESPONSE`; a `None` name is the server's "no such entry".
    fn creature_name(
        entry: u32,
        name: Option<String>,
        subname: Option<String>,
        cursor_name: Option<String>,
        creature_type: Option<u32>,
        pet_family: u32,
        rank: u32,
        type_flags: u32,
        civilian: bool,
        racial_leader: bool,
        ((display_id, other_display_ids), (health_modifier, power_modifier), movement_id): (
            (u32, [u32; 3]),
            (f32, f32),
            u32,
        ),
        (kill_credits, quest_items): ([u32; 2], [u32; 6]),
        names: &mut NameCache,
    ) {
        names.insert_creature(
            entry,
            name.map(|n| CreatureRecord {
                name: n,
                subname,
                cursor_name,
                creature_type: creature_type.unwrap_or(0),
                pet_family,
                rank,
                type_flags,
                civilian,
                racial_leader,
                display_id,
                other_display_ids,
                health_modifier,
                power_modifier,
                kill_credits,
                quest_items,
                movement_id,
            }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::TryRecvError;

    /// Compose a guid the way the server does: `counter | (entry << 24) | (high << 48)`.
    fn compose(high: u16, entry: u32, counter: u32) -> u64 {
        u64::from(counter) | (u64::from(entry) << 24) | (u64::from(high) << 48)
    }

    fn commands() -> (NetCommands, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        (NetCommands(tx), rx)
    }

    /// An ask must not move the counter, or an outstanding query would hold every gated feed open.
    #[test]
    fn the_generation_counts_landings_never_asks() {
        let (cmds, _rx) = commands();
        let mut cache = NameCache::default();
        let g0 = cache.generation();

        let player = compose(0, 0, 7);
        assert_eq!(cache.resolve(player, &cmds), None);
        assert_eq!(
            cache.generation(),
            g0,
            "the miss asked, and asking is not a landing"
        );

        cache.insert_player(player, "Benilla".into(), None);
        let landed = cache.generation();
        assert_ne!(g0, landed, "the answer landing is the edge");

        assert_eq!(cache.resolve(player, &cmds), Some("Benilla"));
        assert_eq!(cache.generation(), landed, "a cache hit moves nothing");

        cache.insert_pet(137, "Voidwalker".into());
        let pet = cache.generation();
        assert_ne!(landed, pet);
        cache.forget_pet(137);
        assert_ne!(
            pet,
            cache.generation(),
            "the rename eviction is a landing-shaped edge"
        );
    }

    /// A summoned pet asks `CMSG_PET_NAME_QUERY` by the pet number in its guid; its entry slot
    /// names no creature template.
    #[test]
    fn a_pet_asks_the_pet_query_not_the_creature_query() {
        let (cmds, rx) = commands();
        let mut cache = NameCache::default();
        let voidwalker = compose(guid::HIGH_PET, 137, 9);

        assert_eq!(cache.resolve(voidwalker, &cmds), None);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::PetNameQuery {
                pet_number: 137,
                ..
            })
        ));
        assert_eq!(cache.resolve(voidwalker, &cmds), None);
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));

        cache.insert_pet(137, "Voidwalker".into());
        assert_eq!(cache.resolve(voidwalker, &cmds), Some("Voidwalker"));
        assert_eq!(cache.peek(voidwalker), Some("Voidwalker"));
        // Pet names are per-spawn, so a disconnect drops them.
        cache.clear_pending();
        assert_eq!(cache.peek(voidwalker), None);
    }

    /// An empty answer is a negative (the cache's deny, `0x635365`): no `""` name, no re-ask.
    #[test]
    fn an_empty_pet_name_is_a_negative_answer() {
        let (cmds, rx) = commands();
        let mut cache = NameCache::default();
        let voidwalker = compose(guid::HIGH_PET, 137, 9);

        assert_eq!(cache.resolve(voidwalker, &cmds), None);
        assert!(rx.try_recv().is_ok());
        cache.insert_pet(137, String::new());

        assert_eq!(cache.peek(voidwalker), None);
        assert_eq!(
            cache.answer(NameKey::Pet(137), voidwalker, &cmds),
            Some(None)
        );
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    }

    /// A stable list seeds the same `(pet_number, name)` pair the pet-name query answers, so an
    /// unstabled pet is named on arrival: `PetStable.lua:163` stores `UnitName("pet")` unguarded
    /// and `:178` hands it to `GameTooltip:SetText`, which raises on nil. vmangos packs the pet
    /// number into the guid's entry slot (`Pet.cpp:2250`).
    #[test]
    fn a_stable_list_names_the_pet_before_it_is_ever_summoned() {
        let (cmds, rx) = commands();
        let cache = NameCache::default();
        let rex = compose(guid::HIGH_PET, 7, 42);

        assert_eq!(cache.resolve(rex, &cmds), None);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::PetNameQuery { pet_number: 7, .. })
        ));

        let mut warm = NameCache::default();
        warm.insert_pet(7, "Rex".into());
        assert_eq!(warm.resolve(rex, &cmds), Some("Rex"));
        assert!(
            matches!(rx.try_recv(), Err(TryRecvError::Empty)),
            "a seeded pet must not re-ask"
        );
    }

    /// The reference's world-session wipe clears the stores whose `[cache+0x39]` byte is 0.
    #[test]
    fn world_entry_clears_the_identities_and_keeps_the_templates() {
        let (cmds, rx) = commands();
        let mut cache = NameCache::default();
        cache.insert_player(0x11, "Moamtester".into(), Some((1, 2, 0)));
        cache.insert_pet(7, "Rex".into());
        cache.insert_creature(69, None);

        cache.clear_world_session();

        assert_eq!(cache.peek(0x11), None);
        assert_eq!(cache.player_traits(0x11), None);
        assert!(
            cache.creatures.answered(69),
            "templates outlive the world session"
        );
        // The in-flight marks went too.
        assert_eq!(cache.resolve(0x11, &cmds), None);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::NameQuery { guid: 0x11 })
        ));
    }

    /// `"%s-%s"` (`0x54b58a`): a realm from the answer suffixes the name, an empty one does not,
    /// and a name learned otherwise drops the old realm.
    #[test]
    fn the_full_name_carries_the_answers_realm() {
        let (cmds, _rx) = commands();
        let mut cache = NameCache::default();
        cache.insert_player(0x11, "Moamtester".into(), Some((1, 2, 0)));
        cache.set_player_realm(0x11, String::new());
        assert_eq!(cache.full_name(0x11, &cmds).as_deref(), Some("Moamtester"));
        cache.insert_player(0x12, "Aldric".into(), Some((1, 2, 0)));
        cache.set_player_realm(0x12, "Icecrown".into());
        assert_eq!(
            cache.full_name(0x12, &cmds).as_deref(),
            Some("Aldric-Icecrown")
        );
        cache.insert_player(0x12, "Aldric".into(), None);
        assert_eq!(cache.full_name(0x12, &cmds).as_deref(), Some("Aldric"));
        // A later name answer with an empty realm clears a stored realm (`0x72d7c4`, `0x4fd220`).
        cache.set_player_realm(0x12, "Icecrown".into());
        assert_eq!(cache.player_realm(0x12), Some("Icecrown"));
        cache.set_player_realm(0x12, String::new());
        assert_eq!(cache.player_realm(0x12), None);
        assert_eq!(cache.full_name(0x12, &cmds).as_deref(), Some("Aldric"));
        assert_eq!(
            cache.full_name(0x13, &cmds),
            None,
            "unknown: asked, not named"
        );
    }

    #[test]
    fn a_name_replaced_without_traits_does_not_keep_the_old_ones() {
        let mut cache = NameCache::default();
        cache.insert_player(0x7, "Moamtester".into(), Some((1, 1, 0)));
        cache.insert_player(0x7, "Corances".into(), None);
        assert_eq!(cache.player_traits(0x7), None);
    }

    #[test]
    fn invalidating_a_player_makes_the_next_resolve_ask_again() {
        let (cmds, rx) = commands();
        let mut cache = NameCache::default();
        cache.insert_player(0x11, "Aldric".into(), Some((1, 2, 0)));
        assert_eq!(cache.resolve(0x11, &cmds), Some("Aldric"));
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)), "no ask");

        let before = cache.generation();
        cache.invalidate_player(0x11);
        assert!(
            cache.generation() != before,
            "an eviction is a landed change"
        );
        assert_eq!(
            cache.player_traits(0x11),
            None,
            "the traits go with the name"
        );

        assert_eq!(cache.resolve(0x11, &cmds), None);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::NameQuery { guid: 0x11 })
        ));
    }

    /// The three no-name answers: a retry re-sends while in flight, a placeholder names the guid
    /// `"?"`, a deny answers unknown and asks no more.
    #[test]
    fn a_name_miss_retries_names_a_placeholder_or_denies() {
        use benilla_protocol::messages::NameQueryMiss;

        let (cmds, rx) = commands();
        let mut cache = NameCache::default();
        assert_eq!(cache.resolve(0x11, &cmds), None);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::NameQuery { guid: 0x11 })
        ));

        cache.player_name_miss(0x11, NameQueryMiss::Retry, &cmds);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::NameQuery { guid: 0x11 })
        ));
        cache.player_name_miss(0x12, NameQueryMiss::Retry, &cmds);
        assert!(
            matches!(rx.try_recv(), Err(TryRecvError::Empty)),
            "nothing in flight for 0x12: no retry"
        );

        cache.player_name_miss(0x11, NameQueryMiss::Placeholder, &cmds);
        assert_eq!(cache.resolve(0x11, &cmds), Some("?"));

        assert_eq!(cache.resolve(0x13, &cmds), None);
        let _ = rx.try_recv();
        cache.player_name_miss(0x13, NameQueryMiss::Deny, &cmds);
        assert_eq!(cache.answer(NameKey::Player(0x13), 0x13, &cmds), Some(None));
        assert!(
            matches!(rx.try_recv(), Err(TryRecvError::Empty)),
            "a denied guid is not asked again"
        );
    }

    #[test]
    fn creature_miss_queries_once_then_serves_the_answer() {
        let (cmds, rx) = commands();
        let mut cache = NameCache::default();
        let wolf_a = compose(guid::HIGH_UNIT, 69, 1);
        let wolf_b = compose(guid::HIGH_UNIT, 69, 2);

        assert_eq!(cache.resolve(wolf_a, &cmds), None);
        // Same entry, different spawn: no second query.
        assert_eq!(cache.resolve(wolf_b, &cmds), None);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CreatureQuery { entry: 69, .. })
        ));
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));

        cache.insert_creature(
            69,
            Some(CreatureRecord {
                cursor_name: None,
                name: "Young Wolf".into(),
                subname: None,
                creature_type: 0,
                pet_family: 0,
                rank: 0,
                type_flags: 0,
                civilian: false,
                racial_leader: false,
                display_id: 0,
                ..Default::default()
            }),
        );
        assert_eq!(cache.resolve(wolf_b, &cmds), Some("Young Wolf"));
    }

    #[test]
    fn player_negative_answer_is_cached() {
        let (cmds, rx) = commands();
        let mut cache = NameCache::default();
        let g = compose(guid::HIGH_PLAYER, 0, 7);

        assert_eq!(cache.resolve(g, &cmds), None);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::NameQuery { guid }) if guid == g
        ));
        cache.insert_player(g, String::new(), None); // server: unknown guid
        assert_eq!(cache.resolve(g, &cmds), None);
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn clear_pending_allows_a_reconnect_reask() {
        let (cmds, rx) = commands();
        let mut cache = NameCache::default();
        let g = compose(guid::HIGH_UNIT, 100, 1);

        assert_eq!(cache.resolve(g, &cmds), None);
        let _ = rx.try_recv();
        // A disconnect dropped the answer.
        cache.clear_pending();
        assert_eq!(cache.resolve(g, &cmds), None);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CreatureQuery { entry: 100, .. })
        ));
    }

    /// `OBJECT_FIELD_ENTRY` and `UNIT_FIELD_PETNUMBER`, absolute descriptor indices.
    const ENTRY: u16 = benilla_protocol::field::FIELD_OBJECT_ENTRY;
    const PETNUMBER: u16 = benilla_protocol::field::FIELD_UNIT_PETNUMBER;
    const PET_STAMP: u16 = benilla_protocol::field::FIELD_UNIT_PET_NAME_TIMESTAMP;

    fn unit(fields: &[(u16, u32)]) -> ObjectStore {
        ObjectStore(benilla_protocol::ObjectFields::from_pairs(fields))
    }

    fn record(name: &str) -> CreatureRecord {
        CreatureRecord {
            cursor_name: None,
            name: name.into(),
            subname: None,
            creature_type: 0,
            pet_family: 0,
            rank: 0,
            type_flags: 0,
            civilian: false,
            racial_leader: false,
            display_id: 0,
            ..Default::default()
        }
    }

    /// The reference's unit-name `UNIT_FIELD_PETNUMBER == 0` leg: a vmangos companion pet's guid
    /// holds a pet number the server never answers for (`PetHandler.cpp:190-192`).
    #[test]
    fn a_companion_pet_is_named_by_its_descriptor_entry() {
        let (cmds, rx) = commands();
        let mut cache = NameCache::default();
        let squirrel = compose(guid::HIGH_PET, 5_021, 3);
        let store = unit(&[(ENTRY, 2_671), (PETNUMBER, 0)]);
        cache.insert_creature(2_671, Some(record("Mechanical Squirrel")));

        assert_eq!(
            cache.resolve_unit(squirrel, Some(&store), &cmds),
            Some("Mechanical Squirrel")
        );
        assert_eq!(
            cache.peek_unit(squirrel, Some(&store)),
            Some("Mechanical Squirrel")
        );
        assert!(
            matches!(rx.try_recv(), Err(TryRecvError::Empty)),
            "no pet-name query for a unit whose PETNUMBER is 0"
        );
    }

    #[test]
    fn a_cold_companion_pet_asks_the_creature_query_for_its_entry() {
        let (cmds, rx) = commands();
        let cache = NameCache::default();
        let squirrel = compose(guid::HIGH_PET, 5_021, 3);
        let store = unit(&[(ENTRY, 2_671)]);

        assert_eq!(cache.resolve_unit(squirrel, Some(&store), &cmds), None);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::CreatureQuery { entry: 2_671, guid }) if guid == squirrel
        ));
        assert_eq!(cache.resolve_unit(squirrel, Some(&store), &cmds), None);
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn a_permanent_pet_asks_the_pet_query_for_its_descriptor_number() {
        let (cmds, rx) = commands();
        let mut cache = NameCache::default();
        let rex = compose(guid::HIGH_PET, 7, 42);
        let store = unit(&[(ENTRY, 3_122), (PETNUMBER, 7)]);
        cache.insert_creature(3_122, Some(record("Bloodtalon Taillasher")));

        assert_eq!(cache.resolve_unit(rex, Some(&store), &cmds), None);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::PetNameQuery { pet_number: 7, guid }) if guid == rex
        ));
        cache.insert_pet(7, "Rex".into());
        assert_eq!(cache.resolve_unit(rex, Some(&store), &cmds), Some("Rex"));
        assert_eq!(cache.peek_unit(rex, Some(&store)), Some("Rex"));
    }

    /// A hunter pet numbered 7, its record `"Rex"` under timestamp 100, and the pet under `stamp`.
    fn stamped_pet(stamp: u32) -> (NameCache, u64, ObjectStore) {
        let mut cache = NameCache::default();
        cache.insert_pet(7, "Rex".into());
        cache.set_pet_stamp(7, 100);
        let pet = compose(guid::HIGH_PET, 7, 42);
        (cache, pet, unit(&[(PETNUMBER, 7), (PET_STAMP, stamp)]))
    }

    fn pet_asks(rx: &crossbeam_channel::Receiver<ClientCommand>) -> usize {
        rx.try_iter()
            .filter(|c| matches!(c, ClientCommand::PetNameQuery { pet_number: 7, .. }))
            .count()
    }

    #[test]
    fn a_pet_under_its_records_timestamp_takes_the_name_and_asks_nothing() {
        let (cmds, rx) = commands();
        let (cache, pet, store) = stamped_pet(100);
        assert_eq!(cache.resolve_unit(pet, Some(&store), &cmds), Some("Rex"));
        assert_eq!(cache.peek_unit(pet, Some(&store)), Some("Rex"));
        assert_eq!(pet_asks(&rx), 0);
    }

    #[test]
    fn a_pet_under_another_timestamp_drops_the_record_and_asks_once() {
        let (cmds, rx) = commands();
        let (mut cache, pet, store) = stamped_pet(200);
        assert_eq!(cache.peek_unit(pet, Some(&store)), None);
        assert_eq!(pet_asks(&rx), 0, "a peek asks nothing");

        for _ in 0..3 {
            assert_eq!(cache.resolve_unit(pet, Some(&store), &cmds), None);
        }
        assert_eq!(pet_asks(&rx), 1);
        // The record is gone for every read, a unit's or not.
        assert_eq!(cache.cached_pet(7), None);
        assert_eq!(cache.resolve(pet, &cmds), None);
        assert_eq!(cache.answer(NameKey::Pet(7), pet, &cmds), None);
        // The rename watch arriving after the read does not ask a second time.
        cache.forget_pet(7);
        assert_eq!(cache.resolve_unit(pet, Some(&store), &cmds), None);
        assert_eq!(pet_asks(&rx), 0);

        cache.insert_pet(7, "Fang".into());
        cache.set_pet_stamp(7, 200);
        assert_eq!(cache.resolve_unit(pet, Some(&store), &cmds), Some("Fang"));
        assert_eq!(pet_asks(&rx), 0);
    }

    /// No count of attempts (`0x72a1f9`-`0x72a248`): one ask per answer that is still stale.
    #[test]
    fn a_still_stale_answer_is_asked_again_once() {
        let (cmds, rx) = commands();
        let (mut cache, pet, store) = stamped_pet(200);
        for _ in 0..2 {
            assert_eq!(cache.resolve_unit(pet, Some(&store), &cmds), None);
            assert_eq!(cache.resolve_unit(pet, Some(&store), &cmds), None);
            assert_eq!(pet_asks(&rx), 1);
            cache.insert_pet(7, "Rex".into());
            cache.set_pet_stamp(7, 100);
        }
    }

    #[test]
    fn a_denied_second_ask_leaves_no_record() {
        let (cmds, rx) = commands();
        let (mut cache, pet, store) = stamped_pet(200);
        assert_eq!(cache.resolve_unit(pet, Some(&store), &cmds), None);
        cache.insert_pet(7, String::new());
        assert_eq!(cache.resolve_unit(pet, Some(&store), &cmds), None);
        assert_eq!(pet_asks(&rx), 2);
    }

    /// Both sides compare raw, an unset field and a name with no timestamp both 0.
    #[test]
    fn an_unset_pet_name_timestamp_is_compared_as_zero() {
        let (cmds, rx) = commands();
        let pet = compose(guid::HIGH_PET, 7, 42);
        let unset = unit(&[(PETNUMBER, 7)]);
        let mut cache = NameCache::default();
        cache.insert_pet(7, "Rex".into());
        assert_eq!(cache.resolve_unit(pet, Some(&unset), &cmds), Some("Rex"));
        assert_eq!(pet_asks(&rx), 0);

        cache.set_pet_stamp(7, 100);
        assert_eq!(cache.resolve_unit(pet, Some(&unset), &cmds), None);
        assert_eq!(pet_asks(&rx), 1);
    }

    /// A charmed creature gets a pet number (`SpellAuras.cpp:3248`) and is named under it.
    #[test]
    fn a_charmed_creature_is_named_by_its_pet_number() {
        let (cmds, rx) = commands();
        let cache = NameCache::default();
        let ogre = compose(guid::HIGH_UNIT, 1_000, 9);
        let store = unit(&[(ENTRY, 1_000), (PETNUMBER, 55)]);

        assert_eq!(cache.resolve_unit(ogre, Some(&store), &cmds), None);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::PetNameQuery { pet_number: 55, .. })
        ));
    }

    /// A `0xF150` vehicle is a creature: 12340's unit name (`0x72a000`) reads the descriptor, and
    /// `0x60e6a0`-`0x60e6b6` take `0xF130` and `0xF150` alike as creature guids.
    #[test]
    fn a_vehicle_guid_is_named_by_its_creature_record() {
        let (cmds, rx) = commands();
        let mut cache = NameCache::default();
        let drake = compose(guid::HIGH_VEHICLE, 29_708, 4_242);
        let store = unit(&[(ENTRY, 29_708), (PETNUMBER, 0)]);
        cache.insert_creature(29_708, Some(record("Captive Proto-Drake")));

        assert_eq!(
            NameKey::of(drake, Some(&store)),
            Some(NameKey::Creature(29_708))
        );
        assert_eq!(
            cache.resolve_unit(drake, Some(&store), &cmds),
            Some("Captive Proto-Drake")
        );
        assert_eq!(
            cache.peek_unit(drake, None),
            Some("Captive Proto-Drake"),
            "without a descriptor the guid's own entry bits name it"
        );
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    }

    /// World-session reset drops pending player and pet callbacks (matching `clear_world_session`
    /// on `'WNAM'` and `'WPNM'`) while keeping creature waits; disconnect drops every pending wait.
    #[test]
    fn world_session_wipe_drops_player_and_pet_waits_and_disconnect_drops_all() {
        let mut waits = NameWaits::default();
        waits.wait(NameKey::Player(1), NameWait::PlayerInfo);
        waits.wait(NameKey::Player(2), NameWait::Resurrect);
        waits.wait(NameKey::Pet(3), NameWait::CombatLog(7));
        waits.wait(NameKey::Creature(4), NameWait::Companion);

        waits.clear_world_session();
        assert_eq!(
            waits.waiting(),
            &[(NameKey::Creature(4), NameWait::Companion)],
            "player and pet waits go with their caches; creature waits stay"
        );

        waits.clear();
        assert!(waits.waiting().is_empty(), "disconnect drops every wait");
    }
}
