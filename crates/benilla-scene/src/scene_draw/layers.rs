//! The views on a render layer of their own.

use bevy::camera::visibility::{
    RenderLayers, SetViewVisibility, ViewVisibility, VisibilityClass, VisibleEntities,
};
use bevy::prelude::*;

use benilla_world::scene_draw::SceneShown;

/// Fills each layer view's list with every shown subject of its layers, none culled, and lowers the
/// draw flag of a subject no such view draws. A view switched off keeps its list.
#[allow(clippy::type_complexity)] // the subjects' row
pub fn fill_layer_views(
    mut views: Query<(&Camera, &RenderLayers, &mut VisibleEntities)>,
    mut subjects: Query<
        (Entity, &mut ViewVisibility, &VisibilityClass, &RenderLayers),
        Without<Camera>,
    >,
    scene: SceneShown,
) {
    let mut views: Vec<_> = views
        .iter_mut()
        .filter(|(camera, ..)| camera.is_active)
        .map(|(_, layers, list)| (layers, list))
        .collect();
    for (_, list) in &mut views {
        list.clear_all();
    }
    for (entity, mut flag, class, on) in &mut subjects {
        let mut drawn = false;
        if views.iter().any(|(layers, _)| layers.intersects(on)) && scene.shown(entity) {
            for (_, list) in views.iter_mut().filter(|(layers, _)| layers.intersects(on)) {
                drawn = true;
                for &class in class.iter() {
                    list.push(entity, class);
                }
            }
        }
        if drawn && !flag.get() {
            flag.set_visible();
        } else if !drawn && flag.get() {
            *flag = ViewVisibility::HIDDEN;
        }
    }
}
