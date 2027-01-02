//! Far sight's engaged bit and its toggle (`0x6e2880`): the bit `[player+0x1858] & 1`
//! ([`crate::spell::auto_combat::MODE_FAR_SIGHT`]) and `CMSG_FAR_SIGHT` follow each other, the
//! release legs stop a targeting cursor, and every caller reaches the toggle at its own step: the
//! `PLAYER_FARSIGHT` watch (`0x6e502f`, `0x6e503b`), `SMSG_CLEAR_FAR_SIGHT_IMMEDIATE` (`0x6e38e3`),
//! the world update (`0x4fa76c`), the active player's init (`0x6e8181`), a focus's own init
//! (`0x70538e` -> `0x6e4940`) and the aura cancel (`0x803274`). The toggle stores the mover itself
//! (`0x729010`), and the camera target it sets is what the control update (`0x72ccb5`) and the
//! world update's test read.
//!
//! The lookup of the unit we view and possess (`0x6dd060`) reads the bit: [`charm_in_view`].

use bevy::prelude::*;

use crate::spell::auto_combat::{CombatModeFlags, MODE_FAR_SIGHT};
use benilla_session::net::{ClientCommand, GuidIndex, NetCommands, ObjectStore, SelfGuid};

/// The object the toggle's engage made the camera's target (`0x6e2a01`, `0x6e2a4b`), until a
/// release or the unheld leg resets the camera onto our player (`0x6e2913`, `0x6e2ab4`): what the
/// world update's test looks up (`0x4fa701`, `0x4fa732`) and the control update compares
/// (`0x72ccc9`).
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FarSightCamera(pub(crate) Option<u64>);

/// Whether the engaged bit is set (`[player+0x1858] & 1`).
pub(crate) fn engaged(world: &World) -> bool {
    world
        .get_resource::<CombatModeFlags>()
        .is_some_and(|f| f.0 & MODE_FAR_SIGHT != 0)
}

/// The active player's descriptor.
fn self_store(world: &World) -> Option<&ObjectStore> {
    let me = world.get_resource::<SelfGuid>()?.0?;
    let &entity = world.get_resource::<GuidIndex>()?.0.get(&me)?;
    world.get::<ObjectStore>(entity)
}

/// Whether the object manager holds `guid`.
fn held(world: &World, guid: u64) -> bool {
    world
        .get_resource::<GuidIndex>()
        .is_some_and(|i| i.0.contains_key(&guid))
}

fn set_bit(world: &mut World, on: bool) {
    let mut flags = world.get_resource_or_init::<CombatModeFlags>();
    if on {
        flags.0 |= MODE_FAR_SIGHT;
    } else {
        flags.0 &= !MODE_FAR_SIGHT;
    }
}

fn vote(world: &World, engage: bool) {
    if let Some(net) = world.get_resource::<NetCommands>() {
        let _ = net.0.send(ClientCommand::FarSight { engage });
    }
}

fn set_camera(world: &mut World, target: Option<u64>) {
    world.get_resource_or_init::<FarSightCamera>().0 = target;
}

/// The toggle's own-mover store: our player when its control bit is set, else none (`0x6e291d`,
/// `0x6e2a0d`, `0x6e2abe` -> `0x729010`).
fn own_mover(world: &mut World) {
    let me = world.get_resource::<SelfGuid>().and_then(|g| g.0);
    let guid = me.filter(|&g| crate::player::in_local_control(world, g));
    crate::units::vehicle::set_active_mover(world, guid.unwrap_or(0));
}

