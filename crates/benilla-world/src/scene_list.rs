//! The world scene's animate-list components, bounds and step keys: what the culls in
//! `benilla-scene` read and write, and what `benilla-world`'s emitters, ribbons, lights and
//! model lane read back without depending on `benilla-scene`.

use std::cmp::Reverse;
use std::sync::Arc;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use benilla_assets::coords::bevy_to_wow;

use crate::doodad_anim::DoodadAnimHost;

/// The model sphere's least radius (`0x780298`): at or below it the object update places a point.
const MIN_SPHERE: f32 = 0.001;

/// Which of the sort table's culls sets a model animating in its bucket, in their call order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum SortLane {
    /// A map chunk's doodads (`0x799d40` -> `0x799980`).
    Chunk,
    /// The bucket's objects (`0x793060`).
    Object,
    /// The doodads an exterior group linked into the bucket (`0x7987a0`).
    Group,
}

/// Which of the room walk's culls sets a model animating in its group, in their call order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum RoomLane {
    /// The group's doodads (`0x799b70`).
    Doodad,
    /// The objects linked into the group (`0x793270`).
    Object,
}

/// An entity's place in the map entity list (`0xaeedd0`), ascending from its head: `0x7c0670` via
/// `0x743760` head-links GameObjects, dynamic objects and `0x400000`-flagged units onto negative
/// keys, tail-links others onto positive keys.
#[derive(Component, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash, Default)]
pub struct MapLinkOrder(pub i64);

/// An entity's place in its room group's entity link list (`0x7c1ff0` into group `+0x84`),
/// ascending from its head: `0x7c201c` head-links static-flag `0x2` GameObjects onto negative
/// keys, tail-links the rest, and `0x7c2f80` relinks on a move past `0x780240`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash, Default)]
pub struct GroupLinkOrder(pub i64);

/// A WMO prop's place in the doodad list of each group naming it, which `0x7bf740` links in MODR
/// order: a prop of set 0 or the placement's own set at the tail (`0x7bf80a`), one of a set that
/// overrides them at the head (`0x7bf7fd` -> `0x7bf803`), so those go first, last named first.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub struct DoodadOrder {
    /// One place per group of `EmitterFade.room.groups`, ascending from the list's head.
    pub places: Arc<[i32]>,
}

impl DoodadOrder {
    /// A prop of set 0 or of the placement's own set, by its MODR index in each group.
    pub fn listed(modr: &[u16]) -> Self {
        Self {
            places: modr.iter().map(|&i| i32::from(i)).collect(),
        }
    }

    /// A prop of a set that overrides those, by its MODR index in each group.
    pub fn overriding(modr: &[u16]) -> Self {
        Self {
            places: modr.iter().map(|&i| -1 - i32::from(i)).collect(),
        }
    }

    /// The place in the `i`th group's list.
    pub fn place(&self, i: usize) -> Option<i32> {
        self.places.get(i).copied()
    }
}

/// An entity of a model frame's scene (12340's frame scene, `[frame+0x29c]`): the world scene's
/// walk (its culls, keys, visibility authority, card facing and parking) passes over it, as 12340's
/// world walk (`0x821a20` at `0x79ac13`) never reaches a frame's scene.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct FrameSceneMember;

/// A frame scene's model whose own model is not loaded yet, a stage whose art is still coming:
/// the frame's walk passes over it and everything hung under it (`test [model+0x10],1` at
/// `0x828a0c`-`0x828a12`, ahead of the child walk), so none of their effects step or draw
/// ([`FrameReach`]).
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct FrameUnloaded;

