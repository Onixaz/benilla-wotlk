//! Mouse input: hit order, hover, clicks, double clicks and the release capture.

use super::common::script;

#[test]
fn enable_mouse_gates_hit_testing() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        who = nil
        -- Two full-screen frames. `b` is created later (drawn on top) but mouse-disabled, so it is
        -- transparent to hits; the enabled frame behind it (`a`) must capture.
        local a = CreateFrame("Frame", "A")
        a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(800); a:SetHeight(600); a:EnableMouse(true)
        a:SetScript("OnEnter", function() local self = this who = self:GetName() end)
        local b = CreateFrame("Frame", "B")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(800); b:SetHeight(600); b:EnableMouse(false)
        b:SetScript("OnEnter", function() local self = this who = self:GetName() end)
        -- 1/nil, not a boolean: this is the exact comparison shape that inverts, so the
        -- test asserts it rather than leaning on truthiness.
        assert(a:IsMouseEnabled() == 1 and b:IsMouseEnabled() == nil)
    "#,
    )
    .unwrap();
    s.resolve();

    let hit = s.mouse_move(400.0, 300.0);
    assert!(
        hit.is_some(),
        "a mouse-enabled frame under the cursor captures"
    );
    assert_eq!(
        s.eval::<String>("return who").unwrap(),
        "A",
        "the top frame is mouse-disabled ⇒ the enabled frame behind it captures"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// At a strata and level tie the earlier-linked frame takes the hit, though the later one draws on
/// top: the reference's insert appends equal keys after (strict `ja`) and its hit sweep runs from
/// index 0.
#[test]
fn hit_order_is_strata_then_level_then_the_earlier_linked_frame() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        who = nil
        local a = CreateFrame("Frame", "A")
        a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(800); a:SetHeight(600); a:EnableMouse(true)
        a:SetScript("OnEnter", function() local self = this who = self:GetName() end)
        local b = CreateFrame("Frame", "B")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(800); b:SetHeight(600); b:EnableMouse(true)
        b:SetScript("OnEnter", function() local self = this who = self:GetName() end)
    "#,
    )
    .unwrap();
    s.resolve();

    // Same strata and level: A, linked first, captures though B draws on top.
    s.mouse_move(400.0, 300.0);
    assert_eq!(s.eval::<String>("return who").unwrap(), "A");

    // Move off everything to clear the mouseover (fires OnLeave, resets focus) before re-testing.
    s.mouse_move(-10.0, -10.0);

    // Strata outranks the tie; no rect changes, so no re-resolve.
    s.run("A:SetFrameStrata('DIALOG')").unwrap();
    s.mouse_move(400.0, 300.0);
    assert_eq!(s.eval::<String>("return who").unwrap(), "A");

    s.mouse_move(-10.0, -10.0);

    // Same strata, higher level: level outranks link order, so B captures.

    s.run("B:SetFrameStrata('DIALOG'); B:SetFrameLevel(10)")
        .unwrap();
    s.mouse_move(400.0, 300.0);
    assert_eq!(s.eval::<String>("return who").unwrap(), "B");
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn mouse_move_fires_enter_then_leave_across_a_boundary_with_correct_self() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        enters, leaves = 0, 0
        enter_self_ok, leave_self_ok = false, false
        local a = CreateFrame("Frame", "A")   -- left half only
        a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(400); a:SetHeight(600); a:EnableMouse(true)
        a:SetScript("OnEnter", function() local self = this enters = enters + 1; enter_self_ok = (self == a) end)
        a:SetScript("OnLeave", function() local self = this leaves = leaves + 1; leave_self_ok = (self == a) end)
    "#,
    )
    .unwrap();
    s.resolve();

    s.mouse_move(200.0, 300.0); // inside A ⇒ OnEnter
    s.mouse_move(600.0, 300.0); // outside A ⇒ OnLeave
    let (enters, leaves): (i64, i64) = s.eval("return enters, leaves").unwrap();
    assert_eq!((enters, leaves), (1, 1));
    assert!(
        s.eval::<bool>("return enter_self_ok").unwrap(),
        "OnEnter self is the frame"
    );
    assert!(
        s.eval::<bool>("return leave_self_ok").unwrap(),
        "OnLeave self is the frame"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn onclick_fires_on_press_release_same_frame_not_when_release_lands_elsewhere() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        clicks_a, clicks_b, click_btn = 0, 0, nil
        local a = CreateFrame("Button", "A")   -- left half
        a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(400); a:SetHeight(600); a:EnableMouse(true)
        a:SetScript("OnClick", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) local self, button, down = this, arg1, arg2 clicks_a = clicks_a + 1; click_btn = button end)
        local b = CreateFrame("Button", "B")   -- right half
        b:SetPoint("BOTTOMLEFT", 400, 0); b:SetWidth(400); b:SetHeight(600); b:EnableMouse(true)
        b:SetScript("OnClick", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) local self, button, down = this, arg1, arg2 clicks_b = clicks_b + 1 end)
    "#,
    )
    .unwrap();
    s.resolve();

    s.mouse_button(200.0, 300.0, "LeftButton", true);
    s.mouse_button(200.0, 300.0, "LeftButton", false);
    assert_eq!(s.eval::<i64>("return clicks_a").unwrap(), 1);
    assert_eq!(s.eval::<String>("return click_btn").unwrap(), "LeftButton");

    s.mouse_button(200.0, 300.0, "LeftButton", true);
    s.mouse_button(600.0, 300.0, "LeftButton", false);
    assert_eq!(
        s.eval::<i64>("return clicks_a").unwrap(),
        1,
        "release landed off A ⇒ no click on A"
    );
    assert_eq!(
        s.eval::<i64>("return clicks_b").unwrap(),
        0,
        "release on B was not preceded by a press on B"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn hidden_or_effective_hidden_frame_never_captures() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        entered = false
        -- own shown = false
        local own = CreateFrame("Frame", "OwnHidden")
        own:SetPoint("BOTTOMLEFT", 0, 0); own:SetWidth(800); own:SetHeight(600); own:EnableMouse(true)
        own:SetScript("OnEnter", function() entered = true end)
        own:Hide()
        -- effective-hidden: child is shown but its parent is hidden
        local parent = CreateFrame("Frame", "Par")
        parent:SetPoint("BOTTOMLEFT", 0, 0); parent:SetWidth(800); parent:SetHeight(600)
        local child = CreateFrame("Frame", "Ch", parent)
        child:SetPoint("BOTTOMLEFT", 0, 0); child:SetWidth(800); child:SetHeight(600); child:EnableMouse(true)
        child:SetScript("OnEnter", function() entered = true end)
        parent:Hide()
    "#,
    )
    .unwrap();
    s.resolve();

    assert!(
        s.hit_test(400.0, 300.0).is_none(),
        "no visible mouse-enabled frame ⇒ no capture"
    );
    assert!(s.mouse_move(400.0, 300.0).is_none());
    assert!(
        !s.eval::<bool>("return entered").unwrap(),
        "hidden / effective-hidden frames fire no OnEnter"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn mouse_wheel_passes_delta_to_the_captured_frame() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        wheel = nil
        local a = CreateFrame("Frame", "A")
        a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(800); a:SetHeight(600); a:EnableMouse(true)
        -- The wheel is its own index and its own flag: SetScript never auto-enables (that law is
        -- XML-load-time only), so a runtime-created frame needs this explicitly, exactly as it
        -- needs EnableMouse. Mouse-enablement alone puts nothing in the wheel index.
        a:EnableMouseWheel(true)
        a:SetScript("OnMouseWheel", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) local self, delta = this, arg1 wheel = delta end)
    "#,
    )
    .unwrap();
    s.resolve();

    s.mouse_wheel(400.0, 300.0, 1.0);
    assert!((s.eval::<f64>("return wheel").unwrap() - 1.0).abs() < 1e-6);
    s.mouse_wheel(400.0, 300.0, -1.0);
    assert!((s.eval::<f64>("return wheel").unwrap() + 1.0).abs() < 1e-6);
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn hit_rect_insets_shrink_the_mouse_rect_only() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    // A 100×100 frame at the origin; the top inset is the micro buttons' 18
    // (`MainMenuBarMicroButtons.xml:9`), with 5 off each other side.
    s.run(
        r#"
        entered = false
        local a = CreateFrame("Frame", "A")
        a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(100); a:SetHeight(100); a:EnableMouse(true)
        a:SetScript("OnEnter", function() entered = true end)
        a:SetHitRectInsets(5, 5, 18, 5)
        local l, r, t, b = a:GetHitRectInsets()
        assert(l == 5 and r == 5 and t == 18 and b == 5)
    "#,
    )
    .unwrap();
    s.resolve();

    assert_eq!(s.eval::<f64>("return A:GetHeight()").unwrap(), 100.0);
    assert_eq!(s.eval::<f64>("return A:GetTop()").unwrap(), 100.0);

    assert!(
        s.hit_test(50.0, 90.0).is_none(),
        "a point in the inset header is outside the hit rect"
    );
    assert!(s.mouse_move(50.0, 90.0).is_none());
    assert!(!s.eval::<bool>("return entered").unwrap());
    assert!(s.hit_test(2.0, 50.0).is_none(), "left inset");
    assert!(s.hit_test(98.0, 50.0).is_none(), "right inset");
    assert!(s.hit_test(50.0, 2.0).is_none(), "bottom inset");

    // Just below the header, inside the shrunken rect: captures.
    assert!(s.hit_test(50.0, 80.0).is_some());
    assert!(s.mouse_move(50.0, 80.0).is_some());
    assert!(s.eval::<bool>("return entered").unwrap());
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn hit_rect_insets_default_to_zero() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(r#"local a = CreateFrame("Frame", "Plain")"#).unwrap();
    let (l, r, t, b) = s
        .eval::<(f64, f64, f64, f64)>("return Plain:GetHitRectInsets()")
        .unwrap();
    assert_eq!((l, r, t, b), (0.0, 0.0, 0.0, 0.0), "no inset by default");
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The wheel walk asks each wheel frame under the pointer from the top down and stops at the first
/// whose `OnMouseWheel` runs (`0x494915`, `0x48fdb0`): never an ancestor that does not lie under
/// the pointer, and never a frame out of the wheel list.
#[test]
fn a_wheel_notch_passes_a_scriptless_frame_to_the_next_one_under_the_pointer() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        ran = ""
        function box(name, parent, strata, x)
            local f = CreateFrame("Frame", name, parent)
            f:SetPoint("BOTTOMLEFT", nil, "BOTTOMLEFT", x, 0) f:SetWidth(100) f:SetHeight(100)
            f:SetFrameStrata(strata)
            f:EnableMouseWheel(true)
            return f
        end
        function log(self) ran = ran .. self:GetName() end
        box("Below", nil, "LOW", 0):SetScript("OnMouseWheel", log)
        box("Owner", nil, "MEDIUM", 300):SetScript("OnMouseWheel", log)
        box("Child", Owner, "HIGH", 0)
        local off = box("Off", nil, "HIGH", 0)
        off:SetScript("OnMouseWheel", log) off:EnableMouseWheel(false)
    "#,
    )
    .unwrap();
    s.resolve();
    assert!(!s.mouse_wheel(50.0, 50.0, 1.0), "no world frame took it");
    assert_eq!(s.eval::<String>("return ran").unwrap(), "Below");
    s.run(r#"ran = "" Child:SetScript("OnMouseWheel", log)"#)
        .unwrap();
    s.mouse_wheel(50.0, 50.0, 1.0);
    assert_eq!(s.eval::<String>("return ran").unwrap(), "Child");
}

