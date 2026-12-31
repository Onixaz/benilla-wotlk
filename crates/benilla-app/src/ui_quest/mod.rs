//! The questgiver window's app side: the handlers fill [`QuestGiver`] and publish it with its event ([`publish_panel`]),
//! and the panel's buttons send and close inside their call ([`act`], [`select`]).

#[cfg(test)]
use benilla_ui::script::UiScript;
use std::collections::HashMap;

use benilla_protocol::messages::{
    quest_flags, QuestDetails, QuestGiverList, QuestListEntry, QuestOfferReward, QuestRequestItems,
    QuestRewardItem, QuestShareMsg,
};
use bevy::prelude::*;

use benilla_ui::script::{
    QuestActOutcome, QuestAction, QuestItemView, QuestPanel, QuestRewardSpell, QuestSelect,
    QuestSend, QuestState,
};

use crate::entities::ItemDisplays;
use crate::items::Items;
use crate::names::NameCache;
use crate::net::{ClientCommand, Guid, GuidIndex, NetCommands, ObjectStore, SelfPlayer};
#[cfg(test)]
use crate::ui_action::ui_error_text;
use crate::ui_action::{Spells, UiError};
use crate::ui_session::NpcSession;

/// The wire packet that opened the current panel.
pub(crate) enum QuestView {
    Greeting(QuestGiverList),
    Detail(QuestDetails),
    Progress(QuestRequestItems),
    Reward(QuestOfferReward),
}

/// The open questgiver window: main-thread state the panel's buttons write inside their call, lent to it ([`crate::ui_script::live::MainState`]).
#[derive(Default)]
pub(crate) struct QuestGiver {
    /// The panel's source: an NPC, a GameObject, a quest-starter item or a sharing player.
    pub(crate) npc: Option<u64>,
    /// The last published panel, kept past the close until the next publish or world entry (`0x58c692`, `0x58b956`).
    pub(crate) view: Option<QuestView>,
    /// The last detail, progress or reward packet from a giver the client did not hold. The setter (`0x58c5a0`) stored nothing for it, so `view` keeps the panel, its text, giver, sharer and quest; the publishers (`0x58dd50`, `0x58ba80`) stored the title, items and money, which lie over `view`'s until the next held publish.
    unheld: Option<QuestView>,
    /// The last unheld details' objectives, which a later unheld progress or offer leaves: their buffer is the details handler's alone (`0x58c720`).
    unheld_objectives: Option<String>,
    /// The last greeting's rows in wire order, moved out of its view: a later panel and the close keep them, and only a greeting's publish and world entry clear them (`0x58c5e2`, `0x58b979` -> `0x58b720`).
    greeting_rows: Vec<QuestListEntry>,
    /// The reference's close-on-cancel latch, written by DETAILS and OFFER_REWARD and by
    /// REQUEST_ITEMS' `closeOnCancel`, and zeroed only on world enter. Non-zero turns a plain
    /// unit's decline into the silent teardown ([`decline_leg`]). vmangos sends 1 on every DETAILS
    /// and OFFER_REWARD; REQUEST_ITEMS carries 1 on a single-quest auto-open and 0 on
    /// `COMPLETE_QUEST` (`QuestHandler.cpp:390-395`).
    pub(crate) close_on_cancel: u32,
    /// The reference's already-acted latch, set by `AcceptQuest` and by a re-opening
    /// `DeclineQuest`, which keeps the panel up; both refuse while it is set until a panel publish
    /// clears it ([`Self::open`]).
    pub(crate) acted: bool,
    /// The reference's chosen-reward cell: the chosen reward's item id, latched by `GetQuestReward`
    /// for the turn-in's item line, and zeroed by a panel publish, world enter and the turn-in.
    pub(crate) chosen_reward: u32,
    /// A refusal handler's lines, shown in its turn, each a GlobalStrings key and its fills.
    messages: Vec<UiError>,
    /// The refused quests waiting on their template, one per packet (`0x6cda95` registers each).
    failed_waits: Vec<u32>,
    /// The last refusal's reason (`0xc9eb04`), which a waiting line reads as it prints.
    failed_reason: u32,
}

/// The per-unit dialog statuses `SMSG_QUESTGIVER_STATUS` stores on each unit (`[unit+0xcb8]`), apart from the window, so they outlive its close: the markers', the minimap's and the click's read.
#[derive(Resource, Default)]
pub(crate) struct QuestStatuses {
    /// Per-guid dialog status, the `!`/`?` marker's value.
    statuses: HashMap<u64, u32>,
    /// The dialog statuses dropped at the reference's typemask-8 lookup (GameObject answers, which
    /// vmangos sends), per guid, so a live probe can tell a drop from a query never sent.
    refused: HashMap<u64, u32>,
    refused_count: u32,
}

impl QuestGiver {
    /// Open (or replace) the window with a fresh wire view for `npc`.
    pub(crate) fn open(&mut self, npc: u64, mut view: QuestView) {
        if let QuestView::Greeting(list) = &mut view {
            self.greeting_rows = std::mem::take(&mut list.quests);
        }
        self.npc = Some(npc);
        self.view = Some(view);
        self.unheld = None;
        self.unheld_objectives = None;
        // The reference clears the already-acted latch and the chosen reward on every panel
        // publish.
        self.acted = false;
        self.chosen_reward = 0;
    }

    /// A panel packet in its handler's turn, `held` the setter's lookup of its giver; returns the event its publisher fires.
    pub(crate) fn publish(&mut self, held: bool, npc: u64, mut view: QuestView) -> &'static str {
        if held {
            let event = panel_event(view.panel());
            self.open(npc, view);
            return event;
        }
        // The publisher runs past the setter's miss (`0x6d030c`, `0x6d082f`, `0x6d0a15`, `0x6d0d68`).
        let event = match &mut view {
            // Its rows join the last greeting's, which only the setter clears (`0x58c5e2`).
            QuestView::Greeting(list) => {
                self.greeting_rows.append(&mut list.quests);
                return "QUEST_GREETING";
            }
            QuestView::Progress(_) => "QUEST_PROGRESS",
            // Details and offer share a publisher, which picks by the panel still stored (`0x58df94`).
            QuestView::Detail(_) | QuestView::Reward(_) => match self.view {
                Some(QuestView::Detail(_)) => "QUEST_DETAIL",
                _ => "QUEST_COMPLETE",
            },
        };
        if let QuestView::Detail(d) = &view {
            self.unheld_objectives = Some(d.objectives.clone());
        }
        self.unheld = Some(view);
        event
    }

    /// The reward choices as the last publisher stored them.
    fn choices(&self) -> &[QuestRewardItem] {
        match (&self.unheld, &self.view) {
            (Some(QuestView::Detail(d)), _) => &d.choices,
            (Some(QuestView::Reward(o)), _) | (_, Some(QuestView::Reward(o))) => &o.choices,
            (_, Some(QuestView::Detail(d))) => &d.choices,
            _ => &[],
        }
    }

    /// The window is open while it has a giver, which is what the close tests (`0x58ca85`).
    pub(crate) fn is_open(&self) -> bool {
        self.npc.is_some()
    }

    /// The `"questnpc"` unit (`0x6081b0`): the panel's inform guid, a detail panel's sharer, when
    /// set, else its source; nobody with the window closed.
    pub(crate) fn quest_npc(&self) -> Option<u64> {
        match self.view.as_ref() {
            Some(QuestView::Detail(d)) if d.sharer != 0 => Some(d.sharer),
            _ => self.npc,
        }
    }

    /// The close zeroes the giver and the inform guid alone (`0x58cb6b`, `0x58cb77`); the panel and its quest stay until the next publish or world entry (`0x58c692`, `0x58c698`; `0x58b956`, `0x58b95b`), so the verbs still pass their panel test.
    pub(crate) fn clear(&mut self) {
        self.npc = None;
        if let Some(QuestView::Detail(d)) = self.view.as_mut() {
            d.sharer = 0;
        }
    }

    /// Queue a refusal line; its key's catalog row picks the surface.
    pub(crate) fn push_message(&mut self, msg: UiError) {
        self.messages.push(msg);
    }

    pub(crate) fn take_messages(&mut self) -> Vec<UiError> {
        std::mem::take(&mut self.messages)
    }

    /// The UI world entry's quest part (`0x58b940`): the giver, the panel and its quest zeroed with no event (`0x58b942`-`0x58b974`), its lists, text and items cleared (`0x58b979`, `0x58b97e`), and the close-on-cancel latch and the chosen reward zeroed.
    pub(crate) fn enter_world(&mut self) {
        self.clear();
        self.view = None;
        self.unheld = None;
        self.unheld_objectives = None;
        self.greeting_rows.clear();
        self.close_on_cancel = 0;
        self.chosen_reward = 0;
    }

    pub(crate) fn clear_session(&mut self) {
        self.clear();
        self.view = None;
        self.unheld = None;
        self.unheld_objectives = None;
        self.greeting_rows.clear();
        self.messages.clear();
        self.failed_waits.clear();
        self.close_on_cancel = 0;
        self.acted = false;
        self.chosen_reward = 0;
    }
}

impl QuestStatuses {
    pub(crate) fn set_status(&mut self, npc: u64, status: u32) {
        self.statuses.insert(npc, status);
    }

    /// Every stored dialog status, which [`crate::quest_markers`] renders.
    pub(crate) fn statuses(&self) -> &HashMap<u64, u32> {
        &self.statuses
    }

    /// Drop the status of every guid `live` rejects: the reference keeps it on the unit
    /// (`unit+0xcb8`), so it dies with the object, and a map needs the prune.
    pub(crate) fn retain_statuses(&mut self, live: impl Fn(u64) -> bool) {
        self.statuses.retain(|&npc, _| live(npc));
        // The refusals follow the same lifetime.
        self.refused.retain(|&npc, _| live(npc));
    }

    /// Drop one guid's status when it stops being a questgiver, as the reference's teardown does.
    pub(crate) fn clear_status(&mut self, npc: u64) {
        self.statuses.remove(&npc);
    }

    pub(crate) fn refuse_status(&mut self, npc: u64, status: u32) {
        self.refused.insert(npc, status);
        self.refused_count = self.refused_count.saturating_add(1);
    }

    pub(crate) fn refused_for(&self, npc: u64) -> Option<u32> {
        self.refused.get(&npc).copied()
    }

    pub(crate) fn refused_count(&self) -> u32 {
        self.refused_count
    }

    /// One guid's stored dialog status; the markers read the whole map instead.
    #[allow(dead_code)]
    pub(crate) fn status(&self, npc: u64) -> Option<u32> {
        self.statuses.get(&npc).copied()
    }

    /// The session's end: every unit and its status go with it.
    pub(crate) fn clear_session(&mut self) {
        self.statuses.clear();
    }
}

/// `SMSG_QUESTGIVER_QUEST_INVALID`'s `QuestFailedReason` as a GlobalStrings key, per 12340's
/// jump table on `reason - 1` (`0x6cd7d2`-`0x6cd7e1`), whose default, `ERR_QUEST_NEED_PREREQS`,
/// takes reason 0 and everything unlisted.
pub(crate) fn questgiver_invalid_key(reason: u32) -> &'static str {
    match reason {
        1 => "ERR_QUEST_FAILED_LOW_LEVEL",                // msgId 0x97
        6 => "ERR_QUEST_FAILED_WRONG_RACE",               // msgId 0x99
        7 => "ERR_QUEST_ALREADY_DONE",                    // msgId 0x9f
        12 => "ERR_QUEST_ONLY_ONE_TIMED",                 // msgId 0x9c
        13 | 18 => "ERR_QUEST_ALREADY_ON",                // msgId 0x9e
        16 => "ERR_QUEST_FAILED_EXPANSION",               // msgId 0x9b
        21 => "ERR_QUEST_FAILED_MISSING_ITEMS",           // msgId 0x98
        23 => "ERR_QUEST_FAILED_NOT_ENOUGH_MONEY",        // msgId 0x9a
        26 => "ERR_QUEST_FAILED_TOO_MANY_DAILY_QUESTS_I", // msgId 0x22e, `%d` 25
        27 => "ERR_QUEST_FAILED_CAIS",                    // msgId 0x234
        29 => "ERR_QUEST_ALREADY_DONE_DAILY",             // msgId 0xa0
        _ => "ERR_QUEST_NEED_PREREQS",                    // msgId 0x9d, the default
    }
}

