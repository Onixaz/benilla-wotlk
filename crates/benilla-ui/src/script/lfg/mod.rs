//! The dungeon finder behind the stock `LFDFrame.lua`, `LFGFrame.lua` and `LFRFrame.lua`: the
//! client's dungeon-finder code (`0x552850`-`0x55d440`). The app pushes the dungeon tables once
//! ([`UiScript::set_lfg_catalog`]) and applies each server message through the `lfg_*` methods,
//! which keep the reference's state and fire its events; the Lua verbs read that state and queue
//! the sends ([`UiScript::take_lfg_requests`]). The state lives in the VM, so a `ReloadUI` drops
//! it; the world-enter cascade that follows asks the server for the queue and the locks again.

mod api;
mod cvar_array;
mod engine;
mod search;

#[cfg(test)]
mod tests;

pub(crate) use api::encounter_info;
use engine::Steps;
pub use engine::{
    teleport_denied as lfg_teleport_denied_lines, Catalog, LfgModel, LfgStep, Steps as LfgSteps,
};
pub use search::{LfrGroupView, LfrListView, LfrPlayerView, LfrStatsView};

/// The app's engine, its facts refreshed, moved out of the lent view so a verb's own nested reads
/// of the view find it free; [`put_back`] returns it. `None` with no view lent.
pub(crate) fn take_live() -> Option<LfgModel> {
    super::write_live(|l| l.lfg_engine().map(std::mem::take)).flatten()
}

/// Return the engine [`take_live`] moved out.
pub(crate) fn put_back(engine: LfgModel) {
    super::write_live(|l| {
        if let Some(slot) = l.lfg_engine_slot() {
            *slot = engine;
        }
    });
}

/// The dungeon finder for a reader holding the model: the app's engine, lent with the view, else
/// a test's fixture.
pub(crate) fn with<R>(model: &super::Model, f: impl FnOnce(&LfgModel) -> R) -> R {
    match take_live() {
        Some(engine) => {
            let r = f(&engine);
            put_back(engine);
            r
        }
        None => f(&model.fixture_lfg),
    }
}

/// Register the dungeon finder's globals and the raid browser's search list.
pub(super) fn install(lua: &mlua::Lua) -> mlua::Result<()> {
    api::install(lua)?;
    search::install(lua)
}

use super::ScriptValue;

/// One `LfgDungeons.dbc` row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgDungeonView {
    pub id: i32,
    pub name: String,
    pub min_level: i32,
    pub max_level: i32,
    pub target_level: i32,
    pub target_level_min: i32,
    pub target_level_max: i32,
    pub map_id: i32,
    pub difficulty: i32,
    pub flags: i32,
    pub type_id: i32,
    /// The side that sees the row, 0 Horde, 1 Alliance, -1 both.
    pub faction: i32,
    pub texture: String,
    pub expansion_level: i32,
    pub order_index: i32,
    pub group_id: i32,
    pub description: String,
}

/// One `LfgDungeonGroup.dbc` row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgGroupView {
    pub id: i32,
    pub name: String,
    pub order_index: i32,
    pub parent_group_id: i32,
    pub type_id: i32,
}

/// One `LfgDungeonExpansion.dbc` row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgExpansionView {
    pub lfg_id: i32,
    pub expansion_level: i32,
    pub hard_level_min: i32,
    pub hard_level_max: i32,
    pub target_level_min: i32,
    pub target_level_max: i32,
}

/// One `MapDifficulty.dbc` row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapDifficultyView {
    pub map_id: i32,
    pub difficulty: i32,
    pub max_players: i32,
    /// A `GlobalStrings` token.
    pub difficulty_string: String,
}

/// One `DungeonEncounter.dbc` row.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EncounterView {
    pub map_id: i32,
    pub difficulty: i32,
    pub bit: i32,
    pub name: String,
    pub icon: Option<String>,
}

