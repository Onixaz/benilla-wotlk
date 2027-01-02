//! Font objects as first-class Lua objects ([`crate::script::font`]), driven as addons drive them:
//! the bare global, the no-argument `CreateFontString`, `CreateFont`.

use super::common::script;
use crate::script::{FontObject, JustifyH, JustifyV, Outline, QuadContent, UiScript};

/// Load a FrameXML fragment through the real loader, asserting it reported no errors.
fn load(s: &UiScript, xml: &str) {
    let doc = crate::framexml::parse(xml).expect("valid FrameXML");
    let report = crate::loader::load(s, &doc, &|_| None);
    assert!(
        report.errors.is_empty(),
        "loader errors: {:?}",
        report.errors
    );
}

/// The resolved `(face, height, colour)` of the one text quad on screen.
fn painted(s: &UiScript, text: &str) -> (Option<String>, Option<f32>, Option<[f32; 4]>) {
    s.extract()
        .into_iter()
        .find_map(|q| match q.content {
            QuadContent::Text {
                text: Some(ref t),
                ref font,
                font_height,
                color,
                ..
            } if t == text => Some((font.clone(), font_height, color)),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no text quad reading {text:?}"))
}

// ── Publication ──

#[test]
fn a_declared_font_is_published_as_a_global_object() {
    let s = script();
    load(
        &s,
        r#"<Ui>
             <Font name="GameFontNormal" font="Fonts\FRIZQT__.TTF" justifyH="LEFT">
               <FontHeight><AbsValue val="12"/></FontHeight>
               <Color r="1" g="0.82" b="0"/>
               <Shadow><Offset><AbsDimension x="1" y="-1"/></Offset><Color r="0" g="0" b="0"/></Shadow>
             </Font>
           </Ui>"#,
    );
    assert_eq!(
        s.eval::<String>("return GameFontNormal:GetObjectType()")
            .unwrap(),
        "Font"
    );
    assert!(s
        .eval::<bool>("return GameFontNormal:IsObjectType('Font')")
        .unwrap());
    assert_eq!(
        s.eval::<String>("return GameFontNormal:GetName()").unwrap(),
        "GameFontNormal"
    );
    // Two reads of the global are one object, which `fs:GetFontObject() == GameFontNormal` needs.
    assert!(s
        .eval::<bool>("return GameFontNormal == GameFontNormal")
        .unwrap());

    assert_eq!(
        s.eval::<(String, f32, String)>("return GameFontNormal:GetFont()")
            .unwrap(),
        ("Fonts\\FRIZQT__.TTF".to_string(), 12.0, String::new())
    );
    let (r, g, b, _) = s
        .eval::<(f32, f32, f32, f32)>("return GameFontNormal:GetTextColor()")
        .unwrap();
    assert_eq!((r, g, b), (1.0, 0.82, 0.0));
    assert_eq!(
        s.eval::<(f32, f32)>("return GameFontNormal:GetShadowOffset()")
            .unwrap(),
        (1.0, -1.0)
    );
    assert_eq!(
        s.eval::<(f32, f32, f32, f32)>("return GameFontNormal:GetShadowColor()")
            .unwrap(),
        (0.0, 0.0, 0.0, 1.0)
    );
    assert_eq!(
        s.eval::<String>("return GameFontNormal:GetJustifyH()")
            .unwrap(),
        "LEFT"
    );
}

/// The header-size read at `Tablet-2.0.lua:289`, verbatim.
#[test]
fn tablet_reads_the_tooltip_header_size_off_the_global() {
    let s = script();
    load(
        &s,
        r#"<Ui>
             <Font name="GameTooltipText" font="Fonts\FRIZQT__.TTF">
               <FontHeight><AbsValue val="12"/></FontHeight>
             </Font>
             <Font name="GameTooltipHeaderText" inherits="GameTooltipText">
               <FontHeight><AbsValue val="14"/></FontHeight>
             </Font>
           </Ui>"#,
    );
    let (header, normal) = s
        .eval::<(f32, f32)>(
            r#"
            local headerSize, normalSize
            if GameTooltipHeaderText then
                _, headerSize = GameTooltipHeaderText:GetFont()
            else
                headerSize = 14
            end
            if GameTooltipText then
                _, normalSize = GameTooltipText:GetFont()
            else
                normalSize = 12
            end
            return headerSize, normalSize
        "#,
        )
        .unwrap();
    assert_eq!((header, normal), (14.0, 12.0));
}

/// `inherits=` is flattened once, at load, where the reference links it live, and the published
/// object carries the flattened values.
#[test]
fn an_inheriting_font_still_flattens_to_the_same_values() {
    let s = script();
    load(
        &s,
        r#"<Ui>
             <Font name="MasterFont" font="Fonts\FRIZQT__.TTF" justifyH="CENTER">
               <FontHeight><AbsValue val="10"/></FontHeight>
               <Color r="1" g="1" b="1"/>
               <Shadow><Offset><AbsDimension x="1" y="-1"/></Offset><Color r="0" g="0" b="0"/></Shadow>
             </Font>
             <Font name="DerivedFont" inherits="MasterFont" outline="NORMAL">
               <FontHeight><AbsValue val="18"/></FontHeight>
             </Font>
           </Ui>"#,
    );
    let derived = s.font_object("DerivedFont").expect("registered");
    assert_eq!(derived.font.as_deref(), Some("Fonts\\FRIZQT__.TTF"));
    assert_eq!(derived.height, Some(18.0));
    assert_eq!(derived.color, Some([1.0, 1.0, 1.0, 1.0]));
    assert_eq!(derived.outline, Outline::Normal);
    assert_eq!(derived.justify_h, Some(JustifyH::Center));
    assert!(derived.shadow.is_some(), "the shadow inherits too");
    assert_eq!(
        s.eval::<(String, f32, String)>("return DerivedFont:GetFont()")
            .unwrap(),
        (
            "Fonts\\FRIZQT__.TTF".to_string(),
            18.0,
            "OUTLINE".to_string()
        )
    );
}

// ── SetFontObject and GetFontObject ──

/// The tooltip build at `Gratuity-2.0.lua:47-59`: it needs a no-argument `CreateFontString`,
/// `SetFontObject` taking the object, and `AddFontStrings`. Its self-owning `SetOwner` raises on
/// 3.3.5a (`0x61ec4a`), so this owns the tooltip to a frame.
#[test]
fn gratuity_builds_its_thirty_line_scan_tooltip() {
    let s = script();
    load(
        &s,
        r#"<Ui>
             <Font name="GameFontNormal" font="Fonts\FRIZQT__.TTF">
               <FontHeight><AbsValue val="12"/></FontHeight>
               <Color r="1" g="0.82" b="0"/>
             </Font>
           </Ui>"#,
    );
    s.run(
        r#"
        vars = { Llines = {}, Rlines = {} }
        local tt = CreateFrame("GameTooltip")
        vars.tooltip = tt
        tt:SetOwner(CreateFrame("Frame"), "ANCHOR_NONE")
        for i = 1, 30 do
            vars.Llines[i], vars.Rlines[i] = tt:CreateFontString(), tt:CreateFontString()
            vars.Llines[i]:SetFontObject(GameFontNormal)
            vars.Rlines[i]:SetFontObject(GameFontNormal)
            tt:AddFontStrings(vars.Llines[i], vars.Rlines[i])
        end
    "#,
    )
    .expect("Gratuity's CreateTooltip must not raise");
    assert!(s.errors().is_empty(), "script errors: {:?}", s.errors());

    assert_eq!(
        s.eval::<(String, f32)>("return vars.Llines[7]:GetFont()")
            .unwrap(),
        ("Fonts\\FRIZQT__.TTF".to_string(), 12.0)
    );
    assert_eq!(
        s.eval::<String>("return vars.Rlines[30]:GetFontObject():GetName()")
            .unwrap(),
        "GameFontNormal"
    );
    // Gratuity's next call: `ClearLines` over the grown line stack.
    s.run("vars.tooltip:ClearLines()").unwrap();
}

#[test]
fn set_font_object_takes_the_object_or_the_name() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_font_object(
        "GameFontHighlightSmall",
        FontObject {
            font: Some("Fonts\\ARIALN.TTF".into()),
            height: Some(11.0),
            color: Some([0.25, 0.5, 0.75, 1.0]),
            outline: Outline::Thick,
            justify_h: None,
            justify_v: None,
            shadow: None,
            spacing: None,
            indented_word_wrap: false,
            non_space_wrap: false,
        },
    );
    s.run(
        r#"
        f = CreateFrame("Frame", "TwoWays")
        f:SetWidth(200); f:SetHeight(40); f:SetPoint("CENTER", 0, 0)
        byObject = f:CreateFontString(nil, "ARTWORK")
        byObject:SetFontObject(GameFontHighlightSmall)
        byObject:SetText("obj")
        byName = f:CreateFontString(nil, "ARTWORK")
        byName:SetFontObject("GameFontHighlightSmall")
        byName:SetText("str")
    "#,
    )
    .unwrap();
    s.resolve();
    assert_eq!(painted(&s, "obj"), painted(&s, "str"));
    assert_eq!(
        painted(&s, "obj"),
        (
            Some("Fonts\\ARIALN.TTF".into()),
            Some(11.0),
            Some([0.25, 0.5, 0.75, 1.0])
        )
    );
    assert!(s
        .eval::<bool>("return byObject:GetFontObject() == byName:GetFontObject()")
        .unwrap());

    // nil, the third form in the reference's usage string (`.rdata`), unlinks the object and leaves
    // the paint.
    s.run("byName:SetFontObject(nil)").unwrap();
    assert!(s
        .eval::<bool>("return byName:GetFontObject() == nil")
        .unwrap());
    s.resolve();
    assert_eq!(
        painted(&s, "str").1,
        Some(11.0),
        "unlinking must not repaint"
    );
    assert!(s.run("byName:SetFontObject(f)").is_err());
    assert!(s.run("byName:SetFontObject('NoSuchFont')").is_err());
}

/// `GetFontObject` returns the object, not a name, which `Dewdrop-2.0.lua:2181` indexes at once.
#[test]
fn dewdrop_recolors_a_row_from_its_own_font_object() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_font_object(
        "GameFontHighlightSmall",
        FontObject {
            font: Some("Fonts\\FRIZQT__.TTF".into()),
            height: Some(10.0),
            color: Some([1.0, 1.0, 1.0, 1.0]),
            outline: Outline::None,
            justify_h: None,
            justify_v: None,
            shadow: None,
            spacing: None,
            indented_word_wrap: false,
            non_space_wrap: false,
        },
    );
    s.run(
        r#"
        f = CreateFrame("Frame", "DdRow")
        f:SetWidth(120); f:SetHeight(16); f:SetPoint("CENTER", 0, 0)
        button = { text = f:CreateFontString(nil, "ARTWORK") }
        button.text:SetFontObject(GameFontHighlightSmall)
        button.text:SetText("row")
        button.text:SetTextColor(button.text:GetFontObject():GetTextColor())
    "#,
    )
    .expect("Dewdrop's row recolor must not raise");
    s.resolve();
    assert_eq!(painted(&s, "row").2, Some([1.0, 1.0, 1.0, 1.0]));
}

