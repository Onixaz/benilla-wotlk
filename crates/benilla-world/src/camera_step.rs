//! The camera step: each camera's target size, fitted lens, clip matrix and frustum, set by the
//! step that makes or moves it, in place of Bevy's one pass over every camera.
//!
//! The world camera takes its lens and view in the world update, right behind its own update
//! (`0x5fe880` at `0x4fa812`, after `0x607b00` at `0x4fa7bc`): [`set_world_camera`]. Its target's
//! size follows where the world render sets its viewport, ahead of the scene (`0x681f60` at
//! `0x4f905a`, the scene `0x77eff0` at `0x4f909f`): the program that owns the target sets it in
//! Bevy's [`CameraUpdateSystems`]. A camera over the whole window follows it there too
//! ([`FullWindowView`]), a spawned one is whole on the frame it spawns ([`set_spawned_camera`]),
//! and every other writer calls [`set_camera`].

use bevy::camera::primitives::Frustum;
use bevy::camera::{Camera, CameraUpdateSystems, Projection, RenderTarget, RenderTargetInfo};
use bevy::prelude::*;
use bevy::window::PrimaryWindow;

use crate::view::{CameraPoseSet, ViewDistance, WorldCamera};

/// The size and scale the world draws at this frame, which the lens takes its aspect from
/// (`0x607cfe`-`0x607d17`), set ahead of [`set_world_camera`]: the whole window's. The reference
/// passes the world frame's own laid-out rect (`[frame+0x320]` at `0x4fa800`), which nothing here
/// reads. `None`, the size of the camera's own target now.
#[derive(Resource, Default, Clone, Debug)]
pub struct WorldViewSize(pub Option<RenderTargetInfo>);

/// A camera drawn over the whole window: [`set_window_views`] keeps it at the window's size.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct FullWindowView;

/// A window's size, as a camera on it takes it.
pub fn window_info(window: &Window) -> RenderTargetInfo {
    RenderTargetInfo {
        physical_size: window.physical_size(),
        scale_factor: window.resolution.scale_factor(),
    }
}

/// A target's size now: the primary `window`'s, an image's, or the size it names; `None` while its
/// image is not there.
pub fn target_info(
    target: &RenderTarget,
    window: Option<&Window>,
    images: &Assets<Image>,
) -> Option<RenderTargetInfo> {
    match target {
        RenderTarget::Window(_) => window.map(window_info),
        RenderTarget::Image(image) => images.get(&image.handle).map(|i| RenderTargetInfo {
            physical_size: i.size(),
            scale_factor: image.scale_factor,
        }),
        RenderTarget::None { size } => Some(RenderTargetInfo {
            physical_size: *size,
            scale_factor: 1.0,
        }),
        // benilla makes no manual texture view.
        RenderTarget::TextureView(_) => None,
    }
}

/// [`target_info`] on a `World`, for `view`'s own target.
pub fn target_in(world: &mut World, view: Entity) -> Option<RenderTargetInfo> {
    let window = world
        .query_filtered::<&Window, With<PrimaryWindow>>()
        .single(world)
        .ok();
    let images = world.get_resource::<Assets<Image>>()?;
    target_info(world.get::<RenderTarget>(view)?, window, images)
}

/// Whether two target sizes are the same.
pub fn same_target(a: Option<&RenderTargetInfo>, b: Option<&RenderTargetInfo>) -> bool {
    let of = |t: &RenderTargetInfo| (t.physical_size, t.scale_factor);
    a.map(of) == b.map(of)
}

/// One camera set off its lens, viewport and pose: the target's size taken (`target`, `None` to
/// keep the one it has), the viewport clamped to it, the lens fitted to the viewport
/// (`0x607d17`, `0x607d39`), its clip matrix (`0x607d56`) and the frustum of both at `global`.
/// A perspective lens clips at its near plane, square to the view (`0x6bf370` takes the near).
pub fn set_camera(
    camera: &mut Camera,
    lens: &mut Projection,
    global: &GlobalTransform,
    frustum: &mut Frustum,
    target: Option<RenderTargetInfo>,
) {
    if let Projection::Perspective(p) = lens {
        // Bevy clips at this plane, not at `near`, wherever the two differ.
        p.near_clip_plane = Vec4::new(0.0, 0.0, -1.0, -p.near);
    }
    if let Some(info) = target {
        camera.computed.target_info = Some(info);
    }
    if let Some(size) = camera.physical_target_size() {
        if let Some(viewport) = &mut camera.viewport {
            viewport.clamp_to_size(size);
        }
        if let Some(size) = camera
            .logical_viewport_size()
            .filter(|s| s.x != 0.0 && s.y != 0.0)
        {
            lens.update(size.x, size.y);
            camera.computed.clip_from_view = match &camera.sub_camera_view {
                Some(sub) => lens.get_clip_from_view_for_sub(sub),
                None => lens.get_clip_from_view(),
            };
        }
    }
    camera.computed.old_viewport_size = camera.viewport.as_ref().map(|v| v.physical_size);
    camera.computed.old_sub_camera_view = camera.sub_camera_view;
    *frustum = lens.compute_frustum(global);
}

/// [`set_camera`] each frame, marking changed only what it changed.
pub fn keep_camera(
    camera: &mut Mut<Camera>,
    lens: &mut Mut<Projection>,
    global: &GlobalTransform,
    frustum: &mut Mut<Frustum>,
    target: Option<RenderTargetInfo>,
) {
    let set = refit(camera, lens, global, frustum, target);
    if !same_camera(camera, &set) {
        **camera = set;
    }
}

