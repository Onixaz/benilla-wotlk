//! 12340's async clock (`0x86ae20`) read at the step that asks, on the movement clock, and the time
//! of the input event being handled.
//!
//! 12340 reads the clock wherever a step needs the time now: the input pass as it takes each event
//! (`0x868d77` in `0x868d40`, stored with the event at `0x868da9` and handed out at `0x868dfb`), a
//! packet handler as it queues a movement event (`0x7307ab`, `0x6dc04d`), the movement idle as it
//! starts (`0x6f1492`). The movement clock is the frame's clock read at the frame's start; a read
//! later in the frame lands that much past it.

use std::time::Instant;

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

/// The frame's clock, plus the wall time since the frame read it; a manual time strategy steps the
/// clock by hand and has no wall time between its steps.
fn read(time: &Time, real: Option<&Time<Real>>, strategy: Option<&TimeUpdateStrategy>) -> u32 {
    let frame_ms = time.elapsed().as_millis() as u32;
    let automatic = strategy.is_none_or(|s| matches!(s, TimeUpdateStrategy::Automatic));
    match real.and_then(Time::<Real>::last_update) {
        Some(at) if automatic => on_clock(frame_ms, at, Instant::now()),
        _ => frame_ms,
    }
}

/// `at` on the movement clock, which read `frame_ms` at `read`.
fn on_clock(frame_ms: u32, read: Instant, at: Instant) -> u32 {
    match read.checked_duration_since(at) {
        Some(before) => frame_ms.wrapping_sub(before.as_millis() as u32),
        None => frame_ms.wrapping_add(at.duration_since(read).as_millis() as u32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A read after the frame's lands that much later on the movement clock.
    #[test]
    fn a_read_lands_on_the_movement_clock_by_its_distance_from_the_frames() {
        let read = Instant::now();
        assert_eq!(on_clock(1000, read, read + Duration::from_millis(4)), 1004);
        let early = read.checked_sub(Duration::from_millis(7)).unwrap();
        assert_eq!(on_clock(1000, read, early), 993);
    }

    /// Under the automatic strategy a read waits on the wall clock; a manual strategy reads the
    /// frame's clock as is.
    #[test]
    fn a_read_runs_on_the_wall_clock_under_the_automatic_strategy_alone() {
        let mut real = Time::<Real>::default();
        real.update_with_instant(Instant::now());
        let mut time = Time::<()>::default();
        time.advance_by(Duration::from_millis(500));
        let manual = TimeUpdateStrategy::ManualDuration(Duration::from_millis(10));
        assert_eq!(read(&time, Some(&real), Some(&manual)), 500);
        std::thread::sleep(Duration::from_millis(5));
        let auto = TimeUpdateStrategy::Automatic;
        assert!(read(&time, Some(&real), Some(&auto)) >= 505);
    }
}
