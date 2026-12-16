//! The Help window's engine globals ([`crate::script::gm_ticket`]).

use super::common::script;
use crate::script::live::TestView;
use crate::script::{GmTicketIntent, UiScript};

/// `GMTicketCategory.dbc`'s own ids and order, as the view holds them.
fn with_categories(rows: Vec<(u32, String)>) -> TestView {
    let mut view = TestView::default();
    view.gm.categories = rows;
    view
}

/// Run `lua` with `view` lent and evaluate `ret` in the same loan.
fn eval_with<R: mlua::FromLuaMulti>(view: &mut TestView, ret: &str) -> R {
    let mut s = script();
    s.with_live(view, |s| s.eval(ret).unwrap())
}

/// The sends `lua` made, with `view` lent.
fn sent(view: &mut TestView, lua: &str) -> Vec<GmTicketIntent> {
    let mut s = script();
    s.with_live(view, |s| s.run(lua).unwrap());
    std::mem::take(&mut view.gm.sent)
}

/// The stock window walks it as `arg[i]`, `arg[i+1]` pairs up to `arg.n`, read at the call
/// (`0x516aa0`).
#[test]
fn the_categories_come_back_as_a_flat_id_name_vararg_list() {
    let mut view = with_categories(vec![
        (1, "Stuck".into()),
        (2, "Behavior/Harassment".into()),
        (3, "Guild".into()),
    ]);
    let n: i64 = eval_with(
        &mut view,
        "local f = function(...) return arg.n end return f(GetGMTicketCategories())",
    );
    assert_eq!(n, 6, "three categories = six varargs");
    let (id1, name1, id3, name3): (i64, String, i64, String) = eval_with(
        &mut view,
        "local f = function(...) return arg[1], arg[2], arg[5], arg[6] end \
         return f(GetGMTicketCategories())",
    );
    assert_eq!((id1, name1.as_str()), (1, "Stuck"));
    assert_eq!((id3, name3.as_str()), (3, "Guild"));
}

/// `HelpFrameGM_UpdateCategories` stores the id as `button.key` and as the wire `ticketType`.
#[test]
fn the_ids_are_the_dbc_ids_not_list_positions() {
    // Gappy and unsorted on purpose.
    let mut view = with_categories(vec![(10, "Character".into()), (4, "Item".into())]);
    let (a, b): (i64, i64) = eval_with(
        &mut view,
        "local f = function(...) return arg[1], arg[3] end return f(GetGMTicketCategories())",
    );
    assert_eq!((a, b), (10, 4), "ids and order pass through untouched");
}

/// The bare-XML harness and a run with no client data have no catalog.
#[test]
fn an_absent_catalog_returns_nothing_rather_than_erroring() {
    let s: UiScript = script();
    let n: i64 = s
        .eval("local f = function(...) return arg.n end return f(GetGMTicketCategories())")
        .unwrap();
    assert_eq!(n, 0);
}

/// Each call is its own send inside the call: `TicketStatus_OnUpdate` re-polls every 10 minutes,
/// and `Stuck()` casts through the spell cast entry, not a ticket send (`0x510410`).
#[test]
fn the_payload_free_verbs_send_in_their_calls() {
    let mut s = script();
    let mut view = TestView::default();
    s.with_live(&mut view, |s| {
        s.run("GetGMTicket() GetGMTicket() GetGMStatus() DeleteGMTicket() Stuck() Stuck() Stuck()")
            .unwrap()
    });
    assert_eq!(
        view.gm.sent,
        vec![
            GmTicketIntent::Ask,
            GmTicketIntent::Ask,
            GmTicketIntent::AskStatus,
            GmTicketIntent::Delete,
        ]
    );
    let stuck = s
        .take_script_calls()
        .into_iter()
        .filter(|c| matches!(c, crate::script::ScriptCall::Stuck))
        .count();
    assert_eq!(stuck, 3);
}

