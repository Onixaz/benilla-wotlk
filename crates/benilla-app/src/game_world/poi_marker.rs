//! The static POI slots a handler or verb writes: the selected quest's template point (slot 0,
//! minimap only, written by [`crate::windows::quest_log`]) and the guard's directions, the marker
//! `SMSG_GOSSIP_POI` drops on the minimap and world map (slot 1).
//!
//! The server volunteers `{flags, x, y, icon, data, name}` for a gossip option with an
//! `action_poi_id` (vmangos `PlayerMenu::SendPointOfInterest`, `GossipDef.cpp:253`); every
//! 5875-era row ships `icon = 6` (`ICON_POI_REDFLAG`) and `flags = 99`.
//!
//! The reference draws it as a landmark: the handler builds a synthetic `AreaPOI` record in static
//! slot 1, which the minimap's candidate list appends unconditionally, past the DBC scan's
//! `ContinentID`/`Flags & 1` gate. Every landmark rule then applies, including the 694.444 yd rank
//! cut (only the corpse slot is exempt). This module holds the record and its lifetime; the drawing
//! is [`crate::windows::minimap::blips`] and the world map's POI pool.
//!
//! The marker clears on whichever comes first, the first two in the minimap's update, which runs
//! only while the minimap draws (`0x5821c5` -> `0x7f5ba0`):
//! - the first update 480 seconds after the marker is set (`0x7f5bb7`-`0x7f5bf6`);
//! - an update that runs with the minimap's point strictly inside 10 yd (`0x7f643e`-`0x7f6526`);
//! - the next set of directions, which overwrites the one slot;
//! - world entry, here a worldport or a logout.
//!
//! The wire has no map; the record takes the current map, as the reference's set does.

use benilla_formats::AreaPoi;
use bevy::prelude::*;
use bevy::time::Real;

use benilla_session::net::WorldportMessage;

/// The arrival radius squared, 100 yd^2, compared strictly.
const ARRIVE_CLEAR_YD_SQ: f32 = 100.0;
/// The marker's lifetime, `time() + 480` seconds from the set.
const MARKER_TTL_SECS: f64 = 480.0;

/// The live directions as the reference's synthetic `AreaPOI` record, read by
/// [`crate::windows::minimap::blips`] and [`crate::windows::world_map`].
#[derive(Resource, Default)]
pub(crate) struct PoiMarker {
    /// Its z is 0: the wire carries x/y only, and the reference leaves `+0x18 Z` unwritten.
    pub(crate) poi: Option<AreaPoi>,
    /// `Time<Real>` seconds at which the marker expires.
    expires_at: f64,
    /// The selected quest's point (`0x7f4930`); `None` is the zeroed slot.
    quest: Option<AreaPoi>,
}

impl PoiMarker {
    /// Replaces the live marker and starts its 8-minute clock; `map_id` is the player's map.
    pub(crate) fn set(
        &mut self,
        wire: &benilla_protocol::messages::GossipPoi,
        map_id: u32,
        now_secs: f64,
    ) {
        self.expires_at = now_secs + MARKER_TTL_SECS;
        self.poi = Some(AreaPoi {
            // The rank key is the packet's `data` (the reference writes `+0x04 Importance`);
            // shipped rows send 0, the first rank band.
            importance: wire.data,
            icon: wire.icon,
            icons: [wire.icon; 9],
            faction_id: 0,
            pos: [wire.pos[0], wire.pos[1], 0.0],
            continent_id: map_id,
            flags: wire.flags,
            area_id: 0,
            name: wire.name.clone(),
            // Never written, so `GetMapLandmarkInfo` returns a nil description.
            description: String::new(),
            world_state_id: 0,
            map_link: 0,
        });
    }

    /// The minimap update's expiry (`0x7f5bb7`-`0x7f5bf0`): at or past the deadline the marker
    /// clears; true when it did.
    pub(crate) fn expire(&mut self, now_secs: f64) -> bool {
        let Some(poi) = &self.poi else {
            return false;
        };
        if now_secs < self.expires_at {
            return false;
        }
        debug!("poi: \"{}\" expired — clearing the marker", poi.name);
        self.poi = None;
        true
    }

