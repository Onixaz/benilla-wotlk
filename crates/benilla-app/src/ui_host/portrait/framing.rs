//! Booth camera placement. Both families use the model's own authored camera and fit nothing:
//!
//! - [`frame`]: a round portrait, `cameraLookup[0]` verbatim, else the client's whole-body view.
//! - [`body_frame`]: a `<PlayerModel>` pane, `cameraLookup[1]` verbatim, else the client's fixed
//!   rig.

use bevy::camera::{CameraProjection, Projection, SubCameraView};
use bevy::math::Vec3A;
use bevy::prelude::*;

/// Vertical FOV (radians, about 29°) a booth camera holds before its first bake aims it.
pub(super) const PORTRAIT_FOV: f32 = 0.5;

/// The aspect the client's portrait bake feeds its projection: exactly 1.0 on every screen, so
/// `fovy = fov/√2`. The reference builds it as `(G44/G48)·(H/W)`, where `G44/G48` is the live
/// screen aspect, so the two cancel; the bake viewport is a square 64×64 box. The "fov × 0.6"
/// figure is the 4/3 value, which the bake never uses.
pub(super) const PORTRAIT_ASPECT: f32 = 1.0;

/// A camera record's diagonal fov to the vertical opening at `aspect`: `fov/√(a²+1)`, the client's
/// projection relation. `aspect` is the same one that sets the squeeze, never a second number:
/// [`PORTRAIT_ASPECT`] for the round bake, the pane's own rect for a `<PlayerModel>`.
pub(super) fn diag_to_vert(fov: f32, aspect: f32) -> f32 {
    fov / (aspect * aspect + 1.0).sqrt()
}

/// The authored aspect of every 1.12 glue composition, 4/3: the Lua screen is `768a × 768`
/// (`GetScreenWidth`, `GetScreenHeight`), so the design space is 1024×768.
pub(super) use benilla_formats::{ArtExtent, GLUE_AUTHORED_ASPECT};

/// The glue scene's vertical opening angle.
///
/// The reference's glue `<ModelFFX>` fills the screen, so its projection's aspect is the display's
/// and the diagonal angle is the invariant: `0.600·fov` at 4:3, `0.492·fov` at 16:9, `0.386·fov` at
/// 21:9, where the character's head and feet leave the frame.
///
/// Deviation: the authored 4:3 box is held instead, because the reference's diagonal law crops
/// the character on wide panels and the GlueXML chrome holds its height at every width. From 4/3
/// up the vertical opening holds and the width grows up to [`GLUE_BOX_ASPECT`], then the width
/// holds and the vertical closes down to [`glue_zoom_floor`], the reference's own 16:9 opening;
/// past that the scene is pillarboxed ([`glue_box_aspect`]). No scene's art is drawn wider than
/// about 3:2. Below 4/3 the authored horizontal extent holds and the view opens upward, up to the
/// art's `half_h` but never inside the authored box. Continuous at 4/3, where both legs give
/// `0.6·fov`. A `<PlayerModel>` pane is not the window and keeps its verbatim crop.
///
/// The Deviation is the pane-less scene's alone. Under the stock screens `GlueParent` caps
/// every glue screen at 16:9 (`GlueParent.lua:78-84`), so the crop it answers cannot arise, and
/// the scene is framed as the reference frames it ([`stock_pane_view`]).
pub(super) fn glue_scene_framing(fov: f32, window_aspect: f32, art: Option<ArtExtent>) -> f32 {
    let authored = diag_to_vert(fov, GLUE_AUTHORED_ASPECT);
    if window_aspect <= 0.0 {
        return authored; // a degenerate (mid-resize) window: the authored opening, finite
    }
    let t0 = (authored * 0.5).tan(); // the authored vertical half-extent
    let h0 = t0 * GLUE_AUTHORED_ASPECT; // …and horizontal
    if window_aspect >= GLUE_AUTHORED_ASPECT {
        // Hor+ up to the box's width, then the vertical closes to the 16:9 floor; wider still is
        // boxed by `glue_box_aspect`.
        let floor = glue_zoom_floor(fov);
        let half_w = (t0 * window_aspect).min(GLUE_BOX_ASPECT * floor);
        2.0 * (half_w / window_aspect).max(floor).atan()
    } else {
        // Hold the authored half-width and open upward to the art's edge; past it the sides crop,
        // so no floor and no bars.
        let ceiling = art.map_or(f32::INFINITY, |a| a.half_h.max(t0));
        2.0 * (h0 / window_aspect).min(ceiling).atan()
    }
}

/// A stock glue `ModelFFX` pane's view of its scene, in the booth's window-sized target.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct PaneView {
    /// The viewport, the pane's rect in physical pixels.
    pub(super) position: UVec2,
    pub(super) size: UVec2,
    /// The projection's aspect, the viewport's `w/h`, which also turns the camera record's diagonal
    /// fov into the vertical opening ([`diag_to_vert`]).
    pub(super) aspect: f32,
}

/// The view of a stock pane whose rect is `pane`, `[left, right, top, bottom]` as fractions of a
/// `full_w`×`full_h` window from its top-left: the scene fills the pane at the pane's own aspect,
/// with no box of its own. `None` for an empty rect.
pub(super) fn stock_pane_view(full_w: u32, full_h: u32, pane: [f32; 4]) -> Option<PaneView> {
    let [l, r, t, b] = pane;
    let px = |f: f32, full: u32| (f.clamp(0.0, 1.0) * full as f32).round() as u32;
    let (x0, x1) = (px(l, full_w), px(r, full_w));
    let (y0, y1) = (px(t, full_h), px(b, full_h));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let size = UVec2::new(x1 - x0, y1 - y0);
    Some(PaneView {
        position: UVec2::new(x0, y0),
        size,
        aspect: size.x as f32 / size.y as f32,
    })
}