// ── Mutability ──

/// A font object is a live link: mutating it repaints every FontString that inherits it, except
/// what a FontString set for itself, whose setter cleared that property's inherit-mask bit.
#[test]
fn mutating_a_font_object_repaints_everything_that_inherits_it() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_font_object(
        "ThemeFont",
        FontObject {
            font: Some("Fonts\\FRIZQT__.TTF".into()),
            height: Some(12.0),
            color: Some([1.0, 1.0, 1.0, 1.0]),
            outline: Outline::None,
            justify_h: None,
            justify_v: None,
            shadow: None,
            spacing: None,
            indented_word_wrap: false,
            non_space_wrap: false,
        },
    );
    s.run(
        r#"
        f = CreateFrame("Frame", "ThemeHost")
        f:SetWidth(200); f:SetHeight(60); f:SetPoint("CENTER", 0, 0)
        a = f:CreateFontString(nil, "ARTWORK"); a:SetFontObject(ThemeFont)
        a:SetText("inherited")
        b = f:CreateFontString(nil, "ARTWORK"); b:SetFontObject(ThemeFont)
        b:SetText("overridden")
        b:SetTextColor(1, 0, 0)
    "#,
    )
    .unwrap();
    s.resolve();
    assert_eq!(painted(&s, "inherited").1, Some(12.0));
    assert_eq!(painted(&s, "overridden").2, Some([1.0, 0.0, 0.0, 1.0]));

    s.run(
        r#"
        ThemeFont:SetFont("Fonts\\MORPHEUS.TTF", 20)
        ThemeFont:SetTextColor(0, 1, 0)
    "#,
    )
    .unwrap();
    s.resolve();

    assert_eq!(
        painted(&s, "inherited"),
        (
            Some("Fonts\\MORPHEUS.TTF".into()),
            Some(20.0),
            Some([0.0, 1.0, 0.0, 1.0])
        )
    );
    assert_eq!(
        painted(&s, "overridden").0,
        Some("Fonts\\MORPHEUS.TTF".into())
    );
    assert_eq!(painted(&s, "overridden").1, Some(20.0));
    assert_eq!(
        painted(&s, "overridden").2,
        Some([1.0, 0.0, 0.0, 1.0]),
        "an explicitly-set property must survive a font-object mutation"
    );

    // Severance survives a re-point: the local setter clears the reference's inheritMask bit
    // (`+0x2c`, FontString `+0xd4`) and nothing restores it.
    s.run("b:SetFontObject(ThemeFont)").unwrap();
    s.resolve();
    assert_eq!(
        painted(&s, "overridden").2,
        Some([1.0, 0.0, 0.0, 1.0]),
        "a re-point must not restore inheritance of a severed property"
    );
    // Dewdrop re-reads the colour off the object every refresh (`Dewdrop-2.0.lua:2181`).
    s.run("b:SetTextColor(b:GetFontObject():GetTextColor())")
        .unwrap();
    s.resolve();
    assert_eq!(painted(&s, "overridden").2, Some([0.0, 1.0, 0.0, 1.0]));
}

#[test]
fn propagation_is_scoped_to_the_object_that_changed() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    for (name, face) in [("FontOne", "Fonts\\ONE.TTF"), ("FontTwo", "Fonts\\TWO.TTF")] {
        s.register_font_object(
            name,
            FontObject {
                font: Some(face.into()),
                height: Some(12.0),
                color: Some([1.0, 1.0, 1.0, 1.0]),
                ..FontObject::default()
            },
        );
    }
    s.run(
        r#"
        f = CreateFrame("Frame", "ScopeHost")
        f:SetWidth(200); f:SetHeight(60); f:SetPoint("CENTER", 0, 0)
        one = f:CreateFontString(nil, "ARTWORK"); one:SetFontObject(FontOne); one:SetText("one")
        two = f:CreateFontString(nil, "ARTWORK"); two:SetFontObject(FontTwo); two:SetText("two")
        FontOne:SetFont("Fonts\\CHANGED.TTF", 30)
    "#,
    )
    .unwrap();
    s.resolve();
    assert_eq!(painted(&s, "one").0, Some("Fonts\\CHANGED.TTF".into()));
    assert_eq!(painted(&s, "two").0, Some("Fonts\\TWO.TTF".into()));
    assert_eq!(painted(&s, "two").1, Some(12.0));
}

