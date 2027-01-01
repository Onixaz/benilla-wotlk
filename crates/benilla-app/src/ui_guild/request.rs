//! The guild verbs' sends, applied inside the calling verb ([`benilla_ui::script::ScriptCall::Guild`]).

use benilla_ui::script::GuildRequest;
use bevy::prelude::*;

use super::GuildState;
use benilla_session::net::{ClientCommand, NetCommands};

/// Apply one guild verb's send inside its call.
pub(crate) fn run_request(world: &mut World, request: GuildRequest) {
    let Some(net) = world
        .get_resource::<NetCommands>()
        .map(|n| NetCommands(n.0.clone()))
    else {
        return;
    };
    let send = |command: ClientCommand| {
        let _ = net.0.send(command);
    };
    match request {
        GuildRequest::Roster => {
            let now = world
                .get_resource::<Time<Real>>()
                .map_or(0.0, |t| t.elapsed_secs_f64());
            if let Some(mut guild) = world.get_resource_mut::<GuildState>() {
                guild.query_roster(now, &net);
            }
        }
        GuildRequest::Info => send(ClientCommand::GuildInfoRequest),
        GuildRequest::Accept => send(ClientCommand::GuildAccept),
        GuildRequest::Decline => send(ClientCommand::GuildDecline),
        GuildRequest::Leave => send(ClientCommand::GuildLeave),
        GuildRequest::Disband => send(ClientCommand::GuildDisband),
        GuildRequest::Invite(name) => send(ClientCommand::GuildInvite { name }),
        GuildRequest::Uninvite(name) => send(ClientCommand::GuildRemove { name }),
        GuildRequest::Promote(name) => send(ClientCommand::GuildPromote { name }),
        GuildRequest::Demote(name) => send(ClientCommand::GuildDemote { name }),
        GuildRequest::SetLeader(name) => send(ClientCommand::GuildLeader { name }),
        GuildRequest::SetMotd(motd) => send(ClientCommand::GuildMotd { motd }),
        GuildRequest::SetInfoText(text) => send(ClientCommand::GuildInfoText { text }),
        // The note verbs (`0x5cad00`, `0x5cae20`): a row past the count is silent; a stored note
        // equal to the raw one sends nothing; else the member's name and the scrubbed note. The
        // stored note waits for the next roster.
        GuildRequest::SetNote {
            index,
            raw,
            scrubbed,
            officer,
        } => {
            let Some(member) = world
                .get_resource::<GuildState>()
                .and_then(|g| g.members.get(index as usize))
            else {
                return;
            };
            let stored = if officer {
                &member.officer_note
            } else {
                &member.public_note
            };
            if *stored == raw {
                return;
            }
            let name = member.name.clone();
            send(if officer {
                ClientCommand::GuildSetOfficerNote {
                    name,
                    note: scrubbed,
                }
            } else {
                ClientCommand::GuildSetPublicNote {
                    name,
                    note: scrubbed,
                }
            });
        }
        GuildRequest::SaveRank {
            rank_index,
            rights,
            name,
            money_per_day,
            tabs,
        } => send(ClientCommand::GuildRank {
            rank_id: rank_index,
            rights,
            name,
            gold_per_day: money_per_day,
            tabs,
        }),
        GuildRequest::AddRank(name) => send(ClientCommand::GuildAddRank { name }),
        GuildRequest::DelRank => send(ClientCommand::GuildDelRank),
        GuildRequest::QueryEventLog => send(ClientCommand::GuildEventLogQuery),
    }
}