/// The far-sight toggle (`0x6e2880`) on our player, `object` its argument being nonzero: true from
/// the engage and the release, false from the unheld leg (`0x6e2954`, `0x6e2af6`).
///
/// - Our `PLAYER_FARSIGHT` set but its object not held (`0x6e28e6`-`0x6e28ff`): the targeting
///   stop (`0x6e290a`) and the camera reset, the bit left as it was.
/// - No object, or no argument with the bit set (`0x6e2961`, `0x6e2977`): the release, which clears
///   the bit and votes 0 when it was set (`0x6e2a5f`-`0x6e2a92`), then the stop (`0x6e2aab`).
/// - Otherwise the engage: a vote of 1 and the bit set when it was clear (`0x6e298e`-`0x6e29b5`),
///   the combat-mode teardown (`0x6e29c9`), and the camera on the object.
pub(crate) fn switch_view(world: &mut World, object: bool) -> bool {
    let field = self_store(world).and_then(|s| s.0.player_farsight());
    let subject = field.filter(|&g| held(world, g));
    if field.is_some() && subject.is_none() {
        debug!("far-sight: {field:?} not held; the cursor stops, the bit stays");
        crate::spell::targeting::stop_targeting_in_world(world);
        set_camera(world, None);
        // Our player the mover when in control, else none (`0x6e2936`).
        own_mover(world);
        // The mover sync past the reset (`0x6e294d`).
        crate::player::mover_sync::sync_at_site(world, true);
        return false;
    }
    let bit = engaged(world);
    match subject {
        Some(guid) if object || !bit => {
            debug!("far-sight: engage {guid:#x} (bit was {bit})");
            if !bit {
                vote(world, true);
                set_bit(world, true);
            }
            // The combat-mode teardown, past the bit (`0x6e29c9`).
            crate::spell::auto_combat::teardown_ours(world);
            if crate::player::in_local_control(world, guid) {
                // A unit in our control is the mover (`0x6e29d9`, `0x6e29f0`).
                crate::units::vehicle::set_active_mover(world, guid);
            } else {
                // Else our player when in control, else none (`0x6e2a26`), then the sync ahead
                // of the camera's target (`0x6e2a3d`).
                own_mover(world);
                crate::player::mover_sync::sync_at_site(world, true);
            }
            set_camera(world, Some(guid));
            // The sync past the camera's target (`0x6e2aef`).
            crate::player::mover_sync::sync_at_site(world, true);
        }
        _ => {
            debug!("far-sight: release (bit was {bit})");
            if bit {
                set_bit(world, false);
                vote(world, false);
            }
            crate::spell::targeting::stop_targeting_in_world(world);
            set_camera(world, None);
            // Our player the mover when in control, else none (`0x6e2ad7`).
            own_mover(world);
            // The mover sync past the reset (`0x6e2aef`).
            crate::player::mover_sync::sync_at_site(world, true);
        }
    }
    true
}

/// How often [`release_if_engaged`] ended far sight. Each time, the camera takes its vehicle camera
/// anew past the toggle (`0x6e2b1e`), as the toggle alone doesn't.
#[derive(Resource, Default, Debug)]
pub(crate) struct Releases(pub(crate) u64);

/// The immediate clear (`0x6e2b00`): the toggle with 0 only while the bit is set (`0x6e2b03`,
/// `0x6e2b0a`), so a view never engaged stops nothing.
pub(crate) fn release_if_engaged(world: &mut World) {
    if engaged(world) {
        switch_view(world, false);
        world.get_resource_or_init::<Releases>().0 += 1;
    }
}

/// Our player's construction zeroes the whole word (`0x6e6b97`), the bit with it, and sends nothing.
pub(crate) fn at_construct(world: &mut World) {
    if let Some(mut flags) = world.get_resource_mut::<CombatModeFlags>() {
        flags.0 = 0;
    }
    set_camera(world, None);
}

/// The active player's init (`0x6e80ef`-`0x6e8181`): a held charm carrying `UNIT_FLAG_POSSESSED` and
/// named by our `PLAYER_FARSIGHT` is the control guid, its control bit set (`0x6e813a`), and a
/// control guid that is not ours takes the toggle with the charm, ahead of the world entry
/// (`0x6e8186`).
pub(crate) fn at_active_player_init(world: &mut World) {
    let Some(store) = self_store(world) else {
        return;
    };
    let (charm, field) = (store.0.unit_charm(), store.0.player_farsight());
    let possessed = charm.is_some_and(|g| {
        world
            .get_resource::<GuidIndex>()
            .and_then(|i| i.0.get(&g).copied())
            .and_then(|e| world.get::<ObjectStore>(e))
            .is_some_and(|s| {
                s.is_unit() && s.0.unit_flags() & crate::target::UNIT_FLAG_POSSESSED != 0
            })
    });
    if possessed && charm == field {
        let e = charm.and_then(|g| world.get_resource::<GuidIndex>()?.0.get(&g).copied());
        if let Some(e) = e {
            world.entity_mut(e).insert(crate::player::LocalControl);
        }
        switch_view(world, true);
    }
}

