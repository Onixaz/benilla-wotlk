//! The questgiver packet handlers: each writes the [`QuestGiver`] the quest verbs read at their call; a panel packet replaces the open view when its giver is held.

use benilla_protocol::messages::{
    QuestComplete, QuestDetails, QuestGiverList, QuestOfferReward, QuestRequestItems, QuestShareMsg,
};
use benilla_protocol::{SessionEvent, SessionEventKind};
use bevy::prelude::*;

use super::{QuestGiver, QuestStatuses};
use crate::net::NetHandlerApp;
use crate::ui_host::script::live::UiEvents;
use crate::units::creature_anim::QueueNpcEmotes;
use crate::units::quest_markers::GO_TYPE_QUESTGIVER;
use crate::windows::action::show_in_turn;
use crate::windows::quest_log::QuestLog;
use benilla_session::net::{ClientCommand, GuidIndex, NetCommands, ObjectStore};
use benilla_ui::frames::action::errors::UiError;

/// One handler per kind, plus the session-end listener.
pub(super) fn register(app: &mut App) {
    use SessionEventKind as K;
    app.net_handler(K::QuestGiverStatus, on_giver_status)
        .net_handler(K::QuestGreeting, on_greeting)
        .net_handler(K::QuestDetail, on_detail)
        .net_handler(K::QuestProgress, on_progress)
        .net_handler(K::QuestOffer, on_offer)
        .net_handler(K::QuestComplete, on_complete)
        .net_handler(K::QuestObjectiveKill, on_objective_kill)
        .net_handler(K::QuestObjectiveItem, on_objective_item)
        .net_handler(K::QuestObjectivesComplete, on_objectives_complete)
        .net_handler(K::QuestFailed, on_failed)
        .net_handler(K::QuestLogFull, on_log_full)
        .net_handler(K::QuestGiverInvalid, on_giver_invalid)
        .net_handler(K::QuestGiverFailed, on_giver_failed)
        .net_handler(K::QuestTemplate, on_failed_template)
        .net_handler(K::Disconnected, on_session_end);
}

fn on_giver_status(
    In(ev): In<SessionEvent>,
    mut statuses: ResMut<QuestStatuses>,
    index: Res<GuidIndex>,
    stores: Query<&ObjectStore>,
) {
    if let SessionEvent::QuestGiverStatus { npc, status } = ev {
        let store = index.0.get(&npc).and_then(|&e| stores.get(e).ok());
        quest_giver_status(npc, store, status, &mut statuses);
    }
}

/// The panel packets' emote writer; absent without the animation plugin.
type EmoteOut<'w> = Option<MessageWriter<'w, QueueNpcEmotes>>;

/// The emote pairs a panel packet plays on its NPC: the greeting and progress readers queue their
/// one pair (`0x6d0447`, `0x6d0a95`), the details reader its run unless a player shares it
/// (`0x6d0740`), the reward reader its run (`0x6d0b8f`).
fn panel_emotes(ev: &SessionEvent) -> Option<QueueNpcEmotes> {
    let (guid, emotes) = match ev {
        SessionEvent::QuestGreeting(l) => (l.npc, vec![(l.emote_delay, l.emote)]),
        SessionEvent::QuestDetail(d) if !benilla_protocol::guid::is_player(d.npc) => {
            (d.npc, d.emotes.clone())
        }
        SessionEvent::QuestProgress(p) => (p.npc, vec![(p.emote_delay, p.emote)]),
        SessionEvent::QuestOffer(o) => (o.npc, o.emotes.clone()),
        _ => return None,
    };
    Some(QueueNpcEmotes { guid, emotes })
}

fn queue_panel_emotes(ev: &SessionEvent, out: &mut EmoteOut) {
    if let (Some(ask), Some(out)) = (panel_emotes(ev), out.as_mut()) {
        out.write(ask);
    }
}

