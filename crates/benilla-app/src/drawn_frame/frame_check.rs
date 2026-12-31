//! The frame-end check behind [`super`]. At the end of every frame a test harness runs, each node's
//! `GlobalTransform` is its own `Transform` through its parent's, as 12340 draws a model at its
//! place times its parent's (`0x82f30d`-`0x82f318`); and each view and rig the render wrote after
//! the scene holds what its step derives. A mismatch panics, naming the entity and the value.
//!
//! Test-only: a regression guard over the whole suite, with no runtime need.

use bevy::camera::primitives::Frustum;
use bevy::camera::{Camera, Projection, RenderTarget};
use bevy::ecs::change_detection::Tick;
use bevy::ecs::system::SystemChangeTick;
use bevy::prelude::*;

use benilla_world::camera_step::{set_camera, target_in};
use benilla_world::rig_anim::world_of;
use benilla_world::view::WorldCamera;

/// The change tick between the scene and the render.
#[derive(Resource, Default)]
pub(crate) struct PassesDone(Tick);

/// Installs the check: the marker between the scene and the render, and the check in `Last`, after
/// every `PostUpdate` writer and before the draw extracts.
pub(crate) fn install(app: &mut App) {
    use crate::game_loop::PostPaint;
    app.init_resource::<PassesDone>()
        .add_systems(
            PostUpdate,
            mark_passes
                .after(PostPaint::Scene)
                .before(PostPaint::Render),
        )
        .add_systems(Last, check_frame);
    crate::game_loop::paint_tail_assets(app, &CheckFlushed);
    super::camera_check::install(app);
}

/// The asset flush's check: in `Last`, a change still queued in an asset store the present
/// flushes was made after that flush, and reaches the draw a frame late.
struct CheckFlushed;

impl crate::game_loop::PerAsset for CheckFlushed {
    fn add<A: bevy::asset::Asset>(&self, app: &mut App) {
        if app.world().contains_resource::<Assets<A>>() {
            app.add_systems(Last, check_flushed::<A>);
        }
    }
}

fn check_flushed<A: bevy::asset::Asset>(assets: Res<Assets<A>>) {
    assert!(
        !Assets::<A>::asset_events_condition(assets),
        "a change to an {} after the present's asset flush reaches the draw a frame late",
        std::any::type_name::<A>()
    );
}

fn mark_passes(ticks: SystemChangeTick, mut done: ResMut<PassesDone>) {
    done.0 = ticks.this_run();
}

/// What one write left wrong.
struct Miss {
    entity: Entity,
    what: &'static str,
    detail: String,
}

/// Checks every node's place, and recomputes what a view's or a rig's step derives for each one the
/// render changed after [`PassesDone`]; panics on a mismatch.
pub(crate) fn check_frame(world: &mut World) {
    let Some(since) = world.get_resource::<PassesDone>().map(|d| d.0) else {
        return;
    };
    let now = world.read_change_tick();
    let late = |t: Tick| t.is_newer_than(since, now);
    let mut misses = Vec::new();

    check_places(world, &mut misses);
    let moved = changed::<Transform>(world, late);
    let mut views = changed::<Camera>(world, late);
    views.extend(changed::<Projection>(world, late));
    views.extend(changed::<RenderTarget>(world, late));
    views.extend(
        moved
            .iter()
            .copied()
            .filter(|&e| world.get::<Camera>(e).is_some()),
    );
    views.sort();
    views.dedup();
    for &v in &views {
        check_view(world, v, &mut misses);
    }
    let posed = changed::<benilla_world::rig_anim::AnimPlayer>(world, late);
    check_rigs(world, &posed, &mut misses);

    if misses.is_empty() {
        return;
    }
    let lines: Vec<String> = misses
        .iter()
        .map(|m| {
            format!(
                "{} {}: {} [{}]",
                m.entity,
                m.what,
                m.detail,
                owner(world, m.entity)
            )
        })
        .collect();
    panic!(
        "what the frame draws is not what its writes give:\n{}",
        lines.join("\n")
    );
}

/// The entities whose `T` changed after the scene.
fn changed<T: Component>(world: &mut World, late: impl Fn(Tick) -> bool) -> Vec<Entity> {
    let mut q = world.query::<(Entity, Ref<T>)>();
    q.iter(world)
        .filter(|(_, r)| late(r.last_changed()))
        .map(|(e, _)| e)
        .collect()
}

