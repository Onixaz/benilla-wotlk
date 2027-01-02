//! The bridge's world feed: weather goes to the world crate as a [`WeatherMessage`], world states
//! to the [`WorldStates`] table the UI's `$<n>w` tokens read.

use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_formats::{WeatherCatalog, WeatherRow};
use benilla_protocol::{SessionEvent, SessionEventKind};
use benilla_world::weather::WeatherMessage;
use bevy::prelude::*;

use super::NetHandlerApp;
use crate::game_world::world_state::WorldStates;
use crate::sound::zone_slots::ZoneSoundSlots;
use crate::ui_host::script::live::UiEvents;

/// `Weather.dbc`, which names what an `SMSG_WEATHER` id means.
#[derive(Resource)]
struct WeatherTable(WeatherCatalog);

/// Registers the handlers.
pub(super) fn register(app: &mut App) {
    use SessionEventKind as K;
    app.add_systems(Startup, load_weather_table.after(AssetSet::Open))
        .net_handler(K::Weather, on_weather)
        .net_handler(K::WorldStates, on_world_states)
        .net_handler(K::PhaseShift, on_phase_shift);
}

fn load_weather_table(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = benilla_formats::load_weather_catalog(&mut assets.chain.lock_recover());
    match loaded {
        Ok(cat) => commands.insert_resource(WeatherTable(cat)),
        Err(e) => warn!("Weather.dbc failed to load, weather stays fine: {e:#}"),
    }
}

fn on_weather(
    In(ev): In<SessionEvent>,
    table: Option<Res<WeatherTable>>,
    slots: Option<ResMut<ZoneSoundSlots>>,
    mut out: MessageWriter<WeatherMessage>,
) {
    if let SessionEvent::Weather {
        weather_id,
        grade,
        instant,
    } = ev
    {
        let row = table.as_deref().and_then(|t| t.0.get(weather_id));
        weather(row, weather_id, grade, instant, &mut out);
        if let Some(mut slots) = slots {
            // `0x526ad6`-`0x526ade`: the handler itself stores the kit, a non-positive one as `-1`.
            let kit = row.map_or(0, |r| r.ambience_kit as i32);
            slots.set_weather_kit(if kit > 0 { kit } else { -1 });
        }
    }
}

fn on_world_states(
    In(ev): In<SessionEvent>,
    mut states: ResMut<WorldStates>,
    mut ui: ResMut<UiEvents>,
) {
    if let SessionEvent::WorldStates {
        scope,
        states: pairs,
    } = ev
    {
        // An update then runs the zone sound refresh (`0x526a1f` -> `0x4c6710`); an init does not.
        let update = scope.is_none();
        world_states(scope, pairs, &mut states, &mut ui);
        if update {
            ui.world(|world| {
                let _ = world.run_system_cached(crate::game_world::area::refresh_zone_sounds);
            });
        }
    }
}

fn on_phase_shift(
    In(ev): In<SessionEvent>,
    mut states: ResMut<WorldStates>,
    mut ui: ResMut<UiEvents>,
) {
    if let SessionEvent::PhaseShift { mask } = ev {
        debug!("phase mask {mask:#x}");
        if states.set_phase_mask(mask) {
            // `0x51397f`, after the mask and the UI list moved.
            ui.fire("UPDATE_WORLD_STATES", Vec::new());
        }
    }
}

/// The game's end: the next one starts in phase 1 (`0x52b8f5`).
pub(crate) fn reset_phase_mask(world: &mut World) {
    if let Some(mut states) = world.get_resource_mut::<WorldStates>() {
        states.reset_phase_mask();
    }
}

/// `SMSG_WEATHER`: the zone's weather change, `instant` on zone entry, a ramp otherwise. The id
/// is a `Weather.dbc` row whose effect type, scale, texture and ambience kit the reference applies
/// (`0x526a77`); an id the table lacks is type 0 at scale 1 with no texture and no kit.
fn weather(
    row: Option<&WeatherRow>,
    weather_id: u32,
    grade: f32,
    instant: bool,
    out: &mut MessageWriter<WeatherMessage>,
) {
    debug!("weather id {weather_id} grade {grade:.2} instant {instant}: {row:?}");
    out.write(WeatherMessage {
        weather_type: row.map_or(0, |r| r.effect_type),
        grade,
        instant,
        scale: row.map_or(1.0, |r| r.scale),
        texture: row.and_then(|r| r.texture.clone()),
    });
}

/// The client's own zeroing of a world state: the setter, the map refresh and
/// `UPDATE_WORLD_STATES`, as an update's (`0x528635`-`0x528674`).
pub(crate) fn clear_world_state(world: &mut World, key: u32) {
    world.resource_scope(|world, mut states: Mut<WorldStates>| {
        if let Some(mut ui) = world.get_resource_mut::<UiEvents>() {
            world_states(None, vec![(key, 0)], &mut states, &mut ui);
        }
    });
}