/// A panel packet's write and publish in the handler's turn ([`super::publish_panel`]), after the set-current's interact target (`0x58c6cc`), whose interaction close takes the window bound to the old one, so its `QUEST_FINISHED` and the `CloseQuest` its hide calls find the old giver or none.
fn open_panel(
    ui: &mut UiEvents,
    npc: u64,
    write: impl FnOnce(&mut QuestGiver, bool) -> Option<&'static str> + Send + Sync + 'static,
) {
    ui.world(move |world| {
        super::take_interact_target(world, npc);
        crate::ui_host::script::live::in_turn(world, move |world| {
            let held = super::holds_giver(world, npc);
            let event = world
                .get_non_send_resource_mut::<QuestGiver>()
                .and_then(|mut q| write(&mut q, held));
            if event.is_some() {
                super::publish_panel(world, event);
            }
        });
    });
}

fn on_greeting(In(ev): In<SessionEvent>, mut emotes: EmoteOut, mut ui: ResMut<UiEvents>) {
    queue_panel_emotes(&ev, &mut emotes);
    if let SessionEvent::QuestGreeting(list) = ev {
        let npc = list.npc;
        open_panel(&mut ui, npc, move |q, held| {
            Some(quest_greeting(list, q, held))
        });
    }
}

fn on_detail(
    In(ev): In<SessionEvent>,
    mut quest: NonSendMut<QuestGiver>,
    commands: Res<NetCommands>,
    (index, stores): (
        Res<benilla_session::net::GuidIndex>,
        Query<&benilla_session::net::ObjectStore>,
    ),
    mut emotes: EmoteOut,
    mut ui: ResMut<UiEvents>,
) {
    queue_panel_emotes(&ev, &mut emotes);
    if let SessionEvent::QuestDetail(d) = ev {
        // A share onto an open window is refused before any close (`BUSY`).
        let held = index
            .0
            .get(&d.npc)
            .and_then(|&e| stores.get(e).ok())
            .is_some_and(super::is_giver);
        if held && benilla_protocol::guid::is_player(d.npc) && quest.is_open() {
            quest_detail(d, &mut quest, &commands, held);
            return;
        }
        let (npc, commands) = (d.npc, NetCommands(commands.0.clone()));
        open_panel(&mut ui, npc, move |q, held| {
            quest_detail(d, q, &commands, held)
        });
    }
}

fn on_progress(In(ev): In<SessionEvent>, mut emotes: EmoteOut, mut ui: ResMut<UiEvents>) {
    queue_panel_emotes(&ev, &mut emotes);
    if let SessionEvent::QuestProgress(p) = ev {
        let npc = p.npc;
        open_panel(&mut ui, npc, move |q, held| {
            Some(quest_progress(p, q, held))
        });
    }
}

fn on_offer(In(ev): In<SessionEvent>, mut emotes: EmoteOut, mut ui: ResMut<UiEvents>) {
    queue_panel_emotes(&ev, &mut emotes);
    if let SessionEvent::QuestOffer(o) = ev {
        let npc = o.npc;
        open_panel(&mut ui, npc, move |q, held| Some(quest_offer(o, q, held)));
    }
}

fn on_complete(
    In(ev): In<SessionEvent>,
    mut turn_ins: ResMut<super::lines::TurnIns>,
    (quest_log, commands): (Res<QuestLog>, Res<NetCommands>),
    mut ui: ResMut<crate::ui_host::script::live::UiEvents>,
) {
    if let SessionEvent::QuestComplete(c) = ev {
        quest_complete(c);
        // The turn-in runs now with its template cached, else from the template's answer (`0x6d1192`-`0x6d11a6`).
        if quest_log.template(c.quest_id, &commands).is_some() {
            ui.world(move |world| super::lines::turn_in(world, c));
        } else {
            turn_ins.wait_for_template(c);
        }
    }
}

fn on_objective_kill(In(ev): In<SessionEvent>) {
    if let SessionEvent::QuestObjectiveKill {
        quest_id: _,
        entry,
        count,
        required,
    } = ev
    {
        quest_objective_kill(entry, count, required);
    }
}

fn on_objective_item(In(ev): In<SessionEvent>) {
    if let SessionEvent::QuestObjectiveItem { item_id, count } = ev {
        quest_objective_item(item_id, count);
    }
}

fn on_objectives_complete(In(ev): In<SessionEvent>) {
    if let SessionEvent::QuestObjectivesComplete { quest_id } = ev {
        quest_objectives_complete(quest_id);
    }
}

