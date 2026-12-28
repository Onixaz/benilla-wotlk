//! The model event-keyframe scanner: [`fire_unit_keys`] fires the M2 `$xxx` keys each playing
//! clip crossed this frame as [`AnimSoundEvent`]s.

use benilla_assets::{AnimClip, ModelAnimations};
use benilla_world::scene_list::SceneBounds;
use benilla_world::wmo_portal::UnitWmoRoom;
use bevy::animation::graph::AnimationNodeIndex;
use bevy::animation::ActiveAnimation;
use bevy::prelude::*;

use super::{resolved_id, AnimDriver};

/// A model event keyframe (an M2 `$xxx` tag) crossed during playback this frame.
#[derive(Message, Clone, Copy)]
pub(crate) struct AnimSoundEvent {
    pub(crate) entity: Entity,
    /// The forward-stored 4CC tag (`*b"$FL0"`, `*b"$SND"`, …).
    pub(crate) ident: [u8; 4],
    /// The tag payload (a SoundEntries id for `$SND`/`$DSL`/`$DSO`; 0 otherwise).
    pub(crate) data: u32,
    /// The `AnimationData.dbc` id of the clip that fired the key: the reference's armed-id answer
    /// when a handler runs, which the `$BWR` bow/rifle fork reads (bow {46,105,109}, rifle
    /// {49,106,110}).
    pub(crate) anim_id: u16,
    /// Where the key fired, `placementMatrix · (boneMatrix[bone] · position)`, snapshotted at the
    /// fire as the event kernel does for every dispatcher. Not the object's origin: 149 of 244
    /// shipped `$DSL` keys sit off it, up to 67.6 yd. `None` uses the object's own transform.
    pub(crate) pos: Option<Vec3>,
    /// The attached kit effect whose callback fired the key at `entity`; `None` for a model's own.
    pub(crate) effect: Option<EffectSound>,
}

/// What an attached kit effect's event callback gives its `$SND` (`0x6f7b00`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct EffectSound {
    /// The effect's model root, which holds its one sound handle (`0x6f7c05`).
    pub(crate) root: Entity,
    /// The sound follows the target unit (`0x6f7c13` clear).
    pub(crate) follows: bool,
}

/// The frame a fired key's world point resolves in: a rigged model composes the key's bone-local
/// offset through that bone's live joint; a rig-less one has only identity bones, so
/// `placement · point` is the kernel's value exactly.
pub(crate) struct EventFrame<'a> {
    /// The model's world frame, the reference's placement matrix.
    pub(crate) world: &'a GlobalTransform,
    /// The composed pose and its joints root, for a model that has a rig.
    pub(crate) rig: Option<(&'a benilla_world::rig_anim::RigPose, &'a GlobalTransform)>,
}

impl EventFrame<'_> {
    /// The world point for one baked key.
    fn point(&self, e: &benilla_assets::ClipEvent) -> Vec3 {
        self.rig
            .and_then(|(pose, root)| pose.posed_point(root, e.bone, e.offset))
            .unwrap_or_else(|| self.world.transform_point(e.point))
    }
}

/// The footstep sound channel: `$FSD` alone, which the dispatcher routes to the sound handler; the
/// per-foot side tags go to the visual handler and never sound.
pub(crate) fn is_footstep_sound(ident: &[u8; 4]) -> bool {
    ident == b"$FSD"
}

/// The footfall handler's radius, 2500 yd² (50 yd), measured from the active camera's eye. It gates
/// all the handler spawns, the local player's feet included: the
/// `GUID == local player` compare only picks the decal's ring pool.
const FOOTFALL_RADIUS_SQ: f32 = 2500.0;

/// Whether a footfall is out of the handler's range. The reference sums in x87 extended and rounds
/// once to f32; f64 holds every difference, square and sum exactly, so this matches bit for bit
/// where `Vec3::distance_squared` can round across the 50 yd edge. The compare is strict and keeps
/// a NaN (`test ah,0x41; je`), as `>` does.
pub(crate) fn footfall_culls(a: Vec3, b: Vec3) -> bool {
    footfall_dist2(a, b) > FOOTFALL_RADIUS_SQ
}

/// The spray's and the splash's own radius, 625 yd² (25 yd), by the same compare (`0x723ba3`).
pub(crate) fn footfall_spray_culls(a: Vec3, b: Vec3) -> bool {
    footfall_dist2(a, b) > 625.0
}

