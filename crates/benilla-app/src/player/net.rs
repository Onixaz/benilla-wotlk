//! The player's packet handlers: `SMSG_STANDSTATE_UPDATE` commits its state here and hands its
//! weapon stow to [`super::posture`] as a [`ServerStandState`], run in `control`, which holds the
//! body query and sheath queue;
//! `SMSG_TIME_SYNC_REQ` is queued on our player's movement here.

use benilla_protocol::{SessionEvent, SessionEventKind};
use bevy::prelude::*;

use super::{Player, ServerStandState};
use crate::entities::CollisionHeight;
use crate::net::{
    ActiveMover, ClientCommand, GuidIndex, MoveEventCue, NetCommands, NetHandlerApp, SelfGuid,
    SelfPlayer,
};

/// Registers the handlers; called from [`super::PlayerPlugin`].
pub(super) fn register(app: &mut App) {
    app.net_handler(SessionEventKind::StandStateUpdate, on_stand_state_update)
        .net_handler(SessionEventKind::TimeSyncReq, on_time_sync_req)
        .net_handler(
            SessionEventKind::MoveSetCollisionHeight,
            on_set_collision_height,
        )
        .net_handler(
            SessionEventKind::CollisionHeightChanged,
            on_collision_height_changed,
        );
}

/// `SMSG_TIME_SYNC_REQ` (`0x6dc010`): with our player held (`0x6dc028`, `0x6dc03b`; none answers
/// nothing, `0x6dc047`), the counter and the clock at handling are queued on our player's movement
/// (`0x86ae20` at `0x6dc04d`, `0x6ef370` at `0x6dc059`), whose executor answers in queue order
/// (`0x6e9bb0` at `0x6f0638`), as does the flush of a hand-over (`0x6ed62b`). Our player's own
/// queue runs while it is the mover; while another unit is, its answer goes with our body's acks
/// at the movement idle; before control is taken, or detached, it goes at once.
fn on_time_sync_req(
    In(ev): In<SessionEvent>,
    self_guid: Res<SelfGuid>,
    index: Res<GuidIndex>,
    commands: Res<NetCommands>,
    clock: crate::async_clock::AsyncClock,
    player: Option<ResMut<Player>>,
    mut arrivals: ResMut<crate::net::ForcedMoveArrivals>,
) {
    let SessionEvent::TimeSyncReq { counter } = ev else {
        return;
    };
    if !self_guid.0.is_some_and(|g| index.0.contains_key(&g)) {
        return;
    }
    let client_ms = benilla_protocol::client_uptime_ms();
    let sync = super::movement_net::OwedAck::TimeSync {
        counter,
        client_ms,
        arrival: arrivals.next(),
    };
    match player {
        Some(mut p) if p.active && !p.detached => {
            if p.foreign_mover.is_some() {
                p.body_owed.push(sync);
            } else {
                // The handler's clock, the event's time (`0x86ae20` at `0x6dc04d`).
                let at = clock.now();
                p.driven.queue.enqueue(super::move_queue::Queued {
                    time: at,
                    event: super::move_queue::MoveEvent::Server(sync),
                });
            }
        }
        _ => {
            super::move_trace::time_sync(counter, client_ms);
            let _ = commands
                .0
                .send(ClientCommand::TimeSyncResp { counter, client_ms });
        }
    }
}

/// `SMSG_MOVE_SET_COLLISION_HGT` (`0x730be9`): queued on its unit as a move event (`0x6ee760`), which
/// the executor sets (`0x6e9600`) and acks with the full status in wire order with the other acks
/// ([`super::movement_net::HeightGrant`]). The depth lines read it through
/// [`Player::collision_height`].
fn on_set_collision_height(
    In(ev): In<SessionEvent>,
    player: Option<ResMut<Player>>,
    mut arrivals: ResMut<crate::net::ForcedMoveArrivals>,
    clock: crate::async_clock::AsyncClock,
    mut commands: Commands,
) {
    let SessionEvent::MoveSetCollisionHeight {
        guid,
        counter,
        height,
    } = ev
    else {
        return;
    };
    // A build with no mover drains nothing.
    let Some(mut player) = player else {
        return;
    };
    let arrival = arrivals.next();
    // The handler's clock, the event's time (`0x86ae20` at `0x7307ab`).
    player.received_at.push((arrival, clock.now()));
    player.held_heights.push(super::movement_net::HeightGrant {
        guid,
        counter,
        height,
        arrival,
    });
    commands.queue(super::wire_in::receive_server_moves);
}

