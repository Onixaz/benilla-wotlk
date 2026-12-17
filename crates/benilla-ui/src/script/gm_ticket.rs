//! The GM ticket globals the stock Help window calls (`0x5ad070`-`0x5ad230`). Each verb sends inside
//! its call through the app's sender, which gates the writes on the client's ticket and response
//! ids (`0x5ac8f0`, `0x5acb50`, `0x5acc60`, `0x5acce0`); `GetGMTicket()` is a send, answered by the
//! `UPDATE_TICKET` event. The category list, the survey tables and the survey's answers
//! (`0xc1e8c4`, `0xc1e8d8`, `0xc1e900`) are the app's, read and written at the call.

use mlua::{Lua, MultiValue, Value};

use super::binding_abi::{ftol, number_arg};

/// One ticket verb's send, through its sender's gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GmTicketIntent {
    /// `GetGMTicket()` (`0x5ad070`): `CMSG_GMTICKET_GETTICKET`.
    Ask,
    /// `GetGMStatus()` (`0x5ad1c0`): `CMSG_GMTICKET_SYSTEMSTATUS`.
    AskStatus,
    /// `DeleteGMTicket()` (`0x5ad140`): `CMSG_GMTICKET_DELETETICKET`.
    Delete,
    /// `NewGMTicket(text, needResponse)` (`0x5ad080`), or `GMResponseNeedMoreHelp(text)`
    /// (`0x5ad150`), which files the follow-up with a reply wanted: `CMSG_GMTICKET_CREATE`.
    Create {
        text: String,
        need_response: bool,
        more_help: bool,
    },
    /// `UpdateGMTicket(text)` (`0x5ad0f0`): `CMSG_GMTICKET_UPDATETEXT`.
    Update { text: String },
    /// `GMResponseResolve()` (`0x5ad1b0`): `CMSG_GMRESPONSE_RESOLVE`.
    Resolve,
    /// `GMReportLag(lagType)` (`0x5ad020`): `CMSG_GM_REPORT_LAG` with the argument less one,
    /// wrapping, and where the player stands; nothing without a player (`0x5acf30`).
    ReportLag { kind: u32 },
    /// `GMSurveySubmit()` (`0x5acd50`): `CMSG_GMSURVEY_SUBMIT`, ungated.
    SurveySubmit(SurveySubmission),
}

/// The survey slots per survey (`GMSurveySurveys`' ten question columns).
pub const SURVEY_QUESTIONS: usize = 10;

/// The survey's tables, as `GMSurveyQuestion` and `GMSurveyAnswer` read them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SurveyTables {
    /// `GMSurveyCurrentSurvey`'s survey for the locale, 0 without one.
    pub id: u32,
    /// Whether `GMSurveySurveys` has that survey's row.
    pub survey_row: bool,
    /// That survey's question ids, 0 for an empty slot.
    pub questions: [u32; SURVEY_QUESTIONS],
    /// `(question id, text)` per `GMSurveyQuestions` row.
    pub question_text: Vec<(u32, String)>,
    /// `(question id, sort index, text)` per `GMSurveyAnswers` row, in file order.
    pub answers: Vec<(u32, u32, String)>,
}

/// What the window answered since the last submit: the ranks (`0xc1e8c4`), each question's
/// comment (`0xc1e8d8`) and the overall comment (`0xc1e900`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SurveyAnswers {
    ranks: [u8; SURVEY_QUESTIONS],
    comments: [Option<String>; SURVEY_QUESTIONS],
    comment: Option<String>,
}

/// One `CMSG_GMSURVEY_SUBMIT` body's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurveySubmission {
    pub survey: u32,
    /// `(question id, rank, comment)` per slot, up to the first empty question id.
    pub answers: Vec<(u32, u8, String)>,
    pub comment: String,
}

impl SurveyTables {
    /// The question id in 1-based slot `index`, when the survey names one there with a row.
    fn question(&self, index: i32) -> Option<u32> {
        let slot = usize::try_from(index.checked_sub(1)?).ok()?;
        let qid = *self.questions.get(slot)?;
        (qid > 0 && self.question_text.iter().any(|(id, _)| *id == qid)).then_some(qid)
    }

    fn has_question_row(&self, qid: i64) -> bool {
        self.question_text
            .iter()
            .any(|(id, _)| i64::from(*id) == qid)
    }