// ── CreateFont ──

/// `_Nameplates.lua:149`, `:129` and `:212`, then `!OmniCC/main.lua:40-41`: the name is published
/// even when the return is dropped, and `SetFont`'s return says whether the face loaded.
#[test]
fn create_font_mints_publishes_and_paints() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        Nameplate = { Font = CreateFont("_NameplatesNameplateFont") }
        Nameplate.Font:SetFont("Fonts\\SKURRI.TTF", 10)
        Nameplate.Font:SetTextColor(0, 0.5, 1)

        f = CreateFrame("Frame", "PlateHost")
        f:SetWidth(120); f:SetHeight(20); f:SetPoint("CENTER", 0, 0)
        Name = f:CreateFontString(nil, "ARTWORK")
        Name:SetFontObject(Nameplate.Font)
        Name:SetText("plate")
    "#,
    )
    .expect("_Nameplates' font setup must not raise");
    s.resolve();
    assert_eq!(
        painted(&s, "plate"),
        (
            Some("Fonts\\SKURRI.TTF".into()),
            Some(10.0),
            Some([0.0, 0.5, 1.0, 1.0])
        )
    );

    assert!(s
        .eval::<bool>("return _NameplatesNameplateFont == Nameplate.Font")
        .unwrap());
    assert_eq!(
        s.eval::<String>("return _NameplatesNameplateFont:GetObjectType()")
            .unwrap(),
        "Font"
    );

    // `!OmniCC/main.lua:40-41`: create, drop the return, then branch on the global's `SetFont`.
    let reverted = s
        .eval::<bool>(
            r#"
            local reverted = false
            if not OmniCCFont then
                CreateFont("OmniCCFont")
                if not OmniCCFont:SetFont("", 20) then
                    reverted = true
                    OmniCCFont:SetFont("Fonts\\FRIZQT__.TTF", 20)
                end
            end
            return reverted
        "#,
        )
        .unwrap();
    assert!(reverted, "SetFont must report an unusable path as false");
    assert_eq!(
        s.eval::<(String, f32, String)>("return OmniCCFont:GetFont()")
            .unwrap(),
        ("Fonts\\FRIZQT__.TTF".to_string(), 20.0, String::new())
    );

    // A name that already names a font object returns that object unchanged.
    s.run("again = CreateFont('_NameplatesNameplateFont')")
        .unwrap();
    assert!(s.eval::<bool>("return again == Nameplate.Font").unwrap());
    assert_eq!(
        s.eval::<(String, f32, String)>("return again:GetFont()")
            .unwrap(),
        ("Fonts\\SKURRI.TTF".to_string(), 10.0, String::new())
    );

    // A nameless `CreateFont` raises; the empty name passes the reference's `lua_isstring` gate.
    assert!(s.run("CreateFont()").is_err());
    s.run("CreateFont('')").unwrap();
}

/// The sequence at `FonzAppraiser/mods/gui/gui.lua:27-30`.
#[test]
fn fonz_appraiser_copies_a_shipped_object_then_overrides_the_face() {
    let s = script();
    s.register_font_object(
        "GameFontHighlightSmall",
        FontObject {
            font: Some("Fonts\\FRIZQT__.TTF".into()),
            height: Some(10.0),
            color: Some([1.0, 1.0, 1.0, 1.0]),
            outline: Outline::None,
            justify_h: Some(JustifyH::Right),
            justify_v: None,
            shadow: None,
            spacing: None,
            indented_word_wrap: false,
            non_space_wrap: false,
        },
    );
    s.run(
        r#"
        small_number_font = CreateFont("FonzAppraiser_NumberFontNormalSmall")
        small_number_font:CopyFontObject(GameFontHighlightSmall)
        small_number_font:SetFont("Fonts\\ARIALN.TTF", 12)
    "#,
    )
    .expect("FonzAppraiser's font setup must not raise");
    assert_eq!(
        s.eval::<(String, f32, String)>("return small_number_font:GetFont()")
            .unwrap(),
        ("Fonts\\ARIALN.TTF".to_string(), 12.0, String::new())
    );
    assert_eq!(
        s.eval::<(f32, f32, f32, f32)>("return small_number_font:GetTextColor()")
            .unwrap(),
        (1.0, 1.0, 1.0, 1.0)
    );
    assert_eq!(
        s.eval::<String>("return small_number_font:GetJustifyH()")
            .unwrap(),
        "RIGHT"
    );
    assert_eq!(
        s.eval::<(String, f32, String)>("return GameFontHighlightSmall:GetFont()")
            .unwrap(),
        ("Fonts\\FRIZQT__.TTF".to_string(), 10.0, String::new())
    );
}

/// A button's state fonts take the object or the name; they are stored as names and re-resolved at
/// every extract, so a later mutation of the object reaches the label.
#[test]
fn button_state_fonts_take_the_object_and_follow_its_mutation() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_font_object(
        "GameFontNormal",
        FontObject {
            font: Some("Fonts\\FRIZQT__.TTF".into()),
            height: Some(12.0),
            color: Some([1.0, 0.82, 0.0, 1.0]),
            ..FontObject::default()
        },
    );
    s.run(
        r#"
        b = CreateFrame("Button", "StateFontButton")
        b:SetWidth(80); b:SetHeight(22); b:SetPoint("CENTER", 0, 0)
        b:SetText("go")
        b:SetNormalFontObject(GameFontNormal)
    "#,
    )
    .expect("the object form must be accepted");
    s.resolve();
    assert_eq!(painted(&s, "go").1, Some(12.0));

    s.run("GameFontNormal:SetFont('Fonts\\\\MORPHEUS.TTF', 22)")
        .unwrap();
    s.resolve();
    assert_eq!(
        painted(&s, "go"),
        (
            Some("Fonts\\MORPHEUS.TTF".into()),
            Some(22.0),
            Some([1.0, 0.82, 0.0, 1.0])
        )
    );

    s.run("b:SetHighlightFontObject('GameFontNormal')").unwrap();
}

/// The reference gates every merge on the source's has-a-value mask, and a fresh `CreateFont`
/// object's mask is 0, so the FontString keeps what it had.
#[test]
fn an_empty_font_object_copies_nothing_onto_a_fontstring() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_font_object(
        "DressedFont",
        FontObject {
            font: Some("Fonts\\FRIZQT__.TTF".into()),
            height: Some(14.0),
            color: Some([0.2, 0.4, 0.6, 1.0]),
            ..FontObject::default()
        },
    );
    s.run(
        r#"
        f = CreateFrame("Frame", "EmptyFontHost")
        f:SetWidth(120); f:SetHeight(20); f:SetPoint("CENTER", 0, 0)
        fs = f:CreateFontString(nil, "ARTWORK")
        fs:SetFontObject(DressedFont)
        fs:SetText("keep")
        blank = CreateFont("ABlankFont")
        fs:SetFontObject(blank)
    "#,
    )
    .unwrap();
    s.resolve();
    assert_eq!(
        painted(&s, "keep"),
        (
            Some("Fonts\\FRIZQT__.TTF".into()),
            Some(14.0),
            Some([0.2, 0.4, 0.6, 1.0])
        ),
        "an unset property must copy nothing, not blank the region"
    );
    // The link still moves: once the blank font is dressed, the string follows it.
    assert_eq!(
        s.eval::<String>("return fs:GetFontObject():GetName()")
            .unwrap(),
        "ABlankFont"
    );
    s.run("blank:SetFont('Fonts\\\\MORPHEUS.TTF', 22)").unwrap();
    s.resolve();
    assert_eq!(painted(&s, "keep").0, Some("Fonts\\MORPHEUS.TTF".into()));
}

