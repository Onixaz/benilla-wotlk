//! When a port's load runs in the loop: `SMSG_NEW_WORLD` only arms it on a zero timer (`0x403dcb`),
//! which the next pass's event timers run (`0x481100` at `0x47f113`).

use super::*;
use crate::game_loop::{GameLoop, GameLoopPlugin, IdleHandler, IdleWork, PaintStep};
use crate::net::NetHandlerApp;
use benilla_session::net::NetEvents;

/// Each step that looked, with the map it saw.
#[derive(Resource, Default)]
struct Saw(Vec<(&'static str, Option<u32>)>);

fn look(step: &'static str) -> impl FnMut(ResMut<Saw>, Option<Res<LoadedMap>>) {
    move |mut saw, map| saw.0.push((step, map.and_then(|m| m.0)))
}

fn on_port(In(ev): In<SessionEvent>, world: &mut World) {
    assert!(matches!(ev, SessionEvent::Worldport { .. }));
    on_worldport(In(ev), world);
}

fn on_packet(In(ev): In<SessionEvent>, mut saw: ResMut<Saw>, map: Option<Res<LoadedMap>>) {
    assert!(matches!(ev, SessionEvent::NextMailTime { .. }));
    saw.0.push(("packet", map.and_then(|m| m.0)));
}

/// The load runs at the head of the pass behind the port's: the packet behind the port, the idle
/// and the paint of its own pass still see the map being left, and the next pass's input and
/// packets find the new one.
#[test]
fn a_port_loads_from_the_next_passes_timers_ahead_of_its_poll() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut app = App::new();
    app.add_plugins(GameLoopPlugin)
        .insert_resource(NetEvents(rx))
        .insert_resource(LoadedMap(Some(0)))
        .init_resource::<Saw>()
        .net_handler(SessionEventKind::Worldport, on_port)
        .net_handler(SessionEventKind::NextMailTime, on_packet)
        .add_systems(
            Update,
            (
                look("input").in_set(GameLoop::Input),
                crate::net::apply_net_updates.in_set(GameLoop::Net),
                look("paint").in_set(PaintStep::WorldUpdate),
            ),
        )
        .add_systems(IdleWork(IdleHandler::Glue), look("idle"));
    let packet = || SessionEvent::NextMailTime {
        seconds: 0.0,
        senders: Vec::new(),
    };
    tx.send(SessionEvent::Worldport {
        map_id: 1,
        position: [0.0; 3],
        orientation: 0.0,
        needs_ack: true,
    })
    .unwrap();
    for on in [0, 1] {
        tx.send(packet()).unwrap();
        app.update();
        assert_eq!(
            std::mem::take(&mut app.world_mut().resource_mut::<Saw>().0),
            ["input", "packet", "idle", "paint"].map(|step| (step, Some(on))),
            "the port's pass is on the map being left, the next on the new one"
        );
    }
    assert!(
        new_world_load_due(app.world()).is_none(),
        "the timer ran once"
    );
}
