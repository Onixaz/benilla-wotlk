//! Button / CheckButton: method sets, state textures, click registration, additive highlight.

use super::common::script;
use crate::script::*;

#[test]
fn button_methods_exist_only_on_buttons() {
    let s = script();
    s.run(
        r#"
        f = CreateFrame("Frame", "PlainF")
        b = CreateFrame("Button", "Btn")
        cb = CreateFrame("CheckButton", "CBtn")
    "#,
    )
    .unwrap();
    assert!(s.eval::<bool>("return f.SetText == nil").unwrap());
    assert!(s.eval::<bool>("return f.SetChecked == nil").unwrap());
    assert!(s.eval::<bool>("return b.SetText ~= nil").unwrap());
    assert!(s.eval::<bool>("return b.SetChecked == nil").unwrap());
    assert!(s.eval::<bool>("return b.SetValue == nil").unwrap());
    assert!(s.eval::<bool>("return cb.SetChecked ~= nil").unwrap());
    assert!(s.eval::<bool>("return cb.SetNormalTexture ~= nil").unwrap());
    // The 1.12 client's Button constructor enables mouse input; a Frame's does not.
    assert!(s.eval::<bool>("return b:IsMouseEnabled()").unwrap());
    assert!(!s.eval::<bool>("return f:IsMouseEnabled()").unwrap());
}

