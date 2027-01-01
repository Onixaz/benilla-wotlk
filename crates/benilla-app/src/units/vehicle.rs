//! Vehicles: a unit's vehicle (the reference's vehicle object, `0x757fa0`), its seats, and what
//! the interface hears of them.
//!
//! A unit gains its vehicle from the create block's `UPDATEFLAG_VEHICLE` (`0x73c260`) or from
//! `SMSG_PLAYER_VEHICLE_DATA` (`0x716db0`), which takes it away with id 0. Our own player's gain
//! and loss fire `PLAYER_GAINS_VEHICLE_DATA` (`0x74bbd0`) and `PLAYER_LOSES_VEHICLE_DATA`
//! (`0x74bc50`) in that handler's turn; a create-block vehicle is built before the object's
//! post-init (`0x744a50` sets the gate bit `0x40000`), so only the packet's fires, and the UI's
//! world entry fires it again for a player already holding one (`0x52829e` -> `0x757180`).
//!
//! The verbs read the units, their seats and the tables at the call through [`VehicleLive`]; a
//! verb's request is sent inside its call ([`run_request`]); the mover's events fire from the
//! mover setter (`control`), a seat's from the passenger's frame update (`passenger`).

use crate::units::creature_anim::move_flags::MoveFlags;
use std::collections::HashMap;
use std::sync::Arc;

mod aim;
mod camera;
mod control;
pub(crate) mod facing;
mod interact;
mod override_bar;
pub(crate) use aim::{AimFacts, Angles, LiveAim, MoveFlags2, VehicleAim};
pub(crate) use camera::{ClearCentre, VehicleHead};
#[cfg(test)]
pub(crate) use interact::SEAT_FLAG_CAN_INTERACT;
pub(crate) use interact::{UnitGate, UnitInteraction};
pub(crate) use override_bar::update_override_bar;
mod passenger;
mod place;
mod ride;
mod seats;
pub(crate) mod shot;
mod targeting;
mod tracked;
mod transit;

#[cfg(test)]
pub(crate) use shot::add_send_for_tests;
pub(crate) use shot::{LocalTrajectoryGos, TrajectoryCast, TrajectoryCasts};

pub(crate) use control::{
    init_unit_system, mover_disabled, report_angle, set_active_mover, take_own_mover, MoverGlobal,
    MoverHold, VehicleGates,
};
#[cfg(test)]
pub(crate) use passenger::Transit;
/// One frame of the seat systems, for the tests of a loading model.
#[cfg(test)]
pub(crate) fn seat_frame(world: &mut World) {
    use bevy::ecs::system::RunSystemOnce;
    world.init_resource::<SeatStop>();
    world
        .run_system_once(passenger::track_passengers)
        .expect("the tracking runs");
    world
        .run_system_once(passenger::walk_passengers)
        .expect("the walk runs");
    seat_placing(world);
}
/// The placing alone, as in the frame that spawns a mount, behind its tracking.
#[cfg(test)]
pub(crate) fn seat_placing(world: &mut World) {
    use bevy::ecs::system::RunSystemOnce;
    world
        .run_system_once(ride::ride_seats)
        .expect("the seating runs");
}
pub(crate) use passenger::{
    begin_removals, end_removals, flush_transit_wait, hold_move, is_vehicle_transport, leave_seat,
    party_seat_events, reload_done, set_exit_voluntary, set_ride, vehicle_disabled, ForcedFacing,
    Passenger, SeatChange, SeatChanges, TransitWait, SEATED,
};
pub(crate) use place::UnitPlaces;
pub(crate) use ride::{
    anim_model, seat_of, seat_tail, world_frame, SeatPose, SeatRide, SeatTurns, VehicleSeatLoop,
};
pub(crate) use tracked::{
    clear_list, list_leave_world, unit_dead, unit_disabled as tracked_disabled, unlist,
    TrackedLive, TrackedVehicles, VEHICLE_FLAG_TRACKED,
};

use bevy::prelude::*;

use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_formats::{VehicleCatalog, VehicleRec, VehicleSeatRec};
use benilla_protocol::messages::{opcode, ObjectType};
use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_ui::script::{
    AimRec, AimUnit, PowerDisplayView, ScriptValue, VehicleIndicatorView, VehicleRead,
    VehicleRequest, VehicleSeatView, VehicleTree, VehicleUnitView,
};

use crate::game_world::transport::TransportRider;
use crate::net::NetHandlerApp;
use crate::ui_host::script::live::UiEvents;
use benilla_session::net::{ClientCommand, GuidIndex, ObjectStore, SelfGuid, VehicleCommand};

/// The vehicle tables, and the `SoundEntries` names the seats' enter and exit sounds have;
/// empty without client data.
#[derive(Resource, Default, Clone)]
pub(crate) struct VehicleTables {
    pub(crate) catalog: Arc<VehicleCatalog>,
    sound_names: Arc<HashMap<u32, String>>,
    /// The seat indicators as the VM reads them.
    indicators: Arc<HashMap<u32, VehicleIndicatorView>>,
}

/// What the player-vehicle arm (`0x723050`) reads: a player with a vehicle and a free seat, one we
/// do not ride already, in our party or raid.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct PlayerVehicles<'w, 's> {
    vehicles: Query<'w, 's, &'static Vehicle>,
    passengers: Query<'w, 's, &'static Passenger>,
    me: Query<'w, 's, &'static Passenger, With<benilla_session::net::SelfPlayer>>,
    tables: Option<Res<'w, VehicleTables>>,
}

impl PlayerVehicles<'_, '_> {
    /// The arm's answer for the player `entity` with `guid`; `in_group` is its party or raid test.
    pub(crate) fn takes_us(&self, entity: Entity, guid: u64, in_group: bool) -> bool {
        in_group
            && !guid_is_our_transport(self.me.iter().next(), guid)
            && self.vehicles.get(entity).is_ok_and(|v| {
                let rec = self.tables.as_ref().and_then(|t| t.vehicle(v.id));
                rec.is_some_and(|rec| {
                    let riders = self.passengers.iter().filter(|p| p.vehicle == guid);
                    free_seat_mask(&rec.seat_ids, riders.map(|p| p.seat)) != 0
                })
            })
    }
}

fn guid_is_our_transport(me: Option<&Passenger>, guid: u64) -> bool {
    me.is_some_and(|p| p.vehicle == guid)
}

/// The free seat mask (`0x757ef0`): each slot with a seat row and no rider.
fn free_seat_mask(seat_ids: &[u32], riders: impl Iterator<Item = u8>) -> u8 {
    let taken = riders.fold(0u8, |mask, seat| {
        mask | 1u8.checked_shl(seat.into()).unwrap_or(0)
    });
    seat_ids
        .iter()
        .take(8)
        .enumerate()
        .filter(|&(_, &id)| id != 0)
        .fold(0, |mask, (slot, _)| mask | 1 << slot)
        & !taken
}

impl VehicleTables {
    /// Tables holding `catalog` alone, for tests outside this module.
    #[cfg(test)]
    pub(crate) fn of_catalog(catalog: VehicleCatalog) -> Self {
        Self {
            catalog: Arc::new(catalog),
            ..Default::default()
        }
    }

    pub(crate) fn vehicle(&self, id: u32) -> Option<&VehicleRec> {
        self.catalog.vehicle(id)
    }

    /// `0x756ec0`: seat slot `slot` of vehicle `id`.
    pub(crate) fn seat(&self, id: u32, slot: usize) -> Option<&VehicleSeatRec> {
        self.catalog.vehicle_seat(self.catalog.vehicle(id)?, slot)
    }

    /// A seat sound's `SoundEntries` name, `""` for none or an unknown id.
    pub(crate) fn sound_name(&self, id: u32) -> &str {
        self.sound_names.get(&id).map_or("", String::as_str)
    }
}

/// A unit's vehicle: its `Vehicle.dbc` id and the facing its facing limits run from
/// (its raw facing: the create block's vehicle orientation, else the unit's facing at creation).
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub(crate) struct Vehicle {
    pub(crate) id: u32,
    pub(crate) raw_facing: f32,
}

