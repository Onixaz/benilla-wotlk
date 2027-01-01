//! The gates of the footfall handler (`0x723a50`): the part every footstep passes before it leaves a
//! print or shakes the camera. The step's sound has a handler of its own (`0x747240`), with neither
//! the pet number's gate nor the transport's.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_world::view::WorldCamera;

use crate::game_world::transport::TransportRider;
use crate::units::creature_anim::{
    footfall_culls, footfall_spray_culls, move_flags, MovementState,
};
use benilla_session::net::{Embodied, ObjectStore};

/// The CVars the handler reads.
#[derive(Resource, Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct FootfallSwitches {
    /// `showfootprints` (`0x723b02`): the prints alone, never the shake.
    pub(crate) prints: bool,
    /// `showfootprintparticles` (`0x723bd7`): the spray and the splash.
    pub(crate) sprays: bool,
}

impl Default for FootfallSwitches {
    fn default() -> Self {
        Self {
            prints: true,
            sprays: true,
        }
    }
}

/// The reads of a stepping unit, the rider for a mount's step.
type Stepper = (
    Has<Embodied>,
    Option<&'static ObjectStore>,
    Option<&'static MovementState>,
    Has<TransportRider>,
);

/// The handler's gates over the units and the camera.
#[derive(SystemParam)]
pub(crate) struct Footfalls<'w, 's> {
    parents: Query<'w, 's, &'static ChildOf>,
    units: Query<'w, 's, Stepper>,
    player: Option<Res<'w, crate::player::Player>>,
    camera: Query<'w, 's, &'static GlobalTransform, With<WorldCamera>>,
}

impl Footfalls<'_, '_> {
    /// The unit whose handler runs for a key `model` fired: a mount's is its rider's.
    pub(crate) fn unit_of(&self, model: Entity) -> Entity {
        let mut unit = model;
        while let Ok(child_of) = self.parents.get(unit) {
            unit = child_of.parent();
        }
        unit
    }

    /// Whether `unit` is the body we steer.
    pub(crate) fn is_self(&self, unit: Entity) -> bool {
        self.units.get(unit).is_ok_and(|(own, ..)| own)
    }

    /// Whether a step of `unit` at `foot` does anything, by the handler's gates in their order: a
    /// numbered pet (`0x723a63`), hover (`0x723a77`), stealth (`0x723a84`), a transport under the
    /// unit (`0x723a91`), a player's ghost (`0x723aa2`) and 50 yd from the camera's eye
    /// (`0x723ac5`), our own feet included.
    pub(crate) fn passes(&self, unit: Entity, foot: Vec3) -> bool {
        let Ok((own, store, movement, rides)) = self.units.get(unit) else {
            return false;
        };
        let fields = store.map(|s| &s.0);
        if fields.is_some_and(|f| f.unit_pet_number() != 0)
            || movement.is_some_and(|m| m.flags.intersects(move_flags::HOVER))
            || fields.is_some_and(|f| f.unit_is_stealthed())
            || self.aboard(own, rides)
            || fields.is_some_and(|f| f.player_is_ghost())
        {
            return false;
        }
        self.camera
            .single()
            .is_ok_and(|eye| !footfall_culls(eye.translation(), foot))
    }

    /// Whether `foot` is within the 25 yd of the camera's eye a spray and a splash show in
    /// (`0x723ba3`).
    pub(crate) fn near(&self, foot: Vec3) -> bool {
        self.camera
            .single()
            .is_ok_and(|eye| !footfall_spray_culls(eye.translation(), foot))
    }

