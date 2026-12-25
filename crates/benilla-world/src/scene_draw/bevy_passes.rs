//! The removal of Bevy's own visibility passes, whose work the fills do.

use bevy::camera::visibility::VisibilitySystems;
use bevy::prelude::*;

/// Takes Bevy's visibility passes out of `PostUpdate` once every plugin has added its systems: the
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
    });
}
