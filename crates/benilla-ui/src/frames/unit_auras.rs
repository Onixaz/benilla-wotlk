//! One aura as `SMSG_AURA_UPDATE` leaves it in a unit's array (`unit+0xc50`, `0x72f5d0`), and its rank
//! in the lists' order (`0x72c510`).

use benilla_protocol::messages::AuraRecord;

/// Where a new aura goes in a display list (`0x727c00`): ours first, then those we could apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AuraRank {
    Other,
    Applicable,
    Ours,
}

/// What the rebuild asks of each aura as it stands: the display filter (`0x72c73d`-`0x72c7e0`),
/// the `RAID` list's test (`0x72c892`-`0x72c8d1`) and the rank (`0x727c00`).
pub trait ListRules {
    fn shown(&self, aura: &UnitAura) -> bool;
    fn raid(&self, aura: &UnitAura) -> bool;
    fn rank(&self, aura: &UnitAura) -> AuraRank;
}

/// One live aura of a unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UnitAura {
    pub slot: u8,
    pub spell_id: u32,
    /// The wire flags ([`benilla_protocol::messages::AURA_UPDATE_FLAG_HARMFUL`] and kin).
    pub flags: u8,
    pub level: u8,
    /// Raw stack count or charges.
    pub stacks: u8,
    /// The caster's guid; a self-cast aura names the unit itself (`0x716558`).
    pub caster: u64,
    /// The full duration in ms, 0 untimed.
    pub duration_ms: u32,
    /// The real-clock second it runs out, 0 untimed: arrival plus the remaining time
    /// (`0x7165a4`).
    pub expires_at: f64,
}

impl UnitAura {
    pub fn from_record(slot: u8, unit: u64, r: &AuraRecord, now: f64) -> Self {
        let (duration_ms, expires_at) = match r.duration_ms {
            Some((max, remaining)) => (max, now + f64::from(remaining) / 1000.0),
            None => (0, 0.0),
        };
        Self {
            slot,
            spell_id: r.spell_id,
            flags: r.flags,
            level: r.level,
            stacks: r.stacks,
            caster: r.caster.unwrap_or(unit),
            duration_ms,
            expires_at,
        }
    }
    pub fn is_harmful(&self) -> bool {
        self.flags & benilla_protocol::messages::AURA_UPDATE_FLAG_HARMFUL != 0
    }
    pub fn is_cancelable(&self) -> bool {
        self.flags & benilla_protocol::messages::AURA_UPDATE_FLAG_CANCELABLE != 0
    }
}
