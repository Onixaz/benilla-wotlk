//! A joined channel's slot state.

/// The reference's per-slot state (`+0x9c`), in the values whose notice token differs: the stock
/// `ChatFrame_OnEvent`'s `YOU_LEFT` branch deletes the window's channel registration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SlotState {
    /// `0`, confirmed by the server's `YOU_JOINED` (`0x5078b3`): the only state the number legs,
    /// the channel list, a `CHANNEL` send and `ListChannels` read (`0x4fe8a3`, `0x4fe681`,
    /// `0x50d565`, `0x50db1a`).
    #[default]
    Joined,
    /// `1`, the join's claim (`0x5077a7`) awaiting its `YOU_JOINED`: found by name (`0x4fe8e4`)
    /// and by ChannelID, read as joined by nothing.
    Pending,
    /// `2`, renamed with its re-join pending: the confirming `YOU_JOINED` carries the `YOU_CHANGED`
    /// token, "Changed Channel: [%s]".
    Renamed,
    /// `3`, suspended: the row stopped applying, in 1.12 data a city-only channel outside a
    /// capital. The record and number survive, and `YOU_LEFT` carries the `SUSPENDED` token, which
    /// keeps the window's registration.
    Suspended,
}
