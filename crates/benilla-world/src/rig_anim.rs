//! The rig machinery the renderer needs: pose storage, the pose post-pass window, the rig world
//! composition and the free-running global-sequence channels. Which clip a unit plays and when a
//! rig parks are the game's policy (`creature_anim`); [`AnimParked`] lives here because it gates
//! the pose evaluator and the billboard joint pass.

use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::prelude::*;

mod animate;
mod compose;
mod cost;
mod global_seq;
mod place;
mod player;
mod pose;

pub use animate::PaneAnimate;
pub(crate) use compose::seed_rig_rows;
pub use compose::PosePost;
pub use global_seq::GlobalSeqDrive;
#[cfg(test)]
pub(crate) use place::place_inserted;
pub use place::{
    place_movers, world_of, AskedPlace, KeyPlace, MovedModels, MoversPlaced, SceneMover,
};
pub use player::{
    advance_anim_clock, smoothstep_weight, AnimClock, AnimPlayer, AnimSlot, ArmParams,
    BoneAnimState, EvaluatedBone, WalkedCompletion, WalkedKey,
};
pub use pose::{evaluate_rig_poses, step_anim_players, RigAnchor, RigFrame, RigPose};

/// Parks this rig's per-bone pose evaluation: the evaluator and the pose post-passes skip it,
/// while the sequence clocks, the driver state machine and the event scanner keep running.
#[derive(Component)]
// Sparse: parking toggles it, and a table column would split every unit's table in two.
#[component(storage = "SparseSet", on_insert = unreached)]
pub struct AnimParked;

/// The next animate does not reach a parked model, so nothing it posed answers for one
/// ([`KeyPlace`]) and its next one poses it anew.
fn unreached(mut world: DeferredWorld, HookContext { entity, .. }: HookContext) {
    if let Some(mut rig) = world.get_mut::<RigPose>(entity) {
        rig.bypass_change_detection().last_root = None;
    }
}

/// [`PaneAnimate::trees`] on a `World`, for an exclusive writer or a queued command.
pub fn animate_trees(world: &mut World, roots: &[Entity]) {
    crate::held_state::with_held::<PaneAnimate, _>(world, |state, world| {
        state.get_mut(world).trees(roots);
        state.apply(world);
    });
}

/// Registers the rig machinery; `WorldPlugins` adds it, so a program with no game still poses its
/// rigs.
pub fn plugin(app: &mut App) {
    global_seq::plugin(app);
    pose::plugin(app);
    compose::plugin(app);
    place_plugin(app);
    animate::plugin(app);
}

/// Places what is made, attached or moved and holds what [`PaneAnimate`] reads, with no scene's
/// animate: enough for a program that only shows model panes.
pub fn place_plugin(app: &mut App) {
    place::plugin(app);
    animate::init(app);
}

/// The places and the scene's animate, with no track sampled.
#[cfg(test)]
pub(crate) fn scene_plugin(app: &mut App) {
    place_plugin(app);
    animate::plugin(app);
}
