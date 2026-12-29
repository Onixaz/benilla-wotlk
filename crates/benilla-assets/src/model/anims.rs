//! A model's playable animations, and how a requested animation id resolves to one of them.

use benilla_formats::AnimDataCatalog;
pub use benilla_formats::PlayableAnim;
use bevy::animation::graph::{AnimationGraph, AnimationNodeIndex};
use bevy::prelude::*;

/// One event keyframe on a clip, with where as well as when: the reference's event kernel fires at
/// `placement · boneMatrix[bone] · position`, and many records sit far from the model origin.
/// [`Self::offset`] serves a posed joint, [`Self::point`] a bone chain that never moves; both are
/// exact.
#[derive(Debug, Clone, Copy)]
pub struct ClipEvent {
    /// Seconds from the clip start.
    pub time: f32,
    /// The forward-stored 4CC (`*b"$SND"`).
    pub ident: [u8; 4],
    /// The payload: a SoundEntries id for `$SND`/`$DSL`/`$DSO`, else 0.
    pub data: u32,
    /// The bone this record rides.
    pub bone: u16,
    /// The point relative to [`Self::bone`]'s pivot, Bevy space, for the joint's live global.
    pub offset: Vec3,
    /// The point in model space, Bevy axes, for the model's world frame when the chain is still.
    pub point: Vec3,
}

/// One sequence in a model's [`ModelAnimations`] graph.
#[derive(Clone)]
pub struct AnimClip {
    pub anim_id: u16,
    /// The file slot the per-sequence bakes key on, not the index in [`ModelAnimations::clips`].
    pub seq_index: usize,
    pub node: AnimationNodeIndex,
    pub looping: bool,
    /// Length in seconds; a unit streamed in dead seeks its one-shot to the end pose.
    pub duration: f32,
    /// The authored gait speed (yd/s) the playback rate divides the live speed by; 0 if none.
    /// Signed: a backwards gait is authored negative and the reference's guard is `divisor > 0`, so
    /// it plays at 1×. Never take `abs()`.
    pub move_speed: f32,
    /// The cross-fade into this clip, in seconds.
    pub blend_time: f32,
    /// The sequence's bounds-sphere centre, Bevy model space: the reference's mouse-pick broad
    /// phase, ahead of the posed per-triangle test.
    pub bounds_center: Vec3,
    /// The bounds-sphere radius in model-local yards; 0 when unauthored.
    pub bounds_radius: f32,
    /// The sequence's box, Bevy model space, which sizes the blob shadow: clamped to ±5 per axis,
    /// scaled, yaw-rotated, then axis-aligned; zero when unauthored.
    pub bounds_min: Vec3,
    pub bounds_max: Vec3,
    /// The sequence's event keyframes, by time on the clip clock.
    pub events: std::sync::Arc<[ClipEvent]>,
    /// Right- and left-arm masked nodes for the sheath family (89/90), so a draw or stow plays
    /// on one arm over the gait.
    pub arm_nodes: Option<(AnimationNodeIndex, AnimationNodeIndex)>,
    /// The upper-body masked node, so a swing or emote plays over the legs' own animation.
    pub upper_node: Option<AnimationNodeIndex>,
    /// This variation's weight in the reference's per-play roll (`M2Sequence+0x14`).
    pub frequency: u16,
    /// `(minReplay, maxReplay)` (`M2Sequence+0x18/+0x1c`): each arm rolls a play count `R` from
    /// it, so a one-shot runs `R` times. A loop uses it too: a placed doodad re-rolls its
    /// variation when the window expires, every loop for `(0, 0)`.
    pub replay: (u32, u32),
    /// Whether a bone track made a curve; a clip that poses none is only a clock and gets no rig.
    pub poses_bones: bool,
}