#[test]
fn button_state_textures_switch_with_interaction() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        local b = CreateFrame("Button", "StateBtn")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(100); b:SetHeight(100)
        b:SetNormalTexture("Interface\\N.blp")
        b:SetPushedTexture("Interface\\P.blp")
        b:SetDisabledTexture("Interface\\D.blp")
        b:SetHighlightTexture("Interface\\H.blp")
        b:SetText("Go")
    "#,
    )
    .unwrap();
    s.resolve();

    let visible = |s: &UiScript| -> Vec<String> {
        s.extract()
            .iter()
            .filter_map(|q| match &q.content {
                QuadContent::Texture { path: Some(p), .. } => Some(p.clone()),
                _ => None,
            })
            .collect()
    };

    assert_eq!(visible(&s), vec!["Interface\\N.blp".to_string()]);
    assert!(s
        .extract()
        .iter()
        .any(|q| matches!(&q.content, QuadContent::Text { text: Some(t), .. } if t == "Go")));

    s.mouse_move(50.0, 50.0);
    let v = visible(&s);
    assert!(
        v.contains(&"Interface\\N.blp".to_string()) && v.contains(&"Interface\\H.blp".to_string())
    );

    s.mouse_button(50.0, 50.0, "LeftButton", true);
    let v = visible(&s);
    assert!(
        v.contains(&"Interface\\P.blp".to_string()) && !v.contains(&"Interface\\N.blp".to_string())
    );
    s.mouse_button(50.0, 50.0, "LeftButton", false);

    s.run("StateBtn:Disable()").unwrap();
    assert_eq!(visible(&s), vec!["Interface\\D.blp".to_string()]);
    // The 1.12 client answers the number 0, not false or nil.
    assert_eq!(s.eval::<i64>("return StateBtn:IsEnabled()").unwrap(), 0);
    s.run("StateBtn:Enable()").unwrap();
    assert_eq!(s.eval::<String>("return StateBtn:GetText()").unwrap(), "Go");
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The button's state set moves the shown texture (`+0x4c4`) only onto a non-null slot, so a press
/// or a disable with no art of its own keeps what was shown; art written into another state's slot
/// is stored, not shown (the reference's `idx == [this+0x328]` gate).
#[test]
fn a_state_with_no_texture_leaves_the_shown_one_standing() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        local b = CreateFrame("Button", "StickyBtn")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(100); b:SetHeight(100)
        b:SetNormalTexture("Interface\\N.blp")
    "#,
    )
    .unwrap();
    s.resolve();

    let visible = |s: &UiScript, owner: &str| -> Vec<String> {
        s.extract()
            .iter()
            .filter(|q| s.quad_owner_name(q.target).as_deref() == Some(owner))
            .filter_map(|q| match &q.content {
                QuadContent::Texture { path: Some(p), .. } => Some(p.clone()),
                _ => None,
            })
            .collect()
    };
    let n = vec!["Interface\\N.blp".to_string()];

    assert_eq!(visible(&s, "StickyBtn"), n, "resting on its normal art");

    s.mouse_move(50.0, 50.0);
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    assert_eq!(visible(&s, "StickyBtn"), n, "a press with no pushed art");
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    s.mouse_move(400.0, 400.0);

    s.run("StickyBtn:Disable()").unwrap();
    assert_eq!(
        visible(&s, "StickyBtn"),
        n,
        "a disable with no disabled art leaves the box on screen"
    );
    s.run("StickyBtn:SetDisabledTexture(\"Interface\\\\D.blp\")")
        .unwrap();
    assert_eq!(
        visible(&s, "StickyBtn"),
        vec!["Interface\\D.blp".to_string()],
        "and real disabled art displaces it on the spot"
    );
    s.run("StickyBtn:Enable()").unwrap();
    assert_eq!(visible(&s, "StickyBtn"), n, "back to normal on Enable");

    s.run(
        r#"
        local b = CreateFrame("Button", "BornDeadBtn")
        b:SetPoint("BOTTOMLEFT", 200, 0); b:SetWidth(100); b:SetHeight(100)
        b:Disable()
        b:SetNormalTexture("Interface\\N.blp")
    "#,
    )
    .unwrap();
    s.resolve();
    assert!(
        visible(&s, "BornDeadBtn").is_empty(),
        "art set while in another state is stored, not shown"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The enable helper (reached by `Enable`, `Disable` and the constructor) also writes layer 4,
/// HIGHLIGHT, into the array `Enable/DisableDrawLayer` write (`[frame+0x198]`), so a disable
/// darkens every HIGHLIGHT region and `EnableDrawLayer` relights them.
#[test]
fn disabling_a_button_takes_its_whole_highlight_layer() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        local b = CreateFrame("Button", "LayerBtn")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(100); b:SetHeight(100)
        b:SetNormalTexture("Interface\\N.blp")
        b:SetHighlightTexture("Interface\\H.blp")
        local own = b:CreateTexture(nil, "HIGHLIGHT")
        own:SetAllPoints(b)
        own:SetTexture("Interface\\Own.blp")
    "#,
    )
    .unwrap();
    s.resolve();

    let art = |s: &UiScript| -> Vec<String> {
        s.extract()
            .iter()
            .filter(|q| s.quad_owner_name(q.target).as_deref() == Some("LayerBtn"))
            .filter_map(|q| match &q.content {
                QuadContent::Texture { path: Some(p), .. } => Some(p.clone()),
                _ => None,
            })
            .collect()
    };

    s.mouse_move(50.0, 50.0);
    let v = art(&s);
    for want in ["Interface\\N.blp", "Interface\\Own.blp", "Interface\\H.blp"] {
        assert!(
            v.contains(&want.to_string()),
            "{want} draws while enabled: {v:?}"
        );
    }

    s.run("LayerBtn:Disable()").unwrap();
    assert_eq!(
        art(&s),
        vec!["Interface\\N.blp".to_string()],
        "the whole HIGHLIGHT layer goes with the disable"
    );

    s.run(r#"LayerBtn:EnableDrawLayer("HIGHLIGHT")"#).unwrap();
    let v = art(&s);
    assert!(
        v.contains(&"Interface\\Own.blp".to_string())
            && v.contains(&"Interface\\H.blp".to_string()),
        "EnableDrawLayer restores the layer on a still-disabled button: {v:?}"
    );
    assert_eq!(
        s.eval::<i64>("return LayerBtn:IsEnabled()").unwrap(),
        0,
        "and it really is still disabled"
    );

    s.run(r#"LayerBtn:DisableDrawLayer("HIGHLIGHT") LayerBtn:Enable()"#)
        .unwrap();
    let v = art(&s);
    assert!(
        v.contains(&"Interface\\Own.blp".to_string()),
        "one array, one writer: Enable() clears the addon's own disable too: {v:?}"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The mouse-button name parse (`0x96e9c0`): Down bits 0-30, Up bits 31-61, `AnyDown`/`AnyUp`
/// every bit of their half, case folded, an unknown name 0.
#[test]
fn click_names_map_to_the_12340_mask() {
    use crate::widget::click_mask_of as m;
    assert_eq!(m("LeftButtonDown"), 0x1);
    assert_eq!(m("LeftButtonUp"), 0x8000_0000);
    assert_eq!(m("MiddleButtonDown"), 0x2);
    assert_eq!(m("MiddleButtonUp"), 0x1_0000_0000);
    assert_eq!(m("rightbuttonup"), 0x2_0000_0000);
    assert_eq!(m("Button4Down"), 0x8);
    assert_eq!(m("Button31Down"), 0x4000_0000);
    assert_eq!(m("Button31Up"), 0x2000_0000_0000_0000);
    assert_eq!(m("AnyDown"), 0x7fff_ffff);
    assert_eq!(m("anyup"), 0xffff_ffff_8000_0000);
    for bad in [
        "",
        "Any",
        "Button32Up",
        "Button3Up",
        "Button04Up",
        "LeftButton",
    ] {
        assert_eq!(m(bad), 0, "{bad}");
    }
}

/// The stock `ActionButton_OnLoad` registers `"AnyUp"`: a left and a right release both reach
/// `OnClick`, a press none; `"AnyDown"` is the press half.
#[test]
fn any_up_and_any_down_reach_on_click() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        CLICKS = {}
        local function slot(name, x, reg)
            local b = CreateFrame("Button", name)
            b:SetPoint("BOTTOMLEFT", x, 0); b:SetWidth(100); b:SetHeight(100)
            b:RegisterForClicks(reg)
            b:SetScript("OnClick", function(self, button, down)
                table.insert(CLICKS, name .. ":" .. button)
            end)
        end
        slot("UpBtn", 0, "AnyUp")
        slot("DownBtn", 200, "AnyDown")
    "#,
    )
    .unwrap();
    s.resolve();
    for (x, b) in [
        (50.0, "LeftButton"),
        (50.0, "RightButton"),
        (250.0, "RightButton"),
        (250.0, "Button5"),
    ] {
        s.mouse_move(x, 50.0);
        s.mouse_button(x, 50.0, b, true);
        s.mouse_button(x, 50.0, b, false);
    }
    assert_eq!(
        s.eval::<String>("return table.concat(CLICKS, ' ')")
            .unwrap(),
        "UpBtn:LeftButton UpBtn:RightButton DownBtn:RightButton DownBtn:Button5"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The button's layer mouse-down pushes the art on any press of an enabled Button, after the
/// click-mask test and outside it (`0x96fb34`), so a press no registration names lights too.
#[test]
fn any_mouse_button_press_shows_the_pushed_texture() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        local function slot(name, x)
            local b = CreateFrame("Button", name)
            b:SetPoint("BOTTOMLEFT", x, 0); b:SetWidth(100); b:SetHeight(100)
            b:SetNormalTexture("Interface\\" .. name .. "N.blp")
            b:SetPushedTexture("Interface\\" .. name .. "P.blp")
            return b
        end
        -- A bar slot, registered as `ActionButton_OnLoad` does.
        slot("Bar", 0):RegisterForClicks("AnyUp")
        -- A plain button: the default mask, LeftButtonUp.
        slot("Plain", 200)
    "#,
    )
    .unwrap();
    s.resolve();
    let shows = |s: &UiScript, path: &str| {
        s.extract()
            .iter()
            .any(|q| matches!(&q.content, QuadContent::Texture { path: Some(p), .. } if p == path))
    };

    for button in ["LeftButton", "RightButton"] {
        s.mouse_move(50.0, 50.0);
        s.mouse_button(50.0, 50.0, button, true);
        assert!(
            shows(&s, "Interface\\BarP.blp") && !shows(&s, "Interface\\BarN.blp"),
            "{button} down must show the pushed art"
        );
        assert_eq!(
            s.eval::<String>("return Bar:GetButtonState()").unwrap(),
            "PUSHED",
            "and the state variable the engine writes is one variable ({button})"
        );
        s.mouse_button(50.0, 50.0, button, false);
        assert!(shows(&s, "Interface\\BarN.blp"), "the release restores it");
    }

    s.mouse_move(250.0, 50.0);
    s.mouse_button(250.0, 50.0, "RightButton", true);
    assert!(
        shows(&s, "Interface\\PlainP.blp") && !shows(&s, "Interface\\PlainN.blp"),
        "a press the mask does not name lights all the same"
    );
    s.mouse_button(250.0, 50.0, "RightButton", false);
    s.mouse_button(250.0, 50.0, "LeftButton", true);
    assert!(shows(&s, "Interface\\PlainP.blp"));
    s.mouse_button(250.0, 50.0, "LeftButton", false);
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// `SetButtonState`/`GetButtonState`, the press state stock `ActionButtonDown`/`Up` drive; an
/// unknown state raises, a disabled button reads DISABLED.
#[test]
fn set_button_state_drives_the_pushed_visual() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        local b = CreateFrame("Button", "PushBtn")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(100); b:SetHeight(100)
        b:SetNormalTexture("Interface\\N.blp")
        b:SetPushedTexture("Interface\\P.blp")
    "#,
    )
    .unwrap();
    s.resolve();
    let shows = |s: &UiScript, path: &str| {
        s.extract()
            .iter()
            .any(|q| matches!(&q.content, QuadContent::Texture { path: Some(p), .. } if p == path))
    };

    assert_eq!(
        s.eval::<String>("return PushBtn:GetButtonState()").unwrap(),
        "NORMAL"
    );
    s.run(r#"PushBtn:SetButtonState("PUSHED")"#).unwrap();
    assert_eq!(
        s.eval::<String>("return PushBtn:GetButtonState()").unwrap(),
        "PUSHED"
    );
    assert!(shows(&s, "Interface\\P.blp") && !shows(&s, "Interface\\N.blp"));
    s.run(r#"PushBtn:SetButtonState("NORMAL")"#).unwrap();
    assert!(shows(&s, "Interface\\N.blp") && !shows(&s, "Interface\\P.blp"));
    assert!(s.run(r#"PushBtn:SetButtonState("SIDEWAYS")"#).is_err());
    s.run("PushBtn:Disable()").unwrap();
    assert_eq!(
        s.eval::<String>("return PushBtn:GetButtonState()").unwrap(),
        "DISABLED"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn disabled_button_swallows_clicks_checkbutton_toggles_before_onclick() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        clicks, seen_checked = 0, nil
        local cb = CreateFrame("CheckButton", "Toggler")
        cb:SetPoint("BOTTOMLEFT", 0, 0); cb:SetWidth(100); cb:SetHeight(100)
        cb:SetScript("OnClick", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) local self, button, down = this, arg1, arg2
            clicks = clicks + 1
            seen_checked = self:GetChecked()
        end)
    "#,
    )
    .unwrap();
    s.resolve();

    s.mouse_button(50.0, 50.0, "LeftButton", true);
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    assert_eq!(s.eval::<i64>("return clicks").unwrap(), 1);
    // `GetChecked()` answers the number 1, not true.
    assert!(s.eval::<bool>("return seen_checked == 1").unwrap());
    assert!(s.eval::<bool>("return Toggler:GetChecked()").unwrap());

    s.run("Toggler:Click()").unwrap();
    assert_eq!(s.eval::<i64>("return clicks").unwrap(), 2);
    assert!(!s.eval::<bool>("return Toggler:GetChecked()").unwrap());

    s.run("Toggler:Disable()").unwrap();
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    assert!(!s.eval::<bool>("return Toggler:GetChecked()").unwrap());
    // `Click()` is the click itself, which flips before it tests the state.
    s.run("Toggler:Click()").unwrap();
    assert_eq!(s.eval::<i64>("return clicks").unwrap(), 2);
    assert!(s.eval::<bool>("return Toggler:GetChecked()").unwrap());

    s.run("Toggler:SetChecked(1)").unwrap();
    assert!(s.eval::<bool>("return Toggler:GetChecked()").unwrap());
    s.run("Toggler:SetChecked(nil)").unwrap();
    assert!(!s.eval::<bool>("return Toggler:GetChecked()").unwrap());
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn default_registration_is_left_click_only_right_click_reaches_nothing() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        clicks = 0
        local btn = CreateFrame("Button", "Vendor")
        btn:SetPoint("BOTTOMLEFT", 0, 0); btn:SetWidth(100); btn:SetHeight(100)
        btn:SetScript("OnClick", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) local self, button, down = this, arg1, arg2 clicks = clicks + 1 end)
    "#,
    )
    .unwrap();
    s.resolve();

    // The 1.12 client's default registered-click set is {"LeftButtonUp"} alone.
    s.mouse_button(50.0, 50.0, "RightButton", true);
    s.mouse_button(50.0, 50.0, "RightButton", false);
    assert_eq!(s.eval::<i64>("return clicks").unwrap(), 0);
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn register_for_clicks_grows_right_click_and_carries_the_button_name() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        clicks, click_btn, arg1_btn = 0, nil, nil
        local btn = CreateFrame("Button", "Vendor")
        btn:SetPoint("BOTTOMLEFT", 0, 0); btn:SetWidth(100); btn:SetHeight(100)
        btn:RegisterForClicks("LeftButtonUp", "RightButtonUp")
        btn:SetScript("OnClick", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) local self, button, down = this, arg1, arg2
            clicks = clicks + 1
            click_btn = button
            arg1_btn = arg1   -- the 1.12 legacy-global convention, same value
        end)
    "#,
    )
    .unwrap();
    s.resolve();

    s.mouse_button(50.0, 50.0, "RightButton", true);
    s.mouse_button(50.0, 50.0, "RightButton", false);
    assert_eq!(s.eval::<i64>("return clicks").unwrap(), 1);
    assert_eq!(s.eval::<String>("return click_btn").unwrap(), "RightButton");
    assert_eq!(s.eval::<String>("return arg1_btn").unwrap(), "RightButton");

    s.mouse_button(50.0, 50.0, "LeftButton", true);
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    assert_eq!(s.eval::<i64>("return clicks").unwrap(), 2);
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn down_registration_fires_on_press_and_toggles_checked_once() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        clicks, seen_button = 0, nil
        local cb = CreateFrame("CheckButton", "QuickSell")
        cb:SetPoint("BOTTOMLEFT", 0, 0); cb:SetWidth(100); cb:SetHeight(100)
        cb:RegisterForClicks("LeftButtonDown")
        cb:SetScript("OnClick", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9)
            clicks = clicks + 1
            seen_button = arg1
        end)
    "#,
    )
    .unwrap();
    s.resolve();

    s.mouse_button(50.0, 50.0, "LeftButton", true);
    assert_eq!(s.eval::<i64>("return clicks").unwrap(), 1);
    // `OnClick` carries the button name.
    assert_eq!(
        s.eval::<String>("return seen_button").unwrap(),
        "LeftButton"
    );
    assert!(s.eval::<bool>("return QuickSell:GetChecked()").unwrap());

    // `RegisterForClicks` replaced the set, so "LeftButtonUp" no longer fires.
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    assert_eq!(s.eval::<i64>("return clicks").unwrap(), 1);
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn highlight_is_additive_and_state_textures_fill_then_anchor() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        local b = CreateFrame("Button", "AddBtn")
        b:SetPoint("BOTTOMLEFT", 100, 100); b:SetWidth(36); b:SetHeight(36)
        b:SetNormalTexture("Interface\\Ring.blp")
        local nt = b:GetNormalTexture(); nt:SetWidth(64); nt:SetHeight(64)
        b:SetHighlightTexture("Interface\\Hi.blp")
    "#,
    )
    .unwrap();
    s.resolve();
    s.mouse_move(118.0, 118.0); // hover so the highlight draws

    let quads = s.extract();
    let find = |path: &str| {
        quads
            .iter()
            .find(|q| matches!(&q.content, QuadContent::Texture { path: Some(p), .. } if p == path))
            .expect(path)
    };
    // The 1.12 client's `SetHighlightTexture` defaults the texture to ADD.
    assert!(matches!(
        &find("Interface\\Hi.blp").content,
        QuadContent::Texture { additive: true, .. }
    ));
    // The reference's string setter anchors a texture it builds with `SetAllPoints`, so the later
    // 64px size is unread and the ring fills the 36px button.
    let r = find("Interface\\Ring.blp").rect.unwrap();
    assert_eq!(
        (r.left, r.right, r.bottom, r.top),
        (100.0, 136.0, 100.0, 136.0)
    );
    // The quickslot overhang is an anchor (`ActionButtonTemplate.xml`'s 66x66 UI-Quickslot2 is
    // `<Anchor point="CENTER">`): cleared, then one CENTER point and the 64px size give 86..150.
    s.run(
        r#"
        local n = AddBtn:GetNormalTexture()
        n:ClearAllPoints()
        n:SetPoint("CENTER", AddBtn, "CENTER", 0, 0)
    "#,
    )
    .unwrap();
    s.resolve();
    let quads = s.extract();
    let ring = quads
        .iter()
        .find(|q| matches!(&q.content, QuadContent::Texture { path: Some(p), .. } if p == "Interface\\Ring.blp"))
        .unwrap();
    let r = ring.rect.unwrap();
    assert_eq!(
        (r.left, r.right, r.bottom, r.top),
        (86.0, 150.0, 86.0, 150.0)
    );
    s.run(r#"AddBtn:GetHighlightTexture():SetBlendMode("BLEND")"#)
        .unwrap();
    let quads = s.extract();
    let hi = quads
        .iter()
        .find(|q| matches!(&q.content, QuadContent::Texture { path: Some(p), .. } if p == "Interface\\Hi.blp"))
        .unwrap();
    assert!(matches!(
        &hi.content,
        QuadContent::Texture {
            additive: false,
            ..
        }
    ));
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The label wears the current state's font object (`SetNormalFontObject`, `SetDisabledFontObject`)
/// with no Lua repaint; its own `SetTextColor` clears the colour's inherit bit and survives that.
#[test]
fn button_label_repaints_by_state_font_object() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_font_object(
        "GoldFont",
        FontObject {
            color: Some([1.0, 0.82, 0.0, 1.0]),
            height: Some(12.0),
            ..Default::default()
        },
    );
    s.register_font_object(
        "GrayFont",
        FontObject {
            color: Some([0.5, 0.5, 0.5, 1.0]),
            height: Some(12.0),
            ..Default::default()
        },
    );
    s.run(
        r#"
        b = CreateFrame("Button", "FontBtn")
        b:SetPoint("CENTER", 0, 0); b:SetWidth(100); b:SetHeight(20)
        b:SetText("Label")
        b:SetNormalFontObject("GoldFont")
        b:SetDisabledFontObject("GrayFont")
    "#,
    )
    .unwrap();

    let label_color = |s: &mut crate::script::UiScript| {
        s.resolve();
        s.extract()
            .into_iter()
            .find_map(|q| match q.content {
                QuadContent::Text {
                    text: Some(t),
                    color,
                    ..
                } if t == "Label" => Some(color),
                _ => None,
            })
            .expect("label text quad")
    };

    assert_eq!(
        label_color(&mut s),
        Some([1.0, 0.82, 0.0, 1.0]),
        "enabled: gold"
    );
    s.run("b:Disable()").unwrap();
    assert_eq!(
        label_color(&mut s),
        Some([0.5, 0.5, 0.5, 1.0]),
        "disabled: gray"
    );
    s.run("b:Enable()").unwrap();
    assert_eq!(
        label_color(&mut s),
        Some([1.0, 0.82, 0.0, 1.0]),
        "re-enabled: gold again"
    );

    s.run("b:GetFontString():SetTextColor(0.1, 0.2, 0.3)")
        .unwrap();
    let c = label_color(&mut s).expect("colored");
    assert!((c[0] - 0.1).abs() < 1e-6 && (c[1] - 0.2).abs() < 1e-6);
}