/// The reference's return shape, not a boolean; `!OmniCC/main.lua:41` branches on it.
#[test]
fn set_font_returns_one_or_nil() {
    let s = script();
    s.run("f = CreateFont('ReturnShapeFont')").unwrap();
    assert_eq!(
        s.eval::<f32>("return f:SetFont('Fonts\\\\FRIZQT__.TTF', 12)")
            .unwrap(),
        1.0
    );
    assert!(s.eval::<bool>("return f:SetFont('', 12) == nil").unwrap());
}

/// The justify tokens are one reference table (`.rdata`) matched whole and case-blind; a FontString
/// and a `<Font>` object answer alike.
#[test]
fn both_tables_speak_one_justify_law() {
    let s = script();
    s.run(
        "seam = CreateFrame('Frame', 'SeamFrame')\n\
         fs = seam:CreateFontString()\n\
         fo = CreateFont('SeamFont')",
    )
    .unwrap();

    for obj in ["fs", "fo"] {
        // The reference's constructor default `0x212`, CENTER | MIDDLE | 0x200, read per axis.
        let h = s
            .eval::<String>(&format!("return {obj}:GetJustifyH()"))
            .unwrap();
        let v = s
            .eval::<String>(&format!("return {obj}:GetJustifyV()"))
            .unwrap();
        assert_eq!((obj, h.as_str()), (obj, "CENTER"));
        assert_eq!((obj, v.as_str()), (obj, "MIDDLE"));

        // Every token round trips, and the match is case-insensitive.
        for (set, get, tokens) in [
            ("SetJustifyH", "GetJustifyH", ["LEFT", "CENTER", "RIGHT"]),
            ("SetJustifyV", "GetJustifyV", ["TOP", "MIDDLE", "BOTTOM"]),
        ] {
            for t in tokens {
                s.run(&format!("{obj}:{set}('{}')", t.to_lowercase()))
                    .unwrap();
                let got = s.eval::<String>(&format!("return {obj}:{get}()")).unwrap();
                assert_eq!(got, t, "{obj}:{set} then {get}");
            }
        }

        // A non-token raises the reference's usage string rather than coercing to CENTER.
        for verb in ["SetJustifyH", "SetJustifyV"] {
            let err = s
                .run(&format!("{obj}:{verb}('MIDDLE_LEFT')"))
                .expect_err("a string outside the six-entry table must raise");
            let err = format!("{err}");
            assert!(
                err.contains("Usage:") && err.contains(verb),
                "{obj}:{verb} raised {err:?}"
            );
        }

        // The match is whole-string: a trailing space is a miss.
        assert!(
            s.run(&format!("{obj}:SetJustifyH('LEFT ')")).is_err(),
            "{obj}:SetJustifyH must not trim its argument"
        );

        // A cross-axis token is in the table and raises nothing. The reference then clears the
        // axis; the FontString does too, the `<Font>` object leaves it as it was.
        s.run(&format!("{obj}:SetJustifyH('TOP')")).unwrap();
        s.run(&format!("{obj}:SetJustifyV('LEFT')")).unwrap();
    }
}

/// `SetFont` is one routine behind three entries, Font, FontString and EditBox; a bad argument
/// raises its usage string.
#[test]
fn set_font_is_one_routine_on_both_tables() {
    let s = script();
    s.run("seam = CreateFrame('Frame', 'SetFontSeamFrame')\nfs = seam:CreateFontString()\nfo = CreateFont('SetFontSeamFont')")
        .unwrap();

    for obj in ["fs", "fo"] {
        let n = s
            .eval::<f32>(&format!(
                "return {obj}:SetFont('Fonts\\\\FRIZQT__.TTF', 12)"
            ))
            .unwrap();
        assert_eq!(n, 1.0, "{obj}:SetFont success");
        assert!(
            s.eval::<bool>(&format!(
                "return {obj}:SetFont('Fonts\\\\FRIZQT__.TTF', 12) == 1"
            ))
            .unwrap(),
            "{obj}:SetFont must answer the number 1, not true"
        );

        // An empty path is a load failure: nil, and nothing raised.
        assert!(
            s.eval::<bool>(&format!("return {obj}:SetFont('', 12) == nil"))
                .unwrap(),
            "{obj}:SetFont('') must answer nil"
        );

        // A missing or non-string path, or a missing height, is an argument error and raises.
        for bad in ["", "'Fonts\\\\FRIZQT__.TTF'", "nil, 12", "{}, 12"] {
            let err = s
                .run(&format!("{obj}:SetFont({bad})"))
                .expect_err("a bad SetFont argument must raise, not answer nil");
            assert!(
                format!("{err}").contains("Usage:") && format!("{err}").contains("SetFont"),
                "{obj}:SetFont({bad}) raised {err}"
            );
        }

        // Both `lua_isstring` and `lua_isnumber` coerce, so either accepts a numeric string.
        assert!(
            s.eval::<bool>(&format!(
                "return {obj}:SetFont('Fonts\\\\FRIZQT__.TTF', '14') == 1"
            ))
            .unwrap(),
            "{obj}:SetFont must accept a numeric string height"
        );
    }
}

/// `SetJustifyH("TOP")` parses (`0x08`), sets nothing in the axis mask `0x07` and raises nothing;
/// `GetJustifyH` then answers `"UNKNOWN"` (`.data`), yet the ui-to-gx translator pre-sets each axis
/// to 1, so the text still draws centred, not LEFT.
#[test]
fn a_cross_axis_token_erases_the_axis_but_still_draws_centred() {
    let mut s = script();
    s.run(
        "f = CreateFrame('Frame', 'ClearAxisFrame')\n\
         f:SetWidth(200) f:SetHeight(40) f:SetPoint('CENTER', 0, 0)\n\
         fs = f:CreateFontString()\n\
         fs:SetFont('Fonts/FRIZQT__.TTF', 12)\n\
         fs:SetAllPoints(f)\n\
         fs:SetText('erased')",
    )
    .unwrap();

    // A real token first, so the erase below is not a no-op.
    s.run("fs:SetJustifyH('LEFT') fs:SetJustifyV('TOP')")
        .unwrap();
    assert_eq!(s.eval::<String>("return fs:GetJustifyH()").unwrap(), "LEFT");
    assert_eq!(s.eval::<String>("return fs:GetJustifyV()").unwrap(), "TOP");

    // Each setter gets the other axis's token: it clears its own axis and raises nothing.
    s.run("fs:SetJustifyH('TOP')").unwrap();
    s.run("fs:SetJustifyV('CENTER')").unwrap();
    assert_eq!(
        s.eval::<String>("return fs:GetJustifyH()").unwrap(),
        "UNKNOWN",
        "a cleared axis reads UNKNOWN, not the value it used to hold"
    );
    assert_eq!(
        s.eval::<String>("return fs:GetJustifyV()").unwrap(),
        "UNKNOWN"
    );

    s.resolve();
    let (h, v) = s
        .extract()
        .into_iter()
        .find_map(|q| match q.content {
            QuadContent::Text {
                text: Some(ref t),
                justify_h,
                justify_v,
                ..
            } if t == "erased" => Some((justify_h, justify_v)),
            _ => None,
        })
        .expect("the erased string draws");
    assert_eq!(
        (h, v),
        (JustifyH::Center, JustifyV::Middle),
        "a cleared axis draws CENTER/MIDDLE — the gx translator's pre-set 1, NOT LEFT/TOP"
    );
}

