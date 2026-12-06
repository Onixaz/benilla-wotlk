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

/// Open the character window on its paper doll page and render a frame.
fn show_character(rig: &mut Rig) {
    call(rig, "ToggleCharacter('PaperDollFrame')");
    rig.run(1);
}

#[test]
fn a_character_pane_facing_set_between_frames_reaches_the_booth_in_the_next_frame() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    show_character(&mut rig);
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
    show_character(&mut rig);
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

/// A hidden frame leaves the render (`0x49187b`), so a hidden `CharacterModelFrame` reads no
/// facing (`0x960240` never runs for it) and the booth keeps what it held.
#[test]
fn a_hidden_character_pane_facing_does_not_reach_the_booth() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    let before = paper_doll(&rig);
    call(&mut rig, "CharacterModelFrame:SetFacing(1.25)");
    rig.run(2);
    assert_eq!(paper_doll(&rig), before, "a hidden pane does not render");
}

/// With the character window closed only the tabard pane renders (`0x960240`), so its turn holds
/// the booth however the two reads are ordered: the hidden character pane's own facing (set
/// here to differ) never reaches it (`0x49187b`).
#[test]
fn a_tabard_turn_holds_the_booth_against_a_hidden_character_pane() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    call(
        &mut rig,
        "CharacterModelFrame:SetFacing(0.25) TabardFrame:Show()",
    );
    rig.run(1);
    turn_on_update(&mut rig, "TabardModel", 2.5);
    rig.run(2);
    assert_eq!(paper_doll(&rig), 2.5, "only the shown pane renders");
}

/// Both panes share the paper doll booth until #1706 gives the tabard pane its own; while both
/// show, the tabard pane's read runs last and holds it.
#[test]
fn with_both_panes_shown_the_tabard_pane_holds_the_shared_booth() {
    let Some(mut rig) = Rig::login(&[OBJECT_TYPE_PLAYER]) else {
        return;
    };
    show_character(&mut rig);
    call(
        &mut rig,
        "TabardFrame:Show() CharacterModelFrame:SetFacing(0.25) TabardModel:SetFacing(2.5)",
    );
    rig.run(1);
    let script = rig.app.world().non_send_resource::<super::UiScript>();
    assert!(
        script.frame_visible("CharacterModelFrame") && script.frame_visible("TabardModel"),
        "both panes shown"
    );
    assert_eq!(paper_doll(&rig), 2.5);
}
