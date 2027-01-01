//! The mover's move-event queue: each input event is allocated (`0x6ebc70`) and enqueued
//! (`0x6ec090`) inside the call that makes it, stamped with its time, and the movement idle's
//! update runs the events due in call order (`0x6ef860` at `0x6f0b58`), cutting its span at each
//! one's time (`0x6f0a5e`).

use crate::units::creature_anim::move_event::run_mode_repicks;
use benilla_session::net::MoveKind;

/// One input move event, as the queue holds it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MoveEvent {
    /// The move start (`0x6ecb50`).
    Start { forward: bool },
    /// The move stop (`0x6ecde0`).
    Stop,
    /// The strafe start (`0x6ecbb0`).
    StartStrafe { left: bool },
    /// The strafe stop (`0x6ece40`).
    StopStrafe,
    /// The turn start (`0x6f0f70`).
    StartTurn { left: bool },
    /// The turn stop (`0x6ecea0`).
    StopTurn,
    /// The pitch start (`0x6f1310`).
    StartPitch { up: bool },
    /// The pitch stop (`0x6eeca0`).
    StopPitch,
    /// The pitch-to-angle target (`0x6ef490`, event `0x36`): turn to the pitch, then stop there.
    PitchToAngle(f32),
    /// The pitch stop at the angle target (`0x6ef7a0`, event `0x33`).
    StopPitchAtAngle,
    /// The ascent or descent start (`0x6ef2a0`).
    StartAscend { up: bool },
    /// The ascent and descent stop (`0x6ef310`).
    StopAscend,
    /// The jump (`0x6ecc20`).
    Jump,
    /// The walk toggle's mode, `run` for a mover now walking (`0x6ecf10`).
    RunMode { run: bool },
    /// The facing set, radians on the block's own frame: the deck's aboard, else the world's
    /// (`0x6ee3a0`).
    Facing(f32),
    /// The pitch set (`0x6ee460`).
    Pitch(f32),
    /// The flight start or end (`0x6ef230`), `on` for the start.
    Fly { on: bool },
    /// The fall the incoming mover's activation queues at the last update's time (`0x6eccf0`,
    /// event 9): the executor tries a fall (`0x98b710` at `0x6efc7a`) and, once one starts, sends
    /// a heartbeat (`0x71f0c0` at `0x6efcbc`).
    FallTry,
    /// Our leave of the vehicle we drive (`0x6ef540`, event `0x34`), or for the seat `to`, a vehicle
    /// and its slot (`0x6ef5a0`, event `0x37`).
    LeaveVehicle { to: Option<(u64, u8)> },
    /// A server's movement event, queued at its handler's time (`0x7307ab`, `0x6edb30`) and
    /// applied and acked as the executor runs it (`0x6ef860`).
    Server(super::movement_net::OwedAck),
}

impl MoveEvent {
    /// The message the executor's case sends for it (`0x6ef860`); a server's event sends its ack.
    pub(crate) fn kind(self) -> Option<MoveKind> {
        Some(match self {
            // The pitch-to-angle event picks its direction when it runs (`0x6ef7a0`).
            Self::PitchToAngle(_) => return None,
            Self::Start { forward: true } => MoveKind::StartForward,
            Self::Start { forward: false } => MoveKind::StartBackward,
            Self::Stop => MoveKind::Stop,
            Self::StartStrafe { left: true } => MoveKind::StartStrafeLeft,
            Self::StartStrafe { left: false } => MoveKind::StartStrafeRight,
            Self::StopStrafe => MoveKind::StopStrafe,
            Self::StartTurn { left: true } => MoveKind::StartTurnLeft,
            Self::StartTurn { left: false } => MoveKind::StartTurnRight,
            Self::StopTurn => MoveKind::StopTurn,
            Self::StartPitch { up: true } => MoveKind::StartPitchUp,
            Self::StartPitch { up: false } => MoveKind::StartPitchDown,
            Self::StopPitch | Self::StopPitchAtAngle => MoveKind::StopPitch,
            Self::StartAscend { up: true } => MoveKind::StartAscend,
            Self::StartAscend { up: false } => MoveKind::StartDescend,
            Self::StopAscend => MoveKind::StopAscend,
            Self::Jump => MoveKind::Jump,
            Self::RunMode { run: true } => MoveKind::SetRunMode,
            Self::RunMode { run: false } => MoveKind::SetWalkMode,
            Self::Facing(_) => MoveKind::SetFacing,
            Self::Pitch(_) => MoveKind::SetPitch,
            Self::Fly { .. } => MoveKind::SetFly,
            Self::LeaveVehicle { to: None } => MoveKind::DismissVehicle,
            Self::LeaveVehicle {
                to: Some((vehicle, seat)),
            } => MoveKind::ChangeSeats { vehicle, seat },
            Self::FallTry | Self::Server(_) => return None,
        })
    }