fn on_failed(In(ev): In<SessionEvent>) {
    if let SessionEvent::QuestFailed { quest_id, timed } = ev {
        quest_failed(quest_id, timed);
    }
}

/// A refusal's lines in the handler's turn.
fn show_lines(quest: &mut QuestGiver, ui: &mut UiEvents) {
    for line in quest.take_messages() {
        show_in_turn(ui, "ui_quest", line);
    }
}

fn on_log_full(
    In(ev): In<SessionEvent>,
    mut quest: NonSendMut<QuestGiver>,
    mut ui: ResMut<UiEvents>,
) {
    if let SessionEvent::QuestLogFull = ev {
        quest_log_full(&mut quest);
        show_lines(&mut quest, &mut ui);
    }
}

/// Its line, then the close with nothing owed (`0x6cd852`).
fn on_giver_invalid(
    In(ev): In<SessionEvent>,
    mut quest: NonSendMut<QuestGiver>,
    mut ui: ResMut<UiEvents>,
) {
    if let SessionEvent::QuestGiverInvalid { reason } = ev {
        quest_giver_invalid(reason, &mut quest);
        show_lines(&mut quest, &mut ui);
        ui.world(|world| super::giver_finished(world, false, 0, false));
    }
}

fn on_giver_failed(
    In(ev): In<SessionEvent>,
    mut quest: NonSendMut<QuestGiver>,
    (quest_log, marks): (
        Res<QuestLog>,
        NonSend<crate::windows::quest_log::QuestExpiries>,
    ),
    commands: Res<NetCommands>,
    mut ui: ResMut<UiEvents>,
) {
    if let SessionEvent::QuestGiverFailed { quest_id, reason } = ev {
        quest_giver_failed(
            quest_id,
            reason,
            &mut quest,
            (&quest_log, &marks),
            &commands,
        );
        show_lines(&mut quest, &mut ui);
        // The close names the quest, nothing owed (`0x6cdb2b`).
        ui.world(move |world| super::giver_finished(world, false, quest_id, false));
    }
}

/// An open questgiver panel dies with the socket.
fn on_session_end(
    In(_): In<SessionEvent>,
    mut quest: NonSendMut<QuestGiver>,
    mut statuses: ResMut<QuestStatuses>,
) {
    quest.clear_session();
    statuses.clear_session();
}

/// `SMSG_QUESTGIVER_STATUS` and each entry of the multiple answer, for the markers and the minimap
/// dot. The reference finds any object by the guid (mask 1, `0x6d11c0`, `0x6d1230`) and keeps the
/// status if it takes one (vtable `+0x4c`): a GameObject's takes it at type 2 alone (`0x70f7b0`).
/// The reference's test of a unit's `UNIT_NPC_FLAGS & 0x2` is not built; the marker query's teardown
/// covers a giver whose flag clears.
fn quest_giver_status(
    npc: u64,
    store: Option<&ObjectStore>,
    status: u32,
    quest: &mut QuestStatuses,
) {
    use benilla_protocol::guid;
    let takes = guid::is_player(npc)
        || guid::is_creature_or_pet(npc)
        || store.is_some_and(|s| s.0.gameobject_type_id() == GO_TYPE_QUESTGIVER);
    if !takes {
        debug!("net: dropping a questgiver status no object takes ({npc:#x} → {status})");
        return;
    }
    quest.set_status(npc, status);
}

/// `SMSG_QUESTGIVER_QUEST_LIST`: the greeting panel's quest rows.
fn quest_greeting(list: QuestGiverList, quest: &mut QuestGiver, held: bool) -> &'static str {
    debug!(
        "net: quest greeting on {:#x} — {} quests",
        list.npc,
        list.quests.len()
    );
    quest.publish(
        held,
        list.npc,
        crate::windows::quest::QuestView::Greeting(list),
    )
}