    /// Whether the unit's movement names a transport (`0x6e6f70`): the one its packets named
    /// (`0x6ea1d0`), a vehicle's seat too, or the one our own mover boarded, which takes only a
    /// GameObject whose flags carry `0x8` (`0x6ec43d`, `0x712f20`). A floor of any other object
    /// is ground.
    fn aboard(&self, own: bool, rides: bool) -> bool {
        rides
            || own
                && self
                    .player
                    .as_ref()
                    .is_some_and(|p| p.ride_entity().is_some())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::player::Player;
    use benilla_protocol::field::{
        FIELD_OBJECT_TYPE, FIELD_PLAYER_FLAGS, FIELD_UNIT_BYTES_1, FIELD_UNIT_PETNUMBER,
    };
    use bevy::ecs::system::RunSystemOnce;

    /// `OBJECT_FIELD_TYPE` of a player.
    const PLAYER: u32 = 0x19;

    pub(crate) fn fields(pairs: &[(u16, u32)]) -> ObjectStore {
        let mut all = vec![(FIELD_OBJECT_TYPE, PLAYER)];
        all.extend_from_slice(pairs);
        ObjectStore(benilla_protocol::ObjectFields::from_pairs(&all))
    }

    /// A camera at the origin and nothing else.
    pub(crate) fn stage() -> World {
        let mut world = World::new();
        world.init_resource::<Player>();
        world.spawn((GlobalTransform::default(), WorldCamera));
        world
    }

    fn rider(seat: i8) -> TransportRider {
        TransportRider {
            transport_guid: 7,
            local_pos: [0.0; 3],
            local_orientation: 0.0,
            seat,
        }
    }

    fn passes(world: &mut World, unit: Entity, foot: Vec3) -> bool {
        world
            .run_system_once(move |steps: Footfalls| steps.passes(unit, foot))
            .unwrap()
    }

    #[test]
    fn a_plain_units_step_passes() {
        let mut world = stage();
        let unit = world.spawn(fields(&[])).id();
        assert!(passes(&mut world, unit, Vec3::ZERO));
    }

    /// `0x723a63`: a numbered pet's or charmed unit's steps do nothing.
    #[test]
    fn a_numbered_pets_step_does_nothing() {
        let mut world = stage();
        let unit = world.spawn(fields(&[(FIELD_UNIT_PETNUMBER, 12)])).id();
        assert!(!passes(&mut world, unit, Vec3::ZERO));
    }

    /// `0x723a77`.
    #[test]
    fn a_hovering_units_step_does_nothing() {
        let mut world = stage();
        let hover = MovementState {
            flags: move_flags::HOVER,
            ..default()
        };
        let unit = world.spawn((fields(&[]), hover)).id();
        assert!(!passes(&mut world, unit, Vec3::ZERO));
    }

    /// `0x723a84`: byte 2 of `UNIT_FIELD_BYTES_1`.
    #[test]
    fn a_stealthed_units_step_does_nothing() {
        let mut world = stage();
        let unit = world.spawn(fields(&[(FIELD_UNIT_BYTES_1, 0x2_0000)])).id();
        assert!(!passes(&mut world, unit, Vec3::ZERO));
    }

    /// `0x723a91`: another's transport is its packets', a ship's deck (seat -1) or a vehicle's seat.
    #[test]
    fn a_step_aboard_a_transport_or_in_a_seat_does_nothing() {
        for seat in [-1, 0, 3] {
            let mut world = stage();
            let unit = world.spawn((fields(&[]), rider(seat))).id();
            assert!(!passes(&mut world, unit, Vec3::ZERO), "seat {seat}");
            world.entity_mut(unit).remove::<TransportRider>();
            assert!(passes(&mut world, unit, Vec3::ZERO), "off it again");
        }
    }

    /// `0x723a91`: ours is the one the mover boarded, which says nothing of another unit.
    #[test]
    fn our_own_step_aboard_a_transport_does_nothing() {
        let mut world = stage();
        let deck = world.spawn_empty().id();
        let me = world.spawn((fields(&[]), Embodied)).id();
        let other = world.spawn(fields(&[])).id();
        assert!(passes(&mut world, me, Vec3::ZERO), "ashore");
        world.resource_mut::<Player>().board_for_tests(deck);
        assert!(!passes(&mut world, me, Vec3::ZERO));
        assert!(passes(&mut world, other, Vec3::ZERO), "another's step");
    }

    /// `0x723aa2`.
    #[test]
    fn a_ghosts_step_does_nothing() {
        let mut world = stage();
        let unit = world.spawn(fields(&[(FIELD_PLAYER_FLAGS, 0x10)])).id();
        assert!(!passes(&mut world, unit, Vec3::ZERO));
    }

    /// `0x723ac5`: strictly past 50 yd, our own feet included.
    #[test]
    fn a_step_past_fifty_yards_does_nothing() {
        let mut world = stage();
        let me = world.spawn((fields(&[]), Embodied)).id();
        assert!(passes(&mut world, me, Vec3::X * 50.0));
        assert!(!passes(&mut world, me, Vec3::X * 50.01));
    }

    /// A mount's step is its rider's: the rider's state decides.
    #[test]
    fn a_mounts_step_is_its_riders() {
        let mut world = stage();
        let unit = world.spawn(fields(&[(FIELD_PLAYER_FLAGS, 0x10)])).id();
        let mount = world.spawn(ChildOf(unit)).id();
        let found = world
            .run_system_once(move |steps: Footfalls| steps.unit_of(mount))
            .unwrap();
        assert_eq!(found, unit);
        assert!(!passes(&mut world, found, Vec3::ZERO));
    }
}