/// The daily cap the two `TOO_MANY_DAILY_QUESTS_I` arms print (`0x6cd827`, `0x6cdaf6`).
pub(crate) const DAILY_QUEST_CAP: i64 = 25;

/// `SMSG_QUESTGIVER_QUEST_FAILED`'s reason as a GlobalStrings key, per 12340's jump table on
/// `reason - 4` (`0x6cdab5`-`0x6cdac4`); each `%s` line's fill is the quest's title.
pub(crate) fn questgiver_failed_key(reason: u32) -> &'static str {
    match reason {
        4 | 16 | 50 => "ERR_QUEST_FAILED_BAG_FULL_S", // msgId 0x95
        17 => "ERR_QUEST_FAILED_MAX_COUNT_S",         // msgId 0x96
        74 => "ERR_QUEST_FAILED_TOO_MANY_DAILY_QUESTS_I", // msgId 0x22e, `%d` 25
        _ => "ERR_QUEST_FAILED_S",                    // msgId 0x94
    }
}

pub(crate) mod daily;
pub(crate) mod lines;
mod net;
pub(crate) mod rewards;

pub(crate) use lines::coin_text;

/// The UI world entry's quest part (`0x5281d6` -> `0x58b940`), on a login and after every load.
pub(crate) fn enter_world(world: &mut World) {
    if let Some(mut quest) = world.get_non_send_resource_mut::<QuestGiver>() {
        quest.enter_world();
    }
    // The published panel's text and items go with it (`0x58b979` -> `0x58b720`, `0x58b97e` -> `0x58b7d0`).
    crate::ui_script::live::with_live_world(world, |script| script.set_quest(None));
}

/// The UI world leave's quest part (`0x528cec` -> `0x58dd30`): the window's close (`0x58ca70`) on the open quest with a decline owed, in the leave's turn after the parts ahead of it.
pub(crate) fn leave_world(world: &mut World) {
    crate::ui_script::live::in_turn(world, |w| {
        let quest = w
            .get_non_send_resource::<QuestGiver>()
            .and_then(view_quest)
            .unwrap_or(0);
        giver_finished(w, false, quest, true);
    });
}

pub(crate) struct UiQuestPlugin;

impl Plugin for UiQuestPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        lines::register(app);
        app.init_non_send_resource::<QuestGiver>()
            .init_resource::<QuestStatuses>()
            .init_resource::<TrivialQuestTracking>();
    }
}

/// Whether the minimap tracks low-level quests (`0x57bf30`), which shows the low-level quest
/// markers over their givers: the engine's own state, written inside the tracking load.
#[derive(Resource, Default, PartialEq)]
pub(crate) struct TrivialQuestTracking(pub(crate) bool);

/// The tracking load's flip of the low-level quest type (`0x57e0d4`), which re-picks every visible object's marker (`0x57e0e0` -> `0x745da0`); the minimap's game init clears it with no walk (`0x583849`).
pub(crate) fn set_trivial_tracking(world: &mut World, on: bool) {
    if let Some(mut tracking) = world.get_resource_mut::<TrivialQuestTracking>() {
        tracking.set_if_neq(TrivialQuestTracking(on));
    }
}

impl QuestView {
    fn panel(&self) -> QuestPanel {
        match self {
            QuestView::Greeting(_) => QuestPanel::Greeting,
            QuestView::Detail(_) => QuestPanel::Detail,
            QuestView::Progress(_) => QuestPanel::Progress,
            QuestView::Reward(_) => QuestPanel::Reward,
        }
    }
}

impl NpcSession for QuestGiver {
    /// `None` for a quest-starter item, whose guid the range guard would read as a despawned giver
    /// and close the panel at once. The drain still sends to the item guid, which vmangos resolves
    /// as a giver (`QuestHandler.cpp:109`).
    fn npc(&self) -> Option<u64> {
        self.npc.filter(|g| !benilla_protocol::guid::is_item(*g))
    }

    fn close(&mut self) {
        self.clear();
    }
}

/// A greeting row is active when its wire icon is 3 or 4 and available otherwise, never by the
/// quest log (gossip's rows too). vmangos's 3 and 4 are `DIALOG_STATUS_INCOMPLETE` and
/// `_REWARD_REP` (`QuestDef.h:118-130`), and it marks an auto-complete quest, never in the log,
/// `_REWARD_REP` (`Player.cpp:12577`).
pub(crate) fn row_is_active(icon: u32) -> bool {
    matches!(icon, 3 | 4)
}

/// An available row with icon 0 is one-click: its select sends `COMPLETE_QUEST`, not `QUERY_QUEST`.
/// vmangos never sends icon 0 on this packet.
pub(crate) fn row_is_one_click(icon: u32) -> bool {
    icon == 0
}

/// One greeting pool as `(quest_id, wire icon)` rows; the icon feeds [`row_is_one_click`].
type Pool = Vec<(u32, u32)>;

/// One wire item row for Lua; the name and quality are `None` and white until the template lands.
fn resolve_item(
    it: &QuestRewardItem,
    items: &Items,
    icons: Option<&ItemDisplays>,
    commands: &NetCommands,
) -> QuestItemView {
    let template = items.template(it.item_id, 0, commands);
    let name = template.map(|t| t.name.clone());
    let quality = template.map(|t| t.quality).unwrap_or(1);
    let texture = crate::ui_items::item_icon(icons, it.display_id);
    // `GetQuestItemLink`'s payload; `None` until the template gives the name and quality.
    let link = name
        .as_ref()
        .map(|n| crate::ui_items::item_link(it.item_id, n, quality));
    QuestItemView {
        name,
        texture,
        count: it.count,
        quality,
        item_id: it.item_id,
        usable: true, // the getter's can-use test (`0x58d32c`) clears it
        link,
    }
}

fn resolve_items(
    src: &[QuestRewardItem],
    items: &Items,
    icons: Option<&ItemDisplays>,
    commands: &NetCommands,
) -> Vec<QuestItemView> {
    src.iter()
        .map(|it| resolve_item(it, items, icons, commands))
        .collect()
}

/// The quest's reward spell from `rewSpell`, named through `Spell.dbc`; 0 is none, and an id the
/// catalog lacks still counts, with nothing to paint. `cast` is `rewSpellCast`, the spell cast at
/// turn-in.
pub(crate) fn reward_spell_view(
    spell_id: u32,
    cast: i32,
    spells: Option<&Spells>,
) -> Option<QuestRewardSpell> {
    if spell_id == 0 {
        return None;
    }
    let d = spells.and_then(|s| s.catalog.get(spell_id));
    Some(QuestRewardSpell {
        spell_id,
        name: d.map(|d| d.name.clone()),
        texture: d.and_then(|d| d.icon.clone()),
        // `isTradeskillSpell`: `Spell.dbc` col 6 `Attributes` bit `0x20`.
        tradeskill: d.is_some_and(|d| d.attributes & 0x20 != 0),
        // `isSpellLearned`: the cast spell has a learn-spell (36) or learn-pet-spell (57) effect.
        learned: u32::try_from(cast)
            .ok()
            .and_then(|c| spells?.catalog.get(c))
            .is_some_and(|c| c.effects.iter().any(|&e| e == 36 || e == 57)),
    })
}

fn snapshot(
    giver: &QuestGiver,
    items: &Items,
    icons: Option<&ItemDisplays>,
    commands: &NetCommands,
    macros: &crate::npc_text::MacroContext,
    spells: Option<&Spells>,
) -> Option<QuestState> {
    // The wire sends quest text unexpanded; the client substitutes `$N`, `$B` and `$G`.
    let sub = |t: &str| crate::npc_text::substitute(t, macros);
    // Nothing was ever stored: the panel global is zero, a greeting.
    let blank = QuestState {
        panel: QuestPanel::Greeting,
        ..Default::default()
    };
    let mut state = match giver.unheld.as_ref().or(giver.view.as_ref()) {
        None if giver.greeting_rows.is_empty() => return None,
        None => blank,
        Some(QuestView::Greeting(l)) => QuestState {
            panel: QuestPanel::Greeting,
            greeting: sub(&l.greeting),
            ..Default::default()
        },
        Some(QuestView::Detail(d)) => QuestState {
            panel: QuestPanel::Detail,
            title: sub(&d.title),
            body: sub(&d.details),
            objectives: sub(&d.objectives),
            choices: resolve_items(&d.choices, items, icons, commands),
            rewards: resolve_items(&d.rewards, items, icons, commands),
            reward_money: d.extra.money.max(0) as u32,
            // A negative reward is a cost: `GetQuestMoneyToGet` (`0x58de68`-`0x58de70`).
            required_money: d.extra.money.min(0).unsigned_abs(),
            reward_spell: reward_spell_view(d.extra.spell, d.extra.spell_cast, spells),
            ..Default::default()
        },
        Some(QuestView::Progress(p)) => QuestState {
            panel: QuestPanel::Progress,
            title: sub(&p.title),
            body: sub(&p.request_text),
            required: resolve_items(&p.required_items, items, icons, commands),
            required_money: p.required_money,
            completable: p.is_complete,
            ..Default::default()
        },
        Some(QuestView::Reward(o)) => QuestState {
            panel: QuestPanel::Reward,
            title: sub(&o.title),
            body: sub(&o.offer_text),
            choices: resolve_items(&o.choices, items, icons, commands),
            rewards: resolve_items(&o.rewards, items, icons, commands),
            reward_money: o.extra.money.max(0) as u32,
            // The cost the stock Complete button confirms (`QuestFrame.lua:94-101`).
            required_money: o.extra.money.min(0).unsigned_abs(),
            reward_spell: reward_spell_view(o.extra.spell, o.extra.spell_cast, spells),
            ..Default::default()
        },
    };
    // Over a miss, the panel and the text the setter stores are the kept panel's (`0x58c692`, `0x58c6a3`), as are the objectives unless details wrote new ones (`0x58c720`).
    if giver.unheld.is_some() {
        let (panel, body, greeting) = match giver.view.as_ref() {
            Some(QuestView::Greeting(l)) => (QuestPanel::Greeting, "", l.greeting.as_str()),
            Some(QuestView::Detail(d)) => (QuestPanel::Detail, d.details.as_str(), ""),
            Some(QuestView::Progress(p)) => (QuestPanel::Progress, p.request_text.as_str(), ""),
            Some(QuestView::Reward(o)) => (QuestPanel::Reward, o.offer_text.as_str(), ""),
            None => (QuestPanel::Greeting, "", ""),
        };
        state.panel = panel;
        state.body = sub(body);
        state.greeting = sub(greeting);
        let kept = match giver.view.as_ref() {
            Some(QuestView::Detail(d)) => Some(&d.objectives),
            _ => None,
        };
        if let Some(objectives) = giver.unheld_objectives.as_ref().or(kept) {
            state.objectives = sub(objectives);
        }
    }
    // The row getters test the count alone, never the panel (`0x58bdd3`, `0x58be03`, `0x58be6f`, `0x58bf10`).
    state.greeting_quests = giver
        .greeting_rows
        .iter()
        .map(|q| benilla_ui::script::GossipQuestRow {
            quest_id: q.quest_id,
            title: q.title.clone(),
            // The wire's level is a signed word: -1 scales to the player.
            level: q.level as i32,
            active: row_is_active(q.icon),
            daily: q.flags & quest_flags::DAILY != 0,
            repeatable: q.repeatable,
        })
        .collect();
    Some(state)
}

