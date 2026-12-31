//! Where an entity stands in the world before the scene's animate reaches it: placed as it is made,
//! loaded or attached, and a moved root in the pre-animate.

use avian3d::prelude::{Collider, RigidBody};
use bevy::ecs::entity::EntityHashMap;
use bevy::ecs::query::QueryFilter;
use bevy::prelude::*;

use super::{RigAnchor, RigFrame, RigPose};

/// The place of a node `local` under `parent`: the animate's product of a model's own place and its
/// parent's (`0x82f30d`-`0x82f318`, `0x82e35a`-`0x82e365`); a node with no parent stands at its
/// own.
pub fn world_of(parent: Option<&GlobalTransform>, local: &Transform) -> GlobalTransform {
    match parent {
        Some(parent) => parent.mul_transform(*local),
        None => GlobalTransform::from(*local),
    }
}

/// What the next animate places: the trees whose root moved, and the rigs whose frame moved.
#[derive(Resource, Default)]
pub struct MovedModels {
    pub(super) roots: Vec<Entity>,
    pub(super) rigs: Vec<Entity>,
    /// Where the last animate had each root moved since: 12340 keeps the matrix it animated to
    /// (`[+0xf4]`) beside the place set for the next (`[+0xb4]`).
    pub(super) was: EntityHashMap<GlobalTransform>,
}

impl MovedModels {
    /// `root` moved, or a node of its tree did.
    pub fn root(&mut self, root: Entity) {
        self.roots.push(root);
    }

    /// What hangs under a root that moved.
    pub(crate) fn roots_of(&mut self, children: Option<&Children>) {
        self.roots.extend(children.into_iter().flatten());
    }

    /// The frame `rig`'s bones pose from moved.
    pub fn rig(&mut self, rig: Entity) {
        self.rigs.push(rig);
    }
}

/// A root whose own `Transform` a simulation step moves: the pre-animate places it.
#[derive(Component, Default)]
pub struct SceneMover;

type Placed = (
    &'static Transform,
    &'static mut GlobalTransform,
    Option<&'static ChildOf>,
    Has<super::RigPose>,
    Option<&'static RigFrame>,
    Option<&'static RigAnchor>,
);

/// Places an entity made, re-placed or attached this frame, and what hangs under it, from its
/// parent's frame: 12340 sets a doodad's place as it makes it (`0x7becd0`), and an attached model's
/// follows its parent's from the attach on (`0x831630`).
pub(crate) fn place_inserted(
    on: On<Insert, (Transform, ChildOf)>,
    mut nodes: Query<Placed>,
    children: Query<&Children>,
    mut moved: ResMut<MovedModels>,
    mut stack: Local<Vec<(Entity, GlobalTransform)>>,
) {
    let parent = nodes
        .get(on.entity)
        .ok()
        .and_then(|(_, _, child_of, ..)| child_of)
        .map(ChildOf::parent);
    let parent = parent.and_then(|p| nodes.get(p).ok()).map(|(_, g, ..)| *g);
    let Ok((local, ..)) = nodes.get(on.entity) else {
        return;
    };
    stack.clear();
    stack.push((on.entity, world_of(parent.as_ref(), local)));
    while let Some((e, world)) = stack.pop() {
        let Ok((_, mut global, _, rig, frame, anchor)) = nodes.get_mut(e) else {
            continue;
        };
        global.set_if_neq(world);
        if rig {
            moved.rig(e);
        }
        // A bone facing the camera or rebuilt from the model's root stands off this product: its
        // rig seats the anchor in the animate.
        for rig in [frame.map(|f| f.0), anchor.map(|a| a.rig)]
            .into_iter()
            .flatten()
        {
            moved.rig(rig);
        }
        for &c in children.get(e).into_iter().flatten() {
            if let Ok((local, ..)) = nodes.get(c) {
                stack.push((c, world.mul_transform(*local)));
            }
        }
    }
}

/// Has the animate place what hangs under a model as it is made solid: avian writes a new body's
/// own `GlobalTransform` from its `Transform`, so [`place_movers`] reads one rescaled that frame as
/// unmoved and its parts would keep the old scale (12340's parts take it, `0x82f30d`-`0x82f318`).
fn place_under_body(
    on: On<Add, (RigidBody, Collider)>,
    children: Query<&Children>,
    mut moved: ResMut<MovedModels>,
) {
    if children.contains(on.entity) {
        moved.root(on.entity);
    }
}

/// Places each root in `F` that moved, and leaves one that hangs under another, a mount scaled as
/// its model comes in, to the animate of its tree: with [`SceneMover`], the pre-animate's place, a
/// unit's set at `0x71fed0` and any other object's at `0x743377`, by each map entity's callback,
/// drawn (`0x7931e9`, `0x793417`) or left out (`0x79358a`); an unmoved root's place is the one it
/// has, so it and its parts are skipped. A step that places what it moves, as a missile's flight
/// does (`0x701cdb`), runs it over its own.
#[allow(clippy::type_complexity)] // the mover tuple
pub fn place_movers<F: QueryFilter + 'static>(
    mut movers: Query<
        (
            Entity,
            &Transform,
            &mut GlobalTransform,
            Has<Children>,
            Has<ChildOf>,
        ),
        (F, Changed<Transform>),
    >,
    mut moved: ResMut<MovedModels>,
) {
    for (e, local, mut global, parts, hung) in &mut movers {
        if hung {
            moved.root(e);
            continue;
        }
        let was = *global;
        if global.set_if_neq(GlobalTransform::from(*local)) {
            moved.was.entry(e).or_insert(was);
            if parts {
                moved.root(e);
            }
        }
    }
}

