//! What one move resolves against: the block, the facet lists and the world that fills them, and
//! the unit the block belongs to, which the layer calls out to for what is not movement.

use crate::blend::Status;
use crate::block::MoveBlock;
use crate::contact::{sweep_body, Contact};
use crate::frame::Frame;
use crate::gather::Gather;
use crate::lists::{FacetLists, List};
use crate::math::{Facet, Vec3};

/// What the executor answered (`0x6ef860`, read at `0x6f0b5d`-`0x6f0b72`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Executed {
    /// 0: nothing keeps the unit moving; the update ends and takes it off the movers list
    /// (`0x6eaf50` at `0x6f0b78`).
    Unlisted,
    /// 1: the update goes on to its next piece (`0x6f0b62`).
    Listed,
    /// 2: a due command waits (the passenger's `0x200` at `0x6ef8bc`); the update ends with the
    /// unit listed and, for the active mover, the span not moved pushes the heartbeat's deadline
    /// (`0x6f0b9d`-`0x6f0ba6`).
    Stopped,
}

/// The unit's side of a move: the calls the layer makes out of itself. Each is a client function
/// that reaches past movement (the object manager, the network, the unit's state machine).
pub trait Unit {
    /// Attaches the body to the object a facet came from, or detaches it for zero (`0x6ec7b0`).
    /// The client does it only for the unit it moves itself, never while a spline runs, and keeps
    /// a body inside its transport's bounds attached; it changes [`MoveBlock::transport`] when it
    /// attaches. Whether it did.
    fn set_transport(&mut self, b: &mut MoveBlock, id: u64) -> bool;

    /// Gives up `ms` the move could not use (`0x6e9b20`): for the unit the client moves, it tells
    /// the server the time was skipped and pushes the heartbeat's deadline by `ms`.
    fn skip_time(&mut self, b: &MoveBlock, ms: u32);

    /// When the next heartbeat is due, ms: every movement message sets it 500 ms past its own
    /// time (`0x71f1d7` → `0x6e9b70`).
    fn heartbeat_deadline(&self) -> u32 {
        u32::MAX
    }

    /// Pushes the heartbeat's deadline by `ms` (`0x6f0ae0`).
    fn delay_heartbeat(&mut self, _ms: u32) {}

    /// Sends the heartbeat at `time` (`0x6f0b4d`, `MSG_MOVE_HEARTBEAT`), which sets the next
    /// deadline.
    fn heartbeat(&mut self, _b: &MoveBlock, _time: u32) {}

    /// A fall ended on the ground at `time` (`0x6e9270`), which resets the unit's fall state.
    fn fall_reset(&mut self, b: &MoveBlock, time: u32);

    /// Applies the moves that waited for the fall to end (`0x6eb3b0`): a pending stop, strafe
    /// stop, forward or backward and strafe, each through the unit's state machine, then clears
    /// the pending bits (`0x1fc000`). Whether the four move bits changed.
    fn pending_actions(&mut self, b: &mut MoveBlock) -> bool;

    /// What follows each step of a frame's move (`0x6eb0b0`): a spline that ran out finishing,
    /// the landing animation and sound when a fall ended (`0x73d4a0`), and for the unit the
    /// client moves the move messages its flags now call for: a fall landing, a jump starting,
    /// a start or stop, leaving water.
    fn step_events(&mut self, b: &mut MoveBlock, e: &StepEvents);

    /// Whether the unit was drawn since its last move (unit `+0xbc` bit `0x800000`, set by the
    /// cull at `0x4f9f70` and cleared after the move at `0x6f0c11`): a spline's body collides
    /// only then.
    fn drawn(&self) -> bool {
        true
    }

    /// Where the spline puts the body at the end of the piece of `ms` ending at `time`
    /// (`0x98ca00`), its facing written to the block; `None` when the spline's plot ends the
    /// move.
    fn spline_point(&mut self, _b: &mut MoveBlock, _time: u32, _ms: u32) -> Option<Vec3> {
        None
    }

    /// A parabolic spline's jump left the ground at `time`: the unit's own jump event
    /// (`0x6e9cfb`, `MSG_MOVE_JUMP` through `0x7413f0`).
    fn spline_jumped(&mut self, _b: &MoveBlock, _time: u32) {}