/// The highlight font object is put in force by a hover or `LockHighlight` (the text-state update
/// `0x96f4a0` reads the highlight layer):
/// `ClassTrainerSkillButtonTemplate`'s rows (`<HighlightFont style="GameFontHighlightLeft"/>`)
/// turn white, and the trainer and trade-skill lists lock the selected row.
#[test]
fn a_locked_or_hovered_button_wears_its_highlight_font() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_font_object(
        "RowNormal",
        FontObject {
            color: Some([1.0, 0.82, 0.0, 1.0]),
            height: Some(12.0),
            ..Default::default()
        },
    );
    s.register_font_object(
        "RowHighlight",
        FontObject {
            color: Some([1.0, 1.0, 1.0, 1.0]),
            height: Some(12.0),
            ..Default::default()
        },
    );
    s.run(
        r#"
        b = CreateFrame("Button", "RowBtn")
        b:SetPoint("BOTTOMLEFT", 100, 100); b:SetWidth(100); b:SetHeight(20)
        b:SetText("Rough Copper Vest")
        b:SetNormalFontObject("RowNormal")
        b:SetHighlightFontObject("RowHighlight")
    "#,
    )
    .unwrap();

    let label_color = |s: &mut crate::script::UiScript| {
        s.resolve();
        s.extract()
            .into_iter()
            .find_map(|q| match q.content {
                QuadContent::Text {
                    text: Some(t),
                    color,
                    ..
                } if t == "Rough Copper Vest" => Some(color),
                _ => None,
            })
            .expect("label text quad")
    };

    s.resolve();
    s.mouse_move(400.0, 300.0); // nowhere near the row
    assert_eq!(
        label_color(&mut s),
        Some([1.0, 0.82, 0.0, 1.0]),
        "at rest the row wears its normal font"
    );

    s.resolve();
    s.mouse_move(150.0, 110.0); // over the row
    assert_eq!(
        label_color(&mut s),
        Some([1.0, 1.0, 1.0, 1.0]),
        "hovered: the HIGHLIGHT font is in force"
    );

    s.resolve();
    s.mouse_move(400.0, 300.0);
    s.run("b:LockHighlight()").unwrap();
    assert_eq!(
        label_color(&mut s),
        Some([1.0, 1.0, 1.0, 1.0]),
        "locked: white with the cursor elsewhere — the selected recipe row"
    );
    s.run("b:UnlockHighlight()").unwrap();
    assert_eq!(
        label_color(&mut s),
        Some([1.0, 0.82, 0.0, 1.0]),
        "unlocked: back to the normal font"
    );

    s.run(r#"b:SetHighlightFontObject(nil); b:SetText("Rough Copper Vest")"#)
        .unwrap();
    s.resolve();
    s.mouse_move(150.0, 110.0);
    assert_eq!(
        label_color(&mut s),
        Some([1.0, 0.82, 0.0, 1.0]),
        "no <HighlightFont> → hover changes nothing"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// `Button:GetTextWidth`/`GetTextHeight` (`0x9780d0`/`0x978150`; Button has no `GetStringWidth`)
/// forward to the label FontString's extent.
#[test]
fn a_button_reports_its_labels_extent() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        b = CreateFrame("Button", "WidthBtn", UIParent)
        b:SetPoint("CENTER", UIParent, "CENTER", 0, 0)
        b:SetWidth(120) b:SetHeight(24)
        b:SetText("A Label")
        plain = CreateFrame("Button", "LabellessBtn", UIParent)
    "#,
    )
    .unwrap();
    s.resolve();

    // 0 until the host's measure lands, like every metric read here.
    assert_eq!(
        s.eval::<f64>("return WidthBtn:GetTextWidth()").unwrap(),
        0.0
    );

    let req = s
        .fontstrings_needing_measure()
        .into_iter()
        .find(|r| r.text == "A Label")
        .expect("the label asks the host for its extent");
    s.set_measured_text_unwrapped(&[(req.id, 47.0, 14.0, req.key)]);

    assert_eq!(
        s.eval::<f64>("return WidthBtn:GetTextWidth()").unwrap(),
        47.0,
        "the Button forwards to its own label"
    );
    assert_eq!(
        s.eval::<f64>("return WidthBtn:GetTextHeight()").unwrap(),
        14.0
    );

    // A label-less Button answers 0 (`0x978112`).
    assert_eq!(
        s.eval::<f64>("return LabellessBtn:GetTextWidth()").unwrap(),
        0.0
    );

    assert!(
        s.eval::<bool>(r#"return CreateFrame("Frame").GetTextWidth == nil"#)
            .unwrap(),
        "GetTextWidth is Button's, not Region's (the reference's own split)"
    );
}

/// `Button:SetFontString` re-parents the string, adopts it as the label and destroys the old one,
/// and raises on anything but a FontString.
#[test]
fn set_font_string_adopts_the_label_and_raises_on_anything_else() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        r#"
        b = CreateFrame("Button", "Btn")
        b:SetWidth(120) b:SetHeight(24)
        b:SetPoint("CENTER", nil, "CENTER", 0, 0)
        fs = b:CreateFontString("MyLabel", "BACKGROUND")
        "#,
    )
    .unwrap();

    s.run("b:SetFontString(fs)").unwrap();
    assert!(s.eval::<bool>("return b:GetFontString() == fs").unwrap());
    s.run("b:SetText(\"Okay\")").unwrap();
    assert_eq!(s.eval::<String>("return fs:GetText()").unwrap(), "Okay");
    assert_eq!(s.eval::<String>("return b:GetText()").unwrap(), "Okay");

    assert!(s.eval::<bool>("return fs:GetParent() == b").unwrap());
    // It also forces the draw layer to ARTWORK (`(parent, 2, 1)`); not asserted here.

    // The same string again is a no-op, the client's first compare, so it is not destroyed.
    s.run("b:SetFontString(fs)").unwrap();
    assert!(s.eval::<bool>("return b:GetFontString() == fs").unwrap());
    assert_eq!(s.eval::<String>("return fs:GetText()").unwrap(), "Okay");

    s.run("fs2 = b:CreateFontString(\"MyLabel2\", \"OVERLAY\") b:SetFontString(fs2)")
        .unwrap();
    assert!(s.eval::<bool>("return b:GetFontString() == fs2").unwrap());
    let err = s.run("fs:GetText()").unwrap_err().to_string();
    assert!(
        err.contains("stale") || err.contains("invalid"),
        "the replaced label must be destroyed, not left live: {err}"
    );

    // Three distinct raises, each naming the button; `nil` cannot clear the label from Lua.
    for (call, want) in [
        ("b:SetFontString()", "Usage: Btn:SetFontString(fontstring)"),
        (
            "b:SetFontString(nil)",
            "Usage: Btn:SetFontString(fontstring)",
        ),
        ("b:SetFontString(7)", "Usage: Btn:SetFontString(fontstring)"),
        (
            "b:SetFontString(\"x\")",
            "Usage: Btn:SetFontString(fontstring)",
        ),
        (
            "b:SetFontString({})",
            "Btn:SetFontString(): Couldn't find 'this' in fontstring",
        ),
        (
            "b:SetFontString(b)",
            "Btn:SetFontString(): Wrong object type, expected fontstring",
        ),
    ] {
        let err = s.run(call).unwrap_err().to_string();
        assert!(err.contains(want), "`{call}` → {err}");
    }
    // A Texture is a Region and still fails the FontString type gate.
    s.run("tex = b:CreateTexture(nil, \"ARTWORK\")").unwrap();
    let err = s.run("b:SetFontString(tex)").unwrap_err().to_string();
    assert!(
        err.contains("Wrong object type, expected fontstring"),
        "{err}"
    );
    assert!(s.eval::<bool>("return b:GetFontString() == fs2").unwrap());
}

