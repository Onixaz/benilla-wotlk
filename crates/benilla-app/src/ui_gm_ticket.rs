//! The GM ticket flow behind the stock Help window, as the 12340 client runs it: one handler
//! (`0x5ad240`) for the eight answers, each firing its event or showing its line at its step, and
//! the senders' gates on the client's two ids, the ticket id (`[0xc1e8d0]`) and the response id
//! (`[0xc1e8d4]`), zeroed at each world entry (`0x5ac160`). Every `SMSG_GMTICKET_GETTICKET` fires
//! `UPDATE_TICKET`, an unchanged one too, as the window re-polls `GetGMTicket()` every 10 minutes;
//! no ticket fires it with no arguments, which the stock `HelpFrame.lua` reads as "no ticket". The
//! verbs send inside their calls through [`GmTicketLive::send`].

use benilla_protocol::messages::GmTicket;
use benilla_ui::script::{GmTicketIntent, ScriptValue, SurveyAnswers, SurveyTables};
use bevy::prelude::*;

use benilla_assets::coords::bevy_to_wow;

use crate::net::{ClientCommand, NetCommands};

/// Spell 7355 "Stuck", what `Stuck()` casts: the only spell with `SPELL_EFFECT_STUCK` (84), which
/// moves the player to their last safe position.
const SPELL_STUCK: u32 = 7355;

/// The longest ticket text, in UTF-8 characters (the ticket text check, `0x5ac170`).
const TICKET_TEXT_MAX: usize = 500;

/// The client's ticket ids.
#[derive(Resource, Default)]
pub(crate) struct GmTicketState {
    /// The ticket id: the open ticket's id, nonzero while one is held; gates edit and delete.
    ticket_id: u32,
    /// The response id: a GM's answer awaiting resolve; gates the follow-up and the resolve.
    response_id: u32,
}

/// The survey's answers since the last submit (`0xc1e8c4`, `0xc1e8d8`, `0xc1e900`).
#[derive(Resource, Default)]
pub(crate) struct GmSurveyAnswers(pub(crate) SurveyAnswers);

impl GmTicketState {
    fn forget_ids(&mut self) {
        self.ticket_id = 0;
        self.response_id = 0;
    }

    /// The gate of one write, as its sender runs it (`0x5ac8f0`, `0x5acb50`, `0x5acc60`,
    /// `0x5acce0`): `Err` is the error line to show, `Ok(None)` a silent refusal.
    fn gate(&self, intent: &GmTicketIntent, has_player: bool) -> Result<Option<()>, &'static str> {
        let held = self.ticket_id != 0;
        let answered = self.response_id != 0;
        match intent {
            GmTicketIntent::Create {
                text, more_help, ..
            } => {
                let allowed = if *more_help { answered } else { !held };
                if !allowed || !has_player {
                    return Ok(None);
                }
                ticket_text_valid(text).map(Some)
            }
            GmTicketIntent::Update { text } => {
                if !held || answered {
                    return Ok(None);
                }
                ticket_text_valid(text).map(Some)
            }
            GmTicketIntent::Delete => Ok((held && !answered).then_some(())),
            GmTicketIntent::Resolve => Ok(answered.then_some(())),
            GmTicketIntent::ReportLag { .. } => Ok(has_player.then_some(())),
            GmTicketIntent::Ask | GmTicketIntent::AskStatus | GmTicketIntent::SurveySubmit(_) => {
                Ok(Some(()))
            }
        }
    }
}

/// The ticket text check (`0x5ac170`): at most 500 UTF-8 characters, and one token that is not
/// whitespace.
fn ticket_text_valid(text: &str) -> Result<(), &'static str> {
    if text.chars().count() > TICKET_TEXT_MAX {
        return Err("ERR_TICKET_TEXT_TOO_LONG");
    }
    if text.split([' ', '\t', '\r', '\n']).all(str::is_empty) {
        return Err("ERR_TICKET_NO_TEXT");
    }
    Ok(())
}

