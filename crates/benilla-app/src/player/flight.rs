//! 3.3.5a flight, `MOVEFLAG_FLYING` under `CAN_FLY`. The jump key takes flight instead of jumping
//! (`JumpOrAscendStart` `0x5fbf80` → the local flight handler `0x718860`); a fall with
//! [`CLEARANCE`] under it takes flight by itself, and a flight past [`LANDING_HOLD`] ends inside it
//! (the flight status check, `0x73a890`). Each edge is a queued event whose send reports
//! `CMSG_MOVE_SET_FLY` and syncs the mover (`0x741659`), so a held jump key climbs in the same pass. The flight itself is the
//! movement block's ([`super::driven`]): the start and stop (`0x989890`, `0x98c240`) and the
//! frame's resolve.

use bevy::prelude::*;

use super::Player;

/// The clearance (yd) between flight and the ground, `[0xa41b18]`.
const CLEARANCE: f32 = 1.5;
/// How long (s) a fresh flight ignores the ground: the landing arm wants more than 2000 ms
/// (`0x73aa59`).
const LANDING_HOLD: f32 = 2.0;
/// The ground probe's reach either side of the feet (yd), the height-above-ground probe's
/// (`0x714b60`).
const PROBE_REACH: f32 = 1.0;

/// A flight edge the status check finds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Edge {
    TakeOff,
    Land,
}

/// The flight status check (`0x73a890`), which only a `CAN_FLY` mover runs. A fall past its apex
/// (the rising test, `0x986ea0`) with [`CLEARANCE`] under it takes off; a flyer past
/// [`LANDING_HOLD`] lands inside it. `height` is [`height_above_ground`], probed only when an arm
/// reads it.
pub(super) fn status(
    can_fly: bool,
    flying: bool,
    falling: bool,
    rising: bool,
    since: f32,
    now: f32,
    height: impl FnOnce() -> f32,
) -> Option<Edge> {
    if !can_fly {
        return None;
    }
    if !flying {
        return (falling && !rising && height() >= CLEARANCE).then_some(Edge::TakeOff);
    }
    (now - since > LANDING_HOLD && height() < CLEARANCE).then_some(Edge::Land)
}

/// The height-above-ground probe (`0x714b60`): a ray from a yard over the feet to a yard under
/// them, so 0 to 2 yd, and 2 with nothing in reach.
pub(super) fn height_above_ground(
    collide: &benilla_world::collision::WorldCollision<'_>,
    feet: Vec3,
) -> f32 {
    let reach = 2.0 * PROBE_REACH;
    collide
        .ray(
            feet + Vec3::Y * PROBE_REACH,
            Dir3::NEG_Y,
            reach,
            benilla_world::collision::GROUND,
        )
        .map_or(reach, |hit| hit.distance)
}

/// Queue a flight edge at `time` (ms), as the status check and the jump key do (`0x6ef230`): the
/// executor starts or ends the flight (`0x989890`, `0x98c240`), reports it and syncs the mover. A
/// take-off stamps the flight status time (`0x718860`).
pub(super) fn queue_edge(player: &mut Player, on: bool, time: u32) {
    if on {
        player.flight_since = time as f32 / 1000.0;
    }
    player.driven.queue.enqueue(super::move_queue::Queued {
        time,
        event: super::move_queue::MoveEvent::Fly { on },
    });
}

/// End flight, the flight stop (`0x98c240`): FLYING and the vertical flags clear, the pitch levels,
/// and the body falls from rest wherever no ground holds it.
pub(super) fn land(player: &mut Player) {
    player.flying = false;
    player.mover_pitch = 0.0;
    player.vel_y = 0.0;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn never() -> f32 {
        panic!("the probe must not run")
    }

    /// Without `CAN_FLY` the check never runs, whatever the height.
    #[test]
    fn only_a_mover_that_may_fly_runs_the_check() {
        assert_eq!(status(false, false, true, false, 0.0, 9.0, never), None);
        assert_eq!(status(false, true, false, false, 0.0, 9.0, never), None);
    }

    /// A fall takes off only past its apex and with 1.5 yd under it; a grounded mover never probes.
    #[test]
    fn a_fall_past_its_apex_with_clearance_takes_off() {
        assert_eq!(status(true, false, false, false, 0.0, 1.0, never), None);
        assert_eq!(
            status(true, false, true, true, 0.0, 1.0, || 2.0),
            None,
            "rising"
        );
        assert_eq!(
            status(true, false, true, false, 0.0, 1.0, || 2.0),
            Some(Edge::TakeOff)
        );
        assert_eq!(
            status(true, false, true, false, 0.0, 1.0, || CLEARANCE),
            Some(Edge::TakeOff),
            "the take-off arm is `>=`"
        );
        assert_eq!(status(true, false, true, false, 0.0, 1.0, || 1.49), None);
    }

    /// A flight ignores the ground for its first 2 s, then lands under 1.5 yd and not at it.
    #[test]
    fn a_flight_lands_inside_the_clearance_after_the_hold() {
        assert_eq!(status(true, true, false, false, 10.0, 11.9, never), None);
        assert_eq!(
            status(true, true, false, false, 10.0, 12.0, never),
            None,
            "exactly 2 s is not past"
        );
        assert_eq!(
            status(true, true, false, false, 10.0, 12.1, || 0.3),
            Some(Edge::Land)
        );
        assert_eq!(
            status(true, true, false, false, 10.0, 12.1, || CLEARANCE),
            None
        );
    }

    /// A take-off queues the flight start at its time and stamps the hold; a landing stamps nothing.
    #[test]
    fn an_edge_queues_the_flight_event_at_its_time() {
        let mut p = Player::default();
        queue_edge(&mut p, true, 1500);
        assert_eq!(p.flight_since, 1.5);
        queue_edge(&mut p, false, 4000);
        assert_eq!(p.flight_since, 1.5);
        let q: Vec<_> = p.driven.queue.take().into_iter().collect();
        assert_eq!(
            q,
            vec![
                super::super::move_queue::Queued {
                    time: 1500,
                    event: super::super::move_queue::MoveEvent::Fly { on: true },
                },
                super::super::move_queue::Queued {
                    time: 4000,
                    event: super::super::move_queue::MoveEvent::Fly { on: false },
                },
            ]
        );
    }

    /// Landing clears flight and levels the pitch.
    #[test]
    fn landing_levels_the_pitch() {
        let mut p = Player {
            flying: true,
            mover_pitch: 0.6,
            ..Default::default()
        };
        land(&mut p);
        assert!(!p.flying);
        assert_eq!(p.mover_pitch, 0.0);
    }
}
