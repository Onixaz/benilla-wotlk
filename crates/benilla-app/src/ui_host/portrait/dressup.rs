//! The dressing-room booth, the reference's `DressUpFrame`/`DressUpModel`: the player's own
//! character wearing items they do not own. Its model is the pane's own, a fresh one of the
//! player's native display (`0x597e10`), not a copy of the live one, so it is a frame unit given
//! its look ([`crate::units::entities::frame_scene::FrameLook`]) and dressed by the world's
//! character code, weapons in hand. `DressUpModel` shares the character model base's constructor
//! with the character window's `<PlayerModel>`, so it lights through the pane light with no glow,
//! as the paper doll does.

use bevy::camera::visibility::RenderLayers;
use bevy::camera::PerspectiveProjection;
use bevy::prelude::*;

use crate::units::entities::Creatures;

use super::{Booth, BoothCam, BoothCams, Booths, PortraitImages, PortraitSource, DRESSUP_LAYER};

/// The dressing-room booth's key in [`PortraitImages`] and [`Booths`].
pub(crate) const DRESSUP_SLOT: &str = "dressup";

/// The dressing room's input: the shown pane's unit (`None` empties the booth) and the yaw in
/// radians, the reference's `Model:SetRotation` driven by the rotate buttons.
#[derive(Resource)]
pub(crate) struct DressUpPreview {
    pub(crate) unit: Option<super::PaneUnit>,
    pub(crate) yaw: f32,
}

impl Default for DressUpPreview {
    fn default() -> Self {
        Self {
            unit: None,
            // `Model_OnLoad`'s default facing (`UIParent.lua:1422`).
            yaw: 0.61,
        }
    }
}

/// Stand the dressing-room booth up: a model frame on its own layer, framed per bake, drawn in
/// place in its pane.
pub(super) fn spawn_dressup_booth(
    commands: &mut Commands,
    portraits: &mut PortraitImages,
    booths: &mut Booths,
) {
    portraits
        .0
        .insert(DRESSUP_SLOT.to_string(), PortraitSource::Frame);
    let layer = RenderLayers::layer(DRESSUP_LAYER);
    let root = commands
        .spawn((Transform::IDENTITY, Visibility::Visible, layer.clone()))
        .id();
    commands.spawn((
        // `<DressUpModel>` draws only its model, in place over the window's
        // `DressUpBackground-<Race>` art at a lower frame level (`0x95fc30`).
        crate::ui_host::model_frame::model_frame_view(-100 + DRESSUP_LAYER as isize),
        crate::ui_host::pass::ModelSlotView(crate::ui_host::pass::ModelSlot::Booth(DRESSUP_SLOT)),
        // Placeholder: `sync_dressup_booth` frames it from the body's bounds on the first bake.
        Projection::from(PerspectiveProjection {
            fov: super::PORTRAIT_FOV,
            near: 0.02,
            far: 100.0,
            ..default()
        }),
        layer.clone(),
        BoothCam(DRESSUP_SLOT.to_string()),
    ));
    booths.0.insert(
        DRESSUP_SLOT.to_string(),
        Booth::new(layer, root, super::BoothTarget::Frame),
    );
}

/// Stands the shown pane's unit in the booth, built by the world's dressing code in the frame's
/// scene ([`super::stand_pane_unit`]), and spins it to the pane's yaw: a new unit at each `Dress`
/// and each show, as `SetUnit` makes the pane a new model (`0x5975e0`, its model maker
/// `0x597e10`), re-dressed in place by a try-on or an undress.
#[allow(clippy::too_many_arguments)] // a Bevy system's full input set
pub(super) fn sync_dressup_booth(
    mut commands: Commands,
    preview: Res<DressUpPreview>,
    mut booths: ResMut<Booths>,
    mut portraits: ResMut<PortraitImages>,
    creatures: Option<Res<Creatures>>,
    look: super::DressedLook,
    mut cams: BoothCams,
    framing_in: super::BoothFraming,
    mut env_cache: Local<Option<bool>>,
    mut last_pose: Local<Option<(f32, f32)>>,
) {
    if super::test_mode(&mut env_cache) {
        return; // the test bake owns the booths
    }
    super::stand_pane_unit(
        &mut commands,
        &mut booths,
        &mut portraits,
        &mut cams,
        &framing_in.panes,
        creatures.as_deref(),
        &look.copies,
        framing_in.gx.0,
        (
            DRESSUP_SLOT,
            preview.unit,
            preview.yaw,
            super::PaneScale::Unit,
        ),
        &mut last_pose,
    );
}
