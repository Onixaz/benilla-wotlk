//! Characterization of the pet paper doll's booth (#1392): the facing `PetModelFrame` holds and the
//! "pet" token's unit, read into the booth the model frame draws. 12340's model frame reads its
//! facing as it renders (`0x960240`), in the paint's render (`0x495410`), after the same frame's
//! `OnUpdate` pass (`0x495320`).

use benilla_protocol::field::FIELD_UNIT_SUMMON;

use super::characterization_tests::{npc_create, self_values, Rig};
use crate::ui_host::portrait::PetDollBooth;

/// Our pet's guid.
const PET: u64 = 0xF140_0000_0100_0002;

/// The booth's facing and unit now.
fn booth(rig: &Rig) -> (f32, Option<bevy::prelude::Entity>) {
    let b = rig.app.world().resource::<PetDollBooth>();
    (b.yaw, b.unit)
}

/// The pet's entity, once streamed.
fn pet_entity(rig: &Rig) -> Option<bevy::prelude::Entity> {
    rig.app
        .world()
        .resource::<benilla_session::net::GuidIndex>()
        .0
        .get(&PET)
        .copied()
}

/// Run `chunk` between frames with the `World` lent, as a click's script call.
fn call(rig: &mut Rig, chunk: &str) {
    super::live::with_live_world(rig.app.world_mut(), |s| s.run(chunk))
        .expect("a VM")
        .expect("the chunk runs");
}

/// A logged-in client with our pet in view and summoned.
fn with_pet() -> Option<Rig> {
    let mut rig = Rig::login(&[])?;
    rig.packets(
        vec![
            npc_create(PET, 0),
            self_values(&[
                (FIELD_UNIT_SUMMON, PET as u32),
                (FIELD_UNIT_SUMMON + 1, (PET >> 32) as u32),
            ]),
        ],
        3,
    );
    Some(rig)
}

#[test]
fn the_booth_holds_the_pet_tokens_unit_and_empties_on_dismiss() {
    let Some(mut rig) = with_pet() else {
        return;
    };
    let pet = pet_entity(&rig).expect("the pet streamed");
    assert_eq!(booth(&rig).1, Some(pet), "the \"pet\" token's unit");
    rig.packets(
        vec![self_values(&[
            (FIELD_UNIT_SUMMON, 0),
            (FIELD_UNIT_SUMMON + 1, 0),
        ])],
        1,
    );
    assert_eq!(booth(&rig).1, None, "no pet empties the booth");
}

#[test]
fn a_facing_set_between_frames_reaches_the_booth_in_the_next_frame() {
    let Some(mut rig) = with_pet() else {
        return;
    };
    call(&mut rig, "PetModelFrame:SetFacing(1.25)");
    assert_ne!(booth(&rig).0, 1.25, "the booth reads as the frame renders");
    rig.run(1);
    assert_eq!(booth(&rig).0, 1.25);
}

/// The booth reads the facing as the model frame renders (`0x960240`), in the UI render
/// (`0x495410`) after the same frame's `OnUpdate` pass (`0x495320`), so a turn made there reaches
/// it in that frame.
#[test]
fn an_on_update_turn_reaches_the_booth_in_its_frame() {
    let Some(mut rig) = with_pet() else {
        return;
    };
    call(
        &mut rig,
        "local f = CreateFrame('Frame') \
         f:SetScript('OnUpdate', function(self) PetModelFrame:SetFacing(2.5) self:Hide() end)",
    );
    rig.run(1);
    assert_eq!(booth(&rig).0, 2.5, "read after the OnUpdate that turned it");
}