/// A model's animations: one `AnimationGraph` shared by its instances, each with its own player.
#[derive(Clone, Component)]
pub struct ModelAnimations {
    pub graph: Handle<AnimationGraph>,
    pub clips: Vec<AnimClip>,
    /// The `HandsClosed` grip nodes `(right, left)`, overlaid while that hand holds a weapon; an
    /// empty hand or a forearm shield stays open.
    pub hand_close: [Option<AnimationNodeIndex>; 2],
    /// The header's PlayableAnimationLookup (`+0x2c/+0x30`): row `i` substitutes for requested id
    /// `i`. Empty on a 3.3.5a model, which [`Self::resolve`] walks through the fallback column.
    pub playable_animation_lookup: Vec<PlayableAnim>,
    /// Each id's head sequence slot, `0xffff` for none, read directly by id: the header's
    /// AnimationLookup (`+0x24/+0x28`) resolved through its hash at load (`0x8260c0`).
    pub animation_lookup: Vec<u16>,
    /// The global-sequence bone channels (an eyelid's blink), free-running over the sequence pose.
    pub global_bones: Vec<super::GlobalBone>,
    /// Index into [`Self::clips`] of the loader-idle seed, the sequence the reference arms at load:
    /// id 0 through the playable lookup, not the first file slot, which on `DuelingFlag.m2` is
    /// Spawn. `None` when that idle is the rest pose and needs no rig.
    pub first_seq: Option<usize>,
    /// The pose evaluator's bake, mirroring [`Self::graph`].
    pub pose: std::sync::Arc<super::PoseSource>,
}

/// A requested animation id resolved to what this model plays (`0x826350`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedAnim {
    /// The id to look up with [`ModelAnimations::find`].
    pub id: u16,
    /// The direction mode (`0x826b00`): 0 forward, 1 reversed from the clip's end, 2 held on its
    /// first frame, 3 held on its last; PATH 1's high-16 code, else the fallback walk's.
    pub dir_flags: u16,
}

impl ResolvedAnim {
    /// The play rate under [`Self::dir_flags`] (`0x826b59`): modes 1 and 3 negate it, 2 and 3 then
    /// zero it.
    pub fn rate(self, rate: f32) -> f32 {
        match self.dir_flags {
            1 => -rate,
            2 | 3 => 0.0,
            _ => rate,
        }
    }

    /// Whether the arm starts at the clip's end: a negated rate does (`0x826b7a`).
    pub fn starts_at_end(self) -> bool {
        matches!(self.dir_flags, 1 | 3)
    }

    /// Applies the mode to a freshly armed clip of `duration` seconds at `rate`: its speed, and
    /// its start at the end for modes 1 and 3.
    pub fn apply(self, active: &mut bevy::animation::ActiveAnimation, rate: f32, duration: f32) {
        active.set_speed(self.rate(rate));
        if self.starts_at_end() {
            // A held clip sits a hair inside its end: a still clock at the end wraps to frame 0.
            let end = if self.dir_flags == 3 {
                (duration - HELD_END_INSET).max(0.0)
            } else {
                duration
            };
            active.seek_to(end);
        }
    }
}

/// How far inside its end a clip held on its last frame sits, in seconds: under a key's spacing.
const HELD_END_INSET: f32 = 1e-3;

impl ModelAnimations {
    /// The id's head variation; a one-shot that alternates uses [`Self::pick_variation`].
    pub fn find(&self, anim_id: u16) -> Option<&AnimClip> {
        self.clips.iter().find(|c| c.anim_id == anim_id)
    }

    /// Whether the model authors `anim_id` (`0x825e00`), which the GameObject arm's remap branches
    /// on. Not `find(..).is_some()`: `clips` lacks the zero-length sequences the parse skips, which
    /// the reference still counts.
    pub fn owns(&self, anim_id: u16) -> bool {
        self.animation_lookup
            .get(anim_id as usize)
            .is_some_and(|&slot| slot != 0xffff)
    }

    /// The clip a free or effect model runs: `preferred` when the model has it, else the
    /// reference's load bootstrap, id 0 `Stand` at variation 0, else the first record's id. Unlike
    /// [`Self::first_seq`], no bind-pose gate: an effect's emitters read the posed joints.
    pub fn preferred_clip(&self, preferred: Option<u16>) -> Option<&AnimClip> {
        preferred
            .and_then(|id| self.find(id))
            .or_else(|| self.find(0))
            .or_else(|| self.clips.first())
    }

    /// The file slot the loader-idle seed arms, [`Self::first_seq`]'s selection without its
    /// bind-pose gate: the reference arms it on every instance, so a consumer keyed on the playing
    /// sequence needs it, rig or not. `None` only for a model with no clip.
    pub fn idle_seq(&self) -> Option<usize> {
        self.idle_clip().map(|c| c.seq_index)
    }