/// The gate's `dist²`, rounded to f32 once.
fn footfall_dist2(a: Vec3, b: Vec3) -> f32 {
    let d = |p: f32, q: f32| p as f64 - q as f64;
    let (dx, dy, dz) = (d(a.x, b.x), d(a.y, b.y), d(a.z, b.z));
    (dx * dx + dy * dy + dz * dz) as f32
}

/// The visual footfall channel: the foot side a per-foot tag names (`$FL0` gives `L`), over the ten
/// families the dispatcher tables.
pub(crate) fn footfall_side(ident: &[u8; 4]) -> Option<u8> {
    matches!(
        &ident[..3],
        b"$FL" | b"$FR" | b"$RL" | b"$RR" | b"$SL" | b"$SR" | b"$BL" | b"$BR" | b"$WL" | b"$WR"
    )
    .then_some(ident[2])
}

/// How far (s) into its clip a track first seen may stand and still have its head to come.
const FRESH_CLIP_HEAD: f32 = 0.25;

/// The opening of a window at a clip's head: below every key, `t = 0` included.
const HEAD: f32 = -1.0;

/// How near (s) two times are one, under the reference's whole milliseconds.
const SAME_MS: f32 = 0.0005;

/// One scanned track's memory. Its times are played ones, a reversed clip's from its end.
#[derive(Clone, Copy)]
pub(crate) struct TrackSeek {
    node: AnimationNodeIndex,
    /// Where the next window opens.
    open: f32,
    /// The clip's play time and passes at the last scan.
    elapsed: f32,
    passes: u32,
    /// The clip's last pass ended in the last window, whose callback armed what plays next.
    spent: bool,
}

/// The frame a key scan runs in: its delta, and whether the model is back in the animate list.
#[derive(Clone, Copy)]
pub(crate) struct ScanStep {
    pub(crate) delta: f32,
    pub(crate) relisted: bool,
}

/// A scanner's per-entity track memory, the `Local` each [`scan_clip`] caller owns.
pub(crate) type TrackMemory = bevy::ecs::entity::EntityHashMap<TrackSeek>;

/// One unit's key scan inputs: its clips and player, its driver and park, its template's key, its
/// placement and pose, and its model box and room for the scene's culls.
pub(crate) type ScannedUnit = (
    Entity,
    &'static ModelAnimations,
    &'static AnimationPlayer,
    &'static AnimDriver,
    Has<benilla_world::rig_anim::AnimParked>,
    &'static GlobalTransform,
    Option<&'static benilla_world::rig_anim::RigPose>,
    (Option<&'static SceneBounds>, Option<&'static UnitWmoRoom>),
);

/// A unit's two track memories: the base's, and the masked overlay's, whose swing or emote plays
/// beside the base on its own node.
#[derive(Default)]
pub(crate) struct UnitTracks {
    base: TrackMemory,
    overlay: TrackMemory,
}

impl UnitTracks {
    /// Drops a unit's memories, so a waking track re-arms rather than scanning the whole gap.
    pub(crate) fn forget(&mut self, entity: Entity) {
        self.base.remove(&entity);
        self.overlay.remove(&entity);
    }
}

/// Where a scan's fired keys go: the event stream, or a list its caller puts in order first.
pub(crate) trait KeyOut {
    fn fire(&mut self, key: AnimSoundEvent);
}

impl KeyOut for MessageWriter<'_, AnimSoundEvent> {
    fn fire(&mut self, key: AnimSoundEvent) {
        self.write(key);
    }
}

impl KeyOut for Vec<AnimSoundEvent> {
    fn fire(&mut self, key: AnimSoundEvent) {
        self.push(key);
    }
}

