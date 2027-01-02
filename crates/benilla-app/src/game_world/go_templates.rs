//! The ask-once GameObject template cache, filled by `CMSG_GAMEOBJECT_QUERY` when an object
//! streams in. The template's lockId decides a right-click: a locked object is opened by an
//! `OPEN_LOCK` cast, an unlocked one by `CMSG_GAMEOBJ_USE`.

use benilla_formats::{LockCatalog, LockTypeCatalog};
use benilla_protocol::guid;
use bevy::prelude::*;
use std::collections::HashMap;
use std::sync::RwLock;

use benilla_session::net::{ClientCommand, NetCommands};
use benilla_session::query_cache::QueryCache;

/// `Lock.dbc`: decides use against cast, and which `LockType` the opener spell must match.
#[derive(Resource)]
pub(crate) struct Locks(pub(crate) LockCatalog);

/// `LockType.dbc`: names a lockable object's cursor (`PickLock`, `GatherHerbs`, `Mine`) through
/// the client's lock, LockType, CursorName chain.
#[derive(Resource)]
pub(crate) struct LockTypes(pub(crate) LockTypeCatalog);

/// A cached GameObject template, as the interact routing and the hover tooltip need it.
#[derive(Clone)]
pub(crate) struct GoTemplate {
    /// The `Lock.dbc` id; `0` is no lock.
    pub(crate) lock_id: u32,
    /// The template's `GameObjectDisplayInfo` id, whose box the use range reads (`0x70fb9b`).
    pub(crate) display_id: u32,
    /// The template's size (`+0x74`), the model's scale (`0x80d8d2`).
    pub(crate) size: f32,
    /// CHAIR (type 7) only: property `0xb`, `data[0]`, the seats the use range measures to
    /// (`0x710240`).
    pub(crate) seats: u32,
    /// CHAIR (type 7) only: property `0x5e`, `data[2]`, use by the creator alone (`0x710410`).
    pub(crate) creator_only: bool,
    /// SUMMONING_RITUAL (type 18) only: property `0xa`, `data[1]`, the spell its use check reads (`0x712080`).
    pub(crate) ritual_spell: u32,
    /// The hover tooltip's first line.
    pub(crate) name: String,
    /// The cursor name (`IconName`, info `+8`), which decides the cursor alone (`0x70ce31`).
    pub(crate) cursor_name: String,
    /// Open-lock cast bar text (`+0xc`, `0x70ba70`).
    pub(crate) open_text: String,
    /// Close-lock cast bar text (`+0x10`, `0x70ba90`).
    pub(crate) close_text: String,
    /// 12340 property `0x5b` (`0x746190`), where the type has one: a rider keeps the mount.
    pub(crate) allow_mounted: bool,
    /// Mouseover eligibility for the two types that read a column (12340 property `0x12`):
    /// GENERIC(5) `data[1]` and CAPTURE_POINT(29) `data[19]` (`0x70ff80`).
    pub(crate) highlight_column: bool,
    /// 12340's floating-tooltip test (`0x70f630`, property `0x13`): the tooltip follows the cursor
    /// instead of taking the default corner.
    /// Placement, not eligibility: a hoverable object can still be corner-seated.
    pub(crate) floating_tooltip: bool,
    /// Quest required in the active player's quest log for highlight eligibility (`0x70f580`,
    /// property `0x14` via `0x746190`); `0` is no quest requirement.
    pub(crate) quest_id: u32,
    /// CAPTURE_POINT (type 29) only.
    pub(crate) capture_point: Option<CapturePointTemplate>,
    /// MEETINGSTONE (type 23) only.
    pub(crate) meeting_stone: Option<MeetingStoneTemplate>,
    /// MO_TRANSPORT (type 15) only: the transport timetable's inputs.
    pub(crate) mo_transport: Option<MoTransport>,
    /// TEXT (type 9), which a right-click reads when `page_id` is nonzero, and GOOBER (type 10),
    /// whose page the server opens with `SMSG_GAMEOBJECT_PAGETEXT` on use.
    pub(crate) text_page: Option<TextPage>,
    /// The `PageTextMaterial.dbc` id `GetQuestBackgroundMaterial` answers for a quest from this
    /// object (`0x710300`): QUESTGIVER (2) and TEXT (9) read `data[2]`, GOOBER (10) `data[9]`.
    pub(crate) quest_material: Option<u32>,
    /// DUNGEON_DIFFICULTY (type 31) only: properties `0x57` and `0x58`, `data[0]` and `data[1]`.
    pub(crate) difficulty: Option<crate::game_world::go_difficulty::DifficultySlots>,
    /// DESTRUCTIBLE_BUILDING (type 33) only.
    pub(crate) destructible: Option<DestructibleTemplate>,
    /// QUESTGIVER (type 2) only: property `0x16`, `data[4]`, the custom anim its interaction plays in place of opening, 0 for none (`0x70fe10`).
    pub(crate) interact_anim: u32,
    /// The quest items the object can drop, up to the first 0 (`+0x78`).
    pub(crate) quest_items: [u32; 6],
}

