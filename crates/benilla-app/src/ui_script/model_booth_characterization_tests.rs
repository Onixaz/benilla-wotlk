//! Characterization of the character, tabard and dressing-room booths (#1392): the facing each
//! stock model frame holds, read into the booth it draws. 12340's model frame reads its facing as
//! it renders (`0x960240`), in the paint's render (`0x495410`), after the same frame's `OnUpdate`
//! pass (`0x495320`).

use super::characterization_tests::{Rig, OBJECT_TYPE_PLAYER};
use crate::portrait::{DressUpPreview, PaperDollBooth};

/// The paper doll booth's facing, which the character and tabard panes write.
fn paper_doll(rig: &Rig) -> f32 {
    rig.app.world().resource::<PaperDollBooth>().yaw
}

/// The dressing room booth's facing.
fn dressup(rig: &Rig) -> f32 {
    rig.app.world().resource::<DressUpPreview>().yaw
}

/// Run `chunk` between frames with the `World` lent, as a click's script call.
fn call(rig: &mut Rig, chunk: &str) {
    super::live::with_live_world(rig.app.world_mut(), |s| s.run(chunk))
        .expect("a VM")
        .expect("the chunk runs");
}

/// An `OnUpdate` that turns `pane` to `yaw` once, armed between frames.
fn turn_on_update(rig: &mut Rig, pane: &str, yaw: f32) {
    call(
        rig,
        &format!(
            "local f = CreateFrame('Frame') \
             f:SetScript('OnUpdate', function(self) {pane}:SetFacing({yaw}) self:Hide() end)"
        ),
    );
}

#[test]
fn a_character_pane_facing_set_between_frames_reaches_the_booth_in_the_next_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    call(&mut rig, "CharacterModelFrame:SetFacing(1.25)");
    assert_ne!(
        paper_doll(&rig),
        1.25,
        "the booth reads as the frame renders"
    );
    rig.run(1);
    assert_eq!(paper_doll(&rig), 1.25);
}

/// The booth reads the facing as the model frame renders (`0x960240`), in the UI render
/// (`0x495410`) after the same frame's `OnUpdate` pass (`0x495320`), so a turn made there reaches
/// it in that frame.
#[test]
fn a_character_pane_on_update_turn_reaches_the_booth_in_its_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    turn_on_update(&mut rig, "CharacterModelFrame", 2.5);
    rig.run(1);
    assert_eq!(
        paper_doll(&rig),
        2.5,
        "read after the OnUpdate that turned it"
    );
}

/// The booth reads the facing as the model frame renders (`0x960240`), in the UI render
/// (`0x495410`) after the same frame's `OnUpdate` pass (`0x495320`), so a turn made there reaches
/// it in that frame.
#[test]
fn a_shown_tabard_pane_on_update_turn_reaches_the_booth_in_its_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    call(&mut rig, "TabardFrame:Show()");
    rig.run(1);
    turn_on_update(&mut rig, "TabardModel", 2.5);
    rig.run(1);
    assert_eq!(
        paper_doll(&rig),
        2.5,
        "read after the OnUpdate that turned it"
    );
}

/// The booth reads the facing as the model frame renders (`0x960240`), in the UI render
/// (`0x495410`) after the same frame's `OnUpdate` pass (`0x495320`), so a turn made there reaches
/// it in that frame.
#[test]
fn a_shown_dressing_room_on_update_turn_reaches_the_booth_in_its_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    call(&mut rig, "DressUpFrame:Show()");
    rig.run(1);
    turn_on_update(&mut rig, "DressUpModel", 2.5);
    rig.run(1);
    assert_eq!(dressup(&rig), 2.5, "read after the OnUpdate that turned it");
}