#[test]
fn set_font_string_anchors_only_an_unanchored_label() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        r#"
        b = CreateFrame("Button", "Btn")
        b:SetWidth(120) b:SetHeight(24)
        b:SetPoint("CENTER", nil, "CENTER", 0, 0)
        bare = b:CreateFontString(nil, "OVERLAY")
        bare:ClearAllPoints()
        placed = b:CreateFontString(nil, "OVERLAY")
        placed:ClearAllPoints()
        placed:SetPoint("TOPLEFT", b, "TOPLEFT", 7, -3)
        "#,
    )
    .unwrap();
    assert_eq!(s.eval::<i64>("return bare:GetNumPoints()").unwrap(), 0);

    s.run("b:SetFontString(placed)").unwrap();
    let (p, _rel, rp, x, y): (String, mlua::Value, String, f64, f64) =
        s.eval("return placed:GetPoint(1)").unwrap();
    assert_eq!(
        (p.as_str(), rp.as_str(), x, y),
        ("TOPLEFT", "TOPLEFT", 7.0, -3.0),
        "an already-anchored label keeps its own anchors"
    );
    assert_eq!(s.eval::<i64>("return placed:GetNumPoints()").unwrap(), 1);

    // With no normal-font justify, the unanchored one is anchored CENTER to CENTER.
    s.run("b:SetFontString(bare)").unwrap();
    assert_eq!(s.eval::<i64>("return bare:GetNumPoints()").unwrap(), 1);
    let (p, _rel, rp, x, y): (String, mlua::Value, String, f64, f64) =
        s.eval("return bare:GetPoint(1)").unwrap();
    assert_eq!(
        (p.as_str(), rp.as_str(), x, y),
        ("CENTER", "CENTER", 0.0, 0.0)
    );
}

