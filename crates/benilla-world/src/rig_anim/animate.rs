//! The scene's animate over posed rigs: each model's place from its parent's, its bone chain, its
//! skin rows and what hangs on its bones, parents first, on the caller and one worker.
//!
//! 12340 takes every second linked model on its worker thread and the others on the caller
//! (`0x81ce70`, `0x821b21`), and a model's own animate reaches the models attached to it
//! (`0x82e550` at `0x830956`), once a frame by the scene's stamp (`0x82f10d`). Here the two share
//! each step, as a model reads no other but the one it hangs on: the trees whose root moved are
//! placed first, then the listed rigs by how many bones their frame hangs from, each step joined
//! before the next, so a parent stands before what hangs on it and no node is written twice.

use benilla_assets::ModelAnimations;
use bevy::ecs::change_detection::Tick;
use bevy::ecs::system::{SystemChangeTick, SystemParam};
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::prelude::*;
use bevy::tasks::ComputeTaskPool;
use bevy::utils::Parallel;

use super::compose::{compose_worlds_from, shift, ComposedChunk};
use super::cost::{Meter, RigCost, Work};
use super::place::MovedModels;
use super::player::{AnimClock, AnimPlayer};
use super::pose::pose_one;
use super::{AnimParked, RigAnchor, RigFrame, RigPose};
use crate::rig_palette::{RigPalettes, RigSkin};
use crate::rig_rider::RigRider;
use crate::view::WorldCamera;

/// The camera's forward, right and up, which the billboard bones face.
type Facing = Option<(Vec3, Vec3, Vec3)>;

/// Rigs or trees the caller takes alone, ahead of waking the worker.
const ALONE: usize = 16;

pub(super) type Rig = (
    Entity,
    &'static mut RigPose,
    Option<&'static RigSkin>,
    Has<AnimParked>,
    Has<RigRider>,
);

type Node = (
    &'static Transform,
    &'static mut GlobalTransform,
    Option<&'static Children>,
    Has<RigPose>,
    Option<&'static RigFrame>,
);

type Anchor = (
    &'static mut Transform,
    &'static mut GlobalTransform,
    Option<&'static Children>,
);

type Anchors<'w, 's> = Query<'w, 's, Anchor, With<RigAnchor>>;
type Nodes<'w, 's> = Query<'w, 's, Node, Without<RigAnchor>>;

/// One task's output and scratch, kept across frames.
#[derive(Default)]
struct Lane {
    composed: ComposedChunk,
    /// Rigs whose frame this lane placed, for the next step.
    found: Vec<Entity>,
    stack: Vec<(Entity, GlobalTransform)>,
    work: Work,
}

/// The animate's reach: every posed rig, every node under one, and the skin rows.
#[derive(SystemParam)]
pub(super) struct Animate<'w, 's> {
    cam: Query<'w, 's, Entity, With<WorldCamera>>,
    rigs: Query<'w, 's, Rig>,
    nodes: Nodes<'w, 's>,
    anchors: Anchors<'w, 's>,
    parents: Query<'w, 's, &'static ChildOf>,
    seats: Query<'w, 's, (&'static RigAnchor, &'static ChildOf)>,
    ibps: Res<'w, Assets<SkinnedMeshInverseBindposes>>,
    palettes: ResMut<'w, RigPalettes>,
    lanes: Local<'s, Parallel<Lane>>,
    /// The listed rigs whose frame hangs from no bone.
    listed: Local<'s, Vec<Entity>>,
    /// The rigs of the step at hand.
    due: Local<'s, Vec<Entity>>,
}

/// What every task of one animate reads, and the nodes it writes.
pub(super) struct Pass<'a, 'w, 's> {
    cam: Facing,
    ibps: &'a Assets<SkinnedMeshInverseBindposes>,
    nodes: &'a Nodes<'w, 's>,
    anchors: &'a Anchors<'w, 's>,
    parents: &'a Query<'w, 's, &'static ChildOf>,
    seats: &'a Query<'w, 's, (&'static RigAnchor, &'static ChildOf)>,
    /// Whether [`Self::rig`] walks under every seated anchor, moved or not: a pane's paint poses
    /// what hangs on its models every time, as 12340 animates each attached model whose point is
    /// set whether or not its bone moved (`0x82e608`, `0x82e6fd`). The scene's own
    /// animate walks only under moved anchors: it samples every unparked rig on its own step.
    every_seat: bool,
}

impl Pass<'_, '_, '_> {
    /// How many bones `frame` hangs from, one on another: the step its rig is posed in.
    fn depth(&self, frame: Entity) -> usize {
        std::iter::successors(Some(frame), |&e| {
            self.parents.get(e).ok().map(ChildOf::parent)
        })
        .filter(|&e| self.anchors.contains(e))
        .count()
    }

    fn frame(&self, e: Entity) -> Option<GlobalTransform> {
        match self.nodes.get(e) {
            Ok((_, global, ..)) => Some(*global),
            Err(_) => self.anchors.get(e).ok().map(|(_, global, ..)| *global),
        }
    }

    /// The nodes [`Self::tree`] places under `e`.
    pub(super) fn parts(&self, e: Entity) -> usize {
        let children = match self.nodes.get(e) {
            Ok((_, _, children, ..)) => children,
            Err(_) => self.anchors.get(e).ok().and_then(|(.., children)| children),
        };
        children
            .into_iter()
            .flatten()
            .filter(|&&c| self.nodes.contains(c))
            .map(|&c| 1 + self.parts(c))
            .sum()
    }

    /// Whether `holder`'s rig seats `anchor`: an anchor is seated by the one rig it names, under
    /// that rig's frame.
    pub(super) fn seats(&self, holder: Entity, rig: &RigPose, anchor: Entity) -> bool {
        self.seats
            .get(anchor)
            .is_ok_and(|(of, up)| of.rig == holder && up.parent() == rig.joints_root)
    }

    /// Places `root` and its tree.
    ///
    /// # Safety
    /// No other task may reach `root`'s tree, nor read it, during the call.
    unsafe fn root(&self, root: Entity, lane: &mut Lane) {
        let Ok((local, mut global, children, rig, _)) = (unsafe { self.nodes.get_unchecked(root) })
        else {
            return;
        };
        let parent = self.parents.get(root).ok().map(ChildOf::parent);
        let world = super::world_of(parent.and_then(|p| self.frame(p)).as_ref(), local);
        global.set_if_neq(world);
        lane.work.trees += 1;
        if rig {
            lane.found.push(root);
        }
        unsafe { self.tree(children, world, lane) };
    }

    /// Places what hangs under a node that stands at `world`, down to the next rig's anchors,
    /// which that rig seats, and notes the rigs it meets.
    ///
    /// # Safety
    /// No other task may reach the nodes under this one, nor read them, during the call.
    unsafe fn tree(&self, children: Option<&Children>, world: GlobalTransform, lane: &mut Lane) {
        let Some(children) = children else { return };
        lane.stack.extend(children.iter().map(|c| (c, world)));
        while let Some((e, parent)) = lane.stack.pop() {
            // SAFETY: a node has one parent, so this walk alone reaches it, once.
            let Ok((local, mut global, children, rig, frame)) =
                (unsafe { self.nodes.get_unchecked(e) })
            else {
                continue;
            };
            let world = super::world_of(Some(&parent), local);
            global.set_if_neq(world);
            lane.work.parts += 1;
            if rig {
                lane.found.push(e);
            }
            if let Some(frame) = frame {
                lane.found.push(frame.0);
            }
            if let Some(children) = children {
                lane.stack.extend(children.iter().map(|c| (c, world)));
            }
        }
    }

    /// Poses `holder`'s bones on its frame: the chain, the rows, the anchors and what hangs on
    /// them. 12340 animates only the models its culls listed (`0x821b6e`, unlinked at `0x823f5c`)
    /// and sets one it does not list only its place (`0x79358a`); a `held` one here keeps its pose
    /// and rows alike, but its anchors follow the frame, since the sounds, picks and names on them
    /// read where they stand.
    ///
    /// # Safety
    /// The rig's frame may not be written, and no other task may pose this rig, during the call.
    unsafe fn rig(
        &self,
        holder: Entity,
        rig: &mut RigPose,
        skin: Option<&RigSkin>,
        held: bool,
        lane: &mut Lane,
    ) {
        let frame = self.frame(rig.joints_root);
        let posed = rig.pose_dirty && !held;
        if posed {
            rig.compose();
            rig.pose_dirty = false;
        }
        let Some(frame) = frame else { return };
        let before = lane.work.parts;
        let mut worlds = None;
        if !held {
            rig.last_root = Some(frame.affine());
            if skin.is_some() || rig.has_special {
                // A frame's rig faces its frame's camera, the world's the world's.
                let cam = rig
                    .view
                    .map_or(self.cam, |view| view_facing(view, self.nodes));
                worlds = Some(compose_worlds_from(
                    rig,
                    skin,
                    frame,
                    self.ibps,
                    cam,
                    &mut lane.composed,
                ));
            }
        }
        for &(bone, anchor) in &rig.anchors {
            let bone = usize::from(bone);
            let Some(model) = rig.model.get(bone) else {
                continue;
            };
            if !self.seats(holder, rig, anchor) {
                continue;
            }
            // SAFETY: by the check above no other rig reaches this anchor.
            let Ok((mut seat, mut global, children)) =
                (unsafe { self.anchors.get_unchecked(anchor) })
            else {
                continue;
            };
            if posed {
                let (scale, rotation, translation) = model.to_scale_rotation_translation();
                seat.set_if_neq(Transform {
                    translation,
                    rotation,
                    scale,
                });
            }
            // A bone facing the camera or rebuilt from the model's root stands where the chain put
            // it, not at its parent's product.
            let world = worlds
                .as_ref()
                .filter(|w| lane.composed.touched[w.bones.start + bone])
                .map_or_else(
                    || super::world_of(Some(&frame), &seat),
                    |w| shift(lane.composed.worlds[w.bones.start + bone], w.origin),
                );
            lane.work.parts += 1;
            if global.set_if_neq(world) || self.every_seat {
                // SAFETY: the anchor is this rig's alone, and so is what hangs under it.
                unsafe { self.tree(children, world, lane) };
            }
        }
        if held {
            lane.work.followed += 1;
            lane.work.trailing += lane.work.parts - before;
        } else {
            lane.work.posed += 1;
        }
        if let Some(worlds) = worlds.filter(|w| w.rows.is_some()) {
            lane.composed.rigs.push((holder, worlds));
        }
    }
}

