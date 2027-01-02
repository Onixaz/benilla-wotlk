//! Combo points, which 3.3.5a keeps off the descriptor: `SMSG_UPDATE_COMBO_POINTS` banks ours on
//! one unit in the game UI, `SMSG_PET_UPDATE_COMBO_POINTS` the pet's in the pet info (`0x5d34b0`).
//! Every packet fires `UNIT_COMBO_POINTS` from its handler, changed or not, and `GetComboPoints`
//! reads the banks at the call.

use benilla_protocol::SessionEvent;
use bevy::prelude::*;

/// One bank of combo points and the unit they sit on.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Banked {
    pub(crate) target: u64,
    pub(crate) points: u8,
}

impl Banked {
    /// `GetComboPoints(target)` (`0x513920`, the pet's `0x5d3520`): the points while `target`, or
    /// the current target for 0, is the banked unit; 0 otherwise.
    pub(crate) fn on(self, target: u64, current_target: u64) -> u8 {
        let target = if target == 0 { current_target } else { target };
        if target == self.target {
            self.points
        } else {
            0
        }
    }
}

/// The game UI's combo bank (`0xbd08a8` target, `0xbd084d` count) and the pet info's
/// (`0xc234e8`, `0xc234e4`), which `GetComboPoints` reads at the call.
#[derive(Resource, Default, Debug)]
pub(crate) struct ComboPoints {
    pub(crate) player: Banked,
    pub(crate) pet: Banked,
}

/// Registers the two combo handlers.
pub(super) fn register(app: &mut App) {
    use crate::net::NetHandlerApp;
    use benilla_protocol::SessionEventKind as K;
    app.net_handler(K::ComboPoints, on_combo_points)
        .net_handler(K::PetComboPoints, on_combo_points);
}

/// Both packets. Ours is the game UI's update (`0x526b98` -> `0x519780`): the bank, the usable
/// update (`0x5197a2`), then `UNIT_COMBO_POINTS` to every token naming us (`0x5197bb`), changed
/// or not. The pet's is kept only for the pet info's pet (`0x5d36ea`-`0x5d36f3`) and set as
/// [`set_pet_combo`] sets it.
fn on_combo_points(
    In(ev): In<SessionEvent>,
    mut combo: ResMut<ComboPoints>,
    pet_bar: Res<crate::frames::pet::PetBar>,
    self_guid: Option<Res<benilla_session::net::SelfGuid>>,
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    use crate::frames::action::usable_cache::{step, Pass};
    let (unit, pet) = match ev {
        SessionEvent::ComboPoints { target, points } => {
            debug!("net: combo points {points} on {target:#x}");
            combo.player = Banked { target, points };
            (self_guid.and_then(|g| g.0).unwrap_or(0), false)
        }
        SessionEvent::PetComboPoints {
            pet,
            target,
            points,
        } if pet_info_pet(&pet_bar) == pet => {
            debug!("net: pet combo points {points} on {target:#x}");
            combo.pet = Banked { target, points };
            (pet, true)
        }
        _ => return,
    };
    // Each set's tail after its bank: the usable update, the signal, and the pet's bar event.
    ui.world(step(Pass::Full));
    ui.unit_signal(unit, "UNIT_COMBO_POINTS", Vec::new());
    if pet {
        ui.fire("PET_BAR_UPDATE_USABLE", Vec::new());
    }
}

/// The pet info's pet (`0x5d3390`), 0 with none.
pub(crate) fn pet_info_pet(bar: &crate::frames::pet::PetBar) -> u64 {
    if bar.has_bar() {
        bar.spells.pet_guid
    } else {
        0
    }
}

/// The pet info's combo set (`0x5d34b0`): the bank, the usable update (`0x5d34cd`),
/// `UNIT_COMBO_POINTS` to every token naming the pet info's pet `pet` (`0x5d34fb`), then
/// `PET_BAR_UPDATE_USABLE` (`0x5d3507`).
pub(crate) fn set_pet_combo(
    combo: &mut ComboPoints,
    bank: Banked,
    pet: u64,
    ui: &mut crate::ui_host::script::live::UiEvents,
) {
    use crate::frames::action::usable_cache::{step, Pass};
    combo.pet = bank;
    ui.world(step(Pass::Full));
    ui.unit_signal(pet, "UNIT_COMBO_POINTS", Vec::new());
    ui.fire("PET_BAR_UPDATE_USABLE", Vec::new());
}

/// The pet info's game init zeroes the pet's bank (`0x5d6d90`).
pub(crate) fn clear_pet_points(world: &mut World) {
    if let Some(mut combo) = world.get_resource_mut::<ComboPoints>() {
        combo.pet = Banked::default();
    }
}

/// The game UI's init zeroes ours (`0x52b918`-`0x52b924`).
pub(crate) fn clear_player_points(world: &mut World) {
    if let Some(mut combo) = world.get_resource_mut::<ComboPoints>() {
        combo.player = Banked::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_read_only_on_the_banked_unit_and_zero_means_the_target() {
        let banked = Banked {
            target: 7,
            points: 3,
        };
        assert_eq!(banked.on(7, 0), 3);
        assert_eq!(banked.on(8, 7), 0, "another unit");
        assert_eq!(banked.on(0, 7), 3, "0 reads the current target");
        assert_eq!(banked.on(0, 8), 0);
        assert_eq!(Banked::default().on(0, 0), 0);
    }
}
