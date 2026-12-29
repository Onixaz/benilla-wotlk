//! The world scene's animate list: the order the frame's model keys fire in.
//!
//! The scene's time advance (`0x81c9c0` at `0x79ac08`) fires every animating model's keys in one
//! walk of the list from its head (`0x81c9f1`-`0x81c9fd`), unlinking nothing; the animate
//! (`0x821a20` at `0x79ac13`) drains the list at the frame's end (`0x821c09`-`0x821c28`), so each
//! frame's culls rebuild it. A model links at the head only while unlinked (`0x823f10`, `0x823f35`-
//! `0x823f4b`) and unlinks on an explicit stop (`0x823f5c`-`0x823f7c`), so the walk runs the
//! reverse of the order this frame's culls set the linked models.
//!
//! A cull stops a model only explicitly: a doodad the frustum or occlusion rejects is set
//! animating within 10 yd of the camera and stopped beyond (`0x799a79` -> `0x799aab`/`0x799a8c`,
//! `0x7988fc` -> `0x798926`/`0x79890f`, `0x799c18` -> `0x799c2f`); a kept doodad is set by the
//! scene add (`0x791cb0` at `0x799a2a`/`0x7988b3`/`0x799ca8`), which returns before setting it
//! animating (`0x791e33`) past its distance fade (`0x791d65`/`0x791d6a` skips the feather at alpha
//! 1.0 from `0x791d5a`; objectFade clear at `0x791d50`/`0x791d5f` also skips the fade, #585). A
//! doodad whose fade level is below the class of the chunk (`0x7999bc`), bucket (`0x798821`) or
//! room (`0x799bb2`) that comes to it is passed over by that list; the
//! room walk's 10 yd test runs before
//! its view test for every doodad, so an interior doodad past 10 yd that a view keeps is stopped
//! and then set again (`0x799c2f` with 0, `0x799ca8` -> `0x791e33` with 1) while its fade is above
//! zero, relinking at the head; an object left out is set by the sorted-models pass within 33.3 yd
//! and stopped beyond (`0x793510` -> `0x793551` with 1/0), the stalker model always stopped there
//! (`0x7934d8` -> `0x79354d`). The chunk box `[chunk+0x4c]` (`0x7c5220`,
//! top raised to each listed doodad read so far at `0x7b4fb5`) and exterior-group box `[group+0x24]` (grown by each placed doodad's box at
//! `0x7b4fa0`/`0x7b4feb`) come from the facet map; a map doodad is reached only through the chunks
//! whose MCRF lists name it (`0x799d40` -> `0x799980`), each 4×4 chunk block overlapping the
//! frustum corners' chunk rect (`0x7d6ccc` -> `0x7d6690`) kept by the terrain chunk cull's
//! frustum (`0x799df5`), volumes (`0x799e06`) and buffer box (`0x799e18`) tests, the doodad then
//! passing its own sphere frustum and buffer query (`0x799a18`), and takes the first of those
//! chunks in the walk; a model no such chunk reaches,
//! or whose bucket or room this frame's culls do not visit, is not reached and stays unlinked.
//! [`ModelStep`] is each step function's answer.
//!
//! The render sets them in its culls. First the sort table's (`0x79a790`, at `0x79aa56` or
//! `0x79ab22`), its 64 distance buckets from the nearest (`0x79a7f0`-`0x79a848`): in each, the map
//! chunks' doodads (`0x799d40` at `0x79a7f2`), the objects (`0x793060` at `0x79a806`), then the
//! doodads of the buildings' exterior groups (`0x7987a0` at `0x79a830`), and last the bucket's
//! terrain and occluder clips into the occlusion buffer (`0x793760` at `0x79a836`). Then the room walk
//! (`0x79a260` at `0x79ab2a`), group by group: its doodads (`0x799b70` at `0x79a2eb`), then its
//! objects (`0x793270` at `0x79a30b`). Last the sorted-models pass (`0x793450` at `0x79ab2f`)
//! walks the objects the culls left out, the interior-linked ones listed when the map prepared
//! them (`0x792edb`) and then the ones the frustum rejected (`0x793205`), and sets each within
//! 33.3 yd of the camera (`0x793510`, `0x793551`). [`SetStep`]'s order is that call order.
//!
//! A bucket is the distance along the camera's horizontal facing times `0.03` (33.3 yd a bucket):
//! the nearest corner of an object's box (`0x792e60`), a map chunk's facing-near grid corner vertex
//! at its terrain height (`0x7c3e70` -> `0x792d80`; the bucket plane's z is 0 at `0xcd8f98`, so its
//! bucket equals the box's nearest corner `0x790650`) and of an exterior group's (`0x792ad0`), and an exterior group
//! doodad's sphere near edge (centre less its radius, `0x799920`), never below its group's
//! (`0x7998a0`). Within one lane the reference keeps
//! the map's link order: a bucket's objects fire in map entity list order (`0x7b5590` head-links
//! into the bucket at `0x792f46`, walked from its head at `0x793060`); an exterior group's doodads
//! follow cull bucket, the map object defs'
//! prepare order (`0x7b6110` at `0x7b6412`), group (`0x7bde50`) and the group's MODR list
//! (`0x7bf740`, `0x79995f`); each portal walk's visited groups tail-link into the room walk's
//! list in visit order (`0x799310`, tail-linked at `0x799366`): the second containing placement
//! (`0xcd87a0`, a moved one beside the viewer's) walks at `0x79a99e`, then the viewer's
//! (`0xcd87a4`) at `0x79aa2c`, both before the sort-table cull (`0x79aa56`), whose exterior-group
//! cull walks on from each group it keeps (`0x79a160` -> `0x7b3a10` -> `0x7ad350`), so any other
//! room is listed by the bucket and place of the exterior group that reached it, and one no kept
//! exterior group reaches is in no list. Indoors a moved placement's exterior groups are culled
//! after the table, each with its doodads and objects at once (`0x799f80`). Each group's MODR list and its entity link list
//! (`0x7c1ff0` head-links GameObjects at `0x7c201c`, tail-links the rest, and `0x7c2f80` refills
//! it on a move past `0x780240`) order the room lanes, the walk skipping an exterior group of any
//! placement but the viewer's (`0x79a2ad`-`0x79a2ba`); and the sorted-models pass walks interior-linked objects in map
//! entity list order (`0x792ee1`) then rejected ones per bucket in reverse map entity list order
//! (`0x793205`-`0x79324b`). The walk runs the set order backwards, so [`SetStep`] carries each
//! lane's set order; the chunk lane's is the areas' distance order (`0x7b5950`, ordered at
//! `0x7b5b4c` by `0x7b47f0`), the chunk's rank in its area's walk (`0x7d6bf0`), which `0x792d80`
//! tail-links into its bucket list at `0x792de6` (`0x6ded60`), then the doodad's MCRF index
//! (`0x7c6150` tail-links).

use std::cmp::Reverse;
use std::sync::Arc;

use bevy::camera::primitives::Frustum;
use bevy::camera::Projection;
use bevy::ecs::system::SystemParam;
use bevy::math::Vec3A;
use bevy::prelude::*;

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_assets::WmoModel;

use crate::doodad_anim::DoodadAnimHost;
use crate::terrain_stream::{AreaOrder, FacetMap, ViewFocus};
use crate::wmo_portal::{
    CameraInteriorClaim, InteriorClaim, SortPortalView, UnitWmoRoom, WmoMovedPlacement,
    WmoPlacementId, WmoPlacementOrder, WmoPortalInstance, WmoRoom,
};

/// The bucket scale (`0x792f1b`): one bucket per 33.3 yd.
const BUCKET_SCALE: f32 = 0.03;

/// The table's bucket count: a distance past the last is in no bucket and never set animating.
const BUCKETS: i32 = 64;

/// A WMO group the sort table takes from outdoors: `0x8` or `0x10000` (`0x792ad0`, `0x79a2b5`).
const SORTED_GROUP: u32 = 0x10008;

/// The sorted-models pass's reach, squared (`0x793510`): a left-out object within 33.3 yd of the
/// camera is still set animating.
const NEAR_SQ: f32 = 1111.1111;

/// A rejected doodad's reach, squared (`0x9e8cc8`, `0x799a79`): within 10 yd of the camera it is
/// still set animating.
const DOODAD_NEAR_SQ: f32 = 100.0;

/// The model sphere's least radius (`0x780298`): at or below it the object update places a point.
const MIN_SPHERE: f32 = 0.001;

/// The map chunk's side, the grid a map chunk's corners sit on.
const CHUNK: f32 = benilla_formats::CHUNK_SIZE;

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

/// An entity's place in the map entity list (`0xaeedd0`), ascending from its head: `0x7c0670` via `0x743760` head-links GameObjects, dynamic objects and `0x400000`-flagged units onto negative keys, tail-links others onto positive keys.
#[derive(Component, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash, Default)]
pub struct MapLinkOrder(pub i64);

/// An entity's place in its room group's entity link list (`0x7c1ff0` into group `+0x84`), ascending from its head: `0x7c201c` head-links static-flag `0x2` GameObjects onto negative keys, tail-links the rest, and `0x7c2f80` relinks on a move past `0x780240`.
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
    fn place(&self, i: usize) -> Option<i32> {
        self.places.get(i).copied()
    }
}