/// Whether a model of a frame's scene is reached by its frame's animate walk. A model frame puts
/// only its own model in its scene's animate list (`0x823f10(1)` at `0x9602b0`); the walk goes
/// down from it through loaded, attached children (`0x828a12`, `0x828f30`-`0x828f5e`), and only
/// that walk ticks a model's ribbons and particles (`0x980090` at `0x828e8a`, `0x8309c0` at
/// `0x828eca`) and lists its draws (`0x828eda`, `0x828f05`). A model detached from the frame's
/// stage (a select record another one replaced, `0x827560` at `0x4e3d1c`/`0x4e3d3e`) or one
/// under a stage still loading is reached by none. Here a frame's model stands under its frame's
/// root, and what the walk cannot reach is hidden on the way down, or under a [`FrameUnloaded`]
/// model: the model, or any parent up its chain, is `Visibility::Hidden` or unloaded. A detached
/// model takes every child with it, so an explicit `Visible` under a hidden node is not reached
/// either; a node with no `Visibility` (a joint) or an `Inherited` one passes the walk on.
#[derive(SystemParam)]
pub struct FrameReach<'w, 's, F: bevy::ecs::query::QueryFilter + 'static = ()> {
    #[allow(clippy::type_complexity)] // one query, a node's place in the walk
    nodes: Query<
        'w,
        's,
        (
            Option<&'static Visibility>,
            Has<FrameUnloaded>,
            Option<&'static ChildOf>,
        ),
        F,
    >,
}

impl<F: bevy::ecs::query::QueryFilter + 'static> FrameReach<'_, '_, F> {
    /// Whether the frame's walk reaches `model` ([`FrameReach`]); a model outside the hierarchy is.
    pub fn reached(&self, model: Entity) -> bool {
        frame_reached(model, |e| {
            self.nodes.get(e).ok().map(|(v, unloaded, p)| FrameNode {
                vis: v.copied(),
                unloaded,
                parent: p.map(ChildOf::parent),
            })
        })
    }
}

/// One node of a frame scene's hierarchy, as [`frame_reached`] reads it.
#[derive(Clone, Copy, Debug)]
pub struct FrameNode {
    pub vis: Option<Visibility>,
    /// It carries [`FrameUnloaded`].
    pub unloaded: bool,
    pub parent: Option<Entity>,
}

/// [`FrameReach::reached`] over any store: `node(e)` is `e`'s [`FrameNode`], `None` once `e` is
/// not in the hierarchy.
pub fn frame_reached(model: Entity, node: impl Fn(Entity) -> Option<FrameNode>) -> bool {
    let mut at = model;
    // Deeper than any model chain (a unit, a joint, a kit model, its joint, its item, ...).
    for _ in 0..64 {
        let Some(n) = node(at) else {
            break;
        };
        // Any hidden or unloaded node up the chain leaves the walk short of the model.
        if n.unloaded || n.vis == Some(Visibility::Hidden) {
            return false;
        }
        match n.parent {
            Some(p) => at = p,
            None => break,
        }
    }
    true
}

/// A unit's or GameObject's place in the scene animate list this frame: the culls set it
/// (`0x823f10` with 1), stop it (`0x823f10` with 0) or leave it out (`0x821c09`-`0x821c28`
/// drains the list at the frame's end), and its emitters and ribbons read it.
#[derive(Component, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct SceneAnimLinked(pub bool);

/// Whether this frame's culls kept a model for the scene to draw. A model they set animating only
/// by its distance (the left-out pass within 33.3 yd, `0x793510`; the doodad culls' 10 yd rule,
/// `0x799a79`, `0x7988fc`, `0x799c18`) is not kept. On a unit's or GameObject's root it covers the
/// batches under it; a placed doodad's is on each of its batches. Kept until a cull says
/// otherwise.
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
pub struct SceneKept(pub bool);

impl Default for SceneKept {
    fn default() -> Self {
        Self(true)
    }
}

/// Whether a unit's or GameObject's sphere reaches a shadow map this frame
/// ([`crate::ext_shadow::EntityCasts`]): the maps gather map entities by their own boxes, reading
/// no cull's answer (`0x7bb9d0`), so one the culls left out still casts.
#[derive(Component, Default, Clone, Copy, PartialEq, Eq, Debug)]
pub struct SceneCast(pub bool);

/// How a map entity that is no wire object reaches the animate list: a missile (`0x701d88`), an
/// effect model placed by position (`0x6f9926`), a shard emitter (`0x7fb674`), an aim marker
/// (`0x6fdefd`), or the area model a dynamic object draws (`0x7438ab`). It takes a
/// [`MapLinkOrder`] and stands in the culls by its own [`SceneBounds`].
#[derive(Component, Clone, Copy, Debug, PartialEq)]
#[require(SceneKept, SceneCast, SceneAnimLinked(true))]
pub struct MapModel {
    /// Where the left-out pass sets it animating.
    pub reach: ModelReach,
    /// The point its room link casts from, in model space (`0x780267`-`0x780282`).
    pub link_point: Vec3,
    /// Linked into every room its box overlaps (`0x7c2e70`, taken at `0x7c2fc4` for the entity bit
    /// `0x2000`), else into one (`0x7c2a70`).
    pub all_rooms: bool,
}