/// The pillarbox aspect for a window: `Some(GLUE_BOX_ASPECT)` when the window is wider, else
/// `None`. It depends on the window alone, so the booth viewport holds still when the selected
/// race changes the stage.
pub(crate) fn glue_box_aspect(window_aspect: f32) -> Option<f32> {
    (window_aspect > GLUE_BOX_ASPECT).then_some(GLUE_BOX_ASPECT)
}

/// The one glue frame, 1.672:1: the max over the seven shipped scenes of authored 4:3 half-width
/// over the [`glue_zoom_floor`], so no scene's authored composition is cropped (`UI_MainMenu`, 86°,
/// sits exactly on it). Pinned by [`tests::the_glue_frame_is_the_narrowest_box_no_scene_pays_for`].
pub(super) const GLUE_BOX_ASPECT: f32 = 1.672_042_7;

/// 16:9, the panel whose reference framing is the glue zoom floor.
pub(super) const REFERENCE_PANEL: f32 = 16.0 / 9.0;

/// The vertical half-extent (tan units) a glue scene is never framed tighter than: the
/// reference's opening at [`REFERENCE_PANEL`].
pub(super) fn glue_zoom_floor(fov: f32) -> f32 {
    (diag_to_vert(fov, REFERENCE_PANEL) * 0.5).tan()
}

/// The pillarbox in physical pixels, `(x, width)` of the centred box, the booth viewport's
/// (`super::glue_booth::pillarbox_glue_scene`).
pub(crate) fn glue_box_physical(
    full_w: u32,
    full_h: u32,
    viewport_aspect: Option<f32>,
) -> Option<(u32, u32)> {
    let aspect = viewport_aspect?;
    let (full_w, full_h) = (full_w.max(1), full_h.max(1));
    // A NaN or negative aspect saturates to 0 through `as u32` and clamps to 1, never a panic.
    let box_w = ((full_h as f32 * aspect).round() as u32).clamp(1, full_w);
    Some(((full_w - box_w) / 2, box_w))
}

/// The client's portrait and model projection: a diagonal-FOV perspective with half-angle
/// `θ = (fov/2)/√(aspect²+1)`, `m11 = 1/tan θ`, `m00 = m11/aspect`.
///
/// One `aspect` sets both the squeeze and the crop, as in the reference: 1.0 for the round portrait
/// ([`PORTRAIT_ASPECT`]), the pane's width÷height for a model pane (318×224 gives 0.576·fov). A
/// custom [`CameraProjection`] because Bevy re-derives `aspect_ratio` from the square render target
/// on every write; `update` is a no-op, as the client's bake emits the same matrix at any window
/// size.
#[derive(Debug, Clone)]
pub(crate) struct WowPortraitProjection {
    /// The M2 record's fov (radians), a diagonal angle, not fovy.
    pub(super) fov: f32,
    pub(super) near: f32,
    pub(super) far: f32,
    /// The projection's one aspect: the squeeze (`m00 = m11/aspect`) and the crop
    /// (`fovy = fov/√(aspect²+1)`). It must be the destination's aspect, because the booth's square
    /// target is stretched by the UI onto that rect.
    pub(super) aspect: f32,
}

impl WowPortraitProjection {
    /// Full vertical opening angle, `2θ`: the reference's projection has `tan(fovy/2) = tan θ`
    /// exactly.
    fn fovy(&self) -> f32 {
        diag_to_vert(self.fov, self.aspect)
    }
}

impl CameraProjection for WowPortraitProjection {
    fn get_clip_from_view(&self) -> Mat4 {
        // The client's matrix with Bevy's reverse-z infinite depth; the record's far (27.8 on
        // HumanMale) never clips a model-local portrait.
        Mat4::perspective_infinite_reverse_rh(self.fovy(), self.aspect, self.near)
    }

    fn get_clip_from_view_for_sub(&self, _sub_view: &SubCameraView) -> Mat4 {
        self.get_clip_from_view() // the booth never renders sub-camera views
    }

    fn update(&mut self, _width: f32, _height: f32) {} // target-size independent, as in the client

    fn far(&self) -> f32 {
        self.far
    }

    fn get_frustum_corners(&self, z_near: f32, z_far: f32) -> [Vec3A; 8] {
        // PerspectiveProjection's corner layout at our fovy and aspect; corners that disagree with
        // the matrix would cull models that render.
        let tan_half_fovy = (self.fovy() * 0.5).tan();
        let a = z_near.abs() * tan_half_fovy;
        let b = z_far.abs() * tan_half_fovy;
        let (ax, bx) = (a * self.aspect, b * self.aspect);
        [
            Vec3A::new(ax, -a, z_near),  // bottom right
            Vec3A::new(ax, a, z_near),   // top right
            Vec3A::new(-ax, a, z_near),  // top left
            Vec3A::new(-ax, -a, z_near), // bottom left
            Vec3A::new(bx, -b, z_far),   // bottom right
            Vec3A::new(bx, b, z_far),    // top right
            Vec3A::new(-bx, b, z_far),   // top left
            Vec3A::new(-bx, -b, z_far),  // bottom left
        ]
    }
}

