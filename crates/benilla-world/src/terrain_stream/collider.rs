//! Static colliders for streamed geometry: parry's trimesh build runs on the async compute pool
//! ([`build_collider_task`]) and [`finish_colliders`] attaches the results under a per-frame
//! budget, since a streamed burst finishes together and each attach is main-thread work.

use std::time::{Duration, Instant};

use avian3d::prelude::{Collider, CollisionLayers, RigidBody};
use benilla_assets::coords::wow_to_bevy;
use benilla_formats::CollisionMesh;
use bevy::ecs::system::SystemState;
use bevy::prelude::*;
use bevy::tasks::futures_lite::future;
use bevy::tasks::{block_on, AsyncComputeTaskPool, Task};

/// Wall clock per frame for attaching finished colliders (one costs ~0.004 ms plus ~1.8e-5 ms per
/// triangle); the rest wait, and the streamer loads far enough ahead that none is reachable yet.
const ATTACH_BUDGET: Duration = Duration::from_millis(2);

/// A test's override of [`ATTACH_BUDGET`]; `Duration::ZERO` attaches exactly one per call.
#[derive(Resource)]
pub(super) struct AttachBudget(pub(super) Duration);

/// A static collider building on the async compute pool, which [`finish_colliders`] attaches to
/// this entity.
#[derive(Component)]
pub struct PendingCollider {
    /// The in-flight parry build; taken the frame it completes.
    task: Option<Task<Collider>>,
    /// The finished shape, waiting out a deferred attach: a completed [`Task`] cannot be polled
    /// twice.
    built: Option<Collider>,
    /// WMO walk / camera collision layer; `None` = the default layer (terrain, doodads, props).
    layers: Option<CollisionLayers>,
    /// Insert `RigidBody::Static` too. `false` for a transport deck prop, whose bare collider
    /// rides the boat's kinematic body; a static one would stay at its spawn pose.
    static_body: bool,
}

impl PendingCollider {
    /// A collider build in flight on the async compute pool.
    pub fn new(task: Task<Collider>, layers: Option<CollisionLayers>, static_body: bool) -> Self {
        Self {
            task: Some(task),
            built: None,
            layers,
            static_body,
        }
    }

    /// An already-built collider, so a test stages a burst without a thread pool.
    #[cfg(test)]
    fn ready(collider: Collider, layers: Option<CollisionLayers>, static_body: bool) -> Self {
        Self {
            task: None,
            built: Some(collider),
            layers,
            static_body,
        }
    }
}

/// Whether [`finish_colliders`] has any pending collider task, deferred attach, or stale
/// [`WorldLoadProgress::colliders_pending`] count to flush this frame.
pub(super) fn colliders_need_finish(
    pending: Query<(), With<PendingCollider>>,
    welds: Option<Res<super::weld::HullWelds>>,
    progress: Option<Res<super::WorldLoadProgress>>,
) -> bool {
    !pending.is_empty()
        || progress.is_some_and(|p| p.colliders_pending != welds.map_or(0, |w| w.unflushed()))
}