/// The tables, each in file order, the order every 12340 walk over them takes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgCatalogView {
    pub dungeons: Vec<LfgDungeonView>,
    pub groups: Vec<LfgGroupView>,
    pub expansions: Vec<LfgExpansionView>,
    pub map_difficulties: Vec<MapDifficultyView>,
    pub encounters: Vec<EncounterView>,
}

/// The group facts the engine reads, the party's and the raid's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LfgPartyView {
    /// In a party: party slot 1 holds a member.
    pub in_party: bool,
    /// The raid's member count.
    pub raid_members: u32,
    /// `GetNumPartyMembers`.
    pub party_members: u32,
    /// The party's real member count: the non-battleground party's other members.
    pub real_members: u32,
    /// `SMSG_GROUP_LIST`'s LFG slot and status byte.
    pub lfg_slot: u32,
    pub lfg_flags: u8,
}

impl LfgPartyView {
    /// Party slot 1 filled or a raid member count, which picks the party's server info.
    pub fn grouped(&self) -> bool {
        self.in_party || self.raid_members != 0
    }
}

/// A name the app resolved for a guid: the player's name, class display name and realm.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgName {
    pub name: String,
    pub class_name: String,
    pub realm: String,
    /// The class token (`"WARRIOR"`), the raid browser's `class` return; empty when unknown.
    pub class_file: String,
}

/// `SMSG_LFG_UPDATE_PLAYER` or `SMSG_LFG_UPDATE_PARTY`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgUpdateView {
    pub update_type: u8,
    pub joined: bool,
    pub lfg_joined: bool,
    pub queued: bool,
    pub no_partial_clear: bool,
    pub achievements: bool,
    pub needs: [u8; 3],
    pub slots: Vec<u32>,
    pub comment: String,
}

/// `SMSG_LFG_QUEUE_STATUS`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgQueueStatusView {
    pub dungeon: u32,
    pub my_wait: i32,
    pub average_wait: i32,
    pub tank_wait: i32,
    pub healer_wait: i32,
    pub damage_wait: i32,
    pub tanks_needed: u8,
    pub healers_needed: u8,
    pub damage_needed: u8,
    pub queued_secs: u32,
}

/// One member row of `SMSG_LFG_PROPOSAL_UPDATE`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LfgProposalMemberView {
    pub roles: u32,
    pub is_local: bool,
    pub in_dungeon: bool,
    pub same_group: bool,
    pub answered: bool,
    pub accepted: bool,
}

/// `SMSG_LFG_PROPOSAL_UPDATE`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgProposalView {
    pub slot: u32,
    pub state: u8,
    pub id: u32,
    pub completed_mask: u32,
    pub silent: bool,
    pub members: Vec<LfgProposalMemberView>,
}

/// One member row of `SMSG_LFG_ROLE_CHECK_UPDATE`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LfgRoleCheckMemberView {
    pub guid: u64,
    pub confirmed: bool,
    pub roles: u32,
    pub level: u8,
}

/// `SMSG_LFG_ROLE_CHECK_UPDATE`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgRoleCheckView {
    pub state: u32,
    pub beginning: bool,
    pub slots: Vec<u32>,
    pub members: Vec<LfgRoleCheckMemberView>,
}

/// `SMSG_LFG_BOOT_PROPOSAL_UPDATE`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgBootView {
    pub in_progress: bool,
    pub did_vote: bool,
    pub my_vote: bool,
    pub target: u64,
    pub total_votes: u32,
    pub boot_votes: u32,
    pub time_left: u32,
    pub votes_needed: u32,
    pub reason: String,
}

/// A reward item: `(item entry, ItemDisplayInfo id, count)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LfgRewardItemView {
    pub item: u32,
    pub display: u32,
    pub count: u32,
}

/// A random or seasonal dungeon's rewards in `SMSG_LFG_PLAYER_INFO`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgDungeonRewardView {
    pub slot: u32,
    pub done: bool,
    pub base_money: i32,
    pub base_xp: i32,
    pub variable_money: i32,
    pub variable_xp: i32,
    pub items: Vec<LfgRewardItemView>,
}