/// Our seat's stopped movement (the passenger's flag `0x8`), set ahead of a local seat change or dismiss
/// (`0x747fa0`): the frame-time it was set, cleared by `SMSG_ON_CANCEL_EXPECTED_RIDE_VEHICLE_AURA`
/// (`0x747900`), any state change, or 2 s after (`0x74af70`).
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq)]
pub(crate) struct SeatStop {
    pub(crate) at: Option<f64>,
}

/// How long a seat's stop holds (`0x74af70`).
pub(crate) const SEAT_STOP_SECS: f64 = 2.0;

pub(crate) struct VehiclePlugin;

impl Plugin for VehiclePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<VehicleTables>()
            .init_resource::<aim::VehicleAim>()
            .init_resource::<SeatStop>()
            .init_resource::<passenger::Rescues>()
            .init_resource::<MoverGlobal>()
            .init_resource::<TrackedVehicles>()
            .init_resource::<shot::TrajectoryCasts>()
            .init_resource::<shot::LocalTrajectoryGos>()
            .init_resource::<targeting::TrajectoryTargeting>()
            // After the object handlers, whose commands spawn the unit this reads.
            .net_handler(SessionEventKind::ObjectCreate, on_object_create)
            .net_handler(SessionEventKind::Connected, on_login)
            .net_handler(SessionEventKind::PlayerVehicleData, on_player_vehicle_data)
            .net_handler(
                SessionEventKind::CancelExpectedRideVehicleAura,
                on_cancel_expected_ride,
            )
            .add_systems(Startup, load_vehicle_tables.after(AssetSet::Open))
            // A vehicle's grab and throw keys end its passengers' waits in the key's handler
            // (`0x732875`, `0x73293c`), inside the scene's time advance (`0x81c9c0` at `0x79ac08`).
            .add_systems(
                PostUpdate,
                passenger::answer_vehicle_keys
                    .run_if(passenger::a_passenger_waits)
                    .in_set(crate::units::creature_anim::KeyRounds)
                    .after(crate::spell::swing_refusal::show_swing_refusal)
                    .before(crate::units::creature_anim::route_swing_impacts),
            )
            .add_systems(
                Update,
                (
                    // The seats the frame's creates brought and the waits that are over; a packet's
                    // own change runs in its turn.
                    passenger::track_passengers
                        .in_set(crate::game_loop::NetStep::Packets)
                        .after(benilla_world::schedule::WorldStage::Net),
                    // The passengers' walk (`0x74b130` at `0x4fa7ae`, each `0x74b0b0` -> `0x74af70`)
                    // heads the world update, ahead of the camera (`0x607b00` at `0x4fa7bc`).
                    // Behind the far sight's leg (`0x4fa76c`).
                    // Then each stands where its vehicle carries it, which the camera reads.
                    (passenger::walk_passengers, ride::follow_vehicles)
                        .chain()
                        .in_set(crate::game_loop::WorldStep::Passengers)
                        .after(crate::player::far_sight::world_update_leg),
                    // The mover's vehicle rig facts after the packet stream: its legal facing range
                    // (`0x6eaa50`, read by the key turn clamp `0x6f0f70` and the free-look sync
                    // `0x6023d0` through `0x71c1e0`) and its fixed rendered facing (`0x73dab0`),
                    // which the movement idle's gait and the camera read later in the frame.
                    refresh_vehicle_rig.in_set(crate::windows::unit::UnitFeed),
                    // After the aim's power is read, and the frame's move, pose and casts.
                    // The trajectory update (`0x6fe7e0` at `0x4fabb2`) is the world update's: it
                    // reads the release keys the last frame's render fired (`0x81c9c0` at
                    // `0x79ac08`), ahead of this frame's.
                    shot::send_trajectory_casts.in_set(crate::game_loop::WorldStep::Tail),
                    // After the frame's sends, which name the spell it draws, and its pose.
                    targeting::update_trajectory_targeting
                        .in_set(crate::game_loop::WorldStep::Tail)
                        .after(shot::send_trajectory_casts)
                        .run_if(targeting::preview_may_run),
                    // The vehicle camera's state, in the camera update (`0x607b00` calls `0x606f90`
                    // at `0x607b71`, it `0x600970` at `0x606fe0`, it `0x75af40` at `0x600984`),
                    // behind this frame's walk and ahead of the seat; the next movement idle reads it.
                    camera::feed_vehicle_camera
                        .in_set(crate::game_loop::WorldStep::Camera)
                        .before(crate::player::CameraSeatSet),
                    // With the entity visuals, after the rigs are built and any mount re-seat.
                    (
                        transit::ride_transits,
                        ride::ride_seats,
                        ride::sweep_seat_anchors,
                        transit::sweep_transit_anchors,
                    )
                        .chain()
                        .in_set(crate::units::entities::EntityVisualsSet)
                        .after(crate::units::entities::MountReseatSet)
                        // On the rig the frame's display swap rebuilt, which 12340 swapped in the
                        // poll, ahead of its passengers' walk (`0x74b130` at `0x4fa7ae`).
                        .after(crate::units::entities::DisplaySwapSet),
                ),
            )
            // The input control's per-frame step's angle report (`0x4fa33c` -> `0x5fab70`, its
            // pitching mover report at `0x5fac4b`): in the world frame's work after the object
            // track (`0x4fa329`) and ahead of the interact target (`0x4fa34a`). The step's
            // free-look facing sync (`0x5fabaf`-`0x5fac29`) is behind the joystick gate
            // (`0x5faba2`, `0x5fabaf`), not taken (no joystick).
            .add_systems(
                crate::game_loop::WorldFrameWork,
                report_vehicle_aim_angle
                    .after(crate::windows::tooltip::MouseoverTrackSet)
                    .before(crate::windows::session::update_interact_target),
            )
            // The aim preview's strip and decal, after the frame's stream clear.
            .add_systems(
                PostUpdate,
                // The render's effect stream (`0x4f8ea0`).
                targeting::push_trajectory_targeting
                    .in_set(benilla_world::schedule::WorldWork::Render)
                    .run_if(targeting::preview_shown),
            );
        // The aim preview's held cast ends with its go or its refusal.
        targeting::register(app);
    }
}

fn load_vehicle_tables(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let (loaded, sounds) = {
        let mut chain = assets.chain.lock_recover();
        (
            benilla_formats::load_vehicles(&mut chain),
            benilla_formats::load_sound_kit_catalog(&mut chain),
        )
    };
    let catalog = match loaded {
        Ok(catalog) => catalog,
        Err(e) => {
            warn!("vehicle: the vehicle tables failed — no unit holds a vehicle: {e:#}");
            return;
        }
    };
    // Only the seats' sounds are named in an event, so only theirs are kept.
    let sound_names = match sounds {
        Ok(kits) => catalog
            .seats
            .values()
            .flat_map(|s| [s.enter_ui_sound_id, s.exit_ui_sound_id])
            .filter_map(|id| Some((id, kits.get(id)?.name.clone())))
            .collect(),
        Err(e) => {
            warn!("vehicle: SoundEntries failed — the seat events name no sound: {e:#}");
            HashMap::new()
        }
    };
    let indicators = catalog
        .indicators
        .iter()
        .map(|(&id, ind)| {
            let seats = ind
                .seats
                .iter()
                .map(|s| (s.virtual_seat_index, s.x, s.y))
                .collect();
            (
                id,
                VehicleIndicatorView {
                    texture: ind.background_texture.clone(),
                    seats,
                },
            )
        })
        .collect();
    commands.insert_resource(VehicleTables {
        catalog: Arc::new(catalog),
        sound_names: Arc::new(sound_names),
        indicators: Arc::new(indicators),
    });
}

/// The create block's vehicle (`0x73c260`), built before post-init, so it fires nothing, and the
/// unit's extra movement flags.
fn on_object_create(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    holders: Query<(), With<Vehicle>>,
    tables: Res<VehicleTables>,
    mut listed: ResMut<TrackedVehicles>,
    mut commands: Commands,
) {
    let SessionEvent::ObjectCreate {
        guid,
        vehicle,
        mover,
        ..
    } = ev
    else {
        return;
    };
    let Some(&e) = index.0.get(&guid) else {
        return;
    };
    if let Some((id, raw_facing)) = vehicle {
        // A new or re-enabled unit is listed by its row (`0x7401b0`, `0x723a2d`); a held one's create is neither.
        if !holders.contains(e)
            && tables
                .vehicle(id)
                .is_some_and(|r| r.flags & VEHICLE_FLAG_TRACKED != 0)
        {
            listed.add(guid);
        }
        commands.entity(e).insert(Vehicle { id, raw_facing });
    }
    // The extra flags a vehicle's aim reads and reports (`CMovement+0x44`).
    if let Some(m) = mover.filter(|m| m.flags2 != 0) {
        commands.entity(e).insert(aim::MoveFlags2(m.flags2));
    }
}

