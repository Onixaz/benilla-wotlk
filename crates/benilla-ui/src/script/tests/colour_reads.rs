//! Every Lua colour setter against 12340's two colour reads, `0x61be50` (r, g, b; alpha 1) and
//! `0x960420` (r, g, b and an `is-number`-gated alpha): each channel `lua_tonumber`, so a numeric
//! string counts and nil or a table is 0, then clamped to 0..1 with NaN 1.
//!
//! Two witness rows run through each setter: `"0.25", 2, 0/0, "0.5"`, which reads 0.25, 1, 1 and an
//! alpha of 0.5, and `nil, -1, " 0.75 ", {}`, which reads 0, 0, 0.75 and no alpha.

use super::common::script;
use crate::script::UiScript;

const ROW1: &str = r#""0.25", 2, 0/0, "0.5""#;
const ROW2: &str = r#"nil, -1, " 0.75 ", {}"#;
const WANT1: [f32; 4] = [0.25, 1.0, 1.0, 0.5];
/// Row 2 with the alpha the setter stages when the fourth argument is no number.
const fn want2(alpha: f32) -> [f32; 4] {
    [0.0, 0.0, 0.75, alpha]
}

/// `0.25`, `0.5` and `0.75` stored as the colour read's bytes (`0x48bd20`) and read back over 255.
fn byte(c: f32) -> f32 {
    f32::from((f64::from(c) * 255.0 + 0.5) as u8) / 255.0
}

fn bytes(c: [f32; 4]) -> [f32; 4] {
    c.map(byte)
}

fn four(s: &UiScript, chunk: &str) -> [f32; 4] {
    let (r, g, b, a) = s
        .eval::<(f32, f32, f32, f32)>(chunk)
        .unwrap_or_else(|e| panic!("{chunk}: {e}"));
    [r, g, b, a]
}

fn run(s: &UiScript, chunk: &str) {
    s.run(chunk).unwrap_or_else(|e| panic!("{chunk}: {e}"));
}

/// The stored fields of the region that `expr` answers.
fn region_data(s: &UiScript, expr: &str) -> crate::script::RegionData {
    let t: mlua::Table = s.eval(&format!("return {expr}")).expect(expr);
    let id = crate::script::object::decode_id(&t).expect("a region");
    let model = s
        .lua()
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model");
    let h = *model.id_to_region.get(&id).expect("region handle");
    model.region_data.get(&h).cloned().unwrap_or_default()
}

#[test]
fn the_shared_read_clamps_takes_numeric_strings_and_reads_nan_as_one() {
    use crate::script::binding_abi::{colour_alpha, colour_byte, colour_channel};
    use mlua::Value;
    let s = script();
    let lua = s.lua();
    let st = |t: &str| Value::String(lua.create_string(t).unwrap());
    for (v, want) in [
        (Value::Number(0.25), 0.25),
        (Value::Integer(2), 1.0),
        (Value::Number(-0.5), 0.0),
        (Value::Number(f64::NAN), 1.0),
        (Value::Number(f64::INFINITY), 1.0),
        (Value::Number(f64::NEG_INFINITY), 0.0),
        (st("0.5"), 0.5),
        (st(" 0.75 "), 0.75),
        (st("0x10"), 1.0),
        (st("abc"), 0.0),
        (Value::Nil, 0.0),
        (Value::Boolean(true), 0.0),
        (Value::Table(lua.create_table().unwrap()), 0.0),
    ] {
        assert_eq!(colour_channel(lua, &v), want, "{v:?}");
    }
    // Below 1 the double is narrowed after the clamp, so one just under rounds to 1.0.
    assert_eq!(colour_channel(lua, Value::Number(1.0 - 1e-12)), 1.0);
    // -0.0 passes both compares and stays.
    assert!(colour_channel(lua, Value::Number(-0.0)).is_sign_negative());
    // The alpha is gated: only a number or numeric string is read.
    assert_eq!(colour_alpha(lua, st("0.5")), Some(0.5));
    assert_eq!(colour_alpha(lua, Value::Number(f64::NAN)), Some(1.0));
    assert_eq!(colour_alpha(lua, Value::Nil), None);
    assert_eq!(colour_alpha(lua, st("x")), None);
    // The packer: ×255 + 0.5, chopped.
    for (c, want) in [(0.0, 0), (0.25, 64), (0.5, 128), (0.75, 191), (1.0, 255)] {
        assert_eq!(colour_byte(c), want, "{c}");
    }
    // The product is exact in the x87's precision: the float nearest 128.5/255 times 255 is
    // 128.4999..., which chops to 128, where an `f32` product rounds to 128.5 and gives 129.
    let c = f32::from_bits(0x3f01_0101);
    assert_eq!(colour_byte(c), 128);
    assert_eq!(
        (c * 255.0 + 0.5) as u8,
        129,
        "the f32 product this must not use"
    );
    // The colour picker's inbound leg is this packer too.
    assert_eq!(crate::widget::ColorSelectState::quantize_a(f64::NAN), 255);
    assert_eq!(
        crate::widget::ColorSelectState::quantize_a(f64::from(c)),
        128
    );
}

