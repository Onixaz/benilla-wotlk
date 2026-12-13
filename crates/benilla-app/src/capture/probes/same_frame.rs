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
//! - `SAME_FRAME vplate f=<frame> e=<entity> seat=(x,y,z) anchor=(x,y,z) gap=<yd>`: in `Last`, each
//!   V-plate's anchor as the plate step seated it against its unit's overhead anchor as the frame
//!   left it; the gap is 0 when the plate step read the frame's own pose.
//!
//! - `SAME_FRAME cover f=<frame> up=<bool> drawn=<bool> size=(w,h)`: in `Last`, on a change, the
//!   loading screen's state against its cover root's inherited flag and laid-out size, the values
//!   the UI extract draws: a raise draws on its own frame when both flip on one `f`.
//! - `SAME_FRAME cursor f=<frame> node=(left,top) drawn=(x,y) shown=<bool>`: on a change, the
//!   software cursor's node against its laid-out centre.
//! - `SAME_FRAME booth f=<frame> e=<entity> local=(x,y,z) global=(x,y,z) gap=<yd>`: on a change, a
//!   booth camera's pose against its propagated one, which its frustum and the draw read.
//!
//! Traced: our player and the mount it rides, and every seated V-plate.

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
        app.init_resource::<VPlateSeats>()
            .add_systems(PostUpdate, read_frame.in_set(crate::game_loop::Probe::Read))
            .add_systems(Last, (pose_frame, overlay_frame));
    }
}

/// Each V-plate's unit and the overhead anchor its seat projected, as the plate step left them
/// this frame; present only with the trace on.
#[derive(Resource, Default)]
pub(crate) struct VPlateSeats(pub(crate) Vec<(Entity, Vec3)>);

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
    mut seats: ResMut<VPlateSeats>,
) {
    for (e, seat) in seats.0.drain(..) {
        let Some((_, anchor)) = terms(e, &q) else {
            continue;
        };
        info!(
            "SAME_FRAME vplate f={} e={} seat={} anchor={} gap={:.4}",
            frame.0,
            e.to_bits(),
            v(seat),
            v(anchor),
            seat.distance(anchor)
        );
    }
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

/// The UI overlays and booth cameras as the frame left them, each line on a change.
#[allow(clippy::type_complexity)] // one probe's full input set
fn overlay_frame(
    frame: Res<FrameCount>,
    screen: Option<Res<crate::loading_screen::LoadingScreen>>,
    cover: Query<(&InheritedVisibility, &ComputedNode), With<crate::loading_screen::LoadingRoot>>,
    #[cfg(not(target_os = "macos"))] cursor: Query<
        (&Node, &UiGlobalTransform, &InheritedVisibility),
        With<crate::cursor::SoftwareCursor>,
    >,
    booths: Query<(Entity, &Transform, &GlobalTransform), With<crate::portrait::BoothCam>>,
    mut last: Local<std::collections::HashMap<u64, String>>,
) {
    let mut log = |key: u64, line: String| {
        if last.get(&key) != Some(&line) {
            info!(
                "SAME_FRAME {line}",
                line = line.replace("{f}", &frame.0.to_string())
            );
            last.insert(key, line);
        }
    };
    if let (Some(screen), Ok((flag, node))) = (screen.as_deref(), cover.single()) {
        let size = node.size();
        log(
            0,
            format!(
                "cover f={{f}} up={} drawn={} size=({:.0},{:.0})",
                screen.covering(),
                flag.get(),
                size.x,
                size.y
            ),
        );
    }
    #[cfg(not(target_os = "macos"))]
    if let Ok((node, at, flag)) = cursor.single() {
        let px = |v: Val| match v {
            Val::Px(p) => p,
            _ => f32::NAN,
        };
        let c = at.translation;
        log(
            1,
            format!(
                "cursor f={{f}} node=({:.1},{:.1}) drawn=({:.1},{:.1}) shown={}",
                px(node.left),
                px(node.top),
                c.x,
                c.y,
                flag.get()
            ),
        );
    }
    for (e, local, global) in &booths {
        let (l, g) = (local.translation, global.translation());
        log(
            e.to_bits(),
            format!(
                "booth f={{f}} e={} local={} global={} gap={:.4}",
                e.to_bits(),
                v(l),
                v(g),
                l.distance(g)
            ),
        );
    }
}