/// A login starts the unit system (`0x742220`).
fn on_login(In(ev): In<SessionEvent>, mut commands: Commands) {
    if let SessionEvent::Connected { .. } = ev {
        commands.queue(init_unit_system);
    }
}

/// `PLAYER_GAINS_VEHICLE_DATA` for our player with the vehicle's indicator (`0x74bbd0`).
fn gains(ui: &mut UiEvents, guid: u64, indicator: u32) {
    ui.write(move |s| {
        s.fire_unit_event(
            guid,
            "PLAYER_GAINS_VEHICLE_DATA",
            vec![ScriptValue::Int(i64::from(indicator))],
        )
    });
}

/// `SMSG_PLAYER_VEHICLE_DATA` (`0x716db0`) on a held unit: a vehicle id gives it a vehicle, or
/// re-points the one it has (`0x7580f0`, no event); 0 takes it away (`0x74c7b0`). Our player's
/// gain and loss fire in the handler's turn, once its write applies.
#[allow(clippy::too_many_arguments)] // a Bevy system's full input set
fn on_player_vehicle_data(
    In(ev): In<SessionEvent>,
    index: Res<GuidIndex>,
    units: Query<(&ObjectStore, &Transform, Option<&Vehicle>)>,
    self_guid: Res<SelfGuid>,
    tables: Res<VehicleTables>,
    mut ui: ResMut<UiEvents>,
    mut commands: Commands,
) {
    let SessionEvent::PlayerVehicleData { guid, vehicle_id } = ev else {
        return;
    };
    let Some(&e) = index.0.get(&guid) else {
        return;
    };
    let Ok((store, tf, held)) = units.get(e) else {
        return;
    };
    if !store.is_unit() {
        return;
    }
    let ours = self_guid.0 == Some(guid);
    // The write, then our player's event once it applies: `Some(indicator)` a gain, `None` a loss.
    let signal = match (vehicle_id, held) {
        (0, None) => None,
        (0, Some(_)) => {
            // Its passengers leave it first (`0x757bbc`).
            commands.queue(move |world: &mut World| {
                vehicle_disabled(world, guid, e);
                if let Ok(mut unit) = world.get_entity_mut(e) {
                    unit.remove::<Vehicle>();
                }
            });
            ours.then_some(None)
        }
        (id, Some(v)) => {
            commands.entity(e).insert(Vehicle { id, ..*v });
            None
        }
        (id, None) => {
            let raw_facing = tf.rotation.to_euler(EulerRot::YXZ).0;
            commands.entity(e).insert(Vehicle { id, raw_facing });
            ours.then(|| Some(tables.vehicle(id).map_or(0, |v| v.ui_indicator_id)))
        }
    };
    match signal {
        Some(Some(indicator)) => gains(&mut ui, guid, indicator),
        Some(None) => {
            ui.write(move |s| s.fire_unit_event(guid, "PLAYER_LOSES_VEHICLE_DATA", vec![]))
        }
        None => {}
    }
}

/// `SMSG_ON_CANCEL_EXPECTED_RIDE_VEHICLE_AURA` (`0x800510`): our seat's stop ends (`0x747900`).
fn on_cancel_expected_ride(In(ev): In<SessionEvent>, mut stop: ResMut<SeatStop>) {
    if let SessionEvent::CancelExpectedRideVehicleAura = ev {
        stop.at = None;
    }
}

/// The UI's world entry's vehicle step (`0x52829e` -> `0x757180`): the sliders' bare reset
/// (`0x74c5a0` with no unit), then a player already holding a vehicle with a record gains it
/// again (`0x74bbd0`).
pub(crate) fn enter_world(world: &mut World) {
    control::update_sliders(world, None);
    let held = (|| {
        let me = world.get_resource::<SelfGuid>()?.0?;
        let e = *world.get_resource::<GuidIndex>()?.0.get(&me)?;
        let v = world.get::<Vehicle>(e)?;
        let rec = world.get_resource::<VehicleTables>()?.vehicle(v.id)?;
        Some((me, rec.ui_indicator_id))
    })();
    if let Some((me, indicator)) = held {
        crate::ui_host::script::safe_world::lend(world, |s| {
            s.fire_unit_event(
                me,
                "PLAYER_GAINS_VEHICLE_DATA",
                vec![ScriptValue::Int(i64::from(indicator))],
            )
        });
    }
}

/// The seat facts the verbs read.
fn seat_view(s: &VehicleSeatRec) -> VehicleSeatView {
    VehicleSeatView {
        flags: s.flags,
        flags_b: s.flags_b,
        skin: s.ui_skin,
    }
}

/// The units the vehicle walks read: every vehicle, every rider and every passenger, an exiting one
/// whose transport has already cleared among them.
type VehicleUnits<'w, 's> = Query<
    'w,
    's,
    (
        &'static benilla_session::net::Guid,
        &'static ObjectStore,
        Option<&'static TransportRider>,
        Option<&'static Passenger>,
        Option<&'static Vehicle>,
    ),
    Or<(With<Vehicle>, With<TransportRider>, With<Passenger>)>,
>;

/// The vehicle state the verbs read at the call (`0x613600`, `0x74c650`, `0x757550`, `0x5fb560`,
/// `0x5f9d20`), and the launch power `VehicleAimSetNormPower` writes in its call (`0x5f9f37`).
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct VehicleLive<'w, 's> {
    units: VehicleUnits<'w, 's>,
    /// Every held object, the mover's held test.
    stores: Query<'w, 's, (), With<ObjectStore>>,
    /// A driven vehicle's reported pitch, the aim unit's when the mover sits in its control seat.
    remote: Query<'w, 's, &'static crate::net::RemoteMotion>,
    index: Option<Res<'w, GuidIndex>>,
    self_guid: Option<Res<'w, SelfGuid>>,
    mover: Option<Res<'w, MoverGlobal>>,
    group: Option<Res<'w, crate::windows::party::GroupState>>,
    names: Option<Res<'w, crate::units::names::NameCache>>,
    tables: Option<Res<'w, VehicleTables>>,
    aim: Option<ResMut<'w, aim::VehicleAim>>,
    player: Option<Res<'w, crate::player::Player>>,
    spells: Option<Res<'w, crate::windows::action::Spells>>,
}

impl VehicleLive<'_, '_> {
    /// The held unit `guid` among the vehicles and riders.
    #[allow(clippy::type_complexity)] // the query's own item
    fn held(
        &self,
        guid: u64,
    ) -> Option<(
        &ObjectStore,
        Option<&TransportRider>,
        Option<&Passenger>,
        Option<&Vehicle>,
    )> {
        let &e = self.index.as_ref()?.0.get(&guid)?;
        let (_, store, rider, p, v) = self.units.get(e).ok()?;
        Some((store, rider, p, v))
    }

    fn vehicle_of(&self, guid: u64) -> Option<&Vehicle> {
        self.held(guid)?.3
    }

    fn me(&self) -> u64 {
        self.self_guid.as_ref().and_then(|g| g.0).unwrap_or(0)
    }

    /// What the seat walk reads of every vehicle and rider.
    fn facts(&self, tables: &VehicleTables) -> HashMap<u64, seats::UnitFacts> {
        self.units
            .iter()
            .map(|(guid, store, rider, p, v)| {
                let facts = seats::UnitFacts {
                    transport: rider.map_or(0, |r| r.transport_guid),
                    seat: rider.map_or(-1, |r| r.seat),
                    passenger: p.is_some(),
                    vehicle: v.map(|v| v.id).filter(|&id| tables.vehicle(id).is_some()),
                    is_player: matches!(store.0.object_type(), Some(ObjectType::Player)),
                    name: self
                        .names
                        .as_deref()
                        .and_then(|n| n.peek_unit(guid.0, Some(store)))
                        .map(str::to_string),
                };
                (guid.0, facts)
            })
            .collect()
    }