/// Fires the event keys one unit's base and overlay clips crossed this frame ([`scan_clip`]).
pub(crate) fn fire_unit_keys(
    (entity, anims, player, drv, world, pose): (
        Entity,
        &ModelAnimations,
        &AnimationPlayer,
        &AnimDriver,
        &GlobalTransform,
        Option<&benilla_world::rig_anim::RigPose>,
    ),
    placed: &benilla_world::rig_anim::KeyPlace,
    catalog: Option<&benilla_formats::AnimDataCatalog>,
    tracks: &mut UnitTracks,
    step: ScanStep,
    out: &mut impl KeyOut,
) {
    // The keys resolve in the matrices of the last animate (`0x830dc0` returns at `0x830dd2`), not
    // in the place this frame's pre-animate set.
    let world = placed.of(entity).unwrap_or(*world);
    let root = pose.and_then(|p| placed.frame(p));
    let frame = EventFrame {
        world: &world,
        rig: pose.zip(root.as_ref()),
    };
    // Base track: the resolved id's playing variation, each variation its own node and event
    // track; in a same-id cross-fade the newest play (the smallest seek) is scanned.
    if let Some(id) = drv.resolved_anim(anims, catalog) {
        let playing = anims
            .clips
            .iter()
            .filter(|c| c.anim_id == id)
            .filter_map(|c| player.animation(c.node).map(|a| (c, a)))
            .min_by(|a, b| a.1.seek_time().total_cmp(&b.1.seek_time()));
        if let Some((clip, active)) = playing {
            let spent = drv
                .loop_window
                .is_some_and(|(n, passes)| n == clip.node && active.completions() >= passes);
            let track = (entity, clip.node, clip, active);
            scan_clip(&mut tracks.base, track, step, spent, &frame, out);
        }
    }
    // Masked overlay track: its node matched back to the variation whose `upper_node` it is.
    if let Some(ov) = drv.overlay {
        let id = resolved_id(anims, ov.id, catalog);
        let clip = anims
            .clips
            .iter()
            .filter(|c| c.anim_id == id)
            .find(|c| c.upper_node == Some(ov.node));
        if let Some(clip) = clip {
            if let Some(active) = player.animation(ov.node) {
                let track = (entity, ov.node, clip, active);
                scan_clip(&mut tracks.overlay, track, step, false, &frame, out);
            }
        }
    }
}

/// Whether `active` was armed since the track's last scan, its node the same or not: an arm stamps
/// the sequence's start anew (`0x826bf4`), however its seek compares.
fn armed_since(was: Option<&TrackSeek>, active: &ActiveAnimation, delta: f32) -> bool {
    let elapsed = active.elapsed();
    let still = active.is_finished() || active.is_paused();
    let seen = was.is_some_and(|t| still && t.elapsed == elapsed);
    (elapsed > 0.0 && elapsed <= delta && !seen) || was.is_some_and(|t| elapsed < t.elapsed)
}

/// Fire the keys one playing clip crossed this frame; `spent` tells that its passes are over.
pub(crate) fn scan_clip(
    last: &mut TrackMemory,
    (entity, node, clip, active): (Entity, AnimationNodeIndex, &AnimClip, &ActiveAnimation),
    ScanStep { delta, relisted }: ScanStep,
    spent: bool,
    frame: &EventFrame<'_>,
    out: &mut impl KeyOut,
) {
    let keys = ClipKeys {
        clip,
        entity,
        reversed: active.speed() < 0.0, // `0x826b00` mode 1
        frame,
    };
    let length = clip.duration;
    if length <= 0.0 {
        return; // `0x832343`
    }
    let seek = active.seek_time();
    let cur = if keys.reversed { length - seek } else { seek };
    let still = active.is_finished() || active.is_paused();
    let was = last.get(&entity).copied();
    let same = was.filter(|t| t.node == node);
    let armed = armed_since(same.as_ref(), active, delta);
    let spent = spent || active.is_finished();
    let mut track = TrackSeek {
        node,
        open: cur,
        elapsed: active.elapsed(),
        passes: active.completions(),
        spent: false,
    };
    let window = if relisted {
        // The walk's window is the scene's last step whatever it last saw (`0x832288`-`0x83228d`).
        let step = if still {
            0.0
        } else {
            delta * active.speed().abs()
        };
        relisted_window(cur, step, (track.passes > 0).then_some(length))
    } else if armed && track.elapsed > 0.0 && track.elapsed <= delta {
        // An arm's own frame runs from its start (`0x826bde`, `0x83228d`), a moved clip's from its place.
        let played = track.elapsed * active.speed().abs();
        let mut from = cur - played;
        if from < -SAME_MS && clip.looping {
            from = from.rem_euclid(length);
        }
        if from < SAME_MS || length - from < SAME_MS && clip.looping {
            from = 0.0;
        }
        Some((
            if from > 0.0 { from } else { HEAD },
            from + played >= length,
        ))
    } else if armed || same.is_none() {
        if cur <= FRESH_CLIP_HEAD {
            track.open = HEAD;
        }
        None
    } else {
        same.map(|t| (t.open, track.passes > t.passes || cur < t.open))
    };
    if let Some((mut open, ended)) = window {
        // A clip a pass's end armed has its head behind that end, not in this window (`0x83241f`).
        if open == HEAD && !relisted && was.is_some_and(|t| t.spent) {
            keys.fire(HEAD, 0.0, out);
            open = 0.0;
        }
        if ended {
            keys.end_pass(open, out);
            track.spent = spent;
            if !spent {
                keys.wrap(cur, out);
            } else if !active.is_finished() {
                track.open = HEAD;
            }
        } else {
            keys.fire(open, cur, out);
        }
    }
    last.insert(entity, track);
}

