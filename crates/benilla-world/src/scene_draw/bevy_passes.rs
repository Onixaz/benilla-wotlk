//! The removal of Bevy's own passes: the visibility passes, whose work the fills do, the transform
//! propagation, whose work the placing steps and the animate do ([`crate::rig_anim`]), and the
//! frustum update, whose work each view's camera step does ([`crate::camera_step`]).

use bevy::camera::visibility::VisibilitySystems;
use bevy::ecs::schedule::ScheduleLabel;
use bevy::prelude::*;

/// Takes Bevy's visibility passes and `update_frusta` out of `PostUpdate`, and its transform
/// propagation out of every schedule, once every plugin has added its systems: the
/// hierarchy propagation, the draw flags' reset, the per-view check, the hidden sweep and the
/// lights' caster checks. Their sets stay, as other systems are ordered against them. An app built
/// without them has none to drop.
pub(crate) fn drop_bevy_passes(app: &mut App) {
    use bevy::light::{check_dir_light_mesh_visibility, check_point_light_mesh_visibility};
    app.edit_schedule(PostUpdate, |schedule| {
        let graph = schedule.graph_mut();
        graph.remove_unbuilt_systems_in_set(VisibilitySystems::VisibilityPropagate);
        graph.remove_unbuilt_systems_in_set(bevy::camera::visibility::check_visibility);
        graph.remove_unbuilt_systems_in_set(VisibilitySystems::MarkNewlyHiddenEntitiesInvisible);
        graph.remove_unbuilt_systems_in_set(check_dir_light_mesh_visibility);
        graph.remove_unbuilt_systems_in_set(check_point_light_mesh_visibility);
        graph.remove_unbuilt_systems_in_set(bevy::camera::visibility::update_frusta);
    });
    drop_propagation(app, PostStartup);
    drop_propagation(app, PostUpdate);
    // The physics step's own copy.
    drop_propagation(app, FixedPostUpdate);
}

/// Takes the transform propagation out of `schedule`. 12340 multiplies a model's place by its
/// parent's once, in the model's own animate (`0x82f30d`-`0x82f318`).
fn drop_propagation(app: &mut App, schedule: impl ScheduleLabel) {
    use bevy::transform::systems::{
        mark_dirty_trees, propagate_parent_transforms, sync_simple_transforms,
    };
    app.edit_schedule(schedule, |schedule| {
        let graph = schedule.graph_mut();
        graph.remove_unbuilt_systems_in_set(mark_dirty_trees);
        graph.remove_unbuilt_systems_in_set(propagate_parent_transforms);
        graph.remove_unbuilt_systems_in_set(sync_simple_transforms);
    });
}
