//! `/afk` and `/dnd`, which the reference's `SendChatMessage` handles differently. DND reads
//! `PLAYER_FLAGS` bit `0x4` live and falls through to the plain `CMSG_MESSAGECHAT` send. AFK reads
//! the client-side [`AfkMirror`] and hands off to the player's AFK set or clear, which send their
//! own packets. Both echo before the send, never from the descriptor: the `PLAYER_FLAGS` delta arm
//! prints nothing. The four lines are `CHAT_MSG_SYSTEM` (type `0xA`); the `CHAT_MSG_AFK`/`DND`
//! events are other players' auto-replies.

use bevy::prelude::*;

use benilla_ui::frames::chat::event::{ChatEvent, ChatEventKind};

/// The reference's optimistic mirror of our `PLAYER_FLAGS` AFK bit (`[0xbcefec]`): written at
/// command time, by the player-flags watch ([`flags_watch`]) and at world entry
/// ([`seed_on_enter_world`]). A `u32` tested for non-zero: the watch stores `PLAYER_FLAGS & 2`, so a
/// set mirror can read 2. DND has no mirror, so a second
/// `/dnd` before the server's update re-marks where a second `/afk` clears.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AfkMirror(pub(crate) u32);

impl AfkMirror {
    /// Non-zero, as all six of the reference's readers test it.
    pub(crate) fn is_afk(self) -> bool {
        self.0 != 0
    }
}

/// Add one of the four lines as `CHAT_MSG_SYSTEM` through the chat add, in the caller's turn
/// (`0x509dd0`).
pub(crate) fn add_system(world: &mut World, line: String) {
    super::feed::add(
        world,
        ChatEvent::text_only(ChatEventKind::System, line).into(),
    );
}

/// The player-flags watch's mirror write on the active player (`0x6e0fd0`): a move in AFK, DND,
/// GM or `0x8000` (`0x6e0fe7`) stores `flags & 2` (`0x6e1023`), at the packet's step.
pub(crate) fn flags_watch(world: &mut World, old: u32, new: u32) {
    if (old ^ new) & 0x800e == 0 {
        return;
    }
    if let Some(mut mirror) = world.get_resource_mut::<AfkMirror>() {
        mirror.0 = new & 0x2;
    }
}

/// The chat's world-entry seed (`0x50df80`): 1 when the active player's flags carry AFK
/// (`0x50dfa7`), else 0, also with no active player (`0x50dfb7`).
pub(crate) fn seed_on_enter_world(world: &mut World) {
    let afk = world
        .query_filtered::<&benilla_session::net::ObjectStore, With<benilla_session::net::SelfPlayer>>()
        .iter(world)
        .next()
        .is_some_and(|store| store.0.player_flags() & 0x2 != 0);
    if let Some(mut mirror) = world.get_resource_mut::<AfkMirror>() {
        mirror.0 = u32::from(afk);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The world-entry seed stores 1 for a set AFK bit and 0 otherwise or with no active player
    /// (`0x50dfab`, `0x50dfb7`); the watch stores `flags & 2` on a `0x800e` move only (`0x6e0fe7`).
    #[test]
    fn the_mirror_is_seeded_at_entry_and_written_by_the_watch() {
        use benilla_protocol::field::FIELD_PLAYER_FLAGS;
        let mut world = World::new();
        world.insert_resource(AfkMirror(2));
        super::super::feed::enter_world(&mut world);
        assert_eq!(world.resource::<AfkMirror>().0, 0, "no active player");
        let me = world
            .spawn((
                benilla_session::net::SelfPlayer,
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                    FIELD_PLAYER_FLAGS,
                    0x22,
                )])),
            ))
            .id();
        super::super::feed::enter_world(&mut world);
        assert_eq!(world.resource::<AfkMirror>().0, 1);
        world.entity_mut(me).despawn();
        flags_watch(&mut world, 0x2, 0x22);
        assert_eq!(world.resource::<AfkMirror>().0, 1, "outside the mask");
        flags_watch(&mut world, 0x0, 0x8002);
        assert_eq!(world.resource::<AfkMirror>().0, 2);
        flags_watch(&mut world, 0x8002, 0x2);
        assert_eq!(world.resource::<AfkMirror>().0, 2);
        world.resource_mut::<AfkMirror>().0 = 1;
        flags_watch(&mut world, 0x0, 0x8000);
        assert_eq!(world.resource::<AfkMirror>().0, 0, "0x8000 alone resyncs");
    }
}