/// The world camera's facing, set by its own step ahead of the scene (`0x821a90`).
fn facing(cam: &Query<Entity, With<WorldCamera>>, nodes: &Nodes) -> Facing {
    view_facing(cam.single().ok()?, nodes)
}

/// The facing of the camera `view`, as it stands this frame.
fn view_facing(view: Entity, nodes: &Nodes) -> Facing {
    let (_, global, ..) = nodes.get(view).ok()?;
    Some((*global.forward(), *global.right(), *global.up()))
}

/// The lane's posed rows into the shared palette: a copy a rig, the one part no task can share.
fn write_rows<'a>(
    lane: &mut Lane,
    palettes: &mut RigPalettes,
    skin: impl Fn(Entity) -> Option<&'a RigSkin>,
) {
    let posed = &lane.composed;
    for (holder, worlds) in &posed.rigs {
        if let (Some(skin), Some(rows)) = (skin(*holder), worlds.rows.clone()) {
            palettes.write_rig_rows(skin, &posed.rows[rows], worlds.origin);
        }
    }
    lane.composed.clear();
}

/// Runs `f` over `items`, every second one on a worker (`0x81ce86`) and the others here
/// (`0x821b53`-`0x821b5f`), each thread with its lane.
fn share(items: &[Entity], lanes: &Parallel<Lane>, f: impl Fn(Entity, &mut Lane) + Sync) {
    let run = |first: usize, step: usize| {
        let lane = &mut *lanes.borrow_local_mut();
        let mine = items.iter().skip(first).step_by(step);
        mine.for_each(|&e| f(e, lane));
    };
    if items.len() <= ALONE {
        run(0, 1);
        return;
    }
    ComputeTaskPool::get().scope(|scope| {
        let run = &run;
        scope.spawn(async move { run(1, 2) });
        run(0, 2);
    });
}

/// `list` with each entity once.
fn once(list: &mut Vec<Entity>) {
    list.sort_unstable();
    list.dedup();
}

/// Poses the scene's models: the trees whose root moved, then every listed rig (`0x821b6e`),
/// parents first.
pub(super) fn animate_models(
    mut scene: Animate,
    mut moved: ResMut<MovedModels>,
    ticks: SystemChangeTick,
    mut animated: ResMut<Animated>,
    mut meter: Meter,
) {
    animated.0 = ticks.this_run();
    let started = meter.cost.on.then(std::time::Instant::now);
    let Animate {
        cam,
        rigs,
        nodes,
        anchors,
        parents,
        seats,
        ibps,
        palettes,
        lanes,
        listed,
        due,
    } = &mut scene;
    let cam = facing(cam, nodes);
    let pass = Pass {
        cam,
        ibps,
        nodes,
        anchors,
        parents,
        seats,
        every_seat: false,
    };
    for root in &mut moved.roots {
        while let Ok(up) = parents.get(*root) {
            *root = up.parent();
        }
    }
    once(&mut moved.roots);
    // SAFETY: each root is taken once and has no parent, so its tree is its task's alone.
    share(&moved.roots, lanes, |root, lane| unsafe {
        pass.root(root, lane);
    });
    for (holder, rig, _, parked, _) in rigs.iter() {
        if parked || rig.unlinked {
            continue;
        }
        if pass.depth(rig.joints_root) > 0 {
            due.push(holder);
        } else {
            listed.push(holder);
        }
    }
    {
        let rigs = &*rigs;
        share(listed, lanes, |holder, lane| {
            // SAFETY: the walk above names each rig once, and only nodes under an anchor are
            // written, which no frame of this step is.
            if let Ok((holder, mut rig, skin, _, rider)) = unsafe { rigs.get_unchecked(holder) } {
                unsafe { pass.rig(holder, &mut rig, skin.filter(|_| !rider), false, lane) };
            }
        });
    }
    listed.clear();
    due.append(&mut moved.rigs);
    for step in 0.. {
        for lane in lanes.iter_mut() {
            due.append(&mut lane.found);
        }
        if due.is_empty() {
            break;
        }
        once(due);
        let rigs = &*rigs;
        share(due, lanes, |holder, lane| {
            // SAFETY: `once` leaves each holder to one task.
            let Ok((holder, mut rig, skin, parked, rider)) =
                (unsafe { rigs.get_unchecked(holder) })
            else {
                return;
            };
            let held = parked || rig.unlinked;
            match pass.depth(rig.joints_root).cmp(&step) {
                std::cmp::Ordering::Less => {}
                // Posed above: once a frame, as by the scene's stamp (`0x82f10d`).
                std::cmp::Ordering::Equal if step == 0 && !held => {}
                // SAFETY: this step reads frames under `step` anchors and writes only nodes under
                // one more.
                std::cmp::Ordering::Equal => unsafe {
                    pass.rig(holder, &mut rig, skin.filter(|_| !rider), held, lane);
                },
                std::cmp::Ordering::Greater => lane.found.push(holder),
            }
        });
        due.clear();
    }
    for lane in lanes.iter_mut() {
        write_rows(lane, palettes, |holder| rigs.get(holder).ok()?.2);
    }
    if let Some(started) = started {
        let ms = started.elapsed().as_secs_f32() * 1000.0;
        meter.count(&pass, rigs, &moved, lanes.iter_mut().map(|lane| lane.work));
        eprintln!("[rig-finalize] {} ms={ms:.3}", meter.cost.last);
    }
    for lane in lanes.iter_mut() {
        lane.work = Work::default();
    }
    moved.roots.clear();
    moved.was.clear();
}

