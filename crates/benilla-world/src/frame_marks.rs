//! A set of entities rebuilt each frame without clearing: a table by entity index holding the frame
//! that last marked each.

use bevy::prelude::*;

/// The entities marked since the last [`Self::begin`].
#[derive(Default)]
pub(crate) struct FrameMarks {
    frame: u32,
    stamps: Vec<u32>,
}

impl FrameMarks {
    /// Starts a frame with nothing marked.
    pub fn begin(&mut self) {
        // Frame zero is an entity never marked.
        self.frame = self.frame.wrapping_add(1).max(1);
    }

    /// Marks `entity`; whether it was not marked yet.
    pub fn mark(&mut self, entity: Entity) -> bool {
        let at = entity.index_u32() as usize;
        if self.stamps.len() <= at {
            self.stamps.resize((at + 1).next_power_of_two(), 0);
        }
        std::mem::replace(&mut self.stamps[at], self.frame) != self.frame
    }

    /// Whether `entity` is marked.
    pub fn marked(&self, entity: Entity) -> bool {
        self.stamps.get(entity.index_u32() as usize) == Some(&self.frame)
    }
}
