//! The app's lifecycle state ([`ClientState`]), the roster, and the rules by which an entry commits,
//! is refused or ends.

use crate::net::{CharPick, CharRequest, CharacterLoginFailedMessage, LoggedOutMessage};
use benilla_protocol::Character;
use bevy::prelude::*;

/// The app's lifecycle: which screen owns the session.
#[derive(States, Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ClientState {
    /// Parked pre-logon at the login screen, the IO thread waiting for credentials. The realm list
    /// is no state: `GlueParent.lua`'s `GlueScreenInfo` omits it, a `DIALOG` frame over any
    /// screen.
    #[default]
    Login,
    /// Parked at the character screens, select and create, the IO thread waiting for a pick.
    CharSelect,
    /// A character is in (or entering) the world.
    InWorld,
}

/// The one "only while in the world" gate; a member's own `run_if` ANDs with it. Configured for
/// `Update` only: a set's conditions are per schedule, so a member elsewhere needs the set
/// configured there too.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InWorldGated;

/// Enter World's commit (glue state 10, `0x4d9bd0`): the loading screen goes up and the app enters
/// the world on the char-enum record, its UI loading behind the cover before the login goes out
/// (`0x4db8f5`, then `0x4db95a` on the next pass, `benilla-app`'s
/// `ui::script::LoginOwed`).
#[derive(Message, Clone, Copy, Debug)]
pub struct WorldEntryCommitted {
    pub guid: u64,
}

/// The selected realm's PvP flag is latched before zone and quest UI reads it.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RealmEntrySet;

/// Mirror the session's screen onto the engine's one-bit "is there a world" fact, in one place so
/// no transition can forget it.
pub fn publish_world_live(
    state: Res<State<ClientState>>,
    mut live: ResMut<benilla_world::schedule::WorldLive>,
) {
    let now = benilla_world::schedule::WorldLive(*state.get() == ClientState::InWorld);
    if *live != now {
        *live = now;
    }
}

/// The account roster and the pick in flight.
#[derive(Resource, Default)]
pub struct Roster {
    pub chars: Vec<Character>,
    /// The guid picked; kept in-world so a reconnect's roster is answered with it, cleared by a
    /// logout so the roster is shown.
    pub pending_pick: Option<u64>,
    /// The realm-list entry this session connected to, refreshed with each roster.
    pub realm: Option<benilla_protocol::RealmInfo>,
    /// `Cfg_Configs.dbc`'s selected realm PvP flag, latched on each world entry.
    pub pvp_realm: bool,
}

impl Roster {
    /// The connected realm's type, `Cfg_Configs.dbc`'s `RealmType` key.
    pub fn realm_type(&self) -> Option<u32> {
        self.realm.as_ref().map(|r| r.realm_type)
    }

    pub fn realm_is_pvp(&self) -> bool {
        self.pvp_realm
    }

    /// A roster with a pick in flight, for tests outside this module.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_pending_pick(chars: Vec<Character>, guid: u64) -> Self {
        Self {
            chars,
            pending_pick: Some(guid),
            ..Self::default()
        }
    }

    /// The pending pick's map, for the loading screen's art before `SMSG_LOGIN_VERIFY_WORLD`.
    pub fn pending_map(&self) -> Option<u32> {
        self.pending_row().map(|c| c.map)
    }

    /// The pending pick's level: the reference suppresses the loading tip when it arrived as 0 in
    /// `SMSG_CHAR_ENUM` (it sets `[selChar+0x10a]`); vmangos always sends a real level.
    pub fn pending_level(&self) -> Option<u8> {
        self.pending_row().map(|c| c.level)
    }

    /// The picked character's `(map, wow xyz)`, a round trip before `SMSG_LOGIN_VERIFY_WORLD`; the
    /// streamers aim at it during world entry.
    pub fn pending_entry(&self) -> Option<(u32, [f32; 3])> {
        self.pending_row()
            .map(|c| (c.map, [c.position.x, c.position.y, c.position.z]))
    }

    /// The roster row for the pick in flight: the only description of the character until the
    /// self descriptor streams in, so the in-game UI seats `UnitName("player")` from it.
    pub fn pending_row(&self) -> Option<&Character> {
        self.pending_pick
            .and_then(|g| self.chars.iter().find(|c| c.guid == g))
    }

    /// A character service's answer applied to its row, matched by guid: the name and look the
    /// in-game UI seats from [`Self::pending_row`].
    pub fn replace_row(&mut self, row: Character) {
        if let Some(c) = self.chars.iter_mut().find(|c| c.guid == row.guid) {
            *c = row;
        }
    }

    /// The roster position of the pick in flight, by guid rather than the live selection: what
    /// the reference persists as `lastCharacterIndex` at Enter World.
    pub fn pending_index(&self) -> Option<usize> {
        let guid = self.pending_pick?;
        self.chars.iter().position(|c| c.guid == guid)
    }
}

