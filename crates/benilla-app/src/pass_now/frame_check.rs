//! The frame-end check behind [`super`]: a render write into a Bevy pass input that does not also
//! set what the pass derives draws a frame late, and the static write test in `game_loop` cannot
//! see an exclusive system's writes or an entity a writer missed. So, at the end of every frame a
//! test harness runs, each entity whose pass input the render changed has what Bevy's passes
//! derive recomputed and compared, and a mismatch panics, naming the entity and the value.
//!
//! Test-only: a regression guard over the whole suite, with no runtime need.

use bevy::camera::primitives::{Aabb, Frustum};
use bevy::camera::visibility::{
    NoCpuCulling, NoFrustumCulling, RenderLayers, VisibilityClass, VisibleEntities,
};
use bevy::camera::{Camera, Projection, RenderTarget};
use bevy::ecs::change_detection::Tick;
use bevy::ecs::system::SystemChangeTick;
use bevy::math::Affine2;
use bevy::prelude::*;
use bevy::ui::{ComputedNode, UiGlobalTransform};

use super::{frame_camera, frustum_of, inherited, propagated, sees, target_info, Seen, View};

/// The change tick between the scene and the render.
#[derive(Resource, Default)]
pub(crate) struct PassesDone(Tick);

/// Installs the check: the marker between the scene and the render (a write before it reaches the
/// passes, which run around the render), and the check in `Last`, after every `PostUpdate` writer
/// and pass and before the draw extracts.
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

/// What one late write left wrong.
struct Miss {
    entity: Entity,
    what: &'static str,
    detail: String,
}

/// Recomputes, for every entity whose pass input changed after [`PassesDone`], what the passes
/// derive from it, and panics on a mismatch: a pass that ran after the write leaves them equal.
pub(crate) fn check_frame(world: &mut World) {
    let Some(since) = world.get_resource::<PassesDone>().map(|d| d.0) else {
        return;
    };
    let now = world.read_change_tick();
    let late = |t: Tick| t.is_newer_than(since, now);
    let mut misses = Vec::new();

    let moved = changed::<Transform>(world, late);
    let shown = changed::<Visibility>(world, late);
    for &e in &moved {
        check_transforms(world, e, &mut misses);
    }
    for &e in &shown {
        check_flags(world, e, &mut misses);
    }
    let mut subjects: Vec<Entity> = Vec::new();
    for &e in moved.iter().chain(&shown) {
        subtree(world, e, &mut subjects);
    }
    subjects.sort();
    subjects.dedup();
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
    check_subjects(world, &subjects, &views, &mut misses);
    let restyled = changed::<Node>(world, late);
    check_nodes(world, &restyled, &mut misses);
    let posed = changed::<AnimationPlayer>(world, late);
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
        "render writes that left what Bevy's passes derive a frame late:\n{}",
        lines.join("\n")
    );
}

/// The entities whose `T` changed after the passes.
fn changed<T: Component>(world: &mut World, late: impl Fn(Tick) -> bool) -> Vec<Entity> {
    let mut q = world.query::<(Entity, Ref<T>)>();
    q.iter(world)
        .filter(|(_, r)| late(r.last_changed()))
        .map(|(e, _)| e)
        .collect()
}

/// `root` and every entity under it.
fn subtree(world: &World, root: Entity, out: &mut Vec<Entity>) {
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        out.push(e);
        if let Some(children) = world.get::<Children>(e) {
            stack.extend(children.iter());
        }
    }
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

/// A card the scene faces after propagation (`benilla_world::billboard`), whose frame is not the
/// pass's.
fn faced(world: &World, e: Entity) -> bool {
    world
        .get::<benilla_world::billboard::BillboardCard>(e)
        .is_some()
}