/// The shared font block is on six tables: FontString, Font, EditBox, MessageFrame,
/// ScrollingMessageFrame and SimpleHTML, not Button. A message frame with no `<FontString>` draws
/// LEFT, and creating its style region (CENTER by default) must keep it LEFT.
#[test]
fn the_font_block_reaches_both_message_frame_tables() {
    let mut s = script();
    s.run(
        "fo = CreateFont('MsgBlockFont')\n\
         fo:SetFont('Fonts\\\\FRIZQT__.TTF', 14)\n\
         mf = CreateFrame('MessageFrame', 'MsgBlockPlain')\n\
         mf:SetWidth(300) mf:SetHeight(80) mf:SetPoint('CENTER', 0, 0)\n\
         smf = CreateFrame('ScrollingMessageFrame', 'MsgBlockScroll')\n\
         smf:SetWidth(300) smf:SetHeight(80) smf:SetPoint('TOPLEFT', 0, 0)",
    )
    .unwrap();

    for obj in ["mf", "smf"] {
        s.run(&format!("{obj}:SetFontObject(fo)")).unwrap();
        assert_eq!(
            s.eval::<String>(&format!("return {obj}:GetFontObject():GetName()"))
                .unwrap(),
            "MsgBlockFont",
            "{obj}:GetFontObject must answer the OBJECT it was given"
        );
        // The shared `SetFont` contract.
        assert!(
            s.eval::<bool>(&format!(
                "return {obj}:SetFont('Fonts\\\\MORPHEUS.TTF', 16) == 1"
            ))
            .unwrap(),
            "{obj}:SetFont answers the number 1"
        );
        let (_, height, _) = s
            .eval::<(mlua::Value, f32, String)>(&format!("return {obj}:GetFont()"))
            .unwrap();
        assert_eq!(height, 16.0, "{obj}:GetFont reads back what SetFont wrote");
        // The four-value getters return four values on all six tables.
        assert_eq!(s.arity(&format!("{obj}:GetShadowColor()")).unwrap(), 4);
    }

    s.run("mf:AddMessage('flush left please')").unwrap();
    s.resolve();
    let j = s
        .extract()
        .into_iter()
        .find_map(|q| match q.content {
            QuadContent::Text {
                text: Some(ref t),
                justify_h,
                ..
            } if t == "flush left please" => Some(justify_h),
            _ => None,
        })
        .expect("the message draws");
    assert_eq!(
        j,
        JustifyH::Left,
        "creating the style region must not re-justify the frame to the FontString default"
    );
}

