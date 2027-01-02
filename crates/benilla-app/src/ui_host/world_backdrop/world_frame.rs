//! The world frame's rect, off the VM and onto the window: the one the lens, the picks, the draw
//! and the world's overlays share.

use benilla_ui::script::{UiScript, WorldFrameRect};
use benilla_world::camera_step::{window_info, WorldRect, WorldViewRect};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::ui_host::script::VmMemo;

/// The world frame's last laid-out rect, in fractions of its screen, y down: what stands while its
/// anchors give it none (`0x489592`, [`WorldRect::unlaid`]), for as long as its VM does.
#[derive(Resource, Default)]
pub(crate) struct WorldFrameSeat(VmMemo<Option<Rect>>);

/// The world's rect at this frame's window, read where the reference reads the frame's own copy of
/// it: at the hit test's head (`0x4f9e6f`), and behind the layer update ahead of the camera's trace
/// (`0x605c34`) and of the lens (`0x4fa800`), which the render's viewport and the overlays share
/// (`0x4f905a`, `0x4f6e22`).
///
/// A world frame never laid out has the constructor's empty rect (`0x4facd7`-`0x4fad07`) and draws
/// no world. The reference has no world view without its world frame; ours, with no VM (the
/// captures) or one that made none (the glue), is the whole window. No window keeps the last.
pub(crate) fn size_world_view(
    windows: Query<&Window, With<PrimaryWindow>>,
    script: Option<NonSend<UiScript>>,
    mut seat: ResMut<WorldFrameSeat>,
    mut view: ResMut<WorldViewRect>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    let info = window_info(window);
    let laid = script.as_deref().and_then(UiScript::world_frame_rect);
    let rect = match laid {
        None => WorldRect::whole(&info),
        Some(laid) => {
            let last = seat.0.get_for(script.as_deref());
            let now = on_screen(laid);
            *last = now.or(*last);
            let rect = WorldRect::new(&info, last.unwrap_or_default());
            if now.is_some() {
                rect
            } else {
                rect.unlaid()
            }
        }
    };
    // Compare first: a rect at rest is not marked changed.
    if view.0 != Some(rect) {
        view.0 = Some(rect);
    }
}

/// `laid` in fractions of its screen, y down (`0x47c020` at `0x4f5b89`, `0x4f5bb5`).
fn on_screen(laid: WorldFrameRect) -> Option<Rect> {
    let (rect, screen) = (laid.rect?, laid.screen);
    let (w, h) = (screen.right - screen.left, screen.top - screen.bottom);
    // A literal: `Rect::new` would turn a turned-round frame's corners back.
    Some(Rect {
        min: Vec2::new((rect.left - screen.left) / w, (screen.top - rect.top) / h),
        max: Vec2::new(
            (rect.right - screen.left) / w,
            (screen.top - rect.bottom) / h,
        ),
    })
}