/// The one setter `SMSG_INIT_WORLD_STATES` and `SMSG_UPDATE_WORLD_STATE` share (`0x526530`).
fn world_states(
    scope: Option<(u32, u32, u32)>,
    states: Vec<(u32, u32)>,
    world_states: &mut WorldStates,
    ui: &mut UiEvents,
) {
    // An update always fires (`0x526a17`), an init when its filter moved (`0x5269bd`).
    let mut moved = scope.is_none();
    // An init first records `(map, zone, area)` as the UI's display filter.
    if let Some((map, zone, area)) = scope {
        debug!(
            "world states: map {map} zone {zone} area {area}, {} entries",
            states.len()
        );
        moved |= world_states.init_scope(map, zone, area);
    }
    let written = world_states.write(&states);
    // The setter fires the season's event as it moves (`0x5494db`).
    for _ in 0..written.seasons {
        ui.fire("ARENA_SEASON_WORLD_STATE", Vec::new());
    }
    // An init fires on a moved pair too (`0x5269d1`).
    if moved || written.moved {
        // The map refresh rebuilds its landmarks and signals first (`0x5269c5`, `0x526a0b`).
        ui.write(|script| script.refresh_world_map());
        ui.fire("UPDATE_WORLD_STATES", Vec::new());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `0x526530`: an update fires `UPDATE_WORLD_STATES` every time, an init only when its filter or
    /// a value moved, and a moved arena season fires its own event from the setter first.
    #[test]
    fn updates_always_fire_and_inits_fire_on_a_move() {
        let mut t = WorldStates::default();
        let mut run = |scope, pairs: Vec<(u32, u32)>| {
            let mut ui = UiEvents::default();
            world_states(scope, pairs, &mut t, &mut ui);
            ui.names()
        };
        const U: &str = "UPDATE_WORLD_STATES";
        const S: &str = "ARENA_SEASON_WORLD_STATE";
        // The map refresh runs ahead of each `UPDATE_WORLD_STATES`.
        const M: &str = "<write>";
        let init = Some((489, 3277, 3277));
        assert_eq!(
            run(init, vec![(1581, 0)]),
            [M, U],
            "a first init moves the filter"
        );
        assert!(
            run(init, vec![(1581, 0)]).is_empty(),
            "the same init again moves nothing"
        );
        assert_eq!(run(init, vec![(1581, 2)]), [M, U], "a moved value");
        assert_eq!(
            run(None, vec![(1581, 2)]),
            [M, U],
            "an update, moved or not"
        );
        assert_eq!(
            run(None, vec![(0xc77, 8)]),
            [S, M, U],
            "the setter's season first"
        );
        assert_eq!(
            run(None, vec![(0xc77, 8)]),
            [M, U],
            "the season fires only when it moves"
        );
    }

    /// The refresh a world-state write runs (`0x5269c5`) reads every gated landmark's state
    /// through one view of the lent `World`: a zone change brings an init and a run of updates,
    /// each with its own refresh, and a view per row made that run a slow frame.
    #[test]
    fn a_map_refresh_reads_every_landmark_state_through_one_view() {
        use crate::frames::lua_api::live::VIEW_BUILDS;
        use crate::ui_host::script::live::with_live_world;
        use benilla_ui::script::{
            UiScript, WorldMapCatalog, WorldMapContinentView, WorldMapPoiView, WorldMapPoint,
        };

        let mut app = crate::game_plugins::schedule_tests::headless_client();
        let world = app.world_mut();
        let mut s = UiScript::new().expect("a VM");
        // Forty rows on the displayed continent, each behind its own world state.
        s.set_world_map_catalog(WorldMapCatalog {
            continents: vec![WorldMapContinentView {
                id: 14,
                map_id: 0,
                loc_rect: (16000.0, -19199.9, 7466.6, -16000.0),
                ..Default::default()
            }],
            pois: (0..40u32)
                .map(|i| WorldMapPoiView {
                    name: format!("Tower {i}"),
                    pos: WorldMapPoint::flat(0, -1000.0 - i as f32, -9000.0),
                    flags: 0x08,
                    world_state_id: 2000 + i,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        });
        s.run("SetMapZoom(1)").unwrap();
        world.insert_non_send_resource(s);
        let landmarks = |world: &mut World| -> i64 {
            with_live_world(world, |s| s.eval("return GetNumMapLandmarks()").unwrap())
                .expect("a VM")
        };
        assert_eq!(landmarks(world), 0, "no state is set yet");

        let states: Vec<(u32, u32)> = (2000..2040).map(|id| (id, 1)).collect();
        world.resource_mut::<WorldStates>().write(&states);
        VIEW_BUILDS.with(|n| n.set(0));
        with_live_world(world, UiScript::refresh_world_map).expect("a VM");
        assert_eq!(
            VIEW_BUILDS.with(std::cell::Cell::get),
            1,
            "one view for the whole list"
        );
        assert_eq!(landmarks(world), 40, "every row read the live table");
    }
}