impl GoTemplate {
    /// The mouseover column `mouseover_eligible` reads for the types that have one: GENERIC's
    /// and CAPTURE_POINT's template column, a destructible building's row (`0x70df30`).
    pub(crate) fn mouseover_column(
        &self,
        destructibles: Option<&crate::units::entities::destructible::Destructibles>,
    ) -> bool {
        crate::units::entities::destructible::mouseover_allowed(self, destructibles)
    }
}

/// A DESTRUCTIBLE_BUILDING template's model inputs (`0x710be0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DestructibleTemplate {
    /// `data[18]`, the `DestructibleModelData` row; 0 names none.
    pub(crate) model_data: u32,
    /// The template's display, the intact state's model.
    pub(crate) display_id: u32,
}

/// A CAPTURE_POINT template's slots, 12340 properties `0x18` and `0x43` (`0x710940`).
#[derive(Clone, Copy)]
pub(crate) struct CapturePointTemplate {
    /// `data[0]`, in yards.
    pub(crate) radius: u32,
    /// `data[2]`, the world state the point drives.
    pub(crate) world_state: u32,
}

/// A MEETINGSTONE template's slots, 12340 properties `0x33` to `0x35` (`0x7121e0`, `0x7108d0`): the
/// level range the use checks both ends of, and the area its tooltip names.
#[derive(Clone, Copy)]
pub(crate) struct MeetingStoneTemplate {
    /// `data[0]`.
    pub(crate) min_level: u32,
    /// `data[1]`.
    pub(crate) max_level: u32,
    /// `data[2]`, the `AreaTable` id the stone queues for.
    pub(crate) area: u32,
}

/// A MO_TRANSPORT template's path tuple (`gameobject_template.data0..2`) and its rocking row
/// (`data5`, property 99, `0x711b50`).
#[derive(Clone, Copy)]
pub(crate) struct MoTransport {
    pub(crate) taxi_path_id: u32,
    pub(crate) move_speed: f32,
    pub(crate) accel_rate: f32,
    /// `TransportPhysics.dbc`'s `ID`; 0 is none.
    pub(crate) physics_id: u32,
}

/// A TEXT template's readable head (AzerothCore `GameObjectTemplate::text`; 12340 property `0x11`
/// is the same material slot).
#[derive(Clone, Copy)]
pub(crate) struct TextPage {
    /// `data[0]`, the first `PageText` id; `0` is nothing to read.
    pub(crate) page_id: u32,
    /// `data[2]`, a `PageTextMaterial.dbc` id.
    pub(crate) material: u32,
    /// The page's `Languages.dbc` id, prop `0x10` (`0x7102c0`); 0 reads plain.
    pub(crate) language: u32,
}