/// `MSG_MOVE_SET_COLLISION_HGT`, no ack: any unit's collision height becomes the server's until its
/// model sets it again. The active mover takes the height alone (`0x740833`), another unit with the
/// pose its relay carries (`0x74099f`, `0x6ee810`).
fn on_collision_height_changed(
    In(ev): In<SessionEvent>,
    self_guid: Res<SelfGuid>,
    index: Res<GuidIndex>,
    active_movers: Query<(), With<ActiveMover>>,
    mut heights: Query<&mut CollisionHeight>,
    mut commands: Commands,
) {
    let SessionEvent::CollisionHeightChanged { guid, height } = ev else {
        return;
    };
    let Some(&e) = index.0.get(&guid) else {
        return;
    };
    match heights.get_mut(e) {
        Ok(mut h) => h.0 = height,
        // Not stamped yet: the stamp skips a unit that already has one.
        Err(_) => {
            commands.entity(e).insert(CollisionHeight(height));
        }
    }
    // `MSG_MOVE_SET_COLLISION_HGT` rides the speed-change handler `0x7406a0`: a non-active unit
    // re-picks at `0x7409e8`, the active mover only takes the height (`0x740833`).
    if self_guid.0 != Some(guid) && !active_movers.contains(e) {
        commands.entity(e).insert(MoveEventCue::next());
    }
}

fn on_stand_state_update(
    In(ev): In<SessionEvent>,
    mut commands: Commands,
    mut out: MessageWriter<ServerStandState>,
    // `Option`: a client built without the player plugin holds no mover.
    player: Option<ResMut<Player>>,
    me: Query<&crate::net::ObjectStore, With<SelfPlayer>>,
) {
    if let SessionEvent::StandStateUpdate { state } = ev {
        // With our player held (`0x73f571`).
        let (Some(mut player), Ok(store)) = (player, me.single()) else {
            return;
        };
        let changed =
            super::posture::server_stand_state(&mut player, state, store.0.unit_stand_state());
        out.write(ServerStandState { state });
        // A change runs the local apply's tail in the handler (`0x73f540` -> `0x73f060` ->
        // `0x6e2b30`).
        if changed {
            commands.queue(move |world: &mut World| {
                super::posture::changed_tail(world, state);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::Guid;

    const ME: u64 = 0x42;

    /// The request's answers after `index_me` (our create's step) and the request in one drain.
    fn answers(index_me: bool) -> Vec<u32> {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.insert_resource(NetCommands(tx))
            .insert_resource(SelfGuid(Some(ME)))
            .init_resource::<GuidIndex>()
            .init_resource::<Time>()
            .init_resource::<crate::net::ForcedMoveArrivals>();
        register(&mut app);
        if index_me {
            // What our create's step writes; no tag yet, since that runs a frame later.
            let e = app.world_mut().spawn(Guid(ME)).id();
            app.world_mut().resource_mut::<GuidIndex>().0.insert(ME, e);
        }
        crate::net::handlers::dispatch(
            app.world_mut(),
            vec![SessionEvent::TimeSyncReq { counter: 7 }],
        );
        rx.try_iter()
            .filter_map(|c| match c {
                ClientCommand::TimeSyncResp { counter, .. } => Some(counter),
                _ => None,
            })
            .collect()
    }

    /// `0x6dc047` tests the active player's object, held from its create's step: a request in the
    /// same drain as our create is answered, here at once with no mover driven yet, one with no
    /// object is not.
    #[test]
    fn a_time_sync_behind_our_create_is_answered_before_the_tag() {
        assert_eq!(answers(true), vec![7]);
        assert!(answers(false).is_empty());
    }
}