/// An entity of a model frame's scene (12340's frame scene, `[frame+0x29c]`): the world scene's
/// walk (its culls, keys, visibility authority, card facing and parking) passes over it, as 12340's
/// world walk (`0x821a20` at `0x79ac13`) never reaches a frame's scene.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct FrameSceneMember;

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
    Option<&'static bevy::animation::AnimationPlayer>,
    Option<&'static benilla_assets::ModelAnimations>,
    Option<&'static DoodadAnimHost>,
    Option<&'static bevy::animation::transition::AnimationTransitions>,
    Option<&'static crate::rig_anim::SecondaryAnimNodes>,
    Option<&'static crate::rig_anim::KeyBoneAnims>,
    Option<&'static crate::rig_anim::RigPose>,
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
            if let Ok((tracks, player, anims, host, transitions, secondary, key_bones, rig)) =
                self.tracks.get(parent)
            {
                if !tracks.0.is_empty() {
                    let clock = AttachmentPose {
                        player,
                        animations: anims,
                        host,
                        transitions,
                        secondary,
                        key_bones,
                        rig,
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
    pub player: Option<&'a bevy::animation::AnimationPlayer>,
    pub animations: Option<&'a benilla_assets::ModelAnimations>,
    pub host: Option<&'a DoodadAnimHost>,
    pub transitions: Option<&'a bevy::animation::transition::AnimationTransitions>,
    pub secondary: Option<&'a crate::rig_anim::SecondaryAnimNodes>,
    pub key_bones: Option<&'a crate::rig_anim::KeyBoneAnims>,
    pub rig: Option<&'a crate::rig_anim::RigPose>,
}

/// A host model's live clip state for [`AttachmentPose::bone_play`], as a query item: its player
/// and models plus the transition, secondary, key-bone and rig state the bone-state sample reads.
pub type BoneHostQuery<'w, 's> = Query<
    'w,
    's,
    (
        &'static bevy::animation::AnimationPlayer,
        &'static benilla_assets::ModelAnimations,
        Option<&'static DoodadAnimHost>,
        Option<&'static bevy::animation::transition::AnimationTransitions>,
        Option<&'static crate::rig_anim::SecondaryAnimNodes>,
        Option<&'static crate::rig_anim::KeyBoneAnims>,
        Option<&'static crate::rig_anim::RigPose>,
    ),
>;

/// The file sequence slot a graph node plays, through its baked pose clip or its clip record.
fn node_sequence(
    anims: &benilla_assets::ModelAnimations,
    node: bevy::animation::graph::AnimationNodeIndex,
) -> Option<usize> {
    if let Some(pn) = anims.pose.node(node) {
        if let Some(clip) = anims.clips.get(pn.clip as usize) {
            return Some(clip.seq_index);
        }
    }
    if let Some(seq) = anims.pose.seq_for_node(node) {
        return Some(seq);
    }
    anims
        .clips
        .iter()
        .find(|c| c.node == node)
        .map(|c| c.seq_index)
}

/// The sequence slot and clip time a player poses `bone` at: a masked primary node covering the
/// bone (the nearest key-bone ancestor's play, the one with the larger root), else the base
/// clip's main node, else the heavier base node. The secondary slot and blend factor follow the
/// bone state's second sequence (`0x82b3ca`-`0x82b447`): the heaviest other node applying to the
/// bone, weighted against the primary, with a masked primary's unmasked base excluded from the
/// secondary slot.
fn bone_player_play(
    player: &bevy::animation::AnimationPlayer,
    anims: &benilla_assets::ModelAnimations,
    transitions: Option<&bevy::animation::transition::AnimationTransitions>,
    secondary: Option<&crate::rig_anim::SecondaryAnimNodes>,
    key_bones: Option<&crate::rig_anim::KeyBoneAnims>,
    rig: Option<&crate::rig_anim::RigPose>,
    bone: u16,
) -> Option<benilla_formats::TrackClock> {
    let pose = &anims.pose;
    let bone_mask = pose.bone_masks.get(bone as usize).copied().unwrap_or(0);
    let main = transitions.and_then(|t| t.get_main_animation());
    // `(mask root, weight, node index, sequence, clip time)`
    let mut masked: Option<(u16, f32, usize, usize, f32)> = None;
    let mut base: Option<(f32, usize, usize, f32)> = None;
    let mut main_play: Option<(usize, f32, f32)> = None;
    // A vehicle key-bone play (`0x756f80`) is a primary sequence on that key bone's subtree; it
    // outranks a graph node rooted at the same bone.
    if let (Some(slots), Some(rig)) = (key_bones, rig) {
        for slot in &slots.slots {
            if slot.finished && !slot.looping {
                continue;
            }
            let Some(root) = pose.key_bone(slot.key_bone) else {
                continue;
            };
            if !rig.in_bone_subtree(bone, root) {
                continue;
            }
            let Some(seq) = anims.clips.get(slot.clip).map(|c| c.seq_index) else {
                continue;
            };
            let better = match masked {
                None => true,
                Some(m) if root != m.0 => root > m.0,
                Some(_) => true,
            };
            if better {
                masked = Some((root, f32::INFINITY, usize::MAX, seq, slot.elapsed));
            }
        }
    }
    for (node, active) in player.playing_animations() {
        if secondary.is_some_and(|s| s.contains(*node)) {
            continue;
        }
        let Some(seq) = node_sequence(anims, *node) else {
            continue;
        };
        let time = active.seek_time();
        let weight = active.weight();
        let (mask, root) = pose
            .node(*node)
            .map_or((0, 0), |pn| (pn.mask, pn.mask_root));
        if mask != 0 {
            // A masked node plays on its key bone's subtree; a bone its mask skips keeps the base.
            if bone_mask & mask != 0 {
                continue;
            }
            let better = match masked {
                None => true,
                Some(m) if root != m.0 => root > m.0,
                Some(m) => match weight.total_cmp(&m.1) {
                    std::cmp::Ordering::Greater => true,
                    std::cmp::Ordering::Less => false,
                    std::cmp::Ordering::Equal => node.index() > m.2,
                },
            };
            if better {
                masked = Some((root, weight, node.index(), seq, time));
            }
        } else {
            if main == Some(*node) {
                main_play = Some((seq, time, weight));
            }
            let better = match base {
                None => true,
                Some(b) => match weight.total_cmp(&b.0) {
                    std::cmp::Ordering::Greater => true,
                    std::cmp::Ordering::Less => false,
                    std::cmp::Ordering::Equal => node.index() > b.1,
                },
            };
            if better {
                base = Some((weight, node.index(), seq, time));
            }
        }
    }
    let (seq, time, primary_node, primary_weight, primary_is_masked) = if let Some(m) = masked {
        (m.3, m.4, (m.2 != usize::MAX).then_some(m.2), m.1, true)
    } else if let Some((seq, time, weight)) = main_play {
        (seq, time, main.map(|n| n.index()), weight, false)
    } else {
        let b = base?;
        (b.2, b.3, Some(b.1), b.0, false)
    };
    // The bone state's second slot (`+0x68`): the heaviest other node applying to the bone, with
    // its own clip time (`+0x64`) and the primary/secondary weight share as the blend factor
    // (`+0xa8`); a masked primary's base track lives in its own layer, not the second slot.
    let mut alt: Option<(f32, usize, usize, f32)> = None;
    for (node, active) in player.playing_animations() {
        let weight = active.weight();
        if weight <= 0.0 || primary_node == Some(node.index()) {
            continue;
        }
        let Some(seq) = node_sequence(anims, *node) else {
            continue;
        };
        let (mask, _) = pose
            .node(*node)
            .map_or((0, 0), |pn| (pn.mask, pn.mask_root));
        if mask != 0 && bone_mask & mask != 0 {
            continue;
        }
        if primary_is_masked && mask == 0 && !secondary.is_some_and(|s| s.contains(*node)) {
            continue;
        }
        let better = match alt {
            None => true,
            Some(a) => match weight.total_cmp(&a.0) {
                std::cmp::Ordering::Greater => true,
                std::cmp::Ordering::Less => false,
                std::cmp::Ordering::Equal => node.index() > a.1,
            },
        };
        if better {
            alt = Some((weight, node.index(), seq, active.seek_time()));
        }
    }
    let (secondary_seq, secondary_time, blend) = match alt {
        Some((weight, _, seq, time)) if primary_weight.is_finite() => {
            let total = primary_weight + weight;
            let blend = if total > 0.0 { weight / total } else { 0.0 };
            (Some(seq), time, blend.clamp(0.0, 1.0))
        }
        _ => (None, 0.0, 0.0),
    };
    Some(benilla_formats::TrackClock {
        seq: Some(seq),
        time,
        secondary_seq,
        secondary_time,
        blend,
    })
}

impl<'a> AttachmentPose<'a> {
    /// The pose sampler for one host queried as [`BoneHostQuery`].
    #[allow(clippy::type_complexity)] // the host's queried clip components
    pub fn from_host(
        (player, animations, host, transitions, secondary, key_bones, rig): (
            &'a bevy::animation::AnimationPlayer,
            &'a benilla_assets::ModelAnimations,
            Option<&'a DoodadAnimHost>,
            Option<&'a bevy::animation::transition::AnimationTransitions>,
            Option<&'a crate::rig_anim::SecondaryAnimNodes>,
            Option<&'a crate::rig_anim::KeyBoneAnims>,
            Option<&'a crate::rig_anim::RigPose>,
        ),
    ) -> Self {
        Self {
            player: Some(player),
            animations: Some(animations),
            host,
            transitions,
            secondary,
            key_bones,
            rig,
        }
    }

    /// The bone state posing `bone`: a placed doodad's armed clip, else the player's node for the
    /// bone, else the loader idle at t = 0. 12340 reads the bone state's primary sequence word
    /// (`0x82b280`) and time, falling back to slot 0 past the set count (`0x82b284`-`0x82b289`),
    /// and blends a second sequence (`+0x64`/`+0x68`) by its factor (`+0xa8`).
    pub fn bone_play(&self, bone: u16, shared_now: f64) -> benilla_formats::TrackClock {
        let armed = self
            .host
            .and_then(|h| h.arm_clock(shared_now as f32))
            .and_then(|(node, t)| {
                let anims = self.animations?;
                node_sequence(anims, node)
                    .map(|seq| benilla_formats::TrackClock::primary(Some(seq), t))
            });
        if let Some(clock) = armed {
            return clock;
        }
        if let (Some(player), Some(anims)) = (self.player, self.animations) {
            if let Some(play) = bone_player_play(
                player,
                anims,
                self.transitions,
                self.secondary,
                self.key_bones,
                self.rig,
                bone,
            ) {
                return play;
            }
            return benilla_formats::TrackClock::primary(anims.idle_seq(), 0.0);
        }
        benilla_formats::TrackClock::primary(self.animations.and_then(|a| a.idle_seq()), 0.0)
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
    /// The exterior-group lane: cull bucket, the defs' prepare order (`0x7b6110` at `0x7b6412`), a moved placement's after the rest (`0x792bd0`), group (`0x7bde50`), then the place in its doodad list (`0x79995f`).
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
    /// The object lane: the group's entity link list (`0x7c1ff0` head-links GameObjects, tail-links the rest; `0x7c2f80` refills it past `0x780240`).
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
    /// The viewer's containing placement (`0xcd87a4`): `0x79aa2c` walks its portals and tail-links the visited groups (`0x799366`) before the sort-table cull (`0x79aa56`).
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
    /// Interior-linked objects, tail-linked while the map entity list is walked from its head (`0x7b5590` at `0x7b55c0`, tail link `0x792ee1`).
    Interior(MapLinkOrder),
    /// Rejected objects: each bucket list is walked from its head (`0x793060` at `0x793205`-`0x79324b`), its head link (`0x792f46`) reversing the map entity list.
    Rejected(Reverse<MapLinkOrder>),
}

/// Where the world scene's render sets a model animating; ascending is the set order, so the key
/// walk runs it descending.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum SetStep {
    /// The sort table's cull (`0x79a790`): bucket, lane, then the lane's set order.
    SortTable(u8, SortLane, SortTie),
    /// The room walk (`0x79a260`): what listed the room, visit rank (`0x799310`, `0x799366`), group, lane and set order (`0x799b70`, `0x793270`).
    Room(RoomPlace, u16, u16, RoomLane, RoomTie),
    /// The sorted-models pass (`0x793450`): its list's part, the bucket a rejected object was listed from, then its order.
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

/// Whether any cull can set a placed doodad animating or keep it this frame, before the walk that
/// finds which: a rejected one past 10 yd is stopped (`0x799a8c`, `0x79890f`, `0x799c2f`), a kept
/// one whose distance fade is out is not set (`0x791e8b`), and a map one is kept by the sort
/// table's frustum alone (`0x799980`).
pub fn doodad_in_reach(host: &DoodadAnimHost, cull: &SceneCull) -> bool {
    let fade = &host.fade;
    cull.within_doodad_reach(fade.center)
        || (cull.adds(fade)
            && (fade.instance.is_some()
                || (cull.sort_cull && cull.keeps(&cull.sort_frustum, fade.center, fade.radius))))
}

/// Whether a cull lane reaches a placed doodad at all: a map one some resident chunk lists, a
/// building's one some group lists. One with none is judged by its box alone.
pub fn doodad_has_lane(host: &DoodadAnimHost, map_id: Option<u32>, rooms: &SceneRooms) -> bool {
    if host.fade.instance.is_some() {
        return host
            .fade
            .room
            .as_ref()
            .is_some_and(|r| !r.groups.is_empty());
    }
    !rooms.has_map() || map_id.is_some_and(|uid| rooms.doodad_chunks(uid).next().is_some())
}

/// The camera's horizontal facing plane (`0x795400`): the camera position and the facing's
/// horizontal part, normalized unless the camera looks straight up or down, in WoW axes.
#[derive(Clone, Copy, Debug)]
pub struct SortView {
    eye: Vec3,
    facing: Vec2,
}

impl SortView {
    /// The plane of a camera at `eye` looking along `forward`, both in Bevy space.
    pub fn new(eye: Vec3, forward: Vec3) -> Self {
        let dir = Vec3::from(bevy_to_wow(forward)).normalize_or_zero();
        let xy = dir.truncate();
        // A facing within 0.01 of vertical keeps its unnormalized remainder (`0x795400`).
        let facing = if xy.length_squared() > 0.000_1 {
            xy.normalize()
        } else {
            xy
        };
        Self {
            eye: Vec3::from(bevy_to_wow(eye)),
            facing,
        }
    }

    /// The camera's view plane, off its world frame.
    pub fn of_camera(camera: &GlobalTransform) -> Self {
        Self::new(camera.translation(), camera.forward().into())
    }

    /// The signed distance of a WoW point along the horizontal facing.
    fn distance(&self, p: Vec3) -> f32 {
        self.facing.dot(p.truncate() - self.eye.truncate())
    }

    /// The distance of a WoW box's nearest corner (`0x790650`): the low side of each axis the
    /// camera faces up, the high side of the others.
    fn nearest(&self, min: Vec3, max: Vec3) -> f32 {
        let x = if self.facing.x >= 0.0 { min.x } else { max.x };
        let y = if self.facing.y >= 0.0 { min.y } else { max.y };
        self.distance(Vec3::new(x, y, 0.0))
    }

    /// The bucket of a WoW box's nearest corner (`0x792e60`), `None` past the last bucket.
    pub fn nearest_bucket(&self, lo: Vec3, hi: Vec3) -> Option<u8> {
        bucket(self.nearest(lo, hi))
    }

    /// The bucket of a WoW sphere's near edge `centre − radius` along the facing plane, the
    /// exterior doodad bucket (`0x799920`, `0x7998a0`).
    pub fn sphere_near_bucket(&self, centre: Vec3, radius: f32) -> Option<u8> {
        bucket(self.distance(centre) - radius)
    }
}

/// A distance's bucket: `fistp(d · 0.03 − 0.5)` past the plane, the first bucket on or behind it,
/// none past the last (`0x792f1b`-`0x792f36`).
pub fn bucket(distance: f32) -> Option<u8> {
    if distance <= 0.0 {
        return Some(0);
    }
    // `fistp` rounds to nearest, ties to even.
    let b = (distance * BUCKET_SCALE - 0.5).round_ties_even() as i32;
    (b < BUCKETS).then(|| b.max(0) as u8)
}

/// The object's distance bucket (`0x792e60`): its world box's nearest corner on the facing plane.
pub fn placed_bucket(view: &SortView, at: &Placed) -> Option<u8> {
    bucket(view.nearest(at.world_box.0, at.world_box.1))
}

/// Whether a sphere centred at `centre` is within the sorted-models pass's reach of the camera at
/// `eye`, both in one space's axes (`0x793510`): a model there is set animating whatever the culls
/// say.
pub fn within_reach(eye: Vec3, centre: Vec3) -> bool {
    eye.distance_squared(centre) < NEAR_SQ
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

/// The scene's cull view: the camera frustum the sort table tests a sphere against (`0x79310e`),
/// and the eye and facing the far clip is measured along.
#[derive(Clone, Copy)]
pub struct SceneCull {
    frustum: Frustum,
    /// The sort-table cull's frustum (`0x79a7d6` narrows the camera frustum to the portal-view rect
    /// indoors); the camera's own outdoors.
    sort_frustum: Frustum,
    /// Whether the sort-table cull runs: false when an indoor frame reached no exterior portal
    /// view and the render cleared the table (`0x79aa42`, `0x79aa67`).
    sort_cull: bool,
    farclip: f32,
    eye: Vec3,
    forward: Vec3,
}

impl SceneCull {
    /// The view of the world camera at `camera`, its frustum and the `farclip` distance.
    pub fn new(camera: &GlobalTransform, frustum: &Frustum, farclip: f32) -> Self {
        let eye = camera.translation();
        let forward: Vec3 = camera.forward().into();
        Self {
            frustum: *frustum,
            sort_frustum: *frustum,
            sort_cull: true,
            farclip,
            eye,
            forward,
        }
    }

    /// The view of the world camera at `camera` through `projection`: its frustum built from the
    /// clip matrix the room walk floods with ([`crate::wmo_portal`]), so the frame's culls read
    /// one camera, not the frustum `PostUpdate` built the frame before.
    pub fn of_camera(camera: &GlobalTransform, projection: &Projection, farclip: f32) -> Self {
        let clip_from_world = projection.get_clip_from_view() * camera.to_matrix().inverse();
        Self::new(
            camera,
            &Frustum::from_clip_from_world(&clip_from_world),
            farclip,
        )
    }

    /// [`Self::of_camera`] with the sort-table cull's portal view (`0x79aa56`): indoors the
    /// frustum narrows to the merged portal-view rect (`0x79a7d6`), or the cull is cleared when no
    /// exterior portal view was reached (`0x79aa67`).
    pub fn of_camera_with_sort(
        camera: &GlobalTransform,
        projection: &Projection,
        farclip: f32,
        sort: &SortPortalView,
    ) -> Self {
        let mut cull = Self::of_camera(camera, projection, farclip);
        if sort.inside {
            cull.sort_cull = sort.cull_runs();
            if cull.sort_cull {
                let clip_from_world =
                    projection.get_clip_from_view() * camera.to_matrix().inverse();
                if let Some(narrowed) =
                    crate::exterior_cull::narrowed_to_portal(&clip_from_world, sort)
                {
                    cull.sort_frustum = narrowed;
                }
            }
        }
        cull
    }

    /// Whether `frustum` keeps a sphere: no plane has it wholly outside (`0x983d20`, the loop to
    /// six at `0x983d57`). Bevy's own far plane is its projection's, which has none
    /// ([`crate::view::CAM_FAR`]), so the far plane is `farclip`'s ([`crate::view::within_farclip`]).
    fn keeps(&self, frustum: &Frustum, centre: Vec3, radius: f32) -> bool {
        let c = Vec3A::from(centre).extend(1.0);
        frustum.half_spaces[..5]
            .iter()
            .all(|h| h.normal_d().dot(c) >= -radius)
            && crate::view::within_farclip(self.farclip, self.eye, self.forward, centre, radius)
    }

    /// Whether a rejected doodad's sphere centre is within 10 yd of the camera (`0x9e8cc8`,
    /// `0x799a79`): squared distance below 100.0.
    fn within_doodad_reach(&self, centre: Vec3) -> bool {
        self.eye.distance_squared(centre) < DOODAD_NEAR_SQ
    }

    /// The scene add's answer for a doodad a cull kept (`0x791cb0`): its distance fade is above zero
    /// (`0x791e8b`/`0x791e98`/`0x791e9c`). Its two earlier returns take none: only an object's def is
    /// ever hidden (flag `0x20`, `0x791d12`, from `0x783a60`), and the enable word's bit `0x1`
    /// (`0x791d1f`), set at boot (`0x780f5b`), is never cleared. The objectFade bit
    /// (`0xcd774c` bit `0x4000`, on at boot, tested at `0x791d50`; the CVar row is #585) gates the
    /// fade, and def flag `0x800` skips it (`0x791d65`/`0x791d6a`).
    fn adds(&self, fade: &crate::particles::EmitterFade) -> bool {
        fade.distance_alpha(self.eye) > 0.0
    }

    /// The fade class of the nearest corner of a WoW-axis box along the camera's facing: a group's
    /// (`0x78fb60` at `0x79a2c3`).
    fn box_level(&self, lo: Vec3, hi: Vec3) -> usize {
        let facing = Vec3::from(bevy_to_wow(self.forward));
        let eye = Vec3::from(bevy_to_wow(self.eye));
        let nearest = Vec3::select(facing.cmpge(Vec3::ZERO), lo, hi);
        crate::model_fade::cull_level(facing.dot(nearest - eye))
    }

    /// Whether the sort-table cull runs this frame: false indoors with no exterior portal view
    /// (`0x79aa42`, `0x79aa67` clears the table).
    pub fn sort_cull_runs(&self) -> bool {
        self.sort_cull
    }

    /// Whether the sort-table cull's frustum keeps a WoW-axis box, testing the support point along
    /// each plane (`0x9839e0`, called for a map chunk's box at `0x799df5`, an exterior group's
    /// at `0x79a205` and an ADT liquid layer's at `0x7936f8`), with the near and far planes from
    /// the camera.
    pub(crate) fn sort_keeps_box(&self, lo: Vec3, hi: Vec3) -> bool {
        self.keeps_box_in(&self.sort_frustum, lo, hi)
    }

    fn keeps_box_in(&self, frustum: &Frustum, lo: Vec3, hi: Vec3) -> bool {
        keeps_wow_box(frustum, self.eye, self.forward, self.farclip, lo, hi)
    }
}

/// Whether `frustum` keeps a WoW-axis box, testing the support point along each side plane
/// (`0x9839e0`), with the near wall and the far clip from the camera at `eye` facing `forward`.
pub(crate) fn keeps_wow_box(
    frustum: &Frustum,
    eye: Vec3,
    forward: Vec3,
    farclip: f32,
    lo: Vec3,
    hi: Vec3,
) -> bool {
    // The WoW-to-Bevy axis map is a signed permutation: Bevy = (-wow.y, wow.z, -wow.x).
    let (lo, hi) = (Vec3::new(-hi.y, lo.z, -hi.x), Vec3::new(-lo.y, hi.z, -lo.x));
    let centre = (lo + hi) * 0.5;
    let half = (hi - lo) * 0.5;
    for h in &frustum.half_spaces[..4] {
        let nd = h.normal_d();
        let n = nd.truncate();
        if n.dot(centre) + nd.w + n.abs().dot(half) < 0.0 {
            return false;
        }
    }
    // The fifth plane carries `forward·(p − eye) ≥ -near`: the near wall is at `+near`.
    let near_plane = frustum.half_spaces[4].normal_d();
    let near = near_plane.w + near_plane.truncate().dot(eye);
    let along = (centre - eye).dot(forward);
    let depth = forward.abs().dot(half);
    along + depth >= near && along - depth <= farclip
}

/// The exterior-group cull's answer for one building group (`0x79a160`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GroupCull {
    /// Not a sort-table group: the room walk's.
    Interior,
    /// The building is not read yet.
    Unread,
    /// Rejected by the frustum, the volumes or the buffer, or past the last bucket.
    Cut,
    /// Kept, in this bucket.
    Kept(u8),
    /// Kept outside the table: a moved placement's, culled indoors after it (`0x799f80`).
    Late,
}

/// Set in a moved placement's list place: the render tail-links its exterior groups into the
/// buckets after every other's (`0x792bd0` at the render's start).
const MOVED_PLACE: u32 = 1 << 31;

/// The frame's exterior-group cull verdicts: `0x79a160` tests a group once and its doodads read
/// the answer, so each group's verdict is computed on its first ask and reused until the next
/// [`Self::begin`]. The storage outlives the frame.
#[derive(Resource, Default)]
pub struct GroupCulls {
    frame: u32,
    /// Per placement, by group.
    verdicts: bevy::ecs::entity::EntityHashMap<Vec<Judged>>,
    /// Per placement: the groups its walks listed.
    rooms: bevy::ecs::entity::EntityHashMap<ListedRooms>,
    computed: usize,
}

/// What a frame's cull found of a group.
#[derive(Clone, Copy)]
struct Judged {
    /// The frame it is of; zero for none.
    frame: u32,
    cull: GroupCull,
    /// The class it gives its doodads, once one asked.
    level: Option<usize>,
}

impl Judged {
    const NEVER: Self = Self {
        frame: 0,
        cull: GroupCull::Unread,
        level: None,
    };
}

/// The groups a placement's walks listed in one frame: `0x799310` links a group on its first visit
/// alone (`0x799351`) and every walker reads that one list.
#[derive(Default)]
struct ListedRooms {
    /// The frame the list is of; zero for none.
    frame: u32,
    /// By group, `None` for one nothing lists.
    groups: Vec<Option<ListedRoom>>,
    /// By view: the next view into the same group, the chain at `[edi+0xf8]` (`0x7932fb`).
    next: Vec<Option<u32>>,
}

/// A listed group: its first visit's place and rank, and the head of its chain of views.
#[derive(Clone, Copy)]
struct ListedRoom {
    place: RoomPlace,
    rank: u16,
    view: u32,
}

impl ListedRooms {
    /// Links view `at`, a visit to `group`.
    fn visit(&mut self, at: usize, group: u16, place: RoomPlace) {
        let group = usize::from(group);
        if self.groups.len() <= group {
            self.groups.resize(group + 1, None);
        }
        let rank = u16::try_from(at).unwrap_or(u16::MAX);
        let view = at as u32;
        let listed = self.groups[group];
        self.next[at] = listed.map(|l| l.view);
        self.groups[group] = Some(match listed {
            Some(l) if (l.place, l.rank) <= (place, rank) => ListedRoom { view, ..l },
            _ => ListedRoom { place, rank, view },
        });
    }

    /// The views into a listed group.
    fn views(&self, listed: ListedRoom) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(Some(listed.view), |&at| {
            self.next.get(at as usize).copied().flatten()
        })
        .map(|at| at as usize)
    }
}

impl GroupCulls {
    /// Starts a frame's cull: every verdict kept from the last one is stale.
    pub fn begin(&mut self, placed: impl Fn(Entity) -> bool) {
        // Frame zero marks a group never asked for.
        self.frame = self.frame.wrapping_add(1).max(1);
        self.computed = 0;
        self.verdicts.retain(|&instance, _| placed(instance));
        self.rooms.retain(|&instance, _| placed(instance));
    }

    /// How many groups the frame has judged.
    pub fn computed(&self) -> usize {
        self.computed
    }

    /// The group's verdict this frame, from `judge` on the first ask.
    pub fn verdict(
        &mut self,
        instance: Entity,
        group: u16,
        judge: impl FnOnce() -> GroupCull,
    ) -> GroupCull {
        let frame = self.frame.max(1);
        self.frame = frame;
        let groups = self.verdicts.entry(instance).or_default();
        let at = usize::from(group);
        if groups.len() <= at {
            groups.resize(at + 1, Judged::NEVER);
        }
        if groups[at].frame != frame {
            groups[at] = Judged {
                frame,
                cull: judge(),
                level: None,
            };
            self.computed += 1;
        }
        groups[at].cull
    }

    /// The class a judged group gives its doodads this frame, from `measure` on the first ask: the
    /// cull computes it once for a listed group (`0x79a2c3`).
    fn level(&mut self, instance: Entity, group: u16, measure: impl FnOnce() -> usize) -> usize {
        let frame = self.frame;
        let judged = self
            .verdicts
            .get_mut(&instance)
            .and_then(|groups| groups.get_mut(usize::from(group)))
            .filter(|judged| judged.frame == frame);
        match judged {
            Some(judged) => *judged.level.get_or_insert_with(measure),
            None => measure(),
        }
    }
}

/// What the room walk reads of a placement.
type PlacedRooms = (
    &'static WmoPortalInstance,
    Option<&'static WmoPlacementOrder>,
    Option<&'static WmoPlacementId>,
    Has<WmoMovedPlacement>,
    Entity,
);

/// The buildings' groups: their flags and world boxes.
#[derive(SystemParam)]
pub struct SceneRooms<'w, 's> {
    portals: Query<'w, 's, PlacedRooms>,
    wmos: Res<'w, Assets<WmoModel>>,
    viewer: Option<Res<'w, CameraInteriorClaim>>,
    facets: Option<Res<'w, FacetMap>>,
    focus: Option<Res<'w, ViewFocus>>,
}

impl SceneRooms<'_, '_> {
    /// The streamed facet map, `None` without terrain.
    pub fn map(&self) -> Option<&FacetMap> {
        self.facets.as_deref()
    }

    /// Whether the placement still stands.
    pub fn stands(&self, instance: Entity) -> bool {
        self.portals.contains(instance)
    }

    /// The placement's portal-cull state; `None` after it despawns.
    fn portal(&self, instance: Entity) -> Option<&WmoPortalInstance> {
        self.portals.get(instance).ok().map(|(p, ..)| p)
    }

    /// The placement's map unique id (`WmoPlacementId`), which finds its def in the facet map.
    fn placement_id(&self, instance: Entity) -> Option<u32> {
        self.portals
            .get(instance)
            .ok()
            .and_then(|(_, _, id, ..)| id.map(|i| i.0))
    }

    /// The placement's place among the map object defs' prepare order (`0x7bf120` tail-links each def at `0x7bf1a5`, `0x7b6110` walks it at `0x7b6135`), a moved one's after the rest, zero when unstamped.
    fn place_order(&self, instance: Entity) -> u32 {
        self.portals
            .get(instance)
            .map_or(0, |(_, order, _, moved, _)| {
                order.map_or(0, |o| o.0) | if moved { MOVED_PLACE } else { 0 }
            })
    }

    /// The camera's claim: the viewer's placement and the moved one beside it.
    fn claim(&self) -> Option<InteriorClaim> {
        self.viewer.as_ref().and_then(|claim| claim.0)
    }

    /// A placed group's MOGP flags and world box in WoW axes: once the facet map holds the
    /// placement, its group box (`group+0x24`, grown by each placed doodad's box at `0x7b4fa0` /
    /// `0x7b4feb`); else the model's own group box, `None` before the building loads.
    fn group(&self, instance: Entity, group: u16) -> Option<(u32, Vec3, Vec3)> {
        let portal = self.portal(instance)?;
        let nav = self
            .wmos
            .get(&portal.handle)?
            .group_nav
            .get(group as usize)?;
        let (lo, hi) = self.map_group_box(instance, group).unwrap_or_else(|| {
            let mut lo = Vec3::INFINITY;
            let mut hi = Vec3::NEG_INFINITY;
            for x in [nav.bbox_min[0], nav.bbox_max[0]] {
                for y in [nav.bbox_min[1], nav.bbox_max[1]] {
                    for z in [nav.bbox_min[2], nav.bbox_max[2]] {
                        let world = portal
                            .world_from_local
                            .transform_point3(wow_to_bevy([x, y, z]));
                        let p = Vec3::from(bevy_to_wow(world));
                        lo = lo.min(p);
                        hi = hi.max(p);
                    }
                }
            }
            (lo, hi)
        });
        Some((nav.flags, lo, hi))
    }

    /// The exterior-group cull's verdict on a group (`0x79a160`, run by `0x79a7fa` inside the
    /// sort-table cull alone, which a cleared table skips, `0x79aa67`): its bucket, its box
    /// against the frustum (`0x79a205`), its sphere against the volumes (`0x79a212`) and its box
    /// against the buffer (`0x79a221`; `0x7b3a76` repeats that query with flag 1 inside the group
    /// cull), the box linked at `0x79a242`. Indoors a moved placement's is in no bucket and takes
    /// `0x799f80`'s cull instead.
    pub fn group_cull(
        &self,
        instance: Entity,
        group: u16,
        view: &SortView,
        cull: &SceneCull,
        occlusion: &crate::occlusion::OcclusionQueries,
    ) -> GroupCull {
        let Some((flags, lo, hi)) = self.group(instance, group) else {
            return GroupCull::Unread;
        };
        if flags & SORTED_GROUP == 0 {
            return GroupCull::Interior;
        }
        if self.waits(instance) {
            return if self.late_keeps(instance, group, cull) {
                GroupCull::Late
            } else {
                GroupCull::Cut
            };
        }
        if !cull.sort_cull || !cull.sort_keeps_box(lo, hi) {
            return GroupCull::Cut;
        }
        let Some(b) = bucket(view.nearest(lo, hi)) else {
            return GroupCull::Cut;
        };
        let (centre, radius) = self.group_sphere(instance, group, lo, hi);
        if occlusion.volumes_occlude(centre, radius)
            || occlusion.buffer_box_occludes_in_bucket(lo, hi, 1, b)
        {
            return GroupCull::Cut;
        }
        GroupCull::Kept(b)
    }

    /// Whether the placement's exterior groups wait past the sort table: a moved one's while the
    /// viewer is inside a building (`0x792ad0`, `0x792bd0` running outdoors alone).
    fn waits(&self, instance: Entity) -> bool {
        self.claim().is_some() && self.portals.get(instance).is_ok_and(|(.., moved, _)| moved)
    }

    /// The cull of a moved placement's exterior group indoors (`0x799f80`): its box in the
    /// camera's full frustum, no occlusion asked, and with no exterior portal view its box meeting
    /// one of a group already listed: the walks from the viewer's groups', or an earlier such
    /// group's own.
    fn late_keeps(&self, instance: Entity, group: u16, cull: &SceneCull) -> bool {
        let in_view = |lo, hi| cull.keeps_box_in(&cull.frustum, lo, hi);
        let Some((_, lo, hi)) = self.group(instance, group) else {
            return false;
        };
        if !in_view(lo, hi) {
            return false;
        }
        if cull.sort_cull {
            return true;
        }
        let meets = |a: (Vec3, Vec3), b: (Vec3, Vec3)| a.1.cmpge(b.0).all() && a.0.cmple(b.1).all();
        let claim = self.claim();
        let mut listed: Vec<(Vec3, Vec3)> = claim
            .into_iter()
            .flat_map(|c| [Some(c.room.instance), c.moved])
            .flatten()
            .flat_map(|e| self.walked_boxes(e, None))
            .collect();
        // The earlier groups of the pending list, each listing its own walk when kept.
        let mut pending: Vec<(u32, Entity, u16)> = self
            .portals
            .iter()
            .filter(|(.., moved, _)| *moved)
            .flat_map(|(p, .., entity)| (0..p.visible.len() as u16).map(move |g| (entity, g)))
            .filter(|&(e, g)| self.sorted(e, g))
            .map(|(e, g)| (self.place_order(e), e, g))
            .collect();
        pending.sort_unstable();
        for (_, e, g) in pending {
            let Some((_, lo, hi)) = self.group(e, g) else {
                continue;
            };
            let kept = in_view(lo, hi) && listed.iter().any(|&b| meets((lo, hi), b));
            if (e, g) == (instance, group) {
                return kept;
            }
            if kept {
                listed.push((lo, hi));
                listed.extend(self.walked_boxes(e, Some(g)));
            }
        }
        false
    }

    /// The boxes of the groups `root`'s walk visits, or the walk from the viewer's own groups.
    fn walked_boxes(
        &self,
        instance: Entity,
        root: Option<u16>,
    ) -> impl Iterator<Item = (Vec3, Vec3)> + '_ {
        self.portal(instance)
            .into_iter()
            .flat_map(|p| p.views.iter())
            .filter(move |v| v.root == root)
            .filter_map(move |v| self.group(instance, v.group))
            .map(|(_, lo, hi)| (lo, hi))
    }

    /// The group's sphere in WoW axes (`group+0x3c`, the MOGI box through the def matrix at
    /// `0x7ae670`), falling back to the box's own centre and half-diagonal outside a facet map.
    fn group_sphere(&self, instance: Entity, group: u16, lo: Vec3, hi: Vec3) -> (Vec3, f32) {
        if let (Some(map), Some(id)) = (self.facets.as_deref(), self.placement_id(instance)) {
            if let Some((c, r)) = map.wmo_group_sphere(id, group) {
                return (Vec3::new(c.x, c.y, c.z), r);
            }
        }
        let center = (lo + hi) * 0.5;
        (center, (hi - center).length())
    }

    /// The map placement's group box in WoW axes (`group+0x24`, grown by each placed doodad's
    /// box at `0x7b4fa0` / `0x7b4feb`), `None` outside a facet map.
    fn map_group_box(&self, instance: Entity, group: u16) -> Option<(Vec3, Vec3)> {
        let map = self.facets.as_deref()?;
        let id = self.placement_id(instance)?;
        let b = map.wmo_group_box(id, group)?;
        Some((
            Vec3::new(b.min.x, b.min.y, b.min.z),
            Vec3::new(b.max.x, b.max.y, b.max.z),
        ))
    }

    /// The chunks whose MCRF lists map doodad `uid`, each with its MCRF index and chunk add-order rank.
    fn doodad_chunks(
        &self,
        uid: u32,
    ) -> impl Iterator<Item = crate::terrain_stream::DoodadChunkRef> + '_ {
        let map = self.facets.as_deref();
        map.into_iter().flat_map(move |m| m.doodad_chunks(uid))
    }

    /// Whether the chunk's walk at fade class `level` comes to `r`
    /// ([`FacetMap::doodad_walk_reaches`]).
    fn walk_reaches(&self, r: &crate::terrain_stream::DoodadChunkRef, level: usize) -> bool {
        self.facets
            .as_deref()
            .is_none_or(|map| map.doodad_walk_reaches(r, level))
    }

    /// Whether a facet map exists: without one (a test scaffold) the chunk lane keeps its grid cell.
    fn has_map(&self) -> bool {
        self.facets.is_some()
    }

    /// The resident areas ranked nearest first (`0x7b5950`: bounds `[area+0x24]` to the point at
    /// `0xcd7778`/`0xcd777c` at `0x7b5ae3`, ordered at `0x7b5b4c` by `0x7b47f0`); that point is the
    /// area of interest (`0x780860`), the camera's followed unit (`0x74b620`), so the stream focus,
    /// else the camera; empty without a facet map.
    pub fn area_order(&self, view: &SortView) -> AreaOrder {
        let eye = wow_to_bevy(view.eye.into());
        let [x, y, _] = self
            .focus
            .as_deref()
            .map_or(view.eye.into(), |f| f.resolve(Some(eye)));
        self.facets
            .as_deref()
            .map_or_else(AreaOrder::empty, |map| AreaOrder::new(map, x, y))
    }

    /// [`Self::group_cull`]'s answer this frame, computed once.
    pub(crate) fn verdict(
        &self,
        instance: Entity,
        group: u16,
        frame: CullFrame,
        culls: &mut GroupCulls,
    ) -> GroupCull {
        culls.verdict(instance, group, || {
            self.group_cull(instance, group, frame.view, frame.cull, frame.occlusion)
        })
    }

    /// What lists the groups the placement's own walk visits: the viewer's locate (`0x7d59b0`), or
    /// the placement's place alone while no flood has narrowed it.
    fn walk_place(&self, instance: Entity) -> RoomPlace {
        match self.claim() {
            Some(c) if c.moved == Some(instance) => RoomPlace::Moved,
            Some(c) if c.room.instance == instance => RoomPlace::Viewer,
            _ => RoomPlace::Other(ExteriorRoot {
                place: self.place_order(instance),
                ..Default::default()
            }),
        }
    }

    /// The room walk's visit to a group, `None` when nothing lists it: the first of the walks that
    /// came to it (`0x799310` tail-links a group once, at `0x799366`), one from an exterior group
    /// counting only when the culls kept that group (`0x7b3a10`). `sphere`, in Bevy space, is
    /// tested against every view those walks carried in (`0x7932f2`, the chain followed at
    /// `0x7932fb`; a doodad's at `0x799c48`-`0x799c6d`). A placement no flood has narrowed takes
    /// its visible groups in the camera's frustum.
    pub(crate) fn room_visit(
        &self,
        instance: Entity,
        group: u16,
        sphere: Option<(Vec3, f32)>,
        frame: CullFrame,
        culls: &mut GroupCulls,
    ) -> Option<RoomVisit> {
        let sees = |frustum: &Frustum| {
            sphere.is_none_or(|(centre, radius)| frame.cull.keeps(frustum, centre, radius))
        };
        let own = self.walk_place(instance);
        let unwalked = RoomVisit {
            place: own,
            rank: group,
            kept: sees(&frame.cull.frustum),
        };
        let Some(p) = self.portal(instance) else {
            return Some(unwalked);
        };
        if !p.visible.get(group as usize).copied().unwrap_or(true) {
            return None;
        }
        if p.views.is_empty() {
            return Some(unwalked);
        }
        self.list_rooms(instance, p, own, frame, culls);
        let rooms = culls.rooms.get(&instance)?;
        let listed = rooms.groups.get(usize::from(group)).copied().flatten()?;
        let kept = sphere.is_none()
            || rooms
                .views(listed)
                .any(|at| p.views.get(at).is_some_and(|v| sees(&v.frustum)));
        Some(RoomVisit {
            place: listed.place,
            rank: listed.rank,
            kept,
        })
    }

    /// Lists the placement's groups for the frame, on its first ask.
    fn list_rooms(
        &self,
        instance: Entity,
        p: &WmoPortalInstance,
        own: RoomPlace,
        frame: CullFrame,
        culls: &mut GroupCulls,
    ) {
        let now = culls.frame.max(1);
        let rooms = culls.rooms.entry(instance).or_default();
        if rooms.frame == now {
            return;
        }
        // Out of the map while the roots' verdicts are asked for.
        let mut rooms = std::mem::take(rooms);
        rooms.frame = now;
        rooms.groups.clear();
        rooms.next.clear();
        rooms.next.resize(p.views.len(), None);
        for (at, view) in p.views.iter().enumerate() {
            let place = match view.root {
                None => own,
                Some(root) => {
                    let bucket = match self.verdict(instance, root, frame, culls) {
                        GroupCull::Kept(bucket) => bucket,
                        GroupCull::Late => ExteriorRoot::AFTER_TABLE,
                        GroupCull::Interior | GroupCull::Unread | GroupCull::Cut => continue,
                    };
                    RoomPlace::Other(ExteriorRoot {
                        bucket,
                        place: self.place_order(instance),
                        group: root,
                    })
                }
            };
            rooms.visit(at, view.group, place);
        }
        culls.rooms.insert(instance, rooms);
    }

    /// The class the group's cull gives its doodads (`0x79a2c3`).
    fn group_level(
        &self,
        instance: Entity,
        group: u16,
        cull: &SceneCull,
        culls: &mut GroupCulls,
    ) -> usize {
        culls.level(instance, group, || {
            self.group(instance, group)
                .map_or(0, |(_, lo, hi)| cull.box_level(lo, hi))
        })
    }

    /// Whether the room walk culls the exterior groups its list holds of this building: the viewer's
    /// own alone (`0x79a2ad`-`0x79a2ba` against `0xcd87a4`).
    fn walks_exterior(&self, instance: Entity) -> bool {
        self.claim().is_some_and(|c| c.room.instance == instance)
    }

    /// Whether the room walk culls a listed group's doodads and objects (`0x79a260`).
    fn walks(&self, room: WmoRoom) -> bool {
        self.walks_exterior(room.instance) || !self.sorted(room.instance, room.group)
    }

    /// Whether the sort table takes the group from outdoors; a group not yet loaded reads as one.
    fn sorted(&self, instance: Entity, group: u16) -> bool {
        self.portal(instance)
            .and_then(|p| {
                let nav = self.wmos.get(&p.handle)?.group_nav.get(group as usize)?;
                Some(nav.flags & SORTED_GROUP != 0)
            })
            .unwrap_or(true)
    }
}