#[test]
fn the_mouse_wheel_flag_round_trips_and_the_scrolling_kinds_are_born_without_it() {
    let s = script();
    s.run(
        r#"
        Plain  = CreateFrame("Frame", "WheelPlain")
        Scroll = CreateFrame("ScrollFrame", "WheelScroll")
        Msg    = CreateFrame("ScrollingMessageFrame", "WheelMsg")
    "#,
    )
    .unwrap();

    // Only the world frame is born with the wheel (`0x4fada3`), and a Lua `SetScript` does not
    // give it.
    s.run(
        r#"
        Scroll:SetScript("OnMouseWheel", function() end)
        Msg:SetScript("OnMouseWheel", function() end)
    "#,
    )
    .unwrap();
    for name in ["Plain", "Scroll", "Msg"] {
        assert!(
            !s.eval::<bool>(&format!("return {name}:IsMouseWheelEnabled()"))
                .unwrap(),
            "{name}"
        );
    }
    for name in ["Scroll", "Msg"] {
        s.run(&format!("{name}:EnableMouseWheel(true)")).unwrap();
        assert!(
            s.eval::<bool>(&format!("return {name}:IsMouseWheelEnabled()"))
                .unwrap(),
            "{name}"
        );
    }

    s.run("Plain:EnableMouseWheel(true)").unwrap();
    assert!(s
        .eval::<bool>("return Plain:IsMouseWheelEnabled()")
        .unwrap());
    s.run("Plain:EnableMouseWheel(false)").unwrap();
    assert!(!s
        .eval::<bool>("return Plain:IsMouseWheelEnabled()")
        .unwrap());
    // Lua truthiness, like every other flag binding: `EnableMouseWheel(1)` is on.
    s.run("Plain:EnableMouseWheel(1)").unwrap();
    assert!(s
        .eval::<bool>("return Plain:IsMouseWheelEnabled()")
        .unwrap());
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The reference takes a closed-vocabulary value with stray whitespace: the zBar addon ships
/// `frameStrata="BACKGROUND "` (`zBar.xml:146`). Frame kind, strata and draw layer all trim.
#[test]
fn an_enum_attribute_tolerates_the_whitespace_a_real_addon_ships() {
    let s = script();
    s.run(
        r#"
        Padded = CreateFrame(" Frame ", "PaddedKind")
        Padded:SetFrameStrata("BACKGROUND ")
        Trailing = Padded:CreateTexture("PaddedTex", " OVERLAY")
    "#,
    )
    .unwrap();
    assert!(s.errors().is_empty(), "{:?}", s.errors());
    assert_eq!(
        s.eval::<String>("return Padded:GetFrameStrata()").unwrap(),
        "BACKGROUND",
        "the frame took the strata, and reports it in the canonical spelling"
    );
    // The padded kind resolved: an unknown kind would have raised from `CreateFrame`.
    assert!(s.eval::<bool>("return PaddedKind ~= nil").unwrap());
    assert!(s.eval::<bool>("return PaddedTex ~= nil").unwrap());
}

// ── OnDoubleClick ──
//
// The interval is a fixed 300 ms (`cmp ecx, 0x12c`) and the only fire site is the mouse-up
// dispatcher. The double replaces the second `OnClick`, a completed double zeroes the stamp so
// clicks pair up, the detector arms only when the frame has an `OnDoubleClick` script
// (`[+0x4d4] != 0`), and it keys on no button: `RegisterForClicks` is what confines it to the left
// button.

#[test]
fn a_second_fast_click_fires_on_double_click_instead_of_the_second_on_click() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        clicks, doubles, dblbtn = 0, 0, nil
        local b = CreateFrame("Button", "DblB")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(200); b:SetHeight(200); b:EnableMouse(true)
        b:SetScript("OnClick", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) local self, button = this, arg1 clicks = clicks + 1 end)
        b:SetScript("OnDoubleClick", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) local self, button = this, arg1 doubles = doubles + 1 dblbtn = button end)
    "#,
    )
    .unwrap();
    s.resolve();

    s.mouse_button(50.0, 50.0, "LeftButton", true);
    assert_eq!(
        s.eval::<i64>("return clicks").unwrap(),
        0,
        "the default RegisterForClicks is LeftButtonUp — a press fires no click at all"
    );
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    assert_eq!(s.eval::<i64>("return clicks").unwrap(), 1);
    assert_eq!(
        s.eval::<i64>("return doubles").unwrap(),
        0,
        "one click is not a double click"
    );

    // Click two, inside the 300 ms.
    s.tick(0.1);
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    assert_eq!(
        s.eval::<i64>("return doubles").unwrap(),
        1,
        "the second click inside the interval is a double click"
    );
    assert_eq!(
        s.eval::<String>("return dblbtn").unwrap(),
        "LeftButton",
        "OnDoubleClick(self, button) — the same single button-name arg OnClick gets"
    );
    assert_eq!(
        s.eval::<i64>("return clicks").unwrap(),
        1,
        "…and it REPLACED the second OnClick — the two legs are exclusive"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The detector tests `[+0x4d4] != 0`, so a widget with no `OnDoubleClick` script always takes
/// the single-click leg.
#[test]
fn a_frame_with_no_double_click_handler_keeps_every_rapid_on_click() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        clicks = 0
        local b = CreateFrame("Button", "NoDbl")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(200); b:SetHeight(200); b:EnableMouse(true)
        b:SetScript("OnClick", function() clicks = clicks + 1 end)
    "#,
    )
    .unwrap();
    s.resolve();
    for _ in 0..4 {
        s.mouse_button(50.0, 50.0, "LeftButton", true);
        s.mouse_button(50.0, 50.0, "LeftButton", false);
    }
    assert_eq!(
        s.eval::<i64>("return clicks").unwrap(),
        4,
        "no OnDoubleClick script ⇒ four rapid clicks are four clicks"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn the_double_click_boundary_is_time_and_frame_and_clicks_pair_up() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        clicks, doubles = 0, 0
        local function watch(f)
            f:SetScript("OnClick", function() clicks = clicks + 1 end)
            f:SetScript("OnDoubleClick", function() doubles = doubles + 1 end)
        end
        local a = CreateFrame("Button", "DblA")
        a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(100); a:SetHeight(100); a:EnableMouse(true); watch(a)
        local b = CreateFrame("Button", "DblBB")
        b:SetPoint("BOTTOMLEFT", 300, 0); b:SetWidth(100); b:SetHeight(100); b:EnableMouse(true); watch(b)
    "#,
    )
    .unwrap();
    s.resolve();
    let click = |s: &mut crate::script::UiScript, x: f32| {
        s.mouse_button(x, 50.0, "LeftButton", true);
        s.mouse_button(x, 50.0, "LeftButton", false);
    };

    // (1) Too slow: 0.35 s is past the 300 ms, so the second click starts afresh.
    click(&mut s, 50.0);
    s.tick(0.35);
    click(&mut s, 50.0);
    assert_eq!(s.eval::<i64>("return doubles").unwrap(), 0);
    assert_eq!(s.eval::<i64>("return clicks").unwrap(), 2);

    // (2) A different frame: the stamp lives on the widget, so B has its own.
    s.run("clicks, doubles = 0, 0").unwrap();
    s.tick(1.0);
    click(&mut s, 50.0);
    click(&mut s, 350.0);
    assert_eq!(s.eval::<i64>("return doubles").unwrap(), 0);
    assert_eq!(s.eval::<i64>("return clicks").unwrap(), 2);

    // (3) Pairing: four rapid clicks on one frame are click, double, click, double.
    s.run("clicks, doubles = 0, 0").unwrap();
    s.tick(1.0);
    for _ in 0..4 {
        click(&mut s, 50.0);
    }
    assert_eq!(
        (
            s.eval::<i64>("return clicks").unwrap(),
            s.eval::<i64>("return doubles").unwrap()
        ),
        (2, 2),
        "clicks pair up — the completed double zeroes the stamp, so there is no triple-click"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// `[CButton+0x334]` is a bare timestamp, so a button registered for two `…Up` types completes a
/// double click across them, and `arg1` is the second click's button.
#[test]
fn a_multi_registered_button_pairs_a_left_click_with_a_right_one() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        doubles, dblbtn = 0, nil
        local b = CreateFrame("Button", "MixDbl")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(200); b:SetHeight(200); b:EnableMouse(true)
        b:RegisterForClicks("LeftButtonUp", "RightButtonUp")
        b:SetScript("OnDoubleClick", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) local self, button = this, arg1 doubles = doubles + 1 dblbtn = button end)
    "#,
    )
    .unwrap();
    s.resolve();
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    s.tick(0.1);
    s.mouse_button(50.0, 50.0, "RightButton", true);
    s.mouse_button(50.0, 50.0, "RightButton", false);
    assert_eq!(s.eval::<i64>("return doubles").unwrap(), 1);
    assert_eq!(
        s.eval::<String>("return dblbtn").unwrap(),
        "RightButton",
        "arg1 is the button of the completing click, not of the one that armed it"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// Nothing clears a half-finished double click, not hide, disable or the cursor leaving the
/// window: none of `[+0x334]`'s three writers is one of those, so
/// [`crate::script::UiScript::pointer_left_window`] must not reset it.
#[test]
fn a_half_finished_double_click_survives_the_cursor_leaving_the_window() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        doubles = 0
        local b = CreateFrame("Button", "LeaveDbl")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(200); b:SetHeight(200); b:EnableMouse(true)
        b:SetScript("OnDoubleClick", function() doubles = doubles + 1 end)
    "#,
    )
    .unwrap();
    s.resolve();
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    s.pointer_left_window();
    s.tick(0.1);
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    assert_eq!(
        s.eval::<i64>("return doubles").unwrap(),
        1,
        "the pointer left and came back inside 300 ms — the reference still pairs them"
    );
}