/// A display id's framing inputs ([`Creatures::display_anchors`]), model-local at scale 1: the
/// reference bakes with the root scale reset.
pub(crate) struct PortraitAnchors {
    /// The round portrait's authored camera, `cameraLookup[0]`; `None` frames [`Self::stand_sphere`].
    pub(crate) camera: Option<benilla_assets::PortraitCamera>,
    /// The portrait camera is listed but was rejected ([`frame`]).
    pub(crate) camera_rejected: bool,
    /// The body pane's authored camera, `cameraLookup[1]`; `None` uses [`body_frame`]'s fixed rig.
    pub(crate) pane_camera: Option<benilla_assets::PortraitCamera>,
    /// The MD20 header bbox centre, the fixed pane camera's look-at target.
    pub(crate) bbox_center: Vec3,
    /// The Stand sequence's bounding sphere, `(centre, radius)`; zero for a model with no sequence,
    /// as `0x82d11d` leaves it.
    pub(crate) stand_sphere: (Vec3, f32),
}

/// A bone's bind-pose position in Bevy space: the rest skeleton is pure translations, so summing
/// the parent chain gives the pivot. `None` for a malformed or cyclic skeleton.
fn bind_bone_global(skeleton: &benilla_assets::ModelSkeleton, bone: u16) -> Option<Vec3> {
    let mut pos = Vec3::ZERO;
    let mut idx = usize::from(bone);
    for _ in 0..=skeleton.joints.len() {
        let j = skeleton.joints.get(idx)?;
        pos += j.local_translation;
        match usize::try_from(j.parent) {
            Ok(p) => idx = p,
            Err(_) => return Some(pos), // -1 = root reached
        }
    }
    None
}

/// A model attachment's bind-pose position in Bevy model space (bone pivot plus offset); a glue
/// scene's attachment 0 is the stage spot on camera 0's axis where the character stands.
pub(crate) fn attachment_point(
    skeleton: &benilla_assets::ModelSkeleton,
    attachments: &[benilla_assets::ModelAttachment],
    id: u16,
) -> Option<Vec3> {
    let a = attachments.iter().find(|a| a.id == id)?;
    Some(bind_bone_global(skeleton, a.bone)? + a.offset)
}

/// The camera-less portrait's diagonal fov, the literal at `0xa2419c`.
const WHOLE_BODY_FOV: f32 = 1.57;
/// Its standoff in Stand sphere radii, the literal at `0xa241a0`.
const WHOLE_BODY_RADII: f32 = 1.7;

/// The projection a portrait with a rejected camera is baked through. The reference sets neither
/// view nor projection for one (`0x4bf0c0` returns on a null camera), so the interface's stay:
/// orthographic, one yard square from the model's origin, WoW `+X` right and `+Y` up, seen from
/// above. Its near is 500 and its far -500, so the *lowest* surface wins the depth test.
#[derive(Clone, Copy, Debug)]
struct LeftoverUiProjection;

impl LeftoverUiProjection {
    const DEPTH: f32 = 500.0;

    fn transform() -> Transform {
        let bevy = benilla_assets::coords::wow_to_bevy;
        Transform::from_translation(bevy([0.0, 0.0, Self::DEPTH]))
            .looking_to(bevy([0.0, 0.0, -1.0]), bevy([0.0, 1.0, 0.0]))
    }
}

impl CameraProjection for LeftoverUiProjection {
    fn get_clip_from_view(&self) -> Mat4 {
        // Bevy keeps the greater depth, and this one grows away from the eye.
        Mat4::orthographic_rh(0.0, 1.0, 0.0, 1.0, 0.0, 2.0 * Self::DEPTH)
    }

    fn get_clip_from_view_for_sub(&self, _sub_view: &SubCameraView) -> Mat4 {
        self.get_clip_from_view()
    }

    fn update(&mut self, _width: f32, _height: f32) {}

    fn far(&self) -> f32 {
        2.0 * Self::DEPTH
    }

    fn get_frustum_corners(&self, z_near: f32, z_far: f32) -> [Vec3A; 8] {
        let (n, f) = (-z_near.abs(), -z_far.abs());
        [
            Vec3A::new(1.0, 0.0, n),
            Vec3A::new(1.0, 1.0, n),
            Vec3A::new(0.0, 1.0, n),
            Vec3A::new(0.0, 0.0, n),
            Vec3A::new(1.0, 0.0, f),
            Vec3A::new(1.0, 1.0, f),
            Vec3A::new(0.0, 1.0, f),
            Vec3A::new(0.0, 0.0, f),
        ]
    }
}

/// The round portrait's camera rig (`0x619580`): the model's authored camera verbatim (`lookAt`
/// with up rolled about the view axis) through [`WowPortraitProjection`] at [`PORTRAIT_ASPECT`].
/// A model that lists no camera is seen whole, from in front of its Stand sphere (`0x619715`),
/// and one whose camera the loader rejected through [`LeftoverUiProjection`].
pub(super) fn frame(a: &PortraitAnchors) -> (Transform, Projection) {
    if a.camera_rejected {
        return (
            LeftoverUiProjection::transform(),
            Projection::custom(LeftoverUiProjection),
        );
    }
    let cam = a.camera.unwrap_or_else(|| {
        let (center, radius) = a.stand_sphere;
        benilla_assets::PortraitCamera {
            eye: center
                + benilla_assets::coords::wow_to_bevy([WHOLE_BODY_RADII * radius, 0.0, 0.0]),
            target: center,
            roll: 0.0,
            fov: WHOLE_BODY_FOV,
            near: PANE_FIXED_NEAR,
            far: PANE_FIXED_FAR,
        }
    });
    let fwd = (cam.target - cam.eye).normalize_or_zero();
    let up = Quat::from_axis_angle(fwd, cam.roll) * Vec3::Y;
    (
        Transform::from_translation(cam.eye).looking_at(cam.target, up),
        Projection::custom(WowPortraitProjection {
            fov: cam.fov,
            near: cam.near,
            far: cam.far,
            // The client's bake aspect, and our sampling region is square too.
            aspect: PORTRAIT_ASPECT,
        }),
    )
}