/// A label made lazily (`SetText`, `0x96f860`) or adopted goes through the button's font-string set
/// (`0x96f7b0`), which anchors it by the normal font object's justify (LEFT, RIGHT, else CENTER),
/// not the string's own, then links it to that font (`0x96f4a0`). `text=` runs after the state
/// fonts (`0x970150`), so its label is anchored the same way.
#[test]
fn a_lazily_made_label_is_anchored_by_the_normal_fonts_justify() {
    let mut s = script();
    s.set_screen_size(1024.0, 768.0);
    let doc = crate::framexml::parse(
        r#"<Ui>
             <Font name="ProbeFont" font="Fonts\FRIZQT__.TTF" virtual="true">
               <FontHeight><AbsValue val="12"/></FontHeight>
             </Font>
             <Font name="ProbeFontLeft" inherits="ProbeFont" justifyH="LEFT" virtual="true"/>
             <Font name="ProbeFontRight" inherits="ProbeFont" justifyH="RIGHT" virtual="true"/>
             <Button name="LeftRowTemplate" virtual="true">
               <Size><AbsDimension x="104" y="16"/></Size>
               <NormalFont style="ProbeFontLeft"/>
               <HighlightFont style="ProbeFontLeft"/>
             </Button>
             <Button name="RightRowTemplate" virtual="true">
               <Size><AbsDimension x="104" y="16"/></Size>
               <NormalFont style="ProbeFontRight"/>
             </Button>
             <Button name="PlainRowTemplate" virtual="true">
               <Size><AbsDimension x="104" y="16"/></Size>
               <NormalFont style="ProbeFont"/>
             </Button>
             <Button name="TextRow" text="Okay">
               <Size><AbsDimension x="104" y="16"/></Size>
               <Anchors><Anchor point="TOP"/></Anchors>
               <NormalFont style="ProbeFontLeft"/>
             </Button>
           </Ui>"#,
    )
    .expect("valid FrameXML");
    let report = crate::loader::load(&s, &doc, &|_| None);
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    s.run(
        r#"
        left = CreateFrame("Button", "LeftRow", nil, "LeftRowTemplate")
        left:SetPoint("CENTER", nil, "CENTER", 0, 0)
        right = CreateFrame("Button", "RightRow", nil, "RightRowTemplate")
        right:SetPoint("CENTER", nil, "CENTER", 0, 0)
        plain = CreateFrame("Button", "PlainRow", nil, "PlainRowTemplate")
        plain:SetPoint("CENTER", nil, "CENTER", 0, 0)
        "#,
    )
    .unwrap();
    // `<NormalFont>` alone creates no label (the reference's XML load leaves `+0x338` null), so
    // `GetFontString()` is nil until text is set.
    assert!(s
        .eval::<bool>("return left:GetFontString() == nil")
        .unwrap());

    s.run(r#"left:SetText("Say") right:SetText("12") plain:SetText("Okay")"#)
        .unwrap();
    let point = |s: &UiScript, who: &str| -> (String, String, f64, f64) {
        let (p, _rel, rp, x, y): (String, mlua::Value, String, f64, f64) = s
            .eval(&format!("return {who}:GetFontString():GetPoint(1)"))
            .unwrap();
        (p, rp, x, y)
    };
    assert_eq!(
        point(&s, "left"),
        ("LEFT".into(), "LEFT".into(), 0.0, 0.0),
        "the normal font object's justifyH anchors the lazy label LEFT"
    );
    assert_eq!(
        point(&s, "TextRow"),
        ("LEFT".into(), "LEFT".into(), 0.0, 0.0),
        "text= makes its label after <NormalFont>, so the font's justify anchors it"
    );
    assert_eq!(
        point(&s, "right"),
        ("RIGHT".into(), "RIGHT".into(), 0.0, 0.0),
        "a RIGHT normal font anchors it RIGHT"
    );
    assert_eq!(
        point(&s, "plain"),
        ("CENTER".into(), "CENTER".into(), 0.0, 0.0),
        "no justify anywhere → the else leg, CENTER"
    );
    for who in ["left", "right", "plain"] {
        assert_eq!(
            s.eval::<i64>(&format!("return {who}:GetFontString():GetNumPoints()"))
                .unwrap(),
            1
        );
    }
    assert_eq!(
        s.eval::<String>("return left:GetFontString():GetJustifyH()")
            .unwrap(),
        "LEFT"
    );
    assert!(s
        .eval::<bool>("return left:GetFontString():GetFontObject() == ProbeFontLeft")
        .unwrap());

    s.run(
        r#"
        bare = left:CreateFontString(nil, "OVERLAY")
        bare:ClearAllPoints()
        left:SetFontString(bare)
        "#,
    )
    .unwrap();
    assert_eq!(
        point(&s, "left"),
        ("LEFT".into(), "LEFT".into(), 0.0, 0.0),
        "SetFontString anchors by the normal font's justify too"
    );

    // A later `SetNormalFontObject` re-links the normal font but does not re-anchor.
    s.run("left:SetNormalFontObject(ProbeFontRight)").unwrap();
    assert_eq!(point(&s, "left"), ("LEFT".into(), "LEFT".into(), 0.0, 0.0));
}

/// A label's own `SetFont` clears its font inherit bit (the reference's `FONTINSTANCE+0x2c`
/// inherit mask, a FontString's `+0xd4`), and nothing sets it back, so its face, height and
/// outline outlast every state font re-point while its other axes still inherit.
#[test]
fn a_button_labels_own_setfont_survives_the_state_font_repoint() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_font_object(
        "TemplateFont",
        FontObject {
            font: Some("Fonts\\FRIZQT__.TTF".into()),
            height: Some(12.0),
            color: Some([1.0, 0.82, 0.0, 1.0]),
            outline: Outline::None,
            ..Default::default()
        },
    );
    s.run(
        r#"
        b = CreateFrame("Button", "SkinnedBtn")
        b:SetPoint("CENTER", 0, 0); b:SetWidth(100); b:SetHeight(20)
        b:SetText("Label")
        b:SetNormalFontObject("TemplateFont")
        b:GetFontString():SetFont("Interface\\Addons\\Skin\\Fonts\\porky.ttf", 18, "OUTLINE")
    "#,
    )
    .unwrap();
    let painted = |s: &mut crate::script::UiScript| {
        s.resolve();
        s.extract()
            .into_iter()
            .find_map(|q| match q.content {
                QuadContent::Text {
                    text: Some(t),
                    ref font,
                    font_height,
                    outline,
                    ..
                } if t == "Label" => Some((font.clone(), font_height, outline)),
                _ => None,
            })
            .expect("label text quad")
    };
    assert_eq!(
        painted(&mut s),
        (
            Some("Interface\\Addons\\Skin\\Fonts\\porky.ttf".to_string()),
            Some(18.0),
            Outline::Normal
        ),
        "the label's own SetFont severs face, height AND outline from the state font object"
    );
    s.run("b:Disable()").unwrap();
    assert_eq!(
        painted(&mut s),
        (
            Some("Interface\\Addons\\Skin\\Fonts\\porky.ttf".to_string()),
            Some(18.0),
            Outline::Normal
        ),
        "…and a disable re-points the instance without restoring what the label severed"
    );
    s.resolve();
    let color = s
        .extract()
        .into_iter()
        .find_map(|q| match q.content {
            QuadContent::Text {
                text: Some(t),
                color,
                ..
            } if t == "Label" => Some(color),
            _ => None,
        })
        .expect("label text quad");
    assert_eq!(
        color,
        Some([1.0, 0.82, 0.0, 1.0]),
        "an axis the label never set still inherits — severance is per-axis"
    );
}

