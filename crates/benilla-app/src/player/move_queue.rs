//! The mover's move-event queue: each input event is allocated (`0x6ebc70`) and enqueued
//! (`0x6ec090`) inside the call that makes it, stamped with its time, and the movement idle's
//! update runs the events due in call order (`0x6ef860` at `0x6f0b58`), cutting its span at each
//! one's time (`0x6f0a5e`).

use crate::net::MoveKind;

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
    /// A server's movement event, queued at its handler's time (`0x7307ab`, `0x6edb30`) and
    /// applied and acked as the executor runs it (`0x6ef860`).
    Server(super::movement_net::OwedAck),
}

impl MoveEvent {
    /// The message the executor's case sends for it (`0x6ef860`); a server's event sends its ack.
    pub(crate) fn kind(self) -> Option<MoveKind> {
        Some(match self {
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
            Self::StopPitch => MoveKind::StopPitch,
            Self::StartAscend { up: true } => MoveKind::StartAscend,
            Self::StartAscend { up: false } => MoveKind::StartDescend,
            Self::StopAscend => MoveKind::StopAscend,
            Self::Jump => MoveKind::Jump,
            Self::RunMode { run: true } => MoveKind::SetRunMode,
            Self::RunMode { run: false } => MoveKind::SetWalkMode,
            Self::Facing(_) => MoveKind::SetFacing,
            Self::Pitch(_) => MoveKind::SetPitch,
            Self::Fly { .. } => MoveKind::SetFly,
            Self::Server(_) => return None,
        })
    }

    /// A movement event, which the executor drops under the block's hold (`0x6ef927`), a root
    /// (`0x6ef967`) or a pending root (`0x6ef98f`): the move and strafe starts and stops, the
    /// jump and the flight start and end.
    pub(crate) fn is_movement(self) -> bool {
        matches!(
            self,
            Self::Start { .. }
                | Self::Stop
                | Self::StartStrafe { .. }
                | Self::StopStrafe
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

/// The mover's queue (`[movement+0x13c]`), each event with its place in call order.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MoveQueue {
    events: Vec<Queued>,
    places: Vec<u64>,
    next: u64,
}

impl MoveQueue {
    /// Enqueues `q` before the first event with a later time, so events with equal times keep
    /// their call order (`0x6ec090`).
    pub(crate) fn enqueue(&mut self, q: Queued) {
        let place = self.reserve(1);
        self.enqueue_at(q, place);
    }

    /// `n` places in call order, taken now for events whose values are made later.
    pub(crate) fn reserve(&mut self, n: u64) -> u64 {
        let place = self.next;
        self.next += n;
        place
    }

    /// Enqueues `q` at a place [`Self::reserve`] took: before the first event with a later time,
    /// or with an equal time and a later place.
    pub(crate) fn enqueue_at(&mut self, q: Queued, place: u64) {
        let at = self
            .events
            .iter()
            .zip(&self.places)
            .position(|(n, &p)| {
                let d = q.time.wrapping_sub(n.time) as i32;
                d < 0 || (d == 0 && place < p)
            })
            .unwrap_or(self.events.len());
        self.events.insert(at, q);
        self.places.insert(at, place);
    }

    /// The head's time, which the update cuts its span at (`0x6f0a5e`).
    pub(crate) fn head_time(&self) -> Option<u32> {
        self.events.first().map(|q| q.time)
    }

    /// The head, when it is due at `time` (`0x6ef894`-`0x6ef89a`).
    pub(crate) fn pop_due(&mut self, time: u32) -> Option<Queued> {
        let due = self
            .events
            .first()
            .is_some_and(|q| (time.wrapping_sub(q.time) as i32) >= 0);
        due.then(|| {
            self.places.remove(0);
            self.events.remove(0)
        })
    }

    /// `q` back at the head, where the executor stopped on it.
    pub(crate) fn push_front(&mut self, q: Queued) {
        self.events.insert(0, q);
        self.places.insert(0, 0);
    }

    /// The server's events the `keep` test takes, in queue order, the rest left queued.
    pub(crate) fn take_server(
        &mut self,
        keep: impl Fn(&super::movement_net::OwedAck) -> bool,
    ) -> Vec<super::movement_net::OwedAck> {
        let mut out = Vec::new();
        let mut kept = Vec::with_capacity(self.events.len());
        for (q, p) in self.events.drain(..).zip(self.places.drain(..)) {
            match q.event {
                MoveEvent::Server(a) if keep(&a) => out.push(a),
                _ => kept.push((q, p)),
            }
        }
        (self.events, self.places) = kept.into_iter().unzip();
        out
    }

    /// The events the `take` test takes, in queue order, the rest left queued.
    pub(crate) fn take_where(&mut self, take: impl Fn(&MoveEvent) -> bool) -> Vec<Queued> {
        let mut out = Vec::new();
        let mut kept = Vec::with_capacity(self.events.len());
        for (q, p) in self.events.drain(..).zip(self.places.drain(..)) {
            if take(&q.event) {
                out.push(q);
            } else {
                kept.push((q, p));
            }
        }
        (self.events, self.places) = kept.into_iter().unzip();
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
        self.places.clear();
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
        // A place taken before the last three goes ahead of them at an equal time.
        let early = MoveQueue::default().reserve(1);
        let mut r = MoveQueue::default();
        let place = r.reserve(1);
        r.enqueue(at(10, MoveEvent::Stop));
        r.enqueue_at(at(10, MoveEvent::Jump), place);
        r.enqueue_at(at(11, MoveEvent::StopTurn), early);
        assert_eq!(
            r.events().collect::<Vec<_>>(),
            [MoveEvent::Jump, MoveEvent::Stop, MoveEvent::StopTurn]
        );
        assert_eq!(q.pop_due(4), None, "nothing is due before its time");
        assert_eq!(q.pop_due(5).map(|e| e.event), Some(MoveEvent::Jump));
        assert_eq!(q.head_time(), Some(10));
    }

    /// The take leaves the rest queued in order, each still at its place among equal times.
    #[test]
    fn the_take_keeps_the_rest_in_order_at_their_places() {
        let mut q = MoveQueue::default();
        q.enqueue(at(10, MoveEvent::Start { forward: true }));
        let place = q.reserve(1);
        q.enqueue(at(10, MoveEvent::RunMode { run: false }));
        q.enqueue(at(10, MoveEvent::Stop));
        let taken = q.take_where(|e| matches!(e, MoveEvent::RunMode { .. }));
        assert_eq!(
            taken.iter().map(|q| q.event).collect::<Vec<_>>(),
            [MoveEvent::RunMode { run: false }]
        );
        q.enqueue_at(at(10, MoveEvent::Jump), place);
        assert_eq!(
            q.events().collect::<Vec<_>>(),
            [
                MoveEvent::Start { forward: true },
                MoveEvent::Jump,
                MoveEvent::Stop
            ]
        );
    }
}