/// Attaches off-thread-built colliders, at most [`ATTACH_BUDGET`] worth per frame. Exclusive, so
/// the deadline can stop mid-burst where deferred commands would all apply in one block.
pub(crate) fn finish_colliders(
    world: &mut World,
    state: &mut SystemState<Query<'static, 'static, (Entity, &mut PendingCollider)>>,
) {
    // Pass 1: poll every in-flight build; a completed task hands its shape to `built`. The ready
    // list is capped far above what a frame can attach (a cold zone load queues tens of
    // thousands); the rest stay queued for the next frame.
    const READY_SCAN_CAP: usize = 2048;
    let t0 = Instant::now();
    let mut ready: Vec<Entity> = Vec::new();
    let mut pending = 0usize;
    for (entity, mut pc) in state.get_mut(world).iter_mut() {
        pending += 1;
        if let Some(task) = pc.task.as_mut() {
            if let Some(collider) = block_on(future::poll_once(task)) {
                pc.task = None;
                pc.built = Some(collider);
            }
        }
        if pc.built.is_some() && ready.len() < READY_SCAN_CAP {
            ready.push(entity);
        }
    }
    // The queue depth, unflushed welds included: the loading screen and the settle release wait
    // on it, so no body is released onto geometry without its collider. An overcount only delays.
    let weld_backlog = world
        .get_resource::<super::weld::HullWelds>()
        .map_or(0, |w| w.unflushed());
    let total_pending = pending + weld_backlog;
    if let Some(mut progress) = world.get_resource_mut::<crate::terrain_stream::WorldLoadProgress>()
    {
        if progress.colliders_pending != total_pending {
            progress.colliders_pending = total_pending;
        }
    }
    if ready.is_empty() {
        // `get_`: the unit tests run without the perf layer.
        if let Some(mut activity) =
            world.get_resource_mut::<crate::terrain_stream::StreamActivity>()
        {
            activity.collider_ms += t0.elapsed().as_secs_f32() * 1000.0;
        }
        return;
    }

    // Pass 2: attach. The deadline is checked after each attach, so an oversized one still lands.
    // Behind the loading cover (`!focus.paced`) widen the budget so entry and teleports drain
    // finished colliders in large batches rather than 2 ms slices per VSync; an explicit
    // `AttachBudget` test override still wins.
    let mut attached = 0u32;
    let paced = world
        .get_resource::<super::ViewFocus>()
        .is_none_or(|f| f.paced);
    let default_budget = if paced {
        ATTACH_BUDGET
    } else {
        super::COVER_SPAWN_BUDGET
    };
    let budget = world
        .get_resource::<AttachBudget>()
        .map_or(default_budget, |b| b.0);
    let deadline = Instant::now() + budget;
    for entity in ready {
        // The entity may have streamed out while its collider was building.
        let Ok(mut entity_mut) = world.get_entity_mut(entity) else {
            continue;
        };
        let Some(mut pc) = entity_mut.take::<PendingCollider>() else {
            continue;
        };
        let Some(collider) = pc.built.take() else {
            continue;
        };
        entity_mut.insert(collider);
        if pc.static_body {
            entity_mut.insert(RigidBody::Static);
        }
        if let Some(layers) = pc.layers {
            entity_mut.insert(layers);
        }
        attached += 1;
        if Instant::now() >= deadline {
            break;
        }
    }
    if let Some(mut activity) = world.get_resource_mut::<crate::terrain_stream::StreamActivity>() {
        activity.colliders_attached += attached;
        activity.collider_ms += t0.elapsed().as_secs_f32() * 1000.0;
    }
    // Invalidates cached collision answers (`crate::collision::ColliderEpoch`).
    if attached > 0 {
        if let Some(mut epoch) = world.get_resource_mut::<crate::collision::ColliderEpoch>() {
            epoch.bump();
        }
    }
}

/// `WOW_NO_DOODAD_BODIES=1` spawns no doodad or prop hulls: a measurement lever that drops their
/// collision and pick clamp for the run.
pub(crate) fn doodad_bodies_disabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_NO_DOODAD_BODIES").is_some())
}

/// `WOW_BARE_DOODAD_COLLIDERS=1` spawns doodad and prop hulls without `RigidBody::Static`: avian
/// files a body-less collider as standalone, still spatial-queryable and a contact target.
pub(crate) fn doodad_hulls_bare() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_BARE_DOODAD_COLLIDERS").is_some())
}

/// A model's collision hull in world space as `(vertices, triangles)`: `wow_to_bevy`, then the
/// placement [`Transform`].
pub fn placement_collider_data(
    hull: Option<&CollisionMesh>,
    transform: &Transform,
) -> Option<(Vec<Vec3>, Vec<[u32; 3]>)> {
    let hull = hull?;
    if hull.indices.len() < 3 {
        return None;
    }
    let verts: Vec<Vec3> = hull
        .positions
        .iter()
        .map(|p| transform.transform_point(wow_to_bevy(*p)))
        .collect();
    let tris: Vec<[u32; 3]> = hull
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|c| [c[0], c[1], c[2]])
        .collect();
    Some((verts, tris))
}

/// A terrain tile's collider: one trimesh welded from its decoded MCNK chunks in draw space, the
/// loader's hole-masked indices rebased onto the running vertex count.
pub(super) fn terrain_collider_data(
    chunks: &[benilla_formats::ChunkMesh],
) -> Option<(Vec<Vec3>, Vec<[u32; 3]>)> {
    let mut verts: Vec<Vec3> = Vec::new();
    let mut tris: Vec<[u32; 3]> = Vec::new();
    for chunk in chunks {
        let base = verts.len() as u32;
        verts.extend(chunk.positions.iter().map(|p| wow_to_bevy(*p)));
        tris.extend(
            chunk
                .indices
                .as_chunks::<3>()
                .0
                .iter()
                .map(|c| [base + c[0], base + c[1], base + c[2]]),
        );
    }
    (!tris.is_empty()).then_some((verts, tris))
}