    /// The minimap update's arrival clear (`0x7f64b2`-`0x7f64f3`): the update's point `(x, y)`
    /// strictly inside 10 yd of the marker clears it; true when it did.
    pub(crate) fn arrive(&mut self, x: f32, y: f32) -> bool {
        let Some(poi) = &self.poi else {
            return false;
        };
        let d2 = (poi.pos[0] - x).powi(2) + (poi.pos[1] - y).powi(2);
        if d2 >= ARRIVE_CLEAR_YD_SQ {
            return false;
        }
        debug!("poi: arrived at \"{}\" — clearing the marker", poi.name);
        self.poi = None;
        true
    }

    /// The quest point's write (`0x7f4930`): icon 6, the current map, no `Flags`, so no in-range
    /// icon, only a rim arrow ranked by the template's point option; (0, 0) draws nothing.
    pub(crate) fn set_quest(&mut self, pos: [f32; 2], option: u32, title: &str, map_id: u32) {
        // The slot's name buffer holds 0x40 bytes with its terminator.
        let name = &title[..title.floor_char_boundary(0x3f)];
        self.quest = Some(AreaPoi {
            importance: option,
            icon: 6,
            icons: [6; 9],
            faction_id: 0,
            pos: [pos[0], pos[1], 0.0],
            continent_id: map_id,
            flags: 0,
            area_id: 0,
            name: name.into(),
            description: String::new(),
            world_state_id: 0,
            map_link: 0,
        });
    }

    pub(crate) fn clear_quest(&mut self) {
        self.quest = None;
    }

    /// The quest point, if it is on `map_id`.
    pub(crate) fn quest_on_map(&self, map_id: u32) -> Option<&AreaPoi> {
        self.quest.as_ref().filter(|p| p.continent_id == map_id)
    }

    /// The marker, if it is on `map_id`.
    pub(crate) fn on_map(&self, map_id: u32) -> Option<&AreaPoi> {
        self.poi.as_ref().filter(|p| p.continent_id == map_id)
    }
}

/// The UI's world entry rebuilds the POI list with its static slots zeroed, after
/// `PLAYER_ENTERING_WORLD` (`0x5831d5` -> `0x7f6730`): the quest point goes.
pub(crate) fn enter_world(world: &mut World) {
    if let Some(mut slots) = world.get_resource_mut::<PoiMarker>() {
        slots.clear_quest();
    }
}

/// World entry clears the marker: a worldport here, a character's end in [`leave_world`].
fn clear_on_world_entry(
    mut marker: ResMut<PoiMarker>,
    mut worldports: MessageReader<WorldportMessage>,
) {
    if worldports.read().next().is_some() {
        marker.poi = None;
    }
}

/// The slot goes with the game ([`crate::game_destroy`]).
pub(crate) fn leave_world(world: &mut World) {
    if let Some(mut marker) = world.get_resource_mut::<PoiMarker>() {
        marker.poi = None;
    }
}

fn on_gossip_poi(
    In(ev): In<benilla_protocol::SessionEvent>,
    mut marker: ResMut<PoiMarker>,
    current_map: Option<Res<benilla_world::world_map::CurrentMap>>,
    real_clock: Res<Time<Real>>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if let benilla_protocol::SessionEvent::GossipPoi(poi) = ev {
        gossip_poi(
            &poi,
            &mut marker,
            current_map.as_ref().map_or(0, |m| m.0),
            real_clock.elapsed_secs_f64(),
        );
        // The handler's tail refreshes the world map over the new point (`0x58a870` -> `0x58a8e0` -> `0x7f4870`, set at `0x7f490f` -> `0x546310`).
        if marker.poi.is_some() {
            ui.write(|script| script.world_map_gossip_poi_set());
        }
    }
}

/// `SMSG_GOSSIP_POI`: drops the marker. It does not end the gossip session: vmangos
/// `Player::OnGossipSelect` sends it before deciding what the menu does next.
fn gossip_poi(
    poi: &benilla_protocol::messages::GossipPoi,
    marker: &mut PoiMarker,
    map_id: u32,
    now_secs: f64,
) {
    debug!(
        "net: directions to \"{}\" at ({:.1}, {:.1}) — icon {}, flags {:#x}",
        poi.name, poi.pos[0], poi.pos[1], poi.icon, poi.flags
    );
    marker.set(poi, map_id, now_secs);
}

pub(crate) struct PoiMarkerPlugin;