/// What the frame's group culls read.
#[derive(Clone, Copy)]
pub(crate) struct CullFrame<'a> {
    pub(crate) view: &'a SortView,
    pub(crate) cull: &'a SceneCull,
    pub(crate) occlusion: &'a crate::occlusion::OcclusionQueries,
}

/// One group's place in the room walk's list, and whether a view into it keeps the sphere asked of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RoomVisit {
    pub(crate) place: RoomPlace,
    /// Its rank in its placement's visit order.
    pub(crate) rank: u16,
    pub(crate) kept: bool,
}

/// What an object's step is: a hidden entity is skipped by the prepare walk (`0x7b55b9`) and the
/// room cull (`0x7932ce`), so no cull reaches it; an interior link (`0x7c2f48`/`0x7c2b9b`, kept
/// out of buckets at `0x792ea3`) goes to the room walk's first visited linked group whose views
/// keep it (`0x7932f2`, guard `0x7932c4`), a group the walk lists being one the viewer's own walk
/// or a kept exterior group's reached, and an exterior one counting in the viewer's own building
/// alone (`0x79a2ad`-`0x79a2ba`), else the left-out pass sets it within 33.3 yd and stops
/// it beyond (`0x793510`, `0x793551`); else the bucket (`0x792e60`, `0x79310e`) or left-out pass
/// within 33.3 yd (`0x793510`), stopped beyond, and past the last bucket not reached. A cleared
/// sort table (`0x79aa67` -> `0x794250` splices each bucket's list into the left-out list) gives
/// the same left-out set within 33.3 yd and stop beyond from the sorted-models pass (`0x793450`).
/// A body on a moved placement's exterior groups is no room's, whatever room is under them: one the
/// table left out indoors is set by the first of those groups their own cull keeps (`0x799f80` ->
/// `0x793270`).
#[allow(clippy::too_many_arguments)] // the culls' inputs
pub fn object_step(
    view: &SortView,
    cull: &SceneCull,
    at: &Placed,
    link: MapLinkOrder,
    room: Option<&UnitWmoRoom>,
    hidden: bool,
    rooms: &SceneRooms,
    occlusion: &crate::occlusion::OcclusionQueries,
    groups_culled: &mut GroupCulls,
) -> ModelStep {
    reach_step(
        view,
        cull,
        at,
        link,
        room,
        hidden,
        rooms,
        occlusion,
        groups_culled,
        ModelReach::Near,
    )
}

/// [`object_step`] for a model of `reach`: the culls judge it as any object, and the left-out pass
/// sets one with the entity bit `0x400` animating at any distance (`0x7934df`-`0x7934e6`).
#[allow(clippy::too_many_arguments)] // the culls' inputs
pub fn reach_step(
    view: &SortView,
    cull: &SceneCull,
    at: &Placed,
    link: MapLinkOrder,
    room: Option<&UnitWmoRoom>,
    hidden: bool,
    rooms: &SceneRooms,
    occlusion: &crate::occlusion::OcclusionQueries,
    groups_culled: &mut GroupCulls,
    reach: ModelReach,
) -> ModelStep {
    // Static flag `0x4`: the entity is never added to the sort table (`0x7b55b9`) and the room cull skips it (`0x7932ce`).
    if hidden {
        return ModelStep::NotReached;
    }
    let near =
        reach != ModelReach::Near || within_reach(view.eye, Vec3::from(bevy_to_wow(at.centre)));
    let frame = CullFrame {
        view,
        cull,
        occlusion,
    };
    let tie = RoomTie::Object(room.map_or(GroupLinkOrder::default(), UnitWmoRoom::link_order));
    let decks = room.map_or(&[][..], UnitWmoRoom::decks);
    let inside = room
        .and_then(UnitWmoRoom::room)
        .filter(|r| decks.is_empty() && !rooms.sorted(r.instance, r.group));
    let Some(r) = inside else {
        let step = table_step(at, link, near, frame);
        if step.kept() || decks.is_empty() || !cull.keeps(&cull.frustum, at.centre, at.radius) {
            return step;
        }
        return decks
            .iter()
            .filter(|d| {
                rooms.waits(d.instance)
                    && rooms.verdict(d.instance, d.group, frame, groups_culled) == GroupCull::Late
            })
            .map(|d| (rooms.place_order(d.instance), d.group))
            .min()
            .map_or(step, |(place, group)| {
                ModelStep::Set(SetStep::Room(
                    RoomPlace::Late(place),
                    group,
                    group,
                    RoomLane::Object,
                    tie,
                ))
            });
    };
    let also = room.map_or(&[][..], UnitWmoRoom::also_linked);
    let linked = std::iter::once(r)
        .chain(also.iter().map(|&group| WmoRoom { group, ..r }))
        .chain(room.and_then(UnitWmoRoom::under))
        .filter(|&r| rooms.walks(r));
    let sphere = Some((at.centre, at.radius));
    let kept = linked
        .filter_map(|r| {
            let visit = rooms.room_visit(r.instance, r.group, sphere, frame, groups_culled)?;
            visit.kept.then_some((visit.place, visit.rank, r.group))
        })
        .min();
    if let Some((place, rank, g)) = kept {
        return ModelStep::Set(SetStep::Room(place, rank, g, RoomLane::Object, tie));
    }
    if near {
        ModelStep::Set(SetStep::LeftOut(
            LeftOut::Interior,
            0,
            LeftOutTie::Interior(link),
        ))
    } else {
        // The sorted-models pass stops a left-out object beyond 33.3 yd (`0x793551` with 0).
        ModelStep::Stop
    }
}

/// [`object_step`] for an object in the sort table (`0x792e60`), `near` when the sorted-models
/// pass reaches it.
fn table_step(at: &Placed, link: MapLinkOrder, near: bool, frame: CullFrame) -> ModelStep {
    let CullFrame {
        view,
        cull,
        occlusion,
    } = frame;
    let Some(b) = placed_bucket(view, at) else {
        return ModelStep::NotReached;
    };
    // A cleared sort table (`0x79aa67`) splices each bucket's entity list into the sorted-models
    // pass's list (`0x794250`): the object is left out, set within 33.3 yd (`0x793510`) and
    // stopped beyond (`0x793551`), without the frustum or occlusion tests.
    if !cull.sort_cull {
        return if near {
            ModelStep::Set(SetStep::LeftOut(
                LeftOut::Rejected,
                b,
                LeftOutTie::Rejected(Reverse(link)),
            ))
        } else {
            ModelStep::Stop
        };
    }
    // The frustum first (`0x79310e`), then the occlusion volumes (`0x79311c`) and the occlusion
    // buffer with the sphere's radius (`0x793135`) against the heights its bucket's cull reads,
    // before that bucket's own fill (`0x79a806` before `0x79a836`); a hit in any appends it to
    // the left-out list (`0x793205`).
    if cull.keeps(&cull.sort_frustum, at.centre, at.radius)
        && !occlusion.occludes_in_bucket(Vec3::from(bevy_to_wow(at.centre)), at.radius, b)
    {
        ModelStep::Set(SetStep::SortTable(
            b,
            SortLane::Object,
            SortTie::Object(Reverse(link)),
        ))
    } else if near {
        ModelStep::Set(SetStep::LeftOut(
            LeftOut::Rejected,
            b,
            LeftOutTie::Rejected(Reverse(link)),
        ))
    } else {
        ModelStep::Stop
    }
}