/// A state-texture setter forks on `lua_type(L, 2)`: a Texture object is installed into the slot,
/// and nil clears the slot and destroys its texture, which merely unhooked would draw in every
/// state.
#[test]
fn a_state_texture_slot_takes_an_object_and_a_nil() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        b = CreateFrame("Button", "SlotBtn")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(100); b:SetHeight(100)
        b:SetNormalTexture("Interface\\N.blp")
        -- Bongos' own idiom: build the highlight yourself and hand the object over.
        hl = b:CreateTexture()
        hl:SetTexture("Interface\\OWN.blp")
        hl:SetAllPoints(b)
        b:SetHighlightTexture(hl)
    "#,
    )
    .unwrap();
    s.resolve();

    let drawn = |s: &UiScript| -> Vec<String> {
        s.extract()
            .iter()
            .filter_map(|q| match &q.content {
                QuadContent::Texture { path: Some(p), .. } => Some(p.clone()),
                _ => None,
            })
            .collect()
    };

    assert_eq!(drawn(&s), vec!["Interface\\N.blp".to_string()]);
    assert!(
        s.eval::<bool>("return b:GetHighlightTexture() == hl")
            .unwrap(),
        "the getter must hand back the object that was installed, not a slot region of our own"
    );
    s.mouse_move(50.0, 50.0); // hover, so the highlight slot draws
    s.resolve();
    assert_eq!(
        drawn(&s),
        vec![
            "Interface\\N.blp".to_string(),
            "Interface\\OWN.blp".to_string()
        ]
    );

    s.run("b:SetHighlightTexture(nil) b:SetNormalTexture(nil)")
        .unwrap();
    s.resolve();
    assert!(
        drawn(&s).is_empty(),
        "a cleared slot still draws: {:?}",
        drawn(&s)
    );
    assert!(
        s.eval::<bool>("return b:GetHighlightTexture() == nil")
            .unwrap(),
        "the slot must read empty after nil"
    );
}

/// `SetButtonState(state[, lock])` always writes the lock (`[+0x32c]`), and the mouse-up edge
/// un-presses an unlocked button; `Tablet-2.0.lua:1645` pushes a row and never releases it itself.
#[test]
fn an_unlocked_scripted_push_is_released_by_the_next_mouse_release() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        row = CreateFrame("Button", "TabletRow")
        row:SetPoint("BOTTOMLEFT", 0, 0); row:SetWidth(100); row:SetHeight(100)
        row:SetNormalTexture("Interface\\RowN.blp")
        row:SetPushedTexture("Interface\\RowP.blp")
        row:SetButtonState("PUSHED")            -- Tablet-2.0's call, verbatim: no lock argument
    "#,
    )
    .unwrap();
    s.resolve(); // a press only reaches a frame with a resolved rect
    assert_eq!(
        s.eval::<String>("return TabletRow:GetButtonState()")
            .unwrap(),
        "PUSHED"
    );

    s.mouse_move(50.0, 50.0);
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    assert_eq!(
        s.eval::<String>("return TabletRow:GetButtonState()")
            .unwrap(),
        "NORMAL",
        "the release un-pushes an unlocked scripted push — the row does not stay depressed"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// `SetButtonState`'s third argument (default 0) locks the state against the mouse, PUSHED or
/// NORMAL; `MainMenuBarMicroButtons.lua:22` holds a micro button PUSHED this way.
#[test]
fn a_locked_state_ignores_the_mouse_and_enable_disable_clears_the_lock() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        micro = CreateFrame("Button", "MicroButton")
        micro:SetPoint("BOTTOMLEFT", 0, 0); micro:SetWidth(100); micro:SetHeight(100)
        micro:SetButtonState("PUSHED", 1)       -- MainMenuBarMicroButtons.lua, verbatim
        pin = CreateFrame("Button", "PinnedNormal")
        pin:SetPoint("BOTTOMLEFT", 200, 0); pin:SetWidth(100); pin:SetHeight(100)
        pin:SetButtonState("NORMAL", 1)
    "#,
    )
    .unwrap();
    s.resolve();

    s.mouse_move(50.0, 50.0);
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    assert_eq!(
        s.eval::<String>("return MicroButton:GetButtonState()")
            .unwrap(),
        "PUSHED",
        "a locked push survives a whole click"
    );

    s.mouse_move(250.0, 50.0);
    s.mouse_button(250.0, 50.0, "LeftButton", true);
    assert_eq!(
        s.eval::<String>("return PinnedNormal:GetButtonState()")
            .unwrap(),
        "NORMAL",
        "…and a locked NORMAL cannot be pushed by the mouse at all"
    );
    s.mouse_button(250.0, 50.0, "LeftButton", false);

    // The reference passes `locked = 0` on both arms, so Enable and Disable unlock.
    s.run("MicroButton:Disable() MicroButton:Enable()").unwrap();
    assert_eq!(
        s.eval::<String>("return MicroButton:GetButtonState()")
            .unwrap(),
        "NORMAL",
        "Disable() wrote DISABLED, Enable() wrote NORMAL — and both cleared the lock"
    );
    s.mouse_move(50.0, 50.0);
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    assert_eq!(
        s.eval::<String>("return MicroButton:GetButtonState()")
            .unwrap(),
        "PUSHED",
        "so the mouse reaches it again"
    );
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The enter and leave notifies read the button state (`[+0x328]`) only as a DISABLED guard and
/// never write it; before the release, only a drag-threshold crossing on a drag-registered frame
/// un-presses a held button.
#[test]
fn the_hover_is_not_an_input_to_the_press_state() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        b = CreateFrame("Button", "HeldButton")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(100); b:SetHeight(100)
        b:SetNormalTexture("Interface\\HeldN.blp")
        b:SetPushedTexture("Interface\\HeldP.blp")
    "#,
    )
    .unwrap();
    s.resolve();
    let shows = |s: &UiScript, path: &str| {
        s.extract()
            .iter()
            .any(|q| matches!(&q.content, QuadContent::Texture { path: Some(p), .. } if p == path))
    };

    s.mouse_move(50.0, 50.0);
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    assert!(shows(&s, "Interface\\HeldP.blp"), "the press pushed it");

    s.mouse_move(500.0, 400.0);
    assert!(
        shows(&s, "Interface\\HeldP.blp"),
        "…and it stays pushed off the rect: the leave notify does not write the state"
    );
    assert_eq!(
        s.eval::<String>("return HeldButton:GetButtonState()")
            .unwrap(),
        "PUSHED"
    );

    // The release un-presses it off the button too: the reference runs no hit test.
    s.mouse_button(500.0, 400.0, "LeftButton", false);
    assert!(
        shows(&s, "Interface\\HeldN.blp"),
        "the release is the edge, wherever the cursor is"
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// The button's hide override (`+0x34`) un-presses the button, then runs the base notify so
/// `<OnHide>` still fires.
#[test]
fn hiding_a_held_button_un_presses_it() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        h = CreateFrame("Button", "HidButton")
        h:SetPoint("BOTTOMLEFT", 0, 0); h:SetWidth(100); h:SetHeight(100)
    "#,
    )
    .unwrap();
    s.resolve();
    s.mouse_move(50.0, 50.0);
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    assert_eq!(
        s.eval::<String>("return HidButton:GetButtonState()")
            .unwrap(),
        "PUSHED"
    );
    s.run("HidButton:Hide()").unwrap();
    assert_eq!(
        s.eval::<String>("return HidButton:GetButtonState()")
            .unwrap(),
        "NORMAL",
        "the hide edge un-pressed it"
    );
    s.mouse_button(50.0, 50.0, "LeftButton", false);
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

