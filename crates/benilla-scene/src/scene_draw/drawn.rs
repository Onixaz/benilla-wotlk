//! The draw flags the renderer extracts by: raised on what a frame's views and shadow maps draw,
//! and lowered on what the last frame drew and this one does not.

use bevy::camera::visibility::{SetViewVisibility, ViewVisibility};
use bevy::ecs::query::QueryFilter;
use bevy::prelude::*;

use crate::frame_marks::FrameMarks;

/// The entities the world's views and cascades drew last frame and draw in this one, so only a
/// change of the two moves an entity's draw flag.
#[derive(Resource, Default)]
pub(super) struct Drawn {
    marks: FrameMarks,
    now: Vec<Entity>,
    last: Vec<Entity>,
}

impl Drawn {
    /// Starts a frame with nothing drawn.
    pub fn begin(&mut self) {
        self.marks.begin();
        std::mem::swap(&mut self.now, &mut self.last);
        self.now.clear();
    }

    /// Counts `entity` in the frame's drawn; whether this call did.
    pub fn add(&mut self, entity: Entity) -> bool {
        let first = self.marks.mark(entity);
        if first {
            self.now.push(entity);
        }
        first
    }

    /// How many entities the frame draws so far.
    pub fn count(&self) -> usize {
        self.now.len()
    }

    /// Sets the draw flag of every entity drawn past the first `from`; a flag already up is not
    /// marked changed.
    pub fn raise<F: QueryFilter>(&self, from: usize, flags: &mut Query<&mut ViewVisibility, F>) {
        for &entity in &self.now[from..] {
            if let Ok(mut flag) = flags.get_mut(entity) {
                if !flag.get() {
                    flag.set_visible();
                }
            }
        }
    }
}

/// Lowers the draw flag of what the last frame drew and this one does not.
pub(super) fn lower_flags(mut drawn: ResMut<Drawn>, mut flags: Query<&mut ViewVisibility>) {
    let Drawn { marks, last, .. } = &mut *drawn;
    for entity in last.drain(..) {
        if marks.marked(entity) {
            continue;
        }
        if let Ok(mut flag) = flags.get_mut(entity) {
            if flag.get() {
                *flag = ViewVisibility::HIDDEN;
            }
        }
    }
}