    /// Whether any clip the loader-idle arm can play moves a bone off its rest: every variation of
    /// [`Self::idle_clip`]'s id, as the arm rolls one by frequency (`0x826e60` at `0x832cdf`) and
    /// rolls again at each loop's end (`0x8320f6`). Unlike [`Self::first_seq`], which asks it of
    /// Stand's head alone, this also follows the seed to the first sequence of a model with no
    /// Stand.
    pub fn idle_moves_bones(&self, skeleton: &super::ModelSkeleton) -> bool {
        self.idle_variations().any(|c| {
            self.pose
                .node(c.node)
                .and_then(|n| self.pose.clips.get(n.clip as usize))
                .is_some_and(|clip| clip.moves_bones(skeleton))
        })
    }

    /// The variations of [`Self::idle_clip`]'s id, in file order: the clips the idle arm rolls
    /// among ([`Self::pick_variation`]).
    pub fn idle_variations(&self) -> impl Iterator<Item = &AnimClip> {
        let id = self.idle_clip().map(|c| c.anim_id);
        self.clips.iter().filter(move |c| Some(c.anim_id) == id)
    }

    /// The loader-idle seed's clip, which a spawn site arms to start the instance's sequence clock.
    pub fn idle_clip(&self) -> Option<&AnimClip> {
        let idle_id = self
            .playable_animation_lookup
            .first()
            .map_or(0, |p| p.resolved_id);
        self.clips
            .iter()
            .find(|c| c.anim_id == idle_id)
            .or_else(|| self.clips.first())
    }

    /// Pick a variation of `anim_id` for a `rand()` roll, the reference's weighted walk (variation
    /// −1). Exhaustion keeps the head: only the win path overwrites the slot set. Variations are
    /// the sequences sharing `anim_id` in file order, as retail files lay out the `variationNext`
    /// chain.
    pub fn pick_variation(&self, anim_id: u16, roll: u16) -> Option<&AnimClip> {
        let mut roll = i32::from(roll);
        let mut head = None;
        for c in self.clips.iter().filter(|c| c.anim_id == anim_id) {
            head.get_or_insert(c);
            if roll < i32::from(c.frequency) {
                return Some(c);
            }
            roll -= i32::from(c.frequency);
        }
        head
    }

    /// Resolve a requested id before a sequence lookup: inside a baked playable lookup, the
    /// model's own substitute; otherwise, and always on a 3.3.5a model, which carries no such
    /// table, the reference's `AnimationData.dbc` fallback walk (`0x826350`).
    pub fn resolve(&self, requested: u16, catalog: &AnimDataCatalog) -> ResolvedAnim {
        if let Some(row) = self.playable_animation_lookup.get(requested as usize) {
            return ResolvedAnim {
                id: row.resolved_id,
                dir_flags: row.dir_flags,
            };
        }
        self.resolve_fallback(requested, catalog)
    }

    /// `0x826350`: follow the `Fallback` column until the model has a clip for the id, guarded
    /// against cycles over the table's 506 ids (`0x1fa`). A missing row, a self-fallback, a
    /// revisit or an id past the table exhausts to Stand if authored, else Closed (147), else the
    /// first sequence's id, played forward. Each row passed adds its Flags to the direction mode.
    fn resolve_fallback(&self, requested: u16, catalog: &AnimDataCatalog) -> ResolvedAnim {
        const CLOSED: u16 = 147;
        self.walk_fallback(requested, catalog).unwrap_or_else(|| {
            let id = [0, CLOSED]
                .into_iter()
                .find(|&id| self.find(id).is_some())
                .or_else(|| self.clips.first().map(|c| c.anim_id))
                .unwrap_or(0);
            ResolvedAnim { id, dir_flags: 0 }
        })
    }

    /// The fallback walk itself, `None` where it exhausts (`0x825f40`'s `-1`).
    fn walk_fallback(&self, requested: u16, catalog: &AnimDataCatalog) -> Option<ResolvedAnim> {
        // The model authoring the id itself, the common case, needs no walk and no visited set.
        if self.find(requested).is_some() {
            return Some(ResolvedAnim {
                id: requested,
                dir_flags: 0,
            });
        }
        let mut visited = [false; ANIM_COUNT];
        let mut id = requested;
        let mut walk = DirectionWalk::default();
        while self.find(id).is_none() {
            let seen = visited.get_mut(id as usize).filter(|seen| !**seen)?;
            match catalog.fallback_step(id) {
                Some((next, flags)) if next != id => {
                    *seen = true;
                    walk.pass(flags);
                    id = next;
                }
                _ => return None,
            }
        }
        Some(ResolvedAnim {
            id,
            dir_flags: walk.mode(),
        })
    }