/// One player's locks in `SMSG_LFG_PARTY_INFO` or a join result.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgMemberLocksView {
    pub guid: u64,
    pub locks: Vec<(u32, u32)>,
}

/// `SMSG_LFG_PLAYER_REWARD`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LfgCompletionRewardView {
    pub random_slot: u32,
    pub actual_slot: u32,
    pub first: bool,
    pub strangers: i32,
    pub base_money: i32,
    pub base_xp: i32,
    pub variable_money: i32,
    pub variable_xp: i32,
    pub items: Vec<LfgRewardItemView>,
}

/// A send a verb queued, in call order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LfgRequest {
    GetStatus,
    PlayerLockInfo,
    PartyLockInfo,
    Join {
        roles: u32,
        no_partial_clear: bool,
        achievements: bool,
        slots: Vec<u32>,
        needs: [u8; 3],
        comment: String,
    },
    Leave,
    ProposalResult {
        id: u32,
        accept: bool,
    },
    SetRoles(u8),
    BootVote(bool),
    Teleport(bool),
    SetComment(String),
    /// `CMSG_LFG_LFR_JOIN`: the raid browser search key, `type << 24 | dungeon`.
    LfrJoin(u32),
    /// `CMSG_LFG_LFR_LEAVE`: the joined key.
    LfrLeave(u32),
}