/// Builds a static trimesh [`Collider`] on the async compute pool, for [`finish_colliders`].
pub fn build_collider_task(verts: Vec<Vec3>, tris: Vec<[u32; 3]>) -> Task<Collider> {
    AsyncComputeTaskPool::get().spawn(async move { Collider::trimesh(verts, tris) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use avian3d::prelude::PhysicsPlugins;
    use bevy::app::TaskPoolPlugin;
    use bevy::ecs::system::RunSystemOnce;

    /// A tile-sized grid: 256 quads -> 512 triangles per chunk, `chunks` chunks.
    fn grid(chunks: usize) -> (Vec<Vec3>, Vec<[u32; 3]>) {
        let (mut verts, mut tris) = (Vec::new(), Vec::new());
        for c in 0..chunks {
            let base = verts.len() as u32;
            for r in 0..17u32 {
                for q in 0..17u32 {
                    verts.push(Vec3::new(
                        q as f32,
                        ((q + r + c as u32) % 5) as f32,
                        r as f32,
                    ));
                }
            }
            for r in 0..16u32 {
                for q in 0..16u32 {
                    let i = base + r * 17 + q;
                    tris.push([i, i + 1, i + 17]);
                    tris.push([i + 1, i + 18, i + 17]);
                }
            }
        }
        (verts, tris)
    }

    fn test_app() -> App {
        let mut app = App::new();
        app.add_plugins((
            TaskPoolPlugin::default(),
            bevy::asset::AssetPlugin::default(),
        ));
        app.init_asset::<Mesh>();
        // Avian's collider hooks, so an attach costs what it does in the client; its schedules
        // never run.
        app.add_plugins(PhysicsPlugins::default());
        app.finish();
        app.cleanup();
        app
    }

    /// Polled until done, not slept for: the timing is the pool's and is not asserted.
    #[test]
    fn a_finished_task_hands_its_shape_over_and_attaches() {
        let mut app = test_app();
        let (verts, tris) = grid(4);
        let task = build_collider_task(verts, tris);
        let e = app
            .world_mut()
            .spawn((Transform::default(), PendingCollider::new(task, None, true)))
            .id();
        for _ in 0..100_000 {
            app.world_mut().run_system_once(finish_colliders).unwrap();
            if app.world().entity(e).contains::<Collider>() {
                break;
            }
            std::thread::yield_now();
        }
        assert!(
            app.world().entity(e).contains::<Collider>(),
            "the pool finished the build (or never did — a hung pool, not a budget)"
        );
        assert!(
            app.world().entity(e).contains::<RigidBody>(),
            "a static body rides the attach"
        );
        assert!(app.world().get::<PendingCollider>(e).is_none());
    }

    /// Staged already built with a zero budget, so each call attaches exactly one.
    #[test]
    fn attach_budget_spreads_a_burst_without_losing_colliders() {
        const N: usize = 40;
        let mut app = test_app();
        app.insert_resource(AttachBudget(std::time::Duration::ZERO));
        let (verts, tris) = grid(16);
        let entities: Vec<Entity> = (0..N)
            .map(|_| {
                let collider = Collider::trimesh(verts.clone(), tris.clone());
                app.world_mut()
                    .spawn((
                        Transform::default(),
                        PendingCollider::ready(collider, None, true),
                    ))
                    .id()
            })
            .collect();

        let attached = |app: &mut App| {
            entities
                .iter()
                .filter(|e| app.world().entity(**e).contains::<Collider>())
                .count()
        };

        app.world_mut().run_system_once(finish_colliders).unwrap();
        assert_eq!(
            attached(&mut app),
            1,
            "a zero budget is past after the first attach: exactly one lands per call"
        );

        // Drain: every remaining build must still land, none lost to the deferral.
        for _ in 0..N {
            if attached(&mut app) == N {
                break;
            }
            app.world_mut().run_system_once(finish_colliders).unwrap();
        }
        assert_eq!(attached(&mut app), N, "a finished collider was dropped");
        for e in &entities {
            assert!(app.world().entity(*e).contains::<RigidBody>());
            assert!(!app.world().entity(*e).contains::<PendingCollider>());
        }
    }

    #[test]
    fn colliders_need_finish_gates_idle_frames_and_flushes_stale_count() {
        let mut app = test_app();
        app.init_resource::<crate::terrain_stream::WorldLoadProgress>();
        app.init_resource::<super::super::weld::HullWelds>();
        let needs = |app: &mut App| {
            app.world_mut()
                .run_system_once(colliders_need_finish)
                .unwrap()
        };
        assert!(!needs(&mut app), "idle world skips finish_colliders");

        let (verts, tris) = grid(4);
        let collider = Collider::trimesh(verts, tris);
        app.world_mut().spawn((
            Transform::default(),
            PendingCollider::ready(collider, None, true),
        ));
        assert!(needs(&mut app), "pending collider arms finish_colliders");

        app.world_mut().run_system_once(finish_colliders).unwrap();
        // `finish_colliders` recorded 1 pending before attaching it; next frame still runs once to
        // publish `colliders_pending = 0`, then goes idle.
        assert!(
            needs(&mut app),
            "stale colliders_pending count triggers one flush frame"
        );
        app.world_mut().run_system_once(finish_colliders).unwrap();
        assert_eq!(
            app.world()
                .resource::<crate::terrain_stream::WorldLoadProgress>()
                .colliders_pending,
            0
        );
        assert!(!needs(&mut app), "back to idle once drained and published");
    }
}