/// The third argument is looked up as a font object first, and as a template only on a miss.
#[test]
fn create_font_string_applies_the_font_object_named_by_its_third_argument() {
    let s = script();
    load(
        &s,
        r#"<Ui>
             <Font name="GameFontNormalSmall" font="Fonts\FRIZQT__.TTF">
               <FontHeight><AbsValue val="12"/></FontHeight>
               <Color r="1" g="0.82" b="0"/>
             </Font>
             <Frame name="Host"/>
           </Ui>"#,
    );

    // The call at `_LazyPig/LazyPigMenu.lua:88`.
    s.run(r#"FS = Host:CreateFontString(nil, "ARTWORK", "GameFontNormalSmall")"#)
        .expect("the font-object form must be accepted");
    let (face, height, _flags) = s
        .eval::<(String, f32, String)>("return FS:GetFont()")
        .expect("the region must carry the font object's face and height");
    assert_eq!(face, "Fonts\\FRIZQT__.TTF");
    assert_eq!(height, 12.0);

    // A name in neither registry raises (`luaL_error`), as an unknown `CreateFrame` template does.
    let err = s
        .run(r#"Bad = Host:CreateFontString(nil, "ARTWORK", "NoSuchFontOrTemplate")"#)
        .expect_err("a name in neither registry must raise");
    assert!(
        err.to_string().contains("NoSuchFontOrTemplate"),
        "the raise must name what was looked up: {err}"
    );

    // `CreateTexture` takes the same third argument through the same resolver.
    s.run(r#"TX = Host:CreateTexture(nil, "OVERLAY")"#)
        .expect("the two-argument form still works");
}

/// The reference answers 1 or nil, nil when the font factory finds no readable file; with no host
/// probe, any non-empty path answers 1.
#[test]
fn set_font_answers_the_hosts_load_verdict_when_there_is_a_host() {
    let mut s = script();
    s.run("FS = CreateFrame('Frame'):CreateFontString()")
        .unwrap();

    // No probe: any non-empty path is 1, an empty one is nil.
    assert!(s
        .eval::<bool>(r"return FS:SetFont('Interface\\Addons\\Nope\\Fonts\\x.ttf', 12) == 1")
        .unwrap());
    assert!(s.eval::<bool>("return FS:SetFont('', 12) == nil").unwrap());

    // With a probe the store decides, and a refused face is not adopted.
    s.set_font_probe(Box::new(|path| {
        path.eq_ignore_ascii_case("interface\\addons\\msbt\\fonts\\porky.ttf")
            || path.eq_ignore_ascii_case("fonts\\frizqt__.ttf")
    }));
    assert!(s
        .eval::<bool>(r"return FS:SetFont('Fonts\\FRIZQT__.TTF', 12) == 1")
        .unwrap());
    assert!(
        s.eval::<bool>(r"return FS:SetFont('Interface\\AddOns\\MSBT\\Fonts\\porky.ttf', 18) == 1")
            .unwrap(),
        "an addon's own face, spelled in its own case, must load"
    );
    assert!(
        s.eval::<bool>(r"return FS:SetFont('Interface\\AddOns\\MSBT\\Fonts\\gone.ttf', 18) == nil")
            .unwrap(),
        "a path the store does not hold is the reference's falsey load failure"
    );
    let (face, height, _) = s
        .eval::<(String, f32, String)>("return FS:GetFont()")
        .unwrap();
    assert_eq!(
        face, "Interface\\AddOns\\MSBT\\Fonts\\porky.ttf",
        "the refused face must not replace the one that loaded"
    );
    assert_eq!(height, 18.0, "…while the height, which never fails, is set");
}

/// MSBT's per-event sequence over the stock `MasterFont` (`Fonts.xml:55`, a `<Shadow>` only): its
/// own face, size, outline, colour and fade reach the quad, and the shadow is inherited.
#[test]
fn msbt_paints_its_own_face_size_outline_and_fade_over_the_font_object_it_inherits() {
    let mut s = script();
    s.set_screen_size(1600.0, 900.0);
    load(
        &s,
        r#"<Ui>
             <Font name="MasterFont" virtual="true">
               <Shadow><Offset><AbsDimension x="1" y="-1"/></Offset><Color r="0" g="0" b="0"/></Shadow>
             </Font>
             <Frame name="MSBTFrameIncoming" parent="UIParent">
               <Size><AbsDimension x="24" y="24"/></Size>
               <Anchors><Anchor point="BOTTOM" relativePoint="CENTER" relativeTo="UIParent"/></Anchors>
               <Layers><Layer level="ARTWORK">
                 <FontString name="$parentText1" inherits="MasterFont">
                   <Anchors><Anchor point="BOTTOMRIGHT"/></Anchors>
                 </FontString>
               </Layer></Layers>
             </Frame>
           </Ui>"#,
    );
    s.run(
        r#"
        local fs = getglobal("MSBTFrameIncomingText1")
        fs:ClearAllPoints()
        fs:SetFont("Interface\\Addons\\MikScrollingBattleText\\Fonts\\porky.ttf", 18, "OUTLINE")
        fs:SetTextColor(1, 1, 1)
        fs:SetText("-64")
        fs:SetAlpha(0.5)
        fs:SetPoint("BOTTOMRIGHT", 0, 0)
    "#,
    )
    .unwrap();
    s.resolve();
    let q = s
        .extract()
        .into_iter()
        .find(|q| matches!(&q.content, QuadContent::Text { text: Some(t), .. } if t == "-64"))
        .expect("MSBT's text quad");
    assert_eq!(
        q.alpha, 1.0,
        "the fade is the colour's alpha (`0x48d030`), not the quad's"
    );
    match q.content {
        QuadContent::Text {
            ref font,
            font_height,
            outline,
            color,
            shadow,
            ..
        } => {
            assert_eq!(
                font.as_deref(),
                Some("Interface\\Addons\\MikScrollingBattleText\\Fonts\\porky.ttf"),
                "the addon's own face, not the fallback"
            );
            assert_eq!(font_height, Some(18.0), "the profile's master size");
            assert_eq!(outline, Outline::Normal, "its OUTLINE flag");
            assert_eq!(
                color,
                Some([1.0, 1.0, 1.0, 0.5]),
                "the scroll animation's fade"
            );
            assert!(
                shadow.is_some(),
                "MasterFont's <Shadow> is the one axis the string never set, so it inherits"
            );
        }
        ref other => panic!("expected a Text quad, got {other:?}"),
    }
    assert_eq!(
        s.eval::<(String, f32, String)>("return MSBTFrameIncomingText1:GetFont()")
            .unwrap(),
        (
            "Interface\\Addons\\MikScrollingBattleText\\Fonts\\porky.ttf".to_string(),
            18.0,
            "OUTLINE".to_string()
        )
    );
}

/// Line spacing (`0x48dd00`, `0x4a3f90`): a FontString inherits its font object's gap until it
/// sets its own, clamped at 0; the gap reaches the draw and the host's measure request.
#[test]
fn spacing_inherits_from_the_font_object_until_set() {
    let mut s = script();
    load(
        &s,
        r#"<Ui><Font name="GapFont" font="Fonts\FRIZQT__.TTF" spacing="3"><FontHeight><AbsValue val="12"/></FontHeight></Font>
           <Frame name="GapHost"><Size x="100" y="100"/><Anchors><Anchor point="CENTER"/></Anchors>
             <Layers><Layer><FontString name="GapText" inherits="GapFont" text="a"/>
               <FontString name="OwnGap" inherits="GapFont" spacing="1" text="b"/></Layer></Layers>
           </Frame></Ui>"#,
    );
    s.run(
        r#"
        assert(GapFont:GetSpacing() == 3 and GapText:GetSpacing() == 3, "inherited")
        assert(OwnGap:GetSpacing() == 1, "its own attribute wins")
        GapFont:SetSpacing(5)
        assert(GapText:GetSpacing() == 5 and OwnGap:GetSpacing() == 1, "the live link")
        GapText:SetSpacing(-2)
        assert(GapText:GetSpacing() == 0, "clamped at zero")
        GapFont:SetSpacing(7)
        assert(GapText:GetSpacing() == 0, "a set gap no longer inherits")
        "#,
    )
    .unwrap();
    for (call, want) in [
        ("GapText:SetSpacing()", "Usage: GapText:SetSpacing(spacing)"),
        (
            "GapFont:SetSpacing('x')",
            "Usage: GapFont:SetSpacing(spacing)",
        ),
    ] {
        let err = s.run(call).unwrap_err().to_string();
        assert!(err.contains(want), "{call}: {err}");
    }
    s.run("OwnGap:SetSpacing(4)").unwrap();
    s.resolve();
    let gap = s.extract().into_iter().find_map(|q| match q.content {
        QuadContent::Text {
            text: Some(ref t),
            spacing,
            ..
        } if t == "b" => Some(spacing),
        _ => None,
    });
    assert_eq!(gap, Some(4.0));
    let asked = s
        .fontstrings_needing_measure()
        .into_iter()
        .find(|r| r.text == "b")
        .map(|r| r.spacing);
    assert_eq!(asked, Some(4.0));
}

/// `FontString:SetText`/`SetFormattedText` raise `<name>:<verb>(): Font not set` on a string with no
/// font handle (`0x48d7ae`, `0x48d838`) and store nothing; a font object, a template, `SetFont` or a
/// button's state font gives it one, and XML `text=` is the loader's store, unchecked.
#[test]
fn set_text_raises_font_not_set_on_a_fontless_string() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.register_font_object(
        "GameFontNormal",
        FontObject {
            font: Some("Fonts\\FRIZQT__.TTF".into()),
            height: Some(12.0),
            ..FontObject::default()
        },
    );
    load(
        &s,
        r#"<Ui><Frame name="NoFontHost"><Size x="100" y="100"/><Anchors><Anchor point="CENTER"/></Anchors>
             <Layers><Layer><FontString name="XmlNoFont" text="from xml"/></Layer></Layers>
           </Frame></Ui>"#,
    );
    s.run(
        r#"
        named = NoFontHost:CreateFontString("NamedNoFont")
        unnamed = NoFontHost:CreateFontString()
        "#,
    )
    .unwrap();
    for (call, want) in [
        ("named:SetText('x')", "NamedNoFont:SetText(): Font not set"),
        (
            "named:SetFormattedText('%d', 1)",
            "NamedNoFont:SetFormattedText(): Font not set",
        ),
        ("unnamed:SetText('x')", "<unnamed>:SetText(): Font not set"),
        // A face with no height makes no handle either.
        (
            "named:SetFont('Fonts\\\\FRIZQT__.TTF', 0); named:SetText('x')",
            "NamedNoFont:SetText(): Font not set",
        ),
    ] {
        let err = s.run(call).unwrap_err().to_string();
        assert!(err.contains(want), "{call}: {err}");
    }
    s.run(
        r#"
        assert(named:GetText() == nil, "a raise stores nothing")
        assert(XmlNoFont:GetText() == "from xml", "the loader's text= is unchecked")
        named:SetFont("Fonts\\FRIZQT__.TTF", 12); named:SetText("set font")
        assert(named:GetText() == "set font")
        unnamed:SetFontObject(GameFontNormal); unnamed:SetFormattedText("%s", "object")
        assert(unnamed:GetText() == "object")
        local t = NoFontHost:CreateFontString(nil, "OVERLAY", "GameFontNormal")
        t:SetText("template")
        b = CreateFrame("Button", "FontedButton", NoFontHost)
        b:SetNormalFontObject(GameFontNormal)
        b:SetText("label")
        b:GetFontString():SetText("label again")
        bare = CreateFrame("Button", "BareButton", NoFontHost)
        bare:SetText("button text never raises")
        "#,
    )
    .unwrap();
}

/// A font engine whose glyphs are each 6 wide and 12 tall.
struct SixWide;

impl crate::script::TextMeasure for SixWide {
    fn measure(&mut self, req: &crate::script::MeasureRequest) -> (f32, f32, f32) {
        let w = req.text.chars().count() as f32 * 6.0;
        (w, 12.0, w)
    }
}

/// `Button:GetTextWidth` (`0x9780d0`) is the label's `GetWidth` (`0x483f30`): the declared width
/// when the label has one, else the measured string's; 0 with no label.
#[test]
fn button_text_width_is_the_labels_width() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.set_text_measurer(Box::new(SixWide));
    s.register_font_object(
        "GameFontNormal",
        FontObject {
            font: Some("Fonts\\FRIZQT__.TTF".into()),
            height: Some(12.0),
            ..FontObject::default()
        },
    );
    s.run(
        r#"
        local b = CreateFrame("Button", "WidthButton", UIParent)
        assert(b:GetTextWidth() == 0, "no label")
        b:SetNormalFontObject(GameFontNormal)
        b:SetText("Randomize")
        assert(b:GetTextWidth() == 54, "nine glyphs: " .. b:GetTextWidth())
        b:GetFontString():SetWidth(80)
        assert(b:GetTextWidth() == 80, "the declared width")
        "#,
    )
    .unwrap();
}

/// The text widgets' `SetSpacing`/`GetSpacing` (EditBox `0x9756d0`, MessageFrame `0x974140`,
/// ScrollingMessageFrame `0x972c20`) set their font's gap, unclamped, with the widget's Usage.
#[test]
fn text_widgets_set_and_get_their_fonts_spacing() {
    let s = script();
    s.run(
        r#"
        for _, kind in ipairs({"EditBox", "MessageFrame", "ScrollingMessageFrame"}) do
            local f = CreateFrame(kind, "Gap" .. kind)
            assert(f:GetSpacing() == 0, kind .. " starts at 0")
            f:SetSpacing(3)
            assert(f:GetSpacing() == 3, kind .. " holds its gap")
            f:SetSpacing("-1")
            assert(f:GetSpacing() == -1, kind .. " is not clamped")
        end
        "#,
    )
    .unwrap();
    for (call, want) in [
        (
            "GapEditBox:SetSpacing()",
            "Usage: GapEditBox:SetSpacing(spacing)",
        ),
        (
            "GapScrollingMessageFrame:SetSpacing({})",
            "Usage: GapScrollingMessageFrame:SetSpacing(spacing)",
        ),
        (
            "CreateFrame('MessageFrame'):SetSpacing()",
            "Usage: <unnamed>:SetSpacing(spacing)",
        ),
    ] {
        let err = s.run(call).unwrap_err().to_string();
        assert!(err.contains(want), "{call}: {err}");
    }
}

/// A scrolling frame's messages step `height + spacing`: each one is a block one spacing from the
/// next (the message scroll, `0x969fa0`), and its wrapped lines draw at the same gap.
#[test]
fn message_lines_step_the_font_height_plus_spacing() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        local f = CreateFrame("ScrollingMessageFrame", "GapChat", UIParent)
        f:SetWidth(200); f:SetHeight(100); f:SetPoint("CENTER", 0, 0)
        f:SetFont("Fonts\\FRIZQT__.TTF", 10)
        f:SetSpacing(4)
        f:AddMessage("older")
        f:AddMessage("newer")
        "#,
    )
    .unwrap();
    s.resolve();
    let rects: Vec<(String, f32, f32, f32)> = s
        .extract()
        .into_iter()
        .filter_map(|q| match q.content {
            QuadContent::Text {
                text: Some(ref t),
                spacing,
                ..
            } if t == "older" || t == "newer" => {
                let r = q.rect.expect("a message band has a rect");
                Some((t.clone(), r.bottom, r.top, spacing))
            }
            _ => None,
        })
        .collect();
    let band = |name: &str| {
        rects
            .iter()
            .find(|r| r.0 == name)
            .unwrap_or_else(|| panic!("no {name} band in {rects:?}"))
    };
    let (newer, older) = (band("newer"), band("older"));
    assert_eq!(newer.2 - newer.1, 10.0, "one row is the font height");
    assert_eq!(older.1 - newer.2, 4.0, "one spacing between messages");
    assert_eq!(newer.3, 4.0, "wrapped rows draw at the gap");
}