    /// `0x5ac680`: the answer rows naming question id `index - 1` itself, not the slot's question
    /// (12340's own reading, kept), once the survey's row and a question row of that id exist.
    fn num_answers(&self, index: i32) -> i32 {
        if !(1..=SURVEY_QUESTIONS as i32).contains(&index) {
            return 0;
        }
        // 0x5ac690-0x5ac6db: the current survey's id must have a GMSurveySurveys row.
        if !self.survey_row {
            return 0;
        }
        let qid = index - 1;
        if qid <= 0 || !self.has_question_row(i64::from(qid)) {
            return 0;
        }
        self.answers
            .iter()
            .filter(|(id, ..)| *id as i32 == qid)
            .count() as i32
    }
}

impl SurveyAnswers {
    /// `0x5ac260`: the rank and the comment, an empty one as none.
    pub fn set_answer(&mut self, slot: usize, rank: u8, comment: String) {
        if let Some(r) = self.ranks.get_mut(slot) {
            *r = rank;
            self.comments[slot] = (!comment.is_empty()).then_some(comment);
        }
    }

    /// `0x5ac2d0`: the overall comment, an empty one as none.
    pub fn set_comment(&mut self, comment: String) {
        self.comment = (!comment.is_empty()).then_some(comment);
    }

    /// The body over `tables` (`0x5acd50`), then every answer forgotten (`0x5ac1f0`).
    pub fn submit(&mut self, tables: Option<&SurveyTables>) -> SurveySubmission {
        let mut answers = Vec::new();
        let questions = tables.map(|t| t.questions).unwrap_or_default();
        for (i, &qid) in questions.iter().enumerate() {
            if qid == 0 {
                break;
            }
            let comment = self.comments[i].take().unwrap_or_default();
            answers.push((qid, self.ranks[i], comment));
        }
        let out = SurveySubmission {
            survey: tables.map_or(0, |t| t.id),
            answers,
            comment: self.comment.take().unwrap_or_default(),
        };
        *self = Self::default();
        out
    }
}

/// `lua_isstring` then `lua_tolstring`: a string, or a number in its string form.
fn ticket_text(lua: &Lua, v: Option<&Value>) -> mlua::Result<Option<String>> {
    match v {
        Some(v @ (Value::String(_) | Value::Integer(_) | Value::Number(_))) => {
            Ok(lua.coerce_string(v.clone())?.map(|s| s.to_string_lossy()))
        }
        _ => Ok(None),
    }
}

/// The send through the lent view, the text check's refusal shown inside the call (`0x5ac170`).
fn send(lua: &Lua, intent: GmTicketIntent) {
    if let Some(key) = super::live::write_live(|l| l.gm_ticket_send(intent)).flatten() {
        super::ui_errors::show_now(lua, key);
    }
}