/// Our own far-sight focus's init (`0x705332`-`0x70538e`): a focus created after the field that
/// names it takes the toggle with itself; one the field does not name (`0x70537d`-`0x705389`)
/// changes nothing.
pub(crate) fn at_focus_init(world: &mut World, focus: u64) {
    if self_store(world).and_then(|s| s.0.player_farsight()) == Some(focus) {
        switch_view(world, true);
    }
}

/// The world update's leg (`0x4fa70d`-`0x4fa76c`): the camera's target gone from the object manager
/// with our player held and the bit set takes the toggle with 0.
pub(crate) fn world_update_leg(world: &mut World) {
    let Some(target) = world.get_resource::<FarSightCamera>().and_then(|c| c.0) else {
        return;
    };
    if held(world, target) || self_store(world).is_none() || !engaged(world) {
        return;
    }
    switch_view(world, false);
}

/// [`world_update_leg`]'s run condition: a camera target the toggle set.
pub(crate) fn camera_on_subject(camera: Option<Res<FarSightCamera>>) -> bool {
    camera.is_some_and(|c| c.0.is_some())
}

/// The unit we view and possess (`0x6dd060`): with the bit set (`0x6dd06a`), the unit our
/// `PLAYER_FARSIGHT` names (`0x6dd08f`, type mask 8) when it carries `UNIT_FLAG_POSSESSED` and its
/// `UNIT_FIELD_CHARMEDBY`, else `UNIT_FIELD_CREATEDBY`, is us (`0x6dd0d6` -> `0x4f7250`).
pub(crate) fn charm_in_view<'a>(
    engaged: bool,
    me: Option<u64>,
    self_store: Option<&ObjectStore>,
    lookup: impl Fn(u64) -> Option<(Entity, &'a ObjectStore)>,
) -> Option<(Entity, u64)> {
    if !engaged {
        return None;
    }
    let field = self_store?.0.player_farsight()?;
    let (entity, store) = lookup(field)?;
    (store.is_unit() && crate::target::is_possessed_by(Some(store), me)).then_some((entity, field))
}

/// The seat flag that makes the vehicle the selection colour's viewer (`[seat+4] & 0x100000`,
/// `0x521e0f`).
const SEAT_FLAG_VEHICLE_VIEWER: u32 = 0x0010_0000;

/// The active player and the unit it possesses, as the selection colour (`0x521bf0`) and the
/// by-name resolver (`0x520190`) resolve their viewer.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Viewer<'w, 's> {
    mode: Option<Res<'w, CombatModeFlags>>,
    self_guid: Option<Res<'w, SelfGuid>>,
    index: Option<Res<'w, GuidIndex>>,
    stores: Query<'w, 's, &'static ObjectStore>,
    passengers: Query<'w, 's, &'static crate::units::vehicle::Passenger>,
    vehicles: Query<'w, 's, &'static crate::units::vehicle::Vehicle>,
    tables: Option<Res<'w, crate::units::vehicle::VehicleTables>>,
}

impl Viewer<'_, '_> {
    fn entity(&self, guid: u64) -> Option<Entity> {
        self.index.as_deref()?.0.get(&guid).copied()
    }

    /// The active player held as a player (`0x4d4db0`, mask `0x10`).
    fn me(&self) -> Option<(Entity, u64)> {
        let guid = self.self_guid.as_deref()?.0?;
        let entity = self.entity(guid)?;
        let store = self.stores.get(entity).ok()?;
        (store.0.object_type() == Some(benilla_protocol::messages::ObjectType::Player))
            .then_some((entity, guid))
    }

    /// Whether the engaged bit is set (`[player+0x1858] & 1`).
    fn engaged(&self) -> bool {
        self.mode
            .as_deref()
            .is_some_and(|m| m.0 & MODE_FAR_SIGHT != 0)
    }

    /// The unit a spell kit's sound takes for our own (`0x7450b0`): `mover`, the active mover while
    /// it is held, else the active player (`0x7450d8`). If that is the active player itself
    /// (`0x4f7310`) with the bit set (`0x745106`), it is the object our `PLAYER_FARSIGHT` names, of
    /// any type, while that is held (`0x74512a`). Unlike [`Self::charm_in_view`] it asks for no
    /// possession.
    pub(crate) fn our_unit(&self, mover: Option<Entity>) -> Option<Entity> {
        let me = self.me().map(|(entity, _)| entity);
        let unit = mover.or(me);
        if unit != me || !self.engaged() {
            return unit;
        }
        let viewed = self
            .stores
            .get(me?)
            .ok()
            .and_then(|store| store.0.player_farsight())
            .and_then(|guid| self.entity(guid));
        viewed.or(unit)
    }