/// Entry to template, asked once per connection.
#[derive(Resource, Default)]
pub(crate) struct GameObjectTemplates {
    templates: QueryCache<u32, GoTemplate>,
    /// Spawns whose descriptor entry is not in their guid: an AzerothCore boat's low word is a
    /// counter (`Transport.cpp:58`).
    entry_of: RwLock<HashMap<u64, u32>>,
}

/// `gameobjectcache.wdb`.
impl crate::runtime::wdb::Persisted for GameObjectTemplates {
    fn drop_persisted(&mut self) {
        self.templates.clear();
    }
}

impl benilla_session::query_cache::AskOnce for GameObjectTemplates {
    fn clear_pending(&mut self) {
        self.templates.clear_pending();
        // `entry_of` is object state, not an ask: the world-entry clear runs after the drain that
        // applied the entry's first creates, so clearing it here unkeyed those boats for good.
    }
}

impl GameObjectTemplates {
    /// Asks for a template once per entry; every spawn of a template shares the one query. The
    /// descriptor's entry is the key: an AzerothCore boat guid carries none.
    pub(crate) fn request(&self, guid: u64, entry: Option<u32>, commands: &NetCommands) {
        let entry = match entry.filter(|&e| e != 0) {
            Some(e) => {
                // Every create rewrites the record, so one kept from an earlier session never
                // outlives its guid's reuse.
                let mut entry_of = self.entry_of.write().unwrap();
                if guid::entry(guid) != Some(e) {
                    entry_of.insert(guid, e);
                } else {
                    entry_of.remove(&guid);
                }
                e
            }
            None => match self.entry(guid) {
                Some(e) => e,
                None => return,
            },
        };
        self.templates.get_or_ask(entry, || {
            debug!("go: asking template (entry {entry}, guid {guid:#x})");
            let _ = commands
                .0
                .send(ClientCommand::GameObjectQuery { entry, guid });
        });
    }

    /// A template's name by entry, asked once with no spawn guid; a mail from a GameObject names
    /// its sender this way (`0x56d960`).
    pub(crate) fn name_by_entry(&self, entry: u32, commands: &NetCommands) -> Option<&str> {
        self.by_entry(entry, 0, commands).map(|t| t.name.as_str())
    }

    /// A template by entry with no object in the world to key it, asked once under `guid`.
    pub(crate) fn by_entry(
        &self,
        entry: u32,
        guid: u64,
        commands: &NetCommands,
    ) -> Option<&GoTemplate> {
        self.templates.get_or_ask(entry, || {
            debug!("go: asking template (entry {entry}, guid {guid:#x})");
            let _ = commands
                .0
                .send(ClientCommand::GameObjectQuery { entry, guid });
        })
    }

    /// Records a `SMSG_GAMEOBJECT_QUERY_RESPONSE`; a miss arrives zeroed, so no lock.
    #[cfg(test)]
    pub(crate) fn insert(
        &mut self,
        entry: u32,
        type_id: u32,
        display_id: u32,
        name: String,
        data: &[i32; 24],
    ) {
        self.insert_with_texts(
            entry,
            type_id,
            display_id,
            name,
            String::new(),
            String::new(),
            String::new(),
            data,
            1.0,
            [0; 6],
        );
    }