    /// `0x7176f0`: the id a unit on anim tier `tier` asks for in place of `requested`. Each id
    /// down the request's fallback chain is looked up on the tier (`0x717540`) until one resolves
    /// on this model, then the tier's own Stand (`0x717600`), then the tier falls back (`0xa349b4`:
    /// hover to fly, the rest to the ground). The ground tier asks for the request itself.
    pub fn resolve_tier(&self, requested: u16, tier: u8, catalog: &AnimDataCatalog) -> u16 {
        let mut tier = tier;
        // Every chain ends on the ground tier in two steps; the bound only guards a cycle.
        for _ in 0..3 {
            if tier == 0 {
                return requested;
            }
            let mut visited = [false; ANIM_COUNT];
            let mut id = requested;
            loop {
                let on_tier = tier_row(id, tier, catalog);
                if let Some(found) = on_tier.filter(|&f| self.walk_fallback(f, catalog).is_some()) {
                    return found;
                }
                let Some(seen) = visited.get_mut(id as usize).filter(|seen| !**seen) else {
                    break;
                };
                match catalog.fallback(id) {
                    Some(next) if next != id => {
                        *seen = true;
                        id = next;
                    }
                    _ => break,
                }
            }
            if let Some(stand) = catalog
                .find_by_behavior_and_tier(0, tier)
                .filter(|&s| self.find(s).is_some())
            {
                return stand;
            }
            tier = match tier {
                2 => 3,
                _ => 0,
            };
        }
        requested
    }
}

/// The ids `AnimationData.dbc` carries, the fallback walks' visited-set bound (`0x1fa`).
const ANIM_COUNT: usize = 506;

/// `0x717540` off the ground tier: an id whose own row is already tiered stands for itself,
/// otherwise the row standing in for that id's behavior on `tier`.
fn tier_row(id: u16, tier: u8, catalog: &AnimDataCatalog) -> Option<u16> {
    if usize::from(id) >= ANIM_COUNT {
        return None;
    }
    if catalog.tier(id).is_some_and(|t| t != 0) {
        return Some(id);
    }
    catalog.find_by_behavior_and_tier(id, tier)
}

/// The fallback walk's direction (`0x826429`-`0x826441`): `0x10` flips it, `0x20` stops it, and
/// each adds the direction it met to the reversal count.
#[derive(Clone, Copy)]
struct DirectionWalk {
    direction: i32,
    reversals: i32,
}

impl Default for DirectionWalk {
    fn default() -> Self {
        Self {
            direction: 1,
            reversals: 0,
        }
    }
}

impl DirectionWalk {
    /// One passed row's Flags, `0x10` first, then `0x20`.
    fn pass(&mut self, flags: u32) {
        if flags & 0x10 != 0 {
            self.reversals += self.direction;
            self.direction = -self.direction;
        }
        if flags & 0x20 != 0 {
            self.reversals += self.direction;
            self.direction = 0;
        }
    }