/// `SMSG_QUESTGIVER_QUEST_DETAILS`: the accept panel; the event to publish it with, none if refused.
fn quest_detail(
    d: QuestDetails,
    quest: &mut QuestGiver,
    commands: &NetCommands,
    held: bool,
) -> Option<&'static str> {
    debug!("net: quest detail — quest {} on {:#x}", d.quest_id, d.npc);
    // A share landing on an open window is refused by the client with `BUSY`, and the open panel
    // stays; the server's own busy test only knows about other shares. The giver it names must be
    // held as a player (`0x6d0721`-`0x6d076a`).
    if held && benilla_protocol::guid::is_player(d.npc) && quest.is_open() {
        debug!(
            "net: busy — refusing {:#x}'s shared quest {}",
            d.npc, d.quest_id
        );
        // The reply goes to the inform guid when set, else the source (`0x6d0797`-`0x6d07ba`).
        let _ = commands.0.send(ClientCommand::QuestPushResult {
            sharer: if d.sharer != 0 { d.sharer } else { d.npc },
            quest: d.quest_id,
            msg: QuestShareMsg::BUSY,
        });
        return None;
    }
    // The auto-launched byte is the decline latch, not part of the view (`0x58de4f`).
    quest.close_on_cancel = u32::from(d.auto_launched);
    Some(quest.publish(held, d.npc, crate::windows::quest::QuestView::Detail(d)))
}

/// `SMSG_QUESTGIVER_REQUEST_ITEMS`: the progress panel.
fn quest_progress(p: QuestRequestItems, quest: &mut QuestGiver, held: bool) -> &'static str {
    debug!(
        "net: quest progress — quest {} on {:#x} (complete: {})",
        p.quest_id, p.npc, p.is_complete
    );
    // The progress publisher writes `closeOnCancel` into the same latch.
    quest.close_on_cancel = p.close_on_cancel;
    quest.publish(held, p.npc, crate::windows::quest::QuestView::Progress(p))
}

/// `SMSG_QUESTGIVER_OFFER_REWARD`: the reward panel.
fn quest_offer(o: QuestOfferReward, quest: &mut QuestGiver, held: bool) -> &'static str {
    debug!(
        "net: quest reward offer — quest {} on {:#x}",
        o.quest_id, o.npc
    );
    // The byte after the reward text lands in the latch through DETAILS' publisher `0x58dd50`.
    quest.close_on_cancel = u32::from(o.auto_finish);
    quest.publish(held, o.npc, crate::windows::quest::QuestView::Reward(o))
}

/// `SMSG_QUESTGIVER_QUEST_COMPLETE` (`0x6d1110`): the XP, money and items arrive by `UPDATE_OBJECT` and `ITEM_PUSH_RESULT`; the turn-in's lines and close are [`super::lines::turn_in`]. The givers are asked again by the quest slot's watch (`0x6df3b4`), never from here.
fn quest_complete(c: QuestComplete) {
    debug!(
        "net: quest {} complete — +{} XP, +{} copper",
        c.quest_id, c.xp, c.money
    );
}

/// `SMSG_QUESTUPDATE_ADD_KILL`: its line is the quest log's (`crate::windows::quest_log`).
fn quest_objective_kill(entry: u32, count: u32, required: u32) {
    debug!("net: quest kill/use objective {entry:#x} at {count}/{required}");
}

/// `SMSG_QUESTUPDATE_ADD_ITEM`, which 12340 registers no handler for; its line comes from the
/// item push.
fn quest_objective_item(item_id: u32, count: u32) {
    debug!("net: quest item objective {item_id} +{count}");
}

/// `SMSG_QUESTUPDATE_COMPLETE` (0x198): its line is the quest log's (`crate::windows::quest_log`).
fn quest_objectives_complete(quest_id: u32) {
    debug!("net: quest {quest_id} objectives complete");
}

/// `SMSG_QUESTUPDATE_FAILED` (`0x196`) or `_FAILEDTIMER` (`0x197`): its line is the quest log's
/// (`crate::windows::quest_log`).
fn quest_failed(quest_id: u32, timed: bool) {
    debug!("net: quest {quest_id} failed (timed: {timed})");
}

/// `SMSG_QUESTLOG_FULL`: the reference's `0x195` arm only raises msg 153, `ERR_QUEST_LOG_FULL`, a
/// red error line, and leaves the panel open.
fn quest_log_full(quest: &mut QuestGiver) {
    debug!("net: quest log full");
    quest.push_message(UiError::key("ERR_QUEST_LOG_FULL"));
}

