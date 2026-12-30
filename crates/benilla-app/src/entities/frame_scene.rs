//! The units of a model frame's scene. 12340 gives each model frame a scene of its own
//! (`[frame+0x29c]`, made by `0x81c080` at `0x95f650`) and builds the frame's model in it with the
//! code that builds a world model: a live unit's world model is cloned into it (`0x81f970` at
//! `0x5975b0`), a creature display is dressed by the creature-display code the world calls
//! (`0x4f20c0`). The world advances and walks its own scene (`0x81c9c0` at `0x79ac08`, `0x821a20` at
//! `0x79ac13`), a frame its own (`0x960313`, `0x95ff39`), so nothing of the world's scene touches a
//! frame's model.
//!
//! Benilla's equivalent is a [`FrameBody`] root, dressed by [`super::attach`] as a world unit is.
//! It holds what a world unit's [`NetEntity`] holds, in a component of its own, so it is no world
//! object: every system that reads `NetEntity` (the net, movement, targeting, nameplates, sound,
//! chat and the rest) cannot match it, with no filter of its own. The dressing path reads either
//! through [`Body`]. What the dressing path stamps only for the world's scene (its bounds and
//! culls, picking, ground shade, interior light, the appear ramp, collision) it leaves off a
//! frame's unit, and every entity it spawns for one takes the frame's [`RenderLayers`], so the
//! world's views never draw it.

use bevy::camera::visibility::RenderLayers;
use bevy::prelude::*;

use benilla_world::scene_list::FrameSceneMember;

use crate::net::NetEntity;

/// A unit of a model frame's scene: its kind, display and scale, as a world unit's [`NetEntity`]
/// gives them, and the frame's layer. Its rig is a stage's ([`crate::portrait::StageRig`]): the
/// world-view parker judges world rigs against the world's camera alone.
#[derive(Component, Clone)]
#[require(crate::portrait::StageRig = crate::portrait::StageRig, FrameSceneMember)]
pub(crate) struct FrameBody {
    pub(crate) net: NetEntity,
    /// The frame's layer, which every entity of the unit's model takes.
    pub(crate) layer: RenderLayers,
}

/// What the dressing path reads a unit's kind, display and scale from: a world unit's
/// [`NetEntity`] or a frame unit's [`FrameBody`]. Read it with [`body`].
pub(crate) type Body = AnyOf<(&'static NetEntity, &'static FrameBody)>;

/// The unit's [`NetEntity`] data, and its frame's body when it is a frame's unit.
pub(crate) fn body<'a>(
    (net, frame): (Option<&'a NetEntity>, Option<&'a FrameBody>),
) -> (&'a NetEntity, Option<&'a FrameBody>) {
    match (net, frame) {
        (_, Some(f)) => {
            debug_assert!(net.is_none(), "a frame's unit is no world object");
            (&f.net, Some(f))
        }
        (Some(n), None) => (n, None),
        // `AnyOf` matches only an entity with one of the two.
        (None, None) => unreachable!("AnyOf matched neither"),
    }
}

/// The scene a unit's model is built in: the world's, or a model frame's on its layer.
#[derive(Clone, Copy)]
pub(crate) enum SceneOf<'a> {
    World,
    Frame(&'a RenderLayers),
}

impl<'a> SceneOf<'a> {
    pub(crate) fn of(frame: Option<&'a FrameBody>) -> Self {
        frame.map_or(Self::World, |f| Self::Frame(&f.layer))
    }

    /// Whether the model is built in the world's scene, which alone gets the world scene's marks.
    pub(crate) fn is_world(self) -> bool {
        matches!(self, Self::World)
    }

    /// Puts the frame's layer and scene mark on `entity`; a world model's entities keep neither.
    pub(crate) fn place(self, commands: &mut Commands, entity: Entity) {
        if let Self::Frame(l) = self {
            commands
                .entity(entity)
                .insert((l.clone(), FrameSceneMember));
        }
    }

    /// Spawns a model entity of this scene in one command: `common`, plus the world scene's marks
    /// (`world`, built only for the world) or the frame's layer and scene mark. A world entity
    /// gets the same single spawn it had before frames shared the path.
    pub(crate) fn spawn<'c, B: Bundle, W: Bundle>(
        self,
        commands: &'c mut Commands,
        common: B,
        world: impl FnOnce() -> W,
    ) -> bevy::ecs::system::EntityCommands<'c> {
        match self {
            Self::World => commands.spawn((common, world())),
            Self::Frame(l) => commands.spawn((common, l.clone(), FrameSceneMember)),
        }
    }
}