/// What a ticket verb reads and writes of the game at its call.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct GmTicketLive<'w> {
    state: Option<Res<'w, GmTicketState>>,
    categories: Option<Res<'w, GmTicketCategories>>,
    survey: Option<Res<'w, GmSurveyTables>>,
    answers: Option<ResMut<'w, GmSurveyAnswers>>,
    player: Option<Res<'w, crate::player::Player>>,
    map: Option<Res<'w, benilla_world::world_map::CurrentMap>>,
}

impl GmTicketLive<'_> {
    /// `GetGMTicketCategories` (`0x516aa0`).
    pub(crate) fn categories(&self) -> Vec<(u32, String)> {
        self.categories
            .as_ref()
            .map(|c| c.0.clone())
            .unwrap_or_default()
    }

    pub(crate) fn survey(&self) -> Option<&SurveyTables> {
        self.survey.as_deref().map(|s| &s.0)
    }

    pub(crate) fn answers(&mut self) -> Option<&mut SurveyAnswers> {
        self.answers.as_deref_mut().map(|a| &mut a.0)
    }

    /// `0x5acd50`: the body over the tables, the answers forgotten (`0x5ac1f0`).
    pub(crate) fn submit(&mut self) -> Option<benilla_ui::script::SurveySubmission> {
        let tables = self.survey.as_deref().map(|s| &s.0);
        Some(self.answers.as_deref_mut()?.0.submit(tables))
    }

    /// One verb's send through its sender's gate, in the call; the text check's line to show.
    pub(crate) fn send(&self, intent: GmTicketIntent, net: &NetCommands) -> Option<&'static str> {
        let state = self.state.as_deref()?;
        // Where the active player stands at the call, in WoW coordinates (`0x5ac95e`, `0x5acf68`).
        let pos = self.player.as_ref().map(|p| bevy_to_wow(p.pos));
        let map = self.map.as_ref().map_or(0, |m| m.0);
        match state.gate(&intent, pos.is_some()) {
            Ok(Some(())) => {}
            Ok(None) => {
                debug!("gm ticket: {intent:?} refused by the client's gate");
                return None;
            }
            Err(key) => return Some(key),
        }
        let _ = net.0.send(match intent {
            GmTicketIntent::Ask => ClientCommand::GmTicketGet,
            GmTicketIntent::AskStatus => ClientCommand::GmTicketSystemStatus,
            GmTicketIntent::Delete => ClientCommand::GmTicketDelete,
            GmTicketIntent::Resolve => ClientCommand::GmResponseResolve,
            GmTicketIntent::Update { text } => ClientCommand::GmTicketUpdate { text },
            GmTicketIntent::Create {
                text,
                need_response,
                more_help,
            } => ClientCommand::GmTicketCreate {
                map,
                pos: pos.unwrap_or([0.0; 3]),
                text,
                need_response,
                more_help,
            },
            GmTicketIntent::ReportLag { kind } => ClientCommand::GmReportLag {
                kind,
                map,
                pos: pos.unwrap_or([0.0; 3]),
            },
            GmTicketIntent::SurveySubmit(s) => ClientCommand::GmSurveySubmit {
                survey: s.survey,
                answers: s.answers,
                comment: s.comment,
            },
        });
        None
    }
}

/// `Stuck()`'s cast (`0x510410` -> `0x80da40`): the stuck spell's `CMSG_CAST_SPELL` with no
/// target, sent in the call; the cast entry's own path is #1611.
pub(crate) fn cast_stuck(net: &NetCommands, pending: Option<&mut crate::spell::PendingCast>) {
    let count = pending.map_or(0, |p| p.take_count());
    let _ = net.0.send(ClientCommand::CastSpell {
        count,
        spell_id: SPELL_STUCK,
        target: None,
    });
}

