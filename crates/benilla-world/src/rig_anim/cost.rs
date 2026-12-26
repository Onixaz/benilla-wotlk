//! What one animate did against what 12340 does each frame, for the `WOW_RIG_COST` line.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::animate::{Pass, Rig};
use super::place::{MovedModels, SceneMover};
use crate::scene_list::SceneAnimLinked;

/// What one task did.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Work {
    /// The moved trees it took.
    pub(super) trees: usize,
    /// The nodes it placed under a root or on a bone.
    pub(super) parts: usize,
    /// Those of `parts` on the bones of a rig out of the list.
    pub(super) trailing: usize,
    /// The rigs it posed.
    pub(super) posed: usize,
    /// The rigs out of the list whose anchors it moved.
    pub(super) followed: usize,
}

impl std::ops::AddAssign for Work {
    fn add_assign(&mut self, by: Self) {
        self.trees += by.trees;
        self.parts += by.parts;
        self.trailing += by.trailing;
        self.posed += by.posed;
        self.followed += by.followed;
    }
}

/// One frame's count, each pair what was done and what a pass that skips nothing would do.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Tally {
    /// The movers' roots that moved, of all resident: 12340 sets each one's place, drawn
    /// (`0x7931e9`, `0x793417`) or left out (`0x79358a`).
    pub(super) roots: (usize, usize),
    /// The nodes placed under the listed models, of all under them (`0x82e550`).
    pub(super) parts: (usize, usize),
    /// The rigs posed, of the listed (`0x821b4e`).
    pub(super) rigs: (usize, usize),
    /// The rigs out of the list whose anchors followed their frame, of all; 12340 animates none.
    pub(super) parked: (usize, usize),
    /// The nodes placed under models no cull listed.
    pub(super) left_out: usize,
    /// The threads that placed or posed any, where 12340 has two (`0x81ce70`, `0x821b21`).
    pub(super) threads: usize,
}

impl std::fmt::Display for Tally {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let Self {
            roots,
            parts,
            rigs,
            parked,
            left_out,
            threads,
        } = self;
        write!(
            f,
            "roots={}/{} parts={}/{} rigs={}/{} parked={}/{} left-out={left_out} threads={threads}",
            roots.0, roots.1, parts.0, parts.1, rigs.0, rigs.1, parked.0, parked.1,
        )
    }
}

/// Whether to count, and the last count.
#[derive(Resource)]
pub(super) struct RigCost {
    pub(super) on: bool,
    pub(super) last: Tally,
}

impl Default for RigCost {
    fn default() -> Self {
        Self {
            on: crate::rig_palette::rig_cost_enabled(),
            last: Tally::default(),
        }
    }
}

#[derive(SystemParam)]
pub(super) struct Meter<'w, 's> {
    pub(super) cost: ResMut<'w, RigCost>,
    movers: Query<'w, 's, Entity, (With<SceneMover>, Without<ChildOf>)>,
    links: Query<'w, 's, &'static SceneAnimLinked>,
}

impl Meter<'_, '_> {
    /// Counts the animate that took `moved` and did `lanes`, a thread each.
    pub(super) fn count(
        &mut self,
        pass: &Pass,
        rigs: &Query<Rig>,
        moved: &MovedModels,
        lanes: impl Iterator<Item = Work>,
    ) {
        let (mut work, mut tally) = (Work::default(), Tally::default());
        for lane in lanes {
            tally.threads += usize::from(lane != Work::default());
            work += lane;
        }
        // One no cull has judged yet is listed.
        let listed = |root: Entity| self.links.get(root).map_or(true, |link| link.0);
        for root in &self.movers {
            tally.roots.0 += usize::from(moved.was.contains_key(&root));
            tally.roots.1 += 1;
            if listed(root) {
                tally.parts.1 += pass.parts(root);
            }
        }
        tally.left_out = work.trailing;
        for &root in &moved.roots {
            if !listed(root) {
                tally.left_out += pass.parts(root);
            } else if !self.movers.contains(root) {
                // A step's own root, or the view.
                tally.parts.1 += pass.parts(root);
            }
        }
        for (holder, rig, _, parked, _) in rigs {
            if parked || rig.unlinked {
                tally.parked.1 += 1;
                continue;
            }
            tally.rigs.1 += 1;
            for &(_, anchor) in &rig.anchors {
                if pass.seats(holder, rig, anchor) {
                    tally.parts.1 += 1 + pass.parts(anchor);
                }
            }
        }
        tally.parts.0 = work.parts - tally.left_out;
        tally.rigs.0 = work.posed;
        tally.parked.0 = work.followed;
        self.cost.last = tally;
    }
}
