//! The battlefield vehicle list (`0xbe9f70`, count `0xbea5b8`), which the minimap's vehicle pass
//! (`0x582b85`) and the battlefield vehicle verbs (`0x54a140`, `0x54c4d0`) read.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_assets::coords::bevy_to_wow;
use benilla_protocol::ObjectFields;
use benilla_ui::script::{BattlefieldVehicleLive, WorldMapPoint};

use super::{Vehicle, VehicleTables};
use benilla_session::net::{GuidIndex, NetCommands, ObjectStore};

/// `Vehicle.dbc` `Flags` bit 28: the unit is listed at post-init (`0x7401a9`) and unlisted at
/// disable (`0x73501d`).
pub(crate) const VEHICLE_FLAG_TRACKED: u32 = 0x1000_0000;
/// The list's capacity (`0x54aba0`).
const CAPACITY: usize = 40;
/// A tracked row's type by `UiLocomotionType` (`0xad6b14`).
const TYPES: [&str; 5] = ["Drive", "Fly", "Idle", "Airship Horde", "Airship Alliance"];

/// The listed guids, in the order they were added.
#[derive(Resource, Default)]
pub(crate) struct TrackedVehicles(Vec<u64>);

impl TrackedVehicles {
    /// `0x54aba0`: nothing for guid 0 or a full list, else any older entry out and the guid last.
    pub(crate) fn add(&mut self, guid: u64) {
        if guid != 0 && self.0.len() < CAPACITY {
            self.remove(guid);
            self.0.push(guid);
        }
    }

    /// `0x549740`.
    pub(crate) fn remove(&mut self, guid: u64) {
        self.0.retain(|&g| g != guid);
    }

    pub(crate) fn guids(&self) -> &[u64] {
        &self.0
    }
}

/// The unit's dead test (vtable `+0x128`): health at or below 0 (`0x716490`), or for a player the
/// ghost flag too (`0x6dac10`).
pub(crate) fn unit_dead(fields: &ObjectFields) -> bool {
    fields.unit_health().unwrap_or(0) == 0 || fields.player_is_ghost()
}

/// A unit's disable unlists it while its vehicle's row is tracked (`0x735002`-`0x73501d`).
pub(crate) fn unit_disabled(world: &mut World, guid: u64, e: Entity) {
    let tracked = world
        .get::<Vehicle>(e)
        .zip(world.get_resource::<VehicleTables>())
        .and_then(|(v, t)| t.vehicle(v.id))
        .is_some_and(|r| r.flags & VEHICLE_FLAG_TRACKED != 0);
    if tracked {
        unlist(world, guid);
    }
}

/// One guid off the list.
pub(crate) fn unlist(world: &mut World, guid: u64) {
    if let Some(mut list) = world.get_resource_mut::<TrackedVehicles>() {
        list.remove(guid);
    }
}

/// The list emptied with its objects (`0x54e330`).
pub(crate) fn clear_list(world: &mut World) {
    if let Some(mut list) = world.get_resource_mut::<TrackedVehicles>() {
        list.0.clear();
    }
}

/// The UI's world leave empties the list (`0x528d46`), but not on a `/reload` (`0x54e333`).
pub(crate) fn list_leave_world(world: &mut World) {
    let reloading = world
        .get_resource::<crate::frames::lifecycle::ReloadEntry>()
        .is_some_and(|r| r.0);
    if !reloading {
        clear_list(world);
    }
}