/// Which left-out models the sorted-models pass (`0x793450`) sets animating.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelReach {
    /// Those within 33.3 yd (`0x793510`), as any wire object.
    Near,
    /// All, by the entity bit `0x400` (`0x7934df`-`0x7934e6`).
    Any,
    /// All, and it sets itself animating in its own step, ahead of the culls (`0x701ed7`).
    SelfSet,
}

/// A model's attachment visibility tracks baked per sequence slot: the parent's animate samples
/// each into its per-attachment record byte (`0x82e550` at `0x830956`, `0x82b270` at `0x82e5b8`)
/// at the record's own bone state (`0x82e5a1`-`0x82e5ab`), which the child walk reads at
/// `0x828f50`.
#[derive(Component, Clone)]
pub struct AttachmentVisibility(pub Arc<benilla_formats::AttachmentVisibility>);

/// The attachment id on the [`ParentModel`](crate::model_fade::ParentModel) this attached child
/// model hangs from (`0x8316b0` stores the resolved slot); the parent's [`AttachmentVisibility`]
/// gates the child's effects (`0x828f50`/`0x828f57`).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachedSlot(pub u16);

/// A model detached from any attach parent (`0x6f8c59` compares attachment id -1 and `0x6f8c6b`
/// calls `0x8274f0`, clearing `+0x48` at `0x82751e`): the list walk treats it as its own
/// (`0x821bf5`), not as its [`ParentModel`](crate::model_fade::ParentModel) chain's child.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DetachedModel;

/// A parent model's attachment visibility tracks and its live clip state for sampling them.
type AttachmentClock = (
    &'static AttachmentVisibility,
    Option<&'static crate::rig_anim::AnimPlayer>,
    Option<&'static benilla_assets::ModelAnimations>,
);

/// The `Visibility` reads [`ModelLinks`] stays disjoint on from the scene's other
/// `Visibility` writers: the particle sim's child-draws, the liquid dev override's surfaces and
/// the far horizon's tiles.
pub(crate) type OwnVisFilter = (
    Without<crate::particles::ChildDraw>,
    Without<crate::liquid::LiquidSurface>,
    Without<crate::wdl::WdlTile>,
);

/// Reads a model root's scene animate list membership written by the frame's culls
/// (`0x823f10`): a placed doodad's [`DoodadAnimHost`] or a unit's or GameObject's
/// [`SceneAnimLinked`]. A root with neither yet judged is linked, and an attached child model
/// with neither reads its parent up the [`ParentModel`](crate::model_fade::ParentModel) chain,
/// since the list walk skips a child whose `+0x48` is set (`0x821bf5`/`0x821bf9`).
#[derive(SystemParam)]
pub(crate) struct ModelLinks<'w, 's> {
    hosts: Query<'w, 's, &'static DoodadAnimHost>,
    models: Query<'w, 's, &'static SceneAnimLinked>,
    parents: Query<'w, 's, &'static crate::model_fade::ParentModel>,
    slots: Query<'w, 's, &'static AttachedSlot>,
    detached: Query<'w, 's, &'static DetachedModel>,
    tracks: Query<'w, 's, AttachmentClock>,
    pub(crate) scene: crate::scene_draw::SceneShown<'w, 's, OwnVisFilter>,
    /// A frame scene's walk ([`FrameReach`]), for the effects of a [`FrameSceneMember`].
    pub(crate) frame: FrameReach<'w, 's, OwnVisFilter>,
}

/// The model whose cull verdict an effect follows.
enum JudgedModel<'a> {
    /// A placed doodad.
    Doodad(&'a DoodadAnimHost),
    /// A unit's or GameObject's root, or another attached visual's, and whether it is linked.
    Object(Entity, bool),
}