/// A FontString's alpha is its colour's (`SetAlpha 0x48d030`, `GetAlpha 0x48cfc0`), so the last
/// write wins over a 4-argument `SetTextColor`, and `SetAlpha` leaves the label linked: the font
/// object's next colour push (`0x4872f0`) rewrites the alpha too. XML `alpha=` is read after the
/// font object's colour (`0x4873e0`).
#[test]
fn a_fontstring_alpha_is_its_colour_alpha_and_stays_linked() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    load(
        &s,
        r#"<Ui>
             <Font name="GameFontNormal" font="Fonts\FRIZQT__.TTF">
               <FontHeight><AbsValue val="12"/></FontHeight>
               <Color r="1" g="0.82" b="0"/>
             </Font>
             <Frame name="AlphaLabelHost">
               <Size><AbsDimension x="200" y="40"/></Size>
               <Anchors><Anchor point="CENTER"/></Anchors>
               <Layers><Layer level="ARTWORK">
                 <FontString name="$parentFaded" inherits="GameFontNormal" alpha="0.5" text="faded">
                   <Anchors><Anchor point="TOP"/></Anchors>
                 </FontString>
                 <FontString name="$parentLinked" inherits="GameFontNormal" text="linked">
                   <Anchors><Anchor point="BOTTOM"/></Anchors>
                 </FontString>
               </Layer></Layers>
             </Frame>
           </Ui>"#,
    );
    s.resolve();
    let alpha = |s: &UiScript, text: &str| painted(s, text).2.expect("a colour")[3];
    let get = |s: &UiScript, lua: &str| s.eval::<f32>(lua).unwrap();

    // `alpha=` survives the font object's colour at load.
    assert_eq!(get(&s, "return AlphaLabelHostFaded:GetAlpha()"), 0.5);
    assert_eq!(alpha(&s, "faded"), 0.5);
    assert_eq!(
        get(&s, "return select(4, AlphaLabelHostFaded:GetTextColor())"),
        0.5
    );

    // The last write wins: no product of `SetAlpha` and the colour's alpha.
    s.run("AlphaLabelHostFaded:SetTextColor(1, 1, 1, 0.8)")
        .unwrap();
    assert_eq!(get(&s, "return AlphaLabelHostFaded:GetAlpha()"), 0.8);
    assert_eq!(alpha(&s, "faded"), 0.8);
    s.run("AlphaLabelHostFaded:SetAlpha(0.25)").unwrap();
    assert_eq!(painted(&s, "faded").2, Some([1.0, 1.0, 1.0, 0.25]));

    // `SetAlpha` keeps the label linked: the object's colour comes through, its alpha included.
    s.run("AlphaLabelHostLinked:SetAlpha(0.3)").unwrap();
    assert_eq!(painted(&s, "linked").2, Some([1.0, 0.82, 0.0, 0.3]));
    s.run("GameFontNormal:SetTextColor(0, 1, 0)").unwrap();
    s.resolve();
    assert_eq!(painted(&s, "linked").2, Some([0.0, 1.0, 0.0, 1.0]));
    assert_eq!(get(&s, "return AlphaLabelHostLinked:GetAlpha()"), 1.0);
    // The severed label keeps its own colour.
    assert_eq!(painted(&s, "faded").2, Some([1.0, 1.0, 1.0, 0.25]));

    // A button's label on its normal font keeps a `SetAlpha`: that colour is not overlaid per paint.
    s.run(
        r#"
        b = CreateFrame("Button", "AlphaLabelButton")
        b:SetWidth(80); b:SetHeight(22); b:SetPoint("TOPLEFT", 0, 0)
        b:SetText("go")
        b:SetNormalFontObject(GameFontNormal)
        b:GetFontString():SetAlpha(0.4)
    "#,
    )
    .unwrap();
    s.resolve();
    assert_eq!(painted(&s, "go").2, Some([0.0, 1.0, 0.0, 0.4]));
}

