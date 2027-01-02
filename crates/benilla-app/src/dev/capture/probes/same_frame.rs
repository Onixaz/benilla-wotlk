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
//! - Trace tag `vpl` (`WOW_MOVE_TRACE`), `end e=<index> anchor=[x,y,z]`: in `Last`, each V-plate
//!   unit's overhead anchor as the frame left it, after the plate step's own `vpl` line for that
//!   unit; the two anchors match when the plate step read the frame's own pose.
//!
//! - `SAME_FRAME cover f=<frame> up=<bool> quads=<n> size=(w,h)`: in `Last`, on a change, the
//!   loading screen's state against the quads its layer left for this frame's draw and their
//!   extent: a raise draws on its own frame when both flip on one `f`.
//! - `SAME_FRAME fade f=<frame> alpha=<a> drawn=<a>`: on a change, the fading screen's alpha
//!   against the alpha its layer's quad draws this frame.
//! - `SAME_FRAME cursor f=<frame> drawn=(x,y) size=(w,h) shown=<bool>`: on a change, the software
//!   cursor's quad in its layer, at the pointer the draw read.
//! - `SAME_FRAME booth f=<frame> e=<entity> local=(x,y,z) global=(x,y,z) gap=<yd>`: on a change, a
//!   booth camera's local pose against its world one, which its frustum and the draw read.
//! - `SAME_FRAME frame f=<frame> e=<entity> slot=<slot> scene=<bool> active=<bool> window=(w,h)
//!   target=<size> viewport=<pos,size>`: on a change, each model frame's camera and the glue scene's
//!   against the window's physical size that frame: a resize reaches the draw on its own frame when
//!   the window and the camera's target move on one `f`, and the viewport stays inside the target.
//!
//! Traced: our player and the mount it rides, and every seated V-plate.

use bevy::diagnostic::FrameCount;
use bevy::prelude::*;

use benilla_world::rig_anim::RigPose;

use crate::units::creature_anim::{is_footstep_sound, AnimSoundEvent};
use crate::units::entities::mount::MountChild;
use crate::units::entities::{overhead_anchor, BoneAttach, OverheadFallback};
use benilla_session::net::SelfPlayer;

pub(crate) struct SameFramePlugin;

impl Plugin for SameFramePlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(PostUpdate, read_frame.in_set(crate::game_loop::Probe::Read))
            .add_systems(Last, (pose_frame, overlay_frame, frame_views));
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
    plates: Option<Res<crate::units::nameplates::Nameplates>>,
    vplates: Option<Res<crate::units::vplates::VPlates>>,
) {
    if benilla_assets::trace::enabled_for("vpl") {
        for &e in vplates.iter().flat_map(|p| p.0.iter()) {
            let Some((_, a)) = terms(e, &q) else {
                continue;
            };
            let msg = format!(
                "end e={} anchor=[{:.4},{:.4},{:.4}]",
                e.index(),
                a.x,
                a.y,
                a.z
            );
            benilla_assets::trace::line("vpl", &msg);
        }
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
    screen: Option<Res<crate::ui_host::loading_screen::LoadingScreen>>,
    fade: Option<Res<crate::ui_host::screen_fade::ScreenFade>>,
    quads: Option<Res<crate::ui_host::pass::UiQuads>>,
    booths: Query<(Entity, &Transform, &GlobalTransform), With<crate::ui_host::portrait::BoothCam>>,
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
    // The quads a layer left in the append lane for this frame's draw.
    let layer = |l: crate::ui_host::screen_layer::ScreenLayer| {
        quads
            .iter()
            .flat_map(|q| q.overlays.iter())
            .filter(move |q| q.layer == l)
    };
    if let Some(screen) = screen.as_deref() {
        let cover: Vec<_> =
            layer(crate::ui_host::screen_layer::ScreenLayer::LoadingScreen).collect();
        let size = cover
            .iter()
            .map(|q| q.rect)
            .reduce(|a, b| a.union(b))
            .map_or(Vec2::ZERO, |r| r.size());
        log(
            0,
            format!(
                "cover f={{f}} up={} quads={} size=({:.0},{:.0})",
                screen.covering(),
                cover.len(),
                size.x,
                size.y
            ),
        );
    }
    if let Some(fade) = fade.as_deref() {
        let drawn = layer(crate::ui_host::screen_layer::ScreenLayer::Fade)
            .next()
            .map_or(0.0, |q| q.color[3]);
        log(
            2,
            format!("fade f={{f}} alpha={:.3} drawn={drawn:.3}", fade.alpha()),
        );
    }
    #[cfg(not(target_os = "macos"))]
    {
        let quad = layer(crate::ui_host::screen_layer::ScreenLayer::Cursor).next();
        log(
            1,
            match quad {
                Some(q) => format!(
                    "cursor f={{f}} drawn=({:.1},{:.1}) size=({:.1},{:.1}) shown=true",
                    q.rect.min.x,
                    q.rect.min.y,
                    q.rect.width(),
                    q.rect.height()
                ),
                None => "cursor f={{f}} drawn=(0.0,0.0) size=(0.0,0.0) shown=false".to_string(),
            },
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

/// The `SAME_FRAME frame` lines: each model frame's camera and the glue scene's against the window.
fn frame_views(
    frame: Res<FrameCount>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    views: Query<(
        Entity,
        &Camera,
        Option<&crate::ui_host::pass::ModelSlotView>,
        Has<crate::ui_host::world_backdrop::SceneBackdrop>,
    )>,
    mut last: Local<std::collections::HashMap<Entity, String>>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    for (e, camera, slot, scene) in &views {
        if slot.is_none() && !scene {
            continue;
        }
        let viewport = camera
            .viewport
            .as_ref()
            .map(|v| (v.physical_position, v.physical_size));
        let line = format!(
            "slot={:?} scene={scene} active={} window=({},{}) target={:?} viewport={:?}",
            slot.map(|s| s.0),
            camera.is_active,
            window.physical_width(),
            window.physical_height(),
            camera.physical_target_size(),
            viewport,
        );
        if last.get(&e) != Some(&line) {
            info!("SAME_FRAME frame f={} e={e} {line}", frame.0);
            last.insert(e, line);
        }
    }
}
