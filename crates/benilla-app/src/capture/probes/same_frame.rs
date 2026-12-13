//! `WOW_SAME_FRAME=1`: per frame, our player's pose as the render reads it against the pose the
//! frame's world update left, by frame number. 12340's paint runs the world update (`0x4fa5f0`)
//! whole before its render (`0x4f8ea0` at `0x4fb03d`), so the render reads the frame's own pose: a
//! `read` line equals the `pose` line of its own frame.
//!
//! - `SAME_FRAME read f=<frame> e=<entity> root=(x,y,z) anchor=(x,y,z)`: with the render's
//!   instruments, the rig root's `GlobalTransform` a fired key's point is composed through, and the
//!   overhead anchor the plates, marks, bubbles and combat text compute.
//! - `SAME_FRAME step f=<frame> e=<entity> pos=(x,y,z) root=(x,y,z)`: a footstep key the scene
//!   fired, at its emitter point, and the rig root it was composed through.
//! - `SAME_FRAME pose f=<frame> e=<entity> root=(x,y,z) anchor=(x,y,z) plate=(x,y,z)`: in `Last`,
//!   the same values as the frame's world update and scene left them, and the drawn plate.
//!
//! Traced: our player and the mount it rides.

use bevy::diagnostic::FrameCount;
use bevy::prelude::*;

use benilla_world::rig_anim::RigPose;

use crate::creature_anim::{is_footstep_sound, AnimSoundEvent};
use crate::entities::mount::MountChild;
use crate::entities::{overhead_anchor, BoneAttach, OverheadFallback};
use crate::net::SelfPlayer;

pub(crate) struct SameFramePlugin;

impl Plugin for SameFramePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PostUpdate, read_frame.in_set(crate::game_loop::Probe::Read))
            .add_systems(Last, pose_frame);
    }
}

/// The overhead anchor's inputs.
type AnchorQueries<'w, 's> = (
    Query<'w, 's, &'static Transform>,
    Query<'w, 's, &'static BoneAttach>,
    Query<'w, 's, &'static RigPose>,
    Query<'w, 's, &'static OverheadFallback>,
    Query<'w, 's, &'static GlobalTransform>,
    Query<'w, 's, (), With<MountChild>>,
);

/// Who is traced: our player, the rigs, and their parents.
type Who<'w, 's> = (
    Query<'w, 's, Entity, With<SelfPlayer>>,
    Query<'w, 's, Entity, With<RigPose>>,
    Query<'w, 's, &'static ChildOf>,
);

/// Our player and the rigged models under it.
fn traced(
    me: &Query<Entity, With<SelfPlayer>>,
    rigs: &Query<Entity, With<RigPose>>,
    parents: &Query<&ChildOf>,
) -> Vec<Entity> {
    let Ok(me) = me.single() else {
        return Vec::new();
    };
    let mut out = vec![me];
    for rig in rigs {
        if rig == me {
            continue;
        }
        let mut at = rig;
        while let Ok(parent) = parents.get(at) {
            at = parent.parent();
            if at == me {
                out.push(rig);
                break;
            }
        }
    }
    out
}

/// The rig root's world position and the overhead anchor of `e`.
fn terms(e: Entity, q: &AnchorQueries) -> Option<(Vec3, Vec3)> {
    let tf = q.0.get(e).ok()?;
    let root =
        q.2.get(e)
            .ok()
            .and_then(|p| q.4.get(p.joints_root).ok())
            .map_or(tf.translation, |g| g.translation());
    let anchor = overhead_anchor(e, tf, &q.1, &q.2, &q.3, &q.4, &q.5);
    Some((root, anchor))
}

fn v(p: Vec3) -> String {
    format!("({:.4},{:.4},{:.4})", p.x, p.y, p.z)
}

/// The render's read of the traced poses, and the footstep keys it fired.
fn read_frame(
    frame: Res<FrameCount>,
    who: Who,
    q: AnchorQueries,
    mut keys: MessageReader<AnimSoundEvent>,
) {
    let traced = traced(&who.0, &who.1, &who.2);
    for &e in &traced {
        if let Some((root, anchor)) = terms(e, &q) {
            info!(
                "SAME_FRAME read f={} e={} root={} anchor={}",
                frame.0,
                e.to_bits(),
                v(root),
                v(anchor)
            );
        }
    }
    for key in keys.read() {
        if !is_footstep_sound(&key.ident) || !traced.contains(&key.entity) {
            continue;
        }
        if let (Some(pos), Some((root, _))) = (key.pos, terms(key.entity, &q)) {
            info!(
                "SAME_FRAME step f={} e={} pos={} root={}",
                frame.0,
                key.entity.to_bits(),
                v(pos),
                v(root)
            );
        }
    }
}

/// The traced poses as the frame left them, after every schedule that writes them.
fn pose_frame(
    frame: Res<FrameCount>,
    who: Who,
    q: AnchorQueries,
    plates: Option<Res<crate::nameplates::Nameplates>>,
) {
    for e in traced(&who.0, &who.1, &who.2) {
        let Some((root, anchor)) = terms(e, &q) else {
            continue;
        };
        let plate = plates
            .as_deref()
            .and_then(|p| p.plate_of(e))
            .and_then(|p| q.0.get(p).ok())
            .map_or_else(|| "-".to_string(), |t| v(t.translation));
        info!(
            "SAME_FRAME pose f={} e={} root={} anchor={} plate={}",
            frame.0,
            e.to_bits(),
            v(root),
            v(anchor),
            plate
        );
    }
}
