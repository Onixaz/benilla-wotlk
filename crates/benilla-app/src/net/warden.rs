//! Warden's client side in the app: the handler that sends the replies; a check's script runs in
//! [`crate::ui_host::warden`]. The host its checks read is [`benilla_session::warden`]'s, the
//! exchange `benilla-warden`'s.

use benilla_protocol::{SessionEvent, SessionEventKind};
use bevy::prelude::*;

use crate::net::NetHandlerApp;
use benilla_session::net::{ClientCommand, NetCommands};

pub(crate) struct WardenPlugin;

impl Plugin for WardenPlugin {
    fn build(&self, app: &mut App) {
        app.net_handler(SessionEventKind::WardenReplies, on_replies);
    }
}

/// The replies the read queued leave through the writer, after the scripts ahead of them ran.
fn on_replies(In(ev): In<SessionEvent>, commands: Option<Res<NetCommands>>) {
    let SessionEvent::WardenReplies = ev else {
        return;
    };
    if let Some(commands) = commands {
        let _ = commands.0.send(ClientCommand::WardenReplies);
    }
}
