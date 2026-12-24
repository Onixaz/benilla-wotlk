//! Where an entity stands in the world before the scene's animate reaches it: placed as it is made,
//! loaded or attached, and a moved root in the pre-animate.

use bevy::ecs::query::QueryFilter;
use bevy::prelude::*;

use super::{RigAnchor, RigFrame};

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

/// Places each root in `F` that moved, and leaves one that hangs under another, a mount scaled as
/// its model comes in, to the animate of its tree: with [`SceneMover`], the pre-animate's place, a
/// unit's set at `0x71fed0` and any other object's at `0x743377`, each for every drawn one; an
/// unmoved root's place is the one it has, so it and its parts are skipped. A step that places what
/// it moves, as a missile's flight does (`0x701cdb`), runs it over its own.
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
        if hung || global.set_if_neq(GlobalTransform::from(*local)) && parts {
            moved.root(e);
        }
    }
}

/// The place of a model asked for ahead of the scene's animate, which 12340 animates then, its
/// parent first (`0x830dc0`, the parent at `0x830ddf`): an event key's (`0x83110b`). A root stands
/// where the pre-animate set it; what hangs under it takes each parent's place in turn, a bone as
/// the last animate posed it.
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

/// The moved roots' places, ahead of what reads them in the scene.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MoversPlaced;

/// Places what is made and attached, and each moved root ahead of the scene's culls and keys.
pub fn plugin(app: &mut App) {
    app.init_resource::<MovedModels>()
        .add_observer(place_inserted)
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