/// Bevy's transform propagation over `root`'s subtree, from its parent's frame.
fn check_transforms(world: &World, root: Entity, misses: &mut Vec<Miss>) {
    let parent = world
        .get::<ChildOf>(root)
        .and_then(|c| world.get::<GlobalTransform>(c.parent()))
        .copied();
    let mut stack = vec![(root, parent)];
    while let Some((e, parent)) = stack.pop() {
        if faced(world, e) {
            continue;
        }
        let want = world
            .get::<Transform>(e)
            .map(|t| propagated(parent.as_ref(), t));
        if let (Some(want), Some(got)) = (want, world.get::<GlobalTransform>(e)) {
            if !near(&want, got) {
                misses.push(Miss {
                    entity: e,
                    what: "GlobalTransform",
                    detail: format!(
                        "{:?}, the pass gives {:?}",
                        got.to_scale_rotation_translation(),
                        want.to_scale_rotation_translation()
                    ),
                });
            }
        }
        if let Some(children) = world.get::<Children>(e) {
            let next = want.or(parent);
            stack.extend(children.iter().map(|c| (c, next)));
        }
    }
}

/// Bevy's visibility propagation over `root`'s subtree, from its parent's flag.
fn check_flags(world: &World, root: Entity, misses: &mut Vec<Miss>) {
    let parent = world
        .get::<ChildOf>(root)
        .and_then(|c| world.get::<InheritedVisibility>(c.parent()))
        .copied();
    let mut stack = vec![(root, parent)];
    while let Some((e, parent)) = stack.pop() {
        let want = world.get::<Visibility>(e).map(|v| inherited(v, parent));
        if let (Some(want), Some(got)) = (want, world.get::<InheritedVisibility>(e)) {
            if want != *got {
                misses.push(Miss {
                    entity: e,
                    what: "InheritedVisibility",
                    detail: format!("{}, the pass gives {}", got.get(), want.get()),
                });
            }
        }
        if let Some(children) = world.get::<Children>(e) {
            let next = want.or(parent);
            stack.extend(children.iter().map(|c| (c, next)));
        }
    }
}

/// Bevy's camera and frustum passes and its visibility check for one view a writer moved.
fn check_view(world: &mut World, v: Entity, misses: &mut Vec<Miss>) {
    let Some((mut camera, mut lens)) = world
        .get::<Camera>(v)
        .cloned()
        .zip(world.get::<Projection>(v).cloned())
    else {
        return;
    };
    let target = world.get::<RenderTarget>(v).and_then(|t| {
        world
            .get_resource::<Assets<Image>>()
            .and_then(|images| target_info(t, images))
    });
    let got = camera.computed.clone();
    frame_camera(&mut camera, &mut lens, target);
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
    let Some(global) = world.get::<GlobalTransform>(v).copied() else {
        return;
    };
    let want = frustum_of(&lens, &global);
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
    let Some(frustum) = world.get::<Frustum>(v).cloned() else {
        return;
    };
    if !camera.is_active {
        return;
    }
    let layers = world.get::<RenderLayers>(v).cloned();
    let view = View {
        frustum: &frustum,
        layers: layers.as_ref(),
        no_cpu_culling: world.get::<NoCpuCulling>(v).is_some(),
    };
    let mut want: Vec<Entity> = seen_by(world, &view);
    want.sort();
    let mut got: Vec<Entity> = world
        .get::<VisibleEntities>(v)
        .map(|s| s.entities.values().flatten().copied().collect())
        .unwrap_or_default();
    got.sort();
    got.dedup();
    if want != got {
        let extra: Vec<_> = got.iter().filter(|e| !want.contains(e)).collect();
        let missing: Vec<_> = want.iter().filter(|e| !got.contains(e)).collect();
        misses.push(Miss {
            entity: v,
            what: "VisibleEntities",
            detail: format!("holds {extra:?} it does not see, lacks {missing:?} it sees"),
        });
    }
}