fn panel_event(panel: QuestPanel) -> &'static str {
    match panel {
        QuestPanel::Greeting => "QUEST_GREETING",
        QuestPanel::Detail => "QUEST_DETAIL",
        QuestPanel::Progress => "QUEST_PROGRESS",
        QuestPanel::Reward => "QUEST_COMPLETE",
    }
}

/// The panel as its publisher stores it (`0x58dd50`, `0x58ba80`): the text, the item rows as the item cache answers now, the extras and flags.
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
fn panel_state(
    giver: NonSend<QuestGiver>,
    objects: crate::net::Objects,
    items: Res<Items>,
    icons: Option<Res<ItemDisplays>>,
    commands: Res<NetCommands>,
    names: Res<NameCache>,
    states: Res<crate::world_state::WorldStates>,
    self_q: Query<(&ObjectStore, &Guid), With<SelfPlayer>>,
    spells: Option<Res<Spells>>,
    (go_templates, materials): (
        Res<crate::go_templates::GameObjectTemplates>,
        Option<Res<crate::ui_item_text::PageMaterials>>,
    ),
    // A PvP realm (`Cfg_Configs.dbc`'s `PlayerKillingAllowed`), where `QuestFlagsPVP` answers nil (set at `0x4055c7`).
    (rewards, roster): (
        rewards::RewardInputs,
        Option<Res<crate::char_select::Roster>>,
    ),
) -> Option<QuestState> {
    let player = crate::npc_text::player_identity(&self_q, &names, &commands);
    let mut st = snapshot(
        &giver,
        &items,
        icons.as_deref(),
        &commands,
        &crate::npc_text::MacroContext {
            subject: player.as_ref(),
            states: &states,
            achievement: None,
        },
        spells.as_deref(),
    )?;
    // The background is the source object's material, never a creature's and never on the wire (`GetQuestBackgroundMaterial`).
    st.background_material = giver.npc.and_then(|source| {
        crate::ui_item_text::object_material(
            source,
            &objects,
            &items,
            &go_templates,
            materials.as_deref(),
            &commands,
        )
    });
    let published = giver.unheld.as_ref().or(giver.view.as_ref());
    let (Some(view), Some((store, _))) = (published, self_q.iter().next()) else {
        return Some(st);
    };
    let name = player.as_ref().map_or("", |p| p.name.as_str());
    let (extra, flags, suggested) = match view {
        QuestView::Detail(d) => (Some(&d.extra), d.flags, d.suggested_players),
        QuestView::Reward(o) => (Some(&o.extra), o.quest_flags, o.suggested_players),
        QuestView::Progress(p) => (None, p.quest_flags, p.suggested_players),
        QuestView::Greeting(_) => (None, 0, 0),
    };
    if let Some(e) = extra {
        st.extras = rewards.for_panel(e, &store.0, name);
    }
    st.suggested_group = suggested;
    st.flags_pvp =
        flags & quest_flags::FLAGS_PVP != 0 && !roster.as_ref().is_some_and(|r| r.realm_is_pvp());
    st.auto_accept = flags & quest_flags::AUTO_ACCEPT != 0;
    st.is_daily = flags & quest_flags::DAILY != 0;
    st.is_weekly = flags & quest_flags::WEEKLY != 0;
    Some(st)
}

/// A panel packet's publish and `event` (`0x58dfb5`, `0x58bb4c`, `0x58dfc9`, `0x58ba77`), with none the stored panel's, in the handler's turn; a different giver's open window closes first (`0x58c6cc`).
pub(crate) fn publish_panel(world: &mut World, event: Option<&'static str>) {
    let state = match world.run_system_cached(panel_state) {
        Ok(state) => state,
        Err(e) => {
            warn!("ui_quest: the panel was not published: {e}");
            return;
        }
    };
    crate::ui_script::live::with_live_world(world, |script| {
        let event = event.or_else(|| state.as_ref().map(|s| panel_event(s.panel)));
        script.set_quest(state);
        // The panel events carry no argument: the frame reads `UnitName("npc")` (`QuestFrame.lua:63`).
        if let Some(event) = event {
            script.fire_event(event, vec![]);
        }
    });
}

/// The setter's lookup (`0x58c5bb`): `npc` held as an item, unit or GameObject (`0x58c5c7`, `0x58c5d0`), our own player among the units.
fn holds_giver(world: &World, npc: u64) -> bool {
    world
        .get_resource::<GuidIndex>()
        .and_then(|i| i.0.get(&npc).copied())
        .and_then(|e| world.get::<ObjectStore>(e))
        .is_some_and(is_giver)
}

/// `TYPEMASK_ITEM | TYPEMASK_UNIT | TYPEMASK_GAMEOBJECT`.
fn is_giver(object: &ObjectStore) -> bool {
    object.0.type_mask() & 0x2a != 0
}

/// The set-current's interact target (`0x58c5bb`-`0x58c6cc`): a giver held as an item, unit or GameObject (`0x58c5c7`, `0x58c5d0`) takes it, unless it is a GameObject already holding it (`0x58c6a9`-`0x58c6c6`).
pub(crate) fn take_interact_target(world: &mut World, npc: u64) {
    let held = holds_giver(world, npc);
    let target = world
        .get_resource::<crate::ui_session::InteractTarget>()
        .and_then(|t| t.0);
    if held && !(benilla_protocol::guid::is_gameobject(npc) && target == Some(npc)) {
        crate::ui_session::set_interact_target(world, npc);
    }
}

/// The questgiver window's close (`0x58ca70`): nothing with no giver (`0x58ca85`); a decline owed
/// to a giver that resolves to a player object (`0x58ca91`-`0x58cb1f`, type mask `0x10` at
/// `0x58caa5`); unless `keep_open`, the giver zeroed and `QUEST_FINISHED` fired (`0x58cb6b`,
/// `0x58cb98`). The panel's text stays, as the publisher's globals do.
pub(crate) fn giver_finished(world: &mut World, keep_open: bool, quest: u32, decline: bool) {
    let Some(giver) = world.get_non_send_resource::<QuestGiver>() else {
        return;
    };
    let Some(npc) = giver.npc else {
        return;
    };
    let resolved_player = world
        .get_resource::<GuidIndex>()
        .and_then(|i| i.0.get(&npc).copied())
        .and_then(|e| world.get::<ObjectStore>(e))
        .is_some_and(|s| s.0.type_mask() & 0x10 != 0);
    if decline && resolved_player {
        let to = giver.quest_npc().unwrap_or(npc);
        if let Some(net) = world.get_resource::<NetCommands>() {
            let _ = net.0.send(ClientCommand::QuestPushResult {
                sharer: to,
                quest,
                msg: QuestShareMsg::DECLINE_QUEST,
            });
        }
    }
    if keep_open {
        return;
    }
    world.non_send_resource_mut::<QuestGiver>().clear();
    // With no gossip menu held, the interact target is cleared on the old giver (`0x58cb83`-`0x58cb8a`).
    let gossip_held = world
        .get_resource::<crate::ui_gossip::GossipState>()
        .is_some_and(|g| g.npc.is_some());
    if !gossip_held {
        crate::ui_session::clear_interact_target(world, npc);
    }
    crate::ui_script::live::with_live_world(world, |script| {
        script.fire_event("QUEST_FINISHED", vec![]);
    });
}

/// The interaction close's quest leg (`0x512f16`): the walk-away and every other window's close end the quest window with a decline owed (`0x512f1a`).
pub(crate) fn close_interaction(world: &mut World) {
    giver_finished(world, false, 0, true);
}

/// What `DeclineQuest` (`0x58ce2f`) and the quest close (`0x58caa5`) read off the giver's resolved
/// object: its `OBJECT_FIELD_TYPE` mask and `UNIT_NPC_FLAGS`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GiverObject {
    pub(crate) type_mask: u32,
    pub(crate) npc_flags: u32,
}

/// The close's decline owed to a sharing player (`0x58caa5`-`0x58cb1f`): sent only when the giver
/// resolves to a held player object (`type_mask & 0x10`), to the inform guid when set, else the
/// source, naming the open quest.
fn close_quest(
    npc: u64,
    reply_to: u64,
    quest: u32,
    giver_obj: Option<GiverObject>,
    commands: &NetCommands,
) {
    if giver_obj.is_some_and(|o| o.type_mask & 0x10 != 0) {
        debug!("ui_quest: closing {npc:#x}'s shared quest {quest} — declining it");
        let _ = commands.0.send(ClientCommand::QuestPushResult {
            sharer: reply_to,
            quest,
            msg: QuestShareMsg::DECLINE_QUEST,
        });
    }
}

/// The leg of `DeclineQuest()`'s core a source takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeclineLeg {
    /// The already-acted latch is set or the source does not resolve.
    Nothing,
    /// The teardown: declines to a sharer, closes the window.
    Teardown,
    /// A gossip-flagged unit: `CMSG_GOSSIP_HELLO`; the window stays.
    GossipHello,
    /// A plain unit: `CMSG_QUESTGIVER_HELLO`; the window stays.
    QuestgiverHello,
    /// A GameObject: its right-click, the use; the window stays.
    UseObject,
}

/// `DeclineQuest`'s fork (`0x58ce00`) over the resolved object (`0x58ce2f`, type mask `0x1`). In
/// order:
///
/// 1. the already-acted latch set (`0x58ce09`), or the source not resolved to a held object
///    (`0x58ce3b`): nothing;
/// 2. a unit (`type_mask & 0x8`) with the gossip NPC flag (`0x1`), with our player found
///    (`0x58ce44`-`0x58ce64`): `CMSG_GOSSIP_HELLO`, whatever the close-on-cancel latch says;
///    with no player it falls to 3;
/// 3. an item or player (`type_mask & 0x12`, `0x58ce88`), or a non-zero close-on-cancel latch
///    (`0x58ce8c`): the teardown (`0x58ce9d`);
/// 4. a GameObject (`type_mask & 0x20`, `0x58ceab`): its right-click `[vtbl+0xb0]` (`0x711140`),
///    the use (`0x58ceb2`);
/// 5. anything else: `CMSG_QUESTGIVER_HELLO` (`0x58cece`).
fn decline_leg(
    acted: bool,
    close_on_cancel: u32,
    giver_obj: Option<GiverObject>,
    own_player: bool,
) -> DeclineLeg {
    if acted {
        return DeclineLeg::Nothing;
    }
    let Some(obj) = giver_obj.filter(|o| o.type_mask & 0x1 != 0) else {
        return DeclineLeg::Nothing;
    };
    if obj.type_mask & 0x8 != 0
        && obj.npc_flags & crate::target::cursor_mode::npc_flags::GOSSIP != 0
        && own_player
    {
        return DeclineLeg::GossipHello;
    }
    if obj.type_mask & 0x12 != 0 || close_on_cancel != 0 {
        return DeclineLeg::Teardown;
    }
    if obj.type_mask & 0x20 != 0 {
        return DeclineLeg::UseObject;
    }
    DeclineLeg::QuestgiverHello
}