    /// An animation spline's tier started: the unit takes tier `anim` (`0x6e9d35` → `0x73af00`).
    fn spline_animation(&mut self, _anim: u8) {}

    /// The status queued next for the unit (the head of `+0x140`), which a move is cut at and
    /// blends toward.
    fn queued(&self) -> Option<Status> {
        None
    }

    /// Runs the commands queued up to `time` (`0x6ef860`), which answers how the update goes on.
    fn run_commands(&mut self, _b: &mut MoveBlock, _time: u32) -> Executed {
        Executed::Listed
    }

    /// Whether the commands just run stopped for the caller, which takes the step a send made
    /// (the mover sync a send runs, `0x5fbbc0` at `0x741659`) and goes on from them
    /// ([`Resolve::run_span`]); read once, it clears.
    fn yields(&mut self) -> bool {
        false
    }

    /// Whether [`Self::applied`] wants each move's block before and after, for a trace.
    fn traces_applies(&self) -> bool {
        false
    }

    /// A move is about to run (`0x6eac40`): the unit may note its own state for [`Self::applied`].
    fn applying(&mut self, _before: &MoveBlock) {}

    /// A move ran (`0x6eac40` as `0x6f09f0` calls it): the block before and after, its time and ms.
    fn applied(&mut self, _before: &MoveBlock, _time: u32, _ms: u32, _after: &MoveBlock) {}

    /// Whether [`Self::framed`] wants each frame's block before and after, for a trace.
    fn traces_frames(&self) -> bool {
        false
    }

    /// A frame of the move ran (`0x762e00` as `0x6e9e20` calls it): the block before and after,
    /// the frame's time, ms and delta, and what it did.
    fn framed(
        &mut self,
        _before: &MoveBlock,
        _time: u32,
        _ms: u32,
        _delta: Vec3,
        _after: &MoveBlock,
        _frame: &Frame,
    ) {
    }
}

/// What a step of a frame's move changed, for [`Unit::step_events`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StepEvents {
    /// The time the step ended at, ms.
    pub time: u32,
    /// The ms of the frame left after it.
    pub left: u32,
    /// The flags before the step.
    pub flags: u32,
    /// The second flag word before the step.
    pub flags2: u16,
    /// Whether the body fell with a vertical speed before the step
    /// ([`MoveBlock::falls_with_speed`]).
    pub fell_with_speed: bool,
    /// Whether the step changed the transport.
    pub transport_changed: bool,
}

/// One move in progress: the block it moves, the lists it sweeps, the gather that refills them,
/// and the unit's side.
pub struct Resolve<'a, 'w> {
    pub block: &'a mut MoveBlock,
    pub lists: &'a mut FacetLists,
    pub gather: Gather<'w>,
    pub unit: &'a mut dyn Unit,
}

impl Resolve<'_, '_> {
    /// Whether the client controls the unit (`0x716710`).
    pub fn locally_controlled(&self) -> bool {
        self.gather.mover.locally_controlled
    }

    /// How far the body moves from where it stands along `dir` before it touches a movement
    /// facet, up to `distance` ([`sweep_body`] from the block's own position, the lists brought
    /// up to date for the move first). `None` when that gather fails.
    pub fn sweep(&mut self, dir: Vec3, distance: f32) -> Option<Contact> {
        self.sweep_in(List::Movement, dir, distance)
    }

    /// [`Self::sweep`] through either list.
    pub fn sweep_in(&mut self, list: List, dir: Vec3, distance: f32) -> Option<Contact> {
        let Self {
            block,
            lists,
            gather,
            ..
        } = self;
        let b: &MoveBlock = block;
        sweep_body(b, lists, list, dir, distance, None, |l, mv| {
            gather.for_move(b, l, mv)
        })
    }

    /// The movement list's length: the index a sweep that meets nothing reports.
    pub fn facet_count(&self) -> usize {
        self.lists.movement.len()
    }

    /// The movement facet at `i`.
    pub fn facet(&self, i: usize) -> Facet {
        self.lists.movement[i]
    }

    /// The id the world gave the movement facet at `i`.
    pub fn facet_id(&self, i: usize) -> u64 {
        self.lists.movement_ids.get(i).copied().unwrap_or(0)
    }
}