/// `UPDATE_TICKET`'s arguments, `"%d%s%f%f%f%d%d"` (`0x5ad3e6`): category, text, the three day
/// figures, assigned, opened. No ticket is no arguments at all (`0x5ad322`).
fn update_ticket_args(ticket: Option<&GmTicket>) -> Vec<ScriptValue> {
    let Some(t) = ticket else {
        return Vec::new();
    };
    vec![
        ScriptValue::Int(i64::from(t.category)),
        ScriptValue::Str(t.text.clone()),
        ScriptValue::Number(f64::from(t.ticket_age)),
        ScriptValue::Number(f64::from(t.oldest_ticket_age)),
        ScriptValue::Number(f64::from(t.update_time)),
        ScriptValue::Int(i64::from(t.assigned_to_gm)),
        ScriptValue::Int(i64::from(t.opened_by_gm)),
    ]
}

/// `GMTicketCategory.dbc` as the `(id, name)` pairs `GetGMTicketCategories()` returns.
#[derive(Resource)]
pub(crate) struct GmTicketCategories(pub(crate) Vec<(u32, String)>);

/// Startup, after the MPQ chain opens: a bare `Startup` races the open and can leave the category
/// list empty for the whole session.
fn load_gm_ticket_dbc(
    mut commands: Commands,
    world_assets: Option<Res<benilla_assets::WorldAssets>>,
) {
    use benilla_assets::LockRecover;
    let Some(world_assets) = world_assets else {
        return;
    };
    let mut chain = world_assets.chain.lock_recover();
    match benilla_formats::load_gm_ticket_categories(&mut chain) {
        Ok(cat) => {
            info!(
                "gm ticket: GMTicketCategory.dbc loaded ({} categories)",
                cat.len()
            );
            commands.insert_resource(GmTicketCategories(
                cat.categories()
                    .iter()
                    .map(|c| (c.id, c.name.clone()))
                    .collect(),
            ));
        }
        Err(e) => warn!("gm ticket: GMTicketCategory.dbc failed to load: {e:#}"),
    }
}

/// The four `GMSurvey*.dbc` tables as `GMSurveyQuestion` and `GMSurveyAnswer` read them.
#[derive(Resource)]
pub(crate) struct GmSurveyTables(pub(crate) SurveyTables);

/// Startup, after the MPQ chain opens, as [`load_gm_ticket_dbc`].
fn load_gm_survey_dbc(
    mut commands: Commands,
    world_assets: Option<Res<benilla_assets::WorldAssets>>,
) {
    use benilla_assets::LockRecover;
    let Some(world_assets) = world_assets else {
        return;
    };
    let mut chain = world_assets.chain.lock_recover();
    match benilla_formats::load_gm_survey(&mut chain) {
        Ok(s) => {
            info!("gm survey: survey {} loaded", s.id);
            commands.insert_resource(GmSurveyTables(SurveyTables {
                id: s.id,
                survey_row: s.survey_row,
                questions: s.questions,
                question_text: s.question_text,
                answers: s.answers,
            }));
        }
        Err(e) => warn!("gm survey: GMSurvey tables failed to load: {e:#}"),
    }
}

/// The GM ticket's packet handlers.
pub(crate) mod net {
    use benilla_protocol::messages::{
        GMTICKET_RESPONSE_TICKET_DELETED, GMTICKET_STATUS_DBERROR, GMTICKET_STATUS_HASTEXT,
    };
    use benilla_protocol::{SessionEvent, SessionEventKind};
    use benilla_ui::script::ScriptValue;
    use bevy::prelude::*;

    use crate::net::{ClientCommand, NetCommands, NetHandlerApp};
    use crate::ui_action::signals::SignalSink;
    use crate::ui_action::UiError;
    use crate::ui_script::live::UiEvents;

    use super::{update_ticket_args, GmTicketState};

    /// Register the ticket's handlers, called from [`super::UiGmTicketPlugin`].
    pub(super) fn register(app: &mut App) {
        use SessionEventKind as K;
        app.net_handler(K::GmTicket, on_answer)
            .net_handler(K::GmTicketSystemStatus, on_answer)
            .net_handler(K::GmTicketStatusUpdate, on_answer)
            .net_handler(K::GmTicketCreated, on_answer)
            .net_handler(K::GmTicketUpdated, on_answer)
            .net_handler(K::GmTicketDeleted, on_answer)
            .net_handler(K::GmResponseDbError, on_answer)
            .net_handler(K::GmResponseReceived, on_answer)
            .net_handler(K::GmResponseStatusUpdate, on_answer);
    }

