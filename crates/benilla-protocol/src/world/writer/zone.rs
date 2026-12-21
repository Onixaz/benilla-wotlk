//! The zone update send.

use anyhow::Result;

use crate::messages::{self, opcode};

use super::WorldWriter;

impl WorldWriter {
    /// `CMSG_ZONEUPDATE` (`0x78ee30`): the zone id as one `u32`, sent from the no-WMO zone step
    /// (`0x78f00f`) when its keys changed; a zero zone id sends nothing (`0x78ee3b`).
    pub fn zone_update(&mut self, zone_id: u32) -> Result<()> {
        self.send(opcode::CMSG_ZONEUPDATE, &messages::zone_update(zone_id))
    }
}