impl ModelLinks<'_, '_> {
    /// The model the culls judged for `root`: itself, or for an attached child the parent model up
    /// its chain, unless it is detached (`+0x48` clear, `0x821bf5`); `None` when none was.
    fn judged(&self, root: Entity) -> Option<JudgedModel<'_>> {
        let mut at = root;
        for _ in 0..crate::model_fade::MAX_MODEL_CHAIN {
            if let Ok(host) = self.hosts.get(at) {
                return Some(JudgedModel::Doodad(host));
            }
            if let Ok(link) = self.models.get(at) {
                return Some(JudgedModel::Object(at, link.0));
            }
            if self.detached.get(at).is_ok() {
                return None;
            }
            at = self.parents.get(at).ok()?.0;
        }
        None
    }

    /// Whether `root` is in this frame's animate list.
    pub(crate) fn linked(&self, root: Entity) -> bool {
        match self.judged(root) {
            Some(JudgedModel::Doodad(host)) => host.linked,
            Some(JudgedModel::Object(_, linked)) => linked,
            None => true,
        }
    }

    /// Whether this frame's culls kept `root` for the scene to draw. A model left out within its
    /// lane's reach still ticks its effects and draws none: `0x793551` sets it animating with its
    /// draw bits cleared (`0x793535`-`0x793546`), which its effect pass tests after the tick
    /// (`0x828eda`, `0x828f05`).
    pub(crate) fn drawn(&self, root: Entity) -> bool {
        match self.judged(root) {
            Some(JudgedModel::Doodad(host)) => host.kept,
            Some(JudgedModel::Object(model, _)) => self.scene.drawn(model),
            None => true,
        }
    }

    /// Whether an attached child model `model` is shown: each [`AttachedSlot`] up its parent chain
    /// samples the parent's attachment visibility track (`0x828f50`/`0x828f57` read the byte
    /// `0x82e550` writes at `0x82e5b8`), and the child root's visibility hides it too (benilla's
    /// own hide, not the slot byte: a nocked ammo root, an off-map prop). `shared_now` is the
    /// scene clock in seconds.
    pub(crate) fn shown(&self, model: Entity, shared_now: f64) -> bool {
        if !self.scene.holds(model) || !self.scene.shown(model) {
            return false;
        }
        let mut at = model;
        for _ in 0..crate::model_fade::MAX_MODEL_CHAIN {
            let (Ok(slot), Ok(parent)) = (self.slots.get(at), self.parents.get(at)) else {
                break;
            };
            let parent = parent.0;
            if let Ok((tracks, player, anims)) = self.tracks.get(parent) {
                if !tracks.0.is_empty() {
                    let clock = AttachmentPose {
                        player,
                        animations: anims,
                    }
                    .bone_play(tracks.0.bone(slot.0), shared_now);
                    if !tracks.0.shown(slot.0, clock.seq, clock.time, shared_now) {
                        return false;
                    }
                }
            }
            at = parent;
        }
        true
    }
}

/// A parent model's live clip state for sampling an attachment record's track at the record's own
/// bone (`0x82e5a1`-`0x82e5ab` indexes the bone state array by the record's bone at `+0x4`).
#[derive(Clone, Copy)]
pub struct AttachmentPose<'a> {
    pub player: Option<&'a crate::rig_anim::AnimPlayer>,
    pub animations: Option<&'a benilla_assets::ModelAnimations>,
}

/// A host model's live clip state for [`AttachmentPose::bone_play`], as a query item.
pub type BoneHostQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static crate::rig_anim::AnimPlayer,
        &'static benilla_assets::ModelAnimations,
    ),
>;

impl<'a> AttachmentPose<'a> {
    /// The pose sampler for one host queried as [`BoneHostQuery`].
    pub fn from_host(
        (player, animations): (
            &'a crate::rig_anim::AnimPlayer,
            &'a benilla_assets::ModelAnimations,
        ),
    ) -> Self {
        Self {
            player: Some(player),
            animations: Some(animations),
        }
    }

    /// The bone state posing `bone` at scene time `now_ms` (or `shared_now` in seconds when
    /// `now_ms` is `None`): the player's (with inheritance and smoothstep blend, `0x82b280`,
    /// `0x82b3ca`), else the loader idle at t = 0.
    pub fn bone_play_at(
        &self,
        bone: u16,
        now_ms: Option<i64>,
        shared_now: f64,
    ) -> benilla_formats::TrackClock {
        let now_ms = now_ms.unwrap_or_else(|| (shared_now * 1000.0).round() as i64);
        if let (Some(player), Some(anims)) = (self.player, self.animations) {
            if !player.armed_bones().is_empty() {
                return player.bone_clock(bone, anims, now_ms);
            }
        }
        benilla_formats::TrackClock::primary(self.animations.and_then(|a| a.idle_seq()), 0.0)
    }