    /// `CMSG_GMTICKET_GETTICKET`, the handler's re-ask (`0x5acbf0`).
    fn ask(net: &NetCommands) {
        let _ = net.0.send(ClientCommand::GmTicketGet);
    }

    /// What one answer raises once its writes have applied.
    enum Raise {
        Nothing,
        Event(&'static str, Vec<ScriptValue>),
        Line(&'static str),
        /// Status 0's line, then the bare event (`0x5ad322`).
        LineThenBare(&'static str),
    }

    /// The handler (`0x5ad240`) and the queue status's arm (`0x6e39d5`): each arm writes the ids,
    /// then fires its event or shows its line, at its step.
    pub(super) fn on_answer(
        In(ev): In<SessionEvent>,
        mut ticket: ResMut<GmTicketState>,
        mut ui: ResMut<UiEvents>,
        net: Res<NetCommands>,
    ) {
        let bare = || Raise::Event("UPDATE_TICKET", Vec::new());
        let raise = match ev {
            SessionEvent::GmTicket { status, ticket: t } => match t {
                // Status 6 holds the ticket and drops any answer (`0x5ad2f9`), then the event with
                // its seven arguments (`0x5ad3e6`).
                Some(t) if status == GMTICKET_STATUS_HASTEXT => {
                    ticket.response_id = 0;
                    ticket.ticket_id = t.id;
                    Raise::Event("UPDATE_TICKET", update_ticket_args(Some(&t)))
                }
                // Any other fires it bare, status 0 after its line; the ids stand (`0x5ad322`).
                _ if status == GMTICKET_STATUS_DBERROR => {
                    Raise::LineThenBare("ERR_TICKET_DB_ERROR")
                }
                _ => bare(),
            },
            SessionEvent::GmTicketSystemStatus { status } => Raise::Event(
                "UPDATE_GM_STATUS",
                vec![ScriptValue::Int(i64::from(status))],
            ),
            // 1 and 4 re-ask, 2 closes the ticket, 3 closes it and offers the survey (`0x5ad42d`).
            SessionEvent::GmTicketStatusUpdate { status } => match status {
                1 | 4 => {
                    ask(&net);
                    Raise::Nothing
                }
                2 => {
                    ticket.forget_ids();
                    bare()
                }
                3 => {
                    ticket.forget_ids();
                    Raise::Event("GMSURVEY_DISPLAY", Vec::new())
                }
                other => {
                    debug!("gm ticket: status update {other}");
                    Raise::Nothing
                }
            },
            // The create and update answers share one switch (`0x5ad27f`): 2 and 4 re-ask, 1, 3
            // and 5 show their lines.
            SessionEvent::GmTicketCreated { response }
            | SessionEvent::GmTicketUpdated { response } => match response {
                1 => Raise::Line("ERR_TICKET_ALREADY_EXISTS"),
                2 | 4 => {
                    ask(&net);
                    Raise::Nothing
                }
                3 => Raise::Line("ERR_TICKET_CREATE_ERROR"),
                5 => Raise::Line("ERR_TICKET_UPDATE_ERROR"),
                code => {
                    debug!("gm ticket: write answered {code}");
                    Raise::Nothing
                }
            },
            // 9 drops both ids and fires bare; anything else is the database line (`0x5ad403`).
            SessionEvent::GmTicketDeleted { response } => {
                if response == GMTICKET_RESPONSE_TICKET_DELETED {
                    ticket.forget_ids();
                    bare()
                } else {
                    Raise::Line("ERR_TICKET_DB_ERROR")
                }
            }
            SessionEvent::GmResponseDbError => Raise::Line("ERR_GMRESPONSE_DB_ERROR"),
            // Both ids from the packet, then the event (`0x5ad4ef`).
            SessionEvent::GmResponseReceived { response } => {
                ticket.response_id = response.response_id;
                ticket.ticket_id = response.ticket_id;
                Raise::Event(
                    "GMRESPONSE_RECEIVED",
                    vec![
                        ScriptValue::Str(response.text),
                        ScriptValue::Str(response.response),
                    ],
                )
            }
            // Both ids drop, then the survey or a bare update (`0x5ad4b2`).
            SessionEvent::GmResponseStatusUpdate { show_survey } => {
                ticket.forget_ids();
                if show_survey {
                    Raise::Event("GMSURVEY_DISPLAY", Vec::new())
                } else {
                    bare()
                }
            }
            _ => Raise::Nothing,
        };
        match raise {
            Raise::Nothing => {}
            Raise::Event(event, args) => ui.fire(event, args),
            Raise::Line(key) => ui.line(UiError::key(key)),
            Raise::LineThenBare(key) => {
                ui.line(UiError::key(key));
                ui.fire("UPDATE_TICKET", Vec::new());
            }
        }
    }
}

/// The world entry's ticket step (`0x5282a8` -> `0x5ac160`), after `PLAYER_ENTERING_WORLD`: both
/// ids zeroed, so the gated verbs refuse until the next `SMSG_GMTICKET_GETTICKET` re-arms them.
pub(crate) fn enter_world(world: &mut World) {
    if let Some(mut ticket) = world.get_resource_mut::<GmTicketState>() {
        ticket.forget_ids();
    }
}

/// The GM trouble-ticket flow: the handlers, the tables and the verbs' sends.
pub(crate) struct UiGmTicketPlugin;

impl Plugin for UiGmTicketPlugin {
    fn build(&self, app: &mut App) {
        net::register(app);
        app.init_resource::<GmTicketState>()
            .init_resource::<GmSurveyAnswers>()
            .add_systems(
                Startup,
                (load_gm_ticket_dbc, load_gm_survey_dbc).after(benilla_assets::AssetSet::Open),
            );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_protocol::messages::{
        GmResponse, GMTICKET_STATUS_DEFAULT, GMTICKET_STATUS_HASTEXT,
    };
    use benilla_protocol::SessionEvent;
    use bevy::ecs::system::RunSystemOnce;

    use crate::ui_script::live::UiEvents;

    fn ticket(id: u32) -> Box<GmTicket> {
        Box::new(GmTicket {
            id,
            text: "Stuck in a rock.".into(),
            category: 1,
            ticket_age: 0.25,
            oldest_ticket_age: 2.5,
            update_time: 0.01,
            assigned_to_gm: 2,
            opened_by_gm: 1,
        })
    }

    fn create(more_help: bool) -> GmTicketIntent {
        GmTicketIntent::Create {
            text: "help".into(),
            need_response: true,
            more_help,
        }
    }

    /// The handler's world: the ids, the event queue and the wire.
    fn handler_world() -> (World, crossbeam_channel::Receiver<ClientCommand>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut w = World::new();
        w.init_resource::<GmTicketState>();
        w.init_resource::<UiEvents>();
        w.insert_resource(NetCommands(tx));
        (w, rx)
    }

    /// Each packet through the handler, then what it queued, in order, a line as `<world>`.
    fn answer(w: &mut World, ev: SessionEvent) -> Vec<String> {
        w.run_system_once_with(net::on_answer, ev).unwrap();
        let lines = w.resource::<UiEvents>().lines();
        *w.resource_mut::<UiEvents>() = UiEvents::default();
        lines
    }

    fn ids(w: &World) -> (u32, u32) {
        let s = w.resource::<GmTicketState>();
        (s.ticket_id, s.response_id)
    }

    /// The event leads with the category, the packet with the id and text.
    #[test]
    fn the_event_args_lead_with_the_category_not_the_text() {
        let t = ticket(7);
        let args = update_ticket_args(Some(&t));
        assert_eq!(args[0], ScriptValue::Int(1), "arg1 is the category");
        assert_eq!(args[1], ScriptValue::Str("Stuck in a rock.".into()));
        assert_eq!(args.len(), 7);
        assert_eq!(args[5], ScriptValue::Int(2), "arg6 assignedToGM");
        assert_eq!(args[6], ScriptValue::Int(1), "arg7 openedByGM");
    }

    /// `HelpFrame.lua` tests `if ( category )`: a `0` would read as a ticket, so no ticket is no
    /// arguments (#188); status 0 shows its line first (`0x5ad322`) and the ids survive.
    #[test]
    fn a_no_ticket_answer_fires_bare_after_any_db_line_and_keeps_the_ids() {
        let (mut w, _rx) = handler_world();
        let ask = |status, t| SessionEvent::GmTicket { status, ticket: t };
        assert_eq!(
            answer(&mut w, ask(GMTICKET_STATUS_HASTEXT, Some(ticket(9)))),
            ["UPDATE_TICKET 1 Stuck in a rock. Number(0.25) Number(2.5) Number(0.009999999776482582) 2 1"]
        );
        assert_eq!(ids(&w), (9, 0));
        assert_eq!(
            answer(&mut w, ask(GMTICKET_STATUS_DEFAULT, None)),
            ["UPDATE_TICKET"]
        );
        assert_eq!(answer(&mut w, ask(0, None)), ["<world>", "UPDATE_TICKET"]);
        assert_eq!(ids(&w).0, 9, "0x5ad322 leaves the ticket id alone");
    }

    /// The window's 10-minute poll is answered each time, an unchanged ticket too.
    #[test]
    fn a_repeated_identical_answer_fires_again() {
        let (mut w, _rx) = handler_world();
        for _ in 0..2 {
            let ev = SessionEvent::GmTicket {
                status: GMTICKET_STATUS_HASTEXT,
                ticket: Some(ticket(3)),
            };
            assert_eq!(answer(&mut w, ev).len(), 1);
        }
    }

    /// `0x5ad27f`: 2 and 4 re-ask in the handler, 1, 3 and 5 show their lines, 7 is silent.
    #[test]
    fn create_and_update_answers_reask_or_show_their_lines() {
        let (mut w, rx) = handler_world();
        for response in [2, 4] {
            assert!(answer(&mut w, SessionEvent::GmTicketCreated { response }).is_empty());
        }
        let asks = rx.try_iter().collect::<Vec<_>>();
        assert!(matches!(
            asks.as_slice(),
            [ClientCommand::GmTicketGet, ClientCommand::GmTicketGet]
        ));
        for response in [1, 3, 5] {
            assert_eq!(
                answer(&mut w, SessionEvent::GmTicketUpdated { response }),
                ["<world>"]
            );
        }
        assert!(answer(&mut w, SessionEvent::GmTicketUpdated { response: 7 }).is_empty());
        assert!(rx.try_iter().next().is_none());
    }

    /// `0x5ad403`: 9 drops both ids and fires bare; a refusal is the database line.
    #[test]
    fn a_delete_clears_the_ids_and_fires_bare_and_a_refusal_is_a_db_line() {
        let (mut w, _rx) = handler_world();
        w.resource_mut::<GmTicketState>().ticket_id = 4;
        assert_eq!(
            answer(&mut w, SessionEvent::GmTicketDeleted { response: 9 }),
            ["UPDATE_TICKET"]
        );
        assert_eq!(ids(&w), (0, 0));
        assert_eq!(
            answer(&mut w, SessionEvent::GmTicketDeleted { response: 1 }),
            ["<world>"]
        );
    }

    /// `0x5ad42d`: 1 and 4 re-ask, 2 closes the ticket, 3 closes it and offers the survey.
    #[test]
    fn the_status_push_reasks_closes_or_offers_the_survey() {
        let (mut w, rx) = handler_world();
        for status in [1, 4] {
            assert!(answer(&mut w, SessionEvent::GmTicketStatusUpdate { status }).is_empty());
        }
        assert_eq!(rx.try_iter().count(), 2);
        w.resource_mut::<GmTicketState>().ticket_id = 5;
        assert_eq!(
            answer(&mut w, SessionEvent::GmTicketStatusUpdate { status: 2 }),
            ["UPDATE_TICKET"]
        );
        assert_eq!(ids(&w), (0, 0));
        w.resource_mut::<GmTicketState>().ticket_id = 5;
        assert_eq!(
            answer(&mut w, SessionEvent::GmTicketStatusUpdate { status: 3 }),
            ["GMSURVEY_DISPLAY"]
        );
        assert_eq!(ids(&w), (0, 0));
    }

    /// `0x6e39ee`: the queue status fires with its value.
    #[test]
    fn the_queue_status_fires_its_value() {
        let (mut w, _rx) = handler_world();
        assert_eq!(
            answer(&mut w, SessionEvent::GmTicketSystemStatus { status: 1 }),
            ["UPDATE_GM_STATUS 1"]
        );
    }

    /// A GM's answer sets both ids; its close drops them and fires the survey or a bare update.
    #[test]
    fn a_gm_response_arms_the_follow_up_and_its_close_disarms_it() {
        let (mut w, _rx) = handler_world();
        let received = SessionEvent::GmResponseReceived {
            response: Box::new(GmResponse {
                response_id: 1,
                ticket_id: 8,
                text: "Stuck.".into(),
                response: "Hearth.".into(),
            }),
        };
        assert_eq!(
            answer(&mut w, received),
            ["GMRESPONSE_RECEIVED Stuck. Hearth."]
        );
        assert_eq!(ids(&w), (8, 1));
        let state = w.resource::<GmTicketState>();
        assert_eq!(state.gate(&create(true), true), Ok(Some(())));
        assert_eq!(state.gate(&GmTicketIntent::Resolve, true), Ok(Some(())));
        assert_eq!(
            state.gate(&create(false), true),
            Ok(None),
            "a ticket is held"
        );
        assert_eq!(
            state.gate(&GmTicketIntent::Delete, true),
            Ok(None),
            "an answered ticket cannot be abandoned"
        );
        assert_eq!(
            answer(
                &mut w,
                SessionEvent::GmResponseStatusUpdate { show_survey: false }
            ),
            ["UPDATE_TICKET"]
        );
        let state = w.resource::<GmTicketState>();
        assert_eq!(state.gate(&GmTicketIntent::Resolve, true), Ok(None));
    }

    /// The senders' gates (`0x5ac8f0`, `0x5acb50`, `0x5acc60`): no edit or delete without a ticket,
    /// no second create while one is open, no create without a player.
    #[test]
    fn the_writes_are_gated_on_the_clients_ticket_id() {
        let mut state = GmTicketState::default();
        let update = GmTicketIntent::Update { text: "x".into() };
        assert_eq!(state.gate(&update, true), Ok(None));
        assert_eq!(state.gate(&GmTicketIntent::Delete, true), Ok(None));
        assert_eq!(state.gate(&create(false), true), Ok(Some(())));
        assert_eq!(state.gate(&create(false), false), Ok(None));
        assert_eq!(
            state.gate(&create(true), true),
            Ok(None),
            "no answer to follow"
        );
        state.ticket_id = 2;
        assert_eq!(state.gate(&update, true), Ok(Some(())));
        assert_eq!(state.gate(&GmTicketIntent::Delete, true), Ok(Some(())));
        assert_eq!(state.gate(&create(false), true), Ok(None));
        assert_eq!(state.gate(&GmTicketIntent::Ask, true), Ok(Some(())));
    }

    /// The ticket text check (`0x5ac170`): 500 UTF-8 characters, and something besides whitespace.
    #[test]
    fn ticket_text_is_bounded_in_characters_and_must_not_be_blank() {
        assert_eq!(ticket_text_valid(&"é".repeat(500)), Ok(()));
        assert_eq!(
            ticket_text_valid(&"a".repeat(501)),
            Err("ERR_TICKET_TEXT_TOO_LONG")
        );
        assert_eq!(ticket_text_valid(" \t\r\n "), Err("ERR_TICKET_NO_TEXT"));
        assert_eq!(ticket_text_valid(""), Err("ERR_TICKET_NO_TEXT"));
        let state = GmTicketState::default();
        let blank = GmTicketIntent::Create {
            text: "  ".into(),
            need_response: false,
            more_help: false,
        };
        assert_eq!(state.gate(&blank, true), Err("ERR_TICKET_NO_TEXT"));
    }
}