    /// The aim verbs' unit for `guid` at `pitch`, with its vehicle record's aim columns.
    fn aim_unit(&self, guid: u64, pitch: f32) -> AimUnit {
        let rec = self
            .vehicle_of(guid)
            .and_then(|v| self.tables.as_ref()?.vehicle(v.id))
            .map(|r| AimRec {
                flags: r.flags,
                pitch_min: r.pitch_min,
                pitch_max: r.pitch_max,
            });
        AimUnit { guid, pitch, rec }
    }

    /// The mover's movement pitch (`[mover]`'s vtable `+0x14c`).
    fn pitch(&self) -> f32 {
        self.player.as_deref().map_or(0.0, |p| p.driven.block.pitch)
    }

    /// `VehicleAimSetNormPower`'s write.
    pub(crate) fn set_power(&mut self, power: f32) -> bool {
        match self.aim.as_mut() {
            Some(aim) => {
                aim.power = power;
                true
            }
            None => false,
        }
    }
}

impl VehicleRead for VehicleLive<'_, '_> {
    fn unit(&self, guid: u64) -> Option<VehicleUnitView> {
        let tables = self.tables.as_deref()?;
        let Some((store, rider, p, v)) = self.held(guid) else {
            // An unheld group member by the party record's seat id.
            let held = self.index.as_ref().is_some_and(|i| i.0.contains_key(&guid));
            let seat = self
                .group
                .as_ref()
                .filter(|_| !held)?
                .stats
                .get(&guid)?
                .vehicle_seat
                .filter(|&id| id > 0)
                .and_then(|id| tables.catalog.seats.get(&id))?;
            return Some(VehicleUnitView {
                seat: Some(seat_view(seat)),
                ..Default::default()
            });
        };
        // `0x613600`: the seat of the unit's vehicle transport by its seat byte, on a transport
        // holding a vehicle; the passenger state apart (`0x6134a0`), which an exit keeps after
        // its transport clears.
        let seat = rider
            .filter(|r| passenger::is_vehicle_transport(r.transport_guid) && r.seat >= 0)
            .and_then(|r| {
                let v = self.vehicle_of(r.transport_guid)?;
                tables.seat(v.id, usize::try_from(r.seat).ok()?)
            });
        let mut view = (p.is_some() || seat.is_some()).then(|| VehicleUnitView {
            state: p.map_or(0, |p| p.state),
            seat: seat.map(seat_view),
            controlling: p
                .is_some_and(|p| p.state == SEATED && store.0.unit_charm() == Some(p.vehicle)),
            ..Default::default()
        });
        // `UnitPowerType`'s vehicle arm: only a record with flag `0x100000` (`0x60f1b8`).
        if let Some(rec) = v
            .and_then(|v| tables.vehicle(v.id))
            .filter(|r| r.flags & 0x0010_0000 != 0)
        {
            view.get_or_insert_with(Default::default).power_displays = rec.power_display_ids;
        }
        view
    }

    fn root(&self, guid: u64) -> Option<u64> {
        let facts = self.facts(self.tables.as_deref()?);
        seats::root_vehicle(&facts, guid, 0)
    }

    fn tree(&self, root: u64) -> Option<VehicleTree> {
        let tables = self.tables.as_deref()?;
        seats::tree(&self.facts(tables), tables, root, self.mover())
    }

    /// The mover global's guid while the object manager holds it, as every verb resolves it
    /// first (`0x5fb681`, `0x5fb560`).
    fn mover(&self) -> u64 {
        let guid = self.mover.as_ref().map_or(0, |m| m.0);
        let held = self
            .index
            .as_ref()
            .and_then(|i| i.0.get(&guid))
            .is_some_and(|&e| self.stores.contains(e));
        if held {
            guid
        } else {
            0
        }
    }

    fn player_vehicle(&self) -> Option<u64> {
        Some(self.held(self.me())?.2?.vehicle)
    }

    fn input_seat_flags(&self) -> Option<u32> {
        let (me, mover) = (self.me(), self.mover());
        let p = self.held(me)?.2.copied()?;
        if p.state != SEATED || mover == 0 || (p.vehicle != mover && me != mover) {
            return None;
        }
        let v = self.vehicle_of(p.vehicle)?;
        Some(self.tables.as_ref()?.seat(v.id, usize::from(p.seat))?.flags)
    }

    fn aim(&self) -> Option<AimUnit> {
        let mover = self.mover();
        if mover == 0 {
            return None;
        }
        // `0x5f9d20`: the vehicle the mover sits seated in a control seat of, at its reported
        // pitch, else the mover at our aim.
        let tables = self.tables.as_deref()?;
        let control = self
            .held(mover)
            .and_then(|(_, _, p, _)| p.copied())
            .filter(|p| p.state == SEATED)
            .filter(|p| {
                self.vehicle_of(p.vehicle)
                    .and_then(|v| tables.seat(v.id, usize::from(p.seat)))
                    .is_some_and(|s| s.flags & 0x800 != 0)
            });
        Some(match control {
            Some(p) => {
                let pitch = self
                    .index
                    .as_ref()
                    .and_then(|i| i.0.get(&p.vehicle))
                    .and_then(|&e| self.remote.get(e).ok())
                    .map_or(0.0, |r| r.pitch);
                self.aim_unit(p.vehicle, pitch)
            }
            None => self.aim_unit(mover, self.pitch()),
        })
    }

    fn mover_aim(&self) -> Option<AimUnit> {
        let mover = self.mover();
        (mover != 0).then(|| self.aim_unit(mover, self.pitch()))
    }

    fn aim_power(&self) -> f32 {
        self.aim.as_ref().map_or(0.0, |a| a.power)
    }

    fn indicator(&self, id: u32) -> Option<VehicleIndicatorView> {
        self.tables.as_ref()?.indicators.get(&id).cloned()
    }

    fn power_display(&self, id: u32) -> Option<PowerDisplayView> {
        let row = self.spells.as_ref()?.power_displays.get(id)?;
        Some(PowerDisplayView {
            actual_type: row.actual_type,
            tag: row.tag.clone(),
            rgb: row.rgb,
        })
    }
}

/// One vehicle verb's request inside its call: its send, its pitch or its key; a pitch's angle
/// update raised in turn (`0x5fb3f3`).
pub(crate) fn run_request(world: &mut World, request: VehicleRequest) {
    let at = crate::player::mover_sync::input_time(world);
    if sets_mover_pitch(world, request) {
        crate::player::mover_sync::set_ends_auto_move(world);
        // Then the loot, ahead of the pitch's event (`0x72eb53`).
        crate::windows::loot::close_on_move_start_now(world);
    }
    let Ok((angles, leave)) = world.run_system_cached_with(request_step, (request, at)) else {
        return;
    };
    if let Some(to) = leave {
        if to.is_none() && !dismisses_vehicle(world) {
            return;
        }
        let at = crate::host::async_clock::frame_now(world);
        stop_seat(world, at);
        crate::player::mover_sync::queue_leave(world, to, at);
    }
    if !angles.is_empty() {
        let mut ui = world.get_resource_or_init::<UiEvents>();
        for angle in angles {
            ui.fire("VEHICLE_ANGLE_UPDATE", control::angle_args(angle));
        }
    }
}

/// Whether `request` is a pitch set on the mover (`0x5fb3a0` -> `0x72ead0` at `0x5fb47b`), which
/// `VehicleAimIncrement` makes on foot too (`0x5fb4b0`); a full-speed pitcher takes another set.
fn sets_mover_pitch(world: &World, request: VehicleRequest) -> bool {
    let mover = world.get_resource::<MoverGlobal>().map_or(0, |m| m.0);
    let on_mover = match request {
        VehicleRequest::Pitch { unit, .. } => unit == mover,
        VehicleRequest::AimChange(_) => true,
        _ => false,
    };
    on_mover
        && mover != 0
        && world
            .get_resource::<crate::player::Player>()
            .is_some_and(|p| p.move_flags2() & aim::FLAG2_FULL_SPEED_PITCHING == 0)
}