    /// The unit the active player views and possesses ([`charm_in_view`], `0x6dd060`).
    pub(crate) fn charm_in_view(&self) -> Option<(Entity, u64)> {
        let (me, guid) = self.me()?;
        charm_in_view(self.engaged(), Some(guid), self.stores.get(me).ok(), |g| {
            let e = self.entity(g)?;
            Some((e, self.stores.get(e).ok()?))
        })
    }

    /// The by-name resolver's record unit (`0x5201c8`-`0x5201d3`): the possessed unit, else the
    /// active player.
    pub(crate) fn actor(&self) -> Option<(Entity, u64)> {
        self.charm_in_view().or_else(|| self.me())
    }

    /// The selection colour's viewer (`0x521ded`-`0x521e23`): the possessed unit, else the active
    /// player; then the vehicle its passenger record's seat names when the seat row carries
    /// `0x100000` (`0x521dfa`-`0x521e16`) and the vehicle is held (`0x521e1a` -> `0x5140a0`).
    pub(crate) fn colour_entity(&self) -> Option<Entity> {
        let (viewer, _) = self.actor()?;
        let vehicle = self.passengers.get(viewer).ok().and_then(|p| {
            let vehicle = self.entity(p.vehicle)?;
            let id = self.vehicles.get(vehicle).ok()?.id;
            let seat = self.tables.as_deref()?.seat(id, usize::from(p.seat))?;
            (seat.flags & SEAT_FLAG_VEHICLE_VIEWER != 0).then_some(vehicle)
        });
        Some(vehicle.unwrap_or(viewer))
    }

    /// The active player's descriptor, the party test's own leg (`0x52d321`, `0x52d33b`).
    pub(crate) fn player_store(&self) -> Option<&ObjectStore> {
        self.stores.get(self.me()?.0).ok()
    }