/// `SMSG_QUESTGIVER_QUEST_INVALID`: a `QuestFailedReason` and no quest id, shown in chat through
/// `questgiver_invalid_key`. Both refusal handlers then close the window with, which zeroes the
/// giver guid and fires `QUEST_FINISHED`.
fn quest_giver_invalid(reason: u32, quest: &mut QuestGiver) {
    debug!("net: questgiver refused to offer the quest (reason {reason})");
    quest.push_message(with_daily_cap(
        crate::windows::quest::questgiver_invalid_key(reason),
    ));
}

/// A reason key as its message: the daily cap's line takes the cap, the rest no fill.
fn with_daily_cap(key: &'static str) -> UiError {
    if key == "ERR_QUEST_FAILED_TOO_MANY_DAILY_QUESTS_I" {
        UiError::args(
            key,
            vec![benilla_ui::frames::action::errors::FillArg::D(
                crate::windows::quest::DAILY_QUEST_CAP,
            )],
        )
    } else {
        UiError::key(key)
    }
}

/// `SMSG_QUESTGIVER_QUEST_FAILED` (`0x6cda70`): the reason is kept, the lines print with the
/// cached template, else wait for its answer (`0x6cdaae`), and the window closes either way.
fn quest_giver_failed(
    quest_id: u32,
    reason: u32,
    quest: &mut QuestGiver,
    (quest_log, marks): (&QuestLog, &crate::windows::quest_log::QuestExpiries),
    net_commands: &NetCommands,
) {
    debug!("net: quest {quest_id} accept failed (reason {reason})");
    quest.failed_reason = reason;
    match quest_log.template(quest_id, net_commands) {
        Some(t) => failed_lines(quest_id, t.title.clone(), quest, marks),
        None => quest.failed_waits.push(quest_id),
    }
}

/// A refusal's lines, `%s` the quest's title: a full bag adds msg 0, `ERR_INV_FULL`, on the red
/// surface, and the default line is silent for a quest a timer expired (`0x6cdb03`).
fn failed_lines(
    quest_id: u32,
    title: String,
    quest: &mut QuestGiver,
    marks: &crate::windows::quest_log::QuestExpiries,
) {
    let key = crate::windows::quest::questgiver_failed_key(quest.failed_reason);
    match key {
        "ERR_QUEST_FAILED_TOO_MANY_DAILY_QUESTS_I" => quest.push_message(with_daily_cap(key)),
        "ERR_QUEST_FAILED_S" if marks.is_expired(quest_id) => {}
        _ => quest.push_message(UiError::s(key, title)),
    }
    if key == "ERR_QUEST_FAILED_BAG_FULL_S" {
        quest.push_message(UiError::key("ERR_INV_FULL"));
    }
}

