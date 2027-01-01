//! The TRAP arm of the GameObject use check (`0x7112a0`): what a type 6 object asks ahead of the
//! flags every type shares. The cursor, the pick, the right-click and object tracking all read it.

use benilla_formats::LockCatalog;
use benilla_protocol::guid;
use benilla_protocol::messages::ObjectFields;

use crate::windows::party::GroupState;

/// `UNIT_FIELD_FLAGS & 0x8`, without which the duel test is false (`0x71f5c0`).
const UNIT_FLAG_PLAYER_CONTROLLED: u32 = 0x8;
/// `UNIT_FIELD_BYTES_2` byte 1, the PvP bit (`0x7113c2`).
const BYTE2_PVP: u8 = 0x1;
/// The same byte's free-for-all bit (`0x711364`).
const BYTE2_FFA_PVP: u8 = 0x4;

/// Who is asking: the tables and our own side of the trap arm.
#[derive(Clone, Copy)]
pub(crate) struct TrapViewer<'a> {
    pub(crate) locks: Option<&'a LockCatalog>,
    pub(crate) me: Option<&'a ObjectFields>,
    pub(crate) self_guid: Option<u64>,
    /// `None` without the party plugin: nobody is in our group.
    pub(crate) group: Option<&'a GroupState>,
}

impl TrapViewer<'_> {
    /// Whether the trap arm lets a trap through to the reaction test: it has a `Lock.dbc` row
    /// (`0x7112ea`; a template not yet answered has none), and a player who created it admits us.
    /// `object` finds that player; one not streamed refuses (`0x711356`).
    pub(crate) fn trap_open<'o>(
        &self,
        trap: &ObjectFields,
        lock_id: u32,
        object: impl FnOnce(u64) -> Option<&'o ObjectFields>,
    ) -> bool {
        if lock_id == 0 || self.locks.and_then(|l| l.slots(lock_id)).is_none() {
            return false;
        }
        match trap.gameobject_created_by().filter(|&g| guid::is_player(g)) {
            Some(creator) => object(creator).is_some_and(|c| self.creator_admits(creator, c)),
            None => true,
        }
    }

    /// A player's trap is open to us when they are flagged for PvP, are dueling us, or are
    /// free-for-all and not in our group (`0x711364`-`0x7113dd`).
    fn creator_admits(&self, guid: u64, creator: &ObjectFields) -> bool {
        let byte = creator.unit_byte2_flags();
        byte & BYTE2_PVP != 0
            || self.dueling(creator)
            || byte & BYTE2_FFA_PVP != 0 && !self.groups_with(guid)
    }

    /// With a party, whether `guid` is in it or in the raid; without one nobody counts
    /// (`0x71136d`-`0x7113b0`).
    fn groups_with(&self, guid: u64) -> bool {
        let Some(group) = self.group else {
            return false;
        };
        if group.party_slots().next().is_none() {
            return false;
        }
        self.self_guid == Some(guid)
            || group.party_slots().any(|m| m.guid == guid)
            || crate::windows::party::raid_row_guids(group, self.self_guid).contains(&guid)
    }

    /// The duel test between two players (`0x71f5c0`): one arbiter, two different teams.
    fn dueling(&self, other: &ObjectFields) -> bool {
        let Some(me) = self.me else {
            return false;
        };
        me.unit_flags() & other.unit_flags() & UNIT_FLAG_PLAYER_CONTROLLED != 0
            && me.player_duel_team() != 0
            && other.player_duel_team() != 0
            && me.player_duel_team() != other.player_duel_team()
            && me.player_duel_arbiter() == other.player_duel_arbiter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::{LockSlot, LOCK_KEY_SKILL, MAX_LOCK_SLOTS};
    use benilla_protocol::field::{
        FIELD_GAMEOBJECT_CREATED_BY, FIELD_PLAYER_DUEL_ARBITER, FIELD_PLAYER_DUEL_TEAM,
        FIELD_UNIT_BYTES_2, FIELD_UNIT_FLAGS,
    };

    const CREATOR: u64 = 0x42;
    /// Disarm's lock, which a hunter's trap carries.
    const DISARM: u32 = 12;

    fn locks() -> LockCatalog {
        let mut row = [LockSlot::default(); MAX_LOCK_SLOTS];
        row[0] = LockSlot {
            key_type: LOCK_KEY_SKILL,
            index: 4,
            skill: 0,
            action: 0,
        };
        LockCatalog::from_rows([(DISARM, row)])
    }

    fn created_by(guid: u64) -> ObjectFields {
        ObjectFields::from_pairs(&[
            (FIELD_GAMEOBJECT_CREATED_BY, guid as u32),
            (FIELD_GAMEOBJECT_CREATED_BY + 1, (guid >> 32) as u32),
        ])
    }

    fn player(byte2: u8, duel_team: u32) -> ObjectFields {
        ObjectFields::from_pairs(&[
            (FIELD_UNIT_FLAGS, UNIT_FLAG_PLAYER_CONTROLLED),
            (FIELD_UNIT_BYTES_2, u32::from(byte2) << 8),
            (
                FIELD_PLAYER_DUEL_ARBITER,
                if duel_team != 0 { 9 } else { 0 },
            ),
            (FIELD_PLAYER_DUEL_TEAM, duel_team),
        ])
    }

    #[test]
    fn a_trap_without_a_lock_row_stays_shut() {
        let locks = locks();
        let viewer = TrapViewer {
            locks: Some(&locks),
            me: None,
            self_guid: None,
            group: None,
        };
        let world_trap = ObjectFields::from_pairs(&[]);
        assert!(
            !viewer.trap_open(&world_trap, 0, |_| None),
            "the banner aura"
        );
        assert!(!viewer.trap_open(&world_trap, 999, |_| None), "no such row");
        assert!(viewer.trap_open(&world_trap, DISARM, |_| None));
        assert!(!TrapViewer {
            locks: None,
            ..viewer
        }
        .trap_open(&world_trap, DISARM, |_| None));
    }

    #[test]
    fn a_players_trap_needs_pvp_a_duel_or_free_for_all() {
        let locks = locks();
        let me = player(0, 1);
        let viewer = TrapViewer {
            locks: Some(&locks),
            me: Some(&me),
            self_guid: Some(7),
            group: None,
        };
        let trap = created_by(CREATOR);
        let open = |creator: Option<&ObjectFields>| viewer.trap_open(&trap, DISARM, |_| creator);
        assert!(!open(None), "the creator is not streamed");
        assert!(!open(Some(&player(0, 0))), "an unflagged stranger");
        assert!(open(Some(&player(BYTE2_PVP, 0))));
        assert!(open(Some(&player(BYTE2_FFA_PVP, 0))));
        assert!(open(Some(&player(0, 2))), "our duel opponent");
        assert!(!open(Some(&player(0, 1))), "the same duel team");
    }

    #[test]
    fn a_creature_made_trap_skips_the_creator_test() {
        let locks = locks();
        let viewer = TrapViewer {
            locks: Some(&locks),
            me: None,
            self_guid: None,
            group: None,
        };
        let trap = created_by(0xF130_0000_0100_0001);
        assert!(viewer.trap_open(&trap, DISARM, |_| None));
    }
}