    /// [`Self::colour_entity`]'s descriptor, the one the resolver measures every unit against.
    pub(crate) fn colour_store(&self) -> Option<&ObjectStore> {
        self.stores.get(self.colour_entity()?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::{VehicleCatalog, VehicleRec, VehicleSeatRec};
    use benilla_protocol::field::{
        FIELD_OBJECT_TYPE, FIELD_PLAYER_FARSIGHT, FIELD_UNIT_CHARMEDBY, FIELD_UNIT_FLAGS,
    };
    use benilla_protocol::ObjectFields;
    use bevy::ecs::system::SystemState;

    const ME: u64 = 0x10;
    const MC: u64 = 0x20;
    const BIKE: u64 = 0x30;

    fn store(pairs: &[(u16, u32)]) -> ObjectStore {
        ObjectStore(ObjectFields::from_pairs(pairs))
    }

    /// Our player (`OBJECT_FIELD_TYPE` 0x19) with `PLAYER_FARSIGHT` on `MC`, and `MC` a unit
    /// (0x9) possessed by us; the bit as `engaged`.
    fn world(engaged: bool, charmer: u64) -> (World, Entity, Entity) {
        let mut w = World::new();
        let me = w
            .spawn(store(&[
                (FIELD_OBJECT_TYPE, 0x19),
                (FIELD_PLAYER_FARSIGHT, MC as u32),
                (FIELD_PLAYER_FARSIGHT + 1, 0),
            ]))
            .id();
        let mc = w
            .spawn(store(&[
                (FIELD_OBJECT_TYPE, 0x9),
                (FIELD_UNIT_FLAGS, crate::target::UNIT_FLAG_POSSESSED),
                (FIELD_UNIT_CHARMEDBY, charmer as u32),
                (FIELD_UNIT_CHARMEDBY + 1, 0),
            ]))
            .id();
        w.insert_resource(SelfGuid(Some(ME)));
        w.insert_resource(GuidIndex([(ME, me), (MC, mc)].into_iter().collect()));
        w.insert_resource(CombatModeFlags(u32::from(engaged) * MODE_FAR_SIGHT));
        (w, me, mc)
    }

    fn colour(w: &mut World) -> Option<Entity> {
        let mut state: SystemState<Viewer> = SystemState::new(w);
        state.get(w).colour_entity()
    }

    fn actor(w: &mut World) -> Option<Entity> {
        let mut state: SystemState<Viewer> = SystemState::new(w);
        state.get(w).actor().map(|(e, _)| e)
    }

    /// The viewer is the possessed unit with the bit set and the unit ours (`0x6dd060`), else the
    /// player: the bit clear (`0x6dd06a`) or another charmer (`0x6dd0d6`) falls back.
    #[test]
    fn a_charm_in_view_is_the_viewer_while_the_bit_holds() {
        let (mut w, me, mc) = world(true, ME);
        assert_eq!(colour(&mut w), Some(mc));
        assert_eq!(actor(&mut w), Some(mc));
        let (mut w, me2, _) = world(false, ME);
        assert_eq!(colour(&mut w), Some(me2), "the bit clear");
        let (mut w, me3, _) = world(true, 0x99);
        assert_eq!(colour(&mut w), Some(me3), "another charmer");
        let _ = me;
    }

    /// Our own unit for a kit's sound (`0x7450b0`): the mover, else the player; and from the player,
    /// with the bit set, the object it views, possessed by us or not, while that is held.
    #[test]
    fn our_unit_is_the_mover_else_the_player_or_what_it_views() {
        fn ours(w: &mut World, mover: Option<Entity>) -> Option<Entity> {
            let mut state: SystemState<Viewer> = SystemState::new(w);
            state.get(w).our_unit(mover)
        }
        let (mut w, me, mc) = world(false, 0x99);
        assert_eq!(ours(&mut w, Some(me)), Some(me), "the bit clear");
        assert_eq!(ours(&mut w, None), Some(me), "control lost");
        assert_eq!(ours(&mut w, Some(mc)), Some(mc), "another mover");
        let (mut w, me, mc) = world(true, 0x99);
        assert_eq!(ours(&mut w, Some(me)), Some(mc), "far sight");
        assert_eq!(ours(&mut w, None), Some(mc), "far sight, control lost");
        let third = w.spawn_empty().id();
        assert_eq!(
            ours(&mut w, Some(third)),
            Some(third),
            "far sight counts for the player alone"
        );
        w.resource_mut::<GuidIndex>().0.remove(&MC);
        assert_eq!(ours(&mut w, Some(me)), Some(me), "the viewed unit gone");
        w.resource_mut::<GuidIndex>().0.remove(&ME);
        assert_eq!(ours(&mut w, None), None, "no player");
        assert_eq!(ours(&mut w, Some(third)), Some(third), "a mover alone");
    }

    /// A seat whose row carries `0x100000` makes the held vehicle the viewer (`0x521dfa`-
    /// `0x521e23`); a seat without it keeps the passenger.
    #[test]
    fn a_flagged_seat_makes_the_vehicle_the_viewer() {
        for (flags, vehicle_views) in [(SEAT_FLAG_VEHICLE_VIEWER, true), (0x800, false)] {
            let (mut w, me, _) = world(false, ME);
            let mut catalog = VehicleCatalog::default();
            catalog.vehicles.insert(
                7,
                VehicleRec {
                    seat_ids: [11, 0, 0, 0, 0, 0, 0, 0],
                    ..Default::default()
                },
            );
            catalog.seats.insert(
                11,
                VehicleSeatRec {
                    id: 11,
                    flags,
                    ..Default::default()
                },
            );
            w.insert_resource(crate::units::vehicle::VehicleTables::of_catalog(catalog));
            let bike = w
                .spawn((
                    store(&[(FIELD_OBJECT_TYPE, 0x9)]),
                    crate::units::vehicle::Vehicle {
                        id: 7,
                        raw_facing: 0.0,
                    },
                ))
                .id();
            w.resource_mut::<GuidIndex>().0.insert(BIKE, bike);
            w.entity_mut(me).insert(crate::units::vehicle::Passenger {
                vehicle: BIKE,
                seat: 0,
                state: 0,
            });
            let want = if vehicle_views { bike } else { me };
            assert_eq!(colour(&mut w), Some(want), "seat flags {flags:#x}");
            assert_eq!(
                actor(&mut w),
                Some(me),
                "the by-name actor stays the player"
            );
        }
    }
}