/// The open panel's quest, `None` on a greeting.
fn view_quest(giver: &QuestGiver) -> Option<u32> {
    giver.view.as_ref().and_then(|v| match v {
        QuestView::Detail(d) => Some(d.quest_id),
        QuestView::Progress(p) => Some(p.quest_id),
        QuestView::Reward(o) => Some(o.quest_id),
        QuestView::Greeting(_) => None,
    })
}

/// The close's teardown inside a button's call (`0x58ca70`): the decline owed, the giver zeroed, `QUEST_FINISHED` owed (`0x58cb6b`, `0x58cb98`).
fn teardown(
    giver: &mut QuestGiver,
    npc: u64,
    giver_obj: Option<GiverObject>,
    commands: &NetCommands,
) -> QuestActOutcome {
    let reply_to = giver.quest_npc().unwrap_or(npc);
    close_quest(
        npc,
        reply_to,
        view_quest(giver).unwrap_or(0),
        giver_obj,
        commands,
    );
    giver.clear();
    QuestActOutcome {
        finished: true,
        ..Default::default()
    }
}

/// `SelectAvailableQuest` (`0x58cc20`) and `SelectActiveQuest` (`0x58ccb0`) inside their call: the last greeting's row sent to the giver whatever its panel (`0x58cc27`, `0x58ccb7`), refused while the already-acted latch is set (`0x58cc2f`, `0x58ccbf`) and without our player (`0x58cc57`, `0x58cce8`).
pub(crate) fn select(
    giver: &mut QuestGiver,
    sel: QuestSelect,
    commands: &NetCommands,
    own_player: bool,
) -> QuestActOutcome {
    let none = QuestActOutcome::default();
    // The giver as it stands, zero once a close took it: no select tests it (`0x58cc71`, `0x58cc8f`).
    let npc = giver.npc.unwrap_or(0);
    let (mut active, mut available): (Pool, Pool) = (Vec::new(), Vec::new());
    for q in &giver.greeting_rows {
        if row_is_active(q.icon) {
            active.push((q.quest_id, q.icon));
        } else {
            available.push((q.quest_id, q.icon));
        }
    }
    let pool = if sel.active { &active } else { &available };
    let Some(&(quest, icon)) = sel.index.checked_sub(1).and_then(|i| pool.get(i as usize)) else {
        debug!("ui_quest: greeting select {sel:?} out of range — ignored");
        return none;
    };
    if giver.acted || !own_player {
        return none;
    }
    // `SelectActiveQuest` triggers its tutorial, then sends COMPLETE_QUEST and sets the latch (`0x58ccea`, `0x58cd08`, `0x58cd0d`).
    if sel.active {
        return turn_in(QuestSend::Complete { quest });
    }
    // `SelectAvailableQuest` sends COMPLETE_QUEST for a one-click row, else QUERY_QUEST, with no tutorial (`0x58cc76`, `0x58cc94`).
    let cmd = if row_is_one_click(icon) {
        ClientCommand::QuestgiverComplete { npc, quest }
    } else {
        ClientCommand::QuestgiverQuery { npc, quest }
    };
    let _ = commands.0.send(cmd);
    giver.acted = true;
    none
}

/// A turn-in verb past its gates: tutorial `0x21` first, its send owed after it (`0x58ccea`, `0x58cf74`, `0x58d00b`).
fn turn_in(send: QuestSend) -> QuestActOutcome {
    QuestActOutcome {
        tutorial: Some(crate::tutorial::id::QUEST_TURN_IN),
        send: Some(send),
        ..Default::default()
    }
}

/// A turn-in verb's send after its tutorial's listeners, to the giver as it then stands, zero once a close took it (`0x58cb6b`), and the acted latch after it (`0x58cd08`, `0x58cd0d`; `0x58cf8b`, `0x58cf90`; `0x58d02f`, `0x58d03a`).
pub(crate) fn send(giver: &mut QuestGiver, send: QuestSend, commands: &NetCommands) {
    let npc = giver.npc.unwrap_or(0);
    let _ = commands.0.send(match send {
        QuestSend::Complete { quest } => ClientCommand::QuestgiverComplete { npc, quest },
        QuestSend::RequestReward { quest } => ClientCommand::QuestgiverRequestReward { npc, quest },
        QuestSend::ChooseReward { quest, choice } => {
            ClientCommand::QuestgiverChooseReward { npc, quest, choice }
        }
    });
    giver.acted = true;
}