/// Texture and FontString `SetVertexColor` (`0x48c1c0`, `0x48cf30`): an alpha that is no number
/// keeps the current one.
#[test]
fn set_vertex_color_reads_the_colour_and_keeps_the_alpha_without_a_number() {
    let s = script();
    run(
        &s,
        r#"f = CreateFrame("Frame") t = f:CreateTexture() fs = f:CreateFontString()"#,
    );
    run(&s, &format!("t:SetVertexColor({ROW1})"));
    assert_eq!(four(&s, "return t:GetVertexColor()"), WANT1);
    run(&s, &format!("t:SetVertexColor({ROW2})"));
    assert_eq!(four(&s, "return t:GetVertexColor()"), want2(0.5));
    run(&s, &format!("fs:SetVertexColor({ROW1})"));
    assert_eq!(four(&s, "return fs:GetTextColor()"), WANT1);
    run(&s, &format!("fs:SetVertexColor({ROW2})"));
    assert_eq!(four(&s, "return fs:GetTextColor()"), want2(0.5));
}

/// `SetTextColor` and `SetShadowColor` on a FontString (`0x48d970`, `0x48dab0`), the four
/// font-holding frames (`0x4a3c50`, `0x4a3d40`), a font object (`0x4a4500`, `0x4a45e0`) and
/// SimpleHTML after its element (`0x9748f0`): alpha 1 without a number, and nothing raises.
#[test]
fn text_and_shadow_colours_read_the_colour_on_every_holder() {
    let s = script();
    run(
        &s,
        r#"
        f = CreateFrame("Frame")
        holders = {
            f:CreateFontString(),
            CreateFrame("ScrollingMessageFrame"),
            CreateFrame("MessageFrame"),
            CreateFrame("EditBox"),
            CreateFont("ColourReadFont"),
        }
        html = CreateFrame("SimpleHTML")
    "#,
    );
    for i in 1..=5 {
        for (set, get) in [
            ("SetTextColor", "GetTextColor"),
            ("SetShadowColor", "GetShadowColor"),
        ] {
            run(&s, &format!("holders[{i}]:{set}({ROW1})"));
            assert_eq!(
                four(&s, &format!("return holders[{i}]:{get}()")),
                WANT1,
                "holder {i} {set}"
            );
            run(&s, &format!("holders[{i}]:{set}({ROW2})"));
            assert_eq!(
                four(&s, &format!("return holders[{i}]:{get}()")),
                want2(1.0),
                "holder {i} {set}"
            );
        }
        run(&s, &format!("holders[{i}]:SetTextColor()"));
        assert_eq!(
            four(&s, &format!("return holders[{i}]:GetTextColor()")),
            [0.0, 0.0, 0.0, 1.0],
            "holder {i}: no arguments is black, opaque"
        );
    }
    for (set, get) in [
        ("SetTextColor", "GetTextColor"),
        ("SetShadowColor", "GetShadowColor"),
    ] {
        run(&s, &format!(r#"html:{set}("H1", {ROW1})"#));
        assert_eq!(four(&s, &format!(r#"return html:{get}("H1")"#)), WANT1);
        run(&s, &format!(r#"html:{set}("H1", {ROW2})"#));
        assert_eq!(four(&s, &format!(r#"return html:{get}("H1")"#)), want2(1.0));
    }
}

/// `SetStatusBarColor` (`0x971910`).
#[test]
fn set_status_bar_color_reads_the_colour() {
    let s = script();
    run(&s, r#"bar = CreateFrame("StatusBar")"#);
    run(&s, &format!("bar:SetStatusBarColor({ROW1})"));
    assert_eq!(four(&s, "return bar:GetStatusBarColor()"), WANT1);
    run(&s, &format!("bar:SetStatusBarColor({ROW2})"));
    assert_eq!(four(&s, "return bar:GetStatusBarColor()"), want2(1.0));
}

/// `SetBackdropColor` and `SetBackdropBorderColor` (`0x4a1a80`, `0x4a1bd0`), stored as bytes.
#[test]
fn backdrop_colours_read_the_colour() {
    let s = script();
    run(
        &s,
        r#"b = CreateFrame("Frame") b:SetBackdrop({ bgFile = "bg", edgeFile = "edge" })"#,
    );
    for (set, get) in [
        ("SetBackdropColor", "GetBackdropColor"),
        ("SetBackdropBorderColor", "GetBackdropBorderColor"),
    ] {
        run(&s, &format!("b:{set}({ROW1})"));
        assert_eq!(
            four(&s, &format!("return b:{get}()")),
            bytes(WANT1),
            "{set}"
        );
        run(&s, &format!("b:{set}({ROW2})"));
        assert_eq!(
            four(&s, &format!("return b:{get}()")),
            bytes(want2(1.0)),
            "{set}"
        );
    }
}

/// `Model:SetFogColor` (`0x9611a0`), packed as bytes.
#[test]
fn set_fog_color_reads_the_colour() {
    let s = script();
    run(&s, r#"m = CreateFrame("Model")"#);
    run(&s, &format!("m:SetFogColor({ROW1})"));
    assert_eq!(four(&s, "return m:GetFogColor()"), bytes(WANT1));
    run(&s, &format!("m:SetFogColor({ROW2})"));
    assert_eq!(four(&s, "return m:GetFogColor()"), bytes(want2(1.0)));
}

/// The light's colour triples (`0x960a10`, through `0x61be50`): NaN is 1 and out of range clamps.
#[test]
fn set_light_colours_read_nan_as_one() {
    let s = script();
    run(&s, r#"m = CreateFrame("Model")"#);
    run(
        &s,
        "m:SetLight(1, 0, 0, 0, 1, 1, 0/0, 2, -1, 1, 0.25, 0/0, 0)",
    );
    let got: Vec<f32> = s
        .eval::<mlua::Variadic<f32>>("return m:GetLight()")
        .unwrap()
        .to_vec();
    assert_eq!(
        &got[5..],
        &[1.0, 1.0, 1.0, 0.0, 1.0, byte(0.25), 1.0, 0.0],
        "{got:?}"
    );
}

/// `ColorSelect:SetColorRGB` (`0x971050`): a numeric string counts and NaN is 1.
#[test]
fn set_color_rgb_reads_the_colour() {
    let s = script();
    run(&s, r#"cs = CreateFrame("ColorSelect")"#);
    run(&s, r#"cs:SetColorRGB("1", 2, 0/0)"#);
    assert_eq!(
        s.eval::<(f64, f64, f64)>("return cs:GetColorRGB()")
            .unwrap(),
        (1.0, 1.0, 1.0)
    );
    run(&s, r#"cs:SetColorRGB(nil, -1, "0")"#);
    assert_eq!(
        s.eval::<(f64, f64, f64)>("return cs:GetColorRGB()")
            .unwrap(),
        (0.0, 0.0, 0.0)
    );
}

/// `Texture:SetTexture`'s colour form (`0x48c6f0`): chosen by `is-number` on the first argument,
/// so a numeric string is a colour, not a path.
#[test]
fn set_texture_colour_form_reads_the_colour() {
    let s = script();
    run(&s, r#"f = CreateFrame("Frame") t = f:CreateTexture()"#);
    run(&s, &format!("t:SetTexture({ROW1})"));
    let d = region_data(&s, "t");
    assert_eq!((d.fill, d.texture), (Some(WANT1), None));
    run(&s, r#"t:SetTexture(0, nil, -1, {})"#);
    assert_eq!(region_data(&s, "t").fill, Some([0.0, 0.0, 0.0, 1.0]));
}

/// `SetGradientAlpha` (`0x48c310`: `0x960420` from 3 and 7) and `SetGradient` (`0x48c240`:
/// `0x61be50` from 3 and 6): a missing stop alpha is opaque.
#[test]
fn gradients_read_each_stop_as_a_colour() {
    let s = script();
    run(
        &s,
        r#"f = CreateFrame("Frame") t = f:CreateTexture() t:SetTexture(1, 1, 1)"#,
    );
    run(
        &s,
        &format!(r#"t:SetGradientAlpha("HORIZONTAL", {ROW1}, nil, -1, " 0.75 ")"#),
    );
    let g = region_data(&s, "t").gradient.expect("a gradient");
    assert_eq!((g.vertical, g.start, g.end), (false, WANT1, want2(1.0)));
    run(
        &s,
        r#"t:SetGradient("VERTICAL", "0.25", 2, 0/0, nil, -1, " 0.75 ")"#,
    );
    let g = region_data(&s, "t").gradient.expect("a gradient");
    assert_eq!(
        (g.vertical, g.start, g.end),
        (true, [0.25, 1.0, 1.0, 1.0], want2(1.0))
    );
}

/// The solid forms Benilla's texture-slot setters take (`SetStatusBarTexture`, `SetThumbTexture`,
/// `SetColorWheelTexture`; 12340's take a texture object or a path) read as `SetTexture`'s does.
#[test]
fn the_texture_slot_solid_forms_read_the_colour() {
    let s = script();
    run(
        &s,
        r#"bar = CreateFrame("StatusBar") sl = CreateFrame("Slider") cs = CreateFrame("ColorSelect")"#,
    );
    for (set, get) in [
        ("bar:SetStatusBarTexture", "bar:GetStatusBarTexture()"),
        ("sl:SetThumbTexture", "sl:GetThumbTexture()"),
        ("cs:SetColorWheelTexture", "cs:GetColorWheelTexture()"),
    ] {
        run(&s, &format!("{set}(0.25, 2, 0/0, \"0.5\")"));
        assert_eq!(region_data(&s, get).fill, Some(WANT1), "{set}");
        run(&s, &format!("{set}(0, -1, \" 0.75 \", {{}})"));
        assert_eq!(region_data(&s, get).fill, Some(want2(1.0)), "{set}");
    }
}

/// GameTooltip `AddLine`, `AddDoubleLine` (`0x61be50`, opaque) and `SetText` (`0x960420`), each
/// colour read only when its r-slot passes `is-number`; else the default gold, opaque.
#[test]
fn tooltip_lines_read_the_colour_past_the_r_slot_gate() {
    let s = script();
    let gold = [1.0, 210.0 / 255.0, 0.0, 1.0];
    run(
        &s,
        r#"
        tt = CreateFrame("GameTooltip", "ColourTip")
        tt:SetOwner(CreateFrame("Frame"), "ANCHOR_NONE")
        tt:SetText("t", "0.25", 2, 0/0, "0.5")
    "#,
    );
    assert_eq!(four(&s, "return ColourTipTextLeft1:GetTextColor()"), WANT1);
    run(&s, r#"tt:SetText("t", "x", 1, 1, 0.5)"#);
    assert_eq!(
        four(&s, "return ColourTipTextLeft1:GetTextColor()"),
        gold,
        "past a failed gate the fifth argument is no alpha"
    );
    run(
        &s,
        r#"
        tt:AddLine("a", "0.25", 2, 0/0)
        tt:AddLine("b", "x", 1, 1)
        tt:AddDoubleLine("l", "r", " 0.75 ", -1, nil, {}, 1, 1)
    "#,
    );
    assert_eq!(
        four(&s, "return ColourTipTextLeft2:GetTextColor()"),
        [0.25, 1.0, 1.0, 1.0]
    );
    assert_eq!(four(&s, "return ColourTipTextLeft3:GetTextColor()"), gold);
    assert_eq!(
        four(&s, "return ColourTipTextLeft4:GetTextColor()"),
        [0.75, 0.0, 0.0, 1.0]
    );
    assert_eq!(four(&s, "return ColourTipTextRight4:GetTextColor()"), gold);
}

/// `MessageFrame:AddMessage` (`0x9747c0`): r, g and b must all pass `is-number`, else white; past
/// that the colour read with its gated alpha, stored as bytes.
#[test]
fn message_frame_add_message_reads_the_colour_past_its_gate() {
    let s = script();
    run(&s, r#"mf = CreateFrame("MessageFrame", "ColourMF")"#);
    run(&s, r#"mf:AddMessage("a", "0.25", 2, 0/0, "0.5")"#);
    run(&s, r#"mf:AddMessage("b", "x", 0, 0)"#);
    run(&s, r#"mf:AddMessage("c", 0, -1, " 0.75 ", {})"#);
    // The float nearest 128.5/255 (`0x3f010101`) packs to 128 in the x87's precision.
    run(&s, r#"mf:AddMessage("d", 0.5039215683937073, 0, 0)"#);
    let model = s
        .lua()
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model");
    let h = model.arena.lookup("ColourMF").expect("frame");
    let lines: Vec<([u8; 3], f32)> = model
        .arena
        .frame(h)
        .and_then(|f| f.kind_state.message_lines())
        .expect("lines")
        .iter()
        .map(|l| (l.color, l.alpha))
        .collect();
    assert_eq!(
        lines,
        vec![
            ([64, 255, 255], byte(0.5)),
            ([255, 255, 255], 1.0),
            ([0, 0, 191], 1.0),
            ([128, 0, 0], 1.0),
        ]
    );
}