    /// Records a `SMSG_GAMEOBJECT_QUERY_RESPONSE` with its open and close cast-bar texts
    /// (`0x70ba70`, `0x70ba90`) and its quest items.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert_with_texts(
        &mut self,
        entry: u32,
        type_id: u32,
        display_id: u32,
        name: String,
        cursor_name: String,
        open_text: String,
        close_text: String,
        data: &[i32; 24],
        size: f32,
        quest_items: [u32; 6],
    ) {
        let lock_id = go_lock_slot(type_id)
            .and_then(|slot| data.get(slot))
            .map(|&v| v.max(0) as u32)
            .unwrap_or(0);
        // 12340 resolves both slots by its per-type property lookup, `(type, 0x12)` (`0x746190`).
        let highlight_column = match type_id {
            5 => data[1] != 0,
            29 => data[19] != 0,
            _ => false,
        };
        let allow_mounted = allow_mounted_slot(type_id).is_some_and(|slot| data[slot] != 0);
        // Adjacent to the highlight column but a different question: placement.
        let floating_tooltip = floating_tooltip_slot(type_id).is_some_and(|slot| data[slot] != 0);
        // Property `0x14` (`0x746190`), read by the highlight test (`0x70f580`).
        let quest_id = quest_id_slot(type_id)
            .map(|slot| data[slot].max(0) as u32)
            .unwrap_or(0);
        let capture_point = (type_id == 29).then(|| CapturePointTemplate {
            radius: data[0] as u32,
            world_state: data[2] as u32,
        });
        let meeting_stone = (type_id == 23).then(|| MeetingStoneTemplate {
            min_level: data[0].max(0) as u32,
            max_level: data[1].max(0) as u32,
            area: data[2].max(0) as u32,
        });
        // vmangos `GameObjectInfo::moTransport`.
        let mo_transport = (type_id == 15).then(|| MoTransport {
            taxi_path_id: data[0].max(0) as u32,
            move_speed: data[1].max(0) as f32,
            accel_rate: data[2].max(0) as f32,
            physics_id: data[5].max(0) as u32,
        });
        // The page, its language and its material, 12340 props `0xf`, `0x10` and `0x11`: TEXT's
        // `data[0..=2]`, GOOBER's `data[7..=9]` (`0x746190`).
        let text_page = match type_id {
            9 => Some(0),
            10 => Some(7),
            _ => None,
        }
        .map(|at| TextPage {
            page_id: data[at].max(0) as u32,
            language: data[at + 1].max(0) as u32,
            material: data[at + 2].max(0) as u32,
        });
        let quest_material = match type_id {
            2 | 9 => Some(data[2].max(0) as u32),
            10 => Some(data[9].max(0) as u32),
            _ => None,
        };
        let difficulty = (type_id == crate::game_world::go_difficulty::GO_TYPE_DIFFICULTY as u32)
            .then(|| crate::game_world::go_difficulty::DifficultySlots {
                map: data[0].max(0) as u32,
                difficulty: data[1].max(0) as u32,
            });
        let interact_anim = if type_id == 2 {
            data[4].max(0) as u32
        } else {
            0
        };
        // Properties `0xb` and `0x5e` are CHAIR's alone (`0x746190`).
        let (seats, creator_only) = if type_id == 7 {
            (data[0].max(0) as u32, data[2] != 0)
        } else {
            (0, false)
        };
        // Property `0xa` of the ritual's columns is `data[1]` (`0x746190`).
        let ritual_spell = if type_id == 18 {
            data[1].max(0) as u32
        } else {
            0
        };
        // DESTRUCTIBLE_BUILDING (type 33) only: property `0x7c`, `data[18]` (`0x710be0`).
        let destructible = (type_id == 33).then(|| DestructibleTemplate {
            model_data: data[18].max(0) as u32,
            display_id,
        });
        self.templates.insert(
            entry,
            Some(GoTemplate {
                destructible,
                interact_anim,
                lock_id,
                display_id,
                size,
                seats,
                creator_only,
                ritual_spell,
                name,
                cursor_name,
                open_text,
                close_text,
                allow_mounted,
                highlight_column,
                floating_tooltip,
                quest_id,
                capture_point,
                meeting_stone,
                mo_transport,
                text_page,
                quest_material,
                difficulty,
                quest_items,
            }),
        );
    }

    /// The cached template for an entry, for tests.
    #[cfg(test)]
    pub(crate) fn template_by_entry(&self, entry: u32) -> Option<&GoTemplate> {
        self.templates.get(entry)
    }

    /// The cached template for a GameObject guid.
    pub(crate) fn get(&self, guid: u64) -> Option<&GoTemplate> {
        self.entry(guid).and_then(|e| self.templates.get(e))
    }

    /// The cached GameObject name without firing a query, for name scans (`0x52013d`).
    pub(crate) fn peek_name(
        &self,
        guid: u64,
        store: Option<&benilla_session::net::ObjectStore>,
    ) -> Option<&str> {
        self.get(guid)
            .or_else(|| {
                store
                    .and_then(|s| s.0.object_entry())
                    .and_then(|e| self.templates.get(e))
            })
            .map(|t| t.name.as_str())
    }

    /// The spawn's template entry: the descriptor's where it was recorded, else the guid's.
    pub(crate) fn entry(&self, guid: u64) -> Option<u32> {
        let recorded = self.entry_of.read().unwrap().get(&guid).copied();
        recorded.or_else(|| guid::entry(guid))
    }
}

