//! The hardware-event flag (`[top+0x1250]`): which handlers raise it, and the five verbs that
//! refuse tainted code without it.

use crate::script::live::TestView;
use crate::script::{PlayerTitles, ScriptCall, UiScript};

/// Each gated verb, as a call and as the blocked feedback names it.
const VERBS: [(&str, &str); 5] = [
    ("SetCurrentTitle(46)", "SetCurrentTitle()"),
    ("UninviteUnit('Bob')", "UninviteUnit()"),
    ("CancelLogout()", "CancelLogout()"),
    ("ReloadUI()", "ReloadUI()"),
    ("ConsoleExec('reloadui')", "ConsoleExec()"),
];

/// A button and an edit box, and a listener logging the blocked events.
fn script() -> UiScript {
    let mut s = UiScript::new().unwrap();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        Blocked = {}
        local log = CreateFrame("Frame")
        log:RegisterEvent("ADDON_ACTION_BLOCKED")
        log:SetScript("OnEvent", function(self, event, addon, what)
            Blocked[#Blocked + 1] = addon .. "|" .. what
        end)
        local b = CreateFrame("Button", "Btn")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(100); b:SetHeight(100)
        local other = CreateFrame("Button", "Other")
        local e = CreateFrame("EditBox", "Box")
        e:SetPoint("BOTTOMLEFT", 200, 0); e:SetWidth(100); e:SetHeight(30)
        e:SetAutoFocus(false)
        "#,
    )
    .unwrap();
    s.resolve();
    s
}

/// Run `f` with a player held: the sends and the calls it made.
fn made(s: &mut UiScript, f: impl FnOnce(&mut UiScript)) -> usize {
    let mut view = TestView {
        player_titles: Some(PlayerTitles::default()),
        ..TestView::default()
    };
    s.with_live(&mut view, f);
    let calls = s.take_calls_where(|c| {
        matches!(
            c,
            ScriptCall::Session(_) | ScriptCall::Party(_) | ScriptCall::Console(_)
        )
        .then_some(())
    });
    calls.len() + view.title_sends.len()
}

