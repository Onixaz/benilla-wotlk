//! When a remote unit's relayed move replays: the reference's per-unit replay chain.
//!
//! An inbound `MSG_MOVE_*` gets a fire-time and waits in the unit's queue until then. A moving unit
//! replays on the sender's cadence, `fire = prev fire + (wire stamp - prev wire stamp)`; only an
//! idle mover with nothing queued re-bases, by the worst lateness of the last 32 packets. The
//! offset from arrival stays in `[-500, +1000]` ms. The state is five cells on the unit's movement
//! object (`0x6eb730`): `+0xc0`, `+0xc4`, `+0xe8[32]`, `+0x128`, `+0x12c`.

use crate::units::creature_anim::move_flags::MoveFlags;
use benilla_protocol::{JumpInfo, RelayVerb, TransportPose};

/// One relayed move as it came off the wire, before [`RelayChain`] schedules it.
#[derive(Clone, Debug)]
pub(crate) struct RelayMove {
    /// The server's ms clock at receipt, one clock for every mover (vmangos `Object.cpp:64`,
    /// written back at `Object.cpp:194`).
    pub(crate) wire_ms: u32,
    pub(crate) position: [f32; 3],
    pub(crate) orientation: f32,
    pub(crate) flags: MoveFlags,
    pub(crate) pitch: f32,
    pub(crate) fall_time: u32,
    pub(crate) jump: Option<JumpInfo>,
    pub(crate) transport: Option<TransportPose>,
    /// What the opcode means on top of the pose.
    pub(crate) verb: RelayVerb,
    /// A speed relay's speed, which its queued move writes as it runs (`0x6f00b8`); `None` once
    /// written at receipt.
    pub(crate) speed: Option<f32>,
    /// The second flags word, raw.
    pub(crate) flags2: u16,
    /// The spline elevation, the status's climb start (`+0x88`).
    pub(crate) spline_elevation: f32,
}

/// A scheduled relayed move, the reference's queued node (fire-time at `node[+8]`, pose at
/// `node[+0x10]`).
#[derive(Clone)]
pub(crate) struct PendingMove {
    /// On the real-time ms clock.
    pub(crate) fire_ms: f64,
    pub(crate) mv: RelayMove,
    /// Its arrival was settled: it waits in the queue, the head blended toward (`0x6ec9f2`).
    pub(crate) armed: bool,
}

/// The skew clamp (`skew + 0x1f4` saturated into `[0, 0x5dc]`).
const SKEW_MIN_MS: f64 = -500.0;
const SKEW_MAX_MS: f64 = 1000.0;

/// The reference's `i16` ring at movement `+0xe8`, cursor at `+0x128` masked `& 0x1f` (`0x6e97d0`).
const LATENESS_WINDOW: usize = 32;

/// The mid-motion mask that blocks a re-base (`test [esi+0x44],0xc010ff` at `0x6eb7f5`): direction,
/// turn and pitch bits, `FALLING`, and the ascend and descend bits.
const BUSY_MASK: MoveFlags = crate::units::creature_anim::move_flags::INTEGRATED;

/// A remote unit's replay chain, one per mover: two movers on different paths carry different
/// buffers.
#[derive(Clone, Default)]
pub(crate) struct RelayChain {
    /// The movement flags word's (`+0x44`) bit 31, set with the first seed.
    seeded: bool,
    /// `+0xc0`: the previous packet's fire-time.
    last_fire_ms: f64,
    /// `+0xc4`: the previous wire stamp, advanced only by a forward step.
    last_wire_ms: u32,
    /// `+0xe8[32]`: each packet's lateness stored as `base + lateness` at the time, so a spike
    /// already in the base is not charged twice.
    ring: [f64; LATENESS_WINDOW],
    /// `+0x128`.
    ring_idx: usize,
    /// `+0x12c`: the buffer the chain holds.
    base_ms: f64,
    /// Its unit has a path (`+0xbc`), over or not, which its last status kept: the next one is taken
    /// as it arrives (`0x6eb775`).
    pub(in crate::net) on_path: bool,
}

impl RelayChain {
    /// The move's fire-time; `flags` and `queue_empty` are the mover's state before it applies
    /// (`[esi+0x44]`, `[esi+0x140]`). The fire is stored; one at or before `now_ms` is due now.
    pub(crate) fn schedule(
        &mut self,
        wire_ms: u32,
        now_ms: f64,
        flags: MoveFlags,
        queue_empty: bool,
    ) -> f64 {
        // The first packet fires at arrival.
        if !self.seeded {
            self.seeded = true;
            self.last_wire_ms = wire_ms;
            self.last_fire_ms = now_ms;
        }
        // The server's `u32` ms clock wraps; a non-forward step adds nothing (-`c2`).
        let step = wire_ms.wrapping_sub(self.last_wire_ms) as i32;
        let wire_delta = if step > 0 {
            self.last_wire_ms = wire_ms;
            f64::from(step)
        } else {
            0.0
        };
        // `skew` makes `now + skew == last_fire + wire_delta`.
        let arrival_delta = now_ms - self.last_fire_ms;
        let mut skew = wire_delta - arrival_delta;
        let window_max = self.record_lateness(arrival_delta - wire_delta);
        // Only a standing mover with nothing queued re-bases (the re-base-`d41`), never stepping
        // back past the previous fire.
        if !flags.intersects(BUSY_MASK) && queue_empty {
            skew = (skew + window_max - self.base_ms).clamp(SKEW_MIN_MS, SKEW_MAX_MS);
            if now_ms + skew < self.last_fire_ms {
                skew = self.last_fire_ms - now_ms;
            }
            self.base_ms = window_max;
        }
        let fire_ms = now_ms + skew.clamp(SKEW_MIN_MS, SKEW_MAX_MS);
        self.last_fire_ms = fire_ms;
        fire_ms
    }

    /// The flag word's bit 31 cleared, as the mover setter clears it on the unit it hands over
    /// (`0x729092`, `0x6ee92c`) and on the unit it activates (`0x6ee8f3`): the next relayed move
    /// seeds the chain afresh (`0x6eb785`).
    pub(crate) fn unseed(&mut self) {
        self.seeded = false;
    }

    /// Whether the chain is seeded (bit 31 of `[movement+0x44]`).
    #[cfg(test)]
    pub(crate) fn is_seeded(&self) -> bool {
        self.seeded
    }

    /// `MSG_MOVE_TIME_SKIPPED`: `[mover+0xc4] += lag` and nothing else; skipped, the next
    /// packet would fire `lag_ms` late.
    pub(crate) fn skip_time(&mut self, lag_ms: u32) {
        if self.seeded {
            self.last_wire_ms = self.last_wire_ms.wrapping_add(lag_ms);
        }
    }

    /// Stores `base + lateness` and returns the max of all 32 slots, the new one included; an
    /// unfilled slot is zero, as in a fresh movement object (`0x6e97d0`).
    fn record_lateness(&mut self, lateness_ms: f64) -> f64 {
        // The slot saturates to `i16` (`0x6e97df`).
        self.ring[self.ring_idx] = (self.base_ms + lateness_ms).clamp(-32768.0, 32767.0);
        self.ring_idx = (self.ring_idx + 1) % LATENESS_WINDOW;
        self.ring.iter().copied().fold(f64::NEG_INFINITY, f64::max)
    }

    /// `fire - arrival`, for the trace; negative means the move applied at arrival.
    pub(crate) fn lead_ms(&self, now_ms: f64) -> f64 {
        self.last_fire_ms - now_ms
    }
}