/// The `data[]` slot of a type's floating-tooltip flag, 12340 `0x746190` property `0x13`.
fn floating_tooltip_slot(type_id: u32) -> Option<usize> {
    match type_id {
        // CHEST(3), GENERIC(5), SPELL_FOCUS(8), GOOBER(10).
        3 => Some(16),
        5 => Some(0),
        8 => Some(6),
        10 => Some(18),
        _ => None,
    }
}

/// The `data[]` slot of a type's highlight quest id, 12340 `0x746190` property `0x14` (`0x70f580`).
fn quest_id_slot(type_id: u32) -> Option<usize> {
    match type_id {
        // CHEST(3), GENERIC(5), SPELL_FOCUS(8), GOOBER(10).
        3 => Some(8),
        5 => Some(5),
        8 => Some(4),
        10 => Some(1),
        _ => None,
    }
}

/// The `data[]` slot of a type's lockId, as 12340's lock lookup (`0x70ef30`) finds it by property
/// `(type, 4)`.
fn allow_mounted_slot(type_id: u32) -> Option<usize> {
    match type_id {
        2 => Some(8),
        9 | 22 => Some(3),
        10 => Some(17),
        _ => None,
    }
}

fn go_lock_slot(type_id: u32) -> Option<usize> {
    match type_id {
        // DOOR(0), BUTTON(1): data[0] = startOpen, data[1] = lockId.
        0 | 1 => Some(1),
        // QUESTGIVER(2), CHEST(3, also gathering nodes), TRAP(6), GOOBER(10), AREADAMAGE(12),
        // CAMERA(13), FLAGSTAND(24), FLAGDROP(26).
        2 | 3 | 6 | 10 | 12 | 13 | 24 | 26 => Some(0),
        // FISHINGHOLE(25).
        25 => Some(4),
        _ => None,
    }
}

/// `GAMEOBJECT_TYPE_FISHINGHOLE`, which the object tracking check admits without the use check.
const GO_TYPE_FISHINGHOLE: i32 = 25;

/// The object tracking check (`0x6dca90`): never while we are dead, a fishing hole or a usable
/// object, then [`tracked_resource`] on its lock. The minimap's tracked dot and a GameObject's loot
/// sparkle (`0x711210`) both ask it.
pub(crate) fn can_track_object(
    self_dead: bool,
    type_id: i32,
    usable: impl FnOnce() -> bool,
    mask: u32,
    lock_id: u32,
    locks: Option<&LockCatalog>,
) -> bool {
    !self_dead
        && (type_id == GO_TYPE_FISHINGHOLE || usable())
        && locks.is_some_and(|l| tracked_resource(mask, lock_id, l))
}

