//! `WOW_VIS_TRACE=<label-substring>` prints the verdicts of every model part whose `WorldObject`
//! label contains it (any case), [`VIS_TRACE_HZ`] times a second, with `bound=` in world space:
//!
//! - `vis=Hidden`: [`apply_model_visibility`] said no.
//! - `vis=Inherited inh=false`: an ancestor said no (the exterior-scene election, a transport).
//! - `vis=Inherited inh=true view=false`: the view fill ([`crate::scene_draw`]) left it out, by its box
//!   or its model's cull.

use super::*;

/// The trace's needle and clock.
#[derive(Resource)]
struct VisTrace {
    needle: String,
    next_at: f32,
}

/// Trace passes per second.
const VIS_TRACE_HZ: f32 = 4.0;

impl VisTrace {
    /// `None` unless `WOW_VIS_TRACE` names a substring.
    fn from_env() -> Option<Self> {
        std::env::var("WOW_VIS_TRACE")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|needle| Self {
                needle: needle.to_ascii_lowercase(),
                next_at: 0.0,
            })
    }
}

/// What the trace reads per submesh.
type TracedModels<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static benilla_world::interact::WorldObject,
        &'static GlobalTransform,
        &'static Visibility,
        // A chain-only node (an anim host root) has no `ViewVisibility` but still traces.
        Option<&'static ViewVisibility>,
        Option<&'static Aabb>,
        // A billboard card inherits nothing, so its `inh=true` means only "no parent".
        Has<benilla_world::billboard::BillboardCard>,
    ),
>;

/// Prints [`VisTrace`]; runs after the authority, so `vis` is this frame's and `view` last frame's.
fn trace_model_visibility(
    time: Res<Time>,
    mut trace: ResMut<VisTrace>,
    cam: Query<&GlobalTransform, With<WorldCamera>>,
    q: TracedModels,
    scene: benilla_world::scene_draw::SceneShown,
) {
    let now = time.elapsed_secs();
    if now < trace.next_at {
        return;
    }
    trace.next_at = now + 1.0 / VIS_TRACE_HZ;
    let cam_t = cam.iter().next();
    let (cam_pos, cam_fwd) = cam_t.map_or((Vec3::ZERO, Vec3::Z), |t| {
        (t.translation(), Vec3::from(t.forward()))
    });
    for (e, object, xf, vis, view, aabb, card) in &q {
        if !object.label.to_ascii_lowercase().contains(&trace.needle) {
            continue;
        }
        // The world-space bound the view fill tests.
        let (centre, radius) = match aabb {
            Some(a) => (
                xf.transform_point(Vec3::from(a.center)),
                Vec3::from(a.half_extents).length() * xf.affine().matrix3.x_axis.length(),
            ),
            None => (xf.translation(), f32::NAN),
        };
        let depth = (centre - cam_pos).dot(cam_fwd);
        println!(
            "VIS_TRACE {e} {label} vis={vis:?} inh={inh} view={view} card={card} \
             origin=[{ox:.1},{oy:.1},{oz:.1}] \
             bound=[{cx:.1},{cy:.1},{cz:.1}] r={radius:.1} depth={depth:.1} \
             cam=[{px:.1},{py:.1},{pz:.1}]",
            label = object.label,
            inh = scene.shown(e),
            // "-": a chain-only node, never drawn.
            view = view.map_or("-".into(), |v| v.get().to_string()),
            ox = xf.translation().x,
            oy = xf.translation().y,
            oz = xf.translation().z,
            cx = centre.x,
            cy = centre.y,
            cz = centre.z,
            px = cam_pos.x,
            py = cam_pos.y,
            pz = cam_pos.z,
        );
    }
}

/// Registers the trace when its switch is set, or for a census of `every` instrument.
pub(crate) fn plugin(app: &mut App, every: bool) {
    let trace = VisTrace::from_env().or_else(|| {
        every.then(|| VisTrace {
            needle: String::new(),
            next_at: 0.0,
        })
    });
    if let Some(trace) = trace {
        app.insert_resource(trace).add_systems(
            PostUpdate,
            // With the render that reads the cull.
            trace_model_visibility
                .in_set(benilla_world::schedule::WorldWork::Render)
                .before(benilla_world::schedule::ViewFill),
        );
    }
}