    /// The bone state posing `bone` at `shared_now` seconds ([`Self::bone_play_at`]).
    pub fn bone_play(&self, bone: u16, shared_now: f64) -> benilla_formats::TrackClock {
        self.bone_play_at(bone, None, shared_now)
    }
}

/// The order of the models set in one sort-table lane, ascending = the reference's set order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum SortTie {
    /// The chunk lane: the area's rank in the distance sort (`0x7b5950`: nearest bounds first,
    /// ordered at `0x7b5b4c` by `0x7b47f0`), the chunk's rank in its area's walk (`0x7d6bf0`),
    /// then the doodad's index in the chunk's MCRF list (`0x7c6150` tail-links). `0x792d80`
    /// tail-links each chunk into its bucket list at `0x792de6`, and `0x799d40` walks from the head.
    Chunk { area: u32, chunk: u32, mcrf: u32 },
    /// The object lane: the map entity list reversed by the bucket's head link (`0x792f46`).
    Object(Reverse<MapLinkOrder>),
    /// The exterior-group lane: cull bucket, the defs' prepare order (`0x7b6110` at `0x7b6412`),
    /// a moved placement's after the rest (`0x792bd0`), group (`0x7bde50`), then the place in its
    /// doodad list (`0x79995f`).
    Group {
        cull_bucket: u8,
        place: u32,
        group: u16,
        modr: i32,
    },
}

/// The order of the models set in one room-walk lane, ascending = the reference's set order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum RoomTie {
    /// The doodad lane: the doodad's place in the group's list (`0x7bf740`).
    Doodad(i32),
    /// The object lane: the group's entity link list (`0x7c1ff0` head-links GameObjects,
    /// tail-links the rest; `0x7c2f80` refills it past `0x780240`).
    Object(GroupLinkOrder),
}

/// The exterior group a room was reached from, ascending = the order the culls walk them in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct ExteriorRoot {
    /// Its cull bucket (`0x79a7fa`); [`Self::AFTER_TABLE`] when `0x799f80` culled it.
    pub bucket: u8,
    /// Its placement's place in the bucket's list (`0x7b6110` at `0x7b6412`).
    pub place: u32,
    /// The group (`0x7bde50`).
    pub group: u16,
}

impl ExteriorRoot {
    /// Past every bucket: `0x799f80` runs after the sort-table cull (`0x79aa56`).
    pub const AFTER_TABLE: u8 = u8::MAX;
}

/// What listed a room for the room walk, ascending = the reference's set order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum RoomPlace {
    /// Not a listed room but an exterior group of a moved placement indoors, by the placement's
    /// place: `0x799f80` culls its doodads and objects with the group, before the room walk.
    Late(u32),
    /// The moved placement the eye is in beside the viewer's (`0xcd87a0`), walked first
    /// (`0x79a99e`).
    Moved,
    /// The viewer's containing placement (`0xcd87a4`): `0x79aa2c` walks its portals and tail-links
    /// the visited groups (`0x799366`) before the sort-table cull (`0x79aa56`).
    Viewer,
    /// The walk from an exterior group the culls kept (`0x79a160` -> `0x7b3a10`).
    Other(ExteriorRoot),
}

/// Which part of the sorted-models pass's list an object sits in, in list order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum LeftOut {
    /// Linked into an interior group, listed when the map prepared it (`0x792edb`).
    Interior,
    /// Left out by the cull or spliced by the clear.
    Rejected,
}

/// The sorted-models pass's order within its list, ascending = the order `0x793450` walks it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum LeftOutTie {
    /// Interior-linked objects, tail-linked while the map entity list is walked from its head
    /// (`0x7b5590` at `0x7b55c0`, tail link `0x792ee1`).
    Interior(MapLinkOrder),
    /// Rejected objects: each bucket list is walked from its head (`0x793060` at
    /// `0x793205`-`0x79324b`), its head link (`0x792f46`) reversing the map entity list.
    Rejected(Reverse<MapLinkOrder>),
}