impl Plugin for PoiMarkerPlugin {
    fn build(&self, app: &mut App) {
        {
            use crate::net::NetHandlerApp;
            use benilla_protocol::SessionEventKind as K;
            app.net_handler(K::GossipPoi, on_gossip_poi);
        }
        app.init_resource::<PoiMarker>().add_systems(
            Update,
            // The world entry the poll's packet brings clears the slot.
            clear_on_world_entry.in_set(crate::game_loop::NetStep::Handlers),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::GossipPoi;

    /// The `POIIcons.blp` cell every 5875-era row ships, the red flag (`GossipDef.h:113`).
    const ICON_POI_REDFLAG: u32 = 6;

    fn wire(name: &str, x: f32, y: f32) -> GossipPoi {
        GossipPoi {
            flags: 99,
            pos: [x, y],
            icon: ICON_POI_REDFLAG,
            data: 0,
            name: name.into(),
        }
    }

    #[test]
    fn the_wire_becomes_a_landmark_record() {
        let mut m = PoiMarker::default();
        m.set(&wire("Stormwind Warrior Trainer", -8900.0, 600.0), 0, 0.0);
        let poi = m.poi.as_ref().expect("a marker");
        assert_eq!(poi.flags & 0x1, 0x1, "a candidate (Flags bit 0)");
        assert_eq!(
            poi.flags & 0x2,
            0x2,
            "draws the in-range icon (Flags bit 1)"
        );
        assert_eq!(poi.icon, ICON_POI_REDFLAG);
        assert_eq!(poi.pos, [-8900.0, 600.0, 0.0], "the wire carries no z");
        assert_eq!(poi.name, "Stormwind Warrior Trainer");
        assert_eq!(poi.continent_id, 0, "the map it was given on");
    }

    #[test]
    fn the_rank_key_is_the_packets_data_field() {
        let mut w = wire("The Bank", -8900.0, 600.0);
        w.data = 7;
        let mut m = PoiMarker::default();
        m.set(&w, 0, 0.0);
        assert_eq!(m.poi.as_ref().unwrap().importance, 7);
    }

    #[test]
    fn a_second_set_of_directions_replaces_the_first() {
        let mut m = PoiMarker::default();
        m.set(&wire("The Bank", -8900.0, 600.0), 0, 0.0);
        m.set(&wire("The Inn", -8800.0, 500.0), 0, 100.0);
        let poi = m.poi.as_ref().expect("a marker");
        assert_eq!(poi.name, "The Inn");
        assert_eq!(poi.pos, [-8800.0, 500.0, 0.0]);
        assert_eq!(m.expires_at, 100.0 + MARKER_TTL_SECS);
    }

    #[test]
    fn the_deadline_is_eight_minutes_from_when_it_was_given() {
        let mut m = PoiMarker::default();
        m.set(&wire("The Inn", 0.0, 0.0), 0, 12.5);
        assert_eq!(m.expires_at, 492.5);
    }

    #[test]
    fn a_marker_is_off_the_map_it_was_not_given_on() {
        let mut m = PoiMarker::default();
        m.set(&wire("The Bank", -8900.0, 600.0), 0, 0.0);
        assert!(m.on_map(0).is_some());
        assert!(m.on_map(1).is_none(), "Kalimdor sees no Stormwind flag");
    }

    /// The update clears the marker at its deadline, not before (`0x7f5bd2`: `jl` holds it).
    #[test]
    fn the_update_expires_the_marker_at_its_deadline() {
        let mut m = PoiMarker::default();
        assert!(!m.expire(1e9), "no marker, nothing clears");
        m.set(&wire("The Inn", 0.0, 0.0), 0, 10.0);
        assert!(!m.expire(489.9));
        assert!(m.poi.is_some());
        assert!(m.expire(490.0), "at the deadline");
        assert!(m.poi.is_none());
    }

    /// The update clears the marker strictly inside 10 yd of its point (`0x7f64ca`).
    #[test]
    fn the_update_clears_the_marker_strictly_inside_ten_yards() {
        let mut m = PoiMarker::default();
        m.set(&wire("The Inn", 100.0, 200.0), 0, 0.0);
        assert!(!m.arrive(110.0, 200.0), "10 yd is not inside");
        assert!(m.arrive(109.9, 200.0));
        assert!(m.poi.is_none());
        assert!(!m.arrive(100.0, 200.0), "cleared once");
    }
}