/// What a rig's sampling reads.
type Sampled = (Ref<'static, AnimPlayer>, &'static ModelAnimations);

/// When the scene's animate last ran: a player written since holds a pose it has not sampled.
#[derive(Resource, Default)]
pub(super) struct Animated(Tick);

/// A pane's own animate: 12340 animates a model frame's scene in the frame's paint (`0x821a20` at
/// `0x95ff39`), after the script moved its models. Here the scene's animate samples a pane's rigs
/// with the world's, for their emitters, so the paint samples again only one it wrote since. A
/// caller that holds the players mutably takes this in a `ParamSet` with them.
#[derive(SystemParam)]
pub struct PaneAnimate<'w, 's> {
    scene: Animate<'w, 's>,
    animated: Res<'w, Animated>,
    clock: Option<Res<'w, AnimClock>>,
    ticks: SystemChangeTick,
    players: Query<'w, 's, Sampled, Without<AnimParked>>,
    /// A standing frame scene's rigs pose at the time it stood ([`super::SceneStopped`]).
    stops: Query<'w, 's, &'static super::SceneStopped>,
    /// When each rig's skin was put on: one put on since the scene's animate has no rows yet.
    skins: Query<'w, 's, Ref<'static, RigSkin>>,
}

impl PaneAnimate<'_, '_> {
    /// Samples and poses the trees under `roots`.
    pub fn trees(&mut self, roots: &[Entity]) {
        let Self {
            scene,
            animated,
            clock,
            ticks,
            players,
            stops,
            skins,
        } = self;
        let now_ms = clock.as_ref().map_or(0, |c| c.now_ms);
        let written = |player: &Ref<AnimPlayer>| {
            player
                .last_changed()
                .is_newer_than(animated.0, ticks.this_run())
        };
        let Animate {
            cam,
            rigs,
            nodes,
            anchors,
            parents,
            seats,
            ibps,
            palettes,
            lanes,
            due,
            ..
        } = scene;
        let pass = Pass {
            cam: facing(cam, nodes),
            ibps,
            nodes,
            anchors,
            parents,
            seats,
            every_seat: true,
        };
        let lane = &mut *lanes.borrow_local_mut();
        for &root in roots {
            // SAFETY: one thread, and no reference outlives a call.
            unsafe { pass.root(root, lane) };
        }
        for step in 0.. {
            due.append(&mut lane.found);
            if due.is_empty() {
                break;
            }
            once(due);
            for holder in due.drain(..) {
                let Ok((_, mut rig, skin, parked, rider)) = rigs.get_mut(holder) else {
                    continue;
                };
                if pass.depth(rig.joints_root) > step {
                    lane.found.push(holder);
                    continue;
                }
                if let Some((player, anims)) = players.get(holder).ok().filter(|(p, ..)| written(p))
                {
                    let at = stops.get(holder).map_or(now_ms, |s| s.since_ms());
                    pose_one(&player, anims, at, &mut rig);
                }
                let held = parked || rig.unlinked;
                // A rig whose bones and frame are those of the last animate that posed it holds
                // the rows that animate wrote, so its bones are not composed again: the paint
                // walks under every seat to reach the rigs that changed, and leaves the rest as
                // they stand. A bone that faces the camera or is rebuilt from the model's root is
                // composed every time, and so is a rig whose skin was put on since the scene's
                // animate, which may have posed it without one.
                let kept = !held
                    && !rig.pose_dirty
                    && !rig.has_special
                    && rig.last_root.is_some()
                    && rig.last_root == pass.frame(rig.joints_root).map(|f| f.affine())
                    && skins.get(holder).ok().is_none_or(|s| {
                        !s.last_changed().is_newer_than(animated.0, ticks.this_run())
                    });
                // SAFETY: as above.
                unsafe {
                    pass.rig(
                        holder,
                        &mut rig,
                        skin.filter(|_| !rider && !kept),
                        held,
                        lane,
                    );
                };
            }
        }
        write_rows(lane, palettes, |holder| rigs.get(holder).ok()?.2);
        lane.work = Work::default();
    }
}

/// What an animate reads and writes besides the models.
pub(super) fn init(app: &mut App) {
    app.init_resource::<Animated>()
        .init_resource::<RigCost>()
        .init_resource::<RigPalettes>()
        .init_resource::<Assets<SkinnedMeshInverseBindposes>>();
}

/// The animate, past the pose post-passes.
pub(super) fn plugin(app: &mut App) {
    app.add_systems(
        PostUpdate,
        animate_models
            // The scene render's animate (`0x821a20` at `0x79ac13`).
            .in_set(crate::schedule::WorldWork::Scene)
            .in_set(bevy::transform::TransformSystems::Propagate)
            .after(super::PosePost),
    );
}

#[cfg(test)]
mod tests {
    use benilla_assets::{ModelJoint, ModelSkeleton};
    use benilla_formats::{BillboardKind, ParentArm, ParentBasis};

    use super::super::cost::Tally;
    use super::*;
    use crate::rig_anim::SceneMover;
    use crate::scene_list::SceneAnimLinked;

    fn joint(parent: i16, at: Vec3) -> ModelJoint {
        ModelJoint {
            parent,
            local_translation: at,
            billboard: None,
            parent_arm: None,
        }
    }

    fn skeleton(joints: Vec<ModelJoint>) -> ModelSkeleton {
        ModelSkeleton {
            joints,
            spine_bone: None,
            head_bone: None,
            wheel_bones: [None; 8],
        }
    }