/// What a server message shows besides its events: an error-display line or a UI sound kit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LfgLine {
    Key(&'static str),
    /// A `%s` line with a name.
    Str(&'static str, String),
    /// A `%d` line.
    Int(&'static str, i64),
    /// A `%s` line with the coin string.
    Money(&'static str, i64),
    /// A UI sound's kit id.
    Sound(u32),
}

/// A test's dungeon finder, driven where no view is lent: each packet helper runs the engine's
/// transition on the fixture, fires its events in order and answers its lines and sounds.
#[cfg(any(test, feature = "fixtures"))]
impl super::UiScript {
    /// The fixture's tables, seeded as the app seeds them; the choice lists are built at
    /// [`Self::lfg_initialize_game`].
    pub fn set_lfg_catalog(&mut self, catalog: LfgCatalogView) {
        let catalog = Catalog::new(catalog);
        let mut model = self.model_mut();
        model.fixture_lfg.catalog = catalog.clone();
        model.lfg_catalog = catalog;
    }

    /// The game initialization (`0x55d440`) on the fixture.
    pub fn lfg_initialize_game(&mut self) {
        let mut model = self.model_mut();
        let expansion = model.account_expansion;
        model.fixture_lfg.initialize_game(expansion);
    }

    /// The fixture's class, as the client services keep it.
    pub fn set_lfg_class(&mut self, class_id: u32) {
        self.model_mut().fixture_lfg.class_id = class_id;
    }

    /// The fixture's group facts; a slot moved by the group list's setter fires `LFG_UPDATE`
    /// (`0x52c0a0`).
    pub fn set_lfg_party(&mut self, party: LfgPartyView) {
        let steps = self.model_mut().fixture_lfg.set_party(party);
        self.replay(steps);
    }

    /// The fixture's map and difficulties.
    pub fn set_lfg_world(&mut self, map_id: i32, difficulty: u32, dynamic: u32) {
        self.model_mut().fixture_lfg.world = (map_id, difficulty, dynamic);
    }

    /// The fixture's names; a raid browser list waiting on one of them fires `UPDATE_LFG_LIST`.
    pub fn set_lfg_names(&mut self, names: std::collections::HashMap<u64, LfgName>) {
        let landed = {
            let mut model = self.model_mut();
            let lfg = &mut model.fixture_lfg;
            lfg.names = names;
            lfg.search.names_landed(&lfg.names)
        };
        for _ in 0..landed {
            self.fire_event("UPDATE_LFG_LIST", Vec::new());
        }
    }

    /// A player's name answer, named or denied, on the fixture's raid browser list (`0x5528a0`).
    pub fn lfr_name_answered(&mut self, guid: u64) {
        let fires = self.model_mut().fixture_lfg.search.name_answered(guid);
        for _ in 0..fires {
            self.fire_event("UPDATE_LFG_LIST", Vec::new());
        }
    }

    /// `SMSG_UPDATE_LFG_LIST` on the fixture.
    pub fn lfr_list(&mut self, list: LfrListView) {
        let fire = {
            let mut model = self.model_mut();
            let lfg = &mut model.fixture_lfg;
            lfg.search.apply(list, &lfg.names)
        };
        if fire {
            self.fire_event("UPDATE_LFG_LIST", Vec::new());
        }
    }

    /// `SMSG_LFG_UPDATE_SEARCH` on the fixture.
    pub fn lfr_update_search(&mut self, joined: bool) {
        if self.model_mut().fixture_lfg.search.update_search(joined) {
            self.fire_event("UPDATE_LFG_LIST", Vec::new());
        }
    }

    /// The fixture's raid browser area names.
    pub fn set_lfr_area_names(&mut self, names: std::collections::HashMap<u32, String>) {
        let mut model = self.model_mut();
        let s = &mut model.fixture_lfg.search;
        for (area, name) in names {
            s.area_names.entry(area).or_insert(name);
        }
    }

    /// The fixture's reward icons.
    pub fn set_lfg_display_icons(&mut self, icons: std::collections::HashMap<u32, String>) {
        self.model_mut().fixture_lfg.display_icons = icons;
    }

    /// The party join (`0x559310`) on the fixture: the infos reset, the status ask queued, then
    /// `LFG_UPDATE(true)`.
    pub fn lfg_joining_party(&mut self) {
        self.model_mut().fixture_lfg.joining_party();
        super::calls::make(self.lua(), super::ScriptCall::Lfg(LfgRequest::GetStatus));
        self.fire_event("LFG_UPDATE", vec![ScriptValue::Bool(true)]);
    }

    /// The party info clear (`0x55b120`) on the fixture.
    pub fn lfg_clear_party_info(&mut self) {
        let steps = self.model_mut().fixture_lfg.clear_party_info();
        self.replay(steps);
    }

    /// `SMSG_LFG_UPDATE_PLAYER` on the fixture; `grouped` is the group fact at the packet.
    pub fn lfg_update_player(&mut self, update: LfgUpdateView, grouped: bool) -> Vec<LfgLine> {
        let steps = self.model_mut().fixture_lfg.update_player(update, grouped);
        self.replay(steps)
    }

    /// `SMSG_LFG_UPDATE_PARTY` on the fixture.
    pub fn lfg_update_party(&mut self, update: LfgUpdateView, grouped: bool) -> Vec<LfgLine> {
        let steps = self.model_mut().fixture_lfg.update_party(update, grouped);
        self.replay(steps)
    }

    /// `SMSG_LFG_QUEUE_STATUS` on the fixture.
    pub fn lfg_queue_status(&mut self, status: LfgQueueStatusView) {
        let now = self.now();
        let steps = self.model_mut().fixture_lfg.queue_status(status, now);
        self.replay(steps);
    }

    /// `SMSG_LFG_DISABLED` on the fixture.
    pub fn lfg_disabled(&mut self) -> Vec<LfgLine> {
        let steps = self.model_mut().fixture_lfg.disabled();
        self.replay(steps)
    }

    /// `SMSG_LFG_PROPOSAL_UPDATE` on the fixture.
    pub fn lfg_proposal(&mut self, proposal: LfgProposalView) -> Vec<LfgLine> {
        let steps = self.model_mut().fixture_lfg.proposal_update(proposal);
        self.replay(steps)
    }

    /// `SMSG_LFG_ROLE_CHECK_UPDATE` on the fixture; `names` resolves a member's name.
    pub fn lfg_role_check(
        &mut self,
        check: LfgRoleCheckView,
        player: u64,
        names: &dyn Fn(u64) -> Option<String>,
    ) -> Vec<LfgLine> {
        let steps = self
            .model_mut()
            .fixture_lfg
            .role_check_update(check, player, names);
        self.replay(steps)
    }

    /// `SMSG_LFG_ROLE_CHOSEN`.
    pub fn lfg_role_chosen(
        &mut self,
        name: Option<String>,
        accepted: bool,
        roles: u32,
    ) -> Vec<LfgLine> {
        self.replay(LfgModel::role_chosen(name, accepted, roles))
    }

    /// `SMSG_LFG_JOIN_RESULT` on the fixture.
    pub fn lfg_join_result(
        &mut self,
        result: u32,
        reason: u32,
        party_locks: Option<Vec<LfgMemberLocksView>>,
    ) -> Vec<LfgLine> {
        let steps = self
            .model_mut()
            .fixture_lfg
            .join_result(result, reason, party_locks);
        self.replay(steps)
    }

    /// `SMSG_LFG_BOOT_PROPOSAL_UPDATE` on the fixture.
    pub fn lfg_boot(&mut self, boot: LfgBootView, target_name: Option<String>) -> Vec<LfgLine> {
        let steps = self.model_mut().fixture_lfg.boot_update(boot, target_name);
        self.replay(steps)
    }

    /// `SMSG_LFG_PLAYER_INFO` on the fixture.
    pub fn lfg_player_info(&mut self, rewards: Vec<LfgDungeonRewardView>, locks: Vec<(u32, u32)>) {
        let steps = self
            .model_mut()
            .fixture_lfg
            .player_info_packet(rewards, locks);
        self.replay(steps);
    }

    /// `SMSG_LFG_PARTY_INFO` on the fixture.
    pub fn lfg_party_info(&mut self, members: Vec<LfgMemberLocksView>) {
        let steps = self.model_mut().fixture_lfg.party_info_packet(members);
        self.replay(steps);
    }

    /// `SMSG_LFG_PLAYER_REWARD` on the fixture.
    pub fn lfg_completion_reward(&mut self, reward: LfgCompletionRewardView) -> Vec<LfgLine> {
        let steps = self.model_mut().fixture_lfg.completion_reward(reward);
        self.replay(steps)
    }

    /// `SMSG_LFG_TELEPORT_DENIED`.
    pub fn lfg_teleport_denied(&mut self, reason: u32) -> Vec<LfgLine> {
        engine::teleport_denied(reason)
    }

    /// `SMSG_LFG_OFFER_CONTINUE` on the fixture.
    pub fn lfg_offer_continue(&mut self, slot: u32) {
        let steps = self.model_ref().fixture_lfg.offer_continue(slot);
        self.replay(steps);
    }

    /// `SMSG_OPEN_LFG_DUNGEON_FINDER` (`0x5528d0`).
    pub fn lfg_open_from_gossip(&mut self, slot: u32) {
        self.replay(open_from_gossip(slot));
    }

    /// Fire `steps`' events in order and answer their lines and sounds.
    fn replay(&mut self, steps: Steps) -> Vec<LfgLine> {
        let mut lines = Vec::new();
        for step in steps {
            match step {
                LfgStep::Event(event, args) => self.fire_event(event, args),
                LfgStep::Line(line) => lines.push(line),
            }
        }
        lines
    }
}

impl super::UiScript {
    /// Seed the dungeon tables the instance, calendar and tooltip verbs read, once with the VM.
    pub fn seed_lfg_catalog(&mut self, catalog: Catalog) {
        self.model_mut().lfg_catalog = catalog;
    }

    /// The sends the verbs made with no view lent to apply them.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_lfg_requests(&mut self) -> Vec<LfgRequest> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::Lfg(request) => Some(request.clone()),
            _ => None,
        })
    }
}

/// `SMSG_OPEN_LFG_DUNGEON_FINDER` (`0x5528d0`): `LFG_OPEN_FROM_GOSSIP` with the slot (`0x5528ee`).
pub fn open_from_gossip(slot: u32) -> Steps {
    vec![LfgStep::Event(
        "LFG_OPEN_FROM_GOSSIP",
        vec![ScriptValue::Int(i64::from(slot as i32))],
    )]
}
