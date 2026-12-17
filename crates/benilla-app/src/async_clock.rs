//! 12340's async clock (`0x86ae20`) read at the step that asks, and the time of the input event
//! being handled.
//!
//! 12340 reads the clock wherever a step needs the time now: the input pass as it takes each event
//! (`0x868d77` in `0x868d40`, stored with the event at `0x868da9` and handed out at `0x868dfb`), a
//! packet handler as it queues a movement event (`0x7307ab`, `0x6dc04d`), the movement idle as it
//! starts (`0x6f1492`), the world frame's update (`0x4f8752`), the tracking walk (`0x731a17`). The
//! clock never runs back, so every read that orders the move queue (`0x6ec090`) sits on the wall
//! clock: `Time<Real>`'s elapsed at the frame's read plus the wall time since. The paced frame
//! clock (`frame_pace`) can trail a read from inside the frame before and is not read here.

use std::time::{Duration, Instant};

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use bevy::time::{Real, TimeUpdateStrategy};

/// The time of the input event being handled, on the movement clock (`0xb499a4`): each key, button,
/// wheel and pointer event's dispatch sets it to the clock read as the pass takes the event (key down
/// `0x4943c0` at `0x4943e2`, key up `0x494490` at `0x4944ae`, mouse move `0x4945a0` at `0x49461e`,
/// relative move `0x494730` at `0x494775`, button up `0x4947a0` at `0x4947e0`, wheel `0x494890` at
/// `0x4948d0`, button down `0x495470` at `0x4954ad`). It keeps the last event's time after the pass,
/// which a move verb called outside an input event reads (`0x5fc216`); 0 before any event.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InputEventTime(pub(crate) u32);

/// An input event the input pass takes: a key message by its id, a mouse button's edge, the wheel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TakenEvent {
    Key(usize),
    Button(MouseButton, bool),
    Wheel,
}

/// One relative move of the free look (`0x86a627`-`0x86a661`, posted through `0x868d40`): its
/// delta, the clock its handler read (`0x5fba60` at `0x512ce7` -> `0x6023d0` at `0x5fbbb4`,
/// `0x86ae20` at `0x6025aa`), which its facing and pitch sets are queued at, and the two places in
/// the mover queue's call order its handler took for them (`0x6ec090`), ahead of the events the
/// pass's later events queue.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LookMove {
    pub(crate) delta: Vec2,
    pub(crate) at: u32,
    pub(crate) place: Option<u64>,
}

/// Each input event's time, read once as the pass first takes it and kept with the event (`0x868d77`,
/// stored at `0x868da9`), so a later dispatch of the same event hands out that time (`0x868dfb`)
/// rather than a read of its own; and each relative move the pass handled, in message order.
#[derive(Resource, Default, Debug)]
pub(crate) struct InputStamps {
    taken: Vec<(TakenEvent, u32)>,
    looks: Vec<LookMove>,
}

impl InputStamps {
    /// A new input pass: what the last one left is gone.
    pub(crate) fn clear(&mut self) {
        self.taken.clear();
        self.looks.clear();
    }

    /// `event`'s time: the one it was stamped with, else `read` stored as its stamp.
    pub(crate) fn stamp(&mut self, event: TakenEvent, read: impl FnOnce() -> u32) -> u32 {
        if let Some(&(_, at)) = self.taken.iter().find(|(e, _)| *e == event) {
            return at;
        }
        let at = read();
        self.taken.push((event, at));
        at
    }

    /// `event`'s time for its last taker, which drops the stamp: the one it was stamped with, else
    /// `read`.
    pub(crate) fn take(&mut self, event: TakenEvent, read: impl FnOnce() -> u32) -> u32 {
        match self.taken.iter().position(|(e, _)| *e == event) {
            Some(i) => self.taken.swap_remove(i).1,
            None => read(),
        }
    }

    /// A relative move the pass handled at `at`, its sets' places taken at `place`.
    pub(crate) fn push_look(&mut self, delta: Vec2, at: u32, place: Option<u64>) {
        self.looks.push(LookMove { delta, at, place });
    }

    /// The pass's relative moves so far, in message order.
    #[cfg(test)]
    pub(crate) fn looks(&self) -> &[LookMove] {
        &self.looks
    }

    /// The pass's relative moves, in message order, for the look's sets; taken once.
    pub(crate) fn take_looks(&mut self) -> Vec<LookMove> {
        std::mem::take(&mut self.looks)
    }
}

/// The later of two reads of the clock, which only runs forward (wrapping as 12340's does).
pub(crate) fn later(a: u32, b: u32) -> u32 {
    if b.wrapping_sub(a) < 1 << 31 {
        b
    } else {
        a
    }
}

/// The clock's inputs, for a system that reads it.
#[derive(SystemParam)]
pub(crate) struct AsyncClock<'w> {
    time: Res<'w, Time>,
    real: Option<Res<'w, Time<Real>>>,
    strategy: Option<Res<'w, TimeUpdateStrategy>>,
}