/// Call order is wire order: reversed, the get would answer with the ticket just deleted.
#[test]
fn the_sends_keep_call_order_across_different_verbs() {
    let mut view = TestView::default();
    assert_eq!(
        sent(&mut view, "DeleteGMTicket() GetGMTicket()"),
        vec![GmTicketIntent::Delete, GmTicketIntent::Ask],
    );
    assert_eq!(
        sent(&mut view, "GetGMTicket() DeleteGMTicket()"),
        vec![GmTicketIntent::Ask, GmTicketIntent::Delete]
    );
    assert!(matches!(
        sent(&mut view, "NewGMTicket(\"a\", true) GetGMTicket()").as_slice(),
        [GmTicketIntent::Create { .. }, GmTicketIntent::Ask]
    ));
}

/// Three writes, three sends in call order; the window picks create or edit by its own state.
#[test]
fn new_update_and_more_help_are_distinguishable_and_keep_their_order() {
    let mut view = TestView::default();
    assert_eq!(
        sent(
            &mut view,
            "NewGMTicket(\"My sword vanished.\", false) UpdateGMTicket(\"Still gone.\") \
             GMResponseNeedMoreHelp(\"Again.\") GMResponseResolve()",
        ),
        vec![
            GmTicketIntent::Create {
                text: "My sword vanished.".into(),
                need_response: false,
                more_help: false,
            },
            GmTicketIntent::Update {
                text: "Still gone.".into(),
            },
            GmTicketIntent::Create {
                text: "Again.".into(),
                need_response: true,
                more_help: true,
            },
            GmTicketIntent::Resolve,
        ]
    );
}

/// `0x5ad0a1`: the second argument must be a real boolean, else the usage error.
#[test]
fn new_gm_ticket_takes_a_text_and_a_boolean() {
    let mut view = TestView::default();
    let mut s = script();
    s.with_live(&mut view, |s| {
        for bad in [
            "NewGMTicket(4, \"x\")",
            "NewGMTicket(\"x\")",
            "NewGMTicket(\"x\", 1)",
            "NewGMTicket(nil, true)",
        ] {
            let e = s.run(bad).unwrap_err().to_string();
            assert!(
                e.contains("Usage: NewGMTicket(ticketDescription, needResponse)"),
                "{bad}: {e}"
            );
        }
    });
    assert!(view.gm.sent.is_empty());
    assert_eq!(
        sent(&mut view, "NewGMTicket(12, true)"),
        vec![GmTicketIntent::Create {
            text: "12".into(),
            need_response: true,
            more_help: false,
        }],
        "a number is a string to lua_isstring"
    );
}

/// The text check's refusal (`0x5ac170`) shows inside the call, before the call returns.
#[test]
fn a_refused_write_shows_its_line_inside_the_call() {
    let mut view = TestView::default();
    view.gm.refuse = Some("ERR_TICKET_NO_TEXT");
    let mut s = script();
    let seen: String = s.with_live(&mut view, |s| {
        s.run(
            "ERR_TICKET_NO_TEXT = 'No text' SEEN = {} local f = CreateFrame('Frame') \
             f:RegisterEvent('UI_ERROR_MESSAGE') \
             f:SetScript('OnEvent', function(_, e, m) SEEN[#SEEN + 1] = m end)",
        )
        .unwrap();
        s.eval("NewGMTicket('', true) SEEN[#SEEN + 1] = 'after' return table.concat(SEEN, ',')")
            .unwrap()
    });
    assert_eq!(seen, "No text,after");
}

/// Tainted code may not file a ticket (`0x5ad0a8`, `0x5191c0` kind `0x11`).
#[test]
fn tainted_code_files_no_ticket() {
    let mut view = TestView::default();
    let mut s = script();
    s.with_live(&mut view, |s| {
        s.with_addon_owner("TaintTest", || {
            s.run("NewGMTicket('x', true) UpdateGMTicket('y') GMResponseNeedMoreHelp('z')")
        })
        .unwrap();
    });
    assert!(view.gm.sent.is_empty());
    assert_eq!(
        sent(&mut view, "NewGMTicket('x', true)").len(),
        1,
        "secure code files"
    );
}