/// The window of a model back in the animate list, its step up to `cur`, and whether a pass of
/// `lap`, a looped clip's length, ended in it; `None` where the clip did not move.
fn relisted_window(cur: f32, step: f32, lap: Option<f32>) -> Option<(f32, bool)> {
    let open = cur - step;
    (step != 0.0).then_some(match lap {
        Some(length) if open < 0.0 => (open + length, true),
        // A clip armed inside the step opens at its head.
        None if open <= 0.0 => (HEAD, false),
        _ => (open, false),
    })
}

/// A doodad's armed clip: when it was armed and how far it is in, wrapped and not.
pub(crate) struct DoodadArm<'a> {
    pub(crate) clip: &'a AnimClip,
    pub(crate) cur: f32,
    pub(crate) elapsed: f32,
}

/// Fire the keys a doodad's armed clip crossed this frame, on its own clock.
pub(crate) fn scan_doodad(
    last: &mut TrackMemory,
    entity: Entity,
    anims: &ModelAnimations,
    DoodadArm { clip, cur, elapsed }: DoodadArm<'_>,
    ScanStep { delta, relisted }: ScanStep,
    frame: &EventFrame<'_>,
    out: &mut impl KeyOut,
) {
    let keys_of = |clip| ClipKeys {
        clip,
        entity,
        reversed: false,
        frame,
    };
    if clip.duration <= 0.0 {
        return; // `0x832343`
    }
    let keys = keys_of(clip);
    let was = last.get(&entity).copied();
    let armed = was.is_none_or(|t| t.node != clip.node || elapsed < t.elapsed);
    let mut open = cur;
    if relisted {
        let lap = (elapsed >= clip.duration).then_some(clip.duration);
        match relisted_window(cur, delta, lap) {
            Some((from, true)) => {
                keys.end_pass(from, out);
                keys.wrap(cur, out);
            }
            Some((from, false)) => keys.fire(from, cur, out),
            None => {}
        }
    } else if let Some(was) = was.filter(|_| !armed) {
        if cur < was.open {
            keys.end_pass(was.open, out);
            keys.wrap(cur, out);
        } else {
            keys.fire(was.open, cur, out);
        }
    } else if elapsed <= delta {
        let old = was.and_then(|t| Some((t, anims.clips.iter().find(|c| c.node == t.node)?)));
        if let Some((t, old)) = old.filter(|(t, c)| t.open.max(0.0) + delta >= c.duration) {
            keys_of(old).end_pass(t.open, out);
            // An end that picks among variations arms at itself, the new head never past it (`0x832119`, `0x8310de`).
            let mut rolls = anims.clips.iter().filter(|c| c.anim_id == clip.anim_id);
            if rolls.nth(1).is_some() {
                keys.fire(0.0, cur, out);
            } else {
                keys.wrap(cur, out);
            }
        } else {
            keys.fire(HEAD, cur, out);
        }
    } else if cur <= FRESH_CLIP_HEAD {
        open = HEAD;
    }
    let track = TrackSeek {
        node: clip.node,
        open,
        elapsed,
        passes: 0,
        spent: false,
    };
    last.insert(entity, track);
}

/// One clip's keys and where they fire.
struct ClipKeys<'a> {
    clip: &'a AnimClip,
    entity: Entity,
    /// Played from its end, so a key's time counts back from there.
    reversed: bool,
    frame: &'a EventFrame<'a>,
}

