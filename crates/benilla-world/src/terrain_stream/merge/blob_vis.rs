//! `WOW_BLOB_VIS=1` prints every merged blob's visibility verdicts every 2 s, plus any entity
//! whose `WorldObject::id` is in `WOW_BLOB_VIS_UID` (comma-separated).

use super::*;

/// Registers the dump when its switch is set, or for a census of `every` instrument.
pub(crate) fn plugin(app: &mut App, every: bool) {
    if every || std::env::var_os("WOW_BLOB_VIS").is_some() {
        app.add_systems(
            PostUpdate,
            // With the render that reads the cull.
            log_blob_vis
                .in_set(crate::schedule::WorldWork::Render)
                .before(crate::scene_draw::ViewFill)
                .run_if(crate::schedule::world_is_live),
        );
    }
}

#[allow(clippy::type_complexity)]
fn log_blob_vis(
    time: Res<Time>,
    mut last: Local<f32>,
    q: Query<(
        Entity,
        &WorldObject,
        &GlobalTransform,
        Option<&Aabb>,
        &Visibility,
        &ViewVisibility,
    )>,
    shown: crate::scene_draw::SceneShown,
) {
    static UIDS: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    let uids = UIDS.get_or_init(|| {
        std::env::var("WOW_BLOB_VIS_UID")
            .map(|s| s.split(',').filter_map(|v| v.trim().parse().ok()).collect())
            .unwrap_or_default()
    });
    let now = time.elapsed_secs();
    if now - *last < 2.0 {
        return;
    }
    *last = now;
    for (e, obj, xf, aabb, vis, view) in &q {
        if obj.label != "static-merge" && !uids.contains(&obj.id) {
            continue;
        }
        let c = aabb.map_or(xf.translation(), |a| {
            xf.transform_point(Vec3::from(a.center))
        });
        let h = aabb.map_or(Vec3::ZERO, |a| Vec3::from(a.half_extents));
        eprintln!(
            "[blob-vis] t={now:.1} {e} {} #{} [{}] c=({:.0},{:.0},{:.0}) h=({:.0},{:.0},{:.0}) \
             vis={vis:?} inh={} view={}",
            obj.label,
            obj.id,
            obj.detail,
            c.x,
            c.y,
            c.z,
            h.x,
            h.y,
            h.z,
            shown.shown(e),
            view.get(),
        );
    }
}
