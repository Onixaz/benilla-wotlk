//! The render's late writers in a logged-in client, each frame ending in the check that what they
//! moved is drawn where they moved it
//! ([`crate::dev::drawn_frame::frame_check`]): 12340 draws each layer's writes in that paint
//! (`0x4a8720`).

use benilla_protocol::SessionEvent;
use bevy::prelude::*;

use super::characterization_tests::{npc_create, Rig, OBJECT_TYPE_PLAYER};

/// Run `chunk` between frames with the `World` lent, as a click's script call.
fn call(rig: &mut Rig, chunk: &str) {
    super::live::with_live_world(rig.app.world_mut(), |s| s.run(chunk))
        .expect("a VM")
        .expect("the chunk runs");
}

/// The load in, as a live login's is by now (the rig streams no terrain), and the cover down as our
/// player's init leaves it.
fn lift_cover(rig: &mut Rig) {
    rig.app.add_systems(
        PostUpdate,
        (|mut progress: ResMut<benilla_world::terrain_stream::WorldLoadProgress>| {
            *progress = benilla_world::terrain_stream::WorldLoadProgress {
                ready: 1,
                total: 1,
                focus_resident: true,
                scene_ready: true,
                ..default()
            };
        })
        .before(crate::ui_host::loading_screen::LoadingCoverLayer),
    );
    rig.app
        .world_mut()
        .insert_resource(crate::ui_host::loading_screen::LoadingScreen::default());
    rig.run(2);
    assert!(!covering(rig), "the cover stays down with the load in");
}

fn covering(rig: &Rig) -> bool {
    rig.app
        .world()
        .resource::<crate::ui_host::loading_screen::LoadingScreen>()
        .covering()
}

/// A model frame's booth turned by its pane's `OnUpdate`, then turned again between frames.
#[test]
fn a_turning_booth_draws_in_its_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    call(&mut rig, "ToggleCharacter('PaperDollFrame')");
    rig.run(2);
    call(
        &mut rig,
        "local f = CreateFrame('Frame') \
         f:SetScript('OnUpdate', function(self) \
         CharacterModelFrame:SetFacing(2.5) self:Hide() end)",
    );
    rig.run(2);
    call(&mut rig, "CharacterModelFrame:SetFacing(0.75)");
    rig.run(3);
}

/// A model pane made, placed and moved: its tile's tree and camera.
#[test]
fn a_placed_model_pane_draws_in_its_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    call(
        &mut rig,
        "local m = CreateFrame('PlayerModel', 'LateWriterModel', UIParent) \
         m:SetSize(200, 300) m:SetPoint('CENTER') m:SetUnit('player')",
    );
    rig.run(3);
    call(
        &mut rig,
        "LateWriterModel:ClearAllPoints() LateWriterModel:SetPoint('TOPLEFT', 10, -10) \
         LateWriterModel:SetFacing(1.0)",
    );
    rig.run(3);
}

/// The loading cover raised by a map change after a finished load.
#[test]
fn the_loading_cover_draws_on_a_map_change() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lift_cover(&mut rig);
    rig.send(SessionEvent::TransferPending {
        map_id: 1,
        transport_entry: None,
        transport_map: None,
    });
    rig.send(SessionEvent::Worldport {
        map_id: 1,
        position: [1629.0, -4373.0, 31.0],
        orientation: 0.0,
        needs_ack: true,
    });
    rig.run(4);
    assert!(covering(&rig), "the map change raises the cover");
    // The cover's quads, in its layer over the UI's, start with the window black (`0x40a35c`).
    let quads = rig.app.world().resource::<crate::ui_host::pass::UiQuads>();
    let cover: Vec<_> = quads
        .overlays
        .iter()
        .filter(|q| q.layer == crate::ui_host::screen_layer::ScreenLayer::LoadingScreen)
        .collect();
    assert!(
        cover
            .first()
            .is_some_and(|q| q.texture.is_none() && q.color == [0.0, 0.0, 0.0, 1.0]),
        "the cover paints this frame: {} quads",
        cover.len()
    );
}

/// The in-frame cursor shown with `gxCursor` off and moved.
#[cfg(not(target_os = "macos"))]
#[test]
fn a_moved_software_cursor_draws_in_its_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lift_cover(&mut rig);
    rig.app
        .world_mut()
        .resource_mut::<crate::runtime::video::VideoConfig>()
        .hw_cursor = false;
    let at = |rig: &mut Rig, p: Vec2| {
        let mut q = rig.app.world_mut().query::<&mut Window>();
        for mut w in q.iter_mut(rig.app.world_mut()) {
            w.set_cursor_position(Some(p));
        }
        rig.run(1);
        let quads = rig.app.world().resource::<crate::ui_host::pass::UiQuads>();
        let q = quads
            .overlays
            .iter()
            .find(|q| q.layer == crate::ui_host::screen_layer::ScreenLayer::Cursor)
            .expect("the in-frame cursor");
        assert_eq!(
            (q.rect.min, q.rect.width()),
            (p, 32.0),
            "the cursor shows at the pointer"
        );
    };
    at(&mut rig, Vec2::new(100.0, 100.0));
    at(&mut rig, Vec2::new(300.0, 220.0));
    at(&mut rig, Vec2::new(301.0, 220.0));
}

/// A unit's plate seated in the frame it appears, the plates on.
#[test]
fn a_spawned_nameplate_draws_in_its_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lift_cover(&mut rig);
    call(
        &mut rig,
        "SetCVar('nameplateShowFriends', '1') SetCVar('nameplateShowEnemies', '1')",
    );
    rig.run(1);
    rig.send(npc_create(0xF130_0000_0000_0101, 0));
    rig.run(4);
}

/// The minimap drawn and composited, frame after frame, then zoomed.
#[test]
fn the_minimap_composite_draws_in_its_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    lift_cover(&mut rig);
    call(&mut rig, "Minimap:Show()");
    rig.run(3);
    call(&mut rig, "Minimap:SetZoom(2)");
    rig.run(3);
}