/// What the battlefield vehicle verbs read when called.
#[derive(SystemParam)]
pub(crate) struct TrackedLive<'w, 's> {
    list: Option<Res<'w, TrackedVehicles>>,
    units: Query<
        'w,
        's,
        (
            &'static ObjectStore,
            &'static Transform,
            Option<&'static Vehicle>,
            Has<crate::player::LocalControl>,
        ),
    >,
    auras: Query<'w, 's, &'static crate::units::unit_auras::UnitAuras>,
    index: Option<Res<'w, GuidIndex>>,
    tables: Option<Res<'w, VehicleTables>>,
    map: Option<Res<'w, benilla_world::world_map::CurrentMap>>,
    names: Option<Res<'w, crate::units::names::NameCache>>,
    net: Option<Res<'w, NetCommands>>,
    spells: Option<Res<'w, crate::frames::action::Spells>>,
    go_templates: Option<Res<'w, crate::game_world::go_templates::GameObjectTemplates>>,
}

impl TrackedLive<'_, '_> {
    /// `GetNumBattlefieldVehicles` (`0x54a140`).
    pub(crate) fn count(&self) -> usize {
        self.list.as_deref().map_or(0, |l| l.guids().len())
    }

    /// The `index`th listed unit as `0x54c4d0` reads it; `None` past the end or not held
    /// (`0x54c55e`).
    pub(crate) fn vehicle(&self, index: usize) -> Option<BattlefieldVehicleLive> {
        let guid = *self.list.as_deref()?.guids().get(index)?;
        let entity = |g: u64| self.index.as_deref()?.0.get(&g).copied();
        let (store, tf, vehicle, local) = self.units.get(entity(guid)?).ok()?;
        if !store.is_unit() {
            return None;
        }
        let fields = &store.0;
        let [x, y, z] = bevy_to_wow(tf.translation);
        let kind = vehicle
            .zip(self.tables.as_deref())
            .and_then(|(v, t)| t.vehicle(v.id))
            .filter(|r| r.flags & VEHICLE_FLAG_TRACKED != 0)
            .and_then(|r| TYPES.get(r.ui_locomotion_type as usize).copied());
        Some(BattlefieldVehicleLive {
            at: WorldMapPoint {
                map: self.map.as_deref().map_or(0, |m| m.0),
                x,
                y,
                z,
            },
            name: self.name(guid),
            possessed: fields.unit_flags() & crate::target::UNIT_FLAG_POSSESSED != 0,
            kind,
            // The world facing in `[0, 2π)` (`0x4f42a0` -> `0x4c5090`).
            facing: tf
                .rotation
                .to_euler(EulerRot::YXZ)
                .0
                .rem_euclid(std::f32::consts::TAU),
            is_player: local,
            alive: !unit_dead(fields),
        })
    }

    /// The unit name (`0x72a000` at `0x54c628`), `None` while not cached (asked).
    fn name(&self, guid: u64) -> Option<String> {
        let entity = |g: u64| self.index.as_deref()?.0.get(&g).copied();
        match crate::units::nameplates::resolve_unit_name(
            guid,
            true,
            |g| self.units.get(entity(g)?).ok().map(|u| u.0),
            |g| self.auras.get(entity(g)?).ok(),
            |id| {
                let spell = self.spells.as_deref()?.catalog.get(id)?;
                Some(spell.effect_apply_aura)
            },
            self.names.as_deref()?,
            self.go_templates.as_deref(),
            self.net.as_deref()?,
        ) {
            crate::units::nameplates::UnitName::Own(name) => name.map(str::to_owned),
            crate::units::nameplates::UnitName::ByGuid(who) => who.text_or_none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `0x54aba0`: a re-add moves to the end, 0 is no guid, and a full list takes nothing, an
    /// entry it already holds included.
    #[test]
    fn the_list_appends_moves_and_holds_forty() {
        let mut list = TrackedVehicles::default();
        for guid in [1, 2, 0, 3, 1] {
            list.add(guid);
        }
        assert_eq!(list.guids(), [2, 3, 1]);
        (4..=41).for_each(|g| list.add(g));
        assert_eq!(list.guids().len(), 40);
        list.add(2);
        assert_eq!((list.guids()[0], list.guids().contains(&41)), (2, false));
        list.remove(2);
        assert_eq!(list.guids()[0], 3);
    }
}