fn blocked(s: &UiScript) -> Vec<String> {
    let log = s
        .eval::<String>("local t = table.concat(Blocked, ',') Blocked = {} return t")
        .unwrap();
    log.split(',')
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Set the script under an addon's taint.
fn addon(s: &UiScript, src: &str) {
    s.with_addon_owner("TaintTest", || s.run(src)).unwrap();
}

fn click(s: &mut UiScript) {
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    s.mouse_button(50.0, 50.0, "LeftButton", false);
}

fn enter(s: &mut UiScript) {
    s.run("Box:SetFocus()").unwrap();
    s.key_input("ENTER");
}

#[test]
fn secure_code_passes_and_tainted_code_outside_a_hardware_event_is_blocked() {
    for (call, name) in VERBS {
        let mut s = script();
        assert_eq!(made(&mut s, |s| s.run(call).unwrap()), 1, "{call}");
        assert_eq!(blocked(&s), Vec::<String>::new(), "{call}");
        assert_eq!(made(&mut s, |s| addon(s, call)), 0, "{call}");
        assert_eq!(blocked(&s), [format!("TaintTest|{name}")], "{call}");
    }
}

#[test]
fn tainted_code_passes_inside_a_click_a_binding_and_enter() {
    for (call, _) in VERBS {
        let mut s = script();
        addon(
            &s,
            &format!(
                "Btn:SetScript('OnClick', function() {call} end)
                 Box:SetScript('OnEnterPressed', function() {call} end)"
            ),
        );
        assert_eq!(made(&mut s, click), 1, "{call} in a click");
        assert_eq!(made(&mut s, enter), 1, "{call} on Enter");
        let binding = |s: &mut UiScript| {
            s.with_addon_owner("TaintTest", || {
                s.run_binding(&format!("assert(not issecure()) {call}"))
            })
            .unwrap()
        };
        assert_eq!(made(&mut s, binding), 1, "{call} in a binding");
        let click_binding = |s: &mut UiScript| {
            s.execute_binding("CLICK Btn:LeftButton", false).unwrap();
        };
        assert_eq!(made(&mut s, click_binding), 1, "{call} in a CLICK binding");
        assert_eq!(blocked(&s), Vec::<String>::new(), "{call}");
        // The flag is gone once the handler is.
        assert_eq!(made(&mut s, |s| addon(s, call)), 0, "{call} after");
    }
}

#[test]
fn a_down_click_and_a_double_click_are_hardware_events() {
    let mut s = script();
    addon(
        &s,
        "Btn:RegisterForClicks('LeftButtonDown')
         Btn:SetScript('OnClick', function() CancelLogout() end)",
    );
    let press = |s: &mut UiScript| {
        s.mouse_button(50.0, 50.0, "LeftButton", true);
    };
    assert_eq!(made(&mut s, press), 1);
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    addon(
        &s,
        "Btn:RegisterForClicks('LeftButtonUp') Btn:SetScript('OnClick', nil)
         Btn:SetScript('OnDoubleClick', function() CancelLogout() end)",
    );
    assert_eq!(made(&mut s, |s| (click(s), click(s)).0), 1);
    assert_eq!(blocked(&s), Vec::<String>::new());
}

#[test]
fn mouse_scripts_and_other_keys_are_not_hardware_events() {
    let mut s = script();
    addon(
        &s,
        "Btn:SetScript('OnMouseDown', function() CancelLogout() end)
         Btn:SetScript('OnMouseUp', function() CancelLogout() end)
         Box:SetScript('OnEscapePressed', function() CancelLogout() end)",
    );
    let escape = |s: &mut UiScript| {
        click(s);
        s.run("Box:SetFocus()").unwrap();
        s.key_input("ESCAPE");
    };
    assert_eq!(made(&mut s, escape), 0);
    assert_eq!(blocked(&s).len(), 3);
}

#[test]
fn the_flag_is_dropped_after_a_handler_that_raises() {
    let mut s = script();
    addon(
        &s,
        "Btn:SetScript('OnClick', function() error('boom') end)
         Box:SetScript('OnEnterPressed', function() error('boom') end)",
    );
    let after = |s: &mut UiScript| addon(s, "CancelLogout()");
    click(&mut s);
    assert_eq!(made(&mut s, after), 0, "after a click");
    enter(&mut s);
    assert_eq!(made(&mut s, after), 0, "after Enter");
    assert!(s.run_binding("error('boom')").is_err());
    assert_eq!(made(&mut s, after), 0, "after a binding");
}

/// `Click()` writes nothing (the writers are the input handlers), so a nested click keeps the outer
/// event; an inner writer's clear takes it from the outer one too, the flag being a boolean.
#[test]
fn nested_handlers_share_one_boolean() {
    let mut s = script();
    addon(
        &s,
        "Other:SetScript('OnClick', function() CancelLogout() end)
         Btn:SetScript('OnClick', function() Other:Click() CancelLogout() end)",
    );
    assert_eq!(made(&mut s, click), 2);
    // A script's `Click()` is no event of its own.
    assert_eq!(made(&mut s, |s| addon(s, "Other:Click()")), 0);
    let nested = |s: &mut UiScript| {
        let lua = s.lua().clone();
        crate::script::taint::with_hardware_event(&lua, || {
            crate::script::taint::with_hardware_event(&lua, || {});
            addon(s, "CancelLogout()");
        });
    };
    assert_eq!(made(&mut s, nested), 0);
}

/// A secure movement call takes the event (`0x519241`), so tainted code after it in the same
/// handler is blocked.
#[test]
fn a_secure_movement_call_takes_the_hardware_event() {
    let mut s = script();
    addon(&s, "function AddonCancel() CancelLogout() end");
    s.run("Btn:SetScript('OnClick', function() AddonCancel() end)")
        .unwrap();
    assert_eq!(made(&mut s, click), 1);
    s.run("Btn:SetScript('OnClick', function() MoveForwardStart() AddonCancel() end)")
        .unwrap();
    assert_eq!(made(&mut s, click), 0);
    assert_eq!(blocked(&s), ["TaintTest|CancelLogout()"]);
}