/// The exit's pet dismiss (`0x74c849`): true when it is the vehicle's own (`0x5d47fe`); a pet other
/// than the vehicle takes the dismiss order, and one we cannot use none (`0x5d46fa`).
fn dismisses_vehicle(world: &mut World) -> bool {
    use benilla_ui::script::{PetMenuOutcome, ScriptValue, PET_DISMISS_MS};
    match world.run_system_cached(crate::windows::pet::dismiss_step) {
        Ok(PetMenuOutcome::VehicleExit) => true,
        Ok(PetMenuOutcome::DismissStart) => {
            world
                .get_resource_or_init::<UiEvents>()
                .fire("PET_DISMISS_START", vec![ScriptValue::Int(PET_DISMISS_MS)]);
            false
        }
        _ => false,
    }
}

/// Our passenger's stop (`0x747fa0`) at the frame's time `at`: seated, its input stops
/// (`0x747fd1`), then its seat (`0x747fd6`).
fn stop_seat(world: &mut World, at: u32) {
    let mut me = world.query_filtered::<&Passenger, With<benilla_session::net::SelfPlayer>>();
    if !me.single(world).is_ok_and(|p| p.state == SEATED) {
        return;
    }
    crate::player::mover_sync::stop_input(world, at);
    let now = world
        .get_resource::<Time<Real>>()
        .map_or(0.0, |t| t.elapsed_secs_f64());
    world.get_resource_or_init::<SeatStop>().at = Some(now);
}

/// `AttributesEx7` whose cast stops us ahead of its packet (`0x80b4b4`).
const ATTR_EX7_STOPS_AT_CAST: u32 = 0x80;

/// The cast send's stops ahead of its packet (`0x80b4ac`-`0x80b4de`), for `spell_id` cast by
/// `caster` (`None` ours) when that is the active mover: our passenger's stop, then the mover's
/// move stop at the frame's time (`0x6ecde0`), which the movement update sends after the packet.
pub(crate) fn stop_for_cast(world: &mut World, caster: Option<u64>, spell_id: u32) {
    let stops = world
        .get_resource::<crate::windows::action::Spells>()
        .and_then(|s| s.catalog.get(spell_id))
        .is_some_and(|d| d.attributes_ex7 & ATTR_EX7_STOPS_AT_CAST != 0);
    let mover = world.get_resource::<MoverGlobal>().map_or(0, |m| m.0);
    let caster = caster.or_else(|| world.get_resource::<SelfGuid>().and_then(|g| g.0));
    if !stops || mover == 0 || caster != Some(mover) {
        return;
    }
    let at = crate::host::async_clock::frame_now(world);
    stop_seat(world, at);
    crate::player::mover_sync::queue_stop(world, at);
}

/// A request's send. With the player's transport the mover, a request is the controlled
/// vehicle's own, on the mover's queue once our seat stops ([`stop_seat`]): a seat switch or step
/// (`0x74ca90`, `0x74c8b0`, `0x74c9a0`), or the dismiss, which the seat must allow (`0x5d46f0`,
/// flag `0x2000000`), handed back as the seat asked for. Otherwise the plain request.
#[allow(clippy::type_complexity)] // the mover's facts, one query
fn request_step(
    In((request, at)): In<(VehicleRequest, u32)>,
    net: Option<Res<benilla_session::net::NetCommands>>,
    me: Query<Option<&Passenger>, With<benilla_session::net::SelfPlayer>>,
    mut units: Query<
        (
            &Transform,
            Option<&Vehicle>,
            Option<&aim::MoveFlags2>,
            Option<&mut crate::net::RemoteMotion>,
        ),
        With<ObjectStore>,
    >,
    (index, global): (Res<GuidIndex>, Option<Res<MoverGlobal>>),
    mut player: Option<ResMut<crate::player::Player>>,
    tables: Res<VehicleTables>,
    mut aim: ResMut<aim::VehicleAim>,
) -> (aim::Angles, Option<Option<(u64, u8)>>) {
    let mut angles = Vec::new();
    let mut leave = None;
    let Some(net) = net else {
        return (angles, leave);
    };
    let net = net.into_inner();
    // The mover global's unit as the verbs resolve it (`[0xca1238]`), held or none.
    let mover_entity = global
        .map(|g| g.0)
        .filter(|&g| g != 0)
        .and_then(|g| Some((g, *index.0.get(&g)?)))
        .filter(|&(_, e)| units.contains(e));
    let (mover, mover_vehicle) = mover_entity.map_or((0, None), |(g, e)| {
        let (_, v, ..) = units.get(e).expect("held");
        (g, v.copied())
    });
    let mover_rec = mover_vehicle.and_then(|v| tables.vehicle(v.id));
    let seated = me.single().ok().flatten().copied();
    let controlled = mover != 0 && seated.is_some_and(|p| p.vehicle == mover);
    let cmd = match request {
        VehicleRequest::Eject(guid) => Some(VehicleCommand::ByGuid {
            opcode: opcode::CMSG_EJECT_PASSENGER,
            guid,
        }),
        VehicleRequest::SwitchSeat { vehicle, seat } if controlled => {
            leave = Some(Some((vehicle, seat)));
            None
        }
        VehicleRequest::SwitchSeat { vehicle, seat } => {
            Some(VehicleCommand::SwitchSeat { vehicle, seat })
        }
        // A zero guid with seat `0xff` or 1 steps back or on (`0x71f0c0`).
        VehicleRequest::PrevSeat if controlled => {
            leave = Some(Some((0, 0xff)));
            None
        }
        VehicleRequest::NextSeat if controlled => {
            leave = Some(Some((0, 1)));
            None
        }
        VehicleRequest::PrevSeat => Some(VehicleCommand::Empty(
            opcode::CMSG_REQUEST_VEHICLE_PREV_SEAT,
        )),
        VehicleRequest::NextSeat => Some(VehicleCommand::Empty(
            opcode::CMSG_REQUEST_VEHICLE_NEXT_SEAT,
        )),
        VehicleRequest::Exit if controlled => {
            let our_seat = seated.and_then(|p| tables.seat(mover_vehicle?.id, usize::from(p.seat)));
            leave = our_seat
                .is_some_and(|s| s.flags & 0x200_0000 != 0)
                .then_some(None);
            None
        }
        VehicleRequest::Exit => Some(VehicleCommand::Empty(opcode::CMSG_REQUEST_VEHICLE_EXIT)),
        // The mover's pitch, at our aim; or the aim unit's own, the vehicle the mover sits in a
        // control seat of, which `VehicleAimRequestNormAngle` asks (`0x5fb8c0`).
        VehicleRequest::Pitch { unit, pitch } => {
            if unit == mover && mover != 0 {
                if let Some(p) = player.as_deref_mut() {
                    aim::set_pitch(
                        &mut aim,
                        p,
                        mover_rec.map(aim::AimRow::of),
                        pitch,
                        at,
                        &mut angles,
                    );
                }
            } else if let Some(e) = index.0.get(&unit).copied().filter(|_| mover != 0) {
                if let Ok((tf, v, f, motion)) = units.get_mut(e) {
                    let rec = v.and_then(|v| tables.vehicle(v.id));
                    let unit_pose = aim::MoverPose {
                        guid: unit,
                        flags: motion.as_deref().map_or(MoveFlags::empty(), |m| m.flags),
                        flags2: f.map_or(0, |f| f.0),
                        pos: benilla_assets::coords::bevy_to_wow(tf.translation),
                        orientation: tf
                            .rotation
                            .to_euler(EulerRot::YXZ)
                            .0
                            .rem_euclid(std::f32::consts::TAU),
                    };
                    let set =
                        aim::set_unit_pitch(&unit_pose, rec, mover_rec, pitch, net, &mut angles);
                    if let (Some(set), Some(mut motion)) = (set, motion) {
                        motion.pitch = set;
                    }
                }
            }
            None
        }
        // `0x5fb4b0`: the held aim, else the mover's pitch, plus the step.
        VehicleRequest::AimChange(delta) => {
            if mover != 0 {
                if let Some(p) = player.as_deref_mut() {
                    let from = aim.stored.unwrap_or(p.driven.block.pitch);
                    aim::set_pitch(
                        &mut aim,
                        p,
                        mover_rec.map(aim::AimRow::of),
                        from + delta,
                        at,
                        &mut angles,
                    );
                }
            }
            None
        }
        VehicleRequest::PitchKey { up, held } => {
            aim.keys[usize::from(!up)] = held;
            None
        }
    };
    if let Some(cmd) = cmd {
        let _ = net.0.send(ClientCommand::Vehicle(cmd));
    }
    (angles, leave)
}