/// What a placed doodad's step is: a map doodad from the first chunk in the walk that lists it in
/// its MCRF, whose 4×4 chunk block overlaps the frustum corners' chunk rect (`0x7d6ccc` ->
/// `0x7d6690`) and whose box passes the frustum (`0x799d40`, `0x799df5`), bucketed by the chunk's
/// facing-near corner vertex at its terrain height (`0x7c3e70` -> `0x792d80`; the bucket plane's
/// z is 0, so the bucket equals the box's nearest corner `0x790650`) and ordered by the chunk's
/// bucket-list place — the areas' distance order (`0x7b5950`) then the chunk's walk inside its
/// area (`0x7d6bf0`), tail-linked at `0x6ded60` — then MCRF index (`0x7c6150`); a building's from
/// its first exterior
/// group's bucket or its sphere's near edge (centre less radius) if farther (`0x7998a0`), the
/// group culled only when its box passes (`0x79a205`), or from that group's own cull on a moved
/// placement indoors (`0x799f80`); then, unless one of those kept it, from its room walk's first
/// visited group (`0x799b70`, `0x799310`), which an exterior group is in the viewer's own building
/// alone (`0x79a2ad`-`0x79a2ba`). A visited doodad whose frustum or occlusion rejects it
/// is set within 10 yd and stopped beyond (`0x799a79`, `0x7988fc`, `0x799c18`); a kept one is set
/// only when the scene add takes it ([`SceneCull::adds`]); an interior doodad past 10 yd is stopped
/// before its view test and set again when a view keeps it and the scene adds it (`0x799c2f`,
/// `0x799ca8` -> `0x791e33`). One in a chunk, bucket or room not visited is not reached, nor one
/// whose fade level is below the class of the chunk (`0x7999bc`), bucket (`0x798821`) or room
/// (`0x799bb2`) that comes to it, which leaves it to the next list naming it.
pub fn doodad_step(
    host: &DoodadAnimHost,
    order: Option<&DoodadOrder>,
    map_id: Option<u32>,
    view: &SortView,
    cull: &SceneCull,
    areas: &AreaOrder,
    rooms: &SceneRooms,
    occlusion: &crate::occlusion::OcclusionQueries,
    groups_culled: &mut GroupCulls,
) -> ModelStep {
    let fade = &host.fade;
    let centre = Vec3::from(bevy_to_wow(fade.center));
    // The doodad's fade level (`def+0x24`), which each cull compares with its class.
    let level = crate::model_fade::fade_level(fade.size);
    // Kept by the frustum: the scene add sets it animating (`0x791e33`) or returns; rejected within
    // 10 yd (`0x799a79` / `0x7988fc` / `0x799c18`): set; rejected beyond: stopped (`0x799a8c` /
    // `0x79890f` / `0x799c2f` with 0).
    let verdict = |step: SetStep, kept: bool| {
        if kept {
            if cull.adds(fade) {
                ModelStep::Set(step)
            } else {
                ModelStep::NotReached
            }
        } else if cull.within_doodad_reach(fade.center) {
            ModelStep::SetNear(step)
        } else {
            ModelStep::Stop
        }
    };
    let Some(instance) = fade.instance else {
        // Map doodads ride the sort table's chunk culls, skipped when the table is cleared.
        if !cull.sort_cull {
            return ModelStep::NotReached;
        }
        // `0x7c3e70` puts a visible map chunk in the sort table by its facing-near corner vertex
        // point, which `0x792d80` buckets on the horizontal facing plane and `0x6ded60` tail-links;
        // `0x799d40` walks each bucket's chunks in list order and `0x799980` their MCRF lists in
        // file order, the first chunk's stamp (`0x7999dc`) reaching a doodad.
        let mut best: Option<(u8, u32, u32, u32)> = None;
        if rooms.has_map() {
            if let Some(uid) = map_id {
                // `0x799d40` reaches `0x799980` only for a chunk the chunk cull's frustum
                // (`0x799df5`), volumes (`0x799e06`) and buffer box (`0x799e18`) tests kept, in the
                // bucket that cull walked it in (`0x799e3f`).
                for r in rooms.doodad_chunks(uid) {
                    let (cx, cy) = (r.chunk_x, r.chunk_y);
                    let Some(b) = occlusion.chunk_kept_bucket(cx, cy) else {
                        continue;
                    };
                    // The class the chunk's distance gives (`0x799e32`): a doodad below it is
                    // skipped, or ends the walk (`0x7999bc` -> `0x799b41`).
                    let class = occlusion.chunk_kept_level(cx, cy);
                    if level < class || !rooms.walk_reaches(&r, class) {
                        continue;
                    }
                    // `0x7b4df0` walks the areas nearest first at `0x7b5c41` and `0x792d80` tail-links each area's chunks at `0x6ded60`, so a chunk's bucket-list place is its area's rank then its walk rank.
                    let key = (b, areas.rank(cx >> 4, cy >> 4), r.chunk_order, r.mcrf);
                    if best.is_none_or(|m| key < m) {
                        best = Some(key);
                    }
                }
            }
        } else {
            // A scaffold without a facet map stands in the grid cells the square overlaps.
            let r = Vec3::new(fade.radius, fade.radius, 0.0);
            let lo = ((centre - r) / CHUNK).floor() * CHUNK;
            let hi = ((centre + r) / CHUNK).ceil() * CHUNK;
            if !cull.sort_keeps_box(lo, hi) || level < cull.box_level(lo, hi) {
                return ModelStep::NotReached;
            }
            if let Some(b) = bucket(view.nearest(lo, hi)) {
                best = Some((b, 0, 0, 0));
            }
        }
        let Some((b, area, chunk, mcrf)) = best else {
            return ModelStep::NotReached;
        };
        // The exterior-doodad cull (`0x799980`): the sphere against the frustum (`0x791120`), then
        // the buffer with flags `0x10` (`0x799a18`), no volumes query.
        let kept = cull.keeps(&cull.sort_frustum, fade.center, fade.radius)
            && !occlusion.buffer_sphere_occludes_in_bucket(centre, fade.radius, 0x10, b);
        return verdict(
            SetStep::SortTable(b, SortLane::Chunk, SortTie::Chunk { area, chunk, mcrf }),
            kept,
        );
    };
    // The room cull (`0x799b70`): the 10 yd test runs on the doodad's first visit this frame,
    // before the view test and for every doodad (`0x799bd2`, `0x799bef`-`0x799c2f`): within 10 yd
    // it is set animating, beyond it stopped; a kept view then calls the scene add (`0x799ca8` ->
    // `0x791e33`), which sets it again or returns, so a kept prop beyond 10 yd unlinks and relinks
    // at the head, or stays stopped when the scene does not take it.
    let room_verdict = |step: SetStep, kept: bool| {
        let drawn = kept && cull.adds(fade);
        match (cull.within_doodad_reach(fade.center), drawn) {
            (true, true) => ModelStep::Set(step),
            (true, false) => ModelStep::SetNear(step),
            (false, true) => ModelStep::SetAfterStop(step),
            (false, false) => ModelStep::Stop,
        }
    };
    let frame = CullFrame {
        view,
        cull,
        occlusion,
    };
    let groups = fade.room.as_ref().map_or(&[][..], |r| &r.groups[..]);
    let own_building = rooms.walks_exterior(instance);
    let mut late: Option<(u16, i32)> = None;
    let mut group_bucket = None;
    let mut culled_by: Option<(u8, u16, i32)> = None;
    let mut sorted_reached = false;
    // Whether the room walk culls a group naming it, once listed.
    let mut walked = false;
    for (i, &g) in groups.iter().enumerate() {
        let modr = order.and_then(|o| o.place(i)).unwrap_or(0);
        match rooms.verdict(instance, g, frame, groups_culled) {
            GroupCull::Interior => walked = true,
            GroupCull::Late => {
                if level < rooms.group_level(instance, g, cull, groups_culled) {
                    continue;
                }
                late = Some(late.map_or((g, modr), |l| l.min((g, modr))));
            }
            GroupCull::Cut => {}
            GroupCull::Kept(b) => {
                walked |= own_building;
                sorted_reached = true;
                group_bucket = Some(group_bucket.map_or(b, |m: u8| m.min(b)));
                if culled_by.is_none_or(|(cb, cg, _)| (b, g) < (cb, cg)) {
                    culled_by = Some((b, g, modr));
                }
            }
            GroupCull::Unread => sorted_reached = true,
        }
    }
    // The room walk visits each group the portal walk reaches (`0x799310`); a group it skips gets no
    // call from the room cull (`0x799b70`), so its doodads are not set (`0x823f10`). The step at the
    // first group a view into which keeps it, else at the first visited.
    let room = |groups_culled: &mut GroupCulls| {
        let mut kept = None;
        let mut reached = None;
        let sphere = Some((fade.center, fade.radius));
        for (i, &group) in groups.iter().enumerate().filter(|_| walked) {
            if !rooms.walks(WmoRoom { instance, group }) {
                continue;
            }
            let Some(visit) = rooms.room_visit(instance, group, sphere, frame, groups_culled)
            else {
                continue;
            };
            if level < rooms.group_level(instance, group, cull, groups_culled) {
                continue;
            }
            let modr = order.and_then(|o| o.place(i)).unwrap_or(0);
            let at = (visit.place, visit.rank, group, modr);
            if reached.is_none_or(|r| at < r) {
                reached = Some(at);
            }
            if visit.kept && kept.is_none_or(|k| at < k) {
                kept = Some(at);
            }
        }
        kept.or(reached).map(|(place, rank, group, modr)| {
            (
                SetStep::Room(place, rank, group, RoomLane::Doodad, RoomTie::Doodad(modr)),
                kept.is_some(),
            )
        })
    };
    // One an earlier cull rejected at `step` stays culled (`+0x98`), and the room walk tests its
    // views alone (`0x799c48`): kept there, the scene add sets it where it stands, or anew past 10 yd.
    let after_reject = |step: SetStep, groups_culled: &mut GroupCulls| match room(groups_culled) {
        Some((at, true)) if cull.adds(fade) => {
            if cull.within_doodad_reach(fade.center) {
                ModelStep::Set(step)
            } else {
                ModelStep::SetAfterStop(at)
            }
        }
        _ => room_verdict(step, false),
    };
    if let Some((group, modr)) = late {
        let step = SetStep::Room(
            RoomPlace::Late(rooms.place_order(instance)),
            group,
            group,
            RoomLane::Doodad,
            RoomTie::Doodad(modr),
        );
        return if cull.keeps(&cull.frustum, fade.center, fade.radius) {
            room_verdict(step, true)
        } else {
            after_reject(step, groups_culled)
        };
    }
    // The bucket the sort table gives it, `None` where the table does not come to it: the facing-plane
    // distance of the sphere's near edge, the centre's less the radius (`0x799920`), and the
    // bucket's class, from its near end (`0x798821`).
    let table = (cull.sort_cull && sorted_reached)
        .then(|| {
            let own = view.distance(centre) - fade.radius;
            match (bucket(own)?, group_bucket) {
                (own_b, Some(g)) if own > 0.0 => Some(own_b.max(g)),
                (_, Some(g)) => Some(g),
                (own_b, None) => Some(own_b),
            }
        })
        .flatten()
        .filter(|&b| {
            level >= crate::model_fade::cull_level(f32::from(b) * crate::occlusion::BUCKET_YARDS)
        });
    let Some(b) = table else {
        return room(groups_culled).map_or(ModelStep::NotReached, |(step, kept)| {
            room_verdict(step, kept)
        });
    };
    let (cull_bucket, group, modr) = culled_by.unwrap_or((u8::MAX, 0, 0));
    let step = SetStep::SortTable(
        b,
        SortLane::Group,
        SortTie::Group {
            cull_bucket,
            place: rooms.place_order(instance),
            group,
            modr,
        },
    );
    // The doodad cull (`0x7987a0`): the frustum sphere (`0x983d20`), then the volumes query
    // (`0x798888`), past which the room walk takes no second look, and the buffer query with flags
    // `0x10` (`0x7988a1`) at the bucket's heights.
    if !cull.keeps(&cull.sort_frustum, fade.center, fade.radius)
        || occlusion.volumes_occlude(centre, fade.radius)
    {
        return after_reject(step, groups_culled);
    }
    verdict(
        step,
        !occlusion.buffer_sphere_occludes_in_bucket(centre, fade.radius, 0x10, b),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_world_box_holds_the_turned_boxs_corners() {
        let world = GlobalTransform::from(
            Transform::from_xyz(5840.0, 650.0, -590.0)
                .with_rotation(Quat::from_euler(EulerRot::YXZ, 0.7, 0.3, -1.1))
                .with_scale(Vec3::splat(1.3)),
        );
        let (min, max) = (Vec3::new(-1.0, 0.0, -2.0), Vec3::new(3.0, 4.0, 0.5));
        let (lo, hi) = world_box(&world, min, max);
        let (mut want_lo, mut want_hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for i in 0..8 {
            let pick = |bit: usize, a: f32, b: f32| if i & bit == 0 { a } else { b };
            let corner = Vec3::new(
                pick(1, min.x, max.x),
                pick(2, min.y, max.y),
                pick(4, min.z, max.z),
            );
            let p = Vec3::from(bevy_to_wow(world.transform_point(corner)));
            (want_lo, want_hi) = (want_lo.min(p), want_hi.max(p));
        }
        assert!(lo.abs_diff_eq(want_lo, 2e-3) && hi.abs_diff_eq(want_hi, 2e-3));
    }

    /// The set step of a verdict, panicking on stop or not reached.
    fn as_set(step: ModelStep) -> SetStep {
        step.set()
            .unwrap_or_else(|| panic!("expected a set step, got {step:?}"))
    }

    /// A camera at the WoW origin looking along WoW +X.
    fn facing_north() -> SortView {
        SortView::new(Vec3::ZERO, wow_to_bevy([1.0, 0.0, 0.0]))
    }

    /// A world camera at a WoW point facing WoW +X with a square 90° view, so its side planes run
    /// at 45°: its frame, its frustum and its clip matrix.
    pub(crate) fn camera_at(eye: [f32; 3]) -> (GlobalTransform, Frustum, Mat4) {
        use bevy::camera::{CameraProjection, PerspectiveProjection};
        let t = Transform::from_translation(wow_to_bevy(eye))
            .looking_to(wow_to_bevy([1.0, 0.0, 0.0]), Vec3::Y);
        let proj = PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        };
        let clip = proj.get_clip_from_view() * t.to_matrix().inverse();
        (
            GlobalTransform::from(t),
            Frustum::from_clip_from_world(&clip),
            clip,
        )
    }

    /// The frame's occlusion queries built for `camera` and `map` through the real build: empty
    /// tables, so the chunk cull's frustum, volumes (none) and buffer tests decide the kept chunks.
    pub(crate) fn built_queries(
        camera: &GlobalTransform,
        farclip: f32,
        map: &FacetMap,
    ) -> crate::occlusion::OcclusionQueries {
        use bevy::camera::PerspectiveProjection;
        let proj = Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let frame = crate::occlusion::OcclusionFrame::new(camera, &proj, farclip, 0)
            .expect("a perspective frame");
        let mut queries = crate::occlusion::OcclusionQueries::default();
        queries.set_tables(&[], &[]);
        queries.build(&frame, Some(map), None, true);
        queries
    }

    /// A chest placed at a WoW point: a box of half-size 1 about it and a sphere of `radius`.
    fn chest(at: [f32; 3], radius: f32) -> Placed {
        let c = Vec3::from(at);
        Placed {
            world_box: (c - Vec3::ONE, c + Vec3::ONE),
            centre: wow_to_bevy(at),
            radius,
        }
    }

    /// The object update's placement (`0x780240`): the sphere scaled by the frame and centred on
    /// the box, and a point at the origin for no model, a radius at or below 0.001, or a box with
    /// no volume.
    #[test]
    fn the_object_update_places_the_model_sphere_and_box() {
        let world = GlobalTransform::from(
            Transform::from_translation(wow_to_bevy([100.0, 0.0, 0.0]))
                .with_scale(Vec3::splat(2.0)),
        );
        let bounds = SceneBounds {
            bbox: [Vec3::new(-1.0, 0.0, -1.0), Vec3::new(1.0, 2.0, 1.0)],
            radius: 1.5,
        };
        let at = Placed::of(Some(&bounds), &world);
        assert!((at.radius - 3.0).abs() < 1e-5, "the radius takes the scale");
        assert!(
            (at.centre - (wow_to_bevy([100.0, 0.0, 0.0]) + Vec3::Y * 2.0)).length() < 1e-4,
            "the centre is the box's, placed"
        );
        let none = Placed::of(None, &world);
        assert_eq!(none.radius, 0.0);
        assert_eq!(none.centre, world.translation());
        assert_eq!(
            none.world_box.0, none.world_box.1,
            "no model places a point"
        );
        let tiny = Placed::of(
            Some(&SceneBounds {
                radius: 0.001,
                ..bounds
            }),
            &world,
        );
        assert_eq!((tiny.centre, tiny.radius), (world.translation(), 0.0));
        let flat = Placed::of(
            Some(&SceneBounds {
                bbox: [Vec3::new(-1.0, 0.0, -1.0), Vec3::new(1.0, 0.0, 1.0)],
                ..bounds
            }),
            &world,
        );
        assert_eq!(
            flat.world_box.0, flat.world_box.1,
            "a flat box places a point"
        );
        assert!(flat.radius > 0.0, "and keeps its sphere");
    }

    /// The cull's frustum is the camera's own clip, the one the room walk floods with: a camera
    /// turned this frame culls by its new facing, whatever frustum the engine last built.
    #[test]
    fn the_cull_takes_its_frustum_from_the_cameras_clip() {
        use bevy::camera::PerspectiveProjection;
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let projection = Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let cull = SceneCull::of_camera(&camera, &projection, 1000.0);
        for (a, b) in cull.frustum.half_spaces[..5]
            .iter()
            .zip(&frustum.half_spaces)
        {
            assert_eq!(a.normal_d(), b.normal_d());
        }
        // The camera turned to face −x: the clip follows it.
        let turned = GlobalTransform::from(
            Transform::from_translation(wow_to_bevy([0.0, 0.0, 0.0]))
                .looking_to(wow_to_bevy([-1.0, 0.0, 0.0]), Vec3::Y),
        );
        let cull = SceneCull::of_camera(&turned, &projection, 1000.0);
        let keeps = |at: [f32; 3]| cull.keeps(&cull.frustum, wow_to_bevy(at), 1.0);
        assert!(keeps([-40.0, 0.0, 1.0]), "ahead of the turned camera");
        assert!(!keeps([40.0, 0.0, 1.0]), "behind it");
    }

    /// The sphere test (`0x983d20`): kept unless some plane has the whole sphere outside, and cut
    /// at `farclip`.
    #[test]
    fn the_frustum_keeps_a_sphere_that_crosses_a_plane() {
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let keeps = |at: [f32; 3], r: f32| cull.keeps(&frustum, wow_to_bevy(at), r);
        assert!(keeps([40.0, 0.0, 1.0], 1.0));
        // 3 yd beyond the 45° plane is 2.12 yd off it.
        assert!(
            keeps([40.0, 43.0, 1.0], 2.5),
            "the sphere crosses the plane"
        );
        assert!(
            !keeps([40.0, 43.0, 1.0], 2.0),
            "the sphere is wholly outside"
        );
        assert!(!keeps([-10.0, 0.0, 1.0], 1.0), "behind the camera");
        let short = SceneCull::new(&camera, &frustum, 30.0);
        assert!(!short.keeps(&frustum, wow_to_bevy([40.0, 0.0, 1.0]), 1.0));
        assert!(short.keeps(&frustum, wow_to_bevy([40.0, 0.0, 1.0]), 10.0));
    }

    #[test]
    fn a_bucket_is_a_third_of_a_hundred_yards_past_the_plane() {
        assert_eq!(
            bucket(-5.0),
            Some(0),
            "behind the plane is the first bucket"
        );
        assert_eq!(bucket(0.0), Some(0));
        assert_eq!(bucket(10.0), Some(0), "0.3 − 0.5 rounds to 0");
        assert_eq!(bucket(40.0), Some(1), "1.2 − 0.5 rounds to 1");
        assert_eq!(bucket(66.0), Some(1), "1.98 − 0.5 rounds to 1");
        assert_eq!(bucket(70.0), Some(2));
        assert_eq!(bucket(2_150.0), None, "64.5 − 0.5 is past the last bucket");
    }

    #[test]
    fn a_box_is_bucketed_by_its_corner_nearest_the_plane() {
        let view = facing_north();
        let near = view.nearest(Vec3::new(30.0, -5.0, 0.0), Vec3::new(80.0, 5.0, 10.0));
        assert_eq!(near, 30.0, "facing +X the low X side is nearest");
        let south = SortView::new(Vec3::ZERO, wow_to_bevy([-1.0, 0.0, 0.0]));
        let far = south.nearest(Vec3::new(-80.0, -5.0, 0.0), Vec3::new(-30.0, 5.0, 10.0));
        assert_eq!(far, 30.0, "facing −X the high X side is nearest");
    }

    #[test]
    fn a_camera_looking_straight_down_puts_everything_in_one_bucket() {
        let view = SortView::new(Vec3::ZERO, Vec3::NEG_Y);
        assert_eq!(view.distance(Vec3::new(500.0, 500.0, 0.0)), 0.0);
    }

    /// The sort table's lanes run chunk doodads, objects, then group doodads within a bucket, and
    /// a nearer bucket before a farther; the room walk runs after the whole table, and the
    /// sorted-models pass after both (`0x79ab2f`): its interior-linked objects, then its rejected
    /// ones by bucket.
    #[test]
    fn the_set_order_is_the_render_cull_order() {
        let link = MapLinkOrder::default();
        let order = GroupLinkOrder::default();
        let mut steps = [
            SetStep::LeftOut(LeftOut::Rejected, 2, LeftOutTie::Rejected(Reverse(link))),
            SetStep::Room(
                RoomPlace::Other(ExteriorRoot::default()),
                3,
                3,
                RoomLane::Object,
                RoomTie::Object(order),
            ),
            SetStep::LeftOut(LeftOut::Interior, 0, LeftOutTie::Interior(link)),
            SetStep::LeftOut(LeftOut::Rejected, 0, LeftOutTie::Rejected(Reverse(link))),
            SetStep::SortTable(
                1,
                SortLane::Chunk,
                SortTie::Chunk {
                    area: 0,
                    chunk: 0,
                    mcrf: 0,
                },
            ),
            SetStep::SortTable(
                0,
                SortLane::Group,
                SortTie::Group {
                    cull_bucket: 0,
                    place: 0,
                    group: 0,
                    modr: 0,
                },
            ),
            SetStep::Room(
                RoomPlace::Other(ExteriorRoot::default()),
                3,
                3,
                RoomLane::Doodad,
                RoomTie::Doodad(0),
            ),
            SetStep::SortTable(0, SortLane::Object, SortTie::Object(Reverse(link))),
            SetStep::SortTable(
                0,
                SortLane::Chunk,
                SortTie::Chunk {
                    area: 0,
                    chunk: 0,
                    mcrf: 0,
                },
            ),
        ];
        steps.sort();
        assert_eq!(
            steps,
            [
                SetStep::SortTable(
                    0,
                    SortLane::Chunk,
                    SortTie::Chunk {
                        area: 0,
                        chunk: 0,
                        mcrf: 0
                    }
                ),
                SetStep::SortTable(0, SortLane::Object, SortTie::Object(Reverse(link))),
                SetStep::SortTable(
                    0,
                    SortLane::Group,
                    SortTie::Group {
                        cull_bucket: 0,
                        place: 0,
                        group: 0,
                        modr: 0,
                    }
                ),
                SetStep::SortTable(
                    1,
                    SortLane::Chunk,
                    SortTie::Chunk {
                        area: 0,
                        chunk: 0,
                        mcrf: 0
                    }
                ),
                SetStep::Room(
                    RoomPlace::Other(ExteriorRoot::default()),
                    3,
                    3,
                    RoomLane::Doodad,
                    RoomTie::Doodad(0)
                ),
                SetStep::Room(
                    RoomPlace::Other(ExteriorRoot::default()),
                    3,
                    3,
                    RoomLane::Object,
                    RoomTie::Object(order)
                ),
                SetStep::LeftOut(LeftOut::Interior, 0, LeftOutTie::Interior(link)),
                SetStep::LeftOut(LeftOut::Rejected, 0, LeftOutTie::Rejected(Reverse(link))),
                SetStep::LeftOut(LeftOut::Rejected, 2, LeftOutTie::Rejected(Reverse(link))),
            ]
        );
    }

    /// A doodad host at a WoW point: a map doodad, or a building's of `groups`. Its placed box is
    /// 20 yd, past the 15 yd bound of fade level 3 (far 750 yd), so only the fade tests see a fade.
    fn host(at: [f32; 3], building: Option<(Entity, &[u16])>) -> DoodadAnimHost {
        let mut fade = crate::particles::EmitterFade::sphere(1.0, wow_to_bevy(at));
        fade.size = 20.0;
        if let Some((instance, groups)) = building {
            fade.instance = Some(instance);
            fade.room = Some(crate::wmo_portal::WmoGroupVis {
                instance,
                groups: groups.into(),
            });
        }
        DoodadAnimHost {
            meshes: Vec::new(),
            fade,
            clip: None,
            armed_at: 0.0,
            window_hi: f32::NEG_INFINITY,
            anim_id: None,
            linked: false,
            kept: true,
            active: true,
            drawn: true,
            parked_at: 0.0,
            fade_out: None,
        }
    }

    /// The #1797 cases through the step rules: two buckets, one bucket holding a map doodad, an
    /// object and a building's exterior doodad, and an interior group's doodad and object. The
    /// walk runs the set order backwards: the far bucket, then the near bucket's group doodad,
    /// object and map doodad, with the room walk, set after the whole table, first of all.
    #[test]
    fn the_culls_place_each_model_in_the_walk() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let group = |flags, lo: [f32; 3], hi: [f32; 3]| benilla_assets::WmoGroupNav {
            flags,
            bbox_min: lo,
            bbox_max: hi,
            ref_start: 0,
            ref_count: 0,
            area_table_id: 0,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        };
        // Group 0 an exterior courtyard 50 yd ahead of the eye, group 1 an interior room.
        let model = WmoModel {
            group_nav: vec![
                group(0x8, [60.0, -5.0, 0.0], [70.0, 5.0, 10.0]),
                group(0, [300.0, -5.0, 0.0], [310.0, 5.0, 10.0]),
            ],
            ..Default::default()
        };
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true, true],
                interior_fog: vec![false, false],
                liquid_visited: vec![false, false],
                views: Vec::new(),
                flooded: vec![None, None],
            })
            .id();
        // Off the chunk grid, so no corner sits on a rounding tie.
        let (camera, frustum, _) = camera_at([10.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let far_map = world.spawn(host([250.0, 5.0, 0.0], None)).id();
        let near_map = world.spawn(host([80.0, 5.0, 0.0], None)).id();
        let courtyard = world
            .spawn(host([65.0, 0.0, 0.0], Some((building, &[0]))))
            .id();
        let room_prop = world
            .spawn(host([305.0, 0.0, 0.0], Some((building, &[1]))))
            .id();
        let steps = world
            .run_system_once(
                move |hosts: Query<(Entity, &DoodadAnimHost)>, rooms: SceneRooms| {
                    let cull = SceneCull::new(&camera, &frustum, 1000.0);
                    let mut steps: Vec<(SetStep, Entity)> = hosts
                        .iter()
                        .map(|(e, h)| {
                            (
                                as_set(doodad_step(
                                    h,
                                    None,
                                    None,
                                    &view,
                                    &cull,
                                    &rooms.area_order(&view),
                                    &rooms,
                                    &crate::occlusion::OcclusionQueries::default(),
                                    &mut GroupCulls::default(),
                                )),
                                e,
                            )
                        })
                        .collect();
                    let object = Entity::from_raw_u32(900).expect("valid entity id");
                    let chest = Entity::from_raw_u32(901).expect("valid entity id");
                    steps.push((
                        as_set(object_step(
                            &view,
                            &cull,
                            &self::chest([53.0, 0.0, 1.0], 1.5),
                            MapLinkOrder::default(),
                            None,
                            false,
                            &rooms,
                            &crate::occlusion::OcclusionQueries::default(),
                            &mut GroupCulls::default(),
                        )),
                        object,
                    ));
                    let claim = UnitWmoRoom::claimed(crate::wmo_portal::WmoRoom {
                        instance: building,
                        group: 1,
                    });
                    let in_room = self::chest([301.5, 0.0, 1.0], 1.5);
                    steps.push((
                        as_set(object_step(
                            &view,
                            &cull,
                            &in_room,
                            MapLinkOrder::default(),
                            Some(&claim),
                            false,
                            &rooms,
                            &crate::occlusion::OcclusionQueries::default(),
                            &mut GroupCulls::default(),
                        )),
                        chest,
                    ));
                    steps
                },
            )
            .expect("the step system runs");
        let step_of = |e| steps.iter().find(|s| s.1 == e).map(|s| s.0);
        assert_eq!(
            step_of(far_map),
            Some(SetStep::SortTable(
                6,
                SortLane::Chunk,
                SortTie::Chunk {
                    area: 0,
                    chunk: 0,
                    mcrf: 0
                }
            ))
        );
        assert_eq!(
            step_of(near_map),
            Some(SetStep::SortTable(
                1,
                SortLane::Chunk,
                SortTie::Chunk {
                    area: 0,
                    chunk: 0,
                    mcrf: 0
                }
            ))
        );
        assert_eq!(
            step_of(courtyard),
            Some(SetStep::SortTable(
                1,
                SortLane::Group,
                SortTie::Group {
                    cull_bucket: 1,
                    place: 0,
                    group: 0,
                    modr: 0,
                }
            ))
        );
        assert_eq!(
            step_of(room_prop),
            Some(SetStep::Room(
                RoomPlace::Other(ExteriorRoot::default()),
                1,
                1,
                RoomLane::Doodad,
                RoomTie::Doodad(0)
            ))
        );
        let object = Entity::from_raw_u32(900).expect("valid entity id");
        let chest = Entity::from_raw_u32(901).expect("valid entity id");
        assert_eq!(
            step_of(object),
            Some(SetStep::SortTable(
                1,
                SortLane::Object,
                SortTie::Object(Reverse(MapLinkOrder::default()))
            ))
        );
        assert_eq!(
            step_of(chest),
            Some(SetStep::Room(
                RoomPlace::Other(ExteriorRoot::default()),
                1,
                1,
                RoomLane::Object,
                RoomTie::Object(GroupLinkOrder::default())
            ))
        );
        let mut walk = steps;
        walk.sort_unstable_by_key(|&s| std::cmp::Reverse(s));
        let order: Vec<Entity> = walk.into_iter().map(|(_, e)| e).collect();
        assert_eq!(
            order,
            [chest, room_prop, far_map, courtyard, object, near_map],
            "the room walk, the far bucket, then the near bucket's group doodad, object and map doodad"
        );
    }

    /// A building's doodad nearer than its group's corner takes the group's bucket (`0x79994b`).
    #[test]
    fn a_group_doodad_never_sits_below_its_groups_bucket() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let model = WmoModel {
            group_nav: vec![benilla_assets::WmoGroupNav {
                flags: 0x8,
                bbox_min: [110.0, -5.0, 0.0],
                bbox_max: [120.0, 5.0, 10.0],
                ref_start: 0,
                ref_count: 0,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }],
            ..Default::default()
        };
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id();
        let view = SortView::new(Vec3::ZERO, wow_to_bevy([1.0, 0.0, 0.0]));
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        // Its centre is 40 yd out (bucket 1), its group's nearest corner 110 yd (bucket 3).
        world.spawn(host([40.0, 0.0, 0.0], Some((building, &[0]))));
        let step = world
            .run_system_once(move |hosts: Query<&DoodadAnimHost>, rooms: SceneRooms| {
                let cull = SceneCull::new(&camera, &frustum, 1000.0);
                as_set(doodad_step(
                    hosts.single().expect("one host"),
                    None,
                    None,
                    &view,
                    &cull,
                    &rooms.area_order(&view),
                    &rooms,
                    &crate::occlusion::OcclusionQueries::default(),
                    &mut GroupCulls::default(),
                ))
            })
            .expect("the step system runs");
        assert_eq!(
            step,
            SetStep::SortTable(
                3,
                SortLane::Group,
                SortTie::Group {
                    cull_bucket: 3,
                    place: 0,
                    group: 0,
                    modr: 0,
                }
            )
        );
    }

    /// A group doodad's own bucket is measured from its sphere's near edge, the centre's distance
    /// less its radius (`0x799920`), so a large prop near a bucket edge lands one bucket nearer.
    #[test]
    fn a_group_doodads_bucket_measures_from_its_spheres_near_edge() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let model = WmoModel {
            group_nav: vec![benilla_assets::WmoGroupNav {
                flags: 0x8,
                bbox_min: [5.0, -5.0, 0.0],
                bbox_max: [100.0, 5.0, 10.0],
                ref_start: 0,
                ref_count: 0,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }],
            ..Default::default()
        };
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id();
        let view = SortView::new(Vec3::ZERO, wow_to_bevy([1.0, 0.0, 0.0]));
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        // The group's nearest corner is 5 yd out (bucket 0); the prop's centre 80 yd out (bucket 2)
        // with a 20 yd radius, so its near edge is 60 yd out (bucket 1).
        let mut doodad = host([80.0, 0.0, 5.0], Some((building, &[0])));
        doodad.fade.radius = 20.0;
        world.spawn(doodad);
        let step = world
            .run_system_once(move |hosts: Query<&DoodadAnimHost>, rooms: SceneRooms| {
                let cull = SceneCull::new(&camera, &frustum, 1000.0);
                as_set(doodad_step(
                    hosts.single().expect("one host"),
                    None,
                    None,
                    &view,
                    &cull,
                    &rooms.area_order(&view),
                    &rooms,
                    &crate::occlusion::OcclusionQueries::default(),
                    &mut GroupCulls::default(),
                ))
            })
            .expect("the step system runs");
        assert_eq!(
            step,
            SetStep::SortTable(
                1,
                SortLane::Group,
                SortTie::Group {
                    cull_bucket: 0,
                    place: 0,
                    group: 0,
                    modr: 0,
                }
            )
        );
    }

    /// The culls and the sorted-models pass (`0x793450`). The sort table keeps an object whose
    /// sphere the camera frustum keeps, though its box be outside (`0x79310e`); the room walk one
    /// whose sphere a view the walk carried into its group keeps (`0x7932f2`), not the camera
    /// frustum alone. Either left out is still set animating within 33.3 yd of the camera
    /// (`0x793510`), and last of all, so its keys fire first; farther, the pass stops it
    /// (`0x793551` with 0).
    #[test]
    fn a_left_out_object_within_a_third_of_a_hundred_yards_is_set_last() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let model = WmoModel {
            group_nav: vec![benilla_assets::WmoGroupNav {
                flags: 0,
                bbox_min: [-20.0, -20.0, -5.0],
                bbox_max: [60.0, 60.0, 15.0],
                ref_start: 0,
                ref_count: 0,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }],
            ..Default::default()
        };
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let (camera, frustum, clip) = camera_at([0.0, 0.0, 0.0]);
        let instance = |visible, views| WmoPortalInstance {
            handle: handle.clone(),
            world_from_local: bevy::math::Affine3A::IDENTITY,
            name_set: 0,
            visible: vec![visible],
            interior_fog: vec![false],
            liquid_visited: vec![false],
            flooded: vec![None],
            views,
        };
        // A doorway a fifth of the screen wide each way, the one view the walk carried in.
        let doorway = crate::exterior_cull::window_frustum([-0.2, -0.2, 0.2, 0.2], &clip);
        let shut = world.spawn(instance(false, Vec::new())).id();
        let open = world
            .spawn(instance(true, vec![view_of(0, None, doorway)]))
            .id();
        let unwalked = world.spawn(instance(true, Vec::new())).id();
        let steps = world
            .run_system_once(move |rooms: SceneRooms| {
                let view = SortView::of_camera(&camera);
                let cull = SceneCull::new(&camera, &frustum, 1000.0);
                let claim = |instance| {
                    UnitWmoRoom::claimed(crate::wmo_portal::WmoRoom { instance, group: 0 })
                };
                let step = |at: [f32; 3], r: f32, room: Option<Entity>| {
                    let claim = room.map(claim);
                    object_step(
                        &view,
                        &cull,
                        &chest(at, r),
                        MapLinkOrder::default(),
                        claim.as_ref(),
                        false,
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    )
                };
                [
                    // A chest 10 yd behind the camera.
                    step([-10.0, 0.0, 1.0], 1.0, None),
                    // A chest 40 yd ahead, wholly outside the frustum.
                    step([40.0, 45.0, 1.0], 1.0, None),
                    // The same chest in the frustum.
                    step([40.0, 0.0, 1.0], 1.0, None),
                    // Its box outside a side plane, its sphere crossing it.
                    step([40.0, 43.0, 1.0], 2.5, None),
                    // An interior chest 10 yd off in a room the portal walk does not reach.
                    step([10.0, 0.0, 1.0], 1.0, Some(shut)),
                    // An interior chest 40 yd off in that room.
                    step([40.0, 0.0, 1.0], 1.0, Some(shut)),
                    // An interior chest in the doorway's view.
                    step([10.0, 0.0, 1.0], 1.0, Some(open)),
                    // One 40 yd off in the camera frustum, outside the doorway's view.
                    step([40.0, 20.0, 1.0], 1.0, Some(open)),
                    // One 11 yd off, outside the doorway's view.
                    step([10.0, 5.0, 1.0], 1.0, Some(open)),
                    // A chest in a building no flood has narrowed: the camera frustum keeps it.
                    step([40.0, 20.0, 1.0], 1.0, Some(unwalked)),
                ]
            })
            .expect("the step system runs");
        let object = SetStep::SortTable(
            1,
            SortLane::Object,
            SortTie::Object(Reverse(MapLinkOrder::default())),
        );
        let roomed = |instance| {
            let _ = instance;
            SetStep::Room(
                RoomPlace::Other(ExteriorRoot::default()),
                0,
                0,
                RoomLane::Object,
                RoomTie::Object(GroupLinkOrder::default()),
            )
        };
        let link = MapLinkOrder::default();
        let rejected = SetStep::LeftOut(LeftOut::Rejected, 0, LeftOutTie::Rejected(Reverse(link)));
        let interior = SetStep::LeftOut(LeftOut::Interior, 0, LeftOutTie::Interior(link));
        assert_eq!(
            steps,
            [
                ModelStep::Set(rejected),
                ModelStep::Stop,
                ModelStep::Set(object),
                ModelStep::Set(object),
                ModelStep::Set(interior),
                ModelStep::Stop,
                ModelStep::Set(roomed(open)),
                ModelStep::Stop,
                ModelStep::Set(interior),
                ModelStep::Set(roomed(unwalked)),
            ]
        );
        let walk_first = steps
            .iter()
            .filter_map(|s| match s {
                ModelStep::Set(step) => Some(*step),
                _ => None,
            })
            .max();
        assert_eq!(
            walk_first,
            Some(rejected),
            "the pass sets after every cull, so its objects fire before the buckets and rooms"
        );
    }

    /// The entity bit `0x400` (`0x7934df`-`0x7934e6`): a left-out model past 33.3 yd is set where a
    /// wire object is stopped, undrawn all the same; the culls and the last bucket judge it alike.
    #[test]
    fn a_model_of_any_reach_is_set_where_a_wire_object_is_stopped() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let steps = world
            .run_system_once(move |rooms: SceneRooms| {
                let step = |at: [f32; 3], reach| {
                    reach_step(
                        &view,
                        &cull,
                        &chest(at, 1.0),
                        MapLinkOrder(3),
                        None,
                        false,
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                        reach,
                    )
                };
                // Outside a side plane 40 yd ahead, in view, and past the last bucket.
                [[40.0, 45.0, 1.0], [40.0, 0.0, 1.0], [2500.0, 0.0, 1.0]]
                    .map(|at| [step(at, ModelReach::Near), step(at, ModelReach::Any)])
            })
            .expect("the step system runs");
        let [[object, model], seen, past] = steps;
        assert_eq!(object, ModelStep::Stop);
        assert!(
            matches!(model.set(), Some(SetStep::LeftOut(LeftOut::Rejected, 1, _))) && !model.kept(),
            "set by the left-out pass, undrawn: {model:?}"
        );
        assert!(seen[0].kept() && seen[0] == seen[1], "in view: {seen:?}");
        assert_eq!(past, [ModelStep::NotReached; 2], "past the last bucket");
    }

    /// The culls' three answers: a doodad the frustum rejects is set within 10 yd and stopped
    /// beyond (`0x799a79`), and a model in a bucket the sort table does not visit is not reached.
    /// The rejected doodads sit in a chunk cell that is in view, behind the 45° side plane.
    #[test]
    fn the_step_functions_answer_set_stop_and_not_reached() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let results = world
            .run_system_once(move |rooms: SceneRooms| {
                // Chunk cell x and y 0..33.3: in view, though each sphere is outside y ≤ x.
                let near = host([4.0, 8.0, 0.0], None);
                let far = host([4.0, 14.0, 0.0], None);
                let gone = host([2500.0, 0.0, 0.0], None);
                [
                    doodad_step(
                        &near,
                        None,
                        None,
                        &view,
                        &cull,
                        &rooms.area_order(&view),
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ),
                    doodad_step(
                        &far,
                        None,
                        None,
                        &view,
                        &cull,
                        &rooms.area_order(&view),
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ),
                    doodad_step(
                        &gone,
                        None,
                        None,
                        &view,
                        &cull,
                        &rooms.area_order(&view),
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ),
                    object_step(
                        &view,
                        &cull,
                        &chest([2500.0, 0.0, 1.0], 1.0),
                        MapLinkOrder::default(),
                        None,
                        false,
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ),
                ]
            })
            .expect("the step system runs");
        assert!(
            matches!(results[0], ModelStep::SetNear(_)) && !results[0].kept(),
            "8.9 yd: set within 10 yd, not drawn"
        );
        assert_eq!(results[1], ModelStep::Stop, "14.6 yd: stopped");
        assert_eq!(
            results[2],
            ModelStep::NotReached,
            "doodad past the last bucket"
        );
        assert_eq!(
            results[3],
            ModelStep::NotReached,
            "object past the last bucket"
        );
    }

    /// A chunk's doodads are culled only after the chunk box passes the frustum (`0x799df5` ->
    /// `0x799980` at `0x799e3f`), and an exterior group's only after its box passes (`0x79a205` ->
    /// `0x7998a0` at `0x79a242`): a doodad in a chunk or group box out of view is not reached.
    #[test]
    fn a_doodad_whose_chunk_or_group_box_is_out_of_view_is_not_reached() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let model = WmoModel {
            group_nav: vec![nav(0x8, [-70.0, -5.0, 0.0], [-60.0, 5.0, 10.0])],
            ..Default::default()
        };
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let steps = world
            .run_system_once(move |rooms: SceneRooms| {
                // A chunk doodad 15 yd behind the camera: its chunk cell x -33.3..0 is behind too.
                let chunk = host([-15.0, 0.0, 0.0], None);
                // An exterior group's doodad inside the group box behind the camera.
                let group = host([-65.0, 0.0, 0.0], Some((building, &[0])));
                [
                    doodad_step(
                        &chunk,
                        None,
                        None,
                        &view,
                        &cull,
                        &rooms.area_order(&view),
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ),
                    doodad_step(
                        &group,
                        None,
                        None,
                        &view,
                        &cull,
                        &rooms.area_order(&view),
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ),
                ]
            })
            .expect("the step system runs");
        assert_eq!(
            steps,
            [ModelStep::NotReached, ModelStep::NotReached],
            "an out-of-view chunk or exterior group gets no cull call"
        );
    }

    /// A map chunk's box is its grid cell from the lowest height to the highest, raised to each
    /// listed doodad's top (`0x7c5220`, `0x7b4fb5`), and the chunk cull tests it at `0x799df5`:
    /// a doodad at z 33.4 over 0..2 yd terrain sits in the box 0..38.4, not a 33.3 yd band around
    /// its sphere. A camera below the doodad sees that box and reaches the doodad; the rejected
    /// doodad past 10 yd is stopped rather than left unreached.
    #[test]
    fn the_chunk_box_gate_tests_the_terrain_and_doodad_height_range() {
        use benilla_movement::doodad::Model as Hull;
        use benilla_movement::math::{Bounds as MBounds, Vec3 as MVec3};
        use benilla_movement::terrain::MAP_ORIGIN;
        use bevy::ecs::system::RunSystemOnce;

        struct Models(Arc<Hull>);
        impl crate::terrain_stream::FacetModels for Models {
            fn m2(&self, _: &str) -> Option<Arc<Hull>> {
                Some(self.0.clone())
            }
            fn wmo(&self, _: &str) -> Option<&benilla_assets::WmoModel> {
                None
            }
        }

        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, frustum, _) = camera_at([100.0, 104.0, -1.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        // A tile whose chunk (row 508, col 508: x and y 100..133.3) has 0..2 yd terrain and lists
        // one doodad whose model box spans z 33.4 ± 5, raising the chunk box top to 38.4.
        let mut mcvt = vec![0.0f32; 145];
        mcvt[0] = 2.0;
        let chunk = benilla_formats::ChunkMesh {
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            vertex_colors: Vec::new(),
            indices: Vec::new(),
            holes: 0,
            base_texture: None,
            layer_textures: Vec::new(),
            layer_effect_ids: Vec::new(),
            layer_flags: Vec::new(),
            env_base: false,
            alpha_map: None,
            shadow: None,
            mcsh: None,
            shadow_shift: 0,
            pred_tex: [0; 64],
            no_effect_doodad: [false; 64],
            index_x: 12,
            index_y: 12,
            area_id: 0,
            impassable: false,
            liquids: Vec::new(),
            liquid_grids: Vec::new(),
            mcvt,
            base_z: 0.0,
            flags: 0,
            doodad_refs: vec![9],
            wmo_refs: Vec::new(),
        };
        let placed = benilla_formats::Doodad {
            model: "tall.m2".into(),
            position: [104.0, 104.0, 33.4],
            rotation: [0.0; 3],
            scale: 1.0,
            unique_id: 9,
            flags: 0,
            raw_scale: 1024,
            raw_position: [MAP_ORIGIN - 104.0, 33.4, MAP_ORIGIN - 104.0],
        };
        let hull = Arc::new(Hull {
            bounds: MBounds::new(MVec3::new(-0.5, -0.5, -5.0), MVec3::new(0.5, 0.5, 5.0)),
            ..Hull::default()
        });
        let mut map = crate::terrain_stream::FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[placed], &[], None, &Models(hull));
        let queries = built_queries(&camera, 1000.0, &map);
        world.insert_resource(map);
        let mut host = host([104.0, 104.0, 33.4], None);
        host.fade.radius = 5.0;
        let step = world
            .run_system_once(move |rooms: SceneRooms| {
                doodad_step(
                    &host,
                    None,
                    Some(9),
                    &view,
                    &cull,
                    &rooms.area_order(&view),
                    &rooms,
                    &queries,
                    &mut GroupCulls::default(),
                )
            })
            .expect("the step system runs");
        assert_eq!(
            step,
            ModelStep::Stop,
            "the 0..38.4 box is in view: the rejected doodad past 10 yd is stopped"
        );
    }

    /// The reach test answers for the whole walk: a doodad it leaves out, whatever its place and
    /// building, is one no cull sets or keeps.
    #[test]
    fn a_doodad_out_of_reach_is_one_no_cull_sets() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let model = WmoModel {
            group_nav: vec![benilla_assets::WmoGroupNav {
                flags: 0x8,
                bbox_min: [-400.0; 3],
                bbox_max: [400.0; 3],
                ref_start: 0,
                ref_count: 0,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }],
            ..Default::default()
        };
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id();
        let (camera, frustum, _) = camera_at([10.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let (out, set) = world
            .run_system_once(move |rooms: SceneRooms| {
                let (mut out, mut set) = (0, 0);
                for cleared in [false, true] {
                    let mut cull = SceneCull::new(&camera, &frustum, 1000.0);
                    cull.sort_cull = !cleared;
                    for x in -12..60 {
                        for y in -12..12 {
                            for of in [None, Some((building, &[0u16][..]))] {
                                let at = [x as f32 * 8.0, y as f32 * 8.0, 0.0];
                                let host = host(at, of);
                                let step = doodad_step(
                                    &host,
                                    None,
                                    None,
                                    &view,
                                    &cull,
                                    &rooms.area_order(&view),
                                    &rooms,
                                    &crate::occlusion::OcclusionQueries::default(),
                                    &mut GroupCulls::default(),
                                );
                                if doodad_in_reach(&host, &cull) {
                                    set += usize::from(step.set().is_some());
                                } else {
                                    out += 1;
                                    assert!(step.set().is_none() && !step.kept(), "{at:?}");
                                }
                            }
                        }
                    }
                }
                (out, set)
            })
            .expect("the step system runs");
        assert!(out > 1000 && set > 100, "both sides are met: {out} {set}");
    }

    /// One map chunk of tile (31, 31) with 0..2 yd terrain and no placed doodads.
    pub(crate) fn terrain_chunk(index_x: u32, index_y: u32) -> benilla_formats::ChunkMesh {
        let mut mcvt = vec![0.0f32; 145];
        mcvt[0] = 2.0;
        benilla_formats::ChunkMesh {
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            vertex_colors: Vec::new(),
            indices: Vec::new(),
            holes: 0,
            base_texture: None,
            layer_textures: Vec::new(),
            layer_effect_ids: Vec::new(),
            layer_flags: Vec::new(),
            env_base: false,
            alpha_map: None,
            shadow: None,
            mcsh: None,
            shadow_shift: 0,
            pred_tex: [0; 64],
            no_effect_doodad: [false; 64],
            index_x,
            index_y,
            area_id: 0,
            impassable: false,
            liquids: Vec::new(),
            liquid_grids: Vec::new(),
            mcvt,
            base_z: 0.0,
            flags: 0,
            doodad_refs: Vec::new(),
            wmo_refs: Vec::new(),
        }
    }

    /// A map doodad is reached only through a chunk whose MCRF lists it and whose box passes the
    /// frustum (`0x799d40` -> `0x799980` at `0x799df5`): with a listing chunk behind the camera
    /// and one in view, the in-view chunk's bucket wins.
    #[test]
    fn a_map_doodad_is_reached_through_a_listing_chunk_whose_box_is_in_view() {
        use bevy::ecs::system::RunSystemOnce;
        struct NoModels;
        impl crate::terrain_stream::FacetModels for NoModels {
            fn m2(&self, _: &str) -> Option<Arc<benilla_movement::doodad::Model>> {
                None
            }
            fn wmo(&self, _: &str) -> Option<&benilla_assets::WmoModel> {
                None
            }
        }
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        // Tile 31, 31: chunk (index_x 12, index_y 15) is x 0..33.3, y 100..133.3 (behind the
        // camera, listing uid 1); chunk (12, 12) is x 100..133.3, y 100..133.3 (in view, listing
        // uid 1 in bucket 1).
        let behind = {
            let mut c = terrain_chunk(12, 15);
            c.doodad_refs = vec![1];
            c
        };
        let ahead = {
            let mut c = terrain_chunk(12, 12);
            c.doodad_refs = vec![1];
            c
        };
        let placed = benilla_formats::Doodad {
            model: "d.m2".into(),
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: 1.0,
            unique_id: 1,
            flags: 0,
            raw_scale: 1024,
            raw_position: [0.0; 3],
        };
        let mut map = crate::terrain_stream::FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[behind, ahead], &[placed], &[], None, &NoModels);
        let (camera, frustum, _) = camera_at([50.0, 90.0, 1.0]);
        let queries = built_queries(&camera, 1000.0, &map);
        world.insert_resource(map);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let mut host = host([110.0, 105.0, 1.0], None);
        host.fade.radius = 60.0;
        let step = world
            .run_system_once(move |rooms: SceneRooms| {
                doodad_step(
                    &host,
                    None,
                    Some(1),
                    &view,
                    &cull,
                    &rooms.area_order(&view),
                    &rooms,
                    &queries,
                    &mut GroupCulls::default(),
                )
            })
            .expect("the step system runs");
        assert_eq!(
            step,
            ModelStep::Set(SetStep::SortTable(
                1,
                SortLane::Chunk,
                SortTie::Chunk {
                    area: 0,
                    chunk: crate::terrain_stream::chunk_add_order(12, 12),
                    mcrf: 0,
                }
            )),
            "the in-view listing chunk buckets the doodad to 1"
        );
    }

    /// `0x799d40` calls the exterior-doodad cull (`0x799980`) from the bucket list the chunk sits
    /// in (`0x799e3f`), so the chunk cull's kept bucket is the doodad's bucket even at a bucket
    /// edge where the sort view's own rounding would pick the other one.
    #[test]
    fn a_map_doodads_bucket_is_the_one_the_chunk_cull_kept_it_in() {
        use bevy::ecs::system::RunSystemOnce;
        struct NoModels;
        impl crate::terrain_stream::FacetModels for NoModels {
            fn m2(&self, _: &str) -> Option<Arc<benilla_movement::doodad::Model>> {
                None
            }
            fn wmo(&self, _: &str) -> Option<&benilla_assets::WmoModel> {
                None
            }
        }
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let chunk_x = 21 * 16 + 12;
        let chunk_y = 21 * 16 + 12;
        let mut c = terrain_chunk(12, 12);
        c.doodad_refs = vec![1];
        let placed = benilla_formats::Doodad {
            model: "d.m2".into(),
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: 1.0,
            unique_id: 1,
            flags: 0,
            raw_scale: 1024,
            raw_position: [0.0; 3],
        };
        let mut map = crate::terrain_stream::FacetMap::new(false, |_, _| true);
        map.insert_tile(21, 21, &[c], &[placed], &[], None, &NoModels);
        let tb = map
            .chunk_terrain_box(chunk_x, chunk_y)
            .expect("the chunk's stored terrain box");
        let (lo, hi) = (
            Vec3::new(tb.min.x, tb.min.y, tb.min.z),
            Vec3::new(tb.max.x, tb.max.y, tb.max.z),
        );
        let look = wow_to_bevy([1.0, 1.0, 0.0]);
        let camera = |ex: f32| {
            let t = Transform::from_translation(wow_to_bevy([ex, 5400.0, 12.0]))
                .looking_to(look, Vec3::Y);
            GlobalTransform::from(t)
        };
        // Sweep the eye along x until the sort view's bucket flips, then scan that transition
        // finely for an eye where the chunk cull's rounding keeps the other bucket.
        let mut found = None;
        let mut prev: Option<(f32, u8)> = None;
        for k in 0..=5000 {
            let ex = 5370.0 + k as f32 * 0.001;
            let view = SortView::of_camera(&camera(ex));
            let Some(b) = view.nearest_bucket(lo, hi) else {
                prev = None;
                continue;
            };
            if let Some((prev_ex, prev_b)) = prev {
                if prev_b != b {
                    for j in 1..200 {
                        let fine = prev_ex + (ex - prev_ex) * (j as f32 / 200.0);
                        let cam = camera(fine);
                        let view = SortView::of_camera(&cam);
                        let Some(old_b) = view.nearest_bucket(lo, hi) else {
                            continue;
                        };
                        let queries = built_queries(&cam, 1000.0, &map);
                        if let Some(kept_b) = queries.chunk_kept_bucket(chunk_x, chunk_y) {
                            if kept_b != old_b {
                                found = Some((fine, old_b, kept_b));
                                break;
                            }
                        }
                    }
                    if found.is_some() {
                        break;
                    }
                }
            }
            prev = Some((ex, b));
        }
        let (ex, old_b, kept_b) =
            found.expect("a bucket edge where the two bucketings disagree is in the sweep");
        let cam = camera(ex);
        let view = SortView::of_camera(&cam);
        let cull_proj = Projection::Perspective(bevy::camera::PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let clip = cull_proj.get_clip_from_view() * cam.to_matrix().inverse();
        let cull = SceneCull::new(&cam, &Frustum::from_clip_from_world(&clip), 1000.0);
        let queries = built_queries(&cam, 1000.0, &map);
        world.insert_resource(map);
        let mut host = host([5450.0, 5450.0, 12.0], None);
        host.fade.radius = 10.0;
        let step = world
            .run_system_once(move |rooms: SceneRooms| {
                doodad_step(
                    &host,
                    None,
                    Some(1),
                    &view,
                    &cull,
                    &rooms.area_order(&view),
                    &rooms,
                    &queries,
                    &mut GroupCulls::default(),
                )
            })
            .expect("the step system runs");
        assert_ne!(old_b, kept_b, "the sweep found a disagreeing edge");
        assert_eq!(
            step,
            ModelStep::Set(SetStep::SortTable(
                kept_b,
                SortLane::Chunk,
                SortTie::Chunk {
                    area: 0,
                    chunk: crate::terrain_stream::chunk_add_order(12, 12),
                    mcrf: 0,
                }
            )),
            "the doodad takes the chunk cull's kept bucket {kept_b}, not the view's {old_b}"
        );
    }

    /// A map doodad whose tile still waits on its models is culled by the chunk's terrain box
    /// (`0x7c5220` builds the chunk box with the chunk, before its doodads load), not skipped.
    #[test]
    fn a_doodad_in_a_pending_tile_uses_its_chunk_terrain_box() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let mut chunk = terrain_chunk(12, 12);
        chunk.doodad_refs = vec![1];
        let mut map = crate::terrain_stream::FacetMap::new(false, |_, _| true);
        map.set_pending_boxes(31, 31, &[chunk]);
        let (camera, frustum, _) = camera_at([105.0, 105.0, 1.0]);
        let queries = built_queries(&camera, 1000.0, &map);
        world.insert_resource(map);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let host = host([110.0, 110.0, 1.0], None);
        let step = world
            .run_system_once(move |rooms: SceneRooms| {
                doodad_step(
                    &host,
                    None,
                    Some(1),
                    &view,
                    &cull,
                    &rooms.area_order(&view),
                    &rooms,
                    &queries,
                    &mut GroupCulls::default(),
                )
            })
            .expect("the step system runs");
        assert_eq!(
            step,
            ModelStep::Set(SetStep::SortTable(
                0,
                SortLane::Chunk,
                SortTie::Chunk {
                    area: 0,
                    chunk: crate::terrain_stream::chunk_add_order(12, 12),
                    mcrf: 0,
                }
            )),
            "the pending tile's terrain box reaches the doodad"
        );
    }

    /// Def flag `0x800` (`0x791d65`/`0x791d6a`, alpha 1.0 from `0x791d5a`) skips only the feather:
    /// a kept no-feather doodad is set inside its fade level's band and not reached past the far
    /// edge the cull's fade-level skip (`0x7999bc`) cuts it at.
    #[test]
    fn a_no_feather_doodad_is_set_inside_its_band_and_not_reached_past_its_far_edge() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let steps = world
            .run_system_once(move |rooms: SceneRooms| {
                let no_feather = |at: [f32; 3]| {
                    let mut h = host(at, None);
                    // A 1 yd box picks fade level 0, whose fade ends at 30 yd.
                    h.fade.size = 1.0;
                    h.fade.no_fade = true;
                    h
                };
                let near = no_feather([20.0, 0.0, 0.0]);
                let far = no_feather([40.0, 0.0, 0.0]);
                [
                    doodad_step(
                        &near,
                        None,
                        None,
                        &view,
                        &cull,
                        &rooms.area_order(&view),
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ),
                    doodad_step(
                        &far,
                        None,
                        None,
                        &view,
                        &cull,
                        &rooms.area_order(&view),
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ),
                ]
            })
            .expect("the step system runs");
        assert!(
            matches!(steps[0], ModelStep::Set(_)),
            "inside the band: set, got {:?}",
            steps[0]
        );
        assert_eq!(
            steps[1],
            ModelStep::NotReached,
            "past the 30 yd far edge: not reached"
        );
    }

    /// The scene add (`0x791cb0`, behind every kept doodad at `0x799a2a`/`0x7988b3`/`0x799ca8`)
    /// returns before setting it animating (`0x791e33`) past its distance fade (`0x791daf`,
    /// `0x791e1f`, `0x791e28`), so a kept doodad past its fade is not reached; an interior one
    /// past 10 yd is stopped by the room cull (`0x799c2f`) and not set again.
    #[test]
    fn a_kept_doodad_past_its_fade_band_is_not_reached() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let model = WmoModel {
            group_nav: vec![
                nav(0x8, [60.0, -5.0, 0.0], [70.0, 5.0, 10.0]),
                nav(0, [10.0, -10.0, -5.0], [50.0, 10.0, 5.0]),
            ],
            ..Default::default()
        };
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true, true],
                interior_fog: vec![false, false],
                liquid_visited: vec![false, false],
                views: Vec::new(),
                flooded: vec![None, None],
            })
            .id();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let steps = world
            .run_system_once(move |rooms: SceneRooms| {
                let faded = |at: [f32; 3], building: Option<(Entity, &[u16])>| {
                    let mut h = host(at, building);
                    // A 1 yd box picks fade level 0, whose fade ends at 30 yd.
                    h.fade.size = 1.0;
                    h
                };
                // Kept chunk and exterior-group doodads at 40 and 65 yd, past the 30 yd fade.
                let chunk = faded([40.0, 0.0, 0.0], None);
                let group = faded([65.0, 0.0, 0.0], Some((building, &[0])));
                let room = faded([35.0, 0.0, 0.0], Some((building, &[1])));
                [
                    doodad_step(
                        &chunk,
                        None,
                        None,
                        &view,
                        &cull,
                        &rooms.area_order(&view),
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ),
                    doodad_step(
                        &group,
                        None,
                        None,
                        &view,
                        &cull,
                        &rooms.area_order(&view),
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ),
                    doodad_step(
                        &room,
                        None,
                        None,
                        &view,
                        &cull,
                        &rooms.area_order(&view),
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ),
                ]
            })
            .expect("the step system runs");
        assert_eq!(
            steps,
            [
                ModelStep::NotReached,
                ModelStep::NotReached,
                ModelStep::Stop
            ],
            "a kept doodad past its fade is not set, and an interior one past 10 yd stays stopped"
        );
    }

    /// One placed group's nav row for a new room-walk test.
    pub(crate) fn nav(flags: u32, lo: [f32; 3], hi: [f32; 3]) -> benilla_assets::WmoGroupNav {
        benilla_assets::WmoGroupNav {
            flags,
            bbox_min: lo,
            bbox_max: hi,
            ref_start: 0,
            ref_count: 0,
            area_table_id: 0,
            fog_indices: [0; 4],
            group_liquid: benilla_formats::NO_GROUP_LIQUID,
        }
    }

    /// Two objects in one bucket walk in map entity list order (`0x7b5590` head-links into the bucket at `0x792f46`, set from `0x793060`, walked at `0xaeedd0`).
    #[test]
    fn two_objects_in_one_bucket_walk_in_the_map_entity_lists_order() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        // Two GameObjects entering the map in turn: both link at its entity list's head
        // (`0x7c0670`), so the first takes -1 and the second -2.
        let first = MapLinkOrder(-1);
        let second = MapLinkOrder(-2);
        let first_entity = Entity::from_raw_u32(11).expect("valid entity id");
        let second_entity = Entity::from_raw_u32(12).expect("valid entity id");
        let mut walk = world
            .run_system_once(move |rooms: SceneRooms| {
                let at = self::chest([40.0, 0.0, 1.0], 1.5);
                let occ = crate::occlusion::OcclusionQueries::default();
                let step = |link| {
                    as_set(object_step(
                        &view,
                        &cull,
                        &at,
                        link,
                        None,
                        false,
                        &rooms,
                        &occ,
                        &mut GroupCulls::default(),
                    ))
                };
                vec![(step(first), first_entity), (step(second), second_entity)]
            })
            .expect("the step system runs");
        assert_eq!(
            walk[0].0,
            SetStep::SortTable(
                1,
                SortLane::Object,
                SortTie::Object(std::cmp::Reverse(first))
            )
        );
        assert_eq!(
            walk[1].0,
            SetStep::SortTable(
                1,
                SortLane::Object,
                SortTie::Object(std::cmp::Reverse(second))
            )
        );
        // The walk runs the set order backwards: the second enterer, at the entity list's head,
        // is set first and so fires last.
        walk.sort_by_key(|a| std::cmp::Reverse(a.0));
        assert_eq!(
            walk.iter().map(|&(_, e)| e).collect::<Vec<_>>(),
            [second_entity, first_entity]
        );
    }

    /// Two doodads of one exterior group walk later MODR first (`0x7bf740` tail-links into the bucket at `0x79995f`, walked from its head at `0x7987a0`).
    #[test]
    fn two_doodads_of_one_group_walk_in_reverse_modr_order() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let model = WmoModel {
            group_nav: vec![nav(0x8, [60.0, -5.0, 0.0], [70.0, 5.0, 10.0])],
            ..Default::default()
        };
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let (camera, frustum, _) = camera_at([10.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id();
        let first = world
            .spawn(host([65.0, 0.0, 0.0], Some((building, &[0]))))
            .id();
        let second = world
            .spawn(host([66.0, 1.0, 0.0], Some((building, &[0]))))
            .id();
        let order = |modr: u16| DoodadOrder::listed(&[modr]);
        let orders = [order(0), order(1)];
        let steps = world
            .run_system_once(
                move |hosts: Query<(Entity, &DoodadAnimHost)>, rooms: SceneRooms| {
                    let cull = SceneCull::new(&camera, &frustum, 1000.0);
                    hosts
                        .iter()
                        .map(|(entity, host)| {
                            let order = if entity == first {
                                &orders[0]
                            } else {
                                &orders[1]
                            };
                            (
                                as_set(doodad_step(
                                    host,
                                    Some(order),
                                    None,
                                    &view,
                                    &cull,
                                    &rooms.area_order(&view),
                                    &rooms,
                                    &crate::occlusion::OcclusionQueries::default(),
                                    &mut GroupCulls::default(),
                                )),
                                entity,
                            )
                        })
                        .collect::<Vec<_>>()
                },
            )
            .expect("the step system runs");
        let step_of = |e| steps.iter().find(|s| s.1 == e).map(|s| s.0);
        assert_eq!(
            step_of(first),
            Some(SetStep::SortTable(
                1,
                SortLane::Group,
                SortTie::Group {
                    cull_bucket: 1,
                    place: 0,
                    group: 0,
                    modr: 0,
                }
            ))
        );
        assert_eq!(
            step_of(second),
            Some(SetStep::SortTable(
                1,
                SortLane::Group,
                SortTie::Group {
                    cull_bucket: 1,
                    place: 0,
                    group: 0,
                    modr: 1,
                }
            ))
        );
        let mut walk = steps;
        walk.sort_by_key(|a| std::cmp::Reverse(a.0));
        assert_eq!(
            walk.iter().map(|&(_, e)| e).collect::<Vec<_>>(),
            [second, first],
            "the later MODR entry is set first and fires last"
        );
    }

    /// The stairwell model: interior `g0` (stairwell, floor at z=0) and interior `g1` (taproom, above at z=10) joined by a vertical portal, so a camera in the taproom seeds `g1` before its across group `g0`.
    fn two_room_walk_model() -> WmoModel {
        use benilla_assets::{WmoPortalInfo, WmoPortalRef};
        let group = |flags: u32, min: [f32; 3], max: [f32; 3], ref_start: u16, ref_count: u16| {
            benilla_assets::WmoGroupNav {
                flags,
                bbox_min: min,
                bbox_max: max,
                ref_start,
                ref_count,
                area_table_id: 0,
                fog_indices: [0; 4],
                group_liquid: benilla_formats::NO_GROUP_LIQUID,
            }
        };
        WmoModel {
            portal_vertices: vec![
                [-5.0, -5.0, 10.0],
                [5.0, -5.0, 10.0],
                [5.0, 5.0, 10.0],
                [-5.0, 5.0, 10.0],
            ],
            portal_infos: vec![WmoPortalInfo {
                start_vertex: 0,
                count: 4,
                plane: [0.0, 0.0, 1.0, -10.0],
            }],
            portal_refs: vec![
                WmoPortalRef {
                    portal: 0,
                    group: 1,
                    side: -1,
                },
                WmoPortalRef {
                    portal: 0,
                    group: 0,
                    side: 1,
                },
            ],
            group_nav: vec![
                group(0, [-5.0, -5.0, 0.0], [5.0, 5.0, 11.0], 0, 1),
                group(0, [-20.0, -20.0, 10.0], [20.0, 20.0, 20.0], 1, 1),
            ],
            group_collision_tris: vec![
                vec![
                    [[-5.0, -5.0, 0.0], [5.0, -5.0, 0.0], [5.0, 5.0, 0.0]],
                    [[-5.0, -5.0, 0.0], [5.0, 5.0, 0.0], [-5.0, 5.0, 0.0]],
                ],
                Vec::new(),
            ],
            ..Default::default()
        }
    }

    /// Runs the frame's portal flood (`compute_wmo_pvs`) over the stairwell model at the origin, the camera in the taproom (`g1`) over the stairwell (`g0`) looking along WoW +X.
    fn flooded_two_rooms() -> (World, Entity, Mat4) {
        use bevy::camera::{CameraProjection, PerspectiveProjection};
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        world.init_resource::<Assets<benilla_assets::AdtTile>>();
        world.init_resource::<crate::terrain_stream::TerrainStreamer>();
        world.init_resource::<crate::wmo_portal::WmoCullProbe>();
        world.init_resource::<crate::wmo_portal::CameraWmoFog>();
        world.init_resource::<CameraInteriorClaim>();
        world.init_resource::<crate::wmo_portal::ExteriorWindows>();
        world.init_resource::<crate::wmo_portal::SortPortalView>();
        world.init_resource::<crate::wmo_portal::ScenePortalViews>();
        world.init_resource::<crate::occlusion::OcclusionQueries>();
        world.init_resource::<Messages<AssetEvent<WmoModel>>>();
        let handle = world
            .resource_mut::<Assets<WmoModel>>()
            .add(two_room_walk_model());
        let camera = Transform::from_translation(wow_to_bevy([0.0, 0.0, 12.0]))
            .looking_to(wow_to_bevy([1.0, 0.0, 0.0]), Vec3::Y);
        let projection = PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        };
        let clip = projection.get_clip_from_view() * camera.to_matrix().inverse();
        world.spawn((
            crate::view::WorldCamera,
            GlobalTransform::from(camera),
            Projection::Perspective(projection),
        ));
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true, true],
                interior_fog: vec![false, false],
                liquid_visited: vec![false, false],
                views: Vec::new(),
                flooded: vec![None, None],
            })
            .id();
        world
            .run_system_once(crate::wmo_portal::compute_wmo_pvs)
            .expect("the flood runs");
        (world, building, clip)
    }

    /// Two rooms follow the portal walk's visit order (`0x799310`, tail-linked at `0x799366`), not group index; doodads set per group from its head (`0x799b70`).
    #[test]
    fn two_rooms_follow_the_portal_walks_visit_order() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, building, clip) = flooded_two_rooms();
        let visits: Vec<u16> = world
            .get::<WmoPortalInstance>(building)
            .expect("the placement")
            .views
            .iter()
            .map(|v| v.group)
            .collect();
        assert_eq!(
            visits.first(),
            Some(&1),
            "the flood enters the taproom before the stairwell: {visits:?}"
        );
        assert!(visits.contains(&0), "and reaches the stairwell: {visits:?}");
        let room0 = world
            .spawn(host([2.0, 0.0, 5.0], Some((building, &[0]))))
            .id();
        let room1 = world
            .spawn(host([2.0, 0.0, 15.0], Some((building, &[1]))))
            .id();
        let order = DoodadOrder::listed(&[0]);
        let view = SortView::new(wow_to_bevy([0.0, 0.0, 12.0]), wow_to_bevy([1.0, 0.0, 0.0]));
        let camera = GlobalTransform::from(
            Transform::from_translation(wow_to_bevy([0.0, 0.0, 12.0]))
                .looking_to(wow_to_bevy([1.0, 0.0, 0.0]), Vec3::Y),
        );
        let frustum = Frustum::from_clip_from_world(&clip);
        let steps = world
            .run_system_once(
                move |hosts: Query<(Entity, &DoodadAnimHost)>, rooms: SceneRooms| {
                    let cull = SceneCull::new(&camera, &frustum, 1000.0);
                    hosts
                        .iter()
                        .map(|(entity, host)| {
                            (
                                as_set(doodad_step(
                                    host,
                                    Some(&order),
                                    None,
                                    &view,
                                    &cull,
                                    &rooms.area_order(&view),
                                    &rooms,
                                    &crate::occlusion::OcclusionQueries::default(),
                                    &mut GroupCulls::default(),
                                )),
                                entity,
                            )
                        })
                        .collect::<Vec<_>>()
                },
            )
            .expect("the step system runs");
        let step_of = |e| steps.iter().find(|s| s.1 == e).map(|s| s.0);
        assert_eq!(
            step_of(room0),
            Some(SetStep::Room(
                RoomPlace::Viewer,
                1,
                0,
                RoomLane::Doodad,
                RoomTie::Doodad(0)
            ))
        );
        assert_eq!(
            step_of(room1),
            Some(SetStep::Room(
                RoomPlace::Viewer,
                0,
                1,
                RoomLane::Doodad,
                RoomTie::Doodad(0)
            ))
        );
        let mut walk = steps;
        walk.sort_by_key(|a| std::cmp::Reverse(a.0));
        assert_eq!(
            walk.iter().map(|&(_, e)| e).collect::<Vec<_>>(),
            [room0, room1],
            "the later visit is set first and fires last"
        );
    }

    /// An object linked into two groups is set by the first visited group whose carried views keep it (`0x793270` in visit order, guard `0x7932c4`), not the lowest group index.
    #[test]
    fn an_object_linked_into_two_groups_is_set_by_the_first_visited_group_that_keeps_it() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, building, clip) = flooded_two_rooms();
        let eye = wow_to_bevy([0.0, 0.0, 12.0]);
        let camera = GlobalTransform::from(
            Transform::from_translation(eye).looking_to(wow_to_bevy([1.0, 0.0, 0.0]), Vec3::Y),
        );
        let frustum = Frustum::from_clip_from_world(&clip);
        // On the stairwell's rim, in both rooms' full-screen views.
        let at = Placed {
            world_box: (Vec3::new(3.0, -1.0, 9.0), Vec3::new(5.0, 1.0, 11.0)),
            centre: wow_to_bevy([4.0, 0.0, 10.0]),
            radius: 1.0,
        };
        let claim = UnitWmoRoom::claimed_with(
            crate::wmo_portal::WmoRoom {
                instance: building,
                group: 0,
            },
            &[1],
        );
        let step = world
            .run_system_once(move |rooms: SceneRooms| {
                let view = SortView::of_camera(&camera);
                let cull = SceneCull::new(&camera, &frustum, 1000.0);
                object_step(
                    &view,
                    &cull,
                    &at,
                    MapLinkOrder(-1),
                    Some(&claim),
                    false,
                    &rooms,
                    &crate::occlusion::OcclusionQueries::default(),
                    &mut GroupCulls::default(),
                )
            })
            .expect("the step system runs");
        assert_eq!(
            step,
            ModelStep::Set(SetStep::Room(
                RoomPlace::Viewer,
                0,
                1,
                RoomLane::Object,
                RoomTie::Object(GroupLinkOrder(0))
            )),
            "the first visited room, the taproom (g1), keeps it though the claim names g0"
        );
    }

    /// Two units and a GameObject in one room fire in group entity link list order (`0x793270`): the GameObject head-links (`0x7c201c`), so tail units fire first, latest tail first.
    #[test]
    fn room_objects_fire_in_their_group_link_list_order() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let model = WmoModel {
            group_nav: vec![nav(0, [-5.0, -5.0, -5.0], [5.0, 5.0, 5.0])],
            ..Default::default()
        };
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let claims = [
            ("go", GroupLinkOrder(-1)),
            ("unit_a", GroupLinkOrder(1)),
            ("unit_b", GroupLinkOrder(2)),
        ];
        let mut steps: Vec<(SetStep, &str)> = world
            .run_system_once(move |rooms: SceneRooms| {
                let steps: Vec<(SetStep, &str)> = claims
                    .iter()
                    .map(|&(name, order)| {
                        let claim = UnitWmoRoom::claimed(crate::wmo_portal::WmoRoom {
                            instance: building,
                            group: 0,
                        })
                        .with_order(order);
                        (
                            as_set(object_step(
                                &view,
                                &cull,
                                &self::chest([1.0, 0.0, 1.0], 1.0),
                                MapLinkOrder::default(),
                                Some(&claim),
                                false,
                                &rooms,
                                &crate::occlusion::OcclusionQueries::default(),
                                &mut GroupCulls::default(),
                            )),
                            name,
                        )
                    })
                    .collect();
                steps
            })
            .expect("the step system runs");
        for ((step, _), (_, order)) in steps.iter().zip(claims.iter()) {
            assert_eq!(
                *step,
                SetStep::Room(
                    RoomPlace::Other(ExteriorRoot::default()),
                    0,
                    0,
                    RoomLane::Object,
                    RoomTie::Object(*order)
                )
            );
        }
        steps.sort_by_key(|&s| std::cmp::Reverse(s.0));
        let fired: Vec<&str> = steps.into_iter().map(|(_, name)| name).collect();
        assert_eq!(
            fired,
            ["unit_b", "unit_a", "go"],
            "the tail-linked units fire in reverse list order and the head-linked GameObject last"
        );
    }

    /// Left-out objects walk their culled list from the head (`0x793450`): interior ones tail-linked in map order (`0x792ee1`), rejected ones per bucket in reverse map order (`0x793205`-`0x79324b`).
    #[test]
    fn left_out_objects_follow_the_culled_lists_order() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let model = WmoModel {
            group_nav: vec![nav(0, [-20.0, -20.0, -5.0], [60.0, 60.0, 15.0])],
            ..Default::default()
        };
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        let building = world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![false],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let first = MapLinkOrder(1);
        let second = MapLinkOrder(2);
        let steps = world
            .run_system_once(move |rooms: SceneRooms| {
                let interior = |link| {
                    let claim = UnitWmoRoom::claimed(crate::wmo_portal::WmoRoom {
                        instance: building,
                        group: 0,
                    });
                    as_set(object_step(
                        &view,
                        &cull,
                        &self::chest([10.0, 0.0, 1.0], 1.0),
                        link,
                        Some(&claim),
                        false,
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ))
                };
                let rejected = |link| {
                    as_set(object_step(
                        &view,
                        &cull,
                        &self::chest([-10.0, 0.0, 1.0], 1.0),
                        link,
                        None,
                        false,
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    ))
                };
                [
                    interior(first),
                    interior(second),
                    rejected(first),
                    rejected(second),
                ]
            })
            .expect("the step system runs");
        assert_eq!(
            steps[0],
            SetStep::LeftOut(LeftOut::Interior, 0, LeftOutTie::Interior(MapLinkOrder(1)))
        );
        assert_eq!(
            steps[1],
            SetStep::LeftOut(LeftOut::Interior, 0, LeftOutTie::Interior(MapLinkOrder(2)))
        );
        assert_eq!(
            steps[2],
            SetStep::LeftOut(
                LeftOut::Rejected,
                0,
                LeftOutTie::Rejected(Reverse(MapLinkOrder(1)))
            )
        );
        assert_eq!(
            steps[3],
            SetStep::LeftOut(
                LeftOut::Rejected,
                0,
                LeftOutTie::Rejected(Reverse(MapLinkOrder(2)))
            )
        );
        let mut interior = [steps[0], steps[1]];
        interior.sort_by_key(|&s| Reverse(s));
        assert!(
            interior[0] > interior[1],
            "the interior list's later entry is set last and fires first"
        );
        let mut rejected = [steps[2], steps[3]];
        rejected.sort_by_key(|&s| Reverse(s));
        assert!(
            rejected[0] > rejected[1],
            "the rejected bucket list's later entry is set last and fires first"
        );
        assert!(
            interior[0] < rejected[0],
            "the interior list precedes every rejected bucket in the set order"
        );
    }

    /// A cleared sort table (`0x79aa67`) splices each bucket's entity list into the sorted-models
    /// pass's list (`0x794250`): its objects are left out rather than dropped, set within 33.3 yd
    /// (`0x793510`) and stopped beyond (`0x793551`), without the frustum or occlusion tests. An
    /// object past the last bucket (`0x792f36`) is never listed and stays unreached.
    #[test]
    fn a_cleared_sort_table_leaves_its_buckets_to_the_sorted_models_pass() {
        use bevy::camera::{PerspectiveProjection, Projection};
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, _, _) = camera_at([0.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let projection = Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let cull = SceneCull::of_camera_with_sort(
            &camera,
            &projection,
            1000.0,
            &SortPortalView {
                inside: true,
                view_depth: -1.0,
                rect: [0.0, 0.0, 0.0, 0.0],
            },
        );
        let link = MapLinkOrder(3);
        let results = world
            .run_system_once(move |rooms: SceneRooms| {
                let step = |at: [f32; 3]| {
                    object_step(
                        &view,
                        &cull,
                        &chest(at, 0.5),
                        link,
                        None,
                        false,
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    )
                };
                [
                    step([20.0, 0.0, 0.0]),
                    step([40.0, 0.0, 0.0]),
                    step([2500.0, 0.0, 0.0]),
                ]
            })
            .expect("the step system runs");
        assert_eq!(
            results[0],
            ModelStep::Set(SetStep::LeftOut(
                LeftOut::Rejected,
                0,
                LeftOutTie::Rejected(Reverse(link))
            )),
            "20 yd, in bucket 0: the spliced list sets it"
        );
        assert_eq!(
            results[1],
            ModelStep::Stop,
            "40 yd, past 33.3 yd: the sorted-models pass stops it"
        );
        assert_eq!(
            results[2],
            ModelStep::NotReached,
            "past the last bucket: not added to any bucket list, so never listed"
        );
    }

    /// A building with one exterior group at 60-70 yd ahead, whose nearest corner buckets to 1.
    fn exterior_building(world: &mut World) -> Entity {
        let model = WmoModel {
            group_nav: vec![nav(0x8, [60.0, -5.0, 0.0], [70.0, 5.0, 10.0])],
            ..Default::default()
        };
        let handle = world.resource_mut::<Assets<WmoModel>>().add(model);
        world
            .spawn(WmoPortalInstance {
                handle,
                world_from_local: bevy::math::Affine3A::IDENTITY,
                name_set: 0,
                visible: vec![true],
                interior_fog: vec![false],
                liquid_visited: vec![false],
                views: Vec::new(),
                flooded: vec![None],
            })
            .id()
    }

    /// With the sort table cleared (`0x79aa67`) the exterior-group walk `0x79a160` does not run:
    /// a building's sorted group asks no frustum, volume or buffer-box query.
    #[test]
    fn a_cleared_sort_table_asks_no_group_queries() {
        use bevy::camera::{PerspectiveProjection, Projection};
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let building = exterior_building(&mut world);
        let doodad = world
            .spawn(host([65.0, 0.0, 0.0], Some((building, &[0]))))
            .id();
        let (camera, _, _) = camera_at([10.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let projection = Projection::Perspective(PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let cull = SceneCull::of_camera_with_sort(
            &camera,
            &projection,
            1000.0,
            &SortPortalView {
                inside: true,
                view_depth: -1.0,
                rect: [0.0, 0.0, 0.0, 0.0],
            },
        );
        let (step, counts) = world
            .run_system_once(move |hosts: Query<&DoodadAnimHost>, rooms: SceneRooms| {
                let doodad_host = hosts.get(doodad).expect("the doodad host");
                let occ = crate::occlusion::OcclusionQueries::default();
                let step = doodad_step(
                    doodad_host,
                    None,
                    None,
                    &view,
                    &cull,
                    &rooms.area_order(&view),
                    &rooms,
                    &occ,
                    &mut GroupCulls::default(),
                );
                (step, occ.query_counts())
            })
            .expect("the step system runs");
        assert_eq!(
            step,
            ModelStep::NotReached,
            "the cleared table drops the sorted group"
        );
        assert_eq!(counts, (0, 0, 0), "the group's queries are not asked");
    }

    /// Two placements' exterior groups in one bucket follow the defs' prepare order (`0x7b6110`, `0x792ad0` at `0x7b6412`), not entity order.
    #[test]
    fn two_placements_exterior_groups_follow_the_prepare_order() {
        use crate::wmo_portal::WmoPlacementOrder;
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let spawn = |world: &mut World, place: u32| {
            let building = exterior_building(world);
            world.entity_mut(building).insert(WmoPlacementOrder(place));
            building
        };
        // The lower entity prepares later: entity order is the reverse of the reference's.
        let later = spawn(&mut world, 1);
        let earlier = spawn(&mut world, 0);
        let first = world
            .spawn(host([65.0, 0.0, 0.0], Some((later, &[0]))))
            .id();
        let second = world
            .spawn(host([66.0, 1.0, 0.0], Some((earlier, &[0]))))
            .id();
        let order = DoodadOrder::listed(&[0]);
        let (camera, frustum, _) = camera_at([10.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let steps = world
            .run_system_once(
                move |hosts: Query<(Entity, &DoodadAnimHost)>, rooms: SceneRooms| {
                    let cull = SceneCull::new(&camera, &frustum, 1000.0);
                    hosts
                        .iter()
                        .map(|(entity, host)| {
                            (
                                as_set(doodad_step(
                                    host,
                                    Some(&order),
                                    None,
                                    &view,
                                    &cull,
                                    &rooms.area_order(&view),
                                    &rooms,
                                    &crate::occlusion::OcclusionQueries::default(),
                                    &mut GroupCulls::default(),
                                )),
                                entity,
                            )
                        })
                        .collect::<Vec<_>>()
                },
            )
            .expect("the step system runs");
        let step_of = |e| steps.iter().find(|s| s.1 == e).map(|s| s.0);
        assert_eq!(
            step_of(first),
            Some(SetStep::SortTable(
                1,
                SortLane::Group,
                SortTie::Group {
                    cull_bucket: 1,
                    place: 1,
                    group: 0,
                    modr: 0,
                }
            ))
        );
        assert_eq!(
            step_of(second),
            Some(SetStep::SortTable(
                1,
                SortLane::Group,
                SortTie::Group {
                    cull_bucket: 1,
                    place: 0,
                    group: 0,
                    modr: 0,
                }
            ))
        );
        let mut walk = steps;
        walk.sort_by_key(|a| std::cmp::Reverse(a.0));
        assert_eq!(
            walk.iter().map(|&(_, e)| e).collect::<Vec<_>>(),
            [first, second],
            "the group prepared later is culled later and fires first"
        );
    }

    /// The walk of `group` a placement's flood left, from the viewer's groups or from an exterior
    /// group, seen in the whole of `frustum`.
    fn view_of(group: u16, root: Option<u16>, frustum: Frustum) -> crate::wmo_portal::RoomView {
        crate::wmo_portal::RoomView {
            group,
            root,
            frustum,
        }
    }

    /// A placement of `groups` at the origin, all visible, with the walks `views`.
    fn walked_placement(
        world: &mut World,
        place: u32,
        groups: Vec<benilla_assets::WmoGroupNav>,
        views: Vec<crate::wmo_portal::RoomView>,
    ) -> Entity {
        let n = groups.len();
        let handle = world.resource_mut::<Assets<WmoModel>>().add(WmoModel {
            group_nav: groups,
            ..Default::default()
        });
        world
            .spawn((
                WmoPortalInstance {
                    handle,
                    world_from_local: bevy::math::Affine3A::IDENTITY,
                    name_set: 0,
                    visible: vec![true; n],
                    interior_fog: vec![false; n],
                    liquid_visited: vec![false; n],
                    views,
                    flooded: vec![None; n],
                },
                WmoPlacementOrder(place),
            ))
            .id()
    }

    /// The camera is in `viewer`, and in the moved placement `moved` beside it.
    fn claim_viewer(world: &mut World, viewer: Entity, moved: Option<Entity>) {
        world.insert_resource(CameraInteriorClaim(Some(InteriorClaim {
            room: crate::wmo_portal::WmoRoom {
                instance: viewer,
                group: 0,
            },
            exterior_visible: false,
            moved,
        })));
    }

    /// Every doodad's step this frame, through one frame's group verdicts.
    fn doodad_steps(
        world: &mut World,
        view: SortView,
        cull: SceneCull,
    ) -> Vec<(Entity, ModelStep)> {
        use bevy::ecs::system::RunSystemOnce;
        world
            .run_system_once(
                move |hosts: Query<(Entity, &DoodadAnimHost)>, rooms: SceneRooms| {
                    let occlusion = crate::occlusion::OcclusionQueries::default();
                    let mut culls = GroupCulls::default();
                    hosts
                        .iter()
                        .map(|(entity, host)| {
                            let step = doodad_step(
                                host,
                                None,
                                None,
                                &view,
                                &cull,
                                &rooms.area_order(&view),
                                &rooms,
                                &occlusion,
                                &mut culls,
                            );
                            (entity, step)
                        })
                        .collect::<Vec<_>>()
                },
            )
            .expect("the step system runs")
    }

    /// The set models of `steps` in set order.
    fn set_order(steps: &[(Entity, ModelStep)]) -> Vec<Entity> {
        let mut set: Vec<_> = steps
            .iter()
            .filter_map(|&(e, s)| Some((s.set()?, e)))
            .collect();
        set.sort_unstable();
        set.into_iter().map(|(_, e)| e).collect()
    }

    /// The viewer's rooms are set ahead of another placement's: its own walk (`0x79aa2c`)
    /// tail-links them (`0x799366`) before the sort-table cull (`0x79aa56`) walks on from the
    /// other's exterior group.
    #[test]
    fn two_placements_rooms_stay_in_one_block_viewer_before_other() {
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let room = || nav(0, [-5.0, -5.0, -5.0], [5.0, 5.0, 5.0]);
        let shell = || nav(0x8, [10.0, -5.0, -5.0], [20.0, 5.0, 5.0]);
        // The other placement is prepared first.
        let viewer = walked_placement(
            &mut world,
            1,
            vec![room(), room(), shell()],
            vec![view_of(0, None, frustum), view_of(1, None, frustum)],
        );
        let other = walked_placement(
            &mut world,
            0,
            vec![room(), room(), shell()],
            vec![view_of(0, Some(2), frustum), view_of(1, Some(2), frustum)],
        );
        claim_viewer(&mut world, viewer, None);
        let mut prop = |at: Entity, group: u16| {
            world
                .spawn(host([1.0, 0.0, 0.0], Some((at, &[group]))))
                .id()
        };
        let other1 = prop(other, 1);
        let other0 = prop(other, 0);
        let viewer1 = prop(viewer, 1);
        let viewer0 = prop(viewer, 0);
        let steps = doodad_steps(
            &mut world,
            SortView::of_camera(&camera),
            SceneCull::new(&camera, &frustum, 1000.0),
        );
        assert_eq!(set_order(&steps), [viewer0, viewer1, other0, other1]);
    }

    /// Outdoors a room is listed by the walk from an exterior group the cull kept (`0x79a160` ->
    /// `0x7b3a10` -> `0x799310`): the rooms of two buildings follow their exterior groups' buckets,
    /// not the buildings.
    #[test]
    fn rooms_follow_the_buckets_of_the_exterior_groups_that_reach_them() {
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let shell = |x: f32| nav(0x8, [x, -5.0, 0.0], [x + 5.0, 5.0, 10.0]);
        let room = || nav(0, [10.0, -5.0, 0.0], [300.0, 5.0, 10.0]);
        // The exterior groups alternate between the buildings: buckets 0, 2, 4 and 6.
        let near = walked_placement(
            &mut world,
            0,
            vec![shell(10.0), shell(150.0), room(), room()],
            vec![view_of(2, Some(0), frustum), view_of(3, Some(1), frustum)],
        );
        let far = walked_placement(
            &mut world,
            1,
            vec![shell(80.0), shell(220.0), room(), room()],
            vec![view_of(2, Some(0), frustum), view_of(3, Some(1), frustum)],
        );
        let mut prop = |at: Entity, group: u16| {
            world
                .spawn(host([50.0, 0.0, 0.0], Some((at, &[group]))))
                .id()
        };
        let (far3, far2) = (prop(far, 3), prop(far, 2));
        let (near3, near2) = (prop(near, 3), prop(near, 2));
        let steps = doodad_steps(
            &mut world,
            SortView::of_camera(&camera),
            SceneCull::new(&camera, &frustum, 1000.0),
        );
        assert_eq!(set_order(&steps), [near2, far2, near3, far3]);
    }

    /// A room only a cut exterior group reaches is in no list: its doodad gets no call, and its
    /// unit goes to the sorted-models pass's interior part, set within 33.3 yd and stopped beyond
    /// (`0x793510`, `0x793551`).
    #[test]
    fn a_room_no_kept_exterior_group_reaches_is_not_walked() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let building = |world: &mut World, shell: benilla_assets::WmoGroupNav| {
            walked_placement(
                world,
                0,
                vec![shell, nav(0, [10.0, -5.0, 0.0], [60.0, 5.0, 10.0])],
                vec![view_of(0, Some(0), frustum), view_of(1, Some(0), frustum)],
            )
        };
        let seen = building(&mut world, nav(0x8, [5.0, -5.0, 0.0], [65.0, 5.0, 10.0]));
        // The same rooms behind an exterior group out of the frustum.
        let cut = building(&mut world, nav(0x8, [-65.0, -5.0, 0.0], [-25.0, 5.0, 10.0]));
        let seen_prop = world.spawn(host([20.0, 0.0, 0.0], Some((seen, &[1])))).id();
        let cut_prop = world.spawn(host([20.0, 0.0, 0.0], Some((cut, &[1])))).id();
        let steps = doodad_steps(&mut world, view, cull);
        assert_eq!(set_order(&steps), [seen_prop]);
        assert!(steps.contains(&(cut_prop, ModelStep::NotReached)));

        let unit = move |instance: Entity, x: f32, rooms: &SceneRooms| {
            let claim = UnitWmoRoom::claimed(crate::wmo_portal::WmoRoom { instance, group: 1 });
            object_step(
                &view,
                &cull,
                &chest([x, 0.0, 1.0], 1.0),
                MapLinkOrder(4),
                Some(&claim),
                false,
                rooms,
                &crate::occlusion::OcclusionQueries::default(),
                &mut GroupCulls::default(),
            )
        };
        let [in_seen, near_cut, far_cut] = world
            .run_system_once(move |rooms: SceneRooms| {
                [
                    unit(seen, 20.0, &rooms),
                    unit(cut, 20.0, &rooms),
                    unit(cut, 50.0, &rooms),
                ]
            })
            .expect("the step system runs");
        assert!(matches!(in_seen, ModelStep::Set(SetStep::Room(..))));
        assert_eq!(
            near_cut,
            ModelStep::Set(SetStep::LeftOut(
                LeftOut::Interior,
                0,
                LeftOutTie::Interior(MapLinkOrder(4))
            ))
        );
        assert_eq!(far_cut, ModelStep::Stop);
    }

    /// A prop an exterior and an interior group both name is set by the listed interior one when the
    /// sort table does not come to it: its exterior group cut, or the table cleared (`0x79aa67`).
    /// Where the table keeps it, that comes first.
    #[test]
    fn a_prop_its_exterior_group_leaves_is_set_by_its_listed_room() {
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let room = nav(0, [-5.0, -5.0, 0.0], [40.0, 5.0, 10.0]);
        let ahead = nav(0x8, [10.0, -5.0, 0.0], [30.0, 5.0, 10.0]);
        let behind = nav(0x8, [-65.0, -5.0, 0.0], [-25.0, 5.0, 10.0]);
        let inn = walked_placement(
            &mut world,
            0,
            vec![room, ahead, behind],
            vec![view_of(0, None, frustum)],
        );
        claim_viewer(&mut world, inn, None);
        let mut prop = |groups: &[u16]| {
            world
                .spawn(host([20.0, 0.0, 0.0], Some((inn, groups))))
                .id()
        };
        let (kept, cut, outside) = (prop(&[0, 1]), prop(&[0, 2]), prop(&[2]));
        let of = |steps: &[(Entity, ModelStep)], e| steps.iter().find(|s| s.0 == e).unwrap().1;
        let in_room = |step| {
            matches!(
                step,
                ModelStep::SetAfterStop(SetStep::Room(
                    RoomPlace::Viewer,
                    0,
                    0,
                    RoomLane::Doodad,
                    _
                ))
            )
        };

        let steps = doodad_steps(&mut world, view, cull);
        assert!(matches!(
            of(&steps, kept),
            ModelStep::Set(SetStep::SortTable(..))
        ));
        assert!(in_room(of(&steps, cut)), "{steps:?}");
        assert_eq!(of(&steps, outside), ModelStep::NotReached);

        let cleared = SceneCull {
            sort_cull: false,
            ..cull
        };
        let steps = doodad_steps(&mut world, view, cleared);
        assert!(in_room(of(&steps, kept)), "{steps:?}");
        assert!(in_room(of(&steps, cut)), "{steps:?}");
        assert_eq!(of(&steps, outside), ModelStep::NotReached);
    }

    /// The room walk culls the viewer's own exterior and callback groups its list holds, and skips
    /// another building's (`0x79a2ad`-`0x79a2ba`): a prop the table rejected in one is set by a view
    /// into it (`0x799b70` at `0x79a2eb`), and so is a body in a ship's cabin over one.
    #[test]
    fn the_viewers_own_exterior_groups_take_room_steps() {
        use bevy::ecs::system::RunSystemOnce;
        let place = |instance, group| crate::wmo_portal::WmoRoom { instance, group };
        for flags in [0x8, 0x10000] {
            let mut world = World::new();
            world.init_resource::<Assets<WmoModel>>();
            let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
            let (_, behind, _) = camera_at([500.0, 0.0, 0.0]);
            let view = SortView::of_camera(&camera);
            let building = |world: &mut World| {
                walked_placement(
                    world,
                    0,
                    vec![
                        nav(0, [-5.0, -5.0, 0.0], [5.0, 5.0, 10.0]),
                        nav(flags, [60.0, -30.0, 0.0], [70.0, 30.0, 10.0]),
                    ],
                    vec![view_of(0, None, frustum), view_of(1, Some(1), frustum)],
                )
            };
            let (inn, other) = (building(&mut world), building(&mut world));
            claim_viewer(&mut world, inn, None);
            // A ship whose cabin no walk lists: its deck is behind the eye.
            let ship = walked_placement(
                &mut world,
                1,
                vec![
                    nav(0, [60.0, -30.0, 0.0], [70.0, 30.0, 10.0]),
                    nav(0x8, [-40.0, -5.0, 0.0], [-30.0, 5.0, 10.0]),
                ],
                vec![view_of(0, Some(1), frustum)],
            );
            world.entity_mut(ship).insert(WmoMovedPlacement);
            let mut prop =
                |at: Entity| world.spawn(host([65.0, -20.0, 0.0], Some((at, &[1])))).id();
            let (own, others) = (prop(inn), prop(other));
            // The table's own frustum is the screen's left half: the group's box meets it, the prop
            // on the right does not.
            let half = {
                use bevy::camera::{CameraProjection, PerspectiveProjection};
                let mut clip = PerspectiveProjection {
                    fov: std::f32::consts::FRAC_PI_2,
                    aspect_ratio: 1.0,
                    near: 0.1,
                    far: 1000.0,
                    ..default()
                }
                .get_clip_from_view()
                    * camera.to_matrix().inverse();
                clip = Mat4::from_cols(
                    Vec4::new(2.0, 0.0, 0.0, 0.0),
                    Vec4::Y,
                    Vec4::Z,
                    Vec4::new(1.0, 0.0, 0.0, 1.0),
                ) * clip;
                Frustum::from_clip_from_world(&clip)
            };
            let cull = SceneCull {
                sort_frustum: half,
                ..SceneCull::new(&camera, &frustum, 1000.0)
            };
            let steps = doodad_steps(&mut world, view, cull);
            let of = |e| steps.iter().find(|s| s.0 == e).unwrap().1;
            assert!(
                matches!(
                    of(own),
                    ModelStep::SetAfterStop(SetStep::Room(
                        RoomPlace::Other(ExteriorRoot { group: 1, .. }),
                        1,
                        1,
                        RoomLane::Doodad,
                        _
                    ))
                ),
                "{steps:?}"
            );
            assert_eq!(of(others), ModelStep::Stop);

            let mut in_cabin = |cull: SceneCull, under: Entity| {
                world
                    .run_system_once(move |rooms: SceneRooms| {
                        object_step(
                            &view,
                            &cull,
                            &chest([65.0, 0.0, 1.0], 1.0),
                            MapLinkOrder(4),
                            Some(&UnitWmoRoom::claimed_over(place(ship, 0), place(under, 1))),
                            false,
                            &rooms,
                            &crate::occlusion::OcclusionQueries::default(),
                            &mut GroupCulls::default(),
                        )
                    })
                    .expect("the step system runs")
            };
            let cut = SceneCull {
                sort_frustum: behind,
                ..cull
            };
            assert_eq!(
                in_cabin(cut, inn),
                ModelStep::Stop,
                "the group is not listed"
            );
            assert!(matches!(
                in_cabin(cull, inn),
                ModelStep::Set(SetStep::Room(_, 1, 1, RoomLane::Object, _))
            ));
            assert_eq!(in_cabin(cull, other), ModelStep::Stop);
        }
    }

    /// The camera inside a moved placement and a map one, by the frame's own locate: the moved
    /// one's rooms are walked first (`0x79a99e`), then the viewer's (`0x79aa2c`), then those the
    /// sort-table cull reaches.
    #[test]
    fn a_moved_placement_around_the_viewers_is_walked_first() {
        use bevy::ecs::system::RunSystemOnce;
        let (mut world, map_wmo, clip) = flooded_two_rooms();
        let camera = {
            let mut cameras =
                world.query_filtered::<&GlobalTransform, With<crate::view::WorldCamera>>();
            *cameras.single(&world).expect("the camera")
        };
        let frustum = Frustum::from_clip_from_world(&clip);
        let moved = {
            let handle = world
                .get::<WmoPortalInstance>(map_wmo)
                .expect("the placement")
                .handle
                .clone();
            world
                .spawn((
                    WmoPortalInstance {
                        handle,
                        world_from_local: bevy::math::Affine3A::IDENTITY,
                        name_set: 0,
                        visible: vec![true, true],
                        interior_fog: vec![false, false],
                        liquid_visited: vec![false, false],
                        views: Vec::new(),
                        flooded: vec![None, None],
                    },
                    WmoPlacementOrder(7),
                    WmoMovedPlacement,
                ))
                .id()
        };
        world
            .run_system_once(crate::wmo_portal::compute_wmo_pvs)
            .expect("the flood runs");
        let claim = world
            .resource::<CameraInteriorClaim>()
            .0
            .expect("the camera is inside");
        assert_eq!(claim.room.instance, map_wmo);
        assert_eq!(claim.moved, Some(moved));
        let other = walked_placement(
            &mut world,
            0,
            vec![
                nav(0x8, [10.0, -5.0, 5.0], [20.0, 5.0, 20.0]),
                nav(0, [1.0, -5.0, 5.0], [20.0, 5.0, 20.0]),
            ],
            vec![view_of(1, Some(0), frustum)],
        );
        let mut prop = |at: Entity, group: u16| {
            world
                .spawn(host([2.0, 0.0, 15.0], Some((at, &[group]))))
                .id()
        };
        let of_other = prop(other, 1);
        let of_viewer = prop(map_wmo, 1);
        let of_moved = prop(moved, 1);
        let steps = doodad_steps(
            &mut world,
            SortView::of_camera(&camera),
            SceneCull::new(&camera, &frustum, 1000.0),
        );
        assert_eq!(set_order(&steps), [of_moved, of_viewer, of_other]);
    }

    /// A moved placement's exterior groups: outdoors they follow every other's in their bucket
    /// (`0x792bd0`); indoors they are in no bucket and are culled after the table with their
    /// doodads (`0x799f80`), ahead of the room walk, in the camera's own frustum, and with no
    /// exterior portal view only when they meet a group the viewer's walk lists.
    #[test]
    fn a_moved_placements_exterior_groups_wait_past_the_buckets() {
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let deck = |x: f32| nav(0x8, [x, -5.0, 0.0], [x + 5.0, 5.0, 10.0]);
        // The ship is prepared first, so its place alone would set it first.
        let ship = walked_placement(&mut world, 0, vec![deck(12.0), deck(40.0)], Vec::new());
        world.entity_mut(ship).insert(WmoMovedPlacement);
        let house = walked_placement(&mut world, 1, vec![deck(12.0)], Vec::new());
        let inn = walked_placement(
            &mut world,
            2,
            vec![nav(0, [-5.0, -5.0, -5.0], [14.0, 5.0, 5.0])],
            vec![view_of(0, None, frustum)],
        );
        let near_deck = world.spawn(host([13.0, 0.0, 0.0], Some((ship, &[0])))).id();
        let far_deck = world.spawn(host([42.0, 0.0, 0.0], Some((ship, &[1])))).id();
        let porch = world
            .spawn(host([13.0, 1.0, 0.0], Some((house, &[0]))))
            .id();

        let steps = doodad_steps(&mut world, view, cull);
        assert_eq!(set_order(&steps), [porch, near_deck, far_deck]);

        let hearth = world.spawn(host([5.0, 0.0, 0.0], Some((inn, &[0])))).id();
        claim_viewer(&mut world, inn, None);
        let steps = doodad_steps(&mut world, view, cull);
        assert_eq!(set_order(&steps), [porch, near_deck, far_deck, hearth]);

        // A sealed room: the table is cleared, and only the deck meeting the room is culled.
        let sealed = SceneCull {
            sort_cull: false,
            ..cull
        };
        let steps = doodad_steps(&mut world, view, sealed);
        assert_eq!(set_order(&steps), [near_deck, hearth]);
        assert!(steps.contains(&(far_deck, ModelStep::NotReached)));
    }

    /// A ship is drawn by the groups in view (`0x79a205`), its origin asked nothing: with the
    /// origin behind the eye the bow ahead stays, and past the bow nothing does.
    #[test]
    fn a_ships_groups_are_culled_and_not_its_origin() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let hull = |x: f32| nav(0x8, [x, -5.0, -5.0], [x + 10.0, 5.0, 5.0]);
        let ship = walked_placement(&mut world, 0, vec![hull(-10.0), hull(40.0)], Vec::new());
        world.entity_mut(ship).insert(WmoMovedPlacement);
        let mut culls = |eye: f32| {
            let (camera, frustum, _) = camera_at([eye, 0.0, 0.0]);
            let view = SortView::of_camera(&camera);
            let cull = SceneCull::new(&camera, &frustum, 1000.0);
            world
                .run_system_once(move |rooms: SceneRooms| {
                    let occlusion = crate::occlusion::OcclusionQueries::default();
                    [0, 1].map(|group| rooms.group_cull(ship, group, &view, &cull, &occlusion))
                })
                .expect("the cull system runs")
        };
        assert!(matches!(culls(25.0), [GroupCull::Cut, GroupCull::Kept(_)]));
        assert!(matches!(culls(60.0), [GroupCull::Cut, GroupCull::Cut]));
    }

    /// An object on a moved placement's exterior groups that the table left out is set by that
    /// pass (`0x793270` at `0x79a13c`), under the first of its groups the pass keeps, whichever
    /// group it is linked into first; a kept bucket sets it before, and the room under the deck that
    /// names it never does (its first link is exterior, `0x7c2a48`).
    #[test]
    fn an_object_on_a_moved_placement_is_set_past_the_table_by_its_kept_group() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let (_, behind, _) = camera_at([500.0, 0.0, 0.0]);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let ship = walked_placement(
            &mut world,
            0,
            vec![
                nav(0x8, [-40.0, -5.0, 0.0], [-30.0, 5.0, 10.0]),
                nav(0x8, [12.0, -5.0, 0.0], [17.0, 5.0, 10.0]),
            ],
            Vec::new(),
        );
        world.entity_mut(ship).insert(WmoMovedPlacement);
        let inn = walked_placement(
            &mut world,
            1,
            vec![nav(0, [-5.0, -5.0, -5.0], [14.0, 5.0, 5.0])],
            vec![view_of(0, None, frustum)],
        );
        claim_viewer(&mut world, inn, None);
        let mut step = |cull: SceneCull, decks: &'static [u16]| {
            world
                .run_system_once(move |rooms: SceneRooms| {
                    let place = |instance, group| crate::wmo_portal::WmoRoom { instance, group };
                    let decks = decks.iter().map(|&g| place(ship, g)).collect();
                    object_step(
                        &view,
                        &cull,
                        &chest([13.0, 0.0, 0.0], 0.5),
                        MapLinkOrder(1),
                        Some(&UnitWmoRoom::on_decks(decks, Some(place(inn, 0)))),
                        false,
                        &rooms,
                        &crate::occlusion::OcclusionQueries::default(),
                        &mut GroupCulls::default(),
                    )
                })
                .expect("the step system runs")
        };
        let late = ModelStep::Set(SetStep::Room(
            RoomPlace::Late(MOVED_PLACE),
            1,
            1,
            RoomLane::Object,
            RoomTie::Object(GroupLinkOrder::default()),
        ));
        // The table cuts it in a narrowed view, and a sealed room clears the table.
        let narrowed = SceneCull {
            sort_frustum: behind,
            ..cull
        };
        let sealed = SceneCull {
            sort_cull: false,
            ..cull
        };
        for cull in [narrowed, sealed] {
            assert_eq!(step(cull, &[1]), late);
            assert_eq!(step(cull, &[0, 1]), late, "its first is behind the eye");
            let left = step(cull, &[0]);
            assert!(!left.kept(), "nor does the room set it: {left:?}");
        }
        assert!(matches!(
            step(cull, &[1]),
            ModelStep::Set(SetStep::SortTable(..))
        ));
    }

    /// The walks list a placement's groups once a frame (`0x799351`), and every ask reads that
    /// list: the first visit places the group, and a sphere is kept by any view into it.
    #[test]
    fn a_placements_rooms_are_listed_once_a_frame() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        world.init_resource::<GroupCulls>();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let (_, away, _) = camera_at([500.0, 0.0, 0.0]);
        let house = walked_placement(
            &mut world,
            3,
            vec![
                nav(0x8, [40.0, -5.0, 0.0], [45.0, 5.0, 10.0]),
                nav(0x8, [12.0, -5.0, 0.0], [17.0, 5.0, 10.0]),
                nav(0, [12.0, -5.0, 0.0], [45.0, 5.0, 10.0]),
            ],
            vec![view_of(2, Some(0), frustum), view_of(2, Some(1), away)],
        );
        let ask = |world: &mut World, at: [f32; 3]| {
            world
                .run_system_once(move |rooms: SceneRooms, mut culls: ResMut<GroupCulls>| {
                    let occlusion = crate::occlusion::OcclusionQueries::default();
                    let frame = CullFrame {
                        view: &SortView::of_camera(&camera),
                        cull: &SceneCull::new(&camera, &frustum, 1000.0),
                        occlusion: &occlusion,
                    };
                    let sphere = Some((wow_to_bevy(at), 0.5));
                    rooms.room_visit(house, 2, sphere, frame, &mut culls)
                })
                .expect("the ask runs")
        };
        let visit = ask(&mut world, [13.0, 0.0, 0.0]).expect("a kept group's walk reached it");
        // The nearer group's walk came second, yet its bucket is first.
        assert!(matches!(visit.place, RoomPlace::Other(root) if root.group == 1));
        assert_eq!((visit.rank, visit.kept), (1, true));
        assert!(!ask(&mut world, [-13.0, 0.0, 0.0]).expect("listed").kept);

        let mut portal = world
            .get_mut::<WmoPortalInstance>(house)
            .expect("the house stands");
        portal.views[0].root = Some(2);
        portal.views[1].root = Some(2);
        assert_eq!(
            ask(&mut world, [13.0, 0.0, 0.0]),
            Some(visit),
            "one list a frame"
        );
        world.resource_mut::<GroupCulls>().begin(|_| true);
        assert_eq!(ask(&mut world, [13.0, 0.0, 0.0]), None);
    }

    /// The object cull asks the occlusion volumes after the frustum (`0x793126`) and the buffer
    /// with the sphere's radius (`0x793135`): an object inside the frustum behind a volume takes
    /// `LeftOut::Rejected` in its bucket, and the sorted-models pass sets it within 33.3 yd and
    /// stops it beyond (`0x793510`, `0x793551`).
    #[test]
    fn an_occluded_object_is_left_out_and_stopped_beyond_33_yards() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.init_resource::<Assets<WmoModel>>();
        let (camera, frustum, _) = camera_at([0.0, 0.0, 0.0]);
        let proj = Projection::Perspective(bevy::camera::PerspectiveProjection {
            fov: std::f32::consts::FRAC_PI_2,
            aspect_ratio: 1.0,
            near: 0.1,
            far: 1000.0,
            ..default()
        });
        let frame = crate::occlusion::OcclusionFrame::new(&camera, &proj, 1000.0, 571)
            .expect("a perspective frame");
        let verts: &'static [[f32; 3]] = Box::leak(
            [
                [20.0, -10.0, -10.0],
                [20.0, -10.0, 10.0],
                [20.0, 10.0, 10.0],
                [20.0, 10.0, -10.0],
            ]
            .to_vec()
            .into_boxed_slice(),
        );
        let volumes: &'static [crate::occlusion::VolumeDef] = Box::leak(
            vec![crate::occlusion::VolumeDef {
                map_id: 571,
                flags: 0,
                verts,
            }]
            .into_boxed_slice(),
        );
        let mut queries = crate::occlusion::OcclusionQueries::default();
        queries.set_tables(volumes, &[]);
        queries.build(&frame, None, None, true);
        assert!(queries.volume_count() > 0);
        let view = SortView::of_camera(&camera);
        let cull = SceneCull::new(&camera, &frustum, 1000.0);
        let link = MapLinkOrder(1);
        let steps = world
            .run_system_once(move |rooms: SceneRooms| {
                let near = chest([30.0, 0.0, 0.0], 0.5);
                let far = chest([70.0, 0.0, 0.0], 0.5);
                let empty = crate::occlusion::OcclusionQueries::default();
                [
                    object_step(
                        &view,
                        &cull,
                        &near,
                        link,
                        None,
                        false,
                        &rooms,
                        &queries,
                        &mut GroupCulls::default(),
                    ),
                    object_step(
                        &view,
                        &cull,
                        &far,
                        link,
                        None,
                        false,
                        &rooms,
                        &queries,
                        &mut GroupCulls::default(),
                    ),
                    object_step(
                        &view,
                        &cull,
                        &near,
                        link,
                        None,
                        false,
                        &rooms,
                        &empty,
                        &mut GroupCulls::default(),
                    ),
                ]
            })
            .expect("the step system runs");
        assert_eq!(
            steps[0],
            ModelStep::Set(SetStep::LeftOut(
                LeftOut::Rejected,
                0,
                LeftOutTie::Rejected(Reverse(link))
            )),
            "within 33.3 yd the sorted-models pass sets the occluded object"
        );
        assert_eq!(steps[1], ModelStep::Stop, "beyond 33.3 yd it is stopped");
        assert_eq!(
            steps[2],
            ModelStep::Set(SetStep::SortTable(
                0,
                SortLane::Object,
                SortTie::Object(Reverse(link))
            )),
            "an empty volume list occludes nothing"
        );
    }
}