/// The client's renormalize-to-4:3 model-root factor, `G48·(5/3)` with `G48 = 1/√(a²+1)` and `5/3`
/// the literal, which equals `√((4/3)²+1)`: 1.0 at 4:3, 0.8171 at 16:9. `a` is `gxResolution`'s
/// width/height, or 4/3 when the `widescreen` CVar (default 1) is 0.
///
/// It only shows on the fixed-camera path: the reference publishes an authored camera through the
/// same scaled root, so there it cancels, while the fixed rig's camera is outside the model and
/// sees the geometry shrink and sit low by `(1−s)·centre.y`.
pub(super) fn pane_model_scale(display_aspect: f32) -> f32 {
    const REF: f32 = 4.0 / 3.0;
    ((REF * REF + 1.0) / (display_aspect * display_aspect + 1.0)).sqrt()
}

/// The eye (WoW model space) of the client's fixed pane camera for a model with no pane camera: the
/// literals 5.5555558 and 2.4166667, aimed at the bbox centre with no normalization, so a small
/// model renders small.
const PANE_FIXED_EYE_WOW: [f32; 3] = [200.0 / 36.0, 0.0, 87.0 / 36.0];
/// The fixed camera's diagonal fov (radians); also the fov the pipeline-warm pass compiles with.
pub(super) const PANE_FIXED_FOV: f32 = 0.5;
/// The fixed camera's clip planes, verbatim.
const PANE_FIXED_NEAR: f32 = 1.0 / 36.0;
const PANE_FIXED_FAR: f32 = 5000.0;

/// A `<PlayerModel>` pane's camera rig, the widget's own: the model's `cameraLookup[1]` (the
/// "characterinfo" camera), else the fixed rig; no fit, no bone, no normalization. Panes look
/// normalized only because each model's standoff is authored (eye x: GnomeFemale 2.16, HumanMale
/// 3.66, TaurenMale 4.43, Boar 4.86). Yaw is the caller's, on the model root, as
/// `Model:SetRotation` sets the facing; the root scale is [`pane_root_scale`]. `aspect` is the
/// pane's width÷height.
pub(super) fn body_frame(a: &PortraitAnchors, aspect: f32) -> (Transform, Projection) {
    let cam = pane_camera(a);
    // `lookAt` with up rolled about the view axis; every 1.12 camera's roll track is one zero key.
    let fwd = (cam.target - cam.eye).normalize_or_zero();
    let up = Quat::from_axis_angle(fwd, cam.roll) * Vec3::Y;
    (
        Transform::from_translation(cam.eye).looking_at(cam.target, up),
        Projection::custom(pane_projection(&cam, aspect)),
    )
}

/// The body pane's model-root scale, separate from [`body_frame`] because a window resize
/// re-latches it without a re-bake. 1.0 with an authored camera, where [`pane_model_scale`]
/// cancels.
pub(super) fn pane_root_scale(a: &PortraitAnchors, display_aspect: f32) -> f32 {
    if a.pane_camera.is_some() {
        1.0
    } else {
        pane_model_scale(display_aspect)
    }
}

/// The camera a body pane renders through: authored `cameraLookup[1]`, else the fixed rig.
pub(super) fn pane_camera(a: &PortraitAnchors) -> benilla_assets::PortraitCamera {
    a.pane_camera.unwrap_or(benilla_assets::PortraitCamera {
        eye: benilla_assets::coords::wow_to_bevy(PANE_FIXED_EYE_WOW),
        target: a.bbox_center,
        roll: 0.0,
        fov: PANE_FIXED_FOV,
        near: PANE_FIXED_NEAR,
        far: PANE_FIXED_FAR,
    })
}