/// Where a node stands this frame, for what reads it between the pre-animate and the animate, as
/// the scene's culls do: a root where its step set it (`0x71fed0`, `0x743377`), and what hangs
/// under it by each parent's place in turn, a bone as the last animate posed it.
#[derive(bevy::ecs::system::SystemParam)]
pub struct AskedPlace<'w, 's> {
    nodes: Query<
        'w,
        's,
        (
            &'static Transform,
            &'static GlobalTransform,
            Option<&'static ChildOf>,
        ),
    >,
}

impl AskedPlace<'_, '_> {
    /// Where `entity` stands now; `None` for one with no place.
    pub fn of(&self, entity: Entity) -> Option<GlobalTransform> {
        let (local, global, parent) = self.nodes.get(entity).ok()?;
        match parent {
            None => Some(*global),
            Some(parent) => Some(world_of(self.of(parent.parent()).as_ref(), local)),
        }
    }
}

/// Where a model stands for an event key, and for an attachment the key's handler asks for. 12340
/// asks the animate for it (`0x83110b`, `0x8313be`), which returns at once for a model the last
/// scene animated (`0x830dcc`-`0x830dd2`; the stamp moves behind the keys, at `0x821a2d`): the
/// point is where that animate put it, whatever has moved the model since. Only a model it did not
/// animate is placed then, its parent first (`0x830ddf`).
#[derive(bevy::ecs::system::SystemParam)]
pub struct KeyPlace<'w, 's> {
    nodes: Query<
        'w,
        's,
        (
            &'static Transform,
            &'static GlobalTransform,
            Option<&'static ChildOf>,
            Option<&'static RigAnchor>,
        ),
    >,
    rigs: Query<'w, 's, &'static RigPose>,
    moved: Res<'w, MovedModels>,
}

impl KeyPlace<'_, '_> {
    /// The frame `rig`'s bones hang from.
    pub fn frame(&self, rig: &RigPose) -> Option<GlobalTransform> {
        match rig.last_root {
            Some(last) => Some(last.into()),
            None => self.of(rig.joints_root),
        }
    }

    /// Where `entity` stands; `None` for one with no place.
    pub fn of(&self, entity: Entity) -> Option<GlobalTransform> {
        let (local, global, parent, anchor) = self.nodes.get(entity).ok()?;
        let animated = |rig: Entity| {
            self.rigs
                .get(rig)
                .ok()
                .map(|r| (r.joints_root, r.last_root))
        };
        // A bone's anchor stands where the last animate of its model seated it.
        if anchor.is_some_and(|a| animated(a.rig).is_some_and(|(_, last)| last.is_some())) {
            return Some(*global);
        }
        let own = animated(entity);
        if let Some((_, Some(last))) = own.filter(|&(frame, _)| frame == entity) {
            return Some(last.into());
        }
        match parent {
            Some(parent) => Some(world_of(self.of(parent.parent()).as_ref(), local)),
            // A model the last animate did not reach stands at the place set for this one.
            None if own.is_some_and(|(_, last)| last.is_none()) => Some(*global),
            None => Some(*self.moved.was.get(&entity).unwrap_or(global)),
        }
    }
}

/// The moved roots' places, ahead of what reads them in the scene.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MoversPlaced;

/// Places what is made and attached, and each moved root ahead of the scene's culls and keys.
pub fn plugin(app: &mut App) {
    app.init_resource::<MovedModels>()
        .add_observer(place_inserted)
        .add_observer(place_under_body)
        .configure_sets(
            PostUpdate,
            MoversPlaced
                .in_set(crate::schedule::SceneModels)
                .before(bevy::transform::TransformSystems::Propagate),
        )
        .add_systems(
            PostUpdate,
            place_movers::<With<SceneMover>>.in_set(MoversPlaced),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A game object is scaled, given its parts and made solid in one step: a Copper Vein at
    /// `SCALE_X` 0.5 draws its parts at 0.5.
    #[test]
    fn parts_take_the_scale_of_a_model_made_solid_as_it_is_scaled() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        crate::rig_anim::scene_plugin(&mut app);
        let world = app.world_mut();
        let root = world.spawn((SceneMover, Transform::default())).id();
        app.update();
        let world = app.world_mut();
        world.get_mut::<Transform>(root).unwrap().scale = Vec3::splat(0.5);
        let part = world.spawn((Transform::default(), ChildOf(root))).id();
        world.entity_mut(root).insert(RigidBody::Static);
        app.update();
        let placed = app.world().get::<GlobalTransform>(part).unwrap();
        assert_eq!(placed.scale(), Vec3::splat(0.5));
    }
}