/// `Enable`/`Disable` run `OnEnable`/`OnDisable` on a change only (`0x970440` returns early when
/// the state already matches), with no arguments past `self`.
#[test]
fn enable_and_disable_fire_their_scripts_on_a_change() {
    let s = script();
    s.run(
        r##"
        log = {}
        b = CreateFrame("Button", "Toggled")
        b:SetScript("OnEnable", function(self, ...) table.insert(log, "enable:" .. self:GetName() .. ":" .. select("#", ...)) end)
        b:SetScript("OnDisable", function(self) table.insert(log, "disable") end)
        b:Enable()
        b:Disable()
        b:Disable()
        b:Enable()
        b:Enable()
    "##,
    )
    .unwrap();
    assert_eq!(
        s.eval::<String>("return table.concat(log, ',')").unwrap(),
        "disable,enable:Toggled:0"
    );
}

/// The load mark (`+0x130`) clears before the `<Frames>` children are built (`0x490421`,
/// `0x490493`): a child's `OnLoad` that disables its parent runs `OnDisable` (`0x9704fe`) before
/// the parent's own `OnLoad`.
#[test]
fn a_childs_onload_disabling_its_parent_runs_the_parents_ondisable() {
    let s = script();
    let doc = crate::framexml::parse(
        r#"<Ui>
        <Button name="LoadingBtn">
            <Frames>
                <Frame name="$parentKid">
                    <Scripts><OnLoad>self:GetParent():Disable()</OnLoad></Scripts>
                </Frame>
            </Frames>
            <Scripts>
                <OnLoad>table.insert(log, "onload") self:Enable()</OnLoad>
                <OnEnable>table.insert(log, "enable")</OnEnable>
                <OnDisable>table.insert(log, "disable")</OnDisable>
            </Scripts>
        </Button>
        </Ui>"#,
    )
    .unwrap();
    s.run("log = {}").unwrap();
    let report = crate::loader::load_in(&s, &doc, "test.xml", &|_| None);
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    assert_eq!(
        s.eval::<String>("return table.concat(log, ',')").unwrap(),
        "disable,onload,enable"
    );
}

/// The `Button` table (`0xb2d418`): its verbs answer, and the text verbs of a FontString do not.
#[test]
fn a_button_holds_the_3_3_5a_method_set() {
    let s = script();
    s.run(r#"B = CreateFrame("Button", "SurfaceBtn")"#).unwrap();
    for verb in [
        "Click",
        "Disable",
        "Enable",
        "GetButtonState",
        "GetDisabledFontObject",
        "GetDisabledTexture",
        "GetFontString",
        "GetHighlightFontObject",
        "GetHighlightTexture",
        "GetMotionScriptsWhileDisabled",
        "GetNormalFontObject",
        "GetNormalTexture",
        "GetPushedTextOffset",
        "GetPushedTexture",
        "GetText",
        "GetTextHeight",
        "GetTextWidth",
        "IsEnabled",
        "LockHighlight",
        "RegisterForClicks",
        "SetButtonState",
        "SetDisabledFontObject",
        "SetDisabledTexture",
        "SetFontString",
        "SetFormattedText",
        "SetHighlightFontObject",
        "SetHighlightTexture",
        "SetMotionScriptsWhileDisabled",
        "SetNormalFontObject",
        "SetNormalTexture",
        "SetPushedTextOffset",
        "SetPushedTexture",
        "SetText",
        "UnlockHighlight",
    ] {
        assert!(
            s.eval::<bool>(&format!("return B.{verb} ~= nil")).unwrap(),
            "{verb}"
        );
    }
    for verb in [
        "SetTextColor",
        "GetTextColor",
        "SetHighlightTextColor",
        "SetDisabledTextColor",
        "SetFont",
        "GetFont",
    ] {
        assert!(
            s.eval::<bool>(&format!("return B.{verb} == nil")).unwrap(),
            "{verb}"
        );
    }
}

/// A disabled button runs `OnEnter` and `OnLeave` only with the flag (`0x96fca0`, `0x96fd00`).
#[test]
fn a_disabled_button_runs_its_motion_scripts_with_the_flag() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        n = 0
        b = CreateFrame("Button", "MotionBtn")
        b:SetPoint("BOTTOMLEFT", 100, 100); b:SetWidth(100); b:SetHeight(20)
        b:SetScript("OnEnter", function() n = n + 1 end)
        b:Disable()
    "#,
    )
    .unwrap();
    assert!(!s
        .eval::<bool>("return b:GetMotionScriptsWhileDisabled()")
        .unwrap());
    s.resolve();
    s.mouse_move(150.0, 110.0);
    assert_eq!(s.eval::<i64>("return n").unwrap(), 0);
    s.mouse_move(400.0, 300.0);
    s.run("b:SetMotionScriptsWhileDisabled(1)").unwrap();
    assert!(s
        .eval::<bool>("return b:GetMotionScriptsWhileDisabled()")
        .unwrap());
    s.mouse_move(150.0, 110.0);
    assert_eq!(s.eval::<i64>("return n").unwrap(), 1);
}