/// A pane camera's projection: the record's scalars at the pane's own aspect, not the bake's 1.0.
/// Both paths build the same projection, but the widget passes the frame's cached layout rect, so
/// `aspect = (W/H)·(a/a_screen)`, which is `W/H` in every state the client reaches; the rect's
/// unscaling serves the viewport only.
pub(crate) fn pane_projection(
    cam: &benilla_assets::PortraitCamera,
    aspect: f32,
) -> WowPortraitProjection {
    WowPortraitProjection {
        fov: cam.fov,
        near: cam.near,
        far: cam.far,
        aspect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::primitives::Sphere;

    /// Perspective-divided clip-space XY of a model-local point through a rig.
    fn ndc(transform: &Transform, proj: &WowPortraitProjection, p: Vec3) -> Vec2 {
        let clip = proj.get_clip_from_view() * transform.to_matrix().inverse() * p.extend(1.0);
        Vec2::new(clip.x / clip.w, clip.y / clip.w)
    }

    fn ndc_y(transform: &Transform, proj: &WowPortraitProjection, p: Vec3) -> f32 {
        ndc(transform, proj, p).y
    }

    /// An M2 camera record from WoW-space eye and target.
    fn cam(eye_wow: [f32; 3], target_wow: [f32; 3], fov: f32) -> benilla_assets::PortraitCamera {
        benilla_assets::PortraitCamera {
            eye: benilla_assets::coords::wow_to_bevy(eye_wow),
            target: benilla_assets::coords::wow_to_bevy(target_wow),
            roll: 0.0,
            fov,
            near: 0.222_222,
            far: 27.777_8,
        }
    }

    fn anchors_with(
        pane_camera: Option<benilla_assets::PortraitCamera>,
        bbox_center: Vec3,
    ) -> PortraitAnchors {
        PortraitAnchors {
            // The portrait's fields are populated so a pane rig that reads them fails these tests.
            camera: Some(cam(
                [0.6335, -0.3879, 1.8867],
                [0.0627, 0.0343, 1.8636],
                0.785,
            )),
            camera_rejected: false,
            pane_camera,
            bbox_center,
            stand_sphere: (Vec3::new(0.0, 0.95, 0.0), 1.2),
        }
    }

    #[test]
    fn a_pane_takes_the_models_own_camera_untouched() {
        // HumanMale's `cameras[1]`, measured off the shipped file.
        let human = cam([3.6585, 0.0338, 0.9227], [-0.3644, 0.0291, 0.9873], 0.97991);
        for &aspect in &[1.0_f32, 318.0 / 224.0, 233.0 / 224.0, 316.0 / 351.0] {
            let (transform, projection) =
                body_frame(&anchors_with(Some(human), Vec3::ZERO), aspect);
            assert!(
                transform.translation.distance(human.eye) < 1e-5,
                "eye moved: {:?} vs {:?}",
                transform.translation,
                human.eye
            );
            let want = (human.target - human.eye).normalize();
            assert!(
                transform.forward().dot(want) > 0.9999,
                "not aimed at the record's target (dot {})",
                transform.forward().dot(want)
            );
            // Compared as the clip matrix, which is what a wrong field would move.
            let want = pane_projection(&human, aspect);
            assert_eq!(
                (want.fov, want.near, want.far),
                (human.fov, human.near, human.far)
            );
            assert_eq!(want.aspect, aspect);
            assert_eq!(
                projection.get_clip_from_view(),
                want.get_clip_from_view(),
                "the rig's projection is not the record's"
            );
        }
    }

    /// Measured as the on-screen span of one model yard at the subject.
    #[test]
    fn a_pane_is_not_normalized_across_models() {
        let aspect = 318.0 / 224.0; // the pet pane
        let bodies = [
            // (name, cameras[1] eye, target, fov, the model's own standing height)
            ("GnomeFemale", [2.1591_f32, 0.0, 0.6136], 0.6136, 0.85_f32),
            ("HumanMale", [3.6585, 0.0338, 0.9227], 0.9227, 1.85),
            ("TaurenMale", [4.4317, -0.0213, 1.0861], 1.0861, 2.60),
        ];
        let mut apparent = Vec::new();
        for (name, eye, target_z, _height) in bodies {
            let c = cam(eye, [-0.2, 0.0, target_z], 0.9);
            let (transform, _) = body_frame(&anchors_with(Some(c), Vec3::ZERO), aspect);
            let proj = WowPortraitProjection {
                fov: c.fov,
                near: c.near,
                far: c.far,
                aspect,
            };
            // One yard of height at the subject's own standing point.
            let base = Vec3::new(0.0, c.target.y, 0.0);
            let span =
                (ndc_y(&transform, &proj, base + Vec3::Y) - ndc_y(&transform, &proj, base)).abs();
            apparent.push((name, span));
        }
        // A yard subtends less of the frame the further out the authored camera stands.
        for w in apparent.windows(2) {
            assert!(
                w[0].1 > w[1].1,
                "{} should show a yard larger than {} ({} vs {})",
                w[0].0,
                w[1].0,
                w[0].1,
                w[1].1
            );
        }
    }

    /// `0x619715`: the eye is 1.7 Stand radii in front of the sphere's centre, on its level.
    #[test]
    fn a_camera_less_portrait_shows_the_whole_stand_sphere() {
        let mut a = anchors_with(None, Vec3::ZERO);
        a.camera = None;
        let (transform, projection) = frame(&a);
        // Models face WoW +X, which is Bevy -Z.
        assert!(
            transform
                .translation
                .distance(Vec3::new(0.0, 0.95, -1.7 * 1.2))
                < 1e-5
        );
        assert!(transform.forward().dot(Vec3::Z) > 0.9999);
        let want = WowPortraitProjection {
            fov: 1.57,
            near: 1.0 / 36.0,
            far: 5000.0,
            aspect: 1.0,
        };
        assert_eq!(projection.get_clip_from_view(), want.get_clip_from_view());

        // A sequence with zero bounds, as some effect models have, still gives a finite view.
        a.stand_sphere = (Vec3::ZERO, 0.0);
        assert!(frame(&a).0.is_finite());
    }

    /// The interface's view: a yard square at the origin, `+X` right, `+Y` up, the lowest in front.
    #[test]
    fn a_rejected_portrait_camera_leaves_the_interfaces_view() {
        let mut a = anchors_with(None, Vec3::ZERO);
        a.camera = None;
        a.camera_rejected = true;
        let (transform, projection) = frame(&a);
        let clip = projection.get_clip_from_view() * transform.to_matrix().inverse();
        let at = |p: [f32; 3]| clip.project_point3(benilla_assets::coords::wow_to_bevy(p));
        let near = |a: Vec2, b: Vec2| a.distance(b) < 1e-4;
        assert!(near(at([0.0, 0.0, 0.0]).xy(), Vec2::new(-1.0, -1.0)));
        assert!(near(at([1.0, 0.0, 0.0]).xy(), Vec2::new(1.0, -1.0)));
        assert!(near(at([0.0, 1.0, 0.0]).xy(), Vec2::new(-1.0, 1.0)));
        let (low, high) = (at([0.5, 0.5, 0.2]).z, at([0.5, 0.5, 1.5]).z);
        assert!((0.0..=1.0).contains(&low) && (0.0..=1.0).contains(&high));
        assert!(low > high, "Bevy keeps the greater depth: {low} vs {high}");

        // Bevy culls by the frustum it derives from the same matrix.
        let frustum = projection.compute_frustum(&GlobalTransform::from(transform));
        let seen = |p: [f32; 3]| {
            let center = Vec3A::from(benilla_assets::coords::wow_to_bevy(p));
            frustum.intersects_sphere(
                &Sphere {
                    center,
                    radius: 0.1,
                },
                true,
            )
        };
        assert!(seen([0.5, 0.5, 0.0]) && seen([0.5, 0.5, 5.0]) && seen([0.5, 0.5, -5.0]));
        assert!(!seen([-0.5, 0.5, 0.0]) && !seen([0.5, 1.5, 0.0]));
    }

    /// Only the look-at target moves with the model; the eye stays put.
    #[test]
    fn a_camera_less_model_gets_the_clients_fixed_rig() {
        let want_eye = Vec3::new(0.0, 87.0 / 36.0, -200.0 / 36.0);
        let mut eyes = Vec::new();
        for centre in [
            Vec3::ZERO,
            Vec3::new(0.0, 0.44, 0.0),
            Vec3::new(0.1, 1.3, 0.0),
        ] {
            let (transform, projection) = body_frame(&anchors_with(None, centre), 318.0 / 224.0);
            assert!(
                transform.translation.distance(want_eye) < 1e-4,
                "fixed eye drifted: {:?}",
                transform.translation
            );
            let want = (centre - want_eye).normalize();
            assert!(
                transform.forward().dot(want) > 0.9999,
                "the fixed camera must look at the bbox centre"
            );
            let fixed = pane_camera(&anchors_with(None, centre));
            assert_eq!(fixed.fov, PANE_FIXED_FOV);
            assert!((fixed.near - 1.0 / 36.0).abs() < 1e-6 && fixed.far == 5000.0);
            assert_eq!(
                projection.get_clip_from_view(),
                pane_projection(&fixed, 318.0 / 224.0).get_clip_from_view()
            );
            eyes.push(transform.translation);
        }
        assert!(
            eyes.windows(2).all(|w| w[0] == w[1]),
            "the fallback camera is FIXED — the model's size must not move it"
        );
    }

    #[test]
    fn the_model_root_renormalizes_to_four_thirds() {
        let close = |a: f32, b: f32| (a - b).abs() < 1e-5;
        assert!(
            close(pane_model_scale(4.0 / 3.0), 1.0),
            "the reference aspect"
        );
        assert!(close(pane_model_scale(16.0 / 10.0), 0.883_332));
        assert!(close(pane_model_scale(16.0 / 9.0), 0.817_102));
        assert!(close(pane_model_scale(5.0 / 4.0), 1.041_158));
    }

    #[test]
    fn the_root_factor_applies_only_where_it_does_not_cancel() {
        let human = cam([3.6585, 0.0338, 0.9227], [-0.3644, 0.0291, 0.9873], 0.97991);
        for &a in &[4.0 / 3.0, 16.0 / 9.0, 16.0 / 10.0, 5.0 / 4.0] {
            assert_eq!(
                pane_root_scale(&anchors_with(Some(human), Vec3::ZERO), a),
                1.0,
                "an authored camera cancels the factor at aspect {a}"
            );
            assert_eq!(
                pane_root_scale(&anchors_with(None, Vec3::new(0.0, 0.62, 0.0)), a),
                pane_model_scale(a),
                "the fixed fallback camera does not"
            );
        }
    }

    /// The pet pane (318×224), the character pane (233×224) and the round portrait (1:1).
    #[test]
    fn the_diagonal_crop_follows_the_aspect() {
        let close = |a: f32, b: f32| (a - b).abs() < 5e-4;
        assert!(close(diag_to_vert(1.0, 4.0 / 3.0), 0.6), "the 4/3 legend");
        assert!(close(diag_to_vert(1.0, 318.0 / 224.0), 0.575_86));
        assert!(close(diag_to_vert(1.0, 233.0 / 224.0), 0.693_05));
        assert!(close(
            diag_to_vert(1.0, PORTRAIT_ASPECT),
            std::f32::consts::FRAC_1_SQRT_2
        ));
    }

    /// A 3440×1440 window gets the 16:9 opening, `0.490·fov`, where the reference's law gives
    /// `0.386·fov`.
    #[test]
    fn the_glue_scene_is_never_framed_tighter_than_the_reference_at_16_9() {
        let close = |a: f32, b: f32| (a - b).abs() < 5e-4;
        let authored = diag_to_vert(1.0, GLUE_AUTHORED_ASPECT);
        assert!(
            close(authored, 0.6),
            "the authored 4:3 opening is the 0.6 legend"
        );
        // 4:3 itself: the authored opening, unboxed.
        assert!(close(
            glue_scene_framing(1.0, GLUE_AUTHORED_ASPECT, None),
            authored
        ));
        assert!(glue_box_aspect(GLUE_AUTHORED_ASPECT).is_none());
        // Between 4:3 and the frame the opening closes, monotonically, and the window still fills.
        let mut last = authored;
        for a in [1.4, 16.0 / 10.0, GLUE_BOX_ASPECT] {
            let vert = glue_scene_framing(1.0, a, None);
            assert!(vert <= last + 1e-6, "a{a}: {vert} > {last}");
            assert!(glue_box_aspect(a).is_none(), "a{a} fills the window");
            last = vert;
        }
        // At and past the frame: the reference's 16:9 opening, exactly.
        let reference_16_9 = diag_to_vert(1.0, REFERENCE_PANEL);
        assert!(close(reference_16_9, 0.490_26));
        for wide in [REFERENCE_PANEL, 3440.0 / 1440.0, 32.0 / 9.0] {
            let vert = glue_scene_framing(1.0, wide, None);
            assert!(close(vert, reference_16_9), "a{wide}: {vert}");
            assert_eq!(glue_box_aspect(wide), Some(GLUE_BOX_ASPECT));
        }
        // The reference's own opening at 3440×1440.
        assert!(close(diag_to_vert(1.0, 3440.0 / 1440.0), 0.386_14));
    }

    #[test]
    fn a_narrow_glue_window_holds_its_authored_width_instead() {
        let half_width = |vert: f32, a: f32| (vert * 0.5).tan() * a;
        let authored = half_width(
            diag_to_vert(1.0, GLUE_AUTHORED_ASPECT),
            GLUE_AUTHORED_ASPECT,
        );
        for narrow in [5.0 / 4.0, 1.0, 3.0 / 4.0] {
            let got = half_width(glue_scene_framing(1.0, narrow, None), narrow);
            assert!(
                (got - authored).abs() < 5e-4,
                "a{narrow}: authored half-width {authored} vs {got}"
            );
        }
        // A tall window sees more, never less.
        assert!(
            glue_scene_framing(1.0, 1.0, None)
                > glue_scene_framing(1.0, GLUE_AUTHORED_ASPECT, None)
        );
        // A degenerate mid-resize window must not produce a NaN fov.
        assert!(glue_scene_framing(1.0, 0.0, None).is_finite());
    }

    #[test]
    fn every_glue_scene_is_framed_in_the_same_box() {
        let close = |a: f32, b: f32| (a - b).abs() < 5e-4;
        let half_width = |vert: f32, a: f32| (vert * 0.5).tan() * a;
        // The shipped fovs span 60° to 86°; plus the unit fov.
        let deg = std::f32::consts::PI / 180.0;
        for fov in [1.0_f32, 60.0 * deg, 65.0 * deg, 80.0 * deg, 86.0 * deg] {
            let authored = diag_to_vert(fov, GLUE_AUTHORED_ASPECT);
            let t0 = (authored * 0.5).tan();
            let floor = glue_zoom_floor(fov);
            assert!(close(
                floor,
                (diag_to_vert(fov, REFERENCE_PANEL) * 0.5).tan()
            ));
            // 4:3: the authored opening, filling the window.
            assert!(close(
                glue_scene_framing(fov, GLUE_AUTHORED_ASPECT, None),
                authored
            ));
            // Between 4:3 and the frame: the width is the box's and the vertical closes.
            for a in [1.5, 1.6, GLUE_BOX_ASPECT] {
                let vert = glue_scene_framing(fov, a, None);
                assert!(
                    close(half_width(vert, a), GLUE_BOX_ASPECT * floor),
                    "fov {fov} a{a}: half-width {}",
                    half_width(vert, a)
                );
                assert!(vert < authored && vert >= 2.0 * floor.atan() - 1e-6);
            }
            // Past it: the floor holds the opening and the box is the frame.
            for a in [REFERENCE_PANEL, 3440.0 / 1440.0, 32.0 / 9.0] {
                let vert = glue_scene_framing(fov, a, None);
                assert!(
                    close((vert * 0.5).tan(), floor),
                    "fov {fov} a{a} off the floor"
                );
                assert_eq!(glue_box_aspect(a), Some(GLUE_BOX_ASPECT));
                assert!(
                    close(half_width(vert, GLUE_BOX_ASPECT), GLUE_BOX_ASPECT * floor),
                    "fov {fov} a{a}: the box ends where the width does"
                );
            }
            // The wide leg ignores the art; only the narrow leg reads `half_h`.
            for art in [
                Some(ArtExtent {
                    half_w: t0 * 1.31,
                    half_h: 10.0,
                }),
                Some(ArtExtent {
                    half_w: t0 * 4.0,
                    half_h: 10.0,
                }),
            ] {
                for a in [1.5, REFERENCE_PANEL, 3440.0 / 1440.0] {
                    assert_eq!(
                        glue_scene_framing(fov, a, art),
                        glue_scene_framing(fov, a, None),
                        "fov {fov} a{a}: the wide leg read the art"
                    );
                }
            }
        }
    }

    /// No scene's art runs out inside the frame, except the night elves' sky card, which ends just
    /// inside its own authored box.
    #[test]
    fn the_glue_frame_is_the_narrowest_box_no_scene_pays_for() {
        use benilla_formats::{authored_half_height, SHIPPED_GLUE_SCENES};
        let mut widest = 0.0_f32;
        for scene in SHIPPED_GLUE_SCENES {
            let t0 = authored_half_height(scene.fov);
            let h0 = t0 * GLUE_AUTHORED_ASPECT;
            let floor = glue_zoom_floor(scene.fov);
            // No scene gives up its authored width: the frame reaches at least h0.
            assert!(
                GLUE_BOX_ASPECT * floor >= h0 - 1e-4,
                "UI_{}: the frame stops at {} inside the authored {h0}",
                scene.token,
                GLUE_BOX_ASPECT * floor
            );
            // The night elf frame runs about 1.3% past its sky card, into black.
            if scene.token == "NightElf" {
                assert!(scene.art.half_w < h0, "the night elf exception closed?");
                assert!(
                    GLUE_BOX_ASPECT * floor <= h0 * 1.015,
                    "UI_NightElf: the frame reaches {} past the authored {h0}",
                    GLUE_BOX_ASPECT * floor
                );
            } else {
                assert!(
                    GLUE_BOX_ASPECT * floor <= scene.art.half_w,
                    "UI_{}: the frame reaches {} past the art's {}",
                    scene.token,
                    GLUE_BOX_ASPECT * floor,
                    scene.art.half_w
                );
            }
            widest = widest.max(h0 / floor);
        }
        // The narrowest such box: the widest-fov scene sits exactly on it.
        assert!(
            (GLUE_BOX_ASPECT - widest).abs() < 5e-4,
            "the frame is {GLUE_BOX_ASPECT}, the narrowest box no scene pays for is {widest}"
        );
    }

    /// The 1.93 aspect gives an odd leftover at 3440×1440 (`330 | 2779 | 331`), the case the two
    /// bars exist for.
    #[test]
    fn the_chrome_canvas_is_the_cameras_own_box() {
        // The real frame at 3440×1440.
        assert_eq!(
            glue_box_physical(3440, 1440, glue_box_aspect(3440.0 / 1440.0)),
            Some((516, 2408))
        );

        let (x, box_w) = glue_box_physical(3440, 1440, Some(1.93)).expect("21:9 boxes the gate");
        assert_eq!((x, box_w), (330, 2779));
        assert_eq!(
            3440 - (x + box_w),
            331,
            "an odd leftover leaves the box one pixel off centre"
        );

        // A degenerate aspect boxes to a 1 px scene rather than panicking or wrapping.
        assert_eq!(
            glue_box_physical(3440, 1440, Some(f32::NAN)),
            Some((1719, 1))
        );
        assert_eq!(glue_box_physical(0, 0, Some(1.93)), Some((0, 1)));
    }

    #[test]
    fn art_inside_the_authored_box_never_zooms_past_the_composition() {
        let close = |a: f32, b: f32| (a - b).abs() < 5e-4;
        let authored = diag_to_vert(1.0, GLUE_AUTHORED_ASPECT);
        let none = Some(ArtExtent {
            half_w: 0.0,
            half_h: 0.0,
        });
        assert!(close(
            glue_scene_framing(1.0, GLUE_AUTHORED_ASPECT, none),
            authored
        ));
        assert!(close(glue_scene_framing(1.0, 1.0, none), authored));
        // At the frame's aspect the vertical is on the floor and the width still covers 4:3.
        let t0 = (authored * 0.5).tan();
        let floor = glue_zoom_floor(1.0);
        let v = glue_scene_framing(1.0, GLUE_BOX_ASPECT, none);
        assert!(close((v * 0.5).tan(), floor));
        assert!(
            (v * 0.5).tan() * GLUE_BOX_ASPECT >= t0 * GLUE_AUTHORED_ASPECT - 1e-4,
            "the frame stopped inside the authored width"
        );
        // 16:10 still fills the window: it is narrower than the frame.
        assert!(glue_box_aspect(1.6).is_none());
        // A narrow window with bounded art height holds that height, cropping the sides.
        let short = Some(ArtExtent {
            half_w: 10.0,
            half_h: t0 * 1.1,
        });
        let v = glue_scene_framing(1.0, 0.75, short);
        assert!(
            close((v * 0.5).tan(), t0 * 1.1),
            "height held at the art's edge"
        );
        assert!(
            glue_scene_framing(1.0, 0.75, None) > v,
            "…below the unbounded law's"
        );
    }

    /// The 1.12 client's GL stream uploads the same bake matrix for HumanMale's `cameraLookup[0]`
    /// (`fov = π/4`) at 1152×648 and at 1280×800: `m00 = 3.508226`, `m11 = 3.508225`, so
    /// `1/m11 = tan((fov/2)/√2)`.
    #[test]
    fn the_portrait_bake_matches_the_clients_own_matrix() {
        const OBSERVED_M11: f32 = 3.508_226;
        let proj = WowPortraitProjection {
            fov: std::f32::consts::FRAC_PI_4,
            near: 0.111_57,
            far: 27.778,
            aspect: PORTRAIT_ASPECT,
        };
        let m = proj.get_clip_from_view();
        assert!(
            (m.x_axis.x - OBSERVED_M11).abs() < 1e-4,
            "m00 {} is not the client's {OBSERVED_M11}",
            m.x_axis.x
        );
        assert!(
            (m.y_axis.y - OBSERVED_M11).abs() < 1e-4,
            "m11 {} is not the client's {OBSERVED_M11}",
            m.y_axis.y
        );
        // A 4/3 crop frames about 18.7% tighter than the client.
        let tight = WowPortraitProjection {
            aspect: 4.0 / 3.0,
            ..proj
        };
        assert!(
            tight.get_clip_from_view().y_axis.y > OBSERVED_M11 * 1.15,
            "the 4/3 crop should be visibly tighter than the client's"
        );
    }

    /// The square booth target is stretched onto the pane, so the projection must run at the
    /// pane's aspect; measured as screen pixels per model yard, sideways against upward.
    #[test]
    fn a_pane_shows_the_figure_unstretched_at_any_aspect() {
        for &(w, h) in &[(316.0_f32, 351.0_f32), (233.0, 224.0), (512.0, 512.0)] {
            let aspect = w / h;
            let c = cam([3.6585, 0.0338, 0.9227], [-0.3644, 0.0291, 0.9873], 0.97991);
            let (transform, _) = body_frame(&anchors_with(Some(c), Vec3::ZERO), aspect);
            let proj = WowPortraitProjection {
                fov: c.fov,
                near: c.near,
                far: c.far,
                aspect,
            };
            // A small cross at the framing centre, each arm measured in pane pixels.
            let mid = Vec3::new(0.0, transform.translation.y, 0.0);
            let step = 0.05_f32;
            let o = ndc(&transform, &proj, mid);
            let px_x = (ndc(&transform, &proj, mid + Vec3::X * step).x - o.x).abs() * 0.5 * w;
            let px_y = (ndc(&transform, &proj, mid + Vec3::Y * step).y - o.y).abs() * 0.5 * h;
            let stretch = px_y / px_x;
            assert!(
                (stretch - 1.0).abs() < 0.005,
                "a {w}×{h} pane stretches the figure by {stretch} (1.0 = round)"
            );
        }
    }
}