/// The subjects `view` sees, as Bevy's visibility check finds them.
fn seen_by(world: &mut World, view: &View) -> Vec<Entity> {
    let mut q = world.query_filtered::<(
        Entity,
        &InheritedVisibility,
        &VisibilityClass,
        Option<&RenderLayers>,
        Option<&Aabb>,
        &GlobalTransform,
        Has<NoFrustumCulling>,
    ), Without<Camera>>();
    q.iter(world)
        .filter(|(_, flag, class, layers, aabb, global, no_cull)| {
            !class.is_empty()
                && sees(
                    view,
                    &Seen {
                        inherited: flag.get(),
                        layers: *layers,
                        aabb: *aabb,
                        global,
                        no_frustum_culling: *no_cull,
                    },
                )
        })
        .map(|(e, ..)| e)
        .collect()
}

/// Bevy's visibility check for each subject a writer moved or toggled, in every active view the
/// check above did not already redo.
fn check_subjects(
    world: &mut World,
    subjects: &[Entity],
    redone: &[Entity],
    misses: &mut Vec<Miss>,
) {
    let mut q = world.query::<(
        Entity,
        &Camera,
        &Frustum,
        Option<&RenderLayers>,
        Has<NoCpuCulling>,
        &VisibleEntities,
    )>();
    for (v, camera, frustum, layers, no_cull, visible) in q.iter(world) {
        if !camera.is_active || redone.contains(&v) {
            continue;
        }
        let view = View {
            frustum,
            layers,
            no_cpu_culling: no_cull,
        };
        for &e in subjects {
            let (Some(flag), Some(class), Some(global)) = (
                world.get::<InheritedVisibility>(e),
                world.get::<VisibilityClass>(e),
                world.get::<GlobalTransform>(e),
            ) else {
                continue;
            };
            if class.is_empty() || faced(world, e) {
                continue;
            }
            let want = sees(
                &view,
                &Seen {
                    inherited: flag.get(),
                    layers: world.get::<RenderLayers>(e),
                    aabb: world.get::<Aabb>(e),
                    global,
                    no_frustum_culling: world.get::<NoFrustumCulling>(e).is_some(),
                },
            );
            let got = visible.entities.values().flatten().any(|x| *x == e);
            if want != got {
                misses.push(Miss {
                    entity: e,
                    what: "VisibleEntities",
                    detail: format!("view {v} holds it: {got}, the check says {want}"),
                });
            }
        }
    }
}

/// Bevy's UI layout for each root whose tree holds a node a writer restyled: the tree laid out
/// again and every node's size and place compared. The loading tip's text-sized node is the one
/// accepted exception (`game_tip`): only bevy_ui's text measure sizes it, a frame late.
fn check_nodes(world: &mut World, restyled: &[Entity], misses: &mut Vec<Miss>) {
    let tip = |world: &World, mut e: Entity| loop {
        if world.get::<crate::loading_screen::LoadingTip>(e).is_some() {
            return true;
        }
        match world.get::<ChildOf>(e) {
            Some(p) => e = p.parent(),
            None => return false,
        }
    };
    let mut roots: Vec<(Entity, Vec<Entity>)> = Vec::new();
    for &e in restyled {
        if tip(world, e) || world.get::<ComputedNode>(e).is_none() {
            continue;
        }
        let mut root = e;
        while let Some(p) = world.get::<ChildOf>(root) {
            if world.get::<Node>(p.parent()).is_none() {
                break;
            }
            root = p.parent();
        }
        match roots.iter_mut().find(|(r, _)| *r == root) {
            Some((_, moved)) => moved.push(e),
            None => roots.push((root, vec![e])),
        }
    }
    for (root, moved) in roots {
        let mut tree = Vec::new();
        subtree(world, root, &mut tree);
        let before: Vec<(Entity, Vec2, Affine2)> = tree
            .iter()
            .filter(|&&e| !tip(world, e))
            .filter_map(|&e| {
                Some((
                    e,
                    world.get::<ComputedNode>(e)?.size(),
                    **world.get::<UiGlobalTransform>(e)?,
                ))
            })
            .collect();
        let mut state =
            bevy::ecs::system::SystemState::<super::UiNow<'static, 'static>>::new(world);
        state.get_mut(world).lay_out(root, &moved, &[]);
        state.apply(world);
        for (e, size, at) in before {
            let (Some(n), Some(g)) = (
                world.get::<ComputedNode>(e),
                world.get::<UiGlobalTransform>(e),
            ) else {
                continue;
            };
            if !n.size().abs_diff_eq(size, 0.5) || !g.abs_diff_eq(at, 0.5) {
                misses.push(Miss {
                    entity: e,
                    what: "ComputedNode",
                    detail: format!(
                        "size {size:?} at {:?}, the layout gives {:?} at {:?}",
                        at.translation,
                        n.size(),
                        g.translation
                    ),
                });
            }
        }
    }
}