/// Where the world scene's render sets a model animating; ascending is the set order, so the key
/// walk runs it descending.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum SetStep {
    /// The sort table's cull (`0x79a790`): bucket, lane, then the lane's set order.
    SortTable(u8, SortLane, SortTie),
    /// The room walk (`0x79a260`): what listed the room, visit rank (`0x799310`, `0x799366`),
    /// group, lane and set order (`0x799b70`, `0x793270`).
    Room(RoomPlace, u16, u16, RoomLane, RoomTie),
    /// The sorted-models pass (`0x793450`): its list's part, the bucket a rejected object was
    /// listed from, then its order.
    LeftOut(LeftOut, u8, LeftOutTie),
}

/// What this frame's culls do to a model: set it animating (`0x823f10` with 1), stop it
/// (`0x823f10` with 0), or reach neither call.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum ModelStep {
    /// Set animating at this step; links at the animate list's head only while unlinked.
    Set(SetStep),
    /// Stopped then set animating (`0x799c2f` with 0, then `0x791e33` with 1): unlinks and
    /// head-links anew at this step.
    SetAfterStop(SetStep),
    /// Set animating at this step by a doodad cull's 10 yd rule alone (`0x799a79`, `0x7988fc`,
    /// `0x799c18`): the scene does not draw it.
    SetNear(SetStep),
    /// Stop animating: unlinks from the animate list.
    Stop,
    /// Neither set nor stopped this frame: no cull reaches it or the scene add returns past its
    /// fade (`0x791e8b`/`0x791e98`/`0x791e9c`), so it is not linked and does not animate or fire.
    NotReached,
}

impl ModelStep {
    /// The step the model is set animating at.
    pub fn set(self) -> Option<SetStep> {
        match self {
            Self::Set(step) | Self::SetAfterStop(step) | Self::SetNear(step) => Some(step),
            Self::Stop | Self::NotReached => None,
        }
    }

    /// Whether the culls keep the model for the scene to draw: the left-out pass (`0x793450`) and
    /// the 10 yd rule only set it animating.
    pub fn kept(self) -> bool {
        match self {
            Self::Set(step) | Self::SetAfterStop(step) => !matches!(step, SetStep::LeftOut(..)),
            Self::SetNear(_) | Self::Stop | Self::NotReached => false,
        }
    }
}

/// A linked model's place in the walk of the animate list from its head, ascending: the reverse of
/// the set order, since `0x823f10` links at the head (`0x823f3b`-`0x823f4b`), ties carried by
/// [`SetStep`] and entity. The time advance (`0x81c9f1`-`0x81c9fd`) and the animate
/// (`0x821bee`-`0x821c07`) walk the one list `[scene+0x28]` in this order.
pub fn walk_key(step: SetStep, entity: Entity) -> Reverse<(SetStep, Entity)> {
    Reverse((step, entity))
}

/// This frame's animate list as its readers outside the key walk see it: each model the culls set
/// animating, by its [`SetStep`]. Rebuilt by every frame's culls, as the animate drains the list at
/// the frame's end (`0x821c09`-`0x821c28`). The animate updates each listed root in walk order
/// ([`walk_key`]), which re-files its lights in the scene's lamp grid (`0x821bfd` -> `0x828a00`,
/// `0x828af4` -> `0x835690`): the order [`crate::lighting`]'s group pick offers a cell's lamps in.
#[derive(Resource, Default, Debug)]
pub struct AnimateSteps(bevy::ecs::entity::EntityHashMap<SetStep>);

impl AnimateSteps {
    /// Empties the list for a new frame's culls.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// The culls set `model` animating at `step`.
    pub fn link(&mut self, model: Entity, step: SetStep) {
        self.0.insert(model, step);
    }

    /// The step `model` was set animating at this frame, `None` when it is not on the list.
    pub fn step(&self, model: Entity) -> Option<SetStep> {
        self.0.get(&model).copied()
    }
}

/// The world-space WoW box of a model-space box under a world frame.
pub fn world_box(world: &GlobalTransform, min: Vec3, max: Vec3) -> (Vec3, Vec3) {
    // Each axis of the box adds its own least and most, which its eight corners reach.
    let a = world.affine();
    let mut lo = Vec3::from(a.translation);
    let mut hi = lo;
    for (axis, near, far) in [
        (a.matrix3.x_axis, min.x, max.x),
        (a.matrix3.y_axis, min.y, max.y),
        (a.matrix3.z_axis, min.z, max.z),
    ] {
        let (p, q) = (Vec3::from(axis) * near, Vec3::from(axis) * far);
        lo += p.min(q);
        hi += p.max(q);
    }
    let (p, q) = (Vec3::from(bevy_to_wow(lo)), Vec3::from(bevy_to_wow(hi)));
    (p.min(q), p.max(q))
}

