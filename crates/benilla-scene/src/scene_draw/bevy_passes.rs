//! The removal of Bevy's own passes: the visibility passes, whose work the fills do, the transform
//! propagation, whose work the placing steps and the animate do (`benilla_world::rig_anim`), and
//! the frustum update, whose work each view's camera step does (`benilla_world::camera_step`), and
//! the depth prepass and order-independent transparency, which no view here uses.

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

/// Takes the per-frame work of Bevy's prepass and order-independent transparency out of the
/// schedules: no view here asks for `DepthPrepass`, `NormalPrepass`, `MotionVectorPrepass`,
/// `DeferredPrepass` or `OrderIndependentTransparencySettings`, and a mesh without a previous
/// transform extracts its current one as its previous.
///
/// `prepare_prepass_view_bind_group` stays: the shadow maps draw with the prepass's commands, whose
/// view bind group it builds, and a shadow caster drawn without it panics.
pub(crate) fn drop_prepass_and_oit(app: &mut App) {
    use bevy::core_pipeline::oit;
    use bevy::render::{ExtractSchedule, Render, RenderApp};
    app.edit_schedule(PreUpdate, |schedule| {
        let graph = schedule.graph_mut();
        graph.remove_unbuilt_systems_in_set(bevy::pbr::update_mesh_previous_global_transforms);
        graph.remove_unbuilt_systems_in_set(bevy::pbr::update_previous_view_data);
    });
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    // Unbuilt: building the extract schedule needs the main world, not inserted yet.
    render_app.edit_schedule(ExtractSchedule, |schedule| {
        let graph = schedule.graph_mut();
        graph.remove_unbuilt_systems_in_set(bevy::pbr::extract_camera_previous_view_data);
    });
    render_app.edit_schedule(Render, |schedule| {
        let graph = schedule.graph_mut();
        graph.remove_unbuilt_systems_in_set(bevy::pbr::prepare_previous_view_uniforms);
        graph.remove_unbuilt_systems_in_set(bevy::pbr::check_prepass_views_need_specialization);
        graph.remove_unbuilt_systems_in_set(bevy::pbr::specialize_prepass_material_meshes);
        graph.remove_unbuilt_systems_in_set(bevy::pbr::queue_prepass_material_meshes);
        graph.remove_unbuilt_systems_in_set(oit::prepare_oit_buffers);
        graph.remove_unbuilt_systems_in_set(oit::resolve::queue_oit_resolve_pipeline);
        graph.remove_unbuilt_systems_in_set(oit::resolve::prepare_oit_resolve_bind_group);
    });
}