/// The 1.12 CVar the select screen remembers by: registered with default `"0"`, written
/// engine-side, named by no GlueXML.
pub const CVAR_LAST_CHARACTER: &str = "lastCharacterIndex";

/// The stored index is 0-based, `"0"` the first character: the engine's selection cell printed with
/// `"%d"` (the Lua's 1-based row less one). The config save skips a value equal to the default, so
/// row 0 writes no line.
pub fn last_character_value(row: usize) -> String {
    row.to_string()
}

/// Ask the parked IO thread to log in as `guid` and remember it as pending; the probe rig picks
/// through here too, so a reconnect re-answers with its character.
pub fn send_pick(roster: &mut Roster, pick: &CharPick, guid: u64) {
    roster.pending_pick = Some(guid);
    let _ = pick.0.send(CharRequest::Enter(guid));
}

/// Enter World's commit ([`WorldEntryCommitted`]): the world owns the session, its UI loading
/// before the login. The game init selects the first matching `Cfg_Configs` row (`0x405540`).
pub fn enter_on_commit(
    mut msgs: MessageReader<WorldEntryCommitted>,
    mut roster: ResMut<Roster>,
    realms: Res<crate::realm_select::Realms>,
    mut next: ResMut<NextState<ClientState>>,
) {
    if let Some(commit) = msgs.read().last() {
        roster.pending_pick = Some(commit.guid);
        roster.pvp_realm = roster
            .realm_type()
            .is_some_and(|realm_type| realms.pvp_rp(realm_type).0);
        next.set(ClientState::InWorld);
    }
}

/// `SMSG_CHARACTER_LOGIN_FAILED`: back to select, where the stock screen shows the refusal. The IO
/// thread announces the entry with the pick, so this undoes a half-built one. The pick must be
/// cleared, or the roster behind the refusal is auto-answered and the refused login loops.
pub fn back_on_login_refused(
    mut msgs: MessageReader<CharacterLoginFailedMessage>,
    mut roster: ResMut<Roster>,
    mut next: ResMut<NextState<ClientState>>,
) {
    if msgs.read().last().is_none() {
        return;
    }
    roster.pending_pick = None;
    roster.pvp_realm = false;
    next.set(ClientState::CharSelect);
}

/// A confirmed `/logout`: back to select, the pick cleared so the next roster is shown.
pub fn back_on_logout(
    mut msgs: MessageReader<LoggedOutMessage>,
    mut roster: ResMut<Roster>,
    mut next: ResMut<NextState<ClientState>>,
) {
    if msgs.read().next().is_some() {
        roster.pending_pick = None;
        roster.pvp_realm = false;
        next.set(ClientState::CharSelect);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The selected realm's DBC flag is sampled on each world entry, including a realm change.
    #[test]
    fn world_entry_latches_the_selected_realm_pvp_flag() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin))
            .insert_state(ClientState::CharSelect)
            .init_resource::<Roster>()
            .insert_resource(crate::realm_select::Realms::us_client())
            .add_message::<WorldEntryCommitted>()
            .add_systems(Update, enter_on_commit);

        for (realm_type, expected) in [(0, false), (1, true), (10, true), (77, false)] {
            app.world_mut().resource_mut::<Roster>().realm = Some(benilla_protocol::RealmInfo {
                name: "Probe".into(),
                address: "127.0.0.1:8085".into(),
                population: 1.0,
                characters: 1,
                realm_type,
                flags: 0,
                lock: 0,
                version: [0; 3],
                build: 0,
                category: 1,
                id: 1,
            });
            app.world_mut()
                .write_message(WorldEntryCommitted { guid: 7 });
            app.update();
            assert_eq!(app.world().resource::<Roster>().realm_is_pvp(), expected);
        }
    }
}
