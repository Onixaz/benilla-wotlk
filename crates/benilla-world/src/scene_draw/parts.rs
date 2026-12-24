//! The model batches between the model walk ([`crate::model_render`]) and the views' fill: what the
//! walk left to the draws, each with the verdict it read, so none is judged twice.

use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::prelude::*;
use bevy::utils::Parallel;

/// One batch left to the draws.
#[derive(Clone, Copy)]
pub(super) struct LeftPart {
    pub entity: Entity,
    /// Whether the culls kept its model, as the model walk read it, or left it to the shadow maps
    /// alone; `None` for one that landed after the walk, which the fill judges.
    pub kept: Option<bool>,
}

/// One batch the parallel walk kept as a candidate: whether its box is in each of the first 32
/// views, and its building group when it has one.
#[derive(Clone, Copy)]
pub(super) struct Judged {
    pub entity: Entity,
    pub views: u32,
    pub building: bool,
    pub caster: bool,
}

/// What one thread's share of the model walk leaves.
#[derive(Default)]
pub(crate) struct WalkQueue {
    parts: Vec<LeftPart>,
    /// The parked ones among them, which take their mesh up ahead of the fill.
    parked: Vec<Entity>,
    counts: WalkCounts,
}

/// What the model walk did with its batches.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct WalkCounts {
    /// The batches the walk went over.
    pub walked: usize,
    /// Those whose range, fade and window it judged: the rest were left out by their cull.
    pub judged: usize,
    /// Those it left to the draws.
    pub handed: usize,
}

/// What the model walk made of one batch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Walked {
    /// Left out by its model's cull, and judged no further.
    LeftOut,
    /// Judged, and nothing draws it.
    Undrawn,
    /// Judged, and left to the draws: to a view, or to the shadow maps alone.
    Left { kept: bool },
}

impl WalkQueue {
    /// Takes the walk's answer on `entity`, its mesh put down or not.
    pub fn take(&mut self, entity: Entity, parked: bool, walked: Walked) {
        self.counts.walked += 1;
        self.counts.judged += usize::from(walked != Walked::LeftOut);
        if let Walked::Left { kept } = walked {
            self.counts.handed += 1;
            let kept = Some(kept);
            self.parts.push(LeftPart { entity, kept });
            if parked {
                self.parked.push(entity);
            }
        }
    }
}

/// The model batches the model walk left to the frame's draws: the shown ones of the models the
/// culls kept, those of the ones a shadow map alone takes, and the ones spawned since it ran.
#[derive(Resource, Default)]
pub struct ShownParts {
    /// The parked batches under a body whose verdict turned since the last walk, which judges them
    /// again: it turned them away unjudged while the body was left out.
    owed: Vec<Entity>,
    walked: Parallel<WalkQueue>,
    late: Vec<Entity>,
    pub(super) all: Vec<LeftPart>,
    /// The fill's verdict on each of `all`; the buffer is kept between frames.
    pub(super) judged: Vec<Option<Judged>>,
}

impl ShownParts {
    /// Starts the model walk's frame. What landed since the last fill is walked with the rest.
    pub(crate) fn begin(&mut self) {
        self.late.clear();
        self.all.clear();
        for queue in self.walked.iter_mut() {
            queue.parts.clear();
            queue.parked.clear();
            queue.counts = WalkCounts::default();
        }
    }

    /// Has the next walk judge the parked `batch` again.
    pub(crate) fn owe(&mut self, batch: Entity) {
        self.owed.push(batch);
    }

    /// The parked batches owed a judgement, taken off.
    pub(crate) fn owed(&mut self) -> Vec<Entity> {
        std::mem::take(&mut self.owed)
    }

    /// The parked batches the walk left to the draws.
    pub(crate) fn unparked(&mut self) -> impl Iterator<Item = Entity> + '_ {
        self.walked.iter_mut().flat_map(|q| q.parked.drain(..))
    }

    /// The calling thread's share of the walk.
    pub(crate) fn queue(&self) -> impl std::ops::DerefMut<Target = WalkQueue> + '_ {
        self.walked.borrow_local_mut()
    }

    /// What the walk did, over every thread.
    pub(crate) fn counts(&mut self) -> WalkCounts {
        self.walked
            .iter_mut()
            .fold(WalkCounts::default(), |sum, q| WalkCounts {
                walked: sum.walked + q.counts.walked,
                judged: sum.judged + q.counts.judged,
                handed: sum.handed + q.counts.handed,
            })
    }

    /// Gathers the threads' shares and what landed since into `all`.
    pub(super) fn gather(&mut self) {
        for queue in self.walked.iter_mut() {
            self.all.append(&mut queue.parts);
        }
        let late = self.late.drain(..);
        self.all
            .extend(late.map(|entity| LeftPart { entity, kept: None }));
    }

    /// What the model walk left to the draws, and whether to a view, for tests.
    #[cfg(test)]
    pub(crate) fn left(&mut self) -> Vec<(Entity, bool)> {
        self.walked
            .iter_mut()
            .flat_map(|q| q.parts.iter().map(|p| (p.entity, p.kept == Some(true))))
            .collect()
    }
}

/// A batch spawned after the model walk draws this frame too.
pub(crate) fn part_lands(mut world: DeferredWorld, ctx: HookContext) {
    if let Some(mut parts) = world.get_resource_mut::<ShownParts>() {
        parts.late.push(ctx.entity);
    }
}