/// The template a refusal waited on prints its lines (`0x6cd940`).
fn on_failed_template(
    In(ev): In<SessionEvent>,
    mut quest: NonSendMut<QuestGiver>,
    marks: NonSend<crate::windows::quest_log::QuestExpiries>,
    mut ui: ResMut<UiEvents>,
) {
    let SessionEvent::QuestTemplate(t) = ev else {
        return;
    };
    let waited = quest.failed_waits.len();
    quest.failed_waits.retain(|&id| id != t.quest_id);
    for _ in quest.failed_waits.len()..waited {
        failed_lines(t.quest_id, t.title.clone(), &mut quest, &marks);
    }
    show_lines(&mut quest, &mut ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_questgiver_gameobjects_dialog_status_is_stored_as_a_creatures_is() {
        use benilla_protocol::field::FIELD_GAMEOBJECT_BYTES_1;
        use benilla_protocol::messages::dialog_status;
        use benilla_protocol::ObjectFields;
        use benilla_session::net::ObjectStore;

        // Goldshire's Wanted Poster (type 2), an elevator (type 11), a creature and a player.
        const POSTER: u64 = 0xf110_0000_0044_68db;
        const ELEVATOR: u64 = 0xf120_0000_0384_1092;
        const CREATURE: u64 = 0xf130_0000_0060_0abc;
        const PLAYER: u64 = 0x0000_0000_0000_0007;
        let go = |kind: u32| {
            ObjectStore(ObjectFields::from_pairs(&[(
                FIELD_GAMEOBJECT_BYTES_1,
                1 | kind << 8,
            )]))
        };
        let (poster, elevator) = (go(2), go(11));

        let mut quest = QuestStatuses::default();
        for (guid, store) in [
            (POSTER, Some(&poster)),
            (ELEVATOR, Some(&elevator)),
            (CREATURE, None),
            (PLAYER, None),
        ] {
            quest_giver_status(guid, store, dialog_status::AVAILABLE, &mut quest);
        }
        assert_eq!(quest.status(POSTER), Some(dialog_status::AVAILABLE));
        assert_eq!(quest.status(ELEVATOR), None, "its type takes no status");
        assert_eq!(quest.status(CREATURE), Some(dialog_status::AVAILABLE));
        assert_eq!(quest.status(PLAYER), Some(dialog_status::AVAILABLE));
    }

    fn open_detail(quest_id: u32) -> QuestGiver {
        let mut giver = QuestGiver::default();
        giver.open(
            0x4000_0000_0000_0BAD,
            crate::windows::quest::QuestView::Detail(QuestDetails {
                npc: 0x4000_0000_0000_0BAD,
                quest_id,
                title: "A Threat Within".into(),
                details: String::new(),
                objectives: String::new(),
                auto_launched: false,
                choices: vec![],
                rewards: vec![],
                ..Default::default()
            }),
        );
        giver
    }

    /// Reason 13: the quest is already in the log.
    #[test]
    fn an_already_on_refusal_speaks_and_closes_the_panel() {
        let mut giver = open_detail(373);
        quest_giver_invalid(13, &mut giver);
        let msgs = giver.take_messages();
        assert_eq!(msgs.len(), 1);
        assert_eq!(
            benilla_ui::messages::kind_of(msgs[0].key),
            benilla_ui::messages::MsgKind::Chat
        );
        assert_eq!(msgs[0], UiError::key("ERR_QUEST_ALREADY_ON"));
    }

    #[test]
    fn a_full_bag_refusal_names_the_quest_and_adds_the_inventory_line() {
        let mut giver = open_detail(373);
        let mut log = QuestLog::default();
        log.insert_template(template(373));
        let marks = crate::windows::quest_log::QuestExpiries::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        quest_giver_failed(373, 4, &mut giver, (&log, &marks), &commands);
        let msgs = giver.take_messages();
        assert_eq!(msgs.len(), 2);
        assert_eq!(
            benilla_ui::messages::kind_of(msgs[0].key),
            benilla_ui::messages::MsgKind::Chat
        );
        assert_eq!(
            msgs[0],
            UiError::s("ERR_QUEST_FAILED_BAG_FULL_S", "A Threat Within")
        );
        assert_eq!(
            benilla_ui::messages::kind_of(msgs[1].key),
            benilla_ui::messages::MsgKind::Error
        );
        assert_eq!(msgs[1], UiError::key("ERR_INV_FULL"));
    }

    #[test]
    fn a_full_log_takes_the_red_line_and_leaves_the_panel_alone() {
        let mut giver = open_detail(373);
        quest_log_full(&mut giver);
        let msgs = giver.take_messages();
        assert_eq!(msgs.len(), 1);
        assert_eq!(
            benilla_ui::messages::kind_of(msgs[0].key),
            benilla_ui::messages::MsgKind::Error
        );
        assert_eq!(msgs[0], UiError::key("ERR_QUEST_LOG_FULL"));
        assert!(
            giver.is_open(),
            "the ref's 0x195 arm does not close the panel"
        );
    }

    fn template(quest_id: u32) -> benilla_protocol::messages::QuestTemplate {
        benilla_protocol::messages::QuestTemplate {
            quest_id,
            title: "A Threat Within".into(),
            ..Default::default()
        }
    }

    /// The handlers over an empty template cache.
    fn refusal_app() -> App {
        let (tx, rx) = crossbeam_channel::unbounded();
        std::mem::forget(rx);
        let mut app = App::new();
        app.insert_resource(NetCommands(tx))
            .init_resource::<QuestLog>()
            .init_resource::<QuestStatuses>()
            .init_resource::<UiEvents>()
            .insert_non_send_resource(crate::windows::quest_log::QuestExpiries::default())
            .insert_non_send_resource(open_detail(373));
        register(&mut app);
        crate::windows::action::take_lines_in_turn();
        app
    }

    /// Dispatches `events`; the lines they showed.
    fn lines(app: &mut App, events: Vec<SessionEvent>) -> Vec<UiError> {
        crate::net::handlers::dispatch(app.world_mut(), events);
        crate::windows::action::take_lines_in_turn()
    }

    fn refused(quest_id: u32, reason: u32) -> SessionEvent {
        SessionEvent::QuestGiverFailed { quest_id, reason }
    }

    fn answer(quest_id: u32) -> SessionEvent {
        SessionEvent::QuestTemplate(Box::new(template(quest_id)))
    }

    /// Without the template nothing prints, not even with the panel open on the quest, until the
    /// answer names it (`0x6cdaae`, `0x6cd940`): once for each refusal, with the last reason read.
    #[test]
    fn a_refusal_without_a_template_prints_once_the_answer_names_it() {
        let mut app = refusal_app();
        assert_eq!(lines(&mut app, vec![refused(373, 17)]), []);
        assert_eq!(lines(&mut app, vec![answer(999)]), []);
        assert_eq!(
            lines(&mut app, vec![answer(373)]),
            [UiError::s(
                "ERR_QUEST_FAILED_MAX_COUNT_S",
                "A Threat Within"
            )]
        );
        assert_eq!(lines(&mut app, vec![answer(373)]), [], "printed once");
        // Two refusals register two callbacks, which read the one reason.
        assert_eq!(
            lines(&mut app, vec![refused(7, 17), refused(7, 4), answer(7)]),
            [
                UiError::s("ERR_QUEST_FAILED_BAG_FULL_S", "A Threat Within"),
                UiError::key("ERR_INV_FULL"),
                UiError::s("ERR_QUEST_FAILED_BAG_FULL_S", "A Threat Within"),
                UiError::key("ERR_INV_FULL"),
            ]
        );
    }

    /// A quest the server never answers for prints nothing, and the session's end drops the wait.
    #[test]
    fn a_refusal_of_an_unknown_quest_prints_nothing() {
        let mut app = refusal_app();
        assert_eq!(lines(&mut app, vec![refused(999, 17)]), []);
        app.world_mut()
            .non_send_resource_mut::<QuestGiver>()
            .clear_session();
        assert_eq!(lines(&mut app, vec![answer(999)]), []);
    }

    /// With the template cached the line prints at once (`0x6cdab0`).
    #[test]
    fn a_refusal_of_a_cached_quest_prints_at_once() {
        let mut app = refusal_app();
        app.world_mut()
            .resource_mut::<QuestLog>()
            .insert_template(template(373));
        assert_eq!(
            lines(&mut app, vec![refused(373, 17)]),
            [UiError::s(
                "ERR_QUEST_FAILED_MAX_COUNT_S",
                "A Threat Within"
            )]
        );
    }

    // ── The share's BUSY refusal ─────────────────────────────────────────────────

    fn detail(npc: u64, quest_id: u32) -> QuestDetails {
        QuestDetails {
            npc,
            quest_id,
            title: "A Threat Within".into(),
            details: String::new(),
            objectives: String::new(),
            auto_launched: false,
            choices: Vec::new(),
            rewards: Vec::new(),
            ..Default::default()
        }
    }

    #[test]
    fn a_share_on_top_of_an_open_window_is_refused_as_busy() {
        const SHARER: u64 = 0x0000_0000_0000_002A;
        const NPC: u64 = 0xF130_0000_0000_0007;
        let (tx, rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut quest = QuestGiver::default();

        quest_detail(detail(NPC, 100), &mut quest, &commands, true);
        assert_eq!(quest.npc, Some(NPC));
        assert!(rx.try_iter().next().is_none(), "opening sends nothing");

        quest_detail(detail(SHARER, 200), &mut quest, &commands, true);
        assert_eq!(quest.npc, Some(NPC), "the open window survives the refusal");
        let sent: Vec<_> = rx.try_iter().collect();
        assert!(
            matches!(
                sent.as_slice(),
                [ClientCommand::QuestPushResult {
                    sharer: SHARER,
                    quest: 200,
                    msg: QuestShareMsg::BUSY,
                }]
            ),
            "the sharer is told we are busy: {sent:?}"
        );
    }

    #[test]
    fn a_share_with_no_window_open_just_opens() {
        const SHARER: u64 = 0x0000_0000_0000_002A;
        let (tx, rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut quest = QuestGiver::default();

        quest_detail(detail(SHARER, 200), &mut quest, &commands, true);
        assert_eq!(quest.npc, Some(SHARER));
        assert!(rx.try_iter().next().is_none(), "no verdict, no refusal");
    }

    #[test]
    fn the_latch_is_written_by_every_panel_packet_and_cleared_on_world_enter() {
        const NPC: u64 = 0xF130_0000_0000_0007;
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut quest = QuestGiver::default();

        let mut d = detail(NPC, 100);
        d.auto_launched = true;
        quest_detail(d, &mut quest, &commands, true);
        assert_eq!(quest.close_on_cancel, 1, "DETAILS writes it");

        quest_progress(progress(NPC, 100, 1), &mut quest, true);
        assert_eq!(
            quest.close_on_cancel, 1,
            "REQUEST_ITEMS' closeOnCancel writes it"
        );
        quest_progress(progress(NPC, 100, 0), &mut quest, true);
        assert_eq!(quest.close_on_cancel, 0, "…including a zero");

        quest_offer(offer(NPC, 100, 1), &mut quest, true);
        assert_eq!(quest.close_on_cancel, 1, "OFFER_REWARD writes it");

        quest.enter_world();
        assert_eq!(quest.close_on_cancel, 0, "the world-enter reset zeroes it");
    }

    /// Every panel publish clears the already-acted latch.
    #[test]
    fn a_panel_packet_clears_the_acted_latch() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let commands = NetCommands(tx);
        let mut quest = QuestGiver {
            acted: true,
            ..Default::default()
        };
        quest_detail(
            detail(0xF130_0000_0000_0007, 100),
            &mut quest,
            &commands,
            true,
        );
        assert!(!quest.acted);
    }

    fn progress(npc: u64, quest_id: u32, close_on_cancel: u32) -> QuestRequestItems {
        QuestRequestItems {
            npc,
            quest_id,
            title: "A Threat Within".into(),
            request_text: String::new(),
            emote_delay: 0,
            emote: 0,
            close_on_cancel,
            quest_flags: 0,
            suggested_players: 0,
            required_money: 0,
            required_items: Vec::new(),
            is_complete: false,
        }
    }

    /// Every panel reader plays its emotes on the NPC; a player's shared details play none.
    #[test]
    fn each_panel_packet_queues_its_emotes_on_the_npc() {
        const NPC: u64 = 0xF130_0000_0000_0007;
        const SHARER: u64 = 0x0000_0000_0000_002A;
        let ask = |ev: SessionEvent| panel_emotes(&ev).map(|a| (a.guid, a.emotes));
        let list = QuestGiverList {
            npc: NPC,
            emote_delay: 30,
            emote: 1,
            ..Default::default()
        };
        assert_eq!(
            ask(SessionEvent::QuestGreeting(list)),
            Some((NPC, vec![(30, 1)]))
        );
        let mut d = detail(NPC, 100);
        d.emotes = vec![(0, 1), (60, 2)];
        assert_eq!(
            ask(SessionEvent::QuestDetail(d.clone())),
            Some((NPC, vec![(0, 1), (60, 2)]))
        );
        d.npc = SHARER;
        assert_eq!(
            ask(SessionEvent::QuestDetail(d)),
            None,
            "a sharer plays nothing"
        );
        let mut p = progress(NPC, 100, 0);
        (p.emote_delay, p.emote) = (10, 6);
        assert_eq!(
            ask(SessionEvent::QuestProgress(p)),
            Some((NPC, vec![(10, 6)]))
        );
        let mut o = offer(NPC, 100, 0);
        o.emotes = vec![(0, 4)];
        assert_eq!(ask(SessionEvent::QuestOffer(o)), Some((NPC, vec![(0, 4)])));
    }

    fn offer(npc: u64, quest_id: u32, auto_finish: u32) -> QuestOfferReward {
        QuestOfferReward {
            npc,
            quest_id,
            title: "A Threat Within".into(),
            offer_text: String::new(),
            auto_finish: auto_finish != 0,
            ..Default::default()
        }
    }
}
