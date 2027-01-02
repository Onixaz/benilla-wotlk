//! The `"pet"` unit's field watches: its rename and its in-combat flag; the token itself, our `UNIT_FIELD_CHARM`, else `UNIT_FIELD_SUMMON` (`0x60acc3`), resolves at the call.

use bevy::prelude::*;

use crate::units::names::NameCache;
use benilla_session::net::ObjectStore;

/// `UNIT_FIELD_FLAGS` `0x800`, the server-written in-combat flag: the whole trigger for
/// `PET_ATTACK_START`/`PET_ATTACK_STOP`.
pub(super) const UNIT_FLAG_PET_IN_COMBAT: u32 = 0x0000_0800;

/// The name watcher's field callback (`0x72cf70`) on offset `0x218`
/// (`UNIT_FIELD_PET_NAME_TIMESTAMP`): any unit's rename drops its cached pet name so the next read
/// asks again, and our charm or summon's (`owner_is_us`) fires `LOCALPLAYER_PET_RENAMED`.
pub(crate) fn pet_renamed(
    pet_guid: u64,
    owner_is_us: bool,
    ui: &mut crate::ui_host::script::live::UiEvents,
) {
    if let Some(pet_number) = benilla_protocol::guid::pet_number(pet_guid) {
        debug!("ui_pet: pet {pet_guid:#x} was renamed — re-asking its name");
        ui.world(move |world| {
            if let Some(mut names) = world.get_resource_mut::<NameCache>() {
                names.forget_pet(pet_number);
            }
        });
    }
    if owner_is_us {
        ui.fire("LOCALPLAYER_PET_RENAMED", Vec::new());
    }
}

/// The in-combat flag as the reference's field callback sees it: `None` unless the unit is ours by
/// CHARMEDBY, else SUMMONEDBY (not the possessed-unit lookup's CREATEDBY fallback); then the flag.
pub(crate) fn pet_combat_flag(store: &ObjectStore, self_guid: Option<u64>) -> Option<bool> {
    (store
        .0
        .unit_owner(benilla_protocol::OwnerFallback::SummonedBy)
        == self_guid)
        .then(|| store.0.unit_flags() & UNIT_FLAG_PET_IN_COMBAT != 0)
}