/// The offset starts at the constructor's value and takes numbers or a usage error (`0x977f60`).
#[test]
fn the_pushed_offset_round_trips() {
    let s = script();
    s.run(r#"B = CreateFrame("Button", "OffsetBtn")"#).unwrap();
    let (x, y) = s
        .eval::<(f32, f32)>("return B:GetPushedTextOffset()")
        .unwrap();
    assert!(
        (x - 1.024).abs() < 1e-6 && (y + 1.024).abs() < 1e-6,
        "{x} {y}"
    );
    s.run(r#"B:SetPushedTextOffset("2", -3)"#).unwrap();
    assert_eq!(
        s.eval::<(f32, f32)>("return B:GetPushedTextOffset()")
            .unwrap(),
        (2.0, -3.0)
    );
    let err = s.run("B:SetPushedTextOffset(1)").unwrap_err();
    assert!(
        err.to_string()
            .contains("Usage: OffsetBtn:SetPushedTextOffset(x, y)"),
        "{err}"
    );
}

/// A pushed button's label moves by the offset, and a resting one's does not (`0x96f4a0`).
#[test]
fn a_pushed_label_shifts_by_the_offset() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_font_object(
        "PushFont",
        FontObject {
            height: Some(12.0),
            ..Default::default()
        },
    );
    s.run(
        r#"
        b = CreateFrame("Button", "PushBtn")
        b:SetPoint("BOTTOMLEFT", 100, 100); b:SetWidth(100); b:SetHeight(20)
        b:SetNormalFontObject("PushFont")
        b:SetText("Push")
        b:SetPushedTextOffset(4, -2)
    "#,
    )
    .unwrap();
    let label = |s: &mut crate::script::UiScript| {
        s.resolve();
        s.extract()
            .into_iter()
            .find(|q| matches!(&q.content, QuadContent::Text { text: Some(t), .. } if t == "Push"))
            .expect("label quad")
            .rect
            .expect("label rect")
    };
    let rest = label(&mut s);
    s.run(r#"b:SetButtonState("PUSHED")"#).unwrap();
    let pushed = label(&mut s);
    assert_eq!(pushed.left, rest.left + 4.0);
    assert_eq!(pushed.bottom, rest.bottom - 2.0);
    s.run(r#"b:SetButtonState("NORMAL")"#).unwrap();
    assert_eq!(label(&mut s), rest);
}

/// Repeating `Enable`/`Disable` or `Set*Texture` with the same value, or calling read-only Button
/// getters, leaves `visual_epoch` unchanged so a settled frame stays skipped.
#[test]
fn a_settled_button_keeps_visual_epoch_on_no_change_writes_and_reads() {
    let mut s = script();
    s.run(
        r#"
        b = CreateFrame("CheckButton", "EpochBtn")
        b:SetNormalTexture("Interface\\Buttons\\UI-Panel-Button-Up")
        b:SetPushedTexture("Interface\\Buttons\\UI-Panel-Button-Down")
        b:SetHighlightTexture("Interface\\Buttons\\UI-Panel-Button-Highlight")
        b:SetText("OK")
        b:Enable()
    "#,
    )
    .unwrap();
    s.resolve();

    let epoch = s.visual_epoch();
    let held = s.extract();
    s.run(
        r#"
        b:Enable()
        b:SetNormalTexture("Interface\\Buttons\\UI-Panel-Button-Up")
        b:SetPushedTexture("Interface\\Buttons\\UI-Panel-Button-Down")
        b:SetHighlightTexture("Interface\\Buttons\\UI-Panel-Button-Highlight")
        local _ = b:IsEnabled(), b:GetText(), b:GetNormalTexture(), b:GetPushedTextOffset(), b:GetChecked()
    "#,
    )
    .unwrap();
    assert_eq!(
        s.visual_epoch(),
        epoch,
        "no-change button writes and read-only getters must keep visual_epoch put"
    );
    assert!(
        s.extract() == held,
        "a frame the gate skips must extract the held list"
    );

    // A real disable bumps visual_epoch, and a repeat disable does not.
    s.run("b:Disable()").unwrap();
    assert_ne!(s.visual_epoch(), epoch);
    let epoch_disabled = s.visual_epoch();
    s.run("b:Disable()").unwrap();
    assert_eq!(
        s.visual_epoch(),
        epoch_disabled,
        "repeat Disable on a disabled button must keep visual_epoch put"
    );
}

#[test]
fn click_passes_down_to_its_three_scripts_and_defaults_it_false() {
    let s = script();
    s.run(
        r#"
        seen = ""
        local b = CreateFrame("Button", "Downer")
        for _, name in ipairs({ "PreClick", "OnClick", "PostClick" }) do
            b:SetScript(name, function(_, button, down)
                seen = seen .. button .. "=" .. tostring(down) .. ";"
            end)
        end
    "#,
    )
    .unwrap();
    s.run(r#"Downer:Click("LeftButton", true)"#).unwrap();
    assert_eq!(
        s.eval::<String>("return seen").unwrap(),
        "LeftButton=true;".repeat(3)
    );
    // A button that is no string is "LeftButton" (`0x978260`).
    s.run("seen = '' Downer:Click(true)").unwrap();
    assert_eq!(
        s.eval::<String>("return seen").unwrap(),
        "LeftButton=false;".repeat(3)
    );
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn a_buttons_click_never_runs_inside_itself() {
    let s = script();
    s.run(
        r#"
        a_runs, b_runs = 0, 0
        local a = CreateFrame("Button", "SelfA")
        local b = CreateFrame("Button", "SelfB")
        -- Bounded, so a client that re-enters fails here instead of hanging.
        a:SetScript("OnClick", function(self)
            a_runs = a_runs + 1
            if a_runs < 4 then self:Click() SelfB:Click() end
        end)
        b:SetScript("OnClick", function()
            b_runs = b_runs + 1
            if b_runs < 4 then SelfA:Click() end
        end)
        SelfA:Click()
    "#,
    )
    .unwrap();
    assert_eq!(s.eval::<i64>("return a_runs").unwrap(), 1);
    assert_eq!(s.eval::<i64>("return b_runs").unwrap(), 1);
    // The mark is gone afterwards.
    s.run("SelfB:Click()").unwrap();
    assert_eq!(s.eval::<i64>("return a_runs").unwrap(), 2);
    assert_eq!(s.eval::<i64>("return b_runs").unwrap(), 2);
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn a_nested_checkbutton_click_still_flips_the_check() {
    let s = script();
    s.run(
        r#"
        runs = 0
        local cb = CreateFrame("CheckButton", "Nester")
        cb:SetScript("OnClick", function(self)
            runs = runs + 1
            outer = self:GetChecked()
            self:Click()
            inner = self:GetChecked()
        end)
        Nester:Click()
    "#,
    )
    .unwrap();
    assert_eq!(s.eval::<i64>("return runs").unwrap(), 1);
    assert!(s
        .eval::<bool>("return outer == 1 and inner == nil")
        .unwrap());
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn a_click_whose_handler_raised_leaves_the_button_clickable() {
    let s = script();
    s.run(
        r#"
        runs = 0
        local b = CreateFrame("Button", "Raiser")
        b:SetScript("OnClick", function() runs = runs + 1 error("boom") end)
        Raiser:Click()
        Raiser:Click()
    "#,
    )
    .unwrap();
    assert_eq!(s.eval::<i64>("return runs").unwrap(), 2);
}

#[test]
fn a_click_inside_a_double_click_does_nothing() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        clicks, doubles = 0, 0
        local b = CreateFrame("Button", "Doubler")
        b:SetPoint("BOTTOMLEFT", 0, 0); b:SetWidth(100); b:SetHeight(100)
        b:SetScript("OnClick", function() clicks = clicks + 1 end)
        b:SetScript("OnDoubleClick", function(self) doubles = doubles + 1 self:Click() end)
    "#,
    )
    .unwrap();
    s.resolve();
    let click = |s: &mut UiScript| {
        s.mouse_button(50.0, 50.0, "LeftButton", true);
        s.mouse_button(50.0, 50.0, "LeftButton", false);
    };
    click(&mut s);
    click(&mut s);
    // The first release clicked; the `Click()` inside `OnDoubleClick` ran nothing.
    assert_eq!(s.eval::<i64>("return doubles").unwrap(), 1);
    assert_eq!(s.eval::<i64>("return clicks").unwrap(), 1);
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}

#[test]
fn a_checkbutton_disabled_by_its_own_press_keeps_its_check() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        local cb = CreateFrame("CheckButton", "Presser")
        cb:SetPoint("BOTTOMLEFT", 0, 0); cb:SetWidth(100); cb:SetHeight(100)
        cb:RegisterForClicks("LeftButtonDown")
        cb:SetScript("OnMouseDown", function(self) self:Disable() end)
    "#,
    )
    .unwrap();
    s.resolve();
    s.mouse_button(50.0, 50.0, "LeftButton", true);
    assert!(!s.eval::<bool>("return Presser:GetChecked()").unwrap());
    assert!(s.errors().is_empty(), "{:?}", s.errors());
}
