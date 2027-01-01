//! What our seat and view leave of a unit's click and cursor (`0x731260`, `0x4f7a50`): a seat
//! without `VehicleSeat.dbc`'s flag, or a view of something else while far sight's bit is set,
//! refuses the loot, skin and service legs and their cursors.

use bevy::prelude::*;

use crate::game_world::transport::TransportRider;
use crate::spell::auto_combat::{CombatModeFlags, MODE_FAR_SIGHT};
use benilla_session::net::{GuidIndex, ObjectStore, SelfGuid};

use super::passenger::is_vehicle_transport;
use super::{Vehicle, VehicleTables};

/// The seat flag that lets its passenger interact with units (`[seat+4] & 0x80000000`,
/// `0x6d7aff`).
pub(crate) const SEAT_FLAG_CAN_INTERACT: u32 = 0x8000_0000;

/// What a unit click or cursor may still do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UnitGate {
    /// Every leg.
    Open,
    /// Our seat refuses (`0x6d7aa0`): the attack leg alone (`0x7312ec` -> `0x7314f0`).
    Seat,
    /// The bit is set and `PLAYER_FARSIGHT` is not our transport (`0x7312ad`-`0x7312d7`,
    /// `0x4f7a7f`-`0x4f7aa4`): no leg of our own.
    ViewElsewhere,
}

/// What the gate reads: our movement transport and seat, its vehicle, and our view.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct UnitInteraction<'w, 's> {
    self_guid: Option<Res<'w, SelfGuid>>,
    index: Option<Res<'w, GuidIndex>>,
    mode: Option<Res<'w, CombatModeFlags>>,
    stores: Query<'w, 's, &'static ObjectStore>,
    riders: Query<'w, 's, &'static TransportRider>,
    vehicles: Query<'w, 's, &'static Vehicle>,
    tables: Option<Res<'w, VehicleTables>>,
}

impl UnitInteraction<'_, '_> {
    fn entity(&self, guid: u64) -> Option<Entity> {
        self.index.as_deref()?.0.get(&guid).copied()
    }

    fn me(&self) -> Option<(Entity, u64)> {
        let guid = self.self_guid.as_deref()?.0?;
        Some((self.entity(guid)?, guid))
    }

    fn engaged(&self) -> bool {
        self.mode
            .as_deref()
            .is_some_and(|m| m.0 & MODE_FAR_SIGHT != 0)
    }

    pub(crate) fn gate(&self) -> UnitGate {
        let Some((me, _)) = self.me() else {
            return UnitGate::Open;
        };
        let rider = self.riders.get(me).ok();
        let transport = rider.map_or(0, |r| r.transport_guid);
        let viewed = self.stores.get(me).ok().and_then(|s| s.0.player_farsight());
        if self.engaged() && viewed.unwrap_or(0) != transport {
            UnitGate::ViewElsewhere
        } else if rider.is_none_or(|r| self.seat_allows(r)) {
            UnitGate::Open
        } else {
            UnitGate::Seat
        }
    }

    /// `0x6d7aa0`: true off a vehicle or player transport (a ship or lift, `0x74b8b0`) and with
    /// its unit not held; false on a unit with no vehicle or no record for our seat; else the
    /// seat's flag.
    fn seat_allows(&self, rider: &TransportRider) -> bool {
        if !is_vehicle_transport(rider.transport_guid) {
            return true;
        }
        let Some(unit) = self
            .entity(rider.transport_guid)
            .filter(|&e| self.stores.get(e).is_ok_and(ObjectStore::is_unit))
        else {
            return true;
        };
        self.vehicles
            .get(unit)
            .ok()
            .zip(self.tables.as_deref())
            .and_then(|(v, tables)| tables.seat(v.id, usize::try_from(rider.seat).ok()?))
            .is_some_and(|seat| seat.flags & SEAT_FLAG_CAN_INTERACT != 0)
    }

    /// Whether the unit we view and possess can attack `target` now: the refused cursor's sword
    /// (`0x4f7ab1`-`0x4f7add`) and the click's order (`0x73159d`-`0x7315be`).
    pub(crate) fn possessed_can_attack(
        &self,
        target: &ObjectStore,
        factions: Option<&crate::target::Factions>,
        reputations: &benilla_session::net::Reputations,
        party: &dyn crate::target::GroupMembers,
    ) -> bool {
        target.0.unit_health().is_some_and(|h| h > 0)
            && self.possessed().is_some_and(|unit| {
                !unit.0.unit_is_dead()
                    && crate::target::can_attack(
                        Some(target),
                        factions,
                        reputations,
                        party,
                        Some(unit),
                    )
            })
    }

    /// The unit we view and possess (`0x6dd060`).
    fn possessed(&self) -> Option<&ObjectStore> {
        let (me, guid) = self.me()?;
        let (unit, _) = crate::player::far_sight::charm_in_view(
            self.engaged(),
            Some(guid),
            self.stores.get(me).ok(),
            |g| {
                let e = self.entity(g)?;
                Some((e, self.stores.get(e).ok()?))
            },
        )?;
        self.stores.get(unit).ok()
    }
}