/// `f` over the survey tables at the call; `None` with none loaded.
fn with_survey<R>(f: impl FnOnce(&SurveyTables) -> Option<R>) -> Option<R> {
    super::live::read_live(|l| l.gm_survey_tables().and_then(f)).flatten()
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // `GetGMTicketCategories()` (`0x516aa0`): a flat `id, name, ...` list of the table's rows.
    g.set(
        "GetGMTicketCategories",
        lua.create_function(|lua, ()| {
            let categories =
                super::live::read_live(|l| l.gm_ticket_categories()).unwrap_or_default();
            let mut out = Vec::with_capacity(categories.len() * 2);
            for (id, name) in categories {
                out.push(Value::Integer(i64::from(id)));
                out.push(Value::String(lua.create_string(&name)?));
            }
            Ok(MultiValue::from_vec(out))
        })?,
    )?;

    // The argument-free sends.
    for (name, intent) in [
        ("GetGMTicket", GmTicketIntent::Ask),
        ("GetGMStatus", GmTicketIntent::AskStatus),
        ("DeleteGMTicket", GmTicketIntent::Delete),
        ("GMResponseResolve", GmTicketIntent::Resolve),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, ()| {
                send(lua, intent.clone());
                Ok(())
            })?,
        )?;
    }

    // NewGMTicket(ticketDescription, needResponse): a string and a real boolean (`0x5ad0a1`),
    // else the usage error; secure code only (`0x5ad0a8`, kind `0x11`).
    g.set(
        "NewGMTicket",
        lua.create_function(|lua, args: MultiValue| {
            let text = ticket_text(lua, args.front())?;
            let (Some(text), Some(&Value::Boolean(need_response))) = (text, args.get(1)) else {
                return Err(mlua::Error::runtime(
                    "Usage: NewGMTicket(ticketDescription, needResponse)",
                ));
            };
            if super::taint::secure_only(lua) {
                let create = GmTicketIntent::Create {
                    text,
                    need_response,
                    more_help: false,
                };
                send(lua, create);
            }
            Ok(())
        })?,
    )?;

    // UpdateGMTicket(ticketDescription) (`0x5ad0f0`): secure code only (kind `0x11`).
    g.set(
        "UpdateGMTicket",
        lua.create_function(|lua, args: MultiValue| {
            let Some(text) = ticket_text(lua, args.front())? else {
                return Err(mlua::Error::runtime(
                    "Usage: UpdateGMTicket(ticketDescription)",
                ));
            };
            if super::taint::secure_only(lua) {
                send(lua, GmTicketIntent::Update { text });
            }
            Ok(())
        })?,
    )?;

    // GMResponseNeedMoreHelp(newTicketDescription) (`0x5ad150`): a create with a reply wanted and
    // the need-more-help byte set (`0x5ad191`), secure code only (kind `0x11`).
    g.set(
        "GMResponseNeedMoreHelp",
        lua.create_function(|lua, args: MultiValue| {
            let Some(text) = ticket_text(lua, args.front())? else {
                return Err(mlua::Error::runtime(
                    "Usage: GMResponseNeedMoreHelp(newTicketDescription)",
                ));
            };
            if super::taint::secure_only(lua) {
                let create = GmTicketIntent::Create {
                    text,
                    need_response: true,
                    more_help: true,
                };
                send(lua, create);
            }
            Ok(())
        })?,
    )?;

    // `Stuck()` (`0x510410`): the spell book's stuck spell cast through `0x80da40`, inside the call.
    g.set(
        "Stuck",
        lua.create_function(|lua, ()| {
            super::calls::make(lua, super::ScriptCall::Stuck);
            Ok(())
        })?,
    )?;

    // GMReportLag(lagType) (`0x5ad020`).
    g.set(
        "GMReportLag",
        lua.create_function(|lua, kind: Value| {
            let kind = number_arg(lua, kind, "Usage: GMReportLag(number)")?;
            let kind = (kind as u32).wrapping_sub(1);
            send(lua, GmTicketIntent::ReportLag { kind });
            Ok(())
        })?,
    )?;

    // GMSurveyQuestion(index) (`0x5ac750`): the question text in slot `index`, else nil.
    g.set(
        "GMSurveyQuestion",
        lua.create_function(|lua, index: Value| {
            let index = number_arg(lua, index, "Usage: GMSurveyGetQuestion(index)")?;
            Ok(with_survey(|survey| {
                let qid = survey.question(index)?;
                survey
                    .question_text
                    .iter()
                    .find(|(id, _)| *id == qid)
                    .map(|(_, t)| t.clone())
            }))
        })?,
    )?;

    // GMSurveyNumAnswers(index) (`0x5ac870`): `0x5ac680`'s count for 1 to 10, else 0.
    g.set(
        "GMSurveyNumAnswers",
        lua.create_function(|lua, index: Value| {
            let index = number_arg(lua, index, "Usage: GMSurveyGetNumAnswers(questionIndex)")?;
            Ok(with_survey(|survey| Some(survey.num_answers(index))).unwrap_or(0))
        })?,
    )?;

    // GMSurveyAnswer(questionIndex, answerIndex) (`0x5ac7d0`): the first answer row in file order
    // naming that question at sort index `answerIndex - 1`, else nil. The usage error needs both
    // arguments to fail the number test; one failing alone reads as 0.
    g.set(
        "GMSurveyAnswer",
        lua.create_function(|lua, (q, a): (Value, Value)| {
            let q = lua.coerce_number(q)?;
            let a = lua.coerce_number(a)?;
            if q.is_none() && a.is_none() {
                return Err(mlua::Error::runtime(
                    "Usage: GMSurveyGetAnswer(questionIndex, answerIndex)",
                ));
            }
            let sort = (ftol(a.unwrap_or(0.0)) as u32).wrapping_sub(1);
            Ok(with_survey(|survey| {
                let qid = survey.question(ftol(q.unwrap_or(0.0)))?;
                survey
                    .answers
                    .iter()
                    .find(|(id, s, _)| *id == qid && *s == sort)
                    .map(|(_, _, t)| t.clone())
            }))
        })?,
    )?;

    // GMSurveyAnswerSubmit(question, rank, comment) (`0x5ac390`): keeps the rank's low byte and
    // the comment, an empty one as none (`0x5ac260`).
    g.set(
        "GMSurveyAnswerSubmit",
        lua.create_function(|lua, args: MultiValue| {
            let arg = |i: usize| args.get(i).cloned().unwrap_or(Value::Nil);
            let q = lua.coerce_number(arg(0))?;
            let rank = lua.coerce_number(arg(1))?;
            let comment = ticket_text(lua, args.get(2))?;
            let (Some(q), Some(rank), Some(comment)) = (q, rank, comment) else {
                return Err(mlua::Error::runtime(
                    "Usage: GMSurveyAnswerSubmit(question, rank, comment)",
                ));
            };
            let slot = (ftol(q) as u32).wrapping_sub(1) as usize;
            if slot >= SURVEY_QUESTIONS {
                return Err(mlua::Error::runtime(format!(
                    "GMSurveyAnswerSubmit: Questions limited from 1 to {SURVEY_QUESTIONS}"
                )));
            }
            let rank = ftol(rank) as u8;
            super::live::write_live(|l| {
                if let Some(answers) = l.gm_survey_answers() {
                    answers.set_answer(slot, rank, comment);
                }
            });
            Ok(())
        })?,
    )?;

    // GMSurveyCommentSubmit(comment) (`0x5ac480`): replaces the overall comment (`0x5ac2d0`).
    g.set(
        "GMSurveyCommentSubmit",
        lua.create_function(|lua, args: MultiValue| {
            let Some(comment) = ticket_text(lua, args.front())? else {
                return Err(mlua::Error::runtime(
                    "Usage: GMSurveyCommentSubmit(comment)",
                ));
            };
            super::live::write_live(|l| {
                if let Some(answers) = l.gm_survey_answers() {
                    answers.set_comment(comment);
                }
            });
            Ok(())
        })?,
    )?;

    // GMSurveySubmit() (`0x5ad230`): sends what was answered, then forgets it (`0x5acd50`).
    g.set(
        "GMSurveySubmit",
        lua.create_function(|lua, ()| {
            if let Some(submission) = super::live::write_live(|l| l.gm_survey_submit()).flatten() {
                send(lua, GmTicketIntent::SurveySubmit(submission));
            }
            Ok(())
        })?,
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::live::TestView;
    use crate::script::UiScript;

    fn survey() -> TestView {
        let mut view = TestView::default();
        view.gm.survey = Some(SurveyTables {
            id: 7,
            survey_row: true,
            questions: [30, 31, 0, 0, 0, 0, 0, 0, 0, 0],
            question_text: vec![
                (30, "Speed?".into()),
                (31, "Polite?".into()),
                (1, "One".into()),
            ],
            answers: vec![
                (30, 1, "Slow".into()),
                (30, 0, "Fast".into()),
                (31, 0, "Yes".into()),
                (1, 0, "A".into()),
                (1, 1, "B".into()),
            ],
        });
        view
    }

    /// `0x5ac530`/`0x5ac5b0`: a slot reads through the survey's question id; an answer is
    /// matched by its sort index, not its row order.
    #[test]
    fn questions_and_answers_read_through_the_current_survey() {
        let mut s = UiScript::new().unwrap();
        let mut view = survey();
        s.with_live(&mut view, |s| {
            let q: Option<String> = s.eval("return GMSurveyQuestion(2)").unwrap();
            assert_eq!(q.as_deref(), Some("Polite?"));
            let q: Option<String> = s.eval("return GMSurveyQuestion(3)").unwrap();
            assert_eq!(q, None, "an empty slot");
            let q: Option<String> = s.eval("return GMSurveyQuestion(11)").unwrap();
            assert_eq!(q, None, "past the ten slots");
            let a: Option<String> = s.eval("return GMSurveyAnswer(1, 1)").unwrap();
            assert_eq!(a.as_deref(), Some("Fast"));
            let a: Option<String> = s.eval("return GMSurveyAnswer(1, 'x')").unwrap();
            assert_eq!(a, None, "one non-number reads as 0");
            assert!(s.eval::<()>("GMSurveyAnswer()").is_err());
            assert!(s.eval::<()>("GMSurveyQuestion()").is_err());
        });
    }

    /// `0x5ac680`: the count reads question id `index - 1`, not slot `index`'s question; 0 for
    /// slot 1 (id 0) and out of range.
    #[test]
    fn the_answer_count_reads_the_index_less_one_as_the_question_id() {
        let mut s = UiScript::new().unwrap();
        let mut view = survey();
        s.with_live(&mut view, |s| {
            let n = |s: &mut UiScript, i: i32| -> i32 {
                s.eval(&format!("return GMSurveyNumAnswers({i})")).unwrap()
            };
            assert_eq!(n(s, 2), 2, "question id 1's two rows");
            assert_eq!(n(s, 1), 0, "question id 0");
            assert_eq!(n(s, 3), 0, "no question row 2");
            assert_eq!(n(s, 11), 0);
            let err = s.run("GMSurveyNumAnswers()").unwrap_err().to_string();
            assert!(err.contains("Usage: GMSurveyGetNumAnswers(questionIndex)"));
        });
    }

    /// `0x5ac6bd`-`0x5ac6db`: without the current survey's `GMSurveySurveys` row every count is
    /// 0; the survey's own questions need no row of their own.
    #[test]
    fn the_answer_count_needs_the_current_surveys_row() {
        let mut s = UiScript::new().unwrap();
        let n = |view: &mut TestView, s: &mut UiScript| -> i32 {
            s.with_live(view, |s| s.eval("return GMSurveyNumAnswers(2)").unwrap())
        };
        let mut view = survey();
        view.gm.survey.as_mut().unwrap().survey_row = false;
        assert_eq!(n(&mut view, &mut s), 0, "no survey row");
        let mut view = survey();
        view.gm
            .survey
            .as_mut()
            .unwrap()
            .question_text
            .retain(|(id, _)| *id != 30);
        assert_eq!(
            n(&mut view, &mut s),
            2,
            "the first question's row is not read"
        );
        let mut view = survey();
        view.gm.survey.as_mut().unwrap().questions = [0; SURVEY_QUESTIONS];
        assert_eq!(n(&mut view, &mut s), 2, "a row of empty slots still counts");
    }

    /// `0x5acd50`: the body runs to the first empty question slot, then the answers reset.
    #[test]
    fn a_submit_carries_the_answers_and_forgets_them() {
        let mut s = UiScript::new().unwrap();
        let mut view = survey();
        s.with_live(&mut view, |s| {
            s.run(
                "GMSurveyAnswerSubmit(1, 260, 'quick') GMSurveyAnswerSubmit(2, 3, '') \
                 GMSurveyCommentSubmit('thanks') GMSurveySubmit() GMSurveySubmit()",
            )
            .unwrap();
            let err = s.run("GMSurveyAnswerSubmit(11, 1, '')").unwrap_err();
            assert!(err.to_string().contains("Questions limited from 1 to 10"));
        });
        assert_eq!(
            view.gm.sent,
            vec![
                GmTicketIntent::SurveySubmit(SurveySubmission {
                    survey: 7,
                    answers: vec![(30, 4, "quick".into()), (31, 3, String::new())],
                    comment: "thanks".into(),
                }),
                GmTicketIntent::SurveySubmit(SurveySubmission {
                    survey: 7,
                    answers: vec![(30, 0, String::new()), (31, 0, String::new())],
                    comment: String::new(),
                }),
            ]
        );
    }

    /// `0x5ad020`: the lag type goes out less one, wrapping.
    #[test]
    fn report_lag_sends_the_type_less_one() {
        let mut s = UiScript::new().unwrap();
        let mut view = TestView::default();
        s.with_live(&mut view, |s| {
            s.run("GMReportLag(3) GMReportLag(0)").unwrap();
            assert!(s.run("GMReportLag('x')").is_err());
        });
        assert_eq!(
            view.gm.sent,
            vec![
                GmTicketIntent::ReportLag { kind: 2 },
                GmTicketIntent::ReportLag { kind: u32::MAX },
            ]
        );
    }
}