/// The mover's vehicle rig facts after the packet stream: its legal facing range
/// (`0x6eaa50`) about the deck it rides, which the key turn clamp (`0x6f0f70`) and the free-look
/// sync (`0x6023d0`, through `0x71c1e0`) read, and whether its rendered facing is fixed
/// (`0x73dab0`). Mouselook's vehicle pitch itself runs in the relative move (`0x5fba60` at
/// `0x512ce7`), which reads these facts live.
#[allow(clippy::type_complexity)] // the mover's facts, one query
fn refresh_vehicle_rig(
    mover: Query<(Option<&Vehicle>, Option<&Passenger>), With<benilla_session::net::ActiveMover>>,
    player: Option<Res<crate::player::Player>>,
    tables: Res<VehicleTables>,
    rig: Option<ResMut<crate::player::CameraControl>>,
) {
    let Some(mut rig) = rig else {
        return;
    };
    rig.vehicle_facing = None;
    rig.vehicle_fixed_facing = false;
    let Some(player) = player else {
        return;
    };
    let Ok((vehicle, seat)) = mover.single() else {
        return;
    };
    let rec = vehicle.and_then(|v| tables.vehicle(v.id));
    let in_motion = seat.is_some_and(|p| matches!(p.state, 2 | 5));
    rig.vehicle_fixed_facing = in_motion || rec.is_some_and(facing::fixed_render_facing);
    if let Some(rec) = rec {
        // The limits sit about the vehicle's own facing, relative to any transport it rides.
        let deck = player.transport_yaw();
        rig.vehicle_facing = vehicle
            .and_then(|v| facing::legal_range(rec, v.raw_facing))
            .map(|(min, max)| (min + deck, max + deck));
    }
}

/// `VEHICLE_ANGLE_UPDATE` for a pitch set's own angle report (`0x5fa910`), raised where the set
/// ran (`0x5fb494`).
pub(crate) fn raise_angle(world: &mut World, angle: [f32; 2]) {
    crate::ui_host::script::safe_world::raise(
        world,
        "VEHICLE_ANGLE_UPDATE",
        control::angle_args(angle),
    );
}

/// The input control's per-frame step's angle report (`0x4fa33c` -> `0x5fab70`): a mover whose
/// movement flags hold `0xc0` (pitching) reports its pitch (`0x5fac35`-`0x5fac4b`) reading the
/// mover's pitch through `+0x14c`, with `0x5fa910` needing only a vehicle record.
fn report_vehicle_aim_angle(world: &mut World) {
    let ran = world.run_system_cached(pitching_angle);
    if let Some(angle) = crate::ui_host::script_calls::step_ran(ran).flatten() {
        raise_angle(world, angle);
    }
}