/// A script name a type carries must have something that fires it, so this asserts the fire.
#[test]
fn set_script_on_double_click_is_accepted_because_something_fires_it() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        ran = false
        Btn = CreateFrame("Button", "DblAccepted")
        Btn:SetPoint("BOTTOMLEFT", 0, 0); Btn:SetWidth(100); Btn:SetHeight(100); Btn:EnableMouse(true)
        Btn:SetScript("OnDoubleClick", function() ran = true end)
    "#,
    )
    .unwrap();
    assert!(
        s.eval::<bool>(r#"return Btn:GetScript("OnDoubleClick") ~= nil"#)
            .unwrap(),
        "SetScript stored it"
    );
    s.resolve();
    for _ in 0..2 {
        s.mouse_button(50.0, 50.0, "LeftButton", true);
        s.mouse_button(50.0, 50.0, "LeftButton", false);
    }
    assert!(s.eval::<bool>("return ran").unwrap(), "…and it FIRED");
}

/// `IsEventRegistered` (`0x49f160`) follows `RegisterEvent` and `UnregisterEvent`.
#[test]
fn is_event_registered_follows_the_frame() {
    let s = script();
    s.run(r#"F = CreateFrame("Frame"); F:RegisterEvent("PLAYER_LOGIN")"#)
        .unwrap();
    assert!(s
        .eval::<bool>(r#"return F:IsEventRegistered("PLAYER_LOGIN") == 1"#)
        .unwrap());
    s.run(r#"F:UnregisterEvent("PLAYER_LOGIN")"#).unwrap();
    assert!(s
        .eval::<bool>(r#"return F:IsEventRegistered("PLAYER_LOGIN") == nil"#)
        .unwrap());
    assert!(s.run("F:IsEventRegistered(nil)").is_err());
}

/// A move across a hyperlink span fires its enter and leave, `self, link, text`.
#[test]
fn a_pointer_crossing_a_link_span_fires_enter_then_leave() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        seen = {}
        F = CreateFrame("ScrollingMessageFrame", "Spanned", UIParent)
        F:SetPoint("BOTTOMLEFT", 0, 0); F:SetWidth(100); F:SetHeight(100); F:EnableMouse(true)
        F:SetScript("OnHyperlinkEnter", function(self, link, text) seen[#seen + 1] = "in " .. link end)
        F:SetScript("OnHyperlinkLeave", function(self, link, text) seen[#seen + 1] = "out " .. text end)
    "#,
    )
    .unwrap();
    s.resolve();
    let h = s.model_ref().arena.lookup("Spanned").unwrap();
    let rect = crate::layout::Rect::new(10.0, 10.0, 20.0, 20.0);
    s.set_link_spans(vec![(h, rect, "item:1".into(), "[One]".into())]);
    s.mouse_move(50.0, 50.0);
    s.mouse_move(15.0, 15.0);
    s.mouse_move(16.0, 16.0);
    s.mouse_move(50.0, 50.0);
    assert_eq!(
        s.eval::<String>("return table.concat(seen, ',')").unwrap(),
        "in item:1,out [One]"
    );
}

/// While one of an HTML frame's hyperlink scripts runs, its `SetText` does nothing and the page
/// stands (`0x96d905`); after it, `SetText` replaces the page.
#[test]
fn an_html_frames_link_script_cannot_replace_its_page() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        ran = {}
        F = CreateFrame("SimpleHTML", "Page", UIParent)
        F:SetPoint("BOTTOMLEFT", 0, 0); F:SetWidth(100); F:SetHeight(100); F:EnableMouse(true)
        F:SetText("first")
        for _, n in ipairs({ "Enter", "Click", "Leave" }) do
            F:SetScript("OnHyperlink" .. n, function(self) ran[#ran + 1] = n; self:SetText(n) end)
        end
    "#,
    )
    .unwrap();
    s.resolve();
    let h = s.model_ref().arena.lookup("Page").unwrap();
    let rect = crate::layout::Rect::new(10.0, 10.0, 20.0, 20.0);
    s.set_link_spans(vec![(h, rect, "item:1".into(), "[One]".into())]);
    s.mouse_move(15.0, 15.0);
    s.mouse_button(15.0, 15.0, "LeftButton", true);
    s.mouse_button(15.0, 15.0, "LeftButton", false);
    s.mouse_move(50.0, 50.0);
    let page = "return (F:GetRegions()):GetText()";
    assert_eq!(
        s.eval::<String>("return table.concat(ran, ',')").unwrap(),
        "Enter,Click,Leave"
    );
    assert_eq!(s.eval::<String>(page).unwrap(), "first");
    s.run(r#"F:SetText("second")"#).unwrap();
    assert_eq!(s.eval::<String>(page).unwrap(), "second");
}

/// Script names nothing fires still raise, each on the type that carries it; a name leaves this
/// list only when something fires it.
#[test]
fn the_unfired_script_kinds_still_raise_rather_than_silently_accepting() {
    let s = script();
    // Real slots that benilla does not fire, on their own types.
    for (ty, name) in [
        ("ScrollingMessageFrame", "OnMessageScrollChanged"),
        ("GameTooltip", "OnTooltipSetFrameStack"),
        ("EditBox", "OnCharComposition"),
    ] {
        s.run(&format!(r#"Raiser = CreateFrame("{ty}", "Raiser{ty}")"#))
            .unwrap();
        let err = s
            .run(&format!(r#"Raiser:SetScript("{name}", function() end)"#))
            .unwrap_err();
        assert!(
            err.to_string()
                .contains(&format!("Raiser{ty} doesn't have a \"{name}\" script")),
            "{ty} {name} must raise by name, got {err}"
        );
        assert!(
            s.eval::<bool>(&format!(r#"return Raiser:HasScript("{name}") == nil"#))
                .unwrap(),
            "{ty} {name} reads as absent"
        );
    }
}

/// Hiding the hovered frame fires its `OnLeave` inside the hide, before its `OnHide`, and an
/// ancestor's `Hide()` reaches it by the cascade.
#[test]
fn hiding_the_hovered_frame_fires_its_onleave_before_onhide() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        log = {}
        local win = CreateFrame("Frame", "Win")
        win:SetPoint("BOTTOMLEFT", 0, 0); win:SetWidth(800); win:SetHeight(600)
        local slot = CreateFrame("Button", "Slot", win)
        slot:SetPoint("BOTTOMLEFT", 100, 100); slot:SetWidth(100); slot:SetHeight(100); slot:EnableMouse(true)
        slot:SetScript("OnLeave", function() table.insert(log, "leave") end)
        slot:SetScript("OnHide", function() table.insert(log, "hide") end)
    "#,
    )
    .unwrap();
    s.resolve();
    s.mouse_move(150.0, 150.0); // hover the slot
    s.run("Win:Hide()").unwrap(); // the ancestor hides; the cascade reaches the slot
    assert_eq!(
        s.eval::<String>("return table.concat(log, ',')").unwrap(),
        "leave,hide",
        "OnLeave fires synchronously inside the hide, before the frame's own OnHide"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The reference dispatches the leave virtually (`[edx+0x50]`), so a disabled Button's own guard
/// swallows it; `OnHide` is not the hover notify and fires either way.
#[test]
fn hiding_a_hovered_disabled_button_fires_onhide_but_no_onleave() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        log = {}
        local slot = CreateFrame("Button", "Slot")
        slot:SetPoint("BOTTOMLEFT", 100, 100); slot:SetWidth(100); slot:SetHeight(100); slot:EnableMouse(true)
        slot:SetScript("OnLeave", function() table.insert(log, "leave") end)
        slot:SetScript("OnHide", function() table.insert(log, "hide") end)
        slot:Disable()
    "#,
    )
    .unwrap();
    s.resolve();
    s.mouse_move(150.0, 150.0);
    s.run("Slot:Hide()").unwrap();
    assert_eq!(
        s.eval::<String>("return table.concat(log, ',')").unwrap(),
        "hide",
        "the removal tail reaches the button's own leave notify, which is DISABLED-gated"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The reference's removal tail acts only when the removed frame is the cached hover.
#[test]
fn hiding_an_unhovered_frame_fires_no_onleave() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        leaves = 0
        local a = CreateFrame("Button", "Away")
        a:SetPoint("BOTTOMLEFT", 500, 500); a:SetWidth(50); a:SetHeight(50); a:EnableMouse(true)
        a:SetScript("OnLeave", function() leaves = leaves + 1 end)
    "#,
    )
    .unwrap();
    s.resolve();
    s.mouse_move(10.0, 10.0); // nowhere near it
    s.run("Away:Hide()").unwrap();
    assert_eq!(s.eval::<f64>("return leaves").unwrap(), 0.0);
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// After the hovered frame hides, the next tick re-hovers what is topmost at the unmoved cursor
/// (`[root+0x1100]`, the pump tail on the saved event); a frame shown under the cursor is hovered
/// the same way.
#[test]
fn the_repick_re_hovers_without_a_mouse_move() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        entered = {}
        local under = CreateFrame("Button", "Under")
        under:SetPoint("BOTTOMLEFT", 100, 100); under:SetWidth(100); under:SetHeight(100); under:EnableMouse(true)
        under:SetScript("OnEnter", function() table.insert(entered, "under") end)
        local over = CreateFrame("Button", "Over")
        over:SetPoint("BOTTOMLEFT", 100, 100); over:SetWidth(100); over:SetHeight(100); over:EnableMouse(true)
        over:SetScript("OnEnter", function() table.insert(entered, "over") end)
        -- Say "on top" with the LEVEL, not with declaration order: at equal levels the sweep takes
        -- the earlier-linked frame (`Under`), which is the tie law, not what this test is about.
        over:SetFrameLevel(10)
    "#,
    )
    .unwrap();
    s.resolve();
    s.mouse_move(150.0, 150.0); // hovers Over (topmost)
    s.run("Over:Hide()").unwrap();
    s.tick(0.016); // the pump's re-pick; the cursor has not moved
    assert_eq!(
        s.eval::<String>("return table.concat(entered, ',')")
            .unwrap(),
        "over,under",
        "the frame beneath is entered on the next tick with no mouse move"
    );
    s.run("Over:Show()").unwrap();
    s.tick(0.016);
    assert_eq!(
        s.eval::<String>("return table.concat(entered, ',')")
            .unwrap(),
        "over,under,over",
        "a frame shown under the cursor is entered on the next tick"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// Under a still cursor (`0x4945fb`–`0x494619` -> `0x494663`), `mouse_move` at the saved position
/// walks nothing and leaves `visual_epoch` unchanged.
#[test]
fn still_cursor_takes_no_walk_and_leaves_epoch_quiet() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        entered = 0
        local b = CreateFrame("Button", "StillBtn")
        b:SetPoint("BOTTOMLEFT", 100, 100); b:SetWidth(100); b:SetHeight(100); b:EnableMouse(true)
        b:SetScript("OnEnter", function() entered = entered + 1 end)
    "#,
    )
    .unwrap();
    s.resolve();
    let id = s.mouse_move(150.0, 150.0);
    assert!(id.is_some());
    assert_eq!(s.eval::<i64>("return entered").unwrap(), 1);
    let epoch_before = s.visual_epoch();
    assert_eq!(s.mouse_move(150.0, 150.0), id);
    assert_eq!(
        s.visual_epoch(),
        epoch_before,
        "still cursor must not bump visual_epoch"
    );
    // Moving within the same frame without changing hover also keeps visual_epoch quiet.
    assert_eq!(s.mouse_move(160.0, 160.0), id);
    assert_eq!(
        s.visual_epoch(),
        epoch_before,
        "hover-preserving move must not bump visual_epoch"
    );
    assert_eq!(s.eval::<i64>("return entered").unwrap(), 1);
}

/// While a frame moves (`0x494633` -> `0x49465e` -> `0x494663`), `mouse_move` advances the move
/// and runs no hover hit test (`OnEnter`/`OnLeave` stay silent).
#[test]
fn moving_frame_runs_no_hover_walk() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        log = {}
        local mover = CreateFrame("Frame", "Mover")
        mover:SetPoint("BOTTOMLEFT", 50, 50); mover:SetWidth(80); mover:SetHeight(80)
        mover:SetMovable(true); mover:EnableMouse(true)
        mover:SetScript("OnLeave", function() table.insert(log, "leave:mover") end)
        local target = CreateFrame("Button", "Target")
        target:SetPoint("BOTTOMLEFT", 300, 300); target:SetWidth(100); target:SetHeight(100)
        target:EnableMouse(true)
        target:SetScript("OnEnter", function() table.insert(log, "enter:target") end)
    "#,
    )
    .unwrap();
    s.resolve();
    s.mouse_move(80.0, 80.0);
    s.run("Mover:StartMoving()").unwrap();
    s.mouse_move(350.0, 350.0);
    assert_eq!(
        s.eval::<String>("return table.concat(log, ',')").unwrap(),
        "",
        "no OnLeave/OnEnter while a frame is moving"
    );
}

/// `request_hover_repick` (`0x512dd8`) arms the tick's repick walk at the saved position without
/// bumping `visual_epoch` on its own.
#[test]
fn request_hover_repick_arms_tick_walk_quietly() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.resolve();
    s.mouse_move(150.0, 150.0);
    let epoch = s.visual_epoch();
    s.request_hover_repick();
    assert_eq!(s.visual_epoch(), epoch);
    assert!(s.model_ref().hover_repick);
    s.tick(0.016);
    assert!(!s.model_ref().hover_repick);
}

// ── The mouse-up dispatch ──

/// Two side-by-side frames, each recording every `OnMouseDown`/`OnMouseUp` it gets.
fn two_frames() -> crate::script::UiScript {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        log = {}
        local function mk(name, x)
            local f = CreateFrame("Frame", name)
            f:SetPoint("BOTTOMLEFT", x, 200); f:SetWidth(200); f:SetHeight(200); f:EnableMouse(true)
            f:SetScript("OnMouseDown", function() local self = this table.insert(log, self:GetName()..":down") end)
            f:SetScript("OnMouseUp", function() local self = this table.insert(log, self:GetName()..":up") end)
            return f
        end
        mk("A", 100)
        mk("B", 400)
    "#,
    )
    .unwrap();
    s.resolve();
    s
}

fn log_of(s: &mut crate::script::UiScript) -> String {
    s.eval::<String>("return table.concat(log, ' ')").unwrap()
}

/// The reference reads the capture `[mgr+0x80]` at entry and never the hover `[mgr+0x78]`, so the
/// release reaches the pressed frame wherever the cursor is; a chat resize grip's `FCF_StopResize`
/// relies on it (`FloatingChatFrame.xml:292`).
#[test]
fn the_release_goes_to_the_frame_that_took_the_press() {
    let mut s = two_frames();
    s.mouse_button(200.0, 300.0, "LeftButton", true); // press on A
    s.mouse_move(500.0, 300.0); // ... cursor wanders onto B
    s.mouse_button(500.0, 300.0, "LeftButton", false); // ... and releases there
    assert_eq!(
        log_of(&mut s),
        "A:down A:up",
        "the capture takes the release; B gets nothing on that edge"
    );
}

/// The down handler falls back to the hover (`root+0x80` else `root+0x7c`), the up handler does
/// not: with no capture, and dispatches nothing.
#[test]
fn a_press_that_captured_nothing_delivers_no_release() {
    let mut s = two_frames();
    s.mouse_button(50.0, 50.0, "LeftButton", true); // press over open space
    s.mouse_move(500.0, 300.0); // ... cursor onto B
    s.mouse_button(500.0, 300.0, "LeftButton", false);
    assert_eq!(
        log_of(&mut s),
        "",
        "no capture, no dispatch — the UP handler has no hover arm"
    );
}

#[test]
fn a_press_and_release_on_one_frame_is_unchanged() {
    let mut s = two_frames();
    s.mouse_button(200.0, 300.0, "LeftButton", true);
    s.mouse_button(200.0, 300.0, "LeftButton", false);
    assert_eq!(log_of(&mut s), "A:down A:up");
}

/// One capture for every button: a chorded press and its release go to the frame already held,
/// and the capture ends with the last button up (`0x495470`, `0x4947a0`).
#[test]
fn a_chorded_press_and_release_go_to_the_held_capture() {
    let mut s = two_frames();
    s.mouse_button(200.0, 300.0, "LeftButton", true);
    s.mouse_move(500.0, 300.0);
    s.mouse_button(500.0, 300.0, "RightButton", true);
    s.mouse_button(500.0, 300.0, "RightButton", false);
    s.mouse_button(500.0, 300.0, "LeftButton", false);
    assert_eq!(log_of(&mut s), "A:down A:down A:up A:up");
    s.run("log = {}").unwrap();
    s.mouse_button(500.0, 300.0, "RightButton", true);
    s.mouse_button(500.0, 300.0, "RightButton", false);
    assert_eq!(log_of(&mut s), "B:down B:up", "the capture ended");
}

fn one_button() -> crate::script::UiScript {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        log = {}
        B1 = CreateFrame("Button", "B1")
        B1:SetPoint("BOTTOMLEFT", 100, 200); B1:SetWidth(200); B1:SetHeight(200); B1:EnableMouse(true)
        for _, name in ipairs({ "OnMouseDown", "OnMouseUp", "OnClick", "OnLeave", "OnEnter" }) do
            B1:SetScript(name, function() table.insert(log, name) end)
        end
    "#,
    )
    .unwrap();
    s.resolve();
    s.mouse_move(200.0, 300.0);
    s.run("log = {}").unwrap();
    s
}

fn joined(s: &crate::script::UiScript) -> String {
    s.eval::<String>("return table.concat(log, ' ')").unwrap()
}

#[test]
fn a_release_outside_the_button_does_not_click_but_inside_it_does() {
    let mut s = one_button();
    s.mouse_button(200.0, 300.0, "LeftButton", true);
    s.mouse_move(600.0, 300.0);
    s.mouse_button(600.0, 300.0, "LeftButton", false);
    assert_eq!(joined(&s), "OnMouseDown OnLeave OnMouseUp");
    s.mouse_move(200.0, 300.0);
    s.run("log = {}").unwrap();
    s.mouse_button(200.0, 300.0, "LeftButton", true);
    s.mouse_button(200.0, 300.0, "LeftButton", false);
    assert_eq!(joined(&s), "OnMouseDown OnMouseUp OnClick");
}

#[test]
fn a_release_on_a_button_no_longer_pushed_does_not_click() {
    let mut s = one_button();
    s.mouse_button(200.0, 300.0, "LeftButton", true);
    s.run("B1:SetButtonState('NORMAL') log = {}").unwrap();
    s.mouse_button(200.0, 300.0, "LeftButton", false);
    assert_eq!(joined(&s), "OnMouseUp");
}

/// Hiding the held frame drops the capture and the press: the release clicks nothing, fires
/// nothing on it, and the next press hits normally.
#[test]
fn hiding_a_pressed_button_drops_its_capture_and_press() {
    let mut s = one_button();
    s.mouse_button(200.0, 300.0, "LeftButton", true);
    s.run("B1:Hide() log = {}").unwrap();
    let consumed = s.mouse_button(200.0, 300.0, "LeftButton", false);
    assert_eq!(joined(&s), "");
    assert!(
        !consumed,
        "no capture, so the release is nothing the UI took"
    );
    assert_eq!(
        s.eval::<String>("return B1:GetButtonState()").unwrap(),
        "NORMAL"
    );
}

/// `EnableMouse(false)` under a held button: as a hide for hover, capture and press, but the art
/// stays pushed, as no hide notify runs.
#[test]
fn disabling_the_mouse_on_a_pressed_hovered_button_drops_it_like_a_hide() {
    let mut s = one_button();
    s.mouse_button(200.0, 300.0, "LeftButton", true);
    s.run("B1:EnableMouse(false)").unwrap();
    assert_eq!(joined(&s), "OnMouseDown OnLeave");
    s.run("log = {}").unwrap();
    s.mouse_button(200.0, 300.0, "LeftButton", false);
    assert_eq!(joined(&s), "");
    assert_eq!(
        s.eval::<String>("return B1:GetButtonState()").unwrap(),
        "PUSHED"
    );
}

/// The leave from a hide or a disable reports no motion (`0x4959b2`).
#[test]
fn a_leave_without_cursor_motion_passes_false() {
    let s = one_button();
    s.run(
        r#"B1:SetScript("OnLeave", function(self, motion) seen = tostring(motion) end)
           B1:EnableMouse(false)"#,
    )
    .unwrap();
    assert_eq!(s.eval::<String>("return seen").unwrap(), "false");
}

/// Only a frame joining the mouse index arms the re-pick: a plain frame shown under a still
/// cursor stirs no enter or leave.
#[test]
fn showing_a_frame_with_no_mouse_does_not_repick_the_hover() {
    let mut s = one_button();
    s.run(r#"Plain = CreateFrame("Frame", nil, UIParent) Plain:Hide()"#)
        .unwrap();
    s.tick(0.0);
    s.run("Plain:Show() log = {}").unwrap();
    s.tick(0.0);
    assert_eq!(joined(&s), "");
    let due = s.model_ref().hover_repick;
    assert!(!due);
}

/// A disabled Button fires neither `OnEnter` nor `OnLeave`: the button's enter and leave notifies
/// test `[esi+0x328]` and skip the base notify. It still takes the hover: the walk sets
/// `[root+0x78]` before the notify (`0x4946f1`).
#[test]
fn a_disabled_button_takes_the_hover_but_fires_no_enter_or_leave() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        log = {}
        local function mk(name, x)
            local b = CreateFrame("Button", name)
            b:SetPoint("BOTTOMLEFT", x, 0); b:SetWidth(100); b:SetHeight(100); b:EnableMouse(true)
            b:SetScript("OnEnter", function() local self = this table.insert(log, self:GetName()..":enter") end)
            b:SetScript("OnLeave", function() local self = this table.insert(log, self:GetName()..":leave") end)
            return b
        end
        Off = mk("Off", 0)
        On  = mk("On", 200)
        Off:Disable()
        -- The guard the addons actually wrote, and why it cannot be theirs: a NUMBER, never nil.
        assert(Off:IsEnabled() == 0 and On:IsEnabled() == 1)
    "#,
    )
    .unwrap();
    s.resolve();

    let hit = s.mouse_move(50.0, 50.0);
    assert!(hit.is_some(), "a disabled button still captures the point");
    assert_eq!(
        s.eval::<String>("return GetMouseFocus():GetName()")
            .unwrap(),
        "Off",
        "the hover target moves before the notify — a disabled button IS the mouse focus"
    );
    assert_eq!(
        s.eval::<String>("return table.concat(log, ',')").unwrap(),
        "",
        "entering a disabled button fires nothing"
    );

    s.mouse_move(250.0, 50.0);
    assert_eq!(
        s.eval::<String>("return table.concat(log, ',')").unwrap(),
        "On:enter",
        "no leave from the disabled button; the enabled one notifies normally"
    );

    // Disabled while hovered: the leave is gated on the state at leave time.
    s.run("On:Disable()").unwrap();
    s.mouse_move(400.0, 50.0);
    assert_eq!(
        s.eval::<String>("return table.concat(log, ',')").unwrap(),
        "On:enter",
        "a button disabled under the cursor swallows its own leave"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// `IsMouseButtonDown` (`0x5148b0`) reads the held buttons by name, by index or any; 1 or nil.
#[test]
fn is_mouse_button_down_reads_the_held_buttons_by_name_index_or_any() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    let ask = |s: &mut crate::script::UiScript, arg: &str| {
        s.eval::<Option<i64>>(&format!("return IsMouseButtonDown({arg})"))
            .unwrap()
    };
    assert_eq!(ask(&mut s, ""), None, "nothing held");
    // A press over no frame still counts.
    s.mouse_button(10.0, 10.0, "RightButton", true);
    assert_eq!(ask(&mut s, ""), Some(1));
    assert_eq!(ask(&mut s, "'RightButton'"), Some(1));
    assert_eq!(
        ask(&mut s, "'rightbutton'"),
        Some(1),
        "names are case-insensitive"
    );
    assert_eq!(ask(&mut s, "2"), Some(1), "index 2 is the right button");
    assert_eq!(ask(&mut s, "'2'"), Some(1), "a numeric string is an index");
    assert_eq!(ask(&mut s, "'LeftButton'"), None);
    assert_eq!(ask(&mut s, "3"), None, "index 3 is the middle button");
    assert_eq!(ask(&mut s, "'Bogus'"), None);
    s.mouse_button(10.0, 10.0, "LeftButton", true);
    assert_eq!(ask(&mut s, "1"), Some(1));
    s.mouse_button(10.0, 10.0, "RightButton", false);
    assert_eq!(ask(&mut s, "'RightButton'"), None, "released");
    assert_eq!(ask(&mut s, "'LeftButton'"), Some(1), "the other stays held");
    s.mouse_button(10.0, 10.0, "Button4", true);
    assert_eq!(ask(&mut s, "4"), Some(1));
    // A pointer that left the window feeds no release: nothing reads as held after.
    s.pointer_left_window();
    assert_eq!(ask(&mut s, ""), None);
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The names among `Tex` and `Txt`, the HIGHLIGHT-layer regions [`highlight_probe`] makes, that
/// draw, one entry per quad.
fn lit(s: &mut crate::script::UiScript) -> Vec<&'static str> {
    use crate::script::QuadContent;
    s.resolve();
    let mut out: Vec<_> = s
        .extract()
        .iter()
        .filter_map(|q| match &q.content {
            QuadContent::Texture { path: Some(p), .. } if p == "Hi.blp" => Some("Tex"),
            QuadContent::Text { text: Some(t), .. } if t == "hi" => Some("Txt"),
            _ => None,
        })
        .collect();
    out.sort_unstable();
    out
}

/// A mouse-enabled `kind` named `F` over (0, 0)-(100, 100) with a HIGHLIGHT texture and string.
fn highlight_probe(kind: &str) -> crate::script::UiScript {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(&format!(
        r#"
        F = CreateFrame("{kind}", "F")
        F:SetPoint("BOTTOMLEFT", 0, 0); F:SetWidth(100); F:SetHeight(100); F:EnableMouse(true)
        local tex = F:CreateTexture(nil, "HIGHLIGHT")
        tex:SetTexture("Hi.blp"); tex:SetAllPoints(F)
        local txt = F:CreateFontString(nil, "HIGHLIGHT")
        txt:SetFont("Fonts\\FRIZQT__.TTF", 12); txt:SetText("hi"); txt:SetPoint("CENTER")
    "#
    ))
    .unwrap();
    s.resolve();
    s
}

const LIT: [&str; 2] = ["Tex", "Txt"];

/// Every frame type is born with its HIGHLIGHT layer off (`0x49263e`); the mouse focus entering
/// turns it on (`0x490938`) and leaving turns it off (`0x4909d5`), a hide, an `EnableMouse(false)`
/// and the move into relative mode being leaves too (`0x4959e0`, `0x493fd7`).
#[test]
fn the_highlight_layer_draws_only_under_the_mouse_on_every_frame_type() {
    for kind in [
        "Frame",
        "StatusBar",
        "Slider",
        "EditBox",
        "ScrollFrame",
        "Button",
        "CheckButton",
    ] {
        let mut s = highlight_probe(kind);
        assert!(lit(&mut s).is_empty(), "{kind}: at rest");
        s.mouse_move(50.0, 50.0);
        assert_eq!(lit(&mut s), LIT, "{kind}: hovered");
        s.mouse_move(400.0, 300.0);
        assert!(lit(&mut s).is_empty(), "{kind}: left");

        s.mouse_move(50.0, 50.0);
        s.run("F:Hide() F:Show()").unwrap();
        assert!(lit(&mut s).is_empty(), "{kind}: hidden while hovered");
        s.tick(0.016); // the pump's re-pick; the cursor has not moved
        assert_eq!(lit(&mut s), LIT, "{kind}: hovered again");
        s.run("F:EnableMouse(false)").unwrap();
        assert!(lit(&mut s).is_empty(), "{kind}: out of the mouse's reach");
        s.run("F:EnableMouse(true)").unwrap();
        s.tick(0.016); // the pump's re-pick; the cursor has not moved
        assert_eq!(lit(&mut s), LIT, "{kind}: back in reach");
        s.mouse_focus_to_world();
        assert!(lit(&mut s).is_empty(), "{kind}: relative mode");
        assert!(s.errors().is_empty(), "{kind}: {:?}", s.errors());
    }
}

/// `EnableDrawLayer` and `DisableDrawLayer` write the hover's own flag (`0x490607`, `0x490627`), so
/// the last writer wins, and the hover writes ahead of `OnEnter` (`0x490938` before `0x49096f`) and
/// `OnLeave` (`0x4909d5` before `0x490a17`).
#[test]
fn the_highlight_layer_is_one_flag_for_the_hover_and_the_draw_layer_verbs() {
    let mut s = highlight_probe("Frame");
    s.run(r#"F:EnableDrawLayer("HIGHLIGHT")"#).unwrap();
    assert_eq!(lit(&mut s), LIT, "enabled by Lua with no hover");
    s.mouse_move(50.0, 50.0);
    s.mouse_move(400.0, 300.0);
    assert!(lit(&mut s).is_empty(), "the leave turns it off again");
    s.mouse_move(50.0, 50.0);
    s.run(r#"F:DisableDrawLayer("HIGHLIGHT")"#).unwrap();
    assert!(lit(&mut s).is_empty(), "disabled by Lua under the hover");
    s.mouse_move(400.0, 300.0);

    s.run(
        r#"
        F:SetScript("OnEnter", function(self) self:DisableDrawLayer("HIGHLIGHT") end)
        F:SetScript("OnLeave", function(self) self:EnableDrawLayer("HIGHLIGHT") end)
    "#,
    )
    .unwrap();
    s.mouse_move(50.0, 50.0);
    assert!(lit(&mut s).is_empty(), "OnEnter runs after the hover step");
    s.mouse_move(400.0, 300.0);
    assert_eq!(lit(&mut s), LIT, "OnLeave runs after the hover step");
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// `LockHighlight` lights a button's HIGHLIGHT layer and holds it through a hover (`0x490a4a`,
/// `0x49092b`, `0x4909c9`); `UnlockHighlight` darkens it unless the button is the mouse focus
/// (`0x490a63`).
#[test]
fn a_highlight_lock_holds_the_layer_through_a_hover() {
    let mut s = highlight_probe("Button");
    s.run("F:LockHighlight()").unwrap();
    assert_eq!(lit(&mut s), LIT, "locked with no hover");
    s.mouse_move(50.0, 50.0);
    s.mouse_move(400.0, 300.0);
    assert_eq!(lit(&mut s), LIT, "the leave spares a locked button");
    s.run("F:UnlockHighlight()").unwrap();
    assert!(lit(&mut s).is_empty(), "unlocked with no hover");

    s.mouse_move(50.0, 50.0);
    s.run("F:LockHighlight() F:UnlockHighlight()").unwrap();
    assert_eq!(lit(&mut s), LIT, "unlocked under the hover");
    s.mouse_move(400.0, 300.0);
    assert!(lit(&mut s).is_empty(), "and the leave darkens it");
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// `Disable` darkens the layer (`0x9704be`) and a disabled button's hover leaves it dark, its motion
/// scripts running or not (`0x96fca6`); `Enable` lights it on a hovered (`0x970480`) or locked
/// button (`0x97048f`) alone.
#[test]
fn a_disabled_button_keeps_its_highlight_layer_dark() {
    let mut s = highlight_probe("Button");
    s.run(
        r#"
        entered = 0
        F:SetScript("OnEnter", function() entered = entered + 1 end)
        F:Disable() F:SetMotionScriptsWhileDisabled(true)
    "#,
    )
    .unwrap();
    s.mouse_move(50.0, 50.0);
    assert_eq!(s.eval::<i64>("return entered").unwrap(), 1);
    assert!(lit(&mut s).is_empty(), "disabled under the hover");
    s.run("F:Enable()").unwrap();
    assert_eq!(lit(&mut s), LIT, "enabled under the hover");
    s.run("F:Disable()").unwrap();
    s.mouse_move(400.0, 300.0);
    s.run("F:Enable()").unwrap();
    assert!(lit(&mut s).is_empty(), "enabled with no hover");

    s.run("F:LockHighlight() F:Disable()").unwrap();
    assert!(lit(&mut s).is_empty(), "a disable darkens a locked button");
    s.run("F:Enable()").unwrap();
    assert_eq!(lit(&mut s), LIT, "and an enable lights it");
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// `EnableMouse`, `EnableKeyboard`, `EnableMouseWheel` and `EnableJoystick` read their argument
/// through `0x815500` with default 1, so no argument enables and `nil`, `0` and `"off"` disable.
#[test]
fn the_enable_verbs_read_their_argument_with_default_on() {
    let s = script();
    s.run(
        r#"
        local f = CreateFrame("Frame")
        for _, kind in ipairs({ "Mouse", "Keyboard", "MouseWheel", "Joystick" }) do
            local enable, is = f["Enable" .. kind], f["Is" .. kind .. "Enabled"]
            local function check(what, want, ...)
                -- From the opposite state, so a call that does nothing fails.
                enable(f, not want)
                enable(f, ...)
                assert(is(f) == (want and 1 or nil), "Enable" .. kind .. "(" .. what .. ")")
            end
            check("", true)
            check("nil", false, nil)
            check("0", false, 0)
            check("1", true, 1)
            check('"0"', false, "0")
            check('"off"', false, "off")
            check('"on"', true, "on")
            check("true", true, true)
            check("false", false, false)
            check("{}", true, {})
        end
    "#,
    )
    .unwrap();
}