    /// Whether its event re-picks the base over the word `flags` its case left (`0x73ed10`): the
    /// moves', strafes', turns' and ascents' do; the facing, the pitch, the tried fall and a seat's leave do not
    /// (`0x73ef11`); the jump plays its own anim (`0x73ed7f`). The flight's plays are #1863.
    pub(super) fn repicks(self, flags: u32) -> bool {
        match self {
            Self::Start { .. }
            | Self::Stop
            | Self::StartStrafe { .. }
            | Self::StopStrafe
            | Self::StartTurn { .. }
            | Self::StopTurn
            | Self::StartAscend { .. }
            | Self::StopAscend
            | Self::Fly { .. } => true,
            Self::RunMode { .. } => run_mode_repicks(flags),
            Self::StartPitch { .. }
            | Self::StopPitch
            | Self::PitchToAngle(_)
            | Self::StopPitchAtAngle
            | Self::Jump
            | Self::Facing(_)
            | Self::Pitch(_)
            | Self::FallTry
            | Self::LeaveVehicle { .. } => false,
            Self::Server(ack) => ack.repicks(flags),
        }
    }

    /// A movement event, which the executor drops under the block's hold (`0x6ef927`), a root
    /// (`0x6ef967`) or a pending root (`0x6ef98f`): the move and strafe starts and stops, the
    /// activation's fall, the jump and the flight start and end.
    pub(crate) fn is_movement(self) -> bool {
        matches!(
            self,
            Self::Start { .. }
                | Self::Stop
                | Self::StartStrafe { .. }
                | Self::StopStrafe
                | Self::FallTry
                | Self::Jump
                | Self::Fly { .. }
        )
    }
}

/// An event with its time on the movement's clock, which the update cuts its span at
/// (`0x6f0a5e`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Queued {
    pub(crate) time: u32,
    pub(crate) event: MoveEvent,
}

/// The mover's queue (`[movement+0x13c]`), in time order and, among equal times, call order.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MoveQueue {
    events: Vec<Queued>,
}

impl MoveQueue {
    /// Enqueues `q` before the first event with a later time, so events with equal times keep
    /// their call order (`0x6ec090`).
    pub(crate) fn enqueue(&mut self, q: Queued) {
        let at = self
            .events
            .iter()
            .position(|n| (q.time.wrapping_sub(n.time) as i32) < 0)
            .unwrap_or(self.events.len());
        self.events.insert(at, q);
    }

    /// The head's time, which the update cuts its span at (`0x6f0a5e`).
    pub(crate) fn head_time(&self) -> Option<u32> {
        self.events.first().map(|q| q.time)
    }

    /// Whether the head is due at `time` (`0x6ef894`-`0x6ef89a`).
    pub(crate) fn due(&self, time: u32) -> bool {
        self.events
            .first()
            .is_some_and(|q| (time.wrapping_sub(q.time) as i32) >= 0)
    }

    /// The head, when it is due at `time`, left queued.
    pub(crate) fn due_head(&self, time: u32) -> Option<&Queued> {
        self.events.first().filter(|_| self.due(time))
    }

    /// The head, when it is due at `time` (`0x6ef894`-`0x6ef89a`).
    pub(crate) fn pop_due(&mut self, time: u32) -> Option<Queued> {
        self.due(time).then(|| self.events.remove(0))
    }

    /// `q` back at the head, where the executor stopped on it.
    pub(crate) fn push_front(&mut self, q: Queued) {
        self.events.insert(0, q);
    }

    /// `0x6eb590`: unlink the first stop-pitch-at-angle event (`0x33`), if one waits.
    pub(crate) fn unlink_stop_pitch_at_angle(&mut self) {
        if let Some(i) = self
            .events
            .iter()
            .position(|q| matches!(q.event, MoveEvent::StopPitchAtAngle))
        {
            self.events.remove(i);
        }
    }

    /// `0x6ec170`: give the first stop-pitch-at-angle event (`0x33`) the new time and re-enqueue
    /// it; `false` when none waits.
    pub(crate) fn requeue_stop_pitch_at_angle(&mut self, time: u32) -> bool {
        let Some(i) = self
            .events
            .iter()
            .position(|q| matches!(q.event, MoveEvent::StopPitchAtAngle))
        else {
            return false;
        };
        let mut q = self.events.remove(i);
        q.time = time;
        self.enqueue(q);
        true
    }