/// Where a miss can be traced: the entity's name and what it is made of, and its root's.
fn owner(world: &World, e: Entity) -> String {
    let parts = |e: Entity| -> String {
        let name = world
            .get::<Name>(e)
            .map_or(String::new(), |n| format!("{n:?} "));
        let kinds: Vec<String> = world
            .inspect_entity(e)
            .map(|infos| {
                infos
                    .map(|i| {
                        let n = format!("{}", i.name());
                        n.rsplit("::").next().unwrap_or(&n).to_string()
                    })
                    .filter(|n| !n.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        format!("{name}{}", kinds.join(","))
    };
    let mut root = e;
    while let Some(p) = world.get::<ChildOf>(root) {
        root = p.parent();
    }
    if root == e {
        parts(e)
    } else {
        format!("{}; root {root}: {}", parts(e), parts(root))
    }
}

fn near(a: &GlobalTransform, b: &GlobalTransform) -> bool {
    a.affine().abs_diff_eq(b.affine(), 1e-3)
}

/// Every node against its parent's place, which by induction is its parent chain's product. A card
/// and a bone turned to the camera, or rebuilt from the model's root, stand off it by themselves;
/// what hangs on them is checked against where they stand.
fn check_places(world: &mut World, misses: &mut Vec<Miss>) {
    use benilla_world::billboard::BillboardCard;
    use benilla_world::rig_anim::{RigAnchor, RigPose};
    let mut nodes = world.query_filtered::<(
        Entity,
        &Transform,
        &GlobalTransform,
        Option<&ChildOf>,
        Option<&RigAnchor>,
    ), Without<BillboardCard>>();
    for (entity, local, got, parent, anchor) in nodes.iter(world) {
        if anchor
            .and_then(|a| Some(world.get::<RigPose>(a.rig)?.rebuilt(a.bone)))
            .unwrap_or(false)
        {
            continue;
        }
        let parent = parent.and_then(|p| world.get::<GlobalTransform>(p.parent()));
        let want = world_of(parent, local);
        if !near(&want, got) {
            misses.push(Miss {
                entity,
                what: "GlobalTransform",
                detail: format!(
                    "{:?}, its parents give {:?}",
                    got.to_scale_rotation_translation(),
                    want.to_scale_rotation_translation()
                ),
            });
        }
    }
}

/// Bevy's camera and frustum passes for one view a writer moved.
fn check_view(world: &mut World, v: Entity, misses: &mut Vec<Miss>) {
    let Some((mut camera, mut lens)) = world
        .get::<Camera>(v)
        .cloned()
        .zip(world.get::<Projection>(v).cloned())
    else {
        return;
    };
    let target = target_in(world, v);
    let got = camera.computed.clone();
    let global = world.get::<GlobalTransform>(v).copied().unwrap_or_default();
    let mut want = Frustum::default();
    set_camera(&mut camera, &mut lens, &global, &mut want, target);
    // The world camera's aspect is its rect's, not its rounded target's.
    let world_size = super::camera_check::world_lens_size(world);
    if let Some(size) = world_size.filter(|_| world.get::<WorldCamera>(v).is_some()) {
        lens.update(size.x, size.y);
        camera.computed.clip_from_view = lens.get_clip_from_view();
        want = lens.compute_frustum(&global);
    }
    let size = |c: &Option<bevy::camera::RenderTargetInfo>| {
        c.as_ref().map(|t| (t.physical_size, t.scale_factor))
    };
    if size(&camera.computed.target_info) != size(&got.target_info)
        || !camera
            .computed
            .clip_from_view
            .abs_diff_eq(got.clip_from_view, 1e-4)
    {
        misses.push(Miss {
            entity: v,
            what: "Camera",
            detail: format!(
                "target {:?} clip {:?}, the pass gives {:?} {:?}",
                got.target_info.map(|t| t.physical_size),
                got.clip_from_view,
                camera.computed.target_info.map(|t| t.physical_size),
                camera.computed.clip_from_view
            ),
        });
    }
    if let Some(got) = world.get::<Frustum>(v) {
        let same = got
            .half_spaces
            .iter()
            .zip(want.half_spaces.iter())
            .all(|(a, b)| a.normal_d().abs_diff_eq(b.normal_d(), 1e-3));
        if !same {
            misses.push(Miss {
                entity: v,
                what: "Frustum",
                detail: "not the view's lens at its pose".into(),
            });
        }
    }
}

/// Each rig whose player a render writer moved: posed again and compared.
fn check_rigs(world: &mut World, players: &[Entity], misses: &mut Vec<Miss>) {
    use benilla_world::rig_anim::{AnimParked, RigPose};
    for &e in players {
        if world.get::<AnimParked>(e).is_some() {
            continue;
        }
        let Some(before) = world.get::<RigPose>(e).map(|p| p.model.clone()) else {
            continue;
        };
        let mut again = e;
        // The animate samples a player written since the scene's.
        if let Some(mut player) = world.get_mut::<benilla_world::rig_anim::AnimPlayer>(again) {
            player.set_changed();
        }
        while let Some(up) = world.get::<ChildOf>(again) {
            again = up.parent();
        }
        benilla_world::rig_anim::animate_trees(world, &[again]);
        let Some(after) = world.get::<RigPose>(e) else {
            continue;
        };
        let same = before.len() == after.model.len()
            && before
                .iter()
                .zip(&after.model)
                .all(|(a, b)| a.abs_diff_eq(*b, 1e-3));
        if !same {
            misses.push(Miss {
                entity: e,
                what: "RigPose",
                detail: "not the pose its player gives".into(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_loop::PostPaint;

    /// A moved node and its child, and whether the writer places them.
    #[derive(Resource, Clone, Copy)]
    struct Moved {
        node: Entity,
        derive: bool,
    }

    /// The check around the render, and `writer` in the render.
    fn app<M>(writer: impl IntoScheduleConfigs<bevy::ecs::system::ScheduleSystem, M>) -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        benilla_world::rig_anim::place_plugin(&mut app);
        crate::game_loop::fixture_paint_tail(
            &mut app,
            &[bevy::transform::TransformSystems::Propagate.intern()],
        );
        install(&mut app);
        app.add_systems(PostUpdate, writer.in_set(PostPaint::Render));
        app
    }

    fn spawn(app: &mut App, derive: bool) {
        let node = app
            .world_mut()
            .spawn((Transform::default(), Visibility::default()))
            .id();
        app.world_mut()
            .spawn((Transform::from_xyz(0.0, 1.0, 0.0), ChildOf(node)));
        app.insert_resource(Moved { node, derive });
        app.update();
    }

    /// The writer moves the node in the render, then places its subtree, or not.
    fn move_node(
        moved: Res<Moved>,
        mut nodes: Query<(&mut Transform, &mut GlobalTransform)>,
        children: Query<&Children>,
    ) {
        let Ok((mut t, mut g)) = nodes.get_mut(moved.node) else {
            return;
        };
        t.translation.x += 5.0;
        if !moved.derive {
            return;
        }
        let at = world_of(None, &t);
        *g = at;
        for c in children.iter_descendants(moved.node) {
            if let Ok((t, mut g)) = nodes.get_mut(c) {
                *g = world_of(Some(&at), &t);
            }
        }
    }

    /// [`move_node`] with the `World`, as an exclusive writer.
    fn move_node_exclusive(world: &mut World) {
        let _ = world.run_system_cached(move_node);
    }

    #[test]
    fn a_render_write_that_places_its_nodes_passes() {
        let mut app = app(move_node);
        spawn(&mut app, true);
        app.update();
        app.update();
    }

    #[test]
    #[should_panic(expected = "GlobalTransform")]
    fn a_render_write_that_leaves_its_nodes_behind_fires() {
        let mut app = app(move_node);
        spawn(&mut app, false);
        app.update();
    }

    #[test]
    fn an_exclusive_render_write_that_places_its_nodes_passes() {
        let mut app = app(move_node_exclusive);
        spawn(&mut app, true);
        app.update();
    }

    #[test]
    #[should_panic(expected = "GlobalTransform")]
    fn an_exclusive_render_write_that_leaves_its_nodes_behind_fires() {
        let mut app = app(move_node_exclusive);
        spawn(&mut app, false);
        app.update();
    }
}
