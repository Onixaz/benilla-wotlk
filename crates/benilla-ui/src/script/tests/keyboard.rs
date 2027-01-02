//! Frame keyboard delivery: the walk and its existence gate.

use super::common::script;

/// `SetScript` writes the handler without enabling its event (`0x49ed6a`).
#[test]
fn a_key_script_alone_does_not_put_a_frame_in_the_walk() {
    let mut s = script();
    s.run(
        r#"
        got = nil
        f = CreateFrame("Frame", "KbUnenabled")
        f:SetScript("OnChar", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) got = arg1 end)
    "#,
    )
    .unwrap();
    assert!(
        !s.char_input("7"),
        "an unenabled frame is not in the bucket"
    );
    assert_eq!(s.eval::<Option<String>>("return got").unwrap(), None);

    s.run("f:EnableKeyboard(true)").unwrap();
    assert!(
        s.char_input("7"),
        "enabled: now in the walk, and it consumes"
    );
    assert_eq!(
        s.eval::<Option<String>>("return got").unwrap().as_deref(),
        Some("7")
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The existence gate takes either key slot, so a frame with only an `OnKeyUp` consumes every
/// key-down and runs nothing.
#[test]
fn only_an_onkeyup_still_swallows_the_key_down() {
    let mut s = script();
    s.run(
        r#"
        downs = 0
        f = CreateFrame("Frame", "KbUpOnly")
        f:EnableKeyboard(true)
        f:SetScript("OnKeyUp", function() downs = downs + 1 end)
    "#,
    )
    .unwrap();
    assert!(s.key_input("ESCAPE"), "the OnKeyUp slot alone consumes");
    assert_eq!(
        s.eval::<i64>("return downs").unwrap(),
        0,
        "…and fires nothing"
    );

    s.run("f:SetScript(\"OnKeyUp\", nil)").unwrap();
    assert!(!s.key_input("ESCAPE"), "no key slot at all: declines");
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The walk runs strata descending, then level, then registration order.
#[test]
fn the_walk_is_strata_then_level_then_registration() {
    let mut s = script();
    s.run(
        r#"
        winner = nil
        function mk(name, strata, level)
            local f = CreateFrame("Frame", name)
            f:SetFrameStrata(strata)
            f:SetFrameLevel(level)
            f:EnableKeyboard(true)
            f:SetScript("OnKeyDown", function() winner = name end)
            return f
        end
        -- registered first, but the LOWEST stratum: must lose despite its huge level
        mk("KbLow", "LOW", 99)
        mk("KbHigh", "HIGH", 1)
    "#,
    )
    .unwrap();
    assert!(s.key_input("ESCAPE"));
    assert_eq!(
        s.eval::<String>("return winner").unwrap(),
        "KbHigh",
        "strata beats level"
    );

    s.run(
        r#"
        winner = nil
        mk("KbHighTop", "HIGH", 5)
        mk("KbHighTie", "HIGH", 5)
    "#,
    )
    .unwrap();
    assert!(s.key_input("ESCAPE"));
    assert_eq!(
        s.eval::<String>("return winner").unwrap(),
        "KbHighTop",
        "level 5 beats level 1; the earlier of the two 5s wins the tie"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The walk stops at the first consumer.
#[test]
fn the_first_consumer_ends_the_walk() {
    let mut s = script();
    s.run(
        r#"
        seen = {}
        function mk(name, strata)
            local f = CreateFrame("Frame", name)
            f:SetFrameStrata(strata)
            f:EnableKeyboard(true)
            f:SetScript("OnChar", function() table.insert(seen, name) end)
        end
        mk("KbTip", "TOOLTIP")
        mk("KbDlg", "DIALOG")
    "#,
    )
    .unwrap();
    assert!(s.char_input("x"));
    assert_eq!(s.eval::<i64>("return table.getn(seen)").unwrap(), 1);
    assert_eq!(s.eval::<String>("return seen[1]").unwrap(), "KbTip");
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The walk shares the draw order's link gate, so a hidden frame is in no bucket.
#[test]
fn a_hidden_frame_is_not_in_the_walk() {
    let mut s = script();
    s.run(
        r#"
        winner = nil
        function mk(name, strata)
            local f = CreateFrame("Frame", name)
            f:SetFrameStrata(strata)
            f:EnableKeyboard(true)
            f:SetScript("OnChar", function() winner = name end)
            return f
        end
        top = mk("KbHidden", "TOOLTIP")
        mk("KbBelow", "DIALOG")
        top:Hide()
    "#,
    )
    .unwrap();
    assert!(s.char_input("q"));
    assert_eq!(s.eval::<String>("return winner").unwrap(), "KbBelow");
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// Consumption is the gate's decision, never the handler's.
#[test]
fn a_raising_handler_still_consumes_and_is_recorded() {
    let mut s = script();
    s.run(
        r#"
        f = CreateFrame("Frame", "KbBoom")
        f:EnableKeyboard(true)
        f:SetScript("OnChar", function() error("boom") end)
    "#,
    )
    .unwrap();
    assert!(s.char_input("z"), "the gate consumed regardless");
    assert!(
        s.errors().iter().any(|e| e.contains("boom")),
        "the raise is recorded: {:?}",
        s.errors()
    );
}

/// An editbox in the walk is asked about focus, never a script slot: vtable overrides
/// `+0x5c`/`+0x60` without calling the base gate, so an unfocused box declines and the walk
/// continues.
#[test]
fn an_unfocused_editbox_declines_rather_than_eating_its_neighbours_keys() {
    let mut s = script();
    s.run(
        r#"
        decoyChars = 0
        decoy = CreateFrame("EditBox", "KbDecoyBox")
        decoy:SetAutoFocus(false)
        decoy:EnableKeyboard(true)
        decoy:SetScript("OnChar", function() decoyChars = decoyChars + 1 end)
        target = CreateFrame("EditBox", "KbTargetBox")
        target:SetAutoFocus(false)
        target:SetFocus()
    "#,
    )
    .unwrap();
    assert!(s.char_input("k"), "the focused box consumes");
    assert_eq!(
        s.eval::<String>("return KbTargetBox:GetText()").unwrap(),
        "k",
        "the keystroke reaches the box that holds the focus"
    );
    assert_eq!(
        s.eval::<i64>("return decoyChars").unwrap(),
        0,
        "the unfocused box's own OnChar is unreachable from the walk — it declines"
    );

    // Focused, the decoy's `OnChar` fires from the insert, not from the walk's gate.
    s.run("KbDecoyBox:SetFocus()").unwrap();
    assert!(s.char_input("j"), "…and now it is the one that consumes");
    assert_eq!(s.eval::<i64>("return decoyChars").unwrap(), 1);
    assert_eq!(
        s.eval::<String>("return KbDecoyBox:GetText()").unwrap(),
        "j"
    );
    assert_eq!(
        s.eval::<String>("return KbTargetBox:GetText()").unwrap(),
        "k",
        "and the box that lost focus keeps what it had"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The same on the key-down channel (`+0x60`): an editbox never reaches the base gate, so an
/// `OnKeyUp` alone does not make it consume.
#[test]
fn an_unfocused_editbox_does_not_swallow_a_focused_boxs_editing_key() {
    let mut s = script();
    s.run(
        r#"
        decoy = CreateFrame("EditBox", "KbDecoyBox2")
        decoy:SetAutoFocus(false)
        decoy:EnableKeyboard(true)
        decoy:SetScript("OnKeyUp", function() end)
        target = CreateFrame("EditBox", "KbTargetBox2")
        target:SetAutoFocus(false)
        target:SetText("ab")
        target:SetFocus()
    "#,
    )
    .unwrap();
    s.editbox_action(crate::script::EditAction::Delete {
        unit: crate::script::EditUnit::Char,
        back: true,
    });
    assert_eq!(
        s.eval::<String>("return KbTargetBox2:GetText()").unwrap(),
        "a",
        "the backspace reached the focused box"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The release goes to the frame the press went to, alone (`0x494490`): its `OnKeyUp` runs with
/// the key's name, once; a frame shown above it since the press does not take it, a hidden one
/// runs nothing, and a key no frame took is not consumed.
#[test]
fn a_key_up_goes_to_the_frame_that_took_its_press() {
    let mut s = script();
    s.run(
        r#"
        ups = {}
        low = CreateFrame("Frame", "KbLow")
        low:EnableKeyboard(true)
        low:SetScript("OnKeyUp", function(self, key) table.insert(ups, "low " .. key) end)
        high = CreateFrame("Frame", "KbHigh")
        high:SetFrameStrata("DIALOG")
        high:EnableKeyboard(true)
        high:SetScript("OnKeyUp", function(self, key) table.insert(ups, "high " .. key) end)
        high:Hide()
    "#,
    )
    .unwrap();
    let ups =
        |s: &crate::script::UiScript| s.eval::<String>("return table.concat(ups, ', ')").unwrap();
    assert!(s.key_input("SPACE"));
    s.run("high:Show()").unwrap();
    assert!(s.key_up("SPACE"), "the press's frame takes its release");
    assert!(!s.key_up("SPACE"), "once");
    assert_eq!(ups(&s), "low SPACE");
    assert!(
        s.key_input("ENTER"),
        "now the shown dialog frame takes the press"
    );
    s.run("high:Hide()").unwrap();
    assert!(s.key_up("ENTER"), "a hidden capture still consumes");
    assert_eq!(ups(&s), "low SPACE", "…and runs nothing");
    assert!(!s.key_up("ESCAPE"), "no press, no capture");
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// `EnableKeyboard` on a shown frame whose keyboard was off registers it at the tail of its level
/// in the key list (`0x4a0f2b` -> `0x48f6d0` -> `0x495670`), so a frame linked after it walks
/// first; turning it on again while on, or while hidden, registers nothing.
#[test]
fn a_keyboard_turned_on_while_shown_joins_its_levels_tail_in_the_walk() {
    let mut s = script();
    s.run(
        r#"
        winner = nil
        function mk(name)
            local f = CreateFrame("Frame", name)
            f:SetScript("OnKeyDown", function() winner = name end)
            return f
        end
        early = mk("KbEarly")
        late = mk("KbLate")
        late:EnableKeyboard(true)
        early:EnableKeyboard(true)
    "#,
    )
    .unwrap();
    assert!(s.key_input("A"));
    assert_eq!(
        s.eval::<Option<String>>("return winner")
            .unwrap()
            .as_deref(),
        Some("KbLate"),
        "the frame turned on last walks after its level's others, though linked first"
    );

    s.run("winner = nil; late:EnableKeyboard(true)").unwrap();
    assert!(s.key_input("A"));
    assert_eq!(
        s.eval::<Option<String>>("return winner")
            .unwrap()
            .as_deref(),
        Some("KbLate"),
        "a turn-on while already on keeps the frame's place"
    );

    s.run(
        r#"
        winner = nil
        late:EnableKeyboard(false)
        late:Hide()
        late:EnableKeyboard(true)
    "#,
    )
    .unwrap();
    assert!(s.key_input("A"));
    assert_eq!(
        s.eval::<Option<String>>("return winner")
            .unwrap()
            .as_deref(),
        Some("KbEarly"),
        "hidden, it is out of the walk"
    );
    s.run("winner = nil; late:Show()").unwrap();
    assert!(s.key_input("A"));
    assert_eq!(
        s.eval::<Option<String>>("return winner")
            .unwrap()
            .as_deref(),
        Some("KbEarly"),
        "the show links it at its level's tail (0x4960f0), after the frame already there"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn enabling_keyboard_joins_only_the_missing_walk() {
    for (handler, expected) in [("OnChar", "BA"), ("OnKeyDown", "AB"), ("OnKeyUp", "AB")] {
        let mut s = script();
        let doc = crate::framexml::parse(&format!(
            r#"<Ui>
                <Frame name="A"><Scripts><{handler}>seen = seen .. "A"</{handler}></Scripts></Frame>
                <Frame name="B" enableKeyboard="true"/>
            </Ui>"#
        ))
        .unwrap();
        crate::loader::load(&s, &doc, &|_| None);
        s.run(
            r#"
            assert(A:IsKeyboardEnabled() and A:GetFrameLevel() == B:GetFrameLevel())
            seen = ""
            function record(self) seen = seen .. self:GetName() end
            A:SetScript("OnChar", record)
            A:SetScript("OnKeyDown", record)
            B:SetScript("OnChar", record)
            B:SetScript("OnKeyDown", record)
            A:EnableKeyboard(true)
        "#,
        )
        .unwrap();
        assert!(s.key_input("K"));
        assert!(s.char_input("k"));
        assert_eq!(
            s.eval::<String>("return seen").unwrap(),
            expected,
            "{handler}"
        );
        s.run("seen = ''").unwrap();
        assert!(s.frame_key_input("BACKSPACE"));
        assert_eq!(s.eval::<String>("return seen").unwrap(), &expected[..1]);
        s.run("A:EnableKeyboard(false); assert(not A:IsKeyboardEnabled()); seen = ''")
            .unwrap();
        assert!(s.key_input("L"));
        assert!(s.char_input("l"));
        assert_eq!(s.eval::<String>("return seen").unwrap(), "BB");
    }
}

#[test]
fn a_template_enables_only_its_own_keyboard_event() {
    let mut s = script();
    let doc = crate::framexml::parse(r#"<Ui>
        <Frame name="Keys" virtual="true"><Scripts><OnKeyUp>released = true</OnKeyUp></Scripts></Frame>
    </Ui>"#).unwrap();
    crate::loader::load(&s, &doc, &|_| None);
    s.run(
        r#"
        f = CreateFrame("Frame", nil, nil, "Keys")
        assert(f:IsKeyboardEnabled())
        f:SetScript("OnChar", function() end)
    "#,
    )
    .unwrap();
    assert!(s.key_input("K"));
    assert!(!s.char_input("k"));
}

/// A focused box declines PRINTSCREEN (`0x96777d`), so the glue screen's `OnKeyDown` behind its
/// autofocused account box hears it; every other key stays the box's.
#[test]
fn a_focused_box_declines_print_screen() {
    let mut s = script();
    s.run(
        r#"
        seen = ""
        local f = CreateFrame("Frame")
        f:EnableKeyboard(true)
        f:SetScript("OnKeyDown", function(_, key) seen = seen .. key .. ";" end)
        box = CreateFrame("EditBox", nil, f)
        box:SetFocus()
    "#,
    )
    .unwrap();
    for key in ["K", "ENTER"] {
        assert!(s.key_input(key), "{key}");
    }
    assert!(!s.frame_key_input("BACKSPACE"));
    assert_eq!(s.eval::<String>("return seen").unwrap(), "");
    assert!(s.frame_key_input("PRINTSCREEN"));
    assert!(s.key_input("PRINTSCREEN"));
    assert_eq!(
        s.eval::<String>("return seen").unwrap(),
        "PRINTSCREEN;PRINTSCREEN;"
    );
    assert!(s
        .eval::<bool>("return box:HasFocus() and true or false")
        .unwrap());
}
