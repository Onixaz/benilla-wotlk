//! A body standing in the world: what the engine needs to know about a unit, and nothing about
//! where it came from. The game puts [`WorldUnit`] on every unit and [`ViewerUnit`] on the one the
//! eye belongs to.
//!
//! State `WorldUnit` at the spawn, like `Transform`, when the body must be live the same frame:
//! the wire reconciler (`entities::publish_world_units`) runs right after the wire drain, a frame
//! late for anything spawned later. Its fields copy facts the game owns (`NetEntity::scale`,
//! `CollisionHeight`), refreshed on change.

use bevy::prelude::*;

/// The world object's hidden bit (`0x77f2f0`, static flag `0x4`): the body draws nothing whatever
/// the exterior cull would say.
#[derive(Component, Clone, Copy, Debug)]
#[component(storage = "SparseSet")]
pub struct ObjectHidden;

/// A unit whose map entity was made with the flag `0x2000` (`0x781ac6`), under which it is given no
/// liquid row's flags (`0x7a1c44`): its template's `type_flags` had `0x400000` as it was created
/// (`0x743853`). It still finds the liquid itself, but no step of it splashes and it leaves no foam
/// (`0x71cbbc`). A marker, not a [`WorldUnit`] field: it is a unit to every other reader.
#[derive(Component)]
pub struct NoLiquidFlags;

/// A unit body the world can act on: it wades, takes ground shade, claims a WMO room and holds a
/// rig palette slot. Every field is an engine fact; `benilla-protocol` is not a dependency here.
#[derive(Component, Clone, Copy, Debug)]
#[component(storage = "SparseSet")]
pub struct WorldUnit {
    /// Whether this body displaces water (a ripple ring and a wake): a creature or a player does,
    /// a chest or a spell's ground anchor does not. A field, so no spawn can leave it unstated.
    pub wades: bool,
    /// Whether the body is a unit, a creature or a player, whose ambient takes the area's character
    /// ambient (`crate::lighting::CharacterAmbient`): the entity creator (`0x743760`) flags unit
    /// bodies, and no GameObject, corpse or dynamic object.
    pub character_light: bool,
    /// The instance's model scale, as the ripple ring's radius input.
    pub scale: f32,
    /// The collision cylinder's height in yards, the ring's other input. Before the display
    /// resolves it is the reference's constructor default, never `0.0`, at which the body swims on
    /// dry land.
    pub height: f32,
    /// The whole-object model-space box the world may cull this body by: from inside a sealed WMO
    /// room the reference never submits an outdoor object (`crate::scene_list::object_step`). The game
    /// supplies the idle animation's authored CAaBox, unscaled; a body whose model has not resolved
    /// is culled as a degenerate box at its origin, not admitted. `None` is not the world's to
    /// decide: the transport, whose root `Visibility` its own tick writes.
    pub bound: Option<bevy::camera::primitives::Aabb>,
    /// A GameObject's room-link inputs (`0x7438e0`), from which the room claim links it
    /// (`0x7c2e70`) instead of from its feet. `None` for a unit, a player or a body whose model has
    /// not resolved.
    pub link: Option<ObjectLink>,
    /// Whether the reference head-links this body into its room groups (`0x7c1ff0` at `0x7c201c`):
    /// a GameObject's object-create flag bit `0x1` sets static flag `0x2` (`0x781ab2`-`0x781ab7`);
    /// units and dynamic objects tail-link.
    pub head_links: bool,
}

/// What a GameObject's room link reads of its model, in model space, unscaled (`0x7438e0`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectLink {
    /// The collision box's centre: the point the link casts from.
    pub anchor: Vec3,
    /// The header bounding box `[min, max]`: placed by the body's transform, it caps the cast's
    /// top and picks the other rooms the object is linked into. A degenerate box stands in as a
    /// point at the origin, as the reference's object update does.
    pub bbox: [Vec3; 2],
}

/// On an object whose model 12340 places again after its create: a transport's or trapdoor's as it is
/// made (`0x70b5c0`, `0x711b50`, `0x70d980`), a destructible building's state model once a rebuild
/// raises it (`0x70e50e`). It sets a building's flag `0x400` for good (`0x7b64f0`), and the shadow
/// maps then take the building and its props as moving scenery (`0x7bc8ec`).
#[derive(Component, Clone, Copy, Debug)]
pub struct MovedObject;

/// The viewer's own body; a marker because every use is a query filter.
#[derive(Component)]
#[component(storage = "SparseSet")]
pub struct ViewerUnit;