impl AsyncClock<'_> {
    /// The clock now (`0x86ae20`).
    pub(crate) fn now(&self) -> u32 {
        read(&self.time, self.real.as_deref(), self.strategy.as_deref())
    }

    /// The frame's clock, read at the frame's start.
    pub(crate) fn frame(&self) -> &Time {
        &self.time
    }
}

/// The clock now (`0x86ae20`), from an exclusive step.
pub(crate) fn now(world: &World) -> u32 {
    let Some(time) = world.get_resource::<Time>() else {
        return 0;
    };
    read(
        time,
        world.get_resource::<Time<Real>>(),
        world.get_resource::<TimeUpdateStrategy>(),
    )
}

/// The wall clock's elapsed at the frame's read plus the wall time since; a manual time strategy
/// steps the clock by hand and has no wall time between its steps. Without a wall clock (a bare
/// test world) the frame's clock stands in.
fn read(time: &Time, real: Option<&Time<Real>>, strategy: Option<&TimeUpdateStrategy>) -> u32 {
    let Some(real) = real else {
        return time.elapsed().as_millis() as u32;
    };
    let automatic = strategy.is_none_or(|s| matches!(s, TimeUpdateStrategy::Automatic));
    let since = match real.last_update() {
        Some(at) if automatic => Instant::now().saturating_duration_since(at),
        _ => Duration::ZERO,
    };
    on_clock(real, since)
}

/// The wall clock `since` past its frame's read, in whole milliseconds: one floor of the sum, so a
/// read never lands behind an earlier frame's read.
fn on_clock(real: &Time<Real>, since: Duration) -> u32 {
    (real.elapsed() + since).as_millis() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wall clock whose frames read at `start` and then each of `gaps` (ms) later.
    fn real(start: Instant, gaps: &[u64]) -> Time<Real> {
        let mut real = Time::<Real>::new(start);
        real.update_with_instant(start);
        let mut at = start;
        for &g in gaps {
            at += Duration::from_millis(g);
            real.update_with_instant(at);
        }
        real
    }

    /// A read late in one frame never lands ahead of the next frame's reads, whatever the paced
    /// frame clock says: `0x86ae20` never runs back.
    #[test]
    fn a_late_read_in_one_frame_is_behind_every_read_of_the_next() {
        let start = Instant::now();
        let frame = real(start, &[100]);
        let late = on_clock(&frame, Duration::from_millis(25));
        let next = real(start, &[100, 26]);
        assert_eq!(late, 125);
        assert!(on_clock(&next, Duration::ZERO) >= late);
        // The paced frame clock is never read: one 10 ms behind the wall clock moves nothing.
        let mut paced = Time::<()>::default();
        paced.advance_by(Duration::from_millis(116));
        assert_eq!(
            read(
                &paced,
                Some(&next),
                Some(&TimeUpdateStrategy::ManualDuration(Duration::ZERO))
            ),
            126
        );
    }

    /// An event keeps the time it was first stamped with: a later stamp or the last taker's take of
    /// the same event hands it out (`0x868da9`, `0x868dfb`) and reads nothing; the take drops it,
    /// and an event never stamped reads the clock at its take.
    #[test]
    fn an_event_keeps_its_first_stamp_until_its_last_take() {
        let mut stamps = InputStamps::default();
        let key = TakenEvent::Key(7);
        let left = TakenEvent::Button(MouseButton::Left, true);
        assert_eq!(stamps.stamp(key, || 10), 10);
        assert_eq!(stamps.stamp(left, || 11), 11);
        assert_eq!(stamps.stamp(key, || 99), 10);
        assert_eq!(stamps.take(key, || 99), 10);
        assert_eq!(stamps.take(key, || 30), 30);
        assert_eq!(stamps.take(TakenEvent::Wheel, || 31), 31);
        stamps.push_look(Vec2::X, 12, None);
        stamps.clear();
        assert_eq!(stamps.take(left, || 40), 40);
        assert_eq!(stamps.take_looks(), []);
        assert_eq!((later(5, 9), later(9, 5), later(u32::MAX, 2)), (9, 9, 2));
    }

    /// Under the automatic strategy a read waits on the wall clock; a manual strategy reads the
    /// frame's wall read as is; a world with no wall clock reads the frame's clock.
    #[test]
    fn a_read_runs_on_the_wall_clock_under_the_automatic_strategy_alone() {
        let start = Instant::now()
            .checked_sub(Duration::from_millis(600))
            .unwrap();
        let real = real(start, &[500]);
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_millis(480));
        let manual = TimeUpdateStrategy::ManualDuration(Duration::from_millis(10));
        assert_eq!(read(&time, Some(&real), Some(&manual)), 500);
        assert_eq!(read(&time, None, Some(&manual)), 480);
        std::thread::sleep(Duration::from_millis(5));
        let auto = TimeUpdateStrategy::Automatic;
        assert!(read(&time, Some(&real), Some(&auto)) >= 605);
    }
}
