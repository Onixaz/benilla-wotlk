//! Model event-keyframe types and helpers: [`fire_clip_event`] emits the M2 `$xxx` keys produced
//! by [`benilla_world::rig_anim::AnimPlayer::walk_callbacks`] as [`AnimSoundEvent`]s.

use benilla_assets::{AnimClip, ModelAnimations};
use benilla_world::rig_anim::AnimPlayer;
use benilla_world::scene_list::SceneBounds;
use benilla_world::wmo_portal::UnitWmoRoom;
use bevy::prelude::*;

use super::AnimDriver;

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

/// One unit's key scan inputs: its clips and player, its driver and park, its placement and pose,
/// and its model box and room for the scene's culls.
pub(crate) type ScannedUnit = (
    Entity,
    &'static ModelAnimations,
    &'static mut AnimPlayer,
    &'static mut AnimDriver,
    Has<benilla_world::rig_anim::AnimParked>,
    &'static GlobalTransform,
    Option<&'static benilla_world::rig_anim::RigPose>,
    (Option<&'static SceneBounds>, Option<&'static UnitWmoRoom>),
);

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
    use benilla_world::rig_anim::{AnimClock, ArmParams};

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

    /// HumanMale ShuffleLeft (`benilla-extract m2events`): 0.5 s, looping, `$SL0` and `$SR0` at 0.
    fn shuffle_clip() -> AnimClip {
        AnimClip {
            anim_id: 11,
            seq_index: 38,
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
            frequency: 0,
            replay: (0, 0),
            poses_bones: true,
            outgoing_clamps: false,
        }
    }

    /// A held turn lays a print pair on every 0.5 s wrap, via `AnimPlayer::walk_callbacks`.
    #[test]
    fn a_loop_wrap_refires_the_head_keys() {
        let clip = shuffle_clip();
        let anims = ModelAnimations {
            clips: vec![clip],
            playable_animation_lookup: Vec::new(),
            animation_lookup: Vec::new(),
            global_bones: Vec::new(),
            first_seq: None,
            pose: Default::default(),
        };
        let mut player = AnimPlayer::default();
        player.arm_bone(
            0,
            0,
            &anims.clips[0],
            ArmParams::default(),
            &AnimClock::at(0),
        );
        let mut fired_at = Vec::new();
        let mut step = |now_ms, dt_ms| {
            let mut n = 0usize;
            player.walk_callbacks(&anims, now_ms, dt_ms, true, |_| n += 1, |_, _, _| {});
            fired_at.push(n);
        };
        step(16, 16); // arm frame: key at 1 ms fires both
        step(400, 384); // mid-loop: nothing
        step(510, 110); // wrap at 500 ms -> re-walk (500, 510] fires next pass key at 501 ms
        assert_eq!(fired_at, [2, 0, 2]);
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
        let mut fired = Vec::new();
        fire_clip_event(
            &clip,
            Entity::from_raw_u32(1).expect("valid entity id"),
            &clip.events[0],
            &frame,
            &mut fired,
        );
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
