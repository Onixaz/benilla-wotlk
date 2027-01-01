//! Global-sequence bone channels: loops on a free clock (the eyelid blink, fidget pulses, an
//! effect's twinkles), which the per-sequence reader drops. The reference's cursor is
//! `(sceneClock − attachTime) % duration`, one ms clock per scene (`[scene+0xc]`) snapshotted once
//! per model instance at attach (model `+0x68`); a spell effect is a fresh instance per play (no
//! pooling).

use bevy::prelude::*;

use benilla_assets::GlobalBone;

/// A model instance's global-sequence channels and clock anchor.
#[derive(Component)]
pub struct GlobalSeqDrive {
    bones: Vec<GlobalBone>,
    /// The scene clock at attach (secs), stamped once, like the reference's `+0x68`.
    anchor: Option<f64>,
    /// The owning scene's clock (secs) when it is not the world's: the reference reads
    /// `[[model+0x2c]+0xc]`, and a `<Model>` widget owns a private scene (widget `+0x314`)
    /// advanced only by its `OnUpdate`, so a hidden pane's clock stops.
    clock: Option<f64>,
    /// Skip the writes: the doodad lane pauses culled instances, as the reference evaluates a model
    /// only when drawn. The cursor is absolute, so a resume needs no seek.
    paused: bool,
}

impl GlobalSeqDrive {
    /// The channels of the host's [`super::RigPose`] bones, by index.
    pub fn new_rig(global_bones: &[GlobalBone], nbones: usize) -> Option<Self> {
        let bones: Vec<_> = global_bones
            .iter()
            .filter(|g| (g.bone as usize) < nbones)
            .cloned()
            .collect();
        (!bones.is_empty()).then_some(Self {
            bones,
            anchor: None,
            clock: None,
            paused: false,
        })
    }

    /// Hold only the writes, for the doodad draw gate; [`super::AnimParked`] also holds the pose.
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    /// Goes on at `now` from where the cursor stood at `since` (secs), the span its model frame's
    /// scene stood ([`super::resume_scene`]); an anchor stamped while it stood was stamped at
    /// `since`.
    pub fn resume_clock(&mut self, since: f64, now: f64) {
        if let Some(a) = &mut self.anchor {
            *a += now - a.max(since);
        }
    }

    /// Set this instance's scene clock (secs), each frame, for a scene that is not the world's.
    pub fn set_clock(&mut self, secs: f64) {
        self.clock = Some(secs);
    }
}

/// Sample each drive at `sceneNow − anchor`, wrapped in f64 for a long uptime, and write only the
/// driven components, so the eyelid blinks over any gait.
#[allow(clippy::type_complexity)] // one Bevy system's full input set
fn apply_global_sequences(
    time: Res<Time>,
    mut drives: Query<(
        &mut GlobalSeqDrive,
        Option<&mut super::RigPose>,
        Has<super::AnimParked>,
        Option<&super::SceneStopped>,
    )>,
) {
    let now = time.elapsed_secs_f64();
    drives
        .par_iter_mut()
        .for_each(|(mut drive, rig, parked, stopped)| {
            // A model frame's scene that stands holds its global sequences where they stood, its
            // clock reading the time it stopped.
            let held = parked || stopped.is_some() || rig.as_ref().is_some_and(|r| r.unlinked);
            let now = stopped.map_or(now, |s| s.since().as_secs_f64());
            let Some(t) = drive_cursor(&mut drive, now, held) else {
                return;
            };
            let Some(mut rig) = rig else { return };
            for bone in &drive.bones {
                rig.pose_dirty = true;
                if let Some(tf) = rig.locals.get_mut(usize::from(bone.bone)) {
                    sample_into(tf, bone, t);
                }
            }
        });
}

/// Stamp the drive's anchor and return its cursor, or `None` while it is held. Stamped even while
/// parked: the reference stamps `+0x68` at attach, not at first draw.
fn drive_cursor(drive: &mut GlobalSeqDrive, now: f64, parked: bool) -> Option<f64> {
    let scene_now = drive.clock.unwrap_or(now);
    let t = scene_now - *drive.anchor.get_or_insert(scene_now);
    (!drive.paused && !parked).then_some(t)
}

/// Write only the driven components at cursor `t`, each channel wrapped on its own period.
fn sample_into(tf: &mut Transform, bone: &GlobalBone, t: f64) {
    let at = |period: f32| (t % f64::from(period.max(1e-3))) as f32;
    if let Some(c) = &bone.translation {
        tf.translation = c.sample(at(c.period));
    }
    if let Some(c) = &bone.rotation {
        tf.rotation = c.sample(at(c.period));
    }
    if let Some(c) = &bone.scale {
        tf.scale = c.sample(at(c.period));
    }
}

