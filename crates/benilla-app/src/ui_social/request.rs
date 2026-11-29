//! The social verbs' app-side steps, run inside the Lua call that made them
//! ([`crate::script_calls::apply_in_call`]): each send goes out before the verb returns, as 12340
//! sends from the verb's own body (`0x6b44f0`, `0x6b5400`, `0x6b5630`, `0x50dfd0`).

use benilla_protocol::messages::contact_flag;
use benilla_ui::script::SocialRequest;
use bevy::prelude::*;

use super::SocialState;
use crate::net::{ClientCommand, NetCommands};

/// Run `request` with the lent `World`.
pub(crate) fn run_request(world: &mut World, request: SocialRequest) {
    let send = |world: &World, command: ClientCommand| {
        if let Some(commands) = world.get_resource::<NetCommands>() {
            let _ = commands.0.send(command);
        }
    };
    match request {
        // `CMSG_CONTACT_LIST` with mask 1 (`0x6b44f0`).
        SocialRequest::RefreshFriends => send(
            world,
            ClientCommand::ContactList {
                mask: contact_flag::FRIEND,
            },
        ),
        // The Friends tutorial flagged, then the send with the name in 305 bytes and the note in
        // 512 (`0x6b5400`).
        SocialRequest::AddFriend { name, note } => {
            if let Some(mut tutorials) = world.get_resource_mut::<crate::tutorial::Tutorials>() {
                tutorials.acknowledge(crate::tutorial::id::FRIENDS);
            }
            send(
                world,
                ClientCommand::AddFriend {
                    name: benilla_ui::script::truncate_bytes(&name, 304).to_string(),
                    note: benilla_ui::script::truncate_bytes(&note, 511).to_string(),
                },
            );
        }
        SocialRequest::DelFriend(guid) => send(world, ClientCommand::DelFriend { guid }),
        SocialRequest::SendNotes { guid, note } => {
            send(world, ClientCommand::SetContactNotes { guid, note });
        }
        SocialRequest::AddIgnore(name) => send(world, ClientCommand::AddIgnore { name }),
        SocialRequest::DelIgnore(guid) => send(world, ClientCommand::DelIgnore { guid }),
        SocialRequest::AddMute(name) => send(world, ClientCommand::AddMute { name }),
        SocialRequest::DelMute(guid) => send(world, ClientCommand::DelMute { guid }),
        SocialRequest::Who { filter, tags } => who(world, &filter, tags),
        SocialRequest::ComplainChat(c) => complain_chat(world, c),
    }
}

/// `SendWho` (`0x6b5630`): the filter parsed against the tags and the DBCs, kept for the
/// battlefield pass (`0x6b5b12` on), and sent.
fn who(world: &mut World, filter: &str, tags: [String; 5]) {
    let [name, guild, zone, race, class] = tags;
    let tags = super::query::WhoTags {
        name,
        guild,
        zone,
        race,
        class,
    };
    let tables = super::query::WhoTables {
        areas: world
            .get_resource::<crate::area::AreaTableRes>()
            .map(|a| &a.0),
        races: world
            .get_resource::<crate::entities::CharCreate>()
            .map_or(&[], |r| r.0.race_rows()),
        classes: world
            .get_resource::<crate::chr_classes::ChrClassTable>()
            .map_or(&[], |c| c.0.names()),
    };
    let request = super::query::parse(filter, &tags, tables);
    debug!(
        "who {filter:?}: levels {}-{} name {:?} guild {:?} races {:#x} classes {:#x} zones {:?} words {:?}",
        request.level_min,
        request.level_max,
        request.player_name,
        request.guild_name,
        request.race_mask,
        request.class_mask,
        request.zones,
        request.search_terms
    );
    if let Some(mut social) = world.get_resource_mut::<SocialState>() {
        social.who_query = request.clone();
    }
    if let Some(commands) = world.get_resource::<NetCommands>() {
        let _ = commands.0.send(ClientCommand::Who {
            request: Box::new(request),
        });
    }
}

/// The chat complaint's tail (`0x50dfd0`): a sender complained about already prints
/// `COMPLAINT_ADDED` as a system line inside the call; anyone else joins the ring and the report
/// goes out with the line's age.
fn complain_chat(world: &mut World, c: benilla_ui::script::ChatComplaint) {
    let Some(mut social) = world.get_resource_mut::<SocialState>() else {
        return;
    };
    if social.is_complained(c.sender) {
        return super::net::complaint_added_line(world, true);
    }
    social.add_complained(c.sender);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32);
    if let Some(commands) = world.get_resource::<NetCommands>() {
        let _ = commands.0.send(ClientCommand::ComplainChat {
            sender: c.sender,
            sender_word: c.sender_word,
            chat_type: c.chat_type,
            zone_channel: c.zone_channel,
            age_secs: now.wrapping_sub(c.time),
            description: c.description,
        });
    }
}