    /// The server's events the `keep` test takes, in queue order, the rest left queued.
    pub(crate) fn take_server(
        &mut self,
        keep: impl Fn(&super::movement_net::OwedAck) -> bool,
    ) -> Vec<super::movement_net::OwedAck> {
        let mut out = Vec::new();
        self.events.retain(|q| match q.event {
            MoveEvent::Server(a) if keep(&a) => {
                out.push(a);
                false
            }
            _ => true,
        });
        out
    }

    /// The events the `take` test takes, in queue order, the rest left queued.
    pub(crate) fn take_where(&mut self, take: impl Fn(&MoveEvent) -> bool) -> Vec<Queued> {
        let mut out = Vec::new();
        self.events.retain(|q| {
            let taken = take(&q.event);
            if taken {
                out.push(*q);
            }
            !taken
        });
        out
    }

    /// The server's events queued, in queue order.
    pub(crate) fn server(&self) -> impl Iterator<Item = super::movement_net::OwedAck> + '_ {
        self.events.iter().filter_map(|q| match q.event {
            MoveEvent::Server(a) => Some(a),
            _ => None,
        })
    }

    /// Every event, in queue order, the queue left empty.
    pub(crate) fn take(&mut self) -> Vec<Queued> {
        std::mem::take(&mut self.events)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// The events, in queue order.
    #[cfg(test)]
    pub(crate) fn events(&self) -> impl Iterator<Item = MoveEvent> + '_ {
        self.events.iter().map(|q| q.event)
    }

    /// The events with their times, in queue order.
    #[cfg(test)]
    pub(crate) fn timed(&self) -> Vec<(u32, MoveEvent)> {
        self.events.iter().map(|q| (q.time, q.event)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(time: u32, event: MoveEvent) -> Queued {
        Queued { time, event }
    }

    /// An event goes in before the first with a later time, so equal times keep call order and an
    /// earlier one passes later ones (`0x6ec090`).
    #[test]
    fn the_enqueue_keeps_call_order_among_equal_times() {
        let mut q = MoveQueue::default();
        q.enqueue(at(10, MoveEvent::Start { forward: true }));
        q.enqueue(at(10, MoveEvent::StartStrafe { left: true }));
        q.enqueue(at(5, MoveEvent::Jump));
        q.enqueue(at(10, MoveEvent::Stop));
        assert_eq!(
            q.events().collect::<Vec<_>>(),
            [
                MoveEvent::Jump,
                MoveEvent::Start { forward: true },
                MoveEvent::StartStrafe { left: true },
                MoveEvent::Stop,
            ]
        );
        assert_eq!(q.pop_due(4), None, "nothing is due before its time");
        assert_eq!(q.pop_due(5).map(|e| e.event), Some(MoveEvent::Jump));
        assert_eq!(q.head_time(), Some(10));
    }

    /// The take leaves the rest queued in order, and a later event at an equal time goes behind
    /// them.
    #[test]
    fn the_take_keeps_the_rest_in_order() {
        let mut q = MoveQueue::default();
        q.enqueue(at(10, MoveEvent::Start { forward: true }));
        q.enqueue(at(10, MoveEvent::RunMode { run: false }));
        q.enqueue(at(10, MoveEvent::Stop));
        let taken = q.take_where(|e| matches!(e, MoveEvent::RunMode { .. }));
        assert_eq!(
            taken.iter().map(|q| q.event).collect::<Vec<_>>(),
            [MoveEvent::RunMode { run: false }]
        );
        q.enqueue(at(10, MoveEvent::Jump));
        assert_eq!(
            q.events().collect::<Vec<_>>(),
            [
                MoveEvent::Start { forward: true },
                MoveEvent::Stop,
                MoveEvent::Jump
            ]
        );
    }

    /// The stop-pitch-at-angle event requeues to its new time, or unlinks for a plain pitch start
    /// or stop (`0x6ec170`, `0x6eb590`).
    #[test]
    fn the_stop_pitch_at_angle_requeues_and_unlinks() {
        let mut q = MoveQueue::default();
        q.enqueue(at(100, MoveEvent::StopPitchAtAngle));
        q.enqueue(at(200, MoveEvent::Stop));
        assert!(q.requeue_stop_pitch_at_angle(300));
        assert_eq!(
            q.timed(),
            [(200, MoveEvent::Stop), (300, MoveEvent::StopPitchAtAngle)]
        );
        q.unlink_stop_pitch_at_angle();
        assert_eq!(q.timed(), [(200, MoveEvent::Stop)]);
        assert!(!q.requeue_stop_pitch_at_angle(400));
    }
}
