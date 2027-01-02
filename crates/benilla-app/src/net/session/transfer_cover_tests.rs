//! The UI behind a port's loading screen: `SMSG_TRANSFER_PENDING` raises it opaque in its handler
//! (`0x4014ef`), so that pass's paint already updates no UI layer, until our create makes it
//! see-through (`0x6e81c9`) or an abort drops it (`0x403910`).

use super::*;
use crate::game_loop::{GameLoop, GameLoopPlugin, PaintStep};
use crate::net::NetHandlerApp;
use crate::ui_host::loading_screen::LoadingScreen;
use benilla_session::net::{NetEvents, SelfPlayer};
use benilla_ui::script::UiScript;
use crossbeam_channel::Sender;

fn on_cover(
    In(ev): In<SessionEvent>,
    mut pending: ResMut<PendingTransfer>,
    mut cover: crate::ui_host::loading_screen::TransferRaise,
) {
    match ev {
        SessionEvent::TransferPending {
            map_id,
            transport_entry,
            transport_map,
        } => cover.raise(transfer_pending(
            map_id,
            transport_entry,
            transport_map,
            &mut pending,
        )),
        SessionEvent::TransferAborted { .. } => cover.abort(),
        _ => {}
    }
}

/// The client in the world, its UI counting its `OnUpdate`s.
fn in_world() -> (App, Sender<SessionEvent>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let script = UiScript::new().unwrap();
    script
        .run("N = 0 CreateFrame('Frame'):SetScript('OnUpdate', function() N = N + 1 end)")
        .unwrap();
    let mut app = App::new();
    app.add_plugins(GameLoopPlugin)
        .insert_non_send_resource(script)
        .insert_resource(NetEvents(rx))
        .insert_resource(State::new(
            benilla_session::char_select::ClientState::InWorld,
        ))
        .init_resource::<PendingTransfer>()
        .init_resource::<LoadingScreen>()
        .init_resource::<Time<Real>>()
        .net_handler(SessionEventKind::TransferPending, on_cover)
        .net_handler(SessionEventKind::TransferAborted, on_cover)
        .add_systems(
            Update,
            (
                crate::net::apply_net_updates.in_set(GameLoop::Net),
                tick.in_set(PaintStep::LayerUpdate),
            ),
        );
    app.world_mut().spawn(SelfPlayer);
    (app, tx)
}

/// The layer update's gate and clock, over the VM alone.
fn tick(world: &mut World) {
    let painted = crate::ui_host::script::extract::ui_layer_painted(world, &mut None);
    world.non_send_resource_mut::<UiScript>().tick_layer(
        0.25,
        std::time::Instant::now(),
        painted.then_some(0.25),
    );
}

/// One pass: the `OnUpdate`s so far and the clock.
fn pass(app: &mut App) -> (i64, f64) {
    app.update();
    let vm = app.world().non_send_resource::<UiScript>();
    (
        vm.eval("return N").unwrap(),
        vm.eval("return GetTime()").unwrap(),
    )
}

fn pending() -> SessionEvent {
    SessionEvent::TransferPending {
        map_id: 1,
        transport_entry: None,
        transport_map: None,
    }
}

/// From the packet's own pass to our create in the new world no `OnUpdate` runs, our old body
/// standing or gone, while `GetTime` goes on; from the create on they run behind the cover.
#[test]
fn no_on_update_runs_from_a_transfers_packet_to_our_create() {
    let (mut app, tx) = in_world();
    let (n, t0) = pass(&mut app);
    assert_eq!(n, 1);
    tx.send(pending()).unwrap();
    assert_eq!(pass(&mut app).0, 1, "the packet's own pass");
    assert_eq!(pass(&mut app).0, 1, "our body still stands");
    let world = app.world_mut();
    let me = world
        .query_filtered::<Entity, With<SelfPlayer>>()
        .single(world)
        .unwrap();
    world.entity_mut(me).despawn();
    let (n, t) = pass(&mut app);
    assert_eq!(n, 1, "the new world loads");
    assert!((t - t0 - 0.75).abs() < 1e-6, "{t0} -> {t}");
    app.world_mut().spawn(SelfPlayer);
    crate::ui_host::loading_screen::see_through_at_create(app.world_mut());
    assert!(app.world().resource::<LoadingScreen>().covering());
    assert_eq!(pass(&mut app).0, 2, "our create");
}

/// An aborted transfer drops the screen in its handler, so its pass's paint updates the UI.
#[test]
fn an_aborted_transfer_updates_the_ui_in_its_own_pass() {
    let (mut app, tx) = in_world();
    tx.send(pending()).unwrap();
    assert_eq!(pass(&mut app).0, 0);
    tx.send(SessionEvent::TransferAborted {
        map: 1,
        reason: 1,
        arg: None,
    })
    .unwrap();
    assert_eq!(pass(&mut app).0, 1);
}