impl ClipKeys<'_> {
    /// When the clip as played reaches a key.
    fn at(&self, e: &benilla_assets::ClipEvent) -> f32 {
        if self.reversed {
            self.clip.duration - e.time
        } else {
            e.time
        }
    }

    /// Fire the keys on `(open, close]`.
    fn fire(&self, open: f32, close: f32, out: &mut impl KeyOut) {
        let mut one = |e| {
            let at = self.at(e);
            if at > open && at <= close {
                fire_clip_event(self.clip, self.entity, e, self.frame, out);
            }
        };
        if self.reversed {
            self.clip.events.iter().rev().for_each(&mut one);
        } else {
            self.clip.events.iter().for_each(&mut one);
        }
    }

    /// The next pass of a clip that loops in place, a key on its length being the next one's head (`0x831258`-`0x83126a`).
    fn wrap(&self, cur: f32, out: &mut impl KeyOut) {
        let length = self.clip.duration;
        self.fire(length - SAME_MS, length + cur, out);
        self.fire(HEAD, cur, out);
    }

    /// The end of a pass in the window past `open` drops the keys queued before it, but one on the end (`0x82e7ce`-`0x82e7e8`).
    fn end_pass(&self, open: f32, out: &mut impl KeyOut) {
        let end = if self.clip.looping {
            self.clip.duration - 0.001 // `0x832384`
        } else {
            self.clip.duration // `0x83234f`
        };
        let queued = self.clip.events.iter().map(|e| self.at(e));
        let first = queued.filter(|&at| at > open).min_by(f32::total_cmp);
        if first.is_some_and(|at| (at - end).abs() < SAME_MS) {
            self.fire(end - SAME_MS, end + SAME_MS, out);
        }
    }
}

