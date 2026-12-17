//! The sends that ask the server to change a bit of our own `PLAYER_FLAGS`. There is no ack, only
//! the next descriptor update, so to reach a given state send only when it differs.

use anyhow::Result;

use crate::messages::opcode;

use super::WorldWriter;

impl WorldWriter {
    /// `CMSG_TOGGLE_PVP` empty, `TogglePVP()` (`0x516840`): the server flips the desired bit;
    /// flagging off clears only the wish, and the flag drops after the server's timer.
    pub fn toggle_pvp(&mut self) -> Result<()> {
        self.send(opcode::CMSG_TOGGLE_PVP, &[])
    }

    /// `CMSG_TOGGLE_PVP` with one byte, `SetPVP(state)` (`0x5168b0`): the state requested, the
    /// argument's number truncated to a byte and 0 for a non-number.
    pub fn set_pvp(&mut self, state: u8) -> Result<()> {
        self.send(opcode::CMSG_TOGGLE_PVP, &[state])
    }

    /// `CMSG_SHOWING_HELM` with the state asked for, 1 to show and 0 to hide (`0x6e0e9f`,
    /// `0x6dd169`): answered by the `PLAYER_FLAGS` `HIDE_HELM` bit, which every client in range
    /// dresses our body from.
    pub fn showing_helm(&mut self, show: bool) -> Result<()> {
        self.send(opcode::CMSG_SHOWING_HELM, &[u8::from(show)])
    }

    /// `CMSG_SHOWING_CLOAK`: the cloak half of [`Self::showing_helm`].
    pub fn showing_cloak(&mut self, show: bool) -> Result<()> {
        self.send(opcode::CMSG_SHOWING_CLOAK, &[u8::from(show)])
    }

    /// `CMSG_SET_ALLOW_LOW_LEVEL_RAID1` (`0x508`) and `CMSG_SET_ALLOW_LOW_LEVEL_RAID2` (`0x509`),
    /// both carrying the same byte (`0x51d600`).
    pub fn set_allow_low_level_raid(&mut self, allow: bool) -> Result<()> {
        let byte = [u8::from(allow)];
        self.send(opcode::CMSG_SET_ALLOW_LOW_LEVEL_RAID1, &byte)?;
        self.send(opcode::CMSG_SET_ALLOW_LOW_LEVEL_RAID2, &byte)
    }
}