/// A panel button inside its call: `AcceptQuest` (`0x58cd20`), `DeclineQuest` (`0x58ce00`), `CloseQuest` (`0x58d35a` -> `0x58ca70`), `CompleteQuest` (`0x58cf40`) and `GetQuestReward` (`0x58cfa0`); `giver_obj` is the giver's resolved object (`None` when it is not held in the object table), and `own_player` whether the active guid finds our player, which the accept, the two turn-ins and the decline's gossip leg need (`0x58cd53`, `0x58cf72`, `0x58cfd3`, `0x58ce64`).
pub(crate) fn act(
    giver: &mut QuestGiver,
    action: QuestAction,
    commands: &NetCommands,
    giver_obj: Option<GiverObject>,
    own_player: bool,
) -> QuestActOutcome {
    let none = QuestActOutcome::default();
    let quest = view_quest(giver);
    match action {
        // Nothing with no giver (`0x58ca85`).
        QuestAction::Close => match giver.npc {
            Some(npc) => teardown(giver, npc, giver_obj, commands),
            None => none,
        },
        QuestAction::Decline => {
            // A zeroed giver resolves to no object (`0x58ce3b`).
            let Some(npc) = giver.npc else {
                return none;
            };
            let leg = decline_leg(giver.acted, giver.close_on_cancel, giver_obj, own_player);
            debug!("ui_quest: decline on {npc:#x} — {leg:?}");
            match leg {
                DeclineLeg::Nothing => none,
                // `0x58ce9d`.
                DeclineLeg::Teardown => teardown(giver, npc, giver_obj, commands),
                DeclineLeg::GossipHello => {
                    let _ = commands.0.send(ClientCommand::GossipHello { guid: npc });
                    giver.acted = true;
                    none
                }
                DeclineLeg::QuestgiverHello => {
                    let _ = commands.0.send(ClientCommand::QuestgiverHello { npc });
                    giver.acted = true;
                    none
                }
                DeclineLeg::UseObject => {
                    giver.acted = true;
                    QuestActOutcome {
                        use_object: Some(npc),
                        ..Default::default()
                    }
                }
            }
        }
        // Refused while the already-acted latch is set, and off the detail panel (`0x58cd26`).
        QuestAction::Accept => {
            let Some(QuestView::Detail(d)) =
                giver.view.as_ref().filter(|_| own_player && !giver.acted)
            else {
                return none;
            };
            let Some(quest) = quest else {
                return none;
            };
            // A shared quest is accepted toward its sharer, the details' start-cheat byte riding along (`0x58cd65`, `0x58cd7d`); a closed window's accept goes to the zero giver.
            let to = match (d.sharer, giver.npc) {
                (0, npc) => npc.unwrap_or(0),
                (sharer, _) => sharer,
            };
            let start_cheat = u32::from(d.start_cheat);
            let _ = commands.0.send(ClientCommand::QuestgiverAccept {
                npc: to,
                quest,
                start_cheat,
            });
            giver.acted = true;
            // With the giver already zeroed the accept ends at its latch (`0x58cdb2`).
            if giver.npc.is_none() {
                return none;
            }
            // The send, the giver zeroed, `QUEST_FINISHED` in the call (`0x58cdc5`, `0x58cded`).
            // With no gossip held, the caller clears the interact target on the giver (`0x58cdb7`, `0x58cde4` -> `0x518d50`).
            giver.clear();
            QuestActOutcome {
                finished: true,
                ..Default::default()
            }
        }
        // Once per panel, from the progress panel, with our player: the tutorial, then the send (`0x58cf40`, `0x58cf49`, `0x58cf72`, `0x58cf76`).
        QuestAction::Continue => {
            if giver.acted || !own_player || !matches!(giver.view, Some(QuestView::Progress(_))) {
                return none;
            }
            match quest {
                Some(quest) => turn_in(QuestSend::RequestReward { quest }),
                None => none,
            }
        }
        // From the reward panel, with our player, once (`0x58cfa3`, `0x58cfd3`, `0x58cfd5`).
        QuestAction::Reward(choice) => {
            if !own_player || giver.acted || !matches!(giver.view, Some(QuestView::Reward(_))) {
                return none;
            }
            let Some(quest) = quest else {
                return none;
            };
            // With choices offered, one out of range is refused and the chosen row's item latched ahead of the tutorial (`0x58cff1`-`0x58cff9`, `0x58d005`).
            let choices = giver.choices();
            if !choices.is_empty() {
                let Some(row) = usize::try_from(choice).ok().and_then(|i| choices.get(i)) else {
                    return QuestActOutcome {
                        invalid: true,
                        ..Default::default()
                    };
                };
                giver.chosen_reward = row.item_id;
            }
            // The wire takes the choice floored at 0 (`0x58d01c`).
            let choice = choice.max(0) as u32;
            turn_in(QuestSend::ChooseReward { quest, choice })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::dialog_status;

    fn triple(id: u32) -> QuestRewardItem {
        QuestRewardItem {
            item_id: id,
            count: 1,
            display_id: 100 + id,
        }
    }

    #[test]
    fn greeting_split_reads_the_wire_icon() {
        // 3 = DIALOG_STATUS_INCOMPLETE, 4 = DIALOG_STATUS_REWARD_REP.
        assert!(row_is_active(3));
        assert!(row_is_active(4));
        // 5 = DIALOG_STATUS_AVAILABLE, 2 = DIALOG_STATUS_CHAT.
        assert!(!row_is_active(5));
        assert!(!row_is_active(2));
        // Every other value is available, including ones vmangos never sends.
        for icon in [0, 1, 6, 7, 100, u32::MAX] {
            assert!(!row_is_active(icon), "icon {icon} must fall to AVAILABLE");
        }
    }

    /// vmangos marks an auto-complete quest's row `DIALOG_STATUS_REWARD_REP` though the quest is
    /// never in the log (`Player.cpp:12577`).
    #[test]
    fn an_autocomplete_row_is_active_though_it_is_not_in_the_log() {
        const REWARD_REP: u32 = 4;
        assert!(
            row_is_active(REWARD_REP),
            "an auto-complete turn-in must bin ACTIVE without ever entering the quest log"
        );
        assert!(!row_is_one_click(REWARD_REP), "it is active, not one-click");
    }

    #[test]
    fn the_one_click_flag_is_icon_zero_alone() {
        assert!(row_is_one_click(0));
        for icon in [1, 2, 3, 4, 5, u32::MAX] {
            assert!(!row_is_one_click(icon));
        }
    }

    #[test]
    fn an_item_giver_is_not_an_npc_session() {
        let item = 0x4000_0000_0000_0BAD_u64; // HIGHGUID_ITEM
        let creature = 0xF130_0000_00C5_0001_u64; // HIGHGUID_UNIT
        let detail = |npc: u64| {
            QuestView::Detail(QuestDetails {
                npc,
                quest_id: 373,
                title: "The Unsent Letter".into(),
                details: String::new(),
                objectives: String::new(),
                auto_launched: false,
                choices: Vec::new(),
                rewards: Vec::new(),
                ..Default::default()
            })
        };
        let mut giver = QuestGiver::default();
        giver.open(item, detail(item));
        assert_eq!(NpcSession::npc(&giver), None, "an item is not a live NPC");
        assert_eq!(giver.npc, Some(item), "the wire address is unchanged");
        giver.open(creature, detail(creature));
        assert_eq!(NpcSession::npc(&giver), Some(creature));
    }

    #[test]
    fn detail_snapshot_carries_text_and_rows() {
        let mut giver = QuestGiver::default();
        giver.open(
            0x42,
            QuestView::Detail(QuestDetails {
                npc: 0x42,
                quest_id: 100,
                title: "A Threat Within".into(),
                details: "Kill kobolds, $N.".into(),
                objectives: "Slay 10.".into(),
                auto_launched: true,
                choices: vec![triple(2000)],
                rewards: vec![triple(3000)],
                extra: benilla_protocol::messages::QuestExtraRewards {
                    money: 1234,
                    ..Default::default()
                },
                ..Default::default()
            }),
        );
        assert!(giver.is_open());
        let items = Items::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let player = crate::npc_text::Subject {
            name: "Tri".into(),
            race: 1,
            class: 1,
            gender: 0,
        };
        let snap = snapshot(
            &giver,
            &items,
            None,
            &commands,
            &crate::npc_text::MacroContext {
                subject: Some(&player),
                states: &crate::world_state::WorldStates::default(),
                achievement: None,
            },
            None,
        )
        .expect("open");
        assert_eq!(snap.panel, QuestPanel::Detail);
        assert_eq!(snap.title, "A Threat Within");
        assert_eq!(snap.body, "Kill kobolds, Tri.");
        assert_eq!(snap.objectives, "Slay 10.");
        assert_eq!(snap.choices.len(), 1);
        assert_eq!(snap.rewards.len(), 1);
        assert_eq!(snap.reward_money, 1234);
        // No template yet: no name, and white.
        assert!(snap.rewards[0].name.is_none());
        assert_eq!(snap.rewards[0].quality, 1);
    }

    #[test]
    fn progress_snapshot_carries_completability() {
        let mut giver = QuestGiver::default();
        giver.open(
            0x42,
            QuestView::Progress(QuestRequestItems {
                npc: 0x42,
                quest_id: 100,
                title: "A Threat Within".into(),
                request_text: "Bring me the tusks.".into(),
                emote_delay: 0,
                emote: 0,
                close_on_cancel: 1,
                quest_flags: 0,
                suggested_players: 0,
                required_money: 500,
                required_items: vec![triple(2001)],
                is_complete: true,
            }),
        );
        let items = Items::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let snap = snapshot(
            &giver,
            &items,
            None,
            &commands,
            &crate::npc_text::MacroContext {
                subject: None,
                states: &crate::world_state::WorldStates::default(),
                achievement: None,
            },
            None,
        )
        .unwrap();
        assert_eq!(snap.panel, QuestPanel::Progress);
        assert_eq!(snap.required.len(), 1);
        assert_eq!(snap.required_money, 500);
        assert!(snap.completable);
    }

    #[test]
    fn status_store_survives_close() {
        let (mut giver, mut statuses) = (QuestGiver::default(), QuestStatuses::default());
        statuses.set_status(0x99, dialog_status::AVAILABLE);
        giver.open(
            0x99,
            QuestView::Greeting(QuestGiverList {
                npc: 0x99,
                greeting: "Hi".into(),
                emote_delay: 0,
                emote: 0,
                quests: vec![],
            }),
        );
        giver.clear();
        assert!(!giver.is_open());
        assert_eq!(statuses.status(0x99), Some(dialog_status::AVAILABLE));
    }

    /// Reasons 2 to 5 sit inside the handler's jump table and still take its default.
    #[test]
    fn questgiver_invalid_keys_match_the_reference_table() {
        assert_eq!(questgiver_invalid_key(13), "ERR_QUEST_ALREADY_ON");
        assert_eq!(questgiver_invalid_key(1), "ERR_QUEST_FAILED_LOW_LEVEL");
        assert_eq!(questgiver_invalid_key(6), "ERR_QUEST_FAILED_WRONG_RACE");
        assert_eq!(questgiver_invalid_key(12), "ERR_QUEST_ONLY_ONE_TIMED");
        assert_eq!(questgiver_invalid_key(21), "ERR_QUEST_FAILED_MISSING_ITEMS");
        assert_eq!(
            questgiver_invalid_key(23),
            "ERR_QUEST_FAILED_NOT_ENOUGH_MONEY"
        );
        assert_eq!(questgiver_invalid_key(7), "ERR_QUEST_ALREADY_DONE");
        assert_eq!(questgiver_invalid_key(16), "ERR_QUEST_FAILED_EXPANSION");
        assert_eq!(questgiver_invalid_key(18), "ERR_QUEST_ALREADY_ON");
        assert_eq!(
            questgiver_invalid_key(26),
            "ERR_QUEST_FAILED_TOO_MANY_DAILY_QUESTS_I"
        );
        assert_eq!(questgiver_invalid_key(27), "ERR_QUEST_FAILED_CAIS");
        assert_eq!(questgiver_invalid_key(29), "ERR_QUEST_ALREADY_DONE_DAILY");
        for reason in [0, 2, 3, 4, 5, 11, 14, 19, 20, 22, 28, 30, 99, u32::MAX] {
            assert_eq!(
                questgiver_invalid_key(reason),
                "ERR_QUEST_NEED_PREREQS",
                "reason {reason} must take the ref's `ja` default"
            );
        }
    }

    #[test]
    fn questgiver_failed_keys_match_the_reference_table() {
        assert_eq!(questgiver_failed_key(4), "ERR_QUEST_FAILED_BAG_FULL_S");
        assert_eq!(questgiver_failed_key(50), "ERR_QUEST_FAILED_BAG_FULL_S");
        assert_eq!(questgiver_failed_key(16), "ERR_QUEST_FAILED_BAG_FULL_S");
        assert_eq!(questgiver_failed_key(17), "ERR_QUEST_FAILED_MAX_COUNT_S");
        assert_eq!(
            questgiver_failed_key(74),
            "ERR_QUEST_FAILED_TOO_MANY_DAILY_QUESTS_I"
        );
        for reason in [0, 1, 5, 18, 49, 51, 73, 75] {
            assert_eq!(questgiver_failed_key(reason), "ERR_QUEST_FAILED_S");
        }
    }

    /// Reads the install's `GlobalStrings.lua`; skips without it.
    #[test]
    fn every_quest_refusal_key_resolves_in_the_real_global_strings() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).expect("open chain");
        let src = chain
            .read_file("Interface\\FrameXML\\GlobalStrings.lua")
            .expect("GlobalStrings.lua in the chain");
        let s = benilla_ui::script::UiScript::new().expect("VM");
        s.run(&String::from_utf8_lossy(&src)).expect("runs clean");
        let g = |key: &str| s.lua().globals().get::<String>(key).ok();

        for reason in 0..=60u32 {
            for key in [
                questgiver_invalid_key(reason),
                questgiver_failed_key(reason),
            ] {
                let text = g(key).unwrap_or_default();
                assert!(!text.is_empty(), "{key} (reason {reason}) missing");
            }
            // The FAILED family names the quest; the INVALID family never does.
            assert!(g(questgiver_failed_key(reason))
                .unwrap_or_default()
                .contains("%s"));
            assert!(!g(questgiver_invalid_key(reason))
                .unwrap_or_default()
                .contains("%s"));
        }
        assert_eq!(
            ui_error_text(&UiError::key(questgiver_invalid_key(13)), &g).as_deref(),
            Some("You are already on that quest")
        );
        assert_eq!(
            ui_error_text(&UiError::s(questgiver_failed_key(4), "A Threat Within"), &g).as_deref(),
            Some("A Threat Within failed: Inventory is full.")
        );
        // The log-full line takes no fill.
        assert_eq!(
            ui_error_text(&UiError::key("ERR_QUEST_LOG_FULL"), &g).as_deref(),
            Some("Your quest log is full.")
        );
    }

    // ── DeclineQuest and CloseQuest ──────────────────────────────────────────────

    /// Run `lua` on a window open on `giver` with the close-on-cancel latch at `close_on_cancel`
    /// and return the sends; `npc_flags` streams the giver with those flags, `None` leaves it
    /// unstreamed.
    fn drain_after(
        giver: u64,
        npc_flags: Option<u32>,
        close_on_cancel: u32,
        lua: &str,
    ) -> Vec<ClientCommand> {
        drain_world(giver, npc_flags, close_on_cancel, lua).1
    }

    /// [`drain_after`], keeping the world so a test can read the [`QuestGiver`] afterwards.
    fn drain_world(
        giver: u64,
        npc_flags: Option<u32>,
        close_on_cancel: u32,
        lua: &str,
    ) -> (App, Vec<ClientCommand>) {
        let view = QuestView::Detail(QuestDetails {
            npc: giver,
            quest_id: 1,
            title: "A Threat Within".into(),
            details: String::new(),
            objectives: String::new(),
            auto_launched: close_on_cancel != 0,
            choices: Vec::new(),
            rewards: Vec::new(),
            ..Default::default()
        });
        drain_view(giver, npc_flags, close_on_cancel, view, lua)
    }

    /// [`drain_world`] on any panel, our player held.
    fn drain_view(
        giver: u64,
        npc_flags: Option<u32>,
        close_on_cancel: u32,
        view: QuestView,
        lua: &str,
    ) -> (App, Vec<ClientCommand>) {
        drain_view_as(giver, npc_flags, close_on_cancel, view, true, lua)
    }

    /// [`drain_view`] with or without our player: the active guid's object, held with the player type (`0x4d3790`, `0x4d4db0`, mask `0x10`).
    fn drain_view_as(
        giver: u64,
        npc_flags: Option<u32>,
        close_on_cancel: u32,
        view: QuestView,
        own_player: bool,
        lua: &str,
    ) -> (App, Vec<ClientCommand>) {
        let (mut app, rx) = rig_view(giver, npc_flags, close_on_cancel, view, own_player);
        // The verbs send and close inside the chunk's own calls.
        crate::ui_script::live::with_live_world(app.world_mut(), |s| s.run(lua).unwrap());
        let sent = rx.try_iter().collect();
        (app, sent)
    }

    /// The world [`drain_view_as`] runs its chunk on, and the wire's far end.
    fn rig_view(
        giver: u64,
        npc_flags: Option<u32>,
        close_on_cancel: u32,
        view: QuestView,
        own_player: bool,
    ) -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        const ME: u64 = 0x1;
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.insert_resource(NetCommands(tx));
        app.init_resource::<GuidIndex>();
        if own_player {
            let fields = benilla_protocol::ObjectFields::from_pairs(&[(
                benilla_protocol::field::FIELD_OBJECT_TYPE,
                0x19,
            )]);
            let me = app.world_mut().spawn(ObjectStore(fields)).id();
            app.insert_resource(crate::net::SelfGuid(Some(ME)));
            app.world_mut().resource_mut::<GuidIndex>().0.insert(ME, me);
        }
        app.insert_resource(crate::tutorial::Tutorials::banked_for_test());
        if let Some(flags) = npc_flags {
            let type_mask = if benilla_protocol::guid::is_player(giver) {
                0x19
            } else if benilla_protocol::guid::is_item(giver) {
                0x03
            } else if benilla_protocol::guid::is_gameobject(giver) {
                0x21
            } else {
                0x09
            };
            let fields = benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, type_mask),
                (benilla_protocol::field::FIELD_UNIT_NPC_FLAGS, flags),
            ]);
            let e = app.world_mut().spawn(ObjectStore(fields)).id();
            app.world_mut()
                .resource_mut::<GuidIndex>()
                .0
                .insert(giver, e);
        }
        let mut quest = QuestGiver::default();
        quest.open(giver, view);
        // The latch is written by the packet, after the open (as `net::quest_detail` does).
        quest.close_on_cancel = close_on_cancel;
        app.insert_non_send_resource(quest);
        app.insert_non_send_resource(UiScript::new().unwrap());
        (app, rx)
    }

    /// The sends as their debug text, in order.
    fn wire(sent: &[ClientCommand]) -> Vec<String> {
        sent.iter().map(|c| format!("{c:?}")).collect()
    }

    /// The tutorials the calls triggered inside them, by bank A's bits (`0x530840`, `0x5308c5`).
    fn tutorials(app: &mut App) -> Vec<u32> {
        app.world_mut()
            .resource_mut::<crate::tutorial::Tutorials>()
            .take_shown_for_test()
    }

    /// The GameObject uses the calls queued, in call order.
    fn object_uses(app: &mut App) -> Vec<u64> {
        app.world_mut()
            .non_send_resource_mut::<UiScript>()
            .take_script_calls()
            .into_iter()
            .filter_map(|c| match c {
                benilla_ui::script::ScriptCall::InteractObject(guid) => Some(guid),
                _ => None,
            })
            .collect()
    }

    /// 12340's accept raises no tutorial (`0x58cd20`); the three turn-in verbs raise theirs before
    /// the send (`0x58ccea`, `0x58cf74`, `0x58d00b`), and an available row's select raises none.
    #[test]
    fn the_turn_in_verbs_raise_the_tutorial_and_accept_does_not() {
        use crate::tutorial::id::QUEST_TURN_IN;
        let (mut app, sent) = drain_world(NPC, Some(0), 0, "AcceptQuest()");
        assert!(matches!(
            sent.as_slice(),
            [ClientCommand::QuestgiverAccept { .. }]
        ));
        assert!(tutorials(&mut app).is_empty(), "accept triggers nothing");

        let greeting = || {
            QuestView::Greeting(benilla_protocol::messages::QuestGiverList {
                npc: NPC,
                quests: vec![
                    benilla_protocol::messages::QuestListEntry {
                        quest_id: 5,
                        icon: 3,
                        ..Default::default()
                    },
                    benilla_protocol::messages::QuestListEntry {
                        quest_id: 6,
                        icon: 8,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            })
        };
        let (mut app, _) = drain_view(NPC, Some(0), 0, greeting(), "SelectActiveQuest(1)");
        assert_eq!(tutorials(&mut app), [QUEST_TURN_IN]);
        let (mut app, _) = drain_view(NPC, Some(0), 0, greeting(), "SelectAvailableQuest(1)");
        assert!(tutorials(&mut app).is_empty());

        let progress = QuestView::Progress(QuestRequestItems {
            npc: NPC,
            quest_id: 1,
            is_complete: true,
            ..Default::default()
        });
        let (mut app, sent) = drain_view(NPC, Some(0), 0, progress, "CompleteQuest()");
        assert!(matches!(
            sent.as_slice(),
            [ClientCommand::QuestgiverRequestReward { .. }]
        ));
        assert_eq!(tutorials(&mut app), [QUEST_TURN_IN]);

        let reward = QuestView::Reward(benilla_protocol::messages::QuestOfferReward {
            npc: NPC,
            quest_id: 1,
            ..Default::default()
        });
        let (mut app, sent) = drain_view(NPC, Some(0), 0, reward, "GetQuestReward(0)");
        assert!(matches!(
            sent.as_slice(),
            [ClientCommand::QuestgiverChooseReward { .. }]
        ));
        assert_eq!(tutorials(&mut app), [QUEST_TURN_IN]);
    }

    fn progress_view() -> QuestView {
        QuestView::Progress(QuestRequestItems {
            npc: NPC,
            quest_id: 1,
            is_complete: true,
            ..Default::default()
        })
    }

    fn reward_view(choices: &[u32]) -> QuestView {
        QuestView::Reward(benilla_protocol::messages::QuestOfferReward {
            npc: NPC,
            quest_id: 1,
            choices: choices.iter().map(|&id| triple(id)).collect(),
            ..Default::default()
        })
    }

    fn greeting_view() -> QuestView {
        use benilla_protocol::messages::{QuestGiverList, QuestListEntry};
        let row = |quest_id, icon| QuestListEntry {
            quest_id,
            icon,
            ..Default::default()
        };
        QuestView::Greeting(QuestGiverList {
            npc: NPC,
            quests: vec![row(5, 3), row(6, 8)],
            ..Default::default()
        })
    }

    /// A listener of the turn-in tutorial that sends a tutorial flag, so the wire shows where the event stood.
    const FLAG_AT_THE_TUTORIAL: &str =
        "local f = CreateFrame('Frame') f:RegisterEvent('TUTORIAL_TRIGGER') \
         f:SetScript('OnEvent', function() FlagTutorial(5) end) ";

    /// The three turn-in verbs trigger tutorial `0x21` and run its listeners before their send (`0x58ccea` then `0x58cd08`; `0x58cf76` then `0x58cf8b`; `0x58d00d` then `0x58d02f`).
    #[test]
    fn a_turn_in_verbs_tutorial_listener_runs_ahead_of_its_send() {
        for (view, verb, send) in [
            (
                greeting_view(),
                "SelectActiveQuest(1)",
                ClientCommand::QuestgiverComplete { npc: NPC, quest: 5 },
            ),
            (
                progress_view(),
                "CompleteQuest()",
                ClientCommand::QuestgiverRequestReward { npc: NPC, quest: 1 },
            ),
            (
                reward_view(&[]),
                "GetQuestReward(0)",
                ClientCommand::QuestgiverChooseReward {
                    npc: NPC,
                    quest: 1,
                    choice: 0,
                },
            ),
        ] {
            let lua = format!("{FLAG_AT_THE_TUTORIAL}{verb}");
            let (mut app, sent) = drain_view(NPC, Some(0), 0, view, &lua);
            assert_eq!(
                wire(&sent),
                wire(&[ClientCommand::TutorialFlag { id: 4 }, send]),
                "{verb}"
            );
            assert!(app.world_mut().non_send_resource::<QuestGiver>().acted);
        }
    }

    /// With `showTutorials` off the trigger flags the tutorial and sends the flag, still ahead of the verb's send (`0x530884`-`0x53088d`, then `0x58cf8b`).
    #[test]
    fn with_tutorials_off_the_flag_leaves_ahead_of_the_turn_in() {
        let (mut app, rx) = rig_view(NPC, Some(0), 0, progress_view(), true);
        app.world_mut()
            .resource_mut::<crate::tutorial::Tutorials>()
            .mute_for_test();
        crate::ui_script::live::with_live_world(app.world_mut(), |s| {
            s.run("CompleteQuest()").unwrap()
        });
        let sent: Vec<_> = rx.try_iter().collect();
        assert_eq!(
            wire(&sent),
            wire(&[
                ClientCommand::TutorialFlag { id: 0x21 },
                ClientCommand::QuestgiverRequestReward { npc: NPC, quest: 1 },
            ])
        );
    }

    /// The acted latch is set after the send (`0x58cf90`, `0x58d03a`), so a tutorial listener's own call passes the latch's test and sends too (`0x58cf49`); the chosen row's item is latched with the call (`0x58d005`).
    #[test]
    fn the_acted_latch_is_set_after_the_send_not_at_the_gate() {
        let again = "N = 0 local f = CreateFrame('Frame') f:RegisterEvent('TUTORIAL_TRIGGER')              f:SetScript('OnEvent', function() N = N + 1 if N == 1 then CompleteQuest() end end)              CompleteQuest() CompleteQuest()";
        let (_, sent) = drain_view(NPC, Some(0), 0, progress_view(), again);
        let send = || ClientCommand::QuestgiverRequestReward { npc: NPC, quest: 1 };
        assert_eq!(
            wire(&sent),
            wire(&[send(), send()]),
            "the nested call, then the outer; the third is latched out"
        );

        let (mut app, sent) =
            drain_view(NPC, Some(0), 0, reward_view(&[70, 71]), "GetQuestReward(2)");
        assert!(matches!(
            sent.as_slice(),
            [ClientCommand::QuestgiverChooseReward { choice: 1, .. }]
        ));
        let giver = app.world_mut().non_send_resource::<QuestGiver>();
        assert_eq!(giver.chosen_reward, 71);
    }

    /// Without our player the accept, the selects and the turn-ins do nothing: no tutorial, no send, no latch (`0x58cd53`, `0x58cc57`, `0x58cce8`, `0x58cf72`, `0x58cfd3`); the close needs none (`0x58ca70`).
    #[test]
    fn the_questgiver_verbs_need_our_player_object() {
        let detail = || {
            QuestView::Detail(QuestDetails {
                npc: NPC,
                quest_id: 1,
                ..Default::default()
            })
        };
        for (view, verb) in [
            (detail(), "AcceptQuest()"),
            (greeting_view(), "SelectActiveQuest(1)"),
            (greeting_view(), "SelectAvailableQuest(1)"),
            (progress_view(), "CompleteQuest()"),
            (reward_view(&[70]), "GetQuestReward(1)"),
            (reward_view(&[70]), "GetQuestReward(5)"),
        ] {
            let (mut app, sent) = drain_view_as(NPC, Some(0), 0, view, false, verb);
            assert!(sent.is_empty(), "{verb}: {sent:?}");
            assert!(tutorials(&mut app).is_empty(), "{verb}");
            let giver = app.world_mut().non_send_resource::<QuestGiver>();
            assert!(!giver.acted && giver.is_open(), "{verb}");
            assert_eq!(giver.chosen_reward, 0, "{verb}");
        }
        let (mut app, _) = drain_view_as(NPC, Some(0), 0, detail(), false, "CloseQuest()");
        assert!(!app.world_mut().non_send_resource::<QuestGiver>().is_open());
    }

    /// A choice out of range raises only past the panel, player and latch tests, with choices offered (`0x58cfa3`, `0x58cfd3`, `0x58cfd5`, `0x58cff1`-`0x58cff9`, `0x58d65c`); it triggers and sends nothing.
    #[test]
    fn a_reward_choice_out_of_range_raises_only_past_the_gates() {
        let raises = |view, own_player, lua: &str| {
            let chunk = format!("OK = pcall(function() {lua} end)");
            let (mut app, sent) = drain_view_as(NPC, Some(0), 0, view, own_player, &chunk);
            let raised = crate::ui_script::live::with_live_world(app.world_mut(), |s| {
                !s.eval::<bool>("return OK").unwrap()
            })
            .unwrap();
            (raised, sent.len(), tutorials(&mut app))
        };
        for bad in ["GetQuestReward()", "GetQuestReward(0)", "GetQuestReward(3)"] {
            assert_eq!(
                raises(reward_view(&[70, 71]), true, bad),
                (true, 0, vec![]),
                "{bad}"
            );
            assert_eq!(
                raises(reward_view(&[70, 71]), false, bad),
                (false, 0, vec![]),
                "{bad}"
            );
            assert_eq!(
                raises(progress_view(), true, bad),
                (false, 0, vec![]),
                "{bad}"
            );
        }
        // Latched by the first call, the second's bad choice is not looked at.
        let (raised, sent, _) = raises(
            reward_view(&[70, 71]),
            true,
            "GetQuestReward(1) GetQuestReward(3)",
        );
        assert_eq!((raised, sent), (false, 1));
        // No choices offered: any choice passes, floored at 0 on the wire (`0x58cfec`, `0x58d01c`).
        let (_, sent) = drain_view(NPC, Some(0), 0, reward_view(&[]), "GetQuestReward(7)");
        assert!(matches!(
            sent.as_slice(),
            [ClientCommand::QuestgiverChooseReward { choice: 6, .. }]
        ));
        let (_, sent) = drain_view(NPC, Some(0), 0, reward_view(&[]), "GetQuestReward()");
        assert!(matches!(
            sent.as_slice(),
            [ClientCommand::QuestgiverChooseReward { choice: 0, .. }]
        ));
    }

    /// A GameObject's decline re-uses the object through its right-click and keeps the window
    /// (`0x58ceab`-`0x58cebf`); with the close-on-cancel latch set it takes the teardown.
    #[test]
    fn declining_a_gameobjects_quest_uses_the_object_again() {
        const CHEST: u64 = 0xF110_0000_0000_0042; // HIGHGUID_GAMEOBJECT
        let (mut app, sent) = drain_world(CHEST, Some(0), 0, "DeclineQuest() DeclineQuest()");
        assert!(sent.is_empty(), "{sent:?}");
        assert_eq!(object_uses(&mut app), [CHEST], "once: the acted latch");
        assert!(app.world().non_send_resource::<QuestGiver>().is_open());

        let (mut app, sent) = drain_world(CHEST, Some(0), 1, "DeclineQuest()");
        assert!(sent.is_empty(), "{sent:?}");
        assert!(object_uses(&mut app).is_empty());
        assert!(!app.world().non_send_resource::<QuestGiver>().is_open());
    }

    const SHARER: u64 = 0x0000_0000_0000_002A; // HIGHGUID_PLAYER: a zero high word
    const NPC: u64 = 0xF130_0000_0000_0007; // HIGHGUID_UNIT

    /// `AcceptQuest` clears the interact target inside its call unless a gossip menu holds one (`0x58cdb7`, `0x58cde4` -> `0x518d50`), and a gossip menu on the NPC keeps it.
    #[test]
    fn accept_clears_the_interact_target_unless_a_gossip_menu_holds_it() {
        use crate::ui_gossip::GossipState;
        use crate::ui_session::InteractTarget;
        for gossip in [None, Some(NPC)] {
            let (mut app, _) = drain_world(NPC, Some(0), 0, "");
            app.insert_resource(InteractTarget::holding(NPC))
                .init_resource::<GossipState>();
            app.world_mut().resource_mut::<GossipState>().npc = gossip;
            let mut at_call = None;
            crate::ui_script::live::with_live_world(app.world_mut(), |s| {
                s.run("AcceptQuest()").unwrap();
                at_call = crate::ui_script::live::interact_target();
            });
            assert!(!app.world().non_send_resource::<QuestGiver>().is_open());
            assert_eq!(
                app.world().resource::<InteractTarget>().0,
                gossip,
                "the target clears only with no gossip menu on it"
            );
            let _ = at_call;
        }
    }

    /// Both verbs reach the teardown when the sharer resolves to a held player object:
    /// `CloseQuest` directly (`0x58caa5`), `DeclineQuest` through its player leg (`0x58ce88`).
    #[test]
    fn every_way_out_of_a_shared_quest_answers_the_sharer() {
        for verb in ["DeclineQuest()", "CloseQuest()"] {
            let sent = drain_after(SHARER, Some(0), 0, verb);
            assert!(
                matches!(
                    sent.as_slice(),
                    [ClientCommand::QuestPushResult {
                        sharer: SHARER,
                        quest: 1,
                        msg: QuestShareMsg::DECLINE_QUEST,
                    }]
                ),
                "{verb} must answer the sharer, naming the open quest: {sent:?}"
            );
        }
    }

    /// A player or item giver that has left the object table resolves to nothing: `DeclineQuest`
    /// does nothing and keeps the window (`0x58ce3b`), and `CloseQuest` closes without sending a
    /// decline (`0x58caa5`).
    #[test]
    fn an_unheld_player_or_item_giver_is_ignored_by_decline_and_sends_no_close_decline() {
        const ITEM: u64 = 0x4000_0000_0000_0099;
        for giver in [SHARER, ITEM] {
            let (app, sent) = drain_world(giver, None, 0, "DeclineQuest()");
            assert!(sent.is_empty(), "unheld {giver:#x}: {sent:?}");
            assert!(
                app.world().non_send_resource::<QuestGiver>().is_open(),
                "DeclineQuest on an unheld giver leaves the window up (`0x58ce3b`)"
            );

            let (app, sent) = drain_world(giver, None, 0, "CloseQuest()");
            assert!(
                sent.is_empty(),
                "CloseQuest on an unheld {giver:#x} sends no decline (`0x58caa5`): {sent:?}"
            );
            assert!(!app.world().non_send_resource::<QuestGiver>().is_open());
        }
    }

    #[test]
    fn ending_the_session_on_an_npc_reopens_its_list() {
        use crate::target::cursor_mode::npc_flags;

        let sent = drain_after(NPC, Some(0), 0, "DeclineQuest()");
        assert!(
            matches!(
                sent.as_slice(),
                [ClientCommand::QuestgiverHello { npc: NPC }]
            ),
            "a plain questgiver gets QUESTGIVER_HELLO: {sent:?}"
        );

        let sent = drain_after(NPC, Some(npc_flags::GOSSIP), 0, "DeclineQuest()");
        assert!(
            matches!(sent.as_slice(), [ClientCommand::GossipHello { guid: NPC }]),
            "a gossip-flagged NPC gets GOSSIP_HELLO: {sent:?}"
        );
    }

    /// The close-on-cancel latch's one reader.
    #[test]
    fn a_non_zero_latch_suppresses_a_plain_units_reopen() {
        let sent = drain_after(NPC, Some(0), 1, "DeclineQuest()");
        assert!(sent.is_empty(), "flag 1 suppresses the re-open: {sent:?}");
    }

    /// `CloseQuest` tears the window down; `DeclineQuest` bails first and leaves it.
    #[test]
    fn an_unstreamed_giver_ends_the_session_silently() {
        let (app, sent) = drain_world(NPC, None, 0, "CloseQuest()");
        assert!(sent.is_empty(), "no unit, no re-open: {sent:?}");
        assert!(!app.world().non_send_resource::<QuestGiver>().is_open());

        let (app, sent) = drain_world(NPC, None, 0, "DeclineQuest()");
        assert!(sent.is_empty(), "{sent:?}");
        assert!(app.world().non_send_resource::<QuestGiver>().is_open());
    }

    #[test]
    fn declining_an_item_quest_closes_silently() {
        const ITEM: u64 = 0x4000_0000_0000_0099; // HIGHGUID_ITEM
        let (app, sent) = drain_world(ITEM, Some(0), 0, "DeclineQuest()");
        assert!(sent.is_empty(), "{sent:?}");
        assert!(!app.world().non_send_resource::<QuestGiver>().is_open());
    }

    /// ESC, the X and the greeting's Goodbye all reach `CloseQuest` through `QuestFrame_OnHide`
    /// (`QuestFrame.lua:293`).
    #[test]
    fn close_quest_on_an_npc_is_network_silent() {
        use crate::target::cursor_mode::npc_flags;
        for flags in [0, npc_flags::GOSSIP] {
            for latch in [0, 1] {
                let (app, sent) = drain_world(NPC, Some(flags), latch, "CloseQuest()");
                assert!(
                    sent.is_empty(),
                    "CloseQuest on an NPC (flags {flags:#x}, latch {latch}) sends nothing: {sent:?}"
                );
                assert!(
                    !app.world().non_send_resource::<QuestGiver>().is_open(),
                    "…and tears the window down"
                );
            }
        }
    }

    /// The gossip leg is tested before the latch.
    #[test]
    fn the_gossip_leg_precedes_the_latch() {
        use crate::target::cursor_mode::npc_flags;
        let sent = drain_after(NPC, Some(npc_flags::GOSSIP), 1, "DeclineQuest()");
        assert!(
            matches!(sent.as_slice(), [ClientCommand::GossipHello { guid: NPC }]),
            "a latched gossip NPC still gets GOSSIP_HELLO: {sent:?}"
        );
    }

    /// The acted latch refuses the second `DeclineQuest` and the `AcceptQuest`.
    #[test]
    fn a_reopening_decline_keeps_the_window_and_latches_acted() {
        let (app, sent) = drain_world(
            NPC,
            Some(0),
            0,
            "DeclineQuest() DeclineQuest() AcceptQuest()",
        );
        assert!(
            matches!(
                sent.as_slice(),
                [ClientCommand::QuestgiverHello { npc: NPC }]
            ),
            "one re-open, and nothing after it: {sent:?}"
        );
        let giver = app.world().non_send_resource::<QuestGiver>();
        assert!(
            giver.is_open(),
            "the window stays up for the server's answer"
        );
    }

    /// The latch-diverted leg takes the teardown.
    #[test]
    fn a_latched_decline_closes_the_window() {
        let (app, sent) = drain_world(NPC, Some(0), 1, "DeclineQuest()");
        assert!(sent.is_empty(), "{sent:?}");
        assert!(!app.world().non_send_resource::<QuestGiver>().is_open());
    }

    /// A gossip-flagged unit's decline sends `CMSG_GOSSIP_HELLO` only with our player found (`0x58ce5d`, `0x58ce64`); with none it falls to the teardown on a set close-on-cancel latch, else to `CMSG_QUESTGIVER_HELLO` (`0x58ce82`, `0x58ce8c`, `0x58cece`).
    #[test]
    fn a_gossip_givers_decline_without_our_player_skips_the_gossip_hello() {
        const GOSSIP: u32 = crate::target::cursor_mode::npc_flags::GOSSIP;
        let decline = |close_on_cancel, own_player| {
            let (view, lua) = (progress_view(), "DeclineQuest()");
            let (app, sent) =
                drain_view_as(NPC, Some(GOSSIP), close_on_cancel, view, own_player, lua);
            let giver = app.world().non_send_resource::<QuestGiver>();
            (wire(&sent), giver.is_open(), giver.acted)
        };
        let gossip = wire(&[ClientCommand::GossipHello { guid: NPC }]);
        let hello = wire(&[ClientCommand::QuestgiverHello { npc: NPC }]);
        // With our player the gossip leg wins whatever the latch says.
        assert_eq!(decline(0, true), (gossip.clone(), true, true));
        assert_eq!(decline(1, true), (gossip, true, true));
        // Without it the unit is declined as one with no gossip flag.
        assert_eq!(decline(0, false), (hello, true, true));
        assert_eq!(decline(1, false), (Vec::new(), false, false));
    }

    /// The close zeroes the giver alone (`0x58cb6b`); the panel and its quest stay (`0x58c692`, `0x58c698`), so each verb still passes its panel test and sends to the zero giver (`0x58cd26`, `0x58cf40`, `0x58cfa3`, `0x58cc71`, `0x58cd01`), the accept ending at its latch (`0x58cdb2`); a second close and a decline find no giver (`0x58ca85`, `0x58ce3b`).
    #[test]
    fn the_verbs_after_a_close_send_to_the_zero_giver() {
        use crate::tutorial::id::QUEST_TURN_IN;
        const COUNT_FINISHED: &str = "N = 0 local f = CreateFrame('Frame') f:RegisterEvent('QUEST_FINISHED') f:SetScript('OnEvent', function() N = N + 1 end) ";
        let detail = || {
            QuestView::Detail(QuestDetails {
                npc: NPC,
                quest_id: 1,
                ..Default::default()
            })
        };
        let run = |view, verbs: &str| {
            let lua = format!("{COUNT_FINISHED}CloseQuest() {verbs}");
            let (mut app, sent) = drain_view(NPC, Some(0), 0, view, &lua);
            let finished: i64 = app
                .world()
                .non_send_resource::<UiScript>()
                .eval("return N")
                .unwrap();
            assert_eq!(finished, 1, "{verbs}: the close alone finishes");
            let shown = tutorials(&mut app);
            let giver = app.world_mut().non_send_resource::<QuestGiver>();
            assert!(!giver.is_open(), "{verbs}");
            (wire(&sent), shown, giver.acted, giver.chosen_reward)
        };
        let npc = 0;
        let accept = ClientCommand::QuestgiverAccept {
            npc,
            quest: 1,
            start_cheat: 0,
        };
        assert_eq!(
            run(detail(), "AcceptQuest() AcceptQuest()"),
            (wire(&[accept]), vec![], true, 0),
            "one accept to the zero giver, latched, with no second finish"
        );
        let request = ClientCommand::QuestgiverRequestReward { npc, quest: 1 };
        assert_eq!(
            run(progress_view(), "CompleteQuest() CompleteQuest()"),
            (wire(&[request]), vec![QUEST_TURN_IN], true, 0)
        );
        let choose = ClientCommand::QuestgiverChooseReward {
            npc,
            quest: 1,
            choice: 1,
        };
        assert_eq!(
            run(reward_view(&[70, 71]), "GetQuestReward(2)"),
            (wire(&[choose]), vec![QUEST_TURN_IN], true, 71)
        );
        assert_eq!(
            run(reward_view(&[70]), "RAISED = not pcall(GetQuestReward, 5)"),
            (Vec::new(), vec![], false, 0),
            "the range refusal still stands past the close"
        );
        let complete = ClientCommand::QuestgiverComplete { npc, quest: 5 };
        assert_eq!(
            run(greeting_view(), "SelectActiveQuest(1)"),
            (wire(&[complete]), vec![QUEST_TURN_IN], true, 0)
        );
        let query = ClientCommand::QuestgiverQuery { npc, quest: 6 };
        assert_eq!(
            run(greeting_view(), "SelectAvailableQuest(1)"),
            (wire(&[query]), vec![], true, 0)
        );
        assert_eq!(
            run(detail(), "CloseQuest() DeclineQuest()"),
            (Vec::new(), vec![], false, 0)
        );
    }

    /// A tutorial listener that closes and calls `CompleteQuest()` again sends twice, both to the zero giver: the nested call passes the panel test and the latch, set only after a send (`0x58cf40`, `0x58cf49`, `0x58cf8b`, `0x58cf90`).
    #[test]
    fn a_listener_closing_then_completing_sends_twice() {
        let lua = "local f = CreateFrame('Frame') f:RegisterEvent('TUTORIAL_TRIGGER') f:SetScript('OnEvent', function() if not DONE then DONE = true CloseQuest() CompleteQuest() end end) CompleteQuest() CompleteQuest()";
        let (_, sent) = drain_view(NPC, Some(0), 0, progress_view(), lua);
        let send = || ClientCommand::QuestgiverRequestReward { npc: 0, quest: 1 };
        assert_eq!(wire(&sent), wire(&[send(), send()]));
    }

    /// The panel world: a VM recording each quest event with the first reward's name at it.
    fn panel_world() -> (App, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = App::new();
        app.insert_resource(NetCommands(tx))
            .init_resource::<GuidIndex>()
            .init_non_send_resource::<QuestGiver>()
            .init_resource::<Items>()
            .init_resource::<NameCache>()
            .init_resource::<crate::world_state::WorldStates>()
            .init_resource::<crate::go_templates::GameObjectTemplates>();
        let script = UiScript::new().unwrap();
        script
            .run(
                r#"
                SEEN = {}
                local f = CreateFrame("Frame")
                for _, e in ipairs({"QUEST_DETAIL", "QUEST_ITEM_UPDATE", "QUEST_FINISHED"}) do
                    f:RegisterEvent(e)
                end
                f:SetScript("OnEvent", function(_, e)
                    SEEN[#SEEN + 1] = e .. " " .. (GetQuestItemInfo("reward", 1)) .. " " .. GetTitleText()
                end)
                "#,
            )
            .unwrap();
        app.insert_non_send_resource(script);
        (app, rx)
    }

    fn seen(app: &App) -> Vec<String> {
        app.world()
            .non_send_resource::<UiScript>()
            .eval::<Vec<String>>("return SEEN")
            .unwrap()
    }

    /// The publish fires the panel's event over the stored panel (`0x58dfb5`); a row's item answer reads the cache again before `QUEST_ITEM_UPDATE` (`0x58b92d`); the close zeroes the giver and keeps the text (`0x58cb6b`, `0x58cb98`), and a second close fires nothing (`0x58ca85`).
    #[test]
    fn the_panel_publishes_in_turn_and_its_item_answer_updates_it() {
        let (mut app, _rx) = panel_world();
        let mut d = QuestDetails {
            npc: 0xF130_0000_0000_0007,
            quest_id: 7,
            title: "Charz".into(),
            ..Default::default()
        };
        d.rewards = vec![triple(6_529)];
        app.world_mut()
            .non_send_resource_mut::<QuestGiver>()
            .open(d.npc, QuestView::Detail(d));
        publish_panel(app.world_mut(), None);
        app.world_mut()
            .resource_mut::<Items>()
            .insert_template(6_529, Some(crate::items::test_template("Shiny Bauble")));
        // The row's callback on the answer (`0x58b8f0`).
        crate::ui_script::live::with_live_world(app.world_mut(), |script| {
            script.item_record_callback(6_529, true, benilla_ui::script::ItemRecordWait::QuestItem)
        });
        giver_finished(app.world_mut(), false, 7, true);
        giver_finished(app.world_mut(), false, 7, true);
        assert_eq!(
            seen(&app),
            [
                "QUEST_DETAIL  Charz",
                "QUEST_ITEM_UPDATE Shiny Bauble Charz",
                "QUEST_FINISHED Shiny Bauble Charz",
            ]
        );
        assert!(!app.world().non_send_resource::<QuestGiver>().is_open());
    }

    /// A chained turn-in's close keeps the window and fires nothing (`0x58cb4c`); a player's window closed with a decline owed answers the sharer when in view (`0x58ca91`-`0x58cb1f`).
    #[test]
    fn the_close_keeps_a_chained_window_and_declines_to_a_sharer_in_view() {
        let (mut app, rx) = panel_world();
        const SHARER: u64 = 0x2A;
        app.world_mut().non_send_resource_mut::<QuestGiver>().open(
            SHARER,
            QuestView::Detail(QuestDetails {
                npc: SHARER,
                quest_id: 7,
                ..Default::default()
            }),
        );
        giver_finished(app.world_mut(), true, 7, false);
        assert!(app.world().non_send_resource::<QuestGiver>().is_open());
        let e = app
            .world_mut()
            .spawn(ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[
                (benilla_protocol::field::FIELD_OBJECT_TYPE, 0x19),
            ])))
            .id();
        app.world_mut()
            .resource_mut::<GuidIndex>()
            .0
            .insert(SHARER, e);
        giver_finished(app.world_mut(), false, 7, true);
        assert!(matches!(
            rx.try_iter().collect::<Vec<_>>().as_slice(),
            [ClientCommand::QuestPushResult {
                sharer: SHARER,
                quest: 7,
                msg: QuestShareMsg::DECLINE_QUEST,
            }]
        ));
        assert_eq!(seen(&app), ["QUEST_FINISHED  "]);
    }

    /// Only a greeting's publish and world entry clear the greeting's rows (`0x58c5de`, `0x58c5e2`, `0x58b979` -> `0x58b720`): the getters and the selects answer them on every later panel and past the close (`0x58bdd3`, `0x58be03`, `0x58be6f`, `0x58bf10`, `0x58cc27`, `0x58ccb7`), a select going to the giver as it stands (`0x58cc71`, `0x58cd01`), once per publish (`0x58c700`).
    #[test]
    fn the_greetings_rows_outlive_a_later_panel() {
        const OTHER: u64 = 0xF130_0000_0000_0008;
        let greeting = |rows: &[(u32, u32)]| {
            QuestView::Greeting(QuestGiverList {
                npc: NPC,
                quests: rows
                    .iter()
                    .map(|&(quest_id, icon)| QuestListEntry {
                        quest_id,
                        icon,
                        title: format!("Charz {quest_id}"),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            })
        };
        let detail = |npc| {
            QuestView::Detail(QuestDetails {
                npc,
                quest_id: 6,
                ..Default::default()
            })
        };
        let three = || greeting(&[(5, 3), (6, 8), (7, 8)]);
        let (mut app, rx) = rig_view(NPC, Some(0), 0, three(), true);
        app.init_resource::<Items>()
            .init_resource::<NameCache>()
            .init_resource::<crate::world_state::WorldStates>()
            .init_resource::<crate::go_templates::GameObjectTemplates>();
        let publish = |app: &mut App, npc, view| {
            app.world_mut()
                .non_send_resource_mut::<QuestGiver>()
                .open(npc, view);
            publish_panel(app.world_mut(), None);
        };
        let rows = |app: &App| {
            app.world()
                .non_send_resource::<UiScript>()
                .eval::<String>(
                    "local t = {} \
                     for i = 1, GetNumActiveQuests() do t[#t + 1] = 'active ' .. GetActiveTitle(i) end \
                     for i = 1, GetNumAvailableQuests() do t[#t + 1] = 'available ' .. GetAvailableTitle(i) end \
                     return table.concat(t, ', ')",
                )
                .unwrap()
        };
        let sent = |app: &mut App, lua: &str| {
            crate::ui_script::live::with_live_world(app.world_mut(), |s| s.run(lua).unwrap());
            wire(&rx.try_iter().collect::<Vec<_>>())
        };
        let query = |npc, quest| wire(&[ClientCommand::QuestgiverQuery { npc, quest }]);
        let complete = |npc, quest| wire(&[ClientCommand::QuestgiverComplete { npc, quest }]);
        const ALL: &str = "active Charz 5, available Charz 6, available Charz 7";

        publish(&mut app, NPC, three());
        assert_eq!(rows(&app), ALL);
        assert_eq!(sent(&mut app, "SelectAvailableQuest(1)"), query(NPC, 6));

        for view in [detail(NPC), progress_view(), reward_view(&[])] {
            publish(&mut app, NPC, view);
            assert_eq!(rows(&app), ALL);
            assert_eq!(
                sent(&mut app, "SelectAvailableQuest(2) SelectActiveQuest(1)"),
                query(NPC, 7),
                "the publish cleared the latch and the first select set it"
            );
        }
        publish(&mut app, NPC, detail(NPC));
        assert_eq!(
            sent(&mut app, "SelectActiveQuest(1) SelectAvailableQuest(2)"),
            complete(NPC, 5)
        );

        publish(&mut app, OTHER, detail(OTHER));
        assert_eq!(rows(&app), ALL, "another giver's panel keeps them too");
        assert_eq!(sent(&mut app, "SelectAvailableQuest(2)"), query(OTHER, 7));

        publish(&mut app, OTHER, detail(OTHER));
        assert_eq!(
            sent(&mut app, "CloseQuest() SelectAvailableQuest(2)"),
            query(0, 7)
        );
        assert_eq!(rows(&app), ALL, "the close keeps them");

        publish(&mut app, NPC, greeting(&[(9, 8)]));
        publish(&mut app, NPC, detail(NPC));
        assert_eq!(rows(&app), "available Charz 9", "a greeting replaces them");
        assert_eq!(sent(&mut app, "SelectActiveQuest(1)"), wire(&[]));

        enter_world(app.world_mut());
        assert_eq!(rows(&app), "", "the world entry empties them");
        // Past the entry a panel with no greeting before it.
        publish(&mut app, NPC, detail(NPC));
        assert_eq!(rows(&app), "");
        assert_eq!(sent(&mut app, "SelectAvailableQuest(1)"), wire(&[]));
    }
}