/// Resource tracking: any skill-keyed `Lock.dbc` slot whose `LockType` `n` has bit `1 << (n − 1)`
/// set in `PLAYER_TRACK_RESOURCES`.
pub(crate) fn tracked_resource(mask: u32, lock_id: u32, locks: &LockCatalog) -> bool {
    if mask == 0 || lock_id == 0 {
        return false;
    }
    locks.slots(lock_id).is_some_and(|slots| {
        slots.iter().any(|s| {
            s.key_type == benilla_formats::LOCK_KEY_SKILL
                && (1..=32).contains(&s.index)
                && mask & (1u32 << (s.index - 1)) != 0
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 12340 `GetPropNum(type, 0x13)`: CHEST `data[16]`, SPELL_FOCUS `data[6]`, GOOBER `data[18]`.
    #[test]
    fn floating_tooltip_reads_each_types_12340_slot() {
        let mut t = GameObjectTemplates::default();
        for (type_id, slot) in [(3u32, 16usize), (5, 0), (8, 6), (10, 18)] {
            let mut data = [0i32; 24];
            data[slot] = 1;
            t.insert(8000 + type_id, type_id, 0, format!("type {type_id}"), &data);
            assert!(
                t.templates.get(8000 + type_id).unwrap().floating_tooltip,
                "type {type_id} floats on data[{slot}]"
            );
        }
        let mut data = [0i32; 24];
        data[16] = 1;
        t.insert(8099, 2, 0, "Questgiver".into(), &data);
        assert!(!t.templates.get(8099).unwrap().floating_tooltip);
    }

    #[test]
    fn quest_id_reads_each_types_12340_slot() {
        let mut t = GameObjectTemplates::default();
        for (type_id, slot) in [(3u32, 8usize), (5, 5), (8, 4), (10, 1)] {
            let mut data = [0i32; 24];
            data[slot] = 1234;
            t.insert(9000 + type_id, type_id, 0, format!("type {type_id}"), &data);
            assert_eq!(
                t.templates.get(9000 + type_id).unwrap().quest_id,
                1234,
                "type {type_id} quest id on data[{slot}]"
            );
        }
        let mut data = [0i32; 24];
        data[8] = 1234;
        t.insert(9099, 0, 0, "Door".into(), &data);
        assert_eq!(t.templates.get(9099).unwrap().quest_id, 0);
    }

    #[test]
    fn lock_slot_by_type_matches_getlockid() {
        assert_eq!(go_lock_slot(3), Some(0)); // CHEST (and gathering nodes)
        assert_eq!(go_lock_slot(0), Some(1)); // DOOR (slot 0 is startOpen)
        assert_eq!(go_lock_slot(1), Some(1)); // BUTTON
        assert_eq!(go_lock_slot(25), Some(4)); // FISHINGHOLE
        assert_eq!(go_lock_slot(5), None); // GENERIC
        assert_eq!(go_lock_slot(19), None); // MAILBOX opens by USE
    }

    /// QUESTGIVER (2) and TEXT (9) read `data[2]`, GOOBER (10) `data[9]`.
    #[test]
    fn insert_captures_the_quest_material_by_type() {
        let mut t = GameObjectTemplates::default();
        let mut data = [0i32; 24];
        data[2] = 2;
        data[9] = 3;
        t.insert(100, 2, 0, "Wanted Poster".into(), &data);
        t.insert(101, 9, 0, "Book".into(), &data);
        t.insert(102, 10, 0, "Goober".into(), &data);
        t.insert(103, 15, 0, "Boat".into(), &data);
        assert_eq!(t.templates.get(100).unwrap().quest_material, Some(2));
        assert_eq!(t.templates.get(101).unwrap().quest_material, Some(2));
        assert_eq!(
            t.templates.get(102).unwrap().quest_material,
            Some(3),
            "a GOOBER (type 10) reads data[9]"
        );
        assert_eq!(t.templates.get(103).unwrap().quest_material, None);
    }

    /// Type 31's two properties are its first two slots (`0x746190`).
    #[test]
    fn insert_captures_the_difficulty_slots() {
        let mut t = GameObjectTemplates::default();
        let mut data = [0i32; 24];
        (data[0], data[1]) = (599, 1);
        t.insert(192500, 31, 0, "Halls of Stone".into(), &data);
        t.insert(192501, 5, 0, "Generic".into(), &data);
        assert_eq!(
            t.templates.get(192500).unwrap().difficulty,
            Some(crate::game_world::go_difficulty::DifficultySlots {
                map: 599,
                difficulty: 1
            })
        );
        assert_eq!(t.templates.get(192501).unwrap().difficulty, None);
    }

    #[test]
    fn insert_captures_mo_transport_tuple() {
        let mut t = GameObjectTemplates::default();
        let mut data = [0i32; 24];
        // The Menethil to Theramore boat's vmangos template row.
        data[0] = 292;
        data[1] = 30;
        data[2] = 1;
        t.insert(176231, 15, 0, "Proudmore's Treasure".into(), &data);
        let mo = t
            .templates
            .get(176231)
            .unwrap()
            .mo_transport
            .expect("type 15 captures");
        assert_eq!(mo.taxi_path_id, 292);
        assert_eq!(mo.move_speed, 30.0);
        assert_eq!(mo.accel_rate, 1.0);
        // A chest doesn't.
        t.insert(2, 3, 0, "Chest".into(), &data);
        assert!(t.templates.get(2).unwrap().mo_transport.is_none());
    }

    /// The world-entry clear lands after the drain that applied the entry's first creates, so a
    /// boat created in that drain must stay keyed through it, or it never arms and stays hidden.
    #[test]
    fn a_boat_created_with_the_world_entry_keeps_its_entry() {
        use benilla_session::query_cache::AskOnce;
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut t = GameObjectTemplates::default();
        const BOAT: u64 = 0x1FC0_0000_0000_0007;
        let mut data = [0i32; 24];
        data[0] = 964;
        t.insert(181688, 15, 0, "Northspear".into(), &data);
        t.request(BOAT, Some(181688), &commands);
        t.clear_pending();
        assert_eq!(
            t.get(BOAT)
                .and_then(|g| g.mo_transport)
                .map(|m| m.taxi_path_id),
            Some(964)
        );
    }

    /// A create whose guid carries its own entry drops a record an earlier create left.
    #[test]
    fn a_create_rewrites_the_guid_entry_record() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let t = GameObjectTemplates::default();
        // HIGHGUID_GAMEOBJECT with entry 1731 in bits 24..47.
        let guid = 0xF110_0000_0000_0000 | (1731u64 << 24) | 0x40;
        let own = guid::entry(guid).expect("a GameObject guid carries its entry");
        t.request(guid, Some(own + 1), &commands);
        assert_eq!(t.entry(guid), Some(own + 1));
        t.request(guid, Some(own), &commands);
        assert_eq!(t.entry(guid), Some(own));
        assert!(t.entry_of.read().unwrap().is_empty());
    }

    /// An AzerothCore boat guid's low word is a counter: the query and the lookup key on the
    /// descriptor's entry, not the guid's.
    #[test]
    fn a_boat_template_keys_on_the_descriptor_entry() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut t = GameObjectTemplates::default();
        const BOAT: u64 = 0x1FC0_0000_0000_0007;
        t.request(BOAT, Some(176231), &commands);
        assert!(matches!(
            rx.try_recv(),
            Ok(ClientCommand::GameObjectQuery {
                entry: 176231,
                guid: BOAT
            })
        ));
        let mut data = [0i32; 24];
        data[0] = 292;
        t.insert(176231, 15, 0, "Proudmore's Treasure".into(), &data);
        assert_eq!(
            t.get(BOAT)
                .and_then(|g| g.mo_transport)
                .map(|m| m.taxi_path_id),
            Some(292)
        );
    }

    #[test]
    fn insert_captures_the_text_page_head() {
        let mut t = GameObjectTemplates::default();
        let mut data = [0i32; 24];
        data[0] = 1416; // pageID
        data[1] = 0; // language
        data[2] = 2; // pageMaterial (Stone)
        t.insert(2036, 9, 0, "Book".into(), &data);
        let page = t
            .templates
            .get(2036)
            .unwrap()
            .text_page
            .expect("type 9 captures");
        assert_eq!(page.page_id, 1416);
        assert_eq!(page.material, 2);
        // A goober's data[0] is a lockId; its page is data[7], its material data[9].
        t.insert(2037, 10, 0, "Lever".into(), &data);
        let page = t.templates.get(2037).unwrap().text_page.expect("type 10");
        assert_eq!((page.page_id, page.material), (0, 0));
        data[7] = 3065;
        data[9] = 5;
        t.insert(2038, 10, 0, "Plaque".into(), &data);
        let page = t.templates.get(2038).unwrap().text_page.expect("type 10");
        assert_eq!((page.page_id, page.material), (3065, 5));
        // Any other type has no page.
        t.insert(2039, 3, 0, "Chest".into(), &data);
        assert!(t.templates.get(2039).unwrap().text_page.is_none());
    }

    #[test]
    fn insert_resolves_chest_lockid_from_slot_0() {
        let mut t = GameObjectTemplates::default();
        let mut data = [0i32; 24];
        data[0] = 38; // a Copper Vein's lockId lives in chest slot 0
                      // HIGHGUID_GAMEOBJECT with entry 1731 in bits 24..47.
        let guid = 0xF110_0000_0000_0000 | (1731u64 << 24) | 0x40;
        t.insert(
            guid::entry(guid).unwrap(),
            3,
            0,
            "Alliance Chest".into(),
            &data,
        );
        assert_eq!(t.get(guid).map(|g| g.lock_id), Some(38));
    }

    /// Real rows from the 1.12 client's `gameobjectcache.wdb`: two pointer signs, both hoverable,
    /// one cursor-seated and one corner-seated.
    #[test]
    fn a_generic_can_be_hoverable_and_still_corner_seated() {
        let mut t = GameObjectTemplates::default();
        let mut brill = [0i32; 24];
        (brill[0], brill[1]) = (1, 1);
        let mut pointer = [0i32; 24];
        (pointer[0], pointer[1]) = (0, 1);
        t.insert(1630, 5, 0, "Brill".into(), &brill);
        t.insert(
            175656,
            5,
            0,
            "Doodad_WoodSignPointerNice10".into(),
            &pointer,
        );

        let brill = t.templates.get(1630).expect("Brill cached");
        assert!(brill.highlight_column, "Brill is hoverable");
        assert!(brill.floating_tooltip, "Brill's plate follows the cursor");

        let pointer = t.templates.get(175656).expect("the pointer sign cached");
        assert!(
            pointer.highlight_column,
            "the pointer sign is hoverable too"
        );
        assert!(
            !pointer.floating_tooltip,
            "but its plate takes the corner seat — eligibility did not decide placement"
        );
    }

    /// 12340 property `0x13` sits in `data[0]` for GENERIC(5) alone.
    #[test]
    fn no_other_type_reads_data0_as_the_placement_fork() {
        let mut t = GameObjectTemplates::default();
        let mut data = [0i32; 24];
        data[0] = 1;
        for type_id in [0u32, 1, 2, 3, 6, 7, 8, 9, 10, 16, 22, 23, 25, 29] {
            t.insert(9000 + type_id, type_id, 0, format!("type {type_id}"), &data);
            assert!(
                !t.templates
                    .get(9000 + type_id)
                    .expect("cached")
                    .floating_tooltip,
                "type {type_id} must not take the cursor arm — it carries no semantic 0x13"
            );
        }
    }

    /// Property `0xa` (`0x712080`): a ritual's spell is its `data[1]`, and no other type has one here.
    #[test]
    fn a_rituals_spell_is_its_second_column() {
        let mut t = GameObjectTemplates::default();
        let mut data = [0i32; 24];
        (data[1], data[10]) = (61993, 5);
        t.insert(9100, 18, 0, "ritual".into(), &data);
        t.insert(9101, 10, 0, "goober".into(), &data);
        assert_eq!(t.templates.get(9100).expect("cached").ritual_spell, 61993);
        assert_eq!(t.templates.get(9101).expect("cached").ritual_spell, 0);
    }
}