/// The angle a pitching mover reports, if it has a vehicle record.
fn pitching_angle(
    mover: Query<Option<&Vehicle>, With<benilla_session::net::ActiveMover>>,
    player: Option<Res<crate::player::Player>>,
    tables: Res<VehicleTables>,
) -> Option<[f32; 2]> {
    let player = player?;
    let vehicle = mover.single().ok()?;
    let rec = vehicle.and_then(|v| tables.vehicle(v.id)).filter(|_| {
        player.driven.block.flags
            & (benilla_movement::flags::PITCH_UP | benilla_movement::flags::PITCH_DOWN)
            != 0
    })?;
    Some(control::angle_update(rec, player.driven.block.pitch))
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::ObjectType;
    use benilla_protocol::ObjectFields;
    use bevy::ecs::system::RunSystemOnce;

    const ME: u64 = 0x10;
    const CART: u64 = 0xF150_0000_0000_0001;

    /// Each slot with a row and no rider is free; a two-seat mount with one rider has one left,
    /// and with both taken none, which the player-vehicle arm reads as no room.
    #[test]
    fn the_free_seat_mask_is_the_rows_less_the_riders() {
        let seats = [11, 12, 0, 0, 0, 0, 0, 0];
        assert_eq!(free_seat_mask(&seats, [].into_iter()), 0b11);
        assert_eq!(free_seat_mask(&seats, [1].into_iter()), 0b01);
        assert_eq!(free_seat_mask(&seats, [0, 1].into_iter()), 0);
        assert_eq!(free_seat_mask(&seats, [9].into_iter()), 0b11);
    }

    /// The arm answers for a free seat in our group, and not on the vehicle we ride.
    #[test]
    fn the_player_vehicle_arm_reads_the_seats_the_group_and_our_transport() {
        use bevy::ecs::system::SystemState;
        let mut catalog = VehicleCatalog::default();
        catalog.vehicles.insert(
            7,
            VehicleRec {
                seat_ids: [11, 12, 0, 0, 0, 0, 0, 0],
                ..Default::default()
            },
        );
        let mut w = World::new();
        w.insert_resource(VehicleTables {
            catalog: Arc::new(catalog),
            ..Default::default()
        });
        const BIKE: u64 = 0x20;
        let bike = w
            .spawn(Vehicle {
                id: 7,
                raw_facing: 0.0,
            })
            .id();
        let me = w.spawn(benilla_session::net::SelfPlayer).id();
        let mut state: SystemState<PlayerVehicles> = SystemState::new(&mut w);
        assert!(state.get(&w).takes_us(bike, BIKE, true));
        assert!(
            !state.get(&w).takes_us(bike, BIKE, false),
            "not in our group"
        );
        w.entity_mut(me).insert(Passenger {
            vehicle: BIKE,
            seat: 0,
            state: passenger::SEATED,
        });
        assert!(!state.get(&w).takes_us(bike, BIKE, true), "we ride it");
        w.entity_mut(me).remove::<Passenger>();
        w.spawn(Passenger {
            vehicle: BIKE,
            seat: 0,
            state: passenger::SEATED,
        });
        assert!(state.get(&w).takes_us(bike, BIKE, true), "one seat left");
        w.spawn(Passenger {
            vehicle: BIKE,
            seat: 1,
            state: passenger::SEATED,
        });
        assert!(!state.get(&w).takes_us(bike, BIKE, true), "full");
    }

    fn world() -> (World, Entity, Entity) {
        let mut w = World::new();
        // `OBJECT_FIELD_TYPE` (2): object and unit, and player for a player.
        let unit = |w: &mut World, t: ObjectType| {
            let mask = if t == ObjectType::Player { 0x19 } else { 0x9 };
            w.spawn((
                ObjectStore(
                    ObjectFields::from_pairs(&[(benilla_protocol::field::FIELD_OBJECT_TYPE, mask)])
                        .into_created(t),
                ),
                Transform::from_rotation(Quat::from_rotation_y(0.75)),
            ))
            .id()
        };
        let me = unit(&mut w, ObjectType::Player);
        let cart = unit(&mut w, ObjectType::Unit);
        let mut index = GuidIndex::default();
        index.0.insert(ME, me);
        index.0.insert(CART, cart);
        w.insert_resource(index);
        w.insert_resource(SelfGuid(Some(ME)));
        let mut cat = VehicleCatalog::default();
        cat.vehicles.insert(
            36,
            VehicleRec {
                id: 36,
                ui_indicator_id: 5,
                ..Default::default()
            },
        );
        w.insert_resource(VehicleTables {
            catalog: Arc::new(cat),
            ..Default::default()
        });
        w.init_resource::<UiEvents>();
        w.init_resource::<aim::VehicleAim>();
        w.init_resource::<SeatStop>();
        w.init_resource::<MoverGlobal>();
        // A VM whose listener logs every event with its arguments; `"player"` names us.
        let mut script = benilla_ui::script::UiScript::new().unwrap();
        script.set_unit_guids(&benilla_ui::script::UnitGuids {
            player: ME,
            ..Default::default()
        });
        script
            .run(
                "LOG = {} local f = CreateFrame('Frame') f:RegisterAllEvents() \
                 f:SetScript('OnEvent', function(_, e, ...) \
                   local t = { e } for i = 1, select('#', ...) do t[#t + 1] = tostring((select(i, ...))) end \
                   LOG[#LOG + 1] = table.concat(t, ' ') end)",
            )
            .unwrap();
        w.insert_non_send_resource(script);
        (w, me, cart)
    }

    /// The events the VM heard since the last look, the handlers' queue fired first.
    fn heard(w: &mut World) -> Vec<String> {
        crate::ui_host::script::live::fire_handler_events(w);
        w.non_send_resource::<benilla_ui::script::UiScript>()
            .eval::<Vec<String>>("local t = LOG LOG = {} return t")
            .unwrap()
    }

    fn data(w: &mut World, guid: u64, vehicle_id: u32) {
        w.run_system_once_with(
            on_player_vehicle_data,
            SessionEvent::PlayerVehicleData { guid, vehicle_id },
        )
        .unwrap();
    }

    /// Our player gains a vehicle with its indicator, a second id re-points it with no event, and
    /// 0 takes it away, each in the handler's turn; another unit's vehicle fires nothing.
    #[test]
    fn the_packet_gives_and_takes_a_vehicle() {
        let (mut w, me, cart) = world();
        data(&mut w, ME, 36);
        let v = *w.entity(me).get::<Vehicle>().expect("a vehicle");
        assert_eq!(v.id, 36);
        assert!(
            (v.raw_facing - 0.75).abs() < 1.0e-6,
            "the unit's facing: {v:?}"
        );
        assert_eq!(heard(&mut w), ["PLAYER_GAINS_VEHICLE_DATA player 5"]);

        data(&mut w, ME, 37);
        assert_eq!(w.entity(me).get::<Vehicle>().unwrap().id, 37);
        assert!(heard(&mut w).is_empty(), "a re-point fires nothing");

        data(&mut w, ME, 0);
        assert!(w.entity(me).get::<Vehicle>().is_none());
        assert_eq!(heard(&mut w), ["PLAYER_LOSES_VEHICLE_DATA player"]);

        data(&mut w, CART, 36);
        assert!(w.entity(cart).get::<Vehicle>().is_some());
        assert!(heard(&mut w).is_empty(), "not our player");
    }

    /// The world entry's step hides the sliders bare and re-fires a held vehicle's gain.
    #[test]
    fn world_entry_hides_the_sliders_and_refires_the_gain() {
        let (mut w, me, _) = world();
        w.entity_mut(me).insert(Vehicle {
            id: 36,
            raw_facing: 0.0,
        });
        enter_world(&mut w);
        assert_eq!(
            heard(&mut w),
            [
                "VEHICLE_ANGLE_SHOW",
                "VEHICLE_POWER_SHOW",
                "PLAYER_GAINS_VEHICLE_DATA player 5"
            ]
        );
        w.entity_mut(me).remove::<Vehicle>();
        enter_world(&mut w);
        assert_eq!(heard(&mut w), ["VEHICLE_ANGLE_SHOW", "VEHICLE_POWER_SHOW"]);
    }

    /// The setter runs its tail only on a new guid; the init runs it whatever the global held. A
    /// held mover with an aiming record fires `VEHICLE_UPDATE`, its shows and its angle; none, the
    /// bare shows alone.
    #[test]
    fn the_mover_setter_fires_its_tail_on_a_new_mover() {
        let (mut w, _, cart) = world();
        let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
        cat.vehicles.get_mut(&36).unwrap().flags = 0x400 | 0x40;
        cat.vehicles.get_mut(&36).unwrap().pitch_max = 1.0;
        w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
        // A creature we possess, which may move.
        w.entity_mut(cart).insert((
            Vehicle {
                id: 36,
                raw_facing: 0.0,
            },
            ObjectStore(
                ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                    (benilla_protocol::field::FIELD_UNIT_FLAGS, 0x100_0000),
                ])
                .into_created(ObjectType::Unit),
            ),
        ));
        w.resource_mut::<aim::VehicleAim>().power = 0.5;
        set_active_mover(&mut w, CART);
        assert_eq!(
            heard(&mut w),
            [
                "VEHICLE_UPDATE",
                "VEHICLE_ANGLE_SHOW 1",
                "VEHICLE_POWER_SHOW",
                "VEHICLE_ANGLE_UPDATE 0 0"
            ]
        );
        assert_eq!(
            w.resource::<aim::VehicleAim>().power,
            0.5,
            "the launch power is no mover's"
        );
        set_active_mover(&mut w, CART);
        assert!(heard(&mut w).is_empty(), "the same guid");
        set_active_mover(&mut w, 0);
        assert_eq!(heard(&mut w), ["VEHICLE_ANGLE_SHOW", "VEHICLE_POWER_SHOW"]);
        take_own_mover(&mut w, ME);
        take_own_mover(&mut w, ME);
        assert_eq!(heard(&mut w).len(), 6, "the init runs the tail each time");
    }

    /// A transition-anim wait (`flag 0x200`, `0x748073`) on the mover (`0x74ba6d`-`0x74ba7a`) or on
    /// its charmer (`0x74babf`-`0x74bac6`) holds the sliders bare; a charmer not held in the
    /// object manager falls to `UNIT_FLAG_POSSESSED` and our own body (`0x74bae1`-`0x74bb03`).
    #[test]
    fn a_transition_anim_wait_holds_the_sliders_bare() {
        let (mut w, me, cart) = world();
        let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
        cat.vehicles.get_mut(&36).unwrap().flags = 0x400 | 0x800;
        w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
        let store = |charmed_by: u32, flags: u32| {
            ObjectStore(
                ObjectFields::from_pairs(&[
                    (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x9),
                    (benilla_protocol::field::FIELD_UNIT_CHARMEDBY, charmed_by),
                    (benilla_protocol::field::FIELD_UNIT_CHARMEDBY + 1, 0),
                    (benilla_protocol::field::FIELD_UNIT_FLAGS, flags),
                ])
                .into_created(ObjectType::Unit),
            )
        };
        w.entity_mut(cart).insert((
            Vehicle {
                id: 36,
                raw_facing: 0.0,
            },
            store(ME as u32, 0),
        ));
        w.entity_mut(me).insert(Passenger {
            vehicle: CART,
            seat: 0,
            state: SEATED,
        });
        let shown = |w: &mut World| {
            control::update_sliders(w, Some(CART));
            heard(w)
        };
        assert_eq!(
            shown(&mut w),
            ["VEHICLE_ANGLE_SHOW 1", "VEHICLE_POWER_SHOW 1"],
            "a seated charmer enables the sliders"
        );
        w.entity_mut(me).insert(TransitWait::for_test(cart));
        assert_eq!(
            shown(&mut w),
            ["VEHICLE_ANGLE_SHOW", "VEHICLE_POWER_SHOW"],
            "the charmer waiting for its vehicle's anim"
        );
        w.entity_mut(me).remove::<TransitWait>();
        w.entity_mut(cart).insert(TransitWait::for_test(cart));
        assert_eq!(
            shown(&mut w),
            ["VEHICLE_ANGLE_SHOW", "VEHICLE_POWER_SHOW"],
            "the mover waiting for its own vehicle's anim"
        );
        w.entity_mut(cart).remove::<TransitWait>();
        const STRANGER: u64 = 0x21;
        w.entity_mut(cart).insert(store(STRANGER as u32, 0));
        assert_eq!(
            shown(&mut w),
            ["VEHICLE_ANGLE_SHOW", "VEHICLE_POWER_SHOW"],
            "an unheld charmer falls to the mover being another unit"
        );
        w.entity_mut(cart)
            .insert(store(STRANGER as u32, 0x100_0000));
        assert_eq!(
            shown(&mut w),
            ["VEHICLE_ANGLE_SHOW 1", "VEHICLE_POWER_SHOW 1"],
            "an unheld charmer falls to the possessed mover"
        );
    }

    /// A held passenger reads its seat on the vehicle and controls the vehicle it charms; an
    /// unheld group member reads the party record's seat id.
    #[test]
    fn the_live_view_reads_seats_at_the_call() {
        use bevy::ecs::system::SystemState;
        let (mut w, me, cart) = world();
        let mut cat = (*w.resource::<VehicleTables>().catalog).clone();
        cat.vehicles.get_mut(&36).unwrap().seat_ids[0] = 7;
        for (id, skin) in [(7, 1), (8, 0)] {
            cat.seats.insert(
                id,
                VehicleSeatRec {
                    id,
                    flags: 0x2000_0800,
                    ui_skin: skin,
                    ..Default::default()
                },
            );
        }
        w.resource_mut::<VehicleTables>().catalog = Arc::new(cat);
        w.entity_mut(cart).insert(Vehicle {
            id: 36,
            raw_facing: 0.0,
        });
        // `UNIT_FIELD_CHARM` (6-7) on us.
        let charm = ObjectFields::from_pairs(&[
            (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            (benilla_protocol::field::FIELD_UNIT_CHARM, CART as u32),
            (
                benilla_protocol::field::FIELD_UNIT_CHARM + 1,
                (CART >> 32) as u32,
            ),
        ])
        .into_created(ObjectType::Player);
        w.entity_mut(me).insert((
            benilla_session::net::Guid(ME),
            ObjectStore(charm),
            Passenger {
                vehicle: CART,
                seat: 0,
                state: SEATED,
            },
            TransportRider {
                transport_guid: CART,
                local_pos: [0.0; 3],
                local_orientation: 0.0,
                seat: 0,
            },
        ));
        w.entity_mut(cart).insert(benilla_session::net::Guid(CART));
        const FAR: u64 = 0x21;
        let mut group = crate::windows::party::GroupState::default();
        group.stats.insert(
            FAR,
            benilla_protocol::messages::PartyMemberStatsInfo {
                vehicle_seat: Some(8),
                ..Default::default()
            },
        );
        w.insert_resource(group);
        let mut state: SystemState<VehicleLive> = SystemState::new(&mut w);
        {
            let live = state.get_mut(&mut w);
            let mine = live.unit(ME).expect("seated");
            assert!(mine.controlling);
            assert_eq!(mine.seat.map(|s| s.skin), Some(1));
            let far = live.unit(FAR).expect("the party record's seat");
            assert_eq!((far.state, far.seat.map(|s| s.skin)), (0, Some(0)));
            // The cart is our root, its one slot ours; with no mover the seat flags stay unread.
            assert_eq!(live.root(ME), Some(CART));
            assert_eq!(live.tree(CART).map(|t| t.count), Some(1));
            assert_eq!(live.input_seat_flags(), None);
            assert_eq!(live.player_vehicle(), Some(CART));
        }
        // The cart our mover: our seat's flags answer, and the aim unit is the cart.
        w.resource_mut::<MoverGlobal>().0 = CART;
        let live = state.get_mut(&mut w);
        assert_eq!(live.input_seat_flags(), Some(0x2000_0800));
        assert_eq!(live.aim().map(|a| a.guid), Some(CART));
        // An exit under way: the transport has cleared, so no seat answers (`0x613600`), but the
        // passenger state still uses the vehicle (`0x6134a0`).
        w.entity_mut(me)
            .remove::<TransportRider>()
            .insert(Passenger {
                vehicle: CART,
                seat: 0,
                state: 5,
            });
        let live = state.get_mut(&mut w);
        let exiting = live.unit(ME).expect("still a passenger");
        assert_eq!((exiting.state, exiting.seat), (5, None));
    }

    /// A pitching mover's angle reports inside the input control's step (`0x4fa33c`), before any
    /// later system.
    #[test]
    fn a_pitching_movers_angle_fires_inside_its_step() {
        let mut rig = crate::ui_host::script_calls::raise_step_tests::RaiseRig::new(
            &["VEHICLE_ANGLE_UPDATE"],
            "select('#', ...)",
        );
        let mut cat = VehicleCatalog::default();
        cat.vehicles.insert(36, VehicleRec::default());
        let me = rig.me;
        let w = rig.world();
        w.insert_resource(VehicleTables {
            catalog: Arc::new(cat),
            ..Default::default()
        });
        w.entity_mut(me).insert((
            benilla_session::net::ActiveMover,
            Vehicle {
                id: 36,
                raw_facing: 0.0,
            },
        ));
        assert!(rig.frame(report_vehicle_aim_angle).is_empty(), "level");
        rig.world()
            .resource_mut::<crate::player::Player>()
            .driven
            .block
            .flags |= benilla_movement::flags::PITCH_UP;
        assert_eq!(
            rig.frame(report_vehicle_aim_angle),
            ["VEHICLE_ANGLE_UPDATE 2 1"]
        );
    }

    /// `0x80b4ac`-`0x80b4de`: a `0x80` cast by the active mover queues its move stop, a seated
    /// passenger's seat stopping with it (`0x747fa0`); not the bit or not the mover, neither.
    #[test]
    fn a_stopping_cast_stops_the_mover_and_a_seated_passenger() {
        use crate::player::move_queue::MoveEvent;
        const STOPS: u32 = 66218;
        const PLAIN: u32 = 100;
        let run = |seated: bool, mover: u64, caster: Option<u64>, spell: u32| {
            let (mut w, me, _) = world();
            let mut spells = crate::windows::action::Spells::empty_for_tests();
            spells.catalog = benilla_formats::SpellCatalog::from_displays(
                [(STOPS, 0x80), (PLAIN, 0)]
                    .map(|(id, attributes_ex7)| {
                        let display = benilla_formats::SpellDisplay {
                            attributes_ex7,
                            ..Default::default()
                        };
                        (id, display)
                    })
                    .into_iter()
                    .collect(),
            );
            w.insert_resource(spells);
            w.init_resource::<crate::player::Player>();
            w.resource_mut::<MoverGlobal>().0 = mover;
            w.entity_mut(me).insert(benilla_session::net::SelfPlayer);
            if seated {
                w.entity_mut(me).insert(Passenger {
                    vehicle: CART,
                    seat: 0,
                    state: SEATED,
                });
            }
            stop_for_cast(&mut w, caster, spell);
            let player = w.resource::<crate::player::Player>();
            (
                player.driven.queue.events().collect::<Vec<_>>(),
                w.resource::<SeatStop>().at.is_some(),
            )
        };
        let stop = vec![MoveEvent::Stop];
        assert_eq!(run(true, CART, Some(CART), STOPS), (stop.clone(), true));
        assert_eq!(run(false, ME, None, STOPS), (stop, false));
        assert_eq!(run(true, CART, Some(CART), PLAIN), (vec![], false));
        assert_eq!(run(false, ME, None, PLAIN), (vec![], false));
        assert_eq!(run(true, CART, None, STOPS), (vec![], false), "our cast");
        assert_eq!(
            run(false, ME, Some(CART), STOPS),
            (vec![], false),
            "a pet's"
        );
    }

    /// `VehicleAimIncrement`'s pitch set closes the loot inside its call (`0x5fb503` ->
    /// `0x72eb53`); a full-speed pitcher takes the other set (`0x5fb426`) and keeps it open.
    #[test]
    fn an_aim_request_that_sets_the_pitch_closes_the_loot() {
        for (flags2, closes) in [(0, true), (aim::FLAG2_FULL_SPEED_PITCHING, false)] {
            let mut world = World::new();
            let (tx, _rx) = crossbeam_channel::unbounded();
            world.insert_resource(benilla_session::net::NetCommands(tx));
            world.init_resource::<crate::items::Items>();
            world.init_resource::<crate::windows::loot::LootState>();
            world.init_resource::<GuidIndex>();
            world.init_resource::<VehicleTables>();
            world.init_resource::<aim::VehicleAim>();
            world.insert_resource(MoverGlobal(ME));
            let mut player = crate::player::Player::default();
            player.set_move_flags2(flags2);
            world.insert_resource(player);
            world
                .resource_mut::<crate::windows::loot::LootState>()
                .open_for_test(CART, 1, 0, Vec::new());

            run_request(&mut world, VehicleRequest::AimChange(0.1));

            let open = world
                .resource::<crate::windows::loot::LootState>()
                .source()
                .is_some();
            assert_eq!(!open, closes, "flags2 {flags2:#x}");
        }
    }
}