    /// The mode (`0x826453`): forward 0, backward 1, stopped `2 + (reversals > 0)`.
    fn mode(self) -> u16 {
        match self.direction {
            d if d > 0 => 0,
            d if d < 0 => 1,
            _ => 2 + u16::from(self.reversals > 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── ModelAnimations::resolve ──────────────────────────────────────────────

    use bevy::animation::graph::AnimationNodeIndex;

    fn test_clip(anim_id: u16) -> AnimClip {
        AnimClip {
            anim_id,
            seq_index: 0,
            node: AnimationNodeIndex::new(0),
            looping: true,
            duration: 1.0,
            move_speed: 0.0,
            blend_time: 0.0,
            bounds_center: Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: Vec3::ZERO,
            bounds_max: Vec3::ZERO,
            events: Vec::new().into(),
            arm_nodes: None,
            upper_node: None,
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
        }
    }

    fn test_anims(has_clips: &[u16], table: Vec<PlayableAnim>) -> ModelAnimations {
        ModelAnimations {
            graph: Handle::default(),
            clips: has_clips.iter().map(|&id| test_clip(id)).collect(),
            playable_animation_lookup: table,
            animation_lookup: Vec::new(),
            hand_close: [None, None],
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        }
    }

    /// The idle moves a bone when any of its variations does, not only its head: 12340 rolls the
    /// variation it plays by frequency at the arm and at each loop's end (`0x832cdf`, `0x8320f6`),
    /// so `axe_2h_blacktemple_d_01`, whose Stand rests and whose second Stand moves, is posed half
    /// the time. Only the idle id's variations count, not another id's clip.
    #[test]
    fn the_idle_moves_bones_when_any_variation_of_it_does() {
        use crate::{PoseBone, PoseClip, PoseTrack};
        let skeleton = crate::ModelSkeleton {
            joints: vec![crate::ModelJoint {
                parent: -1,
                local_translation: Vec3::ZERO,
                billboard: None,
                parent_arm: None,
            }],
            ..Default::default()
        };
        let held = |key: Vec3| {
            let mut c = PoseClip::default();
            c.push(PoseBone {
                bone: 0,
                translation: PoseTrack::new(&[(0.0, key)]),
                rotation: PoseTrack::default(),
                scale: PoseTrack::default(),
            });
            c
        };
        // Clips in file order: Stand at rest, then `ids[1]` moving, each on its own node and clip.
        let model = |ids: [u16; 2]| {
            let mut a = test_anims(&ids, Vec::new());
            let mut pose = crate::PoseSource::default();
            for (i, c) in a.clips.iter_mut().enumerate() {
                c.node = AnimationNodeIndex::new(1 + i);
                c.seq_index = i;
                pose.set_node(c.node, i as u32, 0);
                pose.set_node_seq(c.node, i);
            }
            pose.clips.push(held(Vec3::ZERO));
            pose.clips.push(held(Vec3::new(0.0, 0.0375, 0.0)));
            a.pose = std::sync::Arc::new(pose);
            a
        };
        let variations = model([0, 0]);
        assert_eq!(variations.idle_variations().count(), 2);
        assert!(
            variations.idle_moves_bones(&skeleton),
            "a Stand that rests with a second Stand that moves animates"
        );
        let other_id = model([0, 1]);
        assert_eq!(other_id.idle_variations().count(), 1);
        assert!(
            !other_id.idle_moves_bones(&skeleton),
            "a moving clip of another id is not played as the idle"
        );
    }

    fn playable(resolved_id: u16, dir_flags: u16) -> PlayableAnim {
        PlayableAnim {
            resolved_id,
            dir_flags,
        }
    }

    fn empty_catalog() -> AnimDataCatalog {
        AnimDataCatalog::from_rows([])
    }

    /// A chicken without Attack2H bakes `[18] = 16`.
    #[test]
    fn path1_reads_the_baked_table_entry() {
        let mut table = vec![playable(0, 0); 19];
        table[18] = playable(16, 0);
        let anims = test_anims(&[0, 16], table);
        let resolved = anims.resolve(18, &empty_catalog());
        assert_eq!(
            resolved,
            ResolvedAnim {
                id: 16,
                dir_flags: 0
            }
        );
    }

    /// HumanMale's `playableAnimationLookup[6]` is `0x00030001`: id 1, direction code 3.
    #[test]
    fn path1_carries_dir_flags_through_unapplied() {
        let mut table = vec![playable(0, 0); 7];
        table[6] = playable(1, 3);
        let anims = test_anims(&[0, 1], table);
        let resolved = anims.resolve(6, &empty_catalog());
        assert_eq!(
            resolved,
            ResolvedAnim {
                id: 1,
                dir_flags: 3
            }
        );
    }

    #[test]
    fn path2_walks_the_dbc_fallback_past_the_table() {
        let cat = AnimDataCatalog::from_rows([
            (
                5,
                benilla_formats::AnimEntry {
                    weapon_flags: 0,
                    fallback: 4,
                    flags: 0,
                    behavior: 0,
                    tier: 0,
                },
            ),
            (
                4,
                benilla_formats::AnimEntry {
                    weapon_flags: 0,
                    fallback: 3,
                    flags: 0,
                    behavior: 0,
                    tier: 0,
                },
            ),
        ]);
        let anims = test_anims(&[0, 3], vec![playable(0, 0); 3]); // table covers only ids 0..2
        let resolved = anims.resolve(5, &cat);
        assert_eq!(
            resolved,
            ResolvedAnim {
                id: 3,
                dir_flags: 0
            }
        );
    }

    #[test]
    fn path2_cycle_guard_terminates_at_stand() {
        let cat = AnimDataCatalog::from_rows([
            (
                5,
                benilla_formats::AnimEntry {
                    weapon_flags: 0,
                    fallback: 6,
                    flags: 0,
                    behavior: 0,
                    tier: 0,
                },
            ),
            (
                6,
                benilla_formats::AnimEntry {
                    weapon_flags: 0,
                    fallback: 5,
                    flags: 0,
                    behavior: 0,
                    tier: 0,
                },
            ),
        ]);
        let anims = test_anims(&[], vec![playable(0, 0); 3]); // model has neither 5 nor 6
        let resolved = anims.resolve(5, &cat);
        assert_eq!(
            resolved,
            ResolvedAnim {
                id: 0,
                dir_flags: 0
            }
        );
    }

    /// An id with no `AnimationData.dbc` row exhausts at once.
    #[test]
    fn path2_self_or_null_fallback_exhausts_to_stand() {
        let anims = test_anims(&[], vec![playable(0, 0); 3]);
        let resolved = anims.resolve(99, &empty_catalog()); // id 99 has no row at all
        assert_eq!(
            resolved,
            ResolvedAnim {
                id: 0,
                dir_flags: 0
            }
        );
    }

    /// An id past the 506 rows cannot be marked visited, so it exhausts at once, even with a row.
    #[test]
    fn path2_out_of_dbc_range_id_exhausts_to_stand() {
        let cat = AnimDataCatalog::from_rows([(
            600,
            benilla_formats::AnimEntry {
                weapon_flags: 0,
                fallback: 3,
                flags: 0,
                behavior: 0,
                tier: 0,
            },
        )]);
        let anims = test_anims(&[0, 3], vec![playable(0, 0); 3]);
        assert_eq!(anims.resolve(600, &cat).id, 0);
    }

    /// A 3.3.5a model has no playable lookup and walks the fallback: a character body authors
    /// Death (1) but not Dead (6), and a corpse arms Dead.
    #[test]
    fn no_table_walks_the_dbc_fallback() {
        let cat = AnimDataCatalog::from_rows([(
            6,
            benilla_formats::AnimEntry {
                weapon_flags: 0,
                fallback: 1,
                flags: 0,
                behavior: 0,
                tier: 0,
            },
        )]);
        let anims = test_anims(&[0, 1], Vec::new());
        assert_eq!(
            anims.resolve(6, &cat),
            ResolvedAnim {
                id: 1,
                dir_flags: 0
            }
        );
        assert_eq!(anims.resolve(1, &cat).id, 1, "an authored id is itself");
    }

    /// Exhaustion takes Stand if authored, else Closed (147), else the first sequence
    /// (`0x826350`'s default).
    #[test]
    fn exhaustion_takes_stand_then_closed_then_the_first_sequence() {
        let cat = empty_catalog();
        let pick = |clips: &[u16]| test_anims(clips, Vec::new()).resolve(42, &cat).id;
        assert_eq!(pick(&[158, 147, 0]), 0);
        assert_eq!(pick(&[158, 147]), 147);
        assert_eq!(pick(&[158, 159]), 158);
    }

    // ── The fallback walk's direction mode ─────────────────────────────────────────────────────

    fn row(fallback: u16, flags: u32) -> benilla_formats::AnimEntry {
        benilla_formats::AnimEntry {
            weapon_flags: 0,
            fallback,
            flags,
            behavior: 0,
            tier: 0,
        }
    }

    /// Walkbackwards (13, flagged `0x10`) on a model with only Walk (4) plays Walk reversed.
    #[test]
    fn walkbackwards_to_walk_is_mode_1() {
        let cat = AnimDataCatalog::from_rows([(13, row(4, 0x10))]);
        let anims = test_anims(&[0, 4], Vec::new());
        assert_eq!(
            anims.resolve(13, &cat),
            ResolvedAnim {
                id: 4,
                dir_flags: 1
            }
        );
    }

    /// SitGround (97, flagged `0x20`) on a model with only SitGroundDown (96) holds its end.
    #[test]
    fn sitground_to_sitgrounddown_is_mode_3() {
        let cat = AnimDataCatalog::from_rows([(97, row(96, 0x20))]);
        let anims = test_anims(&[0, 96], Vec::new());
        assert_eq!(
            anims.resolve(97, &cat),
            ResolvedAnim {
                id: 96,
                dir_flags: 3
            }
        );
    }

    /// A reverse then a hold cancels the reversal count: held on the first frame.
    #[test]
    fn a_reverse_then_a_hold_is_mode_2() {
        let cat = AnimDataCatalog::from_rows([(10, row(11, 0x10)), (11, row(12, 0x20))]);
        let anims = test_anims(&[0, 12], Vec::new());
        assert_eq!(anims.resolve(10, &cat).dir_flags, 2);
        // Both bits on one row: the flip, then the stop on the flipped direction.
        let cat = AnimDataCatalog::from_rows([(10, row(12, 0x30))]);
        assert_eq!(anims.resolve(10, &cat).dir_flags, 2);
        // Two reversals walk forward again.
        let cat = AnimDataCatalog::from_rows([(10, row(11, 0x10)), (11, row(12, 0x10))]);
        assert_eq!(anims.resolve(10, &cat).dir_flags, 0);
    }

    /// An authored id, and an exhausted walk, play forward whatever the rows passed say.
    #[test]
    fn an_authored_or_exhausted_id_is_mode_0() {
        let cat = AnimDataCatalog::from_rows([(13, row(14, 0x10)), (14, row(14, 0x20))]);
        let anims = test_anims(&[0, 13], Vec::new());
        assert_eq!(anims.resolve(13, &cat).dir_flags, 0);
        let anims = test_anims(&[0], Vec::new());
        assert_eq!(
            anims.resolve(13, &cat),
            ResolvedAnim {
                id: 0,
                dir_flags: 0
            }
        );
    }

    // ── The anim tier (`0x7176f0`) ──────────────────────────────────────────────────────────────

    fn tiered(fallback: u16, behavior: u16, tier: u8) -> benilla_formats::AnimEntry {
        benilla_formats::AnimEntry {
            weapon_flags: 0,
            fallback,
            flags: 0,
            behavior,
            tier,
        }
    }

    /// Stand 0, Walk 4 and their fly-tier rows FlyStand 229 and FlyWalk 233, shaped as shipped.
    fn tier_catalog() -> AnimDataCatalog {
        AnimDataCatalog::from_rows([
            (0, tiered(147, 0, 0)),
            (4, tiered(0, 4, 0)),
            (229, tiered(376, 0, 3)),
            (233, tiered(229, 4, 3)),
        ])
    }

    /// A fly-tier unit asks for the tier's row; one that resolves through the tier's own
    /// fallback counts, so FlyWalk is asked for and plays FlyStand's clip.
    #[test]
    fn a_fly_tier_unit_asks_for_the_tier_row() {
        let cat = tier_catalog();
        let drake = test_anims(&[0, 4, 229], Vec::new());
        assert_eq!(drake.resolve_tier(0, 3, &cat), 229);
        assert_eq!(drake.resolve_tier(4, 3, &cat), 233);
        assert_eq!(drake.resolve(233, &cat).id, 229);
        assert_eq!(
            drake.resolve_tier(229, 3, &cat),
            229,
            "a tiered id stands for itself"
        );
        // Hover falls back to fly (`0xa349b4`), and the ground tier asks for the request.
        assert_eq!(drake.resolve_tier(0, 2, &cat), 229);
        assert_eq!(drake.resolve_tier(4, 0, &cat), 4);
    }

    /// A model with no tier rows falls to the ground tier: the request itself.
    #[test]
    fn a_model_without_tier_rows_plays_the_ground_request() {
        let cat = tier_catalog();
        let wolf = test_anims(&[0, 4], Vec::new());
        assert_eq!(wolf.resolve_tier(4, 3, &cat), 4);
        assert_eq!(wolf.resolve_tier(0, 3, &cat), 0);
    }

    /// The arm (`0x826b00`): mode 1 negates the rate and starts at the end, 2 holds frame 0, 3
    /// holds the end.
    #[test]
    fn the_mode_sets_the_rate_and_the_start() {
        let r = |dir_flags| ResolvedAnim { id: 4, dir_flags };
        assert_eq!(r(0).rate(1.5), 1.5);
        assert_eq!(r(1).rate(1.5), -1.5);
        assert_eq!(r(2).rate(1.5), 0.0);
        assert_eq!(r(3).rate(1.5), 0.0);
        assert!(!r(0).starts_at_end() && !r(2).starts_at_end());
        assert!(r(1).starts_at_end() && r(3).starts_at_end());
        let mut active = bevy::animation::ActiveAnimation::default();
        r(1).apply(&mut active, 2.0, 1.25);
        assert_eq!((active.speed(), active.seek_time()), (-2.0, 1.25));
        let mut active = bevy::animation::ActiveAnimation::default();
        r(3).apply(&mut active, 2.0, 1.25);
        assert_eq!(active.speed(), 0.0);
        assert!(active.seek_time() < 1.25 && active.seek_time() > 1.2);
        let mut active = bevy::animation::ActiveAnimation::default();
        r(2).apply(&mut active, 2.0, 1.25);
        assert_eq!((active.speed(), active.seek_time()), (0.0, 0.0));
    }

    // ── preferred_clip: the model-load bootstrap ─────────────────────

    /// `LightningShield_State`'s shape: slot 0 is its Decay (159).
    #[test]
    fn preferred_clip_arms_stand_over_the_file_order_first_slot() {
        let anims = test_anims(&[159, 0, 158], Vec::new());
        assert_eq!(anims.preferred_clip(None).map(|c| c.anim_id), Some(0));
    }

    /// The guarded fallback, as on Cripple's effect: no Stand, slot 0 Hold (158).
    #[test]
    fn preferred_clip_falls_back_to_the_first_record_without_a_stand() {
        let anims = test_anims(&[158, 159], Vec::new());
        assert_eq!(anims.preferred_clip(None).map(|c| c.anim_id), Some(158));
    }

    #[test]
    fn preferred_clip_honours_a_named_id_then_falls_to_stand() {
        let anims = test_anims(&[159, 0, 158], Vec::new());
        assert_eq!(
            anims.preferred_clip(Some(158)).map(|c| c.anim_id),
            Some(158)
        );
        assert_eq!(anims.preferred_clip(Some(42)).map(|c| c.anim_id), Some(0));
    }

    // ── idle_seq: the loader-idle file slot, apart from the rig gate ─────────────────────────

    /// `test_anims` with each clip's `seq_index` set to its file slot.
    fn slotted(ids: &[u16], table: Vec<PlayableAnim>) -> ModelAnimations {
        let mut a = test_anims(ids, table);
        for (i, c) in a.clips.iter_mut().enumerate() {
            c.seq_index = i;
        }
        a
    }

    /// The Spawn/Stand/Despawn GameObject shape (`DuelingFlag`, `ArenaFlag`, battlefield banners).
    #[test]
    fn idle_seq_is_the_stand_slot_not_file_slot_zero() {
        let anims = slotted(&[145, 0, 157], Vec::new());
        assert_eq!(anims.idle_seq(), Some(1));
    }

    #[test]
    fn idle_seq_answers_even_when_the_content_gate_skipped_the_arm() {
        let anims = slotted(&[145, 0, 157], Vec::new());
        assert_eq!(anims.first_seq, None, "the render gate declined to arm");
        assert_eq!(
            anims.idle_seq(),
            Some(1),
            "the sequence identity is still known"
        );
    }

    /// `Cripple_State_Base` remaps requested id 0 to 158 (Hold).
    #[test]
    fn idle_seq_resolves_id_zero_through_the_playable_lookup() {
        let anims = slotted(&[159, 158], vec![playable(158, 0)]);
        assert_eq!(anims.idle_seq(), Some(1));
    }

    #[test]
    fn idle_seq_falls_back_to_the_first_record_then_to_none() {
        assert_eq!(slotted(&[158, 159], Vec::new()).idle_seq(), Some(0));
        assert_eq!(slotted(&[], Vec::new()).idle_seq(), None);
    }

    /// A roll past every weight gives the head variation, not the last.
    #[test]
    fn pick_variation_walks_the_weighted_chain() {
        let mut anims = test_anims(&[16, 16, 5], Vec::new());
        anims.clips[0].frequency = 0x6000; // Attack1H variation 0, the common arc
        anims.clips[1].frequency = 0x1fff; // variation 1, the off-side swing
        let pick = |anims: &ModelAnimations, id, roll| {
            let c = anims.pick_variation(id, roll).unwrap();
            anims.clips.iter().position(|x| std::ptr::eq(x, c)).unwrap()
        };
        assert_eq!(pick(&anims, 16, 0x0000), 0);
        assert_eq!(pick(&anims, 16, 0x5fff), 0); // last roll inside variation 0's weight
        assert_eq!(pick(&anims, 16, 0x6000), 1); // first roll past it
        assert_eq!(pick(&anims, 16, 0x7ffe), 1);
        // A roll past the weights keeps the head (the reference's exhaust path).
        assert_eq!(pick(&anims, 16, 0x7fff), 0);
        assert_eq!(pick(&anims, 5, 0x7fff), 2); // lone variation wins by exhaustion→head (weight 0)
        assert!(anims.pick_variation(99, 0).is_none());
    }
}