/// Fire one clip event key on `entity` at its frame's world point, tracing it under the `aev`
/// tag (`WOW_MOVE_TRACE`, `WOW_MOVE_TRACE_TAGS=aev`).
pub(crate) fn fire_clip_event(
    clip: &AnimClip,
    entity: Entity,
    e: &benilla_assets::ClipEvent,
    frame: &EventFrame<'_>,
    out: &mut impl KeyOut,
) {
    let pos = frame.point(e);
    if benilla_assets::trace::enabled_for("aev") {
        benilla_assets::trace::line(
            "aev",
            &format!(
                "{} unit={entity} anim={} key={:.3}s data={} clip={:.3}s{} \
                 bone={} at=[{:.2},{:.2},{:.2}] off={:.2}",
                String::from_utf8_lossy(&e.ident),
                clip.anim_id,
                e.time,
                e.data,
                clip.duration,
                if clip.looping { " loop" } else { "" },
                e.bone,
                pos.x,
                pos.y,
                pos.z,
                // Distance from the model's origin; 0 is the model-root fallback.
                pos.distance(frame.world.translation()),
            ),
        );
    }
    out.fire(AnimSoundEvent {
        entity,
        ident: e.ident,
        data: e.data,
        anim_id: clip.anim_id,
        pos: Some(pos),
        effect: None,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_footfall_gate_edge_and_nan_both_pass() {
        let at = |d: f32| Vec3::new(d, 0.0, 0.0);
        assert_eq!(
            footfall_dist2(Vec3::ZERO, at(50.0)),
            FOOTFALL_RADIUS_SQ,
            "50 yd is exactly the threshold"
        );
        assert!(
            !footfall_culls(Vec3::ZERO, at(50.0)),
            "and the edge is kept"
        );
        assert!(footfall_culls(Vec3::ZERO, at(50.001)));
        assert!(
            !footfall_culls(Vec3::ZERO, Vec3::splat(f32::NAN)),
            "an unordered compare keeps, exactly as `test ah,0x41; je` does"
        );
    }

    /// Two points 50 yd apart at the map's edge: six f32 roundings land exactly on 2500, one
    /// lands an ulp above. The literals round-trip to the intended f32s.
    #[test]
    fn a_six_rounding_kernel_lands_on_the_wrong_side_of_the_branch() {
        let a = Vec3::new(-6157.2476, 16978.16, -14441.062);
        let b = Vec3::new(-6180.6636, 16935.822, -14453.679);

        let naive = {
            let d = a - b;
            d.x * d.x + d.y * d.y + d.z * d.z
        };
        assert_eq!(
            naive, FOOTFALL_RADIUS_SQ,
            "six roundings land exactly on the threshold, which the strict compare would keep"
        );

        let ours = footfall_dist2(a, b);
        assert!(ours > naive, "one rounding lands an ulp above");
        assert!(
            footfall_culls(a, b),
            "so the reference culls this footfall, and so do we"
        );
    }

    /// The channels are disjoint: HumanMale's Walk keys one tag of each per footfall.
    #[test]
    fn the_sound_channel_is_fsd_alone() {
        assert!(is_footstep_sound(b"$FSD"));
        for t in [
            b"$FL0", b"$FR0", b"$RL2", b"$SL0", b"$SR0", b"$BR0", b"$WL1",
        ] {
            assert!(!is_footstep_sound(t), "{} is the visual channel", lossy(t));
            assert!(footfall_side(t).is_some(), "{} names a side", lossy(t));
        }
        assert_eq!(footfall_side(b"$FSD"), None);
    }

    #[test]
    fn footfall_side_reads_the_side_letter() {
        assert_eq!(footfall_side(b"$FL0"), Some(b'L'));
        assert_eq!(footfall_side(b"$FR0"), Some(b'R'));
        assert_eq!(footfall_side(b"$RL2"), Some(b'L'));
        assert_eq!(footfall_side(b"$BR0"), Some(b'R'));
        assert_eq!(footfall_side(b"$WR3"), Some(b'R'));
        assert_eq!(footfall_side(b"$SND"), None);
        assert_eq!(footfall_side(b"$CSL"), None);
    }

    fn lossy(t: &[u8; 4]) -> String {
        String::from_utf8_lossy(t).into_owned()
    }

    /// The keys two scans of a clip standing at `seek` fire: one armed near its start still has its
    /// head to come, and a corpse holding Death's last frame (`0x826494`) replays nothing.
    #[test]
    fn a_clip_first_seen_deep_in_its_timeline_never_opens_the_head() {
        for (seek, heads) in [(0.0, 2), (0.4, 0)] {
            let clip = shuffle_clip();
            let mut player = AnimationPlayer::default();
            let active = player.play(clip.node).seek_to(seek);
            let unit = Entity::from_raw_u32(1).expect("valid entity id");
            let (mut last, mut out) = (TrackMemory::default(), Vec::new());
            let step = ScanStep {
                delta: 0.016,
                relisted: false,
            };
            let mut scan = |out: &mut Vec<_>| {
                let track = (unit, clip.node, &clip, &*active);
                scan_clip(&mut last, track, step, false, &placed(), out);
            };
            scan(&mut out);
            assert!(out.is_empty(), "not yet played at {seek}");
            scan(&mut out);
            assert_eq!(out.len(), heads, "at {seek}");
        }
    }

    /// The window of a model back in the list: the frame's step, wrapped by a lap, opening at the
    /// head for a clip armed inside it, and empty for a clip that stood still.
    #[test]
    fn a_relisted_window_is_this_frames_step() {
        assert_eq!(relisted_window(0.75, 0.25, None), Some((0.5, false)));
        assert_eq!(relisted_window(0.25, 0.25, None), Some((HEAD, false)));
        assert_eq!(relisted_window(0.25, 0.5, Some(1.0)), Some((0.75, true)));
        assert_eq!(relisted_window(0.75, 0.0, None), None, "held");
    }

    /// A pass's end drops the keys queued before it but one on the end's own millisecond, a loop's
    /// being one short of its length; a key on the length is the next pass's.
    #[test]
    fn a_pass_end_keeps_only_a_key_on_it() {
        for (looping, keys, reversed, kept, next) in [
            (true, &[0.45, 0.48][..], false, &[][..], &[][..]),
            (true, &[0.45, 0.499], false, &[], &[]),
            (true, &[0.499], false, &[0.499], &[]),
            (true, &[0.5], false, &[], &[0.5]),
            (true, &[0.02], true, &[], &[]),
            (true, &[0.001], true, &[0.001], &[]),
            (false, &[0.5], false, &[0.5], &[]),
            (false, &[0.45, 0.5], false, &[], &[]),
        ] {
            let mut clip = shuffle_clip();
            clip.looping = looping;
            let head = clip.events[0];
            let key = |&time: &f32| benilla_assets::ClipEvent {
                time,
                data: (time * 1000.0).round() as u32,
                ..head
            };
            clip.events = keys.iter().map(key).collect::<Vec<_>>().into();
            let end = fired(&clip, reversed, |k, out| k.end_pass(0.4, out));
            assert_eq!(end, kept, "{keys:?}, looping {looping}");
            let wrap = fired(&clip, reversed, |k, out| k.wrap(0.01, out));
            assert!(!looping || wrap == next, "{keys:?} after the end: {wrap:?}");
        }
    }

    /// A held turn lays a print pair on every 0.5 s wrap, as the reference's walker does.
    #[test]
    fn a_loop_wrap_refires_the_head_keys() {
        let clip = shuffle_clip();
        let two = [0.0, 0.0];
        assert_eq!(fired(&clip, false, |k, out| k.fire(HEAD, 0.016, out)), two);
        assert!(fired(&clip, false, |k, out| k.fire(0.016, 0.4, out)).is_empty());
        assert_eq!(fired(&clip, false, |k, out| k.wrap(0.01, out)), two);
    }

    /// HumanMale ShuffleLeft (`benilla-extract m2events`): 0.5 s, looping, `$SL0` and `$SR0` at 0.
    fn shuffle_clip() -> AnimClip {
        AnimClip {
            anim_id: 11,
            seq_index: 38,
            node: AnimationNodeIndex::new(7),
            looping: true,
            duration: 0.5,
            move_speed: 0.0,
            blend_time: 0.15,
            bounds_center: bevy::prelude::Vec3::ZERO,
            bounds_radius: 0.0,
            bounds_min: bevy::prelude::Vec3::ZERO,
            bounds_max: bevy::prelude::Vec3::ZERO,
            events: vec![
                benilla_assets::ClipEvent {
                    time: 0.0,
                    ident: *b"$SL0",
                    data: 0,
                    bone: 0,
                    offset: bevy::prelude::Vec3::ZERO,
                    point: bevy::prelude::Vec3::ZERO,
                },
                benilla_assets::ClipEvent {
                    time: 0.0,
                    ident: *b"$SR0",
                    data: 0,
                    bone: 0,
                    offset: bevy::prelude::Vec3::ZERO,
                    point: bevy::prelude::Vec3::ZERO,
                },
            ]
            .into(),
            arm_nodes: None,
            upper_node: None,
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
        }
    }

    /// Identity placement, no rig: a fired point is the key's own, zero here.
    fn placed() -> EventFrame<'static> {
        EventFrame {
            world: &GlobalTransform::IDENTITY,
            rig: None,
        }
    }

    /// The times of the keys `scan` fires of `clip`.
    fn fired(
        clip: &AnimClip,
        reversed: bool,
        scan: impl Fn(&ClipKeys<'_>, &mut Vec<AnimSoundEvent>),
    ) -> Vec<f32> {
        let frame = placed();
        let keys = ClipKeys {
            clip,
            entity: Entity::from_raw_u32(1).expect("valid entity id"),
            reversed,
            frame: &frame,
        };
        let mut out = Vec::new();
        scan(&keys, &mut out);
        out.iter().map(|k| k.data as f32 / 1000.0).collect()
    }

    #[test]
    fn a_rigless_models_key_fires_at_its_placed_and_scaled_point() {
        // A key 10 yd out along +x in model space, on a bone the model never animates.
        let mut clip = shuffle_clip();
        clip.events = vec![benilla_assets::ClipEvent {
            time: 0.5,
            ident: *b"$DSL",
            data: 1,
            bone: 3,
            offset: Vec3::new(1.0, 2.0, 3.0), // ignored: there is no rig to compose
            point: Vec3::new(10.0, 0.0, 0.0),
        }]
        .into();
        // Placed 100 yd north, turned a quarter turn, and at half scale.
        let placement = GlobalTransform::from(
            Transform::from_xyz(0.0, 0.0, 100.0)
                .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2))
                .with_scale(Vec3::splat(0.5)),
        );

        let frame = EventFrame {
            world: &placement,
            rig: None,
        };
        let keys = ClipKeys {
            clip: &clip,
            entity: Entity::from_raw_u32(1).expect("valid entity id"),
            reversed: false,
            frame: &frame,
        };
        let mut fired = Vec::new();
        keys.fire(0.0, 1.0, &mut fired);
        assert_eq!(fired.len(), 1, "one key in the window");
        let at = fired[0]
            .pos
            .expect("a rig-less model still resolves a point");
        // Quarter turn about y takes +x to −z, halved by the scale, then translated.
        let want = placement.transform_point(Vec3::new(10.0, 0.0, 0.0));
        assert!(
            at.distance(want) < 1e-4,
            "fired at {at:?}, want {want:?} — the placement is not being applied"
        );
        assert!(
            at.distance(placement.translation()) > 1.0,
            "the point collapsed onto the model origin, which is the bug this exists to catch"
        );
    }
}
