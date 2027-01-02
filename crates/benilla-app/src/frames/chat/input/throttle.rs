//! `SendChatMessage`'s send throttle: ten whispers in ten seconds, and ten lines in ten seconds to
//! each channel; a line past that waits on a queue for the per-frame pass (`0x5098b0`).

use std::collections::{HashMap, VecDeque};

use bevy::prelude::*;

use crate::frames::chat::ChatLog;
use benilla_session::net::ChatKind;

/// Ten send times in ms, `next` the slot of the oldest (`[0xbcf03c]`, `[0xbcf038]`).
#[derive(Default)]
struct SendRing {
    at: [u32; 10],
    next: usize,
}

impl SendRing {
    /// The oldest slot is set and under 10000 ms old, a signed test of the wrapped difference
    /// (`0x4fb8f0`, `0x502f60`).
    fn full(&self, now: u32) -> bool {
        let oldest = self.at[self.next];
        oldest != 0 && (now.wrapping_sub(oldest).wrapping_sub(10_000) as i32) < 0
    }

    /// Enter a send's time over the oldest (`0x4fb920`, `0x50988b`).
    fn record(&mut self, now: u32) {
        self.at[self.next] = now;
        self.next = (self.next + 1) % self.at.len();
    }
}

/// A whisper, Battle.net or channel line as the queue keeps it (`0x502fa0`).
pub(super) struct Line {
    pub(super) kind: ChatKind,
    pub(super) target: Option<String>,
    pub(super) text: Vec<u8>,
    pub(super) language: Option<u32>,
}

/// The throttle's state, emptied with the chat session: the whisper ring at the game's start
/// (`0x50f15a`), the channel rings and the queue at its end (`0x507513`-`0x507577`).
#[derive(Default)]
pub(crate) struct SendThrottle {
    /// One ring for every whisper and Battle.net target.
    whispers: SendRing,
    /// A ring for each channel, by its exact name (`[0xbcf064]`); a leave keeps it.
    channels: HashMap<String, SendRing>,
    /// The held lines, oldest first (`[0xac7d38]`).
    queue: VecDeque<Line>,
}

impl SendThrottle {
    /// Whether `line` may go `now`, entering its time if the ring took it. An `exempt` whisper
    /// goes without entering one (`0x50d7e5`, `0x50995f`).
    fn admit(&mut self, line: &Line, exempt: bool, now: u32) -> bool {
        let ring = if line.kind == ChatKind::Channel {
            let name = line.target.clone().unwrap_or_default();
            self.channels.entry(name).or_default()
        } else if exempt {
            return true;
        } else {
            &mut self.whispers
        };
        if ring.full(now) {
            return false;
        }
        ring.record(now);
        true
    }
}

/// Whether `line` whispers a name among those who whispered us lately, without case (`0x4fb6a0`).
fn answers_whisperer(world: &World, line: &Line) -> bool {
    if line.kind == ChatKind::Channel {
        return false;
    }
    let (Some(target), Some(log), Some(names)) = (
        line.target.as_deref(),
        world.get_resource::<ChatLog>(),
        world.get_resource::<crate::units::names::NameCache>(),
    ) else {
        return false;
    };
    log.whisper_sources().iter().any(|&guid| {
        names
            .peek(guid)
            .is_some_and(|n| benilla_ui::locale::cmp_utf8_i(target, n).is_eq())
    })
}

/// Send `line` if the throttle admits it, else give it back.
fn try_send(world: &mut World, line: Line) -> Option<Line> {
    let exempt = answers_whisperer(world, &line);
    let now = crate::runtime::async_clock::now(world);
    let mut log = world.get_resource_mut::<ChatLog>();
    if log
        .as_mut()
        .is_some_and(|l| !l.throttle.admit(&line, exempt, now))
    {
        return Some(line);
    }
    super::send_chat(world, line.kind, line.target, line.text, line.language);
    None
}

/// The throttled arm of `SendChatMessage` (`0x50d767`-`0x50d814`): the queue drains first, then
/// `line` goes in the call or joins it.
pub(super) fn send_or_queue(world: &mut World, line: Line) {
    drain_queued_lines(world);
    if let Some(held) = try_send(world, line) {
        if let Some(mut log) = world.get_resource_mut::<ChatLog>() {
            log.throttle.queue.push_back(held);
        }
    }
}

/// The queue's pass (`0x5098b0`): every held line the throttle now admits is sent, oldest first;
/// one it still holds keeps its place and the walk goes on (`0x509a39`).
pub(crate) fn drain_queued_lines(world: &mut World) {
    let Some(mut log) = world.get_resource_mut::<ChatLog>() else {
        return;
    };
    if log.throttle.queue.is_empty() {
        return;
    }
    let queued = std::mem::take(&mut log.throttle.queue);
    let held: VecDeque<Line> = queued
        .into_iter()
        .filter_map(|line| try_send(world, line))
        .collect();
    world.resource_mut::<ChatLog>().throttle.queue = held;
}