/// The rig passes for each rig whose player a writer moved: posed again and compared.
fn check_rigs(world: &mut World, players: &[Entity], misses: &mut Vec<Miss>) {
    use benilla_world::rig_anim::{AnimParked, RigPose};
    for &e in players {
        if world.get::<AnimParked>(e).is_some() {
            continue;
        }
        let Some(before) = world.get::<RigPose>(e).map(|p| p.model.clone()) else {
            continue;
        };
        benilla_world::rig_anim::repose_now(world, &[e]);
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

    /// A moved node and its child, and whether the writer sets what the transform pass derives.
    #[derive(Resource, Clone, Copy)]
    struct Moved {
        node: Entity,
        derive: bool,
    }

    /// Bevy's propagation in the scene, the check around the render, and `writer` in the render.
    fn app<M>(writer: impl IntoScheduleConfigs<bevy::ecs::system::ScheduleSystem, M>) -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::transform::TransformPlugin));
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

    /// The writer moves the node after the passes, then sets its subtree's frames, or not.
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
        let at = propagated(None, &t);
        *g = at;
        for c in children.iter_descendants(moved.node) {
            if let Ok((t, mut g)) = nodes.get_mut(c) {
                *g = propagated(Some(&at), &t);
            }
        }
    }

    /// [`move_node`] with the `World`, as an exclusive writer.
    fn move_node_exclusive(world: &mut World) {
        let _ = world.run_system_cached(move_node);
    }

    #[test]
    fn a_render_write_that_sets_what_the_pass_derives_passes() {
        let mut app = app(move_node);
        spawn(&mut app, true);
        app.update();
        app.update();
    }

    #[test]
    #[should_panic(expected = "GlobalTransform")]
    fn a_render_write_that_leaves_the_derived_frame_fires() {
        let mut app = app(move_node);
        spawn(&mut app, false);
        app.update();
    }

    #[test]
    fn an_exclusive_render_write_that_sets_what_the_pass_derives_passes() {
        let mut app = app(move_node_exclusive);
        spawn(&mut app, true);
        app.update();
    }

    #[test]
    #[should_panic(expected = "GlobalTransform")]
    fn an_exclusive_render_write_that_leaves_the_derived_frame_fires() {
        let mut app = app(move_node_exclusive);
        spawn(&mut app, false);
        app.update();
    }

    /// A flag hidden after the passes without its inherited flag.
    #[test]
    #[should_panic(expected = "InheritedVisibility")]
    fn a_render_hide_that_leaves_the_inherited_flag_fires() {
        let mut app = app(|moved: Res<Moved>, mut v: Query<&mut Visibility>| {
            if let Ok(mut v) = v.get_mut(moved.node) {
                *v = Visibility::Hidden;
            }
        });
        app.add_plugins((
            AssetPlugin::default(),
            bevy::camera::visibility::VisibilityPlugin,
        ));
        app.init_asset::<Mesh>();
        crate::game_loop::fixture_paint_tail(
            &mut app,
            &[bevy::camera::visibility::VisibilitySystems::VisibilityPropagate.intern()],
        );
        spawn(&mut app, true);
        app.update();
    }
}