/// [`set_camera`] with the camera's own values returned: the lens and the frustum written, and
/// marked changed only where they changed.
fn refit(
    camera: &Camera,
    lens: &mut Mut<Projection>,
    global: &GlobalTransform,
    frustum: &mut Mut<Frustum>,
    target: Option<RenderTargetInfo>,
) -> Camera {
    let mut set = camera.clone();
    let mut planes = **frustum;
    let was = lens.get_clip_from_view();
    set_camera(
        &mut set,
        lens.bypass_change_detection(),
        global,
        &mut planes,
        target,
    );
    if lens.get_clip_from_view() != was {
        lens.set_changed();
    }
    let of = |f: &Frustum| f.half_spaces.map(|h| h.normal_d());
    if of(frustum) != of(&planes) {
        **frustum = planes;
    }
    set
}

/// Whether two states of one camera hold the same viewport and derived values.
fn same_camera(a: &Camera, b: &Camera) -> bool {
    let viewport = |c: &Camera| {
        c.viewport
            .as_ref()
            .map(|v| (v.physical_position, v.physical_size))
    };
    viewport(a) == viewport(b)
        && a.computed.clip_from_view == b.computed.clip_from_view
        && a.computed.old_viewport_size == b.computed.old_viewport_size
        && a.computed.old_sub_camera_view == b.computed.old_sub_camera_view
        && same_target(
            a.computed.target_info.as_ref(),
            b.computed.target_info.as_ref(),
        )
}

/// A camera whole: what [`set_camera`] reads and writes, with its own pose.
type CameraNode = (
    &'static mut Camera,
    &'static mut Projection,
    &'static Transform,
    &'static mut GlobalTransform,
    &'static mut Frustum,
    &'static RenderTarget,
    Has<ChildOf>,
);

/// The world camera's lens and view (`0x607cb0`), behind the camera's own update: the live
/// `nearclip` on it (`0x607b1f`; the far plane is not stamped, ours is [`crate::view::CAM_FAR`]),
/// the lens fitted to the world's size ([`WorldViewSize`]), its clip matrix, a root camera's pose
/// (`0x607dbf`; a parented one keeps Bevy's propagated pose) and its frustum. Its target's size
/// stays the render's to set.
pub fn set_world_camera(
    view: Res<ViewDistance>,
    size: Res<WorldViewSize>,
    windows: Query<&Window, With<PrimaryWindow>>,
    images: Res<Assets<Image>>,
    mut cams: Query<CameraNode, With<WorldCamera>>,
) {
    for (mut camera, mut lens, local, mut global, mut frustum, target, parented) in &mut cams {
        if !parented {
            global.set_if_neq(GlobalTransform::from(*local));
        }
        if matches!(&*lens, Projection::Perspective(p) if p.near != view.nearclip) {
            if let Projection::Perspective(p) = &mut *lens {
                p.near = view.nearclip;
            }
        }
        let size = size
            .0
            .clone()
            .or_else(|| target_info(target, windows.single().ok(), &images));
        let fitted = refit(&camera, &mut lens, &global, &mut frustum, size);
        if camera.computed.clip_from_view != fitted.computed.clip_from_view {
            camera.computed.clip_from_view = fitted.computed.clip_from_view;
        }
    }
}

/// The camera as a pick unprojects through it (`0x4f9da0`): its lens set again (`0x5fe880` at
/// `0x4f9e76`) to `size`, the whole window's now, so a pick ahead of the world update reads this
/// frame's window and field of view. `None`, with no window, keeps the camera's own size.
pub fn pick_camera(camera: &Camera, lens: &Projection, size: Option<RenderTargetInfo>) -> Camera {
    let (mut camera, mut lens) = (camera.clone(), lens.clone());
    set_camera(
        &mut camera,
        &mut lens,
        &GlobalTransform::IDENTITY,
        &mut Frustum::default(),
        size,
    );
    camera
}

/// The cameras over the whole window at its size, the UI's among them, whose projection 12340 sets
/// at the head of its layer's render (`0x4bee60` at `0x495431`).
pub fn set_window_views(
    windows: Query<&Window, With<PrimaryWindow>>,
    mut views: Query<
        (&mut Camera, &mut Projection, &GlobalTransform, &mut Frustum),
        With<FullWindowView>,
    >,
) {
    let target = windows.single().ok().map(window_info);
    for (mut camera, mut lens, global, mut frustum) in &mut views {
        keep_camera(&mut camera, &mut lens, global, &mut frustum, target.clone());
    }
}

/// A camera whole as it is spawned: its target's size, lens, clip matrix, pose and frustum are
/// there for a draw or a cull of the same frame, whether or not a later step moves it.
fn set_spawned_camera(
    spawned: On<Add, Camera>,
    windows: Query<&Window, With<PrimaryWindow>>,
    images: Res<Assets<Image>>,
    mut cams: Query<CameraNode>,
) {
    let Ok((mut camera, mut lens, local, mut global, mut frustum, target, parented)) =
        cams.get_mut(spawned.entity)
    else {
        return;
    };
    if !parented {
        *global = GlobalTransform::from(*local);
    }
    let info = target_info(target, windows.single().ok(), &images);
    set_camera(&mut camera, &mut lens, &global, &mut frustum, info);
}

/// Installs the world camera's step, the whole-window cameras' and the spawned cameras'.
pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<WorldViewSize>()
        .add_observer(set_spawned_camera)
        .add_systems(Update, set_world_camera.in_set(CameraPoseSet))
        .add_systems(PostUpdate, set_window_views.in_set(CameraUpdateSystems));
}

#[cfg(test)]
mod tests;