/// A font-object edit pushes only the axes that changed (`0x4963f0` → `0x4872f0`), so an
/// unrelated setter (`SetSpacing`, `SetJustifyH`, `SetShadowOffset`, or a no-op `SetTextColor`)
/// leaves a linked FontString's `SetAlpha` intact; 3-arg `Font:SetTextColor` resets alpha to 1.0
/// (`0x4a3c50`).
#[test]
fn font_object_unrelated_edits_preserve_linked_fontstring_alpha() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    load(
        &s,
        r#"<Ui>
             <Font name="DirtyFont" font="Fonts\FRIZQT__.TTF">
               <FontHeight><AbsValue val="12"/></FontHeight>
               <Color r="1" g="0.82" b="0"/>
             </Font>
             <Frame name="DirtyHost">
               <Size><AbsDimension x="200" y="40"/></Size>
               <Anchors><Anchor point="CENTER"/></Anchors>
               <Layers><Layer level="ARTWORK">
                 <FontString name="$parentLabel" inherits="DirtyFont" text="hello"/>
               </Layer></Layers>
             </Frame>
           </Ui>"#,
    );
    s.run("DirtyHostLabel:SetAlpha(0.3)").unwrap();
    // Unrelated axes and an unchanged colour push must not overwrite the label's alpha.
    s.run(
        r#"
        DirtyFont:SetSpacing(3)
        DirtyFont:SetJustifyH("LEFT")
        DirtyFont:SetShadowOffset(1, -1)
        DirtyFont:SetTextColor(1, 0.82, 0, 1)
    "#,
    )
    .unwrap();
    s.resolve();
    assert_eq!(painted(&s, "hello").2, Some([1.0, 0.82, 0.0, 0.3]));

    // Changing the font's alpha pushes it; then 3-arg `SetTextColor` defaults alpha back to 1.0.
    s.run("DirtyFont:SetAlpha(0.6)").unwrap();
    s.resolve();
    assert_eq!(painted(&s, "hello").2, Some([1.0, 0.82, 0.0, 0.6]));
    s.run("DirtyFont:SetTextColor(0, 1, 0)").unwrap();
    s.resolve();
    assert_eq!(painted(&s, "hello").2, Some([0.0, 1.0, 0.0, 1.0]));
    assert_eq!(s.eval::<f32>("return DirtyFont:GetAlpha()").unwrap(), 1.0);
}

/// Button state fonts are pushed on state transitions (`0x96f4a0` → `0x485160` → `0x4872f0`), not
/// overlaid per frame: `SetAlpha` made while hovered or disabled holds until the next state
/// change, and leaving that state re-links the normal font and replaces the alpha.
#[test]
fn button_state_font_pushes_on_transitions_and_keeps_in_state_alpha() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    load(
        &s,
        r#"<Ui>
             <Font name="BtnNorm" font="Fonts\FRIZQT__.TTF">
               <FontHeight><AbsValue val="12"/></FontHeight>
               <Color r="1" g="0.82" b="0"/>
             </Font>
             <Font name="BtnHigh" font="Fonts\FRIZQT__.TTF">
               <FontHeight><AbsValue val="12"/></FontHeight>
               <Color r="1" g="1" b="1"/>
             </Font>
             <Font name="BtnDis" font="Fonts\FRIZQT__.TTF">
               <FontHeight><AbsValue val="12"/></FontHeight>
               <Color r="0.5" g="0.5" b="0.5"/>
             </Font>
             <Button name="StateAlphaBtn" text="click">
               <Size><AbsDimension x="100" y="24"/></Size>
               <Anchors><Anchor point="TOPLEFT"/></Anchors>
               <NormalFont style="btnnorm"/>
               <HighlightFont style="BtnHigh"/>
               <DisabledFont style="BtnDis"/>
             </Button>
           </Ui>"#,
    );
    s.resolve();
    assert_eq!(painted(&s, "click").2, Some([1.0, 0.82, 0.0, 1.0]));

    // Normal state with case-differing name keeps `SetAlpha`.
    s.run("StateAlphaBtn:GetFontString():SetAlpha(0.4)")
        .unwrap();
    s.resolve();
    assert_eq!(painted(&s, "click").2, Some([1.0, 0.82, 0.0, 0.4]));

    // Entering highlight pushes highlight font's colour + alpha, replacing 0.4; setting alpha while
    // highlighted holds until highlight ends.
    s.run("StateAlphaBtn:LockHighlight()").unwrap();
    s.resolve();
    assert_eq!(painted(&s, "click").2, Some([1.0, 1.0, 1.0, 1.0]));
    s.run("StateAlphaBtn:GetFontString():SetAlpha(0.35)")
        .unwrap();
    s.resolve();
    assert_eq!(painted(&s, "click").2, Some([1.0, 1.0, 1.0, 0.35]));

    // Leaving highlight pushes normal font's colour + alpha (does not resurrect old 0.4).
    s.run("StateAlphaBtn:UnlockHighlight()").unwrap();
    s.resolve();
    assert_eq!(painted(&s, "click").2, Some([1.0, 0.82, 0.0, 1.0]));

    // Disabling pushes disabled font; `SetAlpha` while disabled holds; re-enabling pushes normal.
    s.run("StateAlphaBtn:Disable()").unwrap();
    s.resolve();
    assert_eq!(painted(&s, "click").2, Some([0.5, 0.5, 0.5, 1.0]));
    s.run("StateAlphaBtn:GetFontString():SetAlpha(0.25)")
        .unwrap();
    s.resolve();
    assert_eq!(painted(&s, "click").2, Some([0.5, 0.5, 0.5, 0.25]));
    s.run("StateAlphaBtn:Enable()").unwrap();
    s.resolve();
    assert_eq!(painted(&s, "click").2, Some([1.0, 0.82, 0.0, 1.0]));
}

/// `SetFormattedText`'s bad arguments take `luaL_argerror`'s count (`0x84f8b0`): a method call
/// counts from the object, so the value after the format is argument #2, and a call through the
/// field with the object passed by hand makes it #3.
#[test]
fn set_formatted_text_counts_12340s_method_arguments() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        host = CreateFrame("Frame", "FormatHost")
        fs = host:CreateFontString("FormatString")
        fs:SetFont("Fonts\\FRIZQT__.TTF", 12)
        btn = CreateFrame("Button", "FormatButton")
        "#,
    )
    .unwrap();
    // The font string's (`0x48d800`) and the button's (`0x9779b0`, `0x9779f4`).
    for (call, want) in [
        (
            "fs:SetFormattedText('%d', 'x')",
            "Caller.lua:1: bad argument #2 to 'SetFormattedText' (number expected, got string)",
        ),
        (
            "fs.SetFormattedText(fs, '%d', 'x')",
            "Caller.lua:1: bad argument #3 to 'SetFormattedText' (number expected, got string)",
        ),
        (
            "btn:SetFormattedText('%d', 'x')",
            "Caller.lua:1: bad argument #2 to 'SetFormattedText' (number expected, got string)",
        ),
        (
            "btn.SetFormattedText(btn, '%d', 'x')",
            "Caller.lua:1: bad argument #3 to 'SetFormattedText' (number expected, got string)",
        ),
    ] {
        let err = s
            .run_chunk_named(call.as_bytes(), "@Caller.lua")
            .unwrap_err();
        assert_eq!(crate::script::lua_message(&err), want, "{call}");
    }
}