/// A body's model header box and bounding radius, model space in Bevy axes and unscaled: what its
/// object update (`0x780240`) places as the scene entity's box and sphere, the sphere centred on
/// the box (`0x4f5e80`). Absent before the model resolves, which places a point at the origin.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
#[require(SceneKept, SceneCast)]
pub struct SceneBounds {
    /// The header box `[min, max]`.
    pub bbox: [Vec3; 2],
    /// The header bounding radius.
    pub radius: f32,
}

/// A scene entity's box and sphere this frame, as the object update places them (`0x780240`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Placed {
    /// The world box in WoW axes, `(min, max)`.
    pub world_box: (Vec3, Vec3),
    /// The sphere's centre in Bevy space.
    pub centre: Vec3,
    /// The sphere's radius.
    pub radius: f32,
}

impl Placed {
    /// Places `bounds` under a body's world frame: the sphere scaled by the frame's WoW x axis, a
    /// radius at or below [`MIN_SPHERE`] a point at the origin (`0x780298`), and a box with no
    /// volume on some axis the origin too (`0x7802f1`-`0x78030a`).
    pub fn of(bounds: Option<&SceneBounds>, world: &GlobalTransform) -> Self {
        let origin = world.translation();
        let at = Vec3::from(bevy_to_wow(origin));
        let Some(b) = bounds else {
            return Self {
                world_box: (at, at),
                centre: origin,
                radius: 0.0,
            };
        };
        let [min, max] = b.bbox;
        let (centre, radius) = if b.radius > MIN_SPHERE {
            // The frame's first row, WoW's x, is Bevy's z (`0x78025c`-`0x78027d`).
            let scale = world.affine().matrix3.z_axis.length();
            (world.transform_point((min + max) * 0.5), b.radius * scale)
        } else {
            (origin, 0.0)
        };
        let world_box = if max.cmpgt(min).all() {
            world_box(world, min, max)
        } else {
            (at, at)
        };
        Self {
            world_box,
            centre,
            radius,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame's walk goes down from its own model and a detached node takes every child with it
    /// (`0x828a12`, `0x828f30`-`0x828f5e`; `0x827560` at `0x4e3d1c`): any hidden or unloaded node
    /// up a model's chain leaves it unreached, an explicit `Visible` below included; joints
    /// (no `Visibility`) and `Inherited` nodes pass the walk on.
    #[test]
    fn a_hidden_or_unloaded_node_anywhere_up_the_chain_leaves_the_model_unreached() {
        let e = |i: u32| Entity::from_raw_u32(i).unwrap();
        // root 1 -> unit 2 -> joint 3 -> kit 4
        let walk = |vis: [Option<Visibility>; 4], unloaded: Option<u32>| {
            frame_reached(e(4), |at| {
                let i = (1..=4).find(|&i| e(i) == at)?;
                Some(FrameNode {
                    vis: vis[(i - 1) as usize],
                    unloaded: unloaded == Some(i),
                    parent: (i > 1).then(|| e(i - 1)),
                })
            })
        };
        let (v, h, inh) = (
            Some(Visibility::Visible),
            Some(Visibility::Hidden),
            Some(Visibility::Inherited),
        );
        assert!(walk([v, inh, None, inh], None), "shown all the way down");
        assert!(
            !walk([v, h, None, inh], None),
            "a hidden unit takes its kit"
        );
        assert!(
            !walk([v, h, None, v], None),
            "an explicit Visible below a hidden unit is not reached: 12340 has no such override"
        );
        assert!(
            !walk([h, v, None, v], None),
            "a hidden root takes everything under it"
        );
        assert!(!walk([v, inh, None, h], None), "the model itself hidden");
        assert!(
            !walk([v, inh, None, inh], Some(1)),
            "an unloaded stage up the chain"
        );
        assert!(
            !walk([v, inh, None, inh], Some(4)),
            "the model itself unloaded"
        );
    }
}
