//! `Startup_Strings.dbc`: the text of the boxes 12340 shows before it has an interface to show them
//! in, by row id (`0x4067f0`).

use std::collections::HashMap;

use anyhow::Result;
use benilla_dbc::Schema;

use crate::dbc::{id_name_schema, load_id_name_map};
use crate::Chain;

const STARTUP_STRINGS: &str = "DBFilesClient\\Startup_Strings.dbc";

/// The rows' ids, by what the reference shows each for.
pub mod startup_string {
    /// Every box's title.
    pub const TITLE: u32 = 1;
    /// The graphics device could not start: the text for every interface but Direct3D 9, which has
    /// row 2.
    pub const NO_ACCELERATION: u32 = 3;
    /// The graphics card changed since the last run; asks whether to reload the defaults.
    pub const HARDWARE_CHANGED: u32 = 5;
    /// No display device to start on.
    pub const NO_DISPLAY_DEVICE: u32 = 11;
}

const MESSAGE: usize = 2;

/// `ID`, `Name`, `Message` over sixteen locales and a mask.
pub(crate) fn schema() -> Schema {
    id_name_schema("Startup_Strings", MESSAGE, 19)
}

/// Every message off the patch chain by id, in the client's locale; an empty one is left out.
pub fn load_startup_strings(chain: &mut Chain) -> Result<HashMap<u32, String>> {
    load_id_name_map(chain, STARTUP_STRINGS, schema(), MESSAGE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_install_words_every_box() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let strings = load_startup_strings(&mut chain).expect("Startup_Strings.dbc");
        for id in [
            startup_string::TITLE,
            startup_string::NO_ACCELERATION,
            startup_string::HARDWARE_CHANGED,
            startup_string::NO_DISPLAY_DEVICE,
        ] {
            assert!(
                strings.contains_key(&id),
                "row {id} is missing: {strings:?}"
            );
        }
    }
}
