//! The minimap ping: a world point the VM's ping verbs and `MSG_MINIMAP_PING`'s handler seat.
//!
//! - In: the stock `Minimap_OnClick` calls `Minimap:PingLocation(dx, dy)`, which turns the offsets
//!   into a world point, sends `MSG_MINIMAP_PING` in a party or raid and seats it, all inside the
//!   call (`0x57ed70`); a group member's arrives through [`on_minimap_ping`].
//! - Out: the seat fires `MINIMAP_PING (unitToken, nx, ny)` at once (`0x57eb80`), and
//!   `Minimap:GetPingPosition()` measures the point against the player at its call (`0x57efe0`).
//!
//! The stock `Minimap.lua` owns everything visible: it shows the `MiniMapPing` `<Model>`
//! (`Interface\MiniMap\Ping\MinimapPing.mdx`, rendered by `crate::ui_host::models`), holds it 5 s
//! and fades it 0.5 s (`MINIMAPPING_TIMER`, `MINIMAPPING_FADE_TIMER`). Reaching a ping does not
//! clear it: the reference's 10-yd `d² < 100` auto-clear belongs to the `SMSG_GOSSIP_POI` marker.

use bevy::prelude::*;

/// The ping's world point, the reference's two statics, which only a seat writes (`0x57eb80`) and
/// nothing clears: after a worldport the old point re-projects and the stock Lua's disc test hides
/// it. The VM reads and writes it through the live view.
#[derive(Resource, Default)]
pub(crate) struct MinimapPing {
    pub(crate) point: (f32, f32),
}

/// Register the ping's packet handler.
pub(super) fn register(app: &mut App) {
    use crate::net::NetHandlerApp;
    app.net_handler(
        benilla_protocol::SessionEventKind::MinimapPing,
        on_minimap_ping,
    );
}

/// `MSG_MINIMAP_PING` from a group member: its world point is seated in the handler (`0x6e36d6`
/// runs `0x57eb80`), which fires `MINIMAP_PING` with the `World` lent.
fn on_minimap_ping(In(ev): In<benilla_protocol::SessionEvent>, world: &mut World) {
    if let benilla_protocol::SessionEvent::MinimapPing { guid, x, y } = ev {
        crate::ui_host::script::safe_world::lend(world, |s| s.minimap_seat_ping(guid, (x, y)));
    }
}