/// Register [`apply_global_sequences`] with the evaluator: the bone update samples every track
/// (`0x828680` at `0x82f82a`) before it multiplies in a bone's procedural turn, the twist's and the
/// wheels' (`0x8272f0`), which [`super::PosePost`] writes after it.
pub fn plugin(app: &mut App) {
    app.add_systems(
        PostUpdate,
        apply_global_sequences
            // The model animate's track sampling (`0x828680` at `0x82f82a`).
            .in_set(crate::schedule::WorldWork::Scene)
            .in_set(bevy::app::AnimationSystems)
            .after(super::pose::evaluate_rig_poses)
            .before(bevy::transform::TransformSystems::Propagate),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig_anim::RigPose;
    use benilla_assets::GlobalSeqChannel;

    fn eyelid_bone() -> GlobalBone {
        GlobalBone {
            bone: 75,
            translation: None,
            rotation: None,
            // The eyelid's shape: open (0), shut (1) for the blink, open again.
            scale: Some(GlobalSeqChannel {
                period: 6.633,
                keys: vec![
                    (0.0, Vec3::ZERO),
                    (0.033, Vec3::ONE),
                    (0.100, Vec3::ONE),
                    (0.133, Vec3::ZERO),
                ],
            }),
        }
    }

    /// A linear ramp (`scale = t`, long period), so a phase difference shows at any elapsed time.
    fn ramp() -> GlobalBone {
        GlobalBone {
            bone: 0,
            translation: None,
            rotation: None,
            scale: Some(GlobalSeqChannel {
                period: 100.0,
                keys: vec![(0.0, Vec3::ZERO), (100.0, Vec3::splat(100.0))],
            }),
        }
    }

    /// A drive spawned later reads a smaller cursor: the phase is per instance.
    #[test]
    fn fresh_drives_anchor_at_attach() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_millis(60),
        ));
        app.add_systems(Update, apply_global_sequences);

        let spawn = |app: &mut App| {
            let host = app.world_mut().spawn_empty().id();
            let pose = crate::testing::test_rig_pose(host, &[Vec3::ZERO]);
            let drive = GlobalSeqDrive::new_rig(&[ramp()], 1).expect("a keyed channel maps");
            app.world_mut().entity_mut(host).insert((pose, drive));
            host
        };
        let early = spawn(&mut app);
        app.update();
        app.update();
        let late = spawn(&mut app);
        app.update();
        app.update();

        let s = |e: Entity| app.world().get::<RigPose>(e).unwrap().locals[0].scale.x;
        assert!(
            s(early) > s(late),
            "the later attach reads a smaller cursor (per-instance anchor): early {} vs late {}",
            s(early),
            s(late)
        );
        assert!(
            s(late) > 0.0,
            "the late drive did tick from its own anchor (got {})",
            s(late)
        );
    }

    /// A standing scene's global sequences hold and go on from where they stood: the cursor is
    /// the model's scene time less its origin (`0x82e32c`-`0x82e33a`), and a frame's scene time
    /// stands while the frame is hidden (`0x960313` only on its shown update).
    #[test]
    fn a_standing_scenes_global_sequences_hold_and_go_on_where_they_stood() {
        use std::time::Duration;
        let mut app = App::new();
        app.add_plugins(bevy::app::TaskPoolPlugin::default());
        app.init_resource::<Time>()
            .add_systems(Update, apply_global_sequences);
        let at = |app: &mut App, ms: u64| {
            app.world_mut()
                .resource_mut::<Time>()
                .advance_to(Duration::from_millis(ms));
            app.update();
        };
        let host = app.world_mut().spawn_empty().id();
        let pose = crate::testing::test_rig_pose(host, &[Vec3::ZERO]);
        let drive = GlobalSeqDrive::new_rig(&[ramp()], 1).expect("a keyed channel maps");
        app.world_mut().entity_mut(host).insert((pose, drive));
        let s = |app: &App| app.world().get::<RigPose>(host).unwrap().locals[0].scale.x;
        at(&mut app, 10_000);
        at(&mut app, 12_000);
        assert!((s(&app) - 2.0).abs() < 1e-3, "{}", s(&app));
        crate::rig_anim::stop_scene(app.world_mut(), &[host]);
        app.world_mut().get_mut::<RigPose>(host).unwrap().pose_dirty = false;
        at(&mut app, 20_000);
        assert!(
            (s(&app) - 2.0).abs() < 1e-3,
            "held while it stands: {}",
            s(&app)
        );
        // Nothing of it is animated while it stands, as a hidden frame's models get no update.
        assert!(
            !app.world().get::<RigPose>(host).unwrap().pose_dirty,
            "not written while it stands"
        );
        crate::rig_anim::resume_scene(app.world_mut(), &[host]);
        at(&mut app, 21_000);
        assert!((s(&app) - 3.0).abs() < 1e-3, "on from 2 s: {}", s(&app));
    }

    #[test]
    fn eyelid_channel_samples_by_clock_value() {
        let bone = eyelid_bone();
        let c = bone.scale.as_ref().unwrap();
        assert!(
            c.sample(0.06).abs_diff_eq(Vec3::ONE, 1e-3),
            "shut mid-blink"
        );
        assert!(
            c.sample(3.0).abs_diff_eq(Vec3::ZERO, 1e-3),
            "open in the tail"
        );
        assert!(
            c.sample(3.0 + 2.0 * 6.633).abs_diff_eq(Vec3::ZERO, 1e-3),
            "wraps on its period"
        );
    }
}