    /// The place and animate systems alone, on real worker threads.
    fn app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        crate::rig_anim::place_plugin(&mut app);
        plugin(&mut app);
        app
    }

    fn at(x: f32, y: f32, z: f32) -> Transform {
        Transform::from_xyz(x, y, z)
    }

    /// A rig on `holder`, its bones under `frame`, with an anchor on each of `bones`.
    fn rig(
        app: &mut App,
        holder: Entity,
        frame: Entity,
        sk: &ModelSkeleton,
        bones: &[u16],
    ) -> Vec<Entity> {
        let mut pose = RigPose::new(frame, sk);
        let anchors = bones
            .iter()
            .map(|&b| {
                pose.anchor_for(&mut app.world_mut().commands(), holder, b)
                    .unwrap()
            })
            .collect();
        app.world_mut().flush();
        app.world_mut().entity_mut(holder).insert(pose);
        if frame != holder {
            app.world_mut().entity_mut(frame).insert(RigFrame(holder));
        }
        anchors
    }

    fn global(app: &App, e: Entity) -> GlobalTransform {
        *app.world().get::<GlobalTransform>(e).unwrap()
    }

    /// Every node stands at its parent chain's product.
    #[track_caller]
    fn stands(app: &mut App, what: &str) {
        let world = app.world_mut();
        let mut nodes = world.query::<(Entity, &Transform, &GlobalTransform, Option<&ChildOf>)>();
        for (e, local, got, parent) in nodes.iter(world) {
            let parent = parent.and_then(|p| world.get::<GlobalTransform>(p.parent()));
            let want = super::super::world_of(parent, local);
            assert!(
                want.affine().abs_diff_eq(got.affine(), 1e-3),
                "{what}: {e} stands at {:?}, its chain gives {:?}",
                got.translation(),
                want.translation()
            );
        }
    }

    /// A rider on a mount's saddle bone, a weapon on the rider's hand bone, an effect on the
    /// weapon's bone.
    struct Mounted {
        rider: Entity,
        mount: Entity,
        saddle: Entity,
        seat: Entity,
        weapon: Entity,
        effect: Entity,
    }

    fn mounted(app: &mut App, sk: &ModelSkeleton) -> Mounted {
        let world = app.world_mut();
        let rider = world.spawn((SceneMover, at(10.0, 0.0, 0.0))).id();
        let mount = world.spawn((at(0.0, 2.0, 0.0), ChildOf(rider))).id();
        world.spawn((at(0.0, 0.0, 1.0), ChildOf(mount)));
        let saddle = rig(app, mount, mount, sk, &[1])[0];
        let seat = app
            .world_mut()
            .spawn((at(0.0, 0.5, 0.0), ChildOf(saddle)))
            .id();
        let hand = rig(app, rider, seat, sk, &[1])[0];
        let weapon = app
            .world_mut()
            .spawn((at(0.1, 0.0, 0.0), ChildOf(hand)))
            .id();
        let tip = rig(app, weapon, weapon, sk, &[0])[0];
        let effect = app
            .world_mut()
            .spawn((at(0.0, 0.0, 0.2), ChildOf(tip)))
            .id();
        Mounted {
            rider,
            mount,
            saddle,
            seat,
            weapon,
            effect,
        }
    }

    fn turn(app: &mut App, holder: Entity, bone: usize, by: f32) {
        let mut pose = app.world_mut().get_mut::<RigPose>(holder).unwrap();
        pose.locals[bone].rotation = Quat::from_rotation_z(by);
        pose.pose_dirty = true;
    }

    /// What hangs on a bone stands on it in the frame it is made, the bone turns, its root moves,
    /// it is seated elsewhere, or both a bone and the bone above it turn.
    #[test]
    fn what_hangs_on_a_bone_stands_there_the_frame_the_bone_moves() {
        let mut app = app();
        let sk = skeleton(vec![joint(-1, Vec3::Y), joint(0, Vec3::X)]);
        let m = mounted(&mut app, &sk);
        app.update();
        stands(&mut app, "made");

        turn(&mut app, m.mount, 0, 0.7);
        app.update();
        stands(&mut app, "the saddle turned");
        let posed = global(&app, m.effect);

        app.world_mut()
            .get_mut::<Transform>(m.rider)
            .unwrap()
            .translation
            .x += 5.0;
        app.update();
        stands(&mut app, "the root moved");
        assert!(
            (global(&app, m.effect).translation() - posed.translation() - Vec3::X * 5.0).length()
                < 1e-3,
            "the effect came along"
        );

        app.world_mut()
            .get_mut::<Transform>(m.rider)
            .unwrap()
            .rotation = Quat::from_rotation_y(1.0);
        for holder in [m.mount, m.rider, m.weapon] {
            turn(&mut app, holder, 0, -0.4);
        }
        app.update();
        stands(&mut app, "all three turned under a turned root");

        // Off the mount: the seat back under the rider itself.
        app.world_mut().entity_mut(m.seat).insert(ChildOf(m.rider));
        stands(&mut app, "let go, at once");
        app.update();
        stands(&mut app, "let go");
        app.world_mut().entity_mut(m.seat).insert(ChildOf(m.saddle));
        turn(&mut app, m.mount, 0, 0.2);
        app.update();
        stands(&mut app, "seated again as the bone turned");
    }

    /// The places the insert and the animate give, by the engine's own three passes over the tree.
    #[test]
    fn the_animate_places_a_tree_as_the_engines_passes_do() {
        use bevy::transform::systems as engine;
        let tf = |x: f32, yaw: f32, scale: f32| Transform {
            translation: Vec3::new(x, 1.0 - x, 0.5 * x),
            rotation: Quat::from_rotation_y(yaw) * Quat::from_rotation_x(yaw * 0.5),
            scale: Vec3::splat(scale),
        };
        let mut app = app();
        let world = app.world_mut();
        let root = world.spawn((SceneMover, tf(1.0, 0.3, 1.0))).id();
        let child = world.spawn((tf(0.5, 1.1, 2.0), ChildOf(root))).id();
        let leaf = world.spawn((tf(4.0, -0.7, 0.5), ChildOf(child))).id();
        let other = world.spawn((tf(9.0, 0.2, 1.0), ChildOf(root))).id();
        let nodes = [root, child, leaf, other];
        let engine_agrees = |app: &mut App, what: &str| {
            let ours = nodes.map(|e| global(app, e));
            for e in nodes {
                app.world_mut()
                    .get_mut::<Transform>(e)
                    .unwrap()
                    .set_changed();
            }
            app.init_resource::<engine::StaticTransformOptimizations>();
            let mut passes = Schedule::default();
            passes.add_systems(
                (
                    engine::mark_dirty_trees,
                    engine::propagate_parent_transforms,
                    engine::sync_simple_transforms,
                )
                    .chain(),
            );
            passes.run(app.world_mut());
            assert_eq!(ours, nodes.map(|e| global(app, e)), "{what}");
        };
        engine_agrees(&mut app, "made");
        *app.world_mut().get_mut::<Transform>(root).unwrap() = tf(-4.0, 2.0, 1.5);
        app.update();
        engine_agrees(&mut app, "moved");
        app.world_mut()
            .entity_mut(leaf)
            .insert((tf(1.0, 0.1, 3.0), ChildOf(other)));
        engine_agrees(&mut app, "attached elsewhere");
    }

    /// A mount scaled as its model comes in carries its rider's bones with it, though its own rider
    /// stands still; and a step that places what it moves is read behind it in the same frame.
    #[test]
    fn a_node_moved_under_another_takes_its_tree_along() {
        let mut app = app();
        let sk = skeleton(vec![joint(-1, Vec3::Y), joint(0, Vec3::X)]);
        let m = mounted(&mut app, &sk);
        app.world_mut().entity_mut(m.mount).insert(SceneMover);
        app.update();
        let was = global(&app, m.effect);
        app.world_mut().get_mut::<Transform>(m.mount).unwrap().scale = Vec3::splat(2.0);
        app.update();
        stands(&mut app, "the mount scaled");
        assert_ne!(global(&app, m.effect), was, "the effect rides it");
    }

    /// What a system between the pre-animate and the animate is told of one entity.
    #[derive(Resource)]
    struct Asked {
        of: Entity,
        now: Option<GlobalTransform>,
        key: Option<GlobalTransform>,
        frame: Option<GlobalTransform>,
    }

    /// [`app`] with [`Asked`] asked each frame, where the culls and the key walk stand.
    fn asking() -> App {
        let mut app = app();
        app.insert_resource(Asked {
            of: Entity::PLACEHOLDER,
            now: None,
            key: None,
            frame: None,
        });
        app.add_systems(
            PostUpdate,
            (|now: crate::rig_anim::AskedPlace,
              keys: crate::rig_anim::KeyPlace,
              rigs: Query<&RigPose>,
              mut asked: ResMut<Asked>| {
                asked.now = now.of(asked.of);
                asked.key = keys.of(asked.of);
                asked.frame = rigs.get(asked.of).ok().and_then(|rig| keys.frame(rig));
            })
            .after(crate::rig_anim::MoversPlaced)
            .before(animate_models),
        );
        app
    }

    fn step_x(app: &mut App, e: Entity, by: f32) {
        app.world_mut()
            .get_mut::<Transform>(e)
            .unwrap()
            .translation
            .x += by;
    }

    #[track_caller]
    fn same(got: Option<GlobalTransform>, want: GlobalTransform, what: &str) {
        let got = got.expect("it has a place");
        assert!(
            got.affine().abs_diff_eq(want.affine(), 1e-4),
            "{what}: {:?}, not {:?}",
            got.translation(),
            want.translation()
        );
    }

    /// A cull asks where a hung model stands this frame: the root's place as its step set it
    /// (`0x71fed0`), down the chain.
    #[test]
    fn a_culls_place_is_this_frames() {
        let mut app = asking();
        let sk = skeleton(vec![joint(-1, Vec3::Y), joint(0, Vec3::X)]);
        let m = mounted(&mut app, &sk);
        app.update();
        for e in [m.rider, m.mount, m.seat, m.weapon, m.effect] {
            app.world_mut().resource_mut::<Asked>().of = e;
            step_x(&mut app, m.rider, 3.0);
            app.update();
            let asked = app.world().resource::<Asked>().now;
            same(asked, global(&app, e), "the root's move");
        }
    }

    /// A key on a model the last animate posed resolves where that animate put it (`0x830dd2`
    /// returns on its stamp), however its root, a bone above it or its own seat moved since.
    #[test]
    fn a_keys_place_is_the_one_the_last_animate_gave() {
        let mut app = asking();
        let sk = skeleton(vec![joint(-1, Vec3::Y), joint(0, Vec3::X)]);
        let m = mounted(&mut app, &sk);
        app.update();
        for e in [m.rider, m.mount, m.saddle, m.seat, m.weapon, m.effect] {
            app.world_mut().resource_mut::<Asked>().of = e;
            let was = global(&app, e);
            // The frame the rider's bones hang from is its seat, not the rider.
            let hung = app.world().get::<RigPose>(e).map(|r| r.joints_root);
            let frame = hung.map(|f| global(&app, f));
            step_x(&mut app, m.rider, 3.0);
            let by = global(&app, m.rider).translation().x;
            turn(&mut app, m.mount, 0, by);
            app.update();
            let asked = app.world().resource::<Asked>();
            same(asked.key, was, "its place");
            assert_eq!(asked.frame.is_some(), frame.is_some());
            if let Some(frame) = frame {
                same(asked.frame, frame, "its bones' frame");
            }
            assert_ne!(global(&app, e), was, "{e} did move");
        }
        // The weapon off the hand to the saddle, ahead of the key.
        app.world_mut().resource_mut::<Asked>().of = m.weapon;
        let was = global(&app, m.weapon);
        app.world_mut()
            .entity_mut(m.weapon)
            .insert(ChildOf(m.saddle));
        app.update();
        same(app.world().resource::<Asked>().key, was, "it changed hands");
        // A model with no bones of its own.
        let crate_ = app
            .world_mut()
            .spawn((SceneMover, Transform::IDENTITY))
            .id();
        app.world_mut().resource_mut::<Asked>().of = crate_;
        app.update();
        for x in 0..2 {
            step_x(&mut app, crate_, 1.0);
            app.update();
            let want = GlobalTransform::from_xyz(x as f32, 0.0, 0.0);
            same(app.world().resource::<Asked>().key, want, "boneless");
        }
        app.update();
        let here = global(&app, crate_);
        same(app.world().resource::<Asked>().key, here, "stood still");
    }

    /// A model the last animate did not pose is placed for its key then, its parent first
    /// (`0x830ddf`): one made this frame under a posed parent hangs where that parent's animate put
    /// the bone, and one listed again stands at the place set this frame.
    #[test]
    fn a_key_on_a_model_not_posed_last_frame_places_it_then() {
        let mut app = asking();
        let sk = skeleton(vec![joint(-1, Vec3::Y), joint(0, Vec3::X)]);
        let m = mounted(&mut app, &sk);
        app.update();
        let hand = app.world().get::<ChildOf>(m.weapon).unwrap().parent();
        let bone = global(&app, hand);
        step_x(&mut app, m.rider, 3.0);
        let glow = app
            .world_mut()
            .spawn((at(0.0, 0.3, 0.0), ChildOf(hand)))
            .id();
        rig(&mut app, glow, glow, &sk, &[]);
        app.world_mut().resource_mut::<Asked>().of = glow;
        app.update();
        let want = bone.mul_transform(at(0.0, 0.3, 0.0));
        let asked = app.world().resource::<Asked>();
        same(asked.key, want, "made this frame");
        same(asked.frame, want, "and its bones");

        // Listed again after two moves out of the list.
        let holder = app.world_mut().spawn((SceneMover, at(1.0, 0.0, 0.0))).id();
        rig(&mut app, holder, holder, &sk, &[]);
        app.world_mut().resource_mut::<Asked>().of = holder;
        app.update();
        app.world_mut().entity_mut(holder).insert(AnimParked);
        step_x(&mut app, holder, 1.0);
        app.update();
        app.world_mut().entity_mut(holder).remove::<AnimParked>();
        step_x(&mut app, holder, 1.0);
        app.update();
        let asked = app.world().resource::<Asked>();
        same(asked.key, GlobalTransform::from_xyz(3.0, 0.0, 0.0), "again");
        same(asked.frame, GlobalTransform::from_xyz(3.0, 0.0, 0.0), "too");
    }

    /// What stands before the view comes with it in the frame the camera's step moves it.
    #[test]
    fn what_hangs_under_the_view_is_placed_with_it() {
        let mut app = app();
        app.init_resource::<crate::view::ViewDistance>()
            .init_resource::<crate::camera_step::WorldViewRect>()
            .init_resource::<Assets<Image>>()
            .add_systems(Update, crate::camera_step::set_world_camera);
        let cam = app
            .world_mut()
            .spawn((Camera3d::default(), WorldCamera, at(0.0, 0.0, 0.0)))
            .id();
        let hung = app
            .world_mut()
            .spawn((at(0.0, 0.0, -4.0), ChildOf(cam)))
            .id();
        app.update();
        app.world_mut()
            .get_mut::<Transform>(cam)
            .unwrap()
            .translation = Vec3::Y * 9.0;
        app.update();
        stands(&mut app, "the view moved");
        assert_eq!(global(&app, hung).translation(), Vec3::new(0.0, 9.0, -4.0));
    }

    /// A tree nothing moved is not written: a mark on a `GlobalTransform` means the node moved.
    #[test]
    fn a_still_tree_takes_no_change_mark() {
        #[derive(Resource, Default)]
        struct Marks(usize);
        let mut app = app();
        app.init_resource::<Marks>().add_systems(
            Last,
            |moved: Query<(), Changed<GlobalTransform>>, mut marks: ResMut<Marks>| {
                marks.0 = moved.iter().count();
            },
        );
        let sk = skeleton(vec![joint(-1, Vec3::Y), joint(0, Vec3::X)]);
        let m = mounted(&mut app, &sk);
        app.update();
        let nodes = {
            let world = app.world_mut();
            world.query::<&GlobalTransform>().iter(world).count()
        };
        assert_eq!(app.world().resource::<Marks>().0, nodes, "each made");
        app.update();
        assert_eq!(app.world().resource::<Marks>().0, 0, "still");
        // A pose that comes out the same marks nothing either.
        turn(&mut app, m.mount, 0, 0.0);
        app.update();
        assert_eq!(app.world().resource::<Marks>().0, 0, "posed the same");
        // The hand's bone turns: the hand, the weapon, its anchor and the effect, and no more.
        turn(&mut app, m.rider, 0, 0.3);
        app.update();
        assert_eq!(app.world().resource::<Marks>().0, 4, "one bone's");
    }

    /// A parked rig keeps its pose and its rows, and what hangs on it follows its root; the frame
    /// it is listed again its rows take the place it missed.
    #[test]
    fn a_parked_rig_follows_its_root_and_wakes_at_its_place() {
        let mut app = app();
        let sk = skeleton(vec![joint(-1, Vec3::Y)]);
        let holder = app.world_mut().spawn((SceneMover, at(1.0, 0.0, 0.0))).id();
        let ibp = app
            .world_mut()
            .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
            .add(SkinnedMeshInverseBindposes::from(vec![Mat4::IDENTITY]));
        let skin =
            RigSkin::allocate_bones(&mut app.world_mut().resource_mut::<RigPalettes>(), 1, ibp)
                .unwrap();
        let slot = skin.slot;
        app.world_mut().entity_mut(holder).insert(skin);
        let anchor = rig(&mut app, holder, holder, &sk, &[0])[0];
        app.world_mut().spawn((at(0.0, 0.0, 1.0), ChildOf(anchor)));
        let bone = |app: &App| {
            app.world()
                .resource::<RigPalettes>()
                .world_palette(slot, 1)
                .unwrap()[0]
                .w_axis
                .truncate()
        };
        app.update();
        assert_eq!(bone(&app), Vec3::new(1.0, 1.0, 0.0));

        app.world_mut().entity_mut(holder).insert(AnimParked);
        turn(&mut app, holder, 0, 0.5);
        app.world_mut()
            .get_mut::<Transform>(holder)
            .unwrap()
            .translation
            .x = 6.0;
        app.update();
        stands(&mut app, "parked");
        assert_eq!(bone(&app), Vec3::new(1.0, 1.0, 0.0), "its rows wait");

        app.world_mut()
            .get_mut::<RigPose>(holder)
            .unwrap()
            .pose_dirty = false;
        app.world_mut().entity_mut(holder).remove::<AnimParked>();
        app.update();
        assert_eq!(bone(&app), Vec3::new(6.0, 1.0, 0.0), "listed again");
    }

    fn camera(app: &mut App, place: Transform) -> Entity {
        app.world_mut().spawn((WorldCamera, place)).id()
    }

    /// A rig in a model frame's scene faces its billboard bones to that scene's camera, not the
    /// world's: a frame walks its own scene with its own camera (`0x95ff39`).
    #[test]
    fn a_billboard_bone_faces_its_scenes_own_camera() {
        let mut app = app();
        camera(&mut app, at(0.0, 0.0, 10.0));
        // The frame's camera, east of the rig and looking back at it; its own placement, so the
        // step that places the scene keeps it there.
        let place = Transform::from_xyz(10.0, 0.0, 0.0).looking_at(Vec3::ZERO, Vec3::Y);
        let view = app
            .world_mut()
            .spawn((place, GlobalTransform::from(place)))
            .id();
        let mut facing = joint(-1, Vec3::new(5.0, 1.0, 0.0));
        facing.billboard = Some(BillboardKind::LockZ);
        let sk = skeleton(vec![facing]);
        let mut worn = |view: Option<Entity>| {
            let host = app
                .world_mut()
                .spawn((SceneMover, Transform::default()))
                .id();
            let anchor = rig(&mut app, host, host, &sk, &[0])[0];
            app.world_mut().get_mut::<RigPose>(host).unwrap().view = view;
            anchor
        };
        let in_world = worn(None);
        let in_frame = worn(Some(view));
        app.update();
        let face = |e| global(&app, e).rotation();
        assert!(
            (face(in_world) * -Vec3::Z).dot(Vec3::Z) > 0.999,
            "the world's rig faces the world's camera"
        );
        assert!(
            (face(in_frame) * -Vec3::Z).dot(Vec3::X) > 0.999,
            "the frame's rig faces the frame's camera"
        );
    }

    /// A billboard bone's anchor faces the camera, what hangs on it rides the turned frame, and
    /// both follow the camera's turn with the pose still; the model's own yaw does not reach them.
    #[test]
    fn a_billboard_bone_carries_what_hangs_on_it() {
        let mut app = app();
        let cam = camera(&mut app, at(0.0, 0.0, 10.0));
        let mut facing = joint(-1, Vec3::new(5.0, 1.0, 0.0));
        facing.billboard = Some(BillboardKind::LockZ);
        let sk = skeleton(vec![facing]);
        let mut worn = |yaw: f32| {
            let host = app
                .world_mut()
                .spawn((
                    SceneMover,
                    Transform::from_rotation(Quat::from_rotation_y(yaw)),
                ))
                .id();
            let anchor = rig(&mut app, host, host, &sk, &[0])[0];
            let hung = app
                .world_mut()
                .spawn((at(0.0, 1.0, -2.0), ChildOf(anchor)))
                .id();
            (anchor, hung)
        };
        let (a, hung) = worn(0.0);
        let (b, _) = worn(std::f32::consts::PI);
        app.update();
        let face = |app: &App, e| global(app, e).rotation();
        assert!(
            (face(&app, a) * -Vec3::Z).dot(Vec3::Z) > 0.999,
            "to the camera"
        );
        assert!((face(&app, a) * Vec3::Y).dot(Vec3::Y) > 0.999, "upright");
        assert!(
            face(&app, a).angle_between(face(&app, b)) < 1e-3,
            "not the model's yaw"
        );
        let rides = |app: &App| global(app, a).transform_point(Vec3::new(0.0, 1.0, -2.0));
        assert!((global(&app, hung).translation() - rides(&app)).length() < 1e-4);

        let before = face(&app, a);
        *app.world_mut().get_mut::<GlobalTransform>(cam).unwrap() = GlobalTransform::from(
            Transform::from_xyz(10.0, 0.0, 0.0).looking_at(Vec3::ZERO, Vec3::Y),
        );
        app.update();
        assert!(
            face(&app, a).angle_between(before) > 0.5,
            "the camera turned"
        );
        assert!(
            (global(&app, hung).translation() - rides(&app)).length() < 1e-4,
            "with it"
        );
    }

    /// Bone flag 0x04 (a hand's arrow helper): the pivot rides the parent and the rotation is the
    /// model's, for the anchor and what hangs on it; a model hung there keeps its own billboards.
    #[test]
    fn a_bone_rebuilt_from_the_model_root_carries_a_hung_model() {
        let mut app = app();
        camera(&mut app, at(0.0, 0.0, 10.0));
        let mut helper = joint(0, Vec3::Y);
        helper.parent_arm = Some(ParentArm {
            ignore_translate: false,
            basis: ParentBasis::RootDirection,
        });
        let yaw = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let host = app
            .world_mut()
            .spawn((SceneMover, Transform::from_rotation(yaw)))
            .id();
        let hand = skeleton(vec![joint(-1, Vec3::new(1.0, 2.0, 3.0)), helper]);
        let anchor = rig(&mut app, host, host, &hand, &[1])[0];
        let twist = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        app.world_mut().get_mut::<RigPose>(host).unwrap().locals[0].rotation = twist;
        let hung = app
            .world_mut()
            .spawn((at(1.0, 0.0, 0.0), ChildOf(anchor)))
            .id();
        let mut facing = joint(-1, Vec3::ZERO);
        facing.billboard = Some(BillboardKind::Spherical);
        let spark = rig(&mut app, hung, hung, &skeleton(vec![facing]), &[0])[0];
        app.update();

        let pivot = yaw * (Vec3::new(1.0, 2.0, 3.0) + twist * Vec3::Y);
        let helper = global(&app, anchor);
        assert!(
            (helper.translation() - pivot).length() < 1e-4,
            "the hand carries it"
        );
        assert!(
            helper.rotation().angle_between(yaw) < 1e-3,
            "the model's own frame"
        );
        let model = global(&app, hung);
        assert!((model.translation() - (pivot + yaw * Vec3::X)).length() < 1e-4);
        assert!(model.rotation().angle_between(yaw) < 1e-3);
        let spark = global(&app, spark);
        assert!((spark.translation() - model.translation()).length() < 1e-4);
        assert!(
            (spark.rotation() * -Vec3::Z).dot(Vec3::Z) > 0.999,
            "its own billboard"
        );
        assert!((spark.rotation() * Vec3::Y).dot(Vec3::Y) > 0.999);
    }

    /// Two threads share a step, the caller and one worker, each model once (`0x81ce70`,
    /// `0x821b21`), and the caller takes a short one alone.
    #[test]
    fn a_step_takes_the_caller_and_one_worker() {
        let mut app = app();
        let mut items: Vec<Entity> = (0..ALONE * 8)
            .map(|_| app.world_mut().spawn_empty().id())
            .collect();
        items.sort_unstable();
        let taken = |items: &[Entity]| {
            let taken = std::sync::Mutex::new(Vec::new());
            share(items, &Parallel::default(), |e, _| {
                std::thread::sleep(std::time::Duration::from_micros(50));
                let who = std::thread::current().id();
                taken.lock().unwrap().push((e, who));
            });
            let taken = taken.into_inner().unwrap();
            let mut each: Vec<Entity> = taken.iter().map(|t| t.0).collect();
            each.sort_unstable();
            assert_eq!(each, items, "each once");
            let who: std::collections::HashSet<_> = taken.iter().map(|t| t.1).collect();
            who
        };
        let who = taken(&items);
        assert!(who.contains(&std::thread::current().id()));
        assert!(who.len() <= 2, "{who:?}");
        assert_eq!(taken(&items[..ALONE]).len(), 1);
    }

    /// A crowd over both threads poses as each model does alone.
    #[test]
    fn a_crowd_poses_as_one_does() {
        let mut app = app();
        let sk = skeleton(vec![joint(-1, Vec3::Y), joint(0, Vec3::X)]);
        let crowd: Vec<Mounted> = (0..ALONE * 8).map(|_| mounted(&mut app, &sk)).collect();
        app.update();
        for (i, m) in crowd.iter().enumerate() {
            app.world_mut()
                .get_mut::<Transform>(m.rider)
                .unwrap()
                .translation
                .z = i as f32;
            turn(&mut app, m.mount, 0, i as f32 * 0.01);
            if i % 2 == 0 {
                turn(&mut app, m.rider, 1, i as f32 * 0.02);
            }
        }
        app.update();
        stands(&mut app, "the crowd");
    }

    /// Two updates of `app` with the count on, what `change` did ahead of the second counted.
    fn counted(app: &mut App, change: impl FnOnce(&mut App)) -> Tally {
        app.world_mut().resource_mut::<RigCost>().on = true;
        app.update();
        change(app);
        app.update();
        app.world().resource::<RigCost>().last
    }

    /// The count sets what the animate did against what 12340 does each frame: each mover's root
    /// placed, listed or left out (`0x79358a`), the listed models' parts and rigs animated
    /// (`0x821b4e`), and none of what stands where it was made (`0x7becd0`).
    #[test]
    fn the_count_is_against_what_is_placed_and_listed_each_frame() {
        let sk = skeleton(vec![joint(-1, Vec3::Y), joint(0, Vec3::X)]);
        let scene = || {
            let mut app = app();
            let m = mounted(&mut app, &sk);
            let world = app.world_mut();
            // Terrain and a building's pieces: placed as made, no mover.
            let ground = world.spawn(at(0.0, 0.0, 0.0)).id();
            for x in 0..20 {
                world.spawn((at(x as f32, 0.0, 0.0), ChildOf(ground)));
            }
            // A unit behind the view, its rig parked and a part on its bone.
            let behind = world
                .spawn((SceneMover, at(-9.0, 0.0, 0.0), SceneAnimLinked(false)))
                .id();
            world.spawn((at(0.0, 1.0, 0.0), ChildOf(behind)));
            let hand = rig(&mut app, behind, behind, &sk, &[0])[0];
            app.world_mut().spawn((at(0.0, 0.0, 1.0), ChildOf(hand)));
            app.world_mut().entity_mut(behind).insert(AnimParked);
            (app, m, behind)
        };
        // The rider's tree: the mount and its part, the saddle and the seat, the hand and the
        // weapon, the weapon's anchor and the effect. A still one's rigs are posed all the same,
        // each seating its anchor, and nothing past an anchor that did not move is placed.
        let still = Tally {
            roots: (0, 2),
            parts: (3, 8),
            rigs: (3, 3),
            parked: (0, 1),
            left_out: 0,
            threads: 0,
        };
        let (mut app, ..) = scene();
        let mut got = counted(&mut app, |_| {});
        got.threads = 0;
        assert_eq!(got, still, "still");

        let (mut app, m, _) = scene();
        let mut got = counted(&mut app, |app| step_x(app, m.rider, 1.0));
        assert!(got.threads > 0, "some thread did it");
        got.threads = 0;
        let moved = Tally {
            roots: (1, 2),
            parts: (8, 8),
            ..still
        };
        assert_eq!(got, moved, "a listed one moved");

        let (mut app, _, behind) = scene();
        let mut got = counted(&mut app, |app| step_x(app, behind, 1.0));
        got.threads = 0;
        let trailed = Tally {
            roots: (1, 2),
            parked: (1, 1),
            left_out: 3,
            ..still
        };
        assert_eq!(got, trailed, "a left-out one moved");

        // The hand's bone turns: the three anchors, the weapon and the effect.
        let (mut app, m, _) = scene();
        let mut got = counted(&mut app, |app| turn(app, m.rider, 0, 0.3));
        got.threads = 0;
        let turned = Tally {
            parts: (5, 8),
            ..still
        };
        assert_eq!(got, turned, "a bone turned");
    }

    /// A model the culls left out holds its pose from that frame on (`0x823f10`), ahead of the park
    /// marker, while what hangs on its bones follows its place; listed again, it takes the pose due.
    #[test]
    fn an_unlinked_rig_holds_its_pose_and_its_anchors_follow() {
        let mut app = app();
        let sk = skeleton(vec![joint(-1, Vec3::Y), joint(0, Vec3::X)]);
        let unit = app.world_mut().spawn((SceneMover, at(0.0, 0.0, 0.0))).id();
        let hand = rig(&mut app, unit, unit, &sk, &[1])[0];
        app.update();
        let link = |app: &mut App, unlinked: bool| {
            let mut entity = app.world_mut().entity_mut(unit);
            RigPose::set_unlinked(&mut entity.get_mut::<RigPose>().unwrap(), unlinked);
        };
        let held = global(&app, hand).translation();
        link(&mut app, true);
        turn(&mut app, unit, 0, 0.5);
        step_x(&mut app, unit, 2.0);
        app.update();
        let followed = global(&app, hand).translation();
        assert!(
            (followed - held - Vec3::X * 2.0).length() < 1e-4,
            "the held pose at the new place: {followed}"
        );
        let last = |app: &App| app.world().get::<RigPose>(unit).unwrap().last_root;
        assert!(last(&app).is_none(), "no animate answers for a key");
        link(&mut app, false);
        app.update();
        let posed = global(&app, hand).translation();
        assert!((posed - followed).length() > 0.1, "the pose due: {posed}");
        assert!(last(&app).is_some());
    }

    /// A rig with nothing hung on its bones and one drawn in its wearer's frame are posed like any
    /// other, and so is the thread that posed them.
    #[test]
    fn a_rig_without_anchors_or_rows_of_its_own_is_counted() {
        let mut app = app();
        let sk = skeleton(vec![joint(-1, Vec3::Y)]);
        let ibp = Handle::<SkinnedMeshInverseBindposes>::default();
        let skin =
            RigSkin::allocate_bones(&mut app.world_mut().resource_mut::<RigPalettes>(), 1, ibp)
                .unwrap();
        let bow = app.world_mut().spawn((SceneMover, at(1.0, 0.0, 0.0))).id();
        let rider = RigRider {
            host: bow,
            bone: 0,
            local: Vec3::ZERO,
            slot: skin.slot,
            row: None,
        };
        app.world_mut().entity_mut(bow).insert((skin, rider));
        rig(&mut app, bow, bow, &sk, &[]);
        let got = counted(&mut app, |app| turn(app, bow, 0, 0.3));
        let want = Tally {
            roots: (0, 1),
            rigs: (1, 1),
            threads: 1,
            ..default()
        };
        assert_eq!(got, want);
    }

    /// A pane's paint poses a standing frame scene's rig at the time the scene stood, as the
    /// frame's scene time stands while it is hidden, and a portrait's is zero (`0x6196bb`).
    #[test]
    fn a_paint_poses_a_standing_scenes_rig_at_the_time_it_stood() {
        let mut ramp = benilla_assets::PoseClip::default();
        ramp.push(benilla_assets::PoseBone {
            bone: 0,
            translation: benilla_assets::PoseTrack::new(&[
                (0.0, Vec3::ZERO),
                (2.0, Vec3::new(20.0, 0.0, 0.0)),
            ]),
            rotation: benilla_assets::PoseTrack::default(),
            scale: benilla_assets::PoseTrack::default(),
        });
        let mut clip = crate::rig_anim::scene_stop_test_clip(2.0);
        clip.seq_index = 0;
        let anims = ModelAnimations {
            clips: vec![clip],
            pose: std::sync::Arc::new(benilla_assets::PoseSource {
                clips: vec![ramp],
                bone_parents: vec![-1],
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut player = AnimPlayer::default();
        player.arm_bone(
            0,
            0,
            &anims.clips[0],
            crate::rig_anim::ArmParams::default(),
            &AnimClock::at(10_000),
        );
        let mut app = app();
        app.insert_resource(AnimClock::at(15_000));
        let sk = skeleton(vec![joint(-1, Vec3::ZERO)]);
        let body = app.world_mut().spawn((SceneMover, at(0.0, 0.0, 0.0))).id();
        rig(&mut app, body, body, &sk, &[]);
        app.world_mut().entity_mut(body).insert((
            anims,
            player,
            crate::rig_anim::SceneStopped::at(std::time::Duration::from_millis(11_300)),
        ));
        super::super::animate_trees(app.world_mut(), &[body]);
        let x = app.world().get::<RigPose>(body).unwrap().locals[0]
            .translation
            .x;
        // Armed outside the walk, the sequence starts at 10,001 (`0x826bde`): 1,299 ms in by
        // 11,300, where the scene stood.
        assert!(
            (x - 12.99).abs() < 1e-3,
            "1.299 s in, not the world's 0.999 s: {x}"
        );
    }

    /// A pane's paint under a still seat leaves a rig whose bones, frame and skin are those its
    /// rows were written for as it stands, and composes one whose pose changed, whose frame moved
    /// or whose skin was put on since the scene's animate.
    #[test]
    fn a_paint_composes_only_a_rig_that_changed_since_its_rows() {
        let mut app = app();
        let sk = skeleton(vec![joint(-1, Vec3::Y)]);
        let body = app.world_mut().spawn((SceneMover, at(1.0, 0.0, 0.0))).id();
        let seat = rig(&mut app, body, body, &sk, &[0])[0];
        let item = app
            .world_mut()
            .spawn((at(0.0, 0.0, 1.0), ChildOf(seat)))
            .id();
        let ibp = app
            .world_mut()
            .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
            .add(SkinnedMeshInverseBindposes::from(vec![Mat4::IDENTITY]));
        let skin = |app: &mut App| {
            let skin = RigSkin::allocate_bones(
                &mut app.world_mut().resource_mut::<RigPalettes>(),
                1,
                ibp.clone(),
            )
            .unwrap();
            let at = (skin.slot, skin.base());
            app.world_mut().entity_mut(item).insert(skin);
            at
        };
        let (slot, base) = skin(&mut app);
        rig(&mut app, item, item, &sk, &[]);
        let bone = |app: &App, slot: u16| {
            app.world()
                .resource::<RigPalettes>()
                .world_palette(slot, 1)
                .unwrap()[0]
                .w_axis
                .truncate()
        };
        let spoil = |app: &mut App, slot: u16, base: u32| {
            app.world_mut()
                .resource_mut::<RigPalettes>()
                .write_raw_rows(slot, base, &[[[9.0; 4]; 3]]);
        };
        app.update();
        assert_eq!(
            bone(&app, slot),
            Vec3::new(1.0, 2.0, 1.0),
            "the scene's animate"
        );

        spoil(&mut app, slot, base);
        let spoilt = bone(&app, slot);
        super::super::animate_trees(app.world_mut(), &[body]);
        assert_eq!(bone(&app, slot), spoilt, "nothing changed: the rows stand");

        turn(&mut app, item, 0, 0.5);
        super::super::animate_trees(app.world_mut(), &[body]);
        assert_eq!(
            bone(&app, slot),
            Vec3::new(1.0, 2.0, 1.0),
            "its pose changed"
        );

        spoil(&mut app, slot, base);
        app.world_mut()
            .get_mut::<Transform>(body)
            .unwrap()
            .translation
            .x = 3.0;
        super::super::animate_trees(app.world_mut(), &[body]);
        assert_eq!(
            bone(&app, slot),
            Vec3::new(3.0, 2.0, 1.0),
            "its frame moved"
        );

        let (slot, _) = skin(&mut app);
        super::super::animate_trees(app.world_mut(), &[body]);
        assert_eq!(
            bone(&app, slot),
            Vec3::new(3.0, 2.0, 1.0),
            "a skin put on since"
        );
    }

    /// A rig with a bone that faces the camera is composed by every paint, its bones, frame and
    /// skin as they were: the camera turns on its own, and the rows follow it.
    #[test]
    fn a_paint_composes_a_rig_that_faces_the_camera_however_still_it_stands() {
        let mut app = app();
        let cam = camera(&mut app, at(0.0, 0.0, 10.0));
        let mut facing = joint(-1, Vec3::new(5.0, 1.0, 0.0));
        facing.billboard = Some(BillboardKind::LockZ);
        let sk = skeleton(vec![facing]);
        let body = app.world_mut().spawn((SceneMover, at(1.0, 0.0, 0.0))).id();
        let ibp = app
            .world_mut()
            .resource_mut::<Assets<SkinnedMeshInverseBindposes>>()
            .add(SkinnedMeshInverseBindposes::from(vec![Mat4::IDENTITY]));
        let skin =
            RigSkin::allocate_bones(&mut app.world_mut().resource_mut::<RigPalettes>(), 1, ibp)
                .unwrap();
        let (slot, base) = (skin.slot, skin.base());
        app.world_mut().entity_mut(body).insert(skin);
        rig(&mut app, body, body, &sk, &[]);
        let row = |app: &App| {
            app.world()
                .resource::<RigPalettes>()
                .world_palette(slot, 1)
                .unwrap()[0]
        };
        app.update();
        let faced = row(&app);

        // The rows spoilt by hand, the camera turned, the rig's own state unchanged.
        app.world_mut()
            .resource_mut::<RigPalettes>()
            .write_raw_rows(slot, base, &[[[9.0; 4]; 3]]);
        let spoilt = row(&app);
        *app.world_mut().get_mut::<GlobalTransform>(cam).unwrap() = GlobalTransform::from(
            Transform::from_xyz(10.0, 0.0, 0.0).looking_at(Vec3::ZERO, Vec3::Y),
        );
        super::super::animate_trees(app.world_mut(), &[body]);
        let painted = row(&app);
        assert_ne!(
            painted, spoilt,
            "the paint composes a rig that faces the camera"
        );
        assert_ne!(painted, faced, "to the turned camera");
    }
}
