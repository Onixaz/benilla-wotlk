//! Slider: value, step and orientation, the vertical default, the unswapped min/max, the value
//! quantiser, and the change gate that keeps scrollbar wiring from recursing.

use super::common::script;
use crate::script::QuadContent;

/// The `(left, right, bottom, top)` rect of the thumb quad whose texture path contains `needle`.
fn thumb_rect(quads: &[crate::script::ExtractedQuad], needle: &str) -> (f32, f32, f32, f32) {
    let q = quads
        .iter()
        .find(|q| {
            matches!(&q.content, QuadContent::Texture { path: Some(p), .. } if p.contains(needle))
        })
        .expect("thumb quad");
    let r = q.rect.expect("thumb rect resolved");
    (r.left, r.right, r.bottom, r.top)
}

#[test]
fn slider_thumb_draws_at_value_fraction_along_the_track() {
    let mut s = script();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        r#"
        local sl = CreateFrame("Slider", "SlRender")
        -- A vertical scrollbar: 16 wide, 100 tall, bottom-left at (100, 100) -> track y in [100, 200].
        sl:SetPoint("BOTTOMLEFT", nil, "BOTTOMLEFT", 100, 100)
        sl:SetWidth(16); sl:SetHeight(100)
        sl:SetThumbTexture("Interface\\Buttons\\UI-ScrollBar-Knob")
        local t = sl:GetThumbTexture()
        t:SetWidth(16); t:SetHeight(16)
        sl:SetMinMaxValues(0, 100)
        sl:SetValue(0)
    "#,
    )
    .unwrap();
    s.resolve();
    // value=min puts the thumb flush at the track top (a scrollbar at 0 is scrolled up); travel
    // 100 - 16 = 84, thumb centered on x=108 -> [100,116], top edge at 200.
    assert_eq!(
        thumb_rect(&s.extract(), "Knob"),
        (100.0, 116.0, 184.0, 200.0),
        "value=min: thumb flush at track top, centered on the cross-axis"
    );

    s.run(r#"SlRender:SetValue(100)"#).unwrap();
    assert_eq!(
        thumb_rect(&s.extract(), "Knob"),
        (100.0, 116.0, 100.0, 116.0),
        "value=max: thumb flush at track bottom"
    );

    s.run(r#"SlRender:SetValue(50)"#).unwrap();
    let (_, _, bottom, top) = thumb_rect(&s.extract(), "Knob");
    assert_eq!(
        (bottom, top),
        (142.0, 158.0),
        "value=mid: thumb centered in the track"
    );
}

#[test]
fn slider_thumb_drag_maps_cursor_to_value() {
    // The render test's scrollbar: track y in [100, 200]; at value 0 the thumb spans y[184,200].
    let mut s = script();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        r#"
        bar = CreateFrame("Slider", "SlDrag")
        bar:SetPoint("BOTTOMLEFT", nil, "BOTTOMLEFT", 100, 100)
        bar:SetWidth(16); bar:SetHeight(100)
        bar:SetThumbTexture("Interface\\Buttons\\UI-ScrollBar-Knob")
        local thumb = bar:GetThumbTexture(); thumb:SetWidth(16); thumb:SetHeight(16)
        bar:SetMinMaxValues(0, 100)
        bar:SetValue(0)
    "#,
    )
    .unwrap();
    s.resolve();

    // Grab the thumb's center (108, 192); the grab keeps that thumb point under the cursor.
    s.mouse_button(108.0, 192.0, "LeftButton", true);
    s.mouse_move(108.0, 150.0);
    let v: f32 = s.eval("return SlDrag:GetValue()").unwrap();
    assert_eq!(v, 50.0, "cursor halfway down the track -> value 50");
    s.mouse_move(108.0, 108.0);
    let v: f32 = s.eval("return SlDrag:GetValue()").unwrap();
    assert_eq!(
        v, 100.0,
        "cursor at the track bottom -> value 100 (clamped)"
    );

    s.mouse_button(108.0, 108.0, "LeftButton", false);
    s.mouse_move(108.0, 192.0);
    let v: f32 = s.eval("return SlDrag:GetValue()").unwrap();
    assert_eq!(v, 100.0, "no capture after release");
}

#[test]
fn slider_track_press_seats_the_thumb_and_a_mouseless_slider_ignores_it() {
    let mut s = script();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        r#"
        bar = CreateFrame("Slider", "SlTrack")
        bar:SetPoint("BOTTOMLEFT", nil, "BOTTOMLEFT", 100, 100)
        bar:SetWidth(16); bar:SetHeight(100)
        bar:SetThumbTexture("Interface\\Buttons\\UI-ScrollBar-Knob")
        local thumb = bar:GetThumbTexture(); thumb:SetWidth(16); thumb:SetHeight(16)
        bar:SetMinMaxValues(0, 100)
        bar:SetValue(0)
        fired = {}
        bar:SetScript("OnValueChanged", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) table.insert(fired, arg1) end)
    "#,
    )
    .unwrap();
    s.resolve();

    // A press on the track below the thumb seats the thumb's center under the cursor and fires
    // OnValueChanged from the press: cursor 120 → thumb top 128 → fraction (200−128)/84 = 72/84.
    s.mouse_button(108.0, 120.0, "LeftButton", true);
    let v: f32 = s.eval("return SlTrack:GetValue()").unwrap();
    assert!(
        (v - 100.0 * (72.0 / 84.0)).abs() < 1e-3,
        "the press seats the thumb center at the cursor (got {v})"
    );
    let n: usize = s.eval("return table.getn(fired)").unwrap();
    assert_eq!(n, 1, "the jump fired OnValueChanged once, from the press");

    s.mouse_move(108.0, 108.0);
    let v: f32 = s.eval("return SlTrack:GetValue()").unwrap();
    assert_eq!(v, 100.0, "the gesture drags on without re-grabbing");
    s.mouse_button(108.0, 108.0, "LeftButton", false);

    // A mouse-disabled slider ignores a press on thumb and track alike. A 1.12 Slider has no
    // `Disable`: the trio is registered on the Button table alone.
    s.run(r#"SlTrack:SetValue(0); SlTrack:EnableMouse(false); fired = {}"#)
        .unwrap();
    for y in [192.0, 150.0] {
        s.mouse_button(108.0, y, "LeftButton", true);
        s.mouse_move(108.0, 130.0);
        let v: f32 = s.eval("return SlTrack:GetValue()").unwrap();
        assert_eq!(
            v, 0.0,
            "mouse-disabled slider does not move (press at y={y})"
        );
        s.mouse_button(108.0, 130.0, "LeftButton", false);
    }
    let n: usize = s.eval("return table.getn(fired)").unwrap();
    assert_eq!(n, 0, "mouse disabled: no OnValueChanged at all");
}

#[test]
fn slider_methods_exist_only_on_sliders() {
    let s = script();
    let ok: bool = s
        .eval(
            r#"
        local sl = CreateFrame("Slider", "SlDuck")
        local plain = CreateFrame("Frame")
        -- Duck-typing: addons branch on `if frame.SetValueStep then` — a plain frame must say nil.
        return (type(sl.SetValue) == "function") and (plain.SetValue == nil)
            and (type(sl.SetValueStep) == "function") and (plain.SetValueStep == nil)
            and (type(sl.SetThumbTexture) == "function") and (plain.SetThumbTexture == nil)
            and (type(sl.Show) == "function") -- base methods still reachable through the fallback
    "#,
        )
        .unwrap();
    assert!(ok);
}

#[test]
fn slider_default_orientation_is_vertical() {
    // Every scrollbar omits `orientation` and is vertical, so the slider's default is `VERTICAL`,
    // where StatusBar's is `HORIZONTAL`.
    let s = script();
    s.run(
        r#"
        local sl = CreateFrame("Slider", "SlOrient")
        assert(sl:GetOrientation() == "VERTICAL", "ctor default is VERTICAL")
        sl:SetOrientation("HORIZONTAL")
        assert(sl:GetOrientation() == "HORIZONTAL", "explicit horizontal takes")
    "#,
    )
    .unwrap();
}

#[test]
fn slider_value_clamps_and_a_reversed_pair_raises() {
    let s = script();
    s.run(
        r#"
        local sl = CreateFrame("Slider", "SlClamp")
        sl:SetMinMaxValues(0, 100)
        sl:SetValueStep(5)
        assert(sl:GetValueStep() == 5, "step round-trips")
        sl:SetValue(250)
        assert(sl:GetValue() == 100, "clamped to max")
        sl:SetValue(-5)
        assert(sl:GetValue() == 0, "clamped to min")
        assert(not pcall(sl.SetMinMaxValues, sl, 80, 20), "a reversed pair raises")
        local mn, mx = sl:GetMinMaxValues()
        assert(mn == 0 and mx == 100, "the raise stores nothing")
    "#,
    )
    .unwrap();
}

/// The XML load takes the setter, no check: a reversed pair stores as written.
#[test]
fn a_slider_xml_reversed_range_stores_and_raises_nothing() {
    let s = script();
    s.run(
        r#"
        local f = CreateFrame("Slider", "RevSlider")
        assert(pcall(f.SetMinMaxValues, f, 0, 1))
        "#,
    )
    .unwrap();
    let doc =
        crate::framexml::parse(r#"<Ui><Slider name="XmlRev" minValue="80" maxValue="20"/></Ui>"#)
            .unwrap();
    let report = crate::loader::load_into(s.lua(), &doc, "t.xml", &|_: &str| None);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let (mn, mx) = s
        .eval::<(f32, f32)>("return XmlRev:GetMinMaxValues()")
        .unwrap();
    assert_eq!((mn, mx), (80.0, 20.0));
}

#[test]
fn slider_setvalue_fires_onvaluechanged_only_on_change() {
    let s = script();
    s.run(
        r#"
        local sl = CreateFrame("Slider", "SlEvt")
        sl:SetMinMaxValues(0, 10)
        seen = {}
        sl:SetScript("OnValueChanged", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) local self, value = this, arg1
            table.insert(seen, value)
            assert(self == sl and arg1 == value, "handler-firing conventions carry the value")
        end)
        sl:SetValue(4)
        sl:SetValue(4)          -- no change, no fire
        sl:SetMinMaxValues(0, 3) -- re-clamp 4 -> 3: a value change, fires
        assert(table.getn(seen) == 2 and seen[1] == 4 and seen[2] == 3,
               "fired once per actual change: " .. table.getn(seen))
    "#,
    )
    .unwrap();
}

/// A `<Frames>` child's `OnLoad` runs its slider parent's `OnDisable` (`0x97212a`): the load mark
/// clears before the children are built (`0x490421`).
#[test]
fn a_childs_onload_disabling_a_slider_runs_its_ondisable() {
    let s = script();
    s.run("log = {}").unwrap();
    let doc = crate::framexml::parse(
        r#"<Ui>
        <Slider name="LoadingSlider">
            <Frames>
                <Frame name="$parentKid">
                    <Scripts><OnLoad>self:GetParent():Disable()</OnLoad></Scripts>
                </Frame>
            </Frames>
            <Scripts>
                <OnLoad>table.insert(log, "load")</OnLoad>
                <OnDisable>table.insert(log, "disable")</OnDisable>
            </Scripts>
        </Slider>
        </Ui>"#,
    )
    .unwrap();
    let report = crate::loader::load_in(&s, &doc, "test.xml", &|_| None);
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    assert_eq!(
        s.eval::<String>("return table.concat(log, ',')").unwrap(),
        "disable,load"
    );
}

/// 3.3.5a's Slider table (`0xb2ce20`) has its own `Enable`, `Disable` and `IsEnabled`: 1 or nil
/// (`0x972050`), and each call runs `OnEnable`/`OnDisable` even without a change. The Button's
/// predicate stays the number 1 or 0.
#[test]
fn a_slider_answers_its_own_enable_trio() {
    let s = script();
    s.run(
        r#"
        local sl = CreateFrame("Slider", "SlEnable")
        local fired = {}
        sl:SetScript("OnDisable", function() fired[#fired + 1] = "off" end)
        sl:SetScript("OnEnable", function() fired[#fired + 1] = "on" end)
        assert(sl:IsEnabled() == 1, "a new slider is enabled")
        sl:Disable()
        assert(sl:IsEnabled() == nil, "nil, not 0")
        sl:Disable()
        sl:Enable()
        assert(table.concat(fired, ",") == "off,off,on", table.concat(fired, ","))
        local b = CreateFrame("Button", "SlEnableControl")
        for _, name in ipairs({ "Enable", "Disable", "IsEnabled" }) do
            assert(type(b[name]) == "function", "Button still answers " .. name)
        end
        -- The Button's own predicate is the NUMBER 1 / the NUMBER 0, never a Lua boolean — its
        -- false leg is 0 rather than nil, settled per body's `setne`+`fild`
        -- (`binding_abi::flag`'s doc).
        assert(b:IsEnabled() == 1, "1, not true")
        b:Disable()
        assert(b:IsEnabled() == 0, "0, not false and not nil")
    "#,
    )
    .unwrap();
}

#[test]
fn slider_get_thumb_texture_returns_a_stable_region() {
    let s = script();
    s.run(
        r#"
        local sl = CreateFrame("Slider", "SlThumb")
        assert(sl:GetThumbTexture() == nil, "no thumb before one is set")
        sl:SetThumbTexture("Interface\\Buttons\\UI-ScrollBar-Knob")
        local t = sl:GetThumbTexture()
        assert(t ~= nil and t == sl:GetThumbTexture(), "stable region wrapper")
    "#,
    )
    .unwrap();
}

#[test]
fn slider_scrollbar_wiring_does_not_recurse() {
    // Stock wiring: the slider's OnValueChanged scrolls the frame (`UIPanelTemplates.xml:157`),
    // whose OnVerticalScroll sets the slider back (`:193`). The change gate
    // (`SliderState::store_value`) ends it after one hop; without it the stack overflows.
    let mut s = script();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        r#"
        local sf = CreateFrame("ScrollFrame", "SlSF")
        sf:SetPoint("TOPLEFT", nil, "TOPLEFT", 0, 0)
        sf:SetWidth(100); sf:SetHeight(100)
        local child = CreateFrame("Frame", "SlSFChild", sf)
        child:SetWidth(100); child:SetHeight(300)  -- 200px taller than the frame -> scroll range 200
        sf:SetScrollChild(child)

        bar = CreateFrame("Slider", "SlSFBar")
        bar:SetMinMaxValues(0, 200)
        bar:SetScript("OnValueChanged", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) sf:SetVerticalScroll(arg1) end)
        sf:SetScript("OnVerticalScroll", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) bar:SetValue(arg1) end)
    "#,
    )
    .unwrap();
    // A resolve populates the rects SetVerticalScroll's live range clamps against.
    s.resolve();
    s.run(
        r#"
        bar:SetValue(50)
        assert(bar:GetValue() == 50, "slider settled at 50")
        assert(SlSF:GetVerticalScroll() == 50, "scroll followed the slider")
    "#,
    )
    .unwrap();
}

#[test]
fn slider_value_bits_gate_the_first_fire_and_the_range_reclamp() {
    // The reference's `+0x314` bit1 (has a range) and bit2 (has a value), from `SetValue` and
    // `SetMinMaxValues`: a rangeless SetValue is a no-op, the first SetValue always fires, and
    // SetMinMaxValues re-clamps only once a value exists.
    let s = script();
    s.run(
        r#"
        seen = {}
        local sl = CreateFrame("Slider", "SlBits")
        sl:SetScript("OnValueChanged", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) table.insert(seen, arg1) end)

        sl:SetValue(7)                       -- bit1 clear: a complete no-op
        assert(sl:GetValue() == 0, "rangeless SetValue stores nothing: " .. sl:GetValue())
        assert(table.getn(seen) == 0, "rangeless SetValue fires nothing")

        sl:SetMinMaxValues(0.25, 1)          -- bit2 clear: the range excludes 0, still no fire
        assert(table.getn(seen) == 0, "SetMinMaxValues on a fresh slider fires nothing")
        assert(sl:GetValue() == 0, "and does not clamp a value that does not exist")

        sl:SetMinMaxValues(0, 10)
        sl:SetValue(0)                       -- first-ever value == zero-init: fires anyway
        assert(table.getn(seen) == 1 and seen[1] == 0, "the first SetValue always fires")
        sl:SetValue(0)                       -- now the change-gate holds
        assert(table.getn(seen) == 1, "an equal value after the first does not fire")

        sl:SetValue(8)
        sl:SetMinMaxValues(0, 5)             -- bit2 set: re-clamp 8 -> 5 fires
        assert(table.getn(seen) == 3 and seen[3] == 5, "a held value re-clamps and fires")
        sl:SetMinMaxValues(0, 20)            -- 5 stays 5: no fire
        assert(table.getn(seen) == 3, "a re-range that moves nothing fires nothing")
    "#,
    )
    .unwrap();
}

#[test]
fn slider_onload_range_does_not_run_an_unarmed_onvaluechanged() {
    // Atlas's options slider (`AtlasOptions.xml`): its `<OnValueChanged>` reads a saved variable
    // that exists only after ADDON_LOADED; in the reference the `<OnLoad>` range raises nothing.
    let mut s = script();
    let doc = crate::framexml::parse(
        r#"<Ui>
          <Slider name="SlAtlasAlpha">
            <Scripts>
              <OnLoad>this:SetMinMaxValues(0.25, 1); this:SetValueStep(0.05)</OnLoad>
              <OnValueChanged>SlAtlasOpts.alpha = this:GetValue()</OnValueChanged>
            </Scripts>
          </Slider>
        </Ui>"#,
    )
    .unwrap();
    let report = crate::loader::load(&s, &doc, &|_| None);
    assert!(
        report.errors.is_empty() && s.take_errors().is_empty(),
        "an OnLoad range on a fresh slider must not run OnValueChanged: {:?}",
        report.errors
    );
    s.run(
        r#"
        SlAtlasOpts = {}
        SlAtlasAlpha:SetValue(0.5)
        assert(SlAtlasOpts.alpha == 0.5, "the first real SetValue reaches the handler")
    "#,
    )
    .unwrap();
}

#[test]
fn a_thumb_with_no_authored_size_takes_its_arts_texel_span_and_still_drags() {
    // Dewdrop-2.0's `OpenSlider`, in its construction order: `SetThumbTexture(path)` and no size.
    // The reference sizes the thumb by its own `GetWidth`/`GetHeight`, which fall back to the art's
    // texel span: 32×32 for `UI-SliderBar-Button-Vertical`, leaving 96 units of travel on the
    // 128-unit track.
    let mut s = script();
    s.set_screen_size(1024.0, 768.0);
    s.set_texture_size_probe(Box::new(|p| {
        p.contains("UI-SliderBar-Button-Vertical")
            .then_some((32, 32))
    }));
    s.run(
        r#"
        -- The popout is a parentless FULLSCREEN_DIALOG frame that takes the mouse itself, with
        -- the slider one frame level above it — so this also pins that the press resolves to the
        -- Slider and not to the mouse-enabled host sitting under it.
        host = CreateFrame("Frame", "DdHost", nil)
        host:SetPoint("BOTTOMLEFT", nil, "BOTTOMLEFT", 100, 100)
        host:SetWidth(80); host:SetHeight(170)
        host:SetFrameStrata("FULLSCREEN_DIALOG")
        host:EnableMouse(true)
        bar = CreateFrame("Slider", "DdSlider", host)
        bar:SetFrameLevel(host:GetFrameLevel() + 1)
        bar:SetOrientation("VERTICAL")
        bar:SetMinMaxValues(0, 1)
        bar:SetValueStep(0.01)
        bar:SetValue(0.5)
        bar:SetWidth(16)
        bar:SetHeight(128)
        bar:SetPoint("LEFT", host, "LEFT", 15, 0)
        bar:SetThumbTexture("Interface\\Buttons\\UI-SliderBar-Button-Vertical")
        -- Dewdrop then seats the open value: overlayAlpha is 100 % of a 25 %..100 % range, and
        -- the popout inverts it (`1 - (value-min)/(max-min)`), so the engine value is 0 = the
        -- TOP of a vertical track.
        bar:SetValue(0)
    "#,
    )
    .unwrap();
    s.resolve();

    // host y ∈ [100, 270] ⇒ the bar is centred on y=185, 128 tall ⇒ track y ∈ [121, 249];
    // x: host left 100 + 15 ⇒ [115, 131], so the thumb centres on x=123.
    assert_eq!(
        thumb_rect(&s.extract(), "UI-SliderBar-Button-Vertical"),
        (107.0, 139.0, 217.0, 249.0),
        "a sizeless thumb is its art's 32×32, flush at the track top — not the whole 16×128 track"
    );

    // Grab the thumb at its centre and pull to the bottom of the track.
    s.mouse_button(123.0, 233.0, "LeftButton", true);
    s.mouse_move(123.0, 137.0);
    let v: f32 = s.eval("return DdSlider:GetValue()").unwrap();
    assert!(
        (v - 1.0).abs() < 1e-3,
        "travel is 128−32 = 96, so a 96-unit pull runs the value min→max (got {v})"
    );
}

#[test]
fn slider_setvalue_quantises_onto_the_min_anchored_lattice() {
    // `SetValue` rounds the clamped value onto `min + n·step` (half away from zero, then `__ftol`)
    // before storing, so the lattice is anchored at `min`, not at zero.
    let s = script();
    s.run(
        r#"
        q = CreateFrame("Slider", "SlQuant")
        q:SetMinMaxValues(0.2, 1.2)
        q:SetValueStep(0.5)
    "#,
    )
    .unwrap();
    // The lattice is 0.2, 0.7, 1.2; 0.5 and 1.0 are not on it.
    for (set, want) in [
        (0.6, 0.7),
        (0.95, 0.7),
        (0.4, 0.2),
        (1.2, 1.2),
        (0.2, 0.2),
        (0.0, 0.2), // clamped to min first, then quantised
    ] {
        s.run(&format!("SlQuant:SetValue({set})")).unwrap();
        let v: f32 = s.eval("return SlQuant:GetValue()").unwrap();
        assert!(
            (v - want).abs() < 1e-5,
            "SetValue({set}) settles on {want}, got {v}"
        );
    }
}

#[test]
fn a_zero_step_leaves_the_value_continuous() {
    // A step of 0.0, the constructor's, skips the quantiser: the slider stores what it is handed.
    let s = script();
    s.run(
        r#"
        c = CreateFrame("Slider", "SlCont")
        c:SetMinMaxValues(0, 1)
        c:SetValue(0.375)
    "#,
    )
    .unwrap();
    let v: f32 = s.eval("return SlCont:GetValue()").unwrap();
    assert_eq!(v, 0.375, "no step means no lattice");
    let step: f32 = s.eval("return SlCont:GetValueStep()").unwrap();
    assert_eq!(step, 0.0, "the ctor's step is 0.0, and nothing set one");
}

/// A value less than a step from an end lands on that end exactly (`0x96c0fe`-`0x96c131`), on a
/// range that is not a whole number of steps too.
#[test]
fn a_value_within_a_step_of_an_end_lands_on_it() {
    let s = script();
    s.run(
        r#"
        o = CreateFrame("Slider", "SlOver")
        o:SetMinMaxValues(0, 2.5)
        o:SetValueStep(1)
        w = CreateFrame("Slider", "SlWide")
        w:SetMinMaxValues(0, 0.4)
        w:SetValueStep(1)
        w:SetValue(0.4)
    "#,
    )
    .unwrap();
    for (set, want) in [(2.5, 2.5), (2.0, 2.5), (1.4, 1.0), (0.4, 0.0), (9.0, 2.5)] {
        s.run(&format!("SlOver:SetValue({set})")).unwrap();
        let v: f32 = s.eval("return SlOver:GetValue()").unwrap();
        assert_eq!(v, want, "SetValue({set})");
    }
    // Within a step of both ends, the low one wins.
    assert_eq!(s.eval::<f32>("return SlWide:GetValue()").unwrap(), 0.0);
}

/// The stock scroll bar turns its down button off where `GetValue() - max == 0`, which a step of
/// 0.001 must still reach on any range.
#[test]
fn a_scroll_bars_bottom_is_exactly_its_max_on_the_default_step() {
    let s = script();
    s.run(
        r#"
        b = CreateFrame("Slider", "SlBottom")
        b:SetValueStep(0.001)
    "#,
    )
    .unwrap();
    for max in ["48", "100", "123.4567", "977.1", "0.0005"] {
        let ends: bool = s
            .eval(&format!(
                "b:SetMinMaxValues(0, {max}) b:SetValue(5000) \
                 local _, max = b:GetMinMaxValues() local down = b:GetValue() - max == 0 \
                 b:SetValue(0) return b:GetValue() == 0 and (down or max < 0.001)"
            ))
            .unwrap();
        assert!(ends, "range 0 to {max}");
    }
}

/// `SetValueStep` stores at least `FLT_EPSILON`, and nothing where the step moves by less than two
/// of them (`0x96c1b0`-`0x96c1e0`).
#[test]
fn a_step_of_zero_stores_the_smallest_step() {
    let s = script();
    s.run(
        r#"
        z = CreateFrame("Slider", "SlZero")
        z:SetValueStep(5)
        z:SetValueStep(0)
    "#,
    )
    .unwrap();
    assert_eq!(
        s.eval::<f32>("return z:GetValueStep()").unwrap(),
        f32::EPSILON
    );
}

/// The same value set again on a step of 0.001 fires nothing, and a handler that sets its own value
/// ends (docs/deviations/bugs.md, "Slider: a value set again").
#[test]
fn the_same_value_set_again_fires_nothing_on_the_default_step() {
    let s = script();
    s.run(
        r#"
        fires = 0
        r = CreateFrame("Slider", "SlRepeat")
        r:SetValueStep(0.001)
        r:SetMinMaxValues(0, 200)
        r:SetScript("OnValueChanged", function(self)
            fires = fires + 1
            if fires < 20 then self:SetValue(48) end
        end)
        for _ = 1, 4 do r:SetValue(48) end
        r:SetValue(r:GetValue())
    "#,
    )
    .unwrap();
    assert_eq!(s.eval::<i64>("return fires").unwrap(), 1);
    // The f32 next to 48.
    let value: f32 = s.eval("return r:GetValue()").unwrap();
    assert_eq!(value, 48.0_f32.next_up());
}

#[test]
fn a_faux_scrollframes_rows_snap_and_its_bottom_is_exact() {
    // `FauxScrollFrame_Update` sets the range `(numItems − numToDisplay) · valueStep` and that
    // same step (`UIPanelTemplates.lua:180`), so every drag lands on a row and the bottom is
    // exactly max. 20 items, 10 on screen, 16 units a row: range 0..160, step 16.
    let s = script();
    s.run(
        r#"
        f = CreateFrame("Slider", "SlFaux")
        f:SetMinMaxValues(0, 160)
        f:SetValueStep(16)
    "#,
    )
    .unwrap();
    for (set, want) in [
        (23.9, 16.0), // just under the half-step boundary: the row below
        (24.1, 32.0), // just over it: the row above
        (37.0, 32.0),
        (160.0, 160.0), // the bottom is exact: the range is 10 steps
        (0.0, 0.0),
    ] {
        s.run(&format!("SlFaux:SetValue({set})")).unwrap();
        let v: f32 = s.eval("return SlFaux:GetValue()").unwrap();
        assert_eq!(v, want, "SetValue({set}) snaps to the row at {want}");
        // The row offset; stock rounds it (`UIPanelTemplates.lua:231`), equal on a snapped value.
        let off: f32 = s.eval("return floor(SlFaux:GetValue() / 16)").unwrap();
        assert_eq!(off, (want / 16.0).floor(), "and the row offset follows it");
    }
}

#[test]
fn a_move_inside_one_step_fires_nothing() {
    // The change gate compares against the stored, already quantised value, so a drag within one
    // step's band never reaches `OnValueChanged`.
    let s = script();
    s.run(
        r#"
        fires = 0
        g = CreateFrame("Slider", "SlGate")
        g:SetScript("OnValueChanged", function() fires = fires + 1 end)
        g:SetMinMaxValues(0, 160)
        g:SetValueStep(16)
        g:SetValue(32)      -- first-ever value: always fires
    "#,
    )
    .unwrap();
    assert_eq!(s.eval::<i64>("return fires").unwrap(), 1);
    for v in [30.0, 34.0, 39.9, 24.1] {
        s.run(&format!("SlGate:SetValue({v})")).unwrap();
    }
    assert_eq!(
        s.eval::<i64>("return fires").unwrap(),
        1,
        "four moves inside the 24..40 band are one lattice point: no further fire"
    );
    s.run("SlGate:SetValue(40.1)").unwrap();
    assert_eq!(
        s.eval::<i64>("return fires").unwrap(),
        2,
        "crossing into the next band fires once"
    );
}

#[test]
fn set_value_step_re_quantises_the_held_value_and_can_fire() {
    // `SetValueStep` stores the step and settles a held value on the new lattice through `SetValue`
    // (`0x96c1fb`), and that move fires.
    let s = script();
    s.run(
        r#"
        fires = 0
        v = CreateFrame("Slider", "SlStep")
        v:SetScript("OnValueChanged", function() fires = fires + 1 end)
        v:SetMinMaxValues(0, 100)
        v:SetValue(37)          -- first-ever value: always fires, no step yet, so raw
    "#,
    )
    .unwrap();
    assert_eq!(s.eval::<f32>("return SlStep:GetValue()").unwrap(), 37.0);
    assert_eq!(s.eval::<i64>("return fires").unwrap(), 1);

    // A step arriving after the value snaps it: 37 → 40 on a 10-lattice.
    s.run("SlStep:SetValueStep(10)").unwrap();
    assert_eq!(
        s.eval::<f32>("return SlStep:GetValue()").unwrap(),
        40.0,
        "the step re-quantised a value that was already stored"
    );
    assert_eq!(
        s.eval::<i64>("return fires").unwrap(),
        2,
        "…and the move fired OnValueChanged, exactly as a SetValue would"
    );

    s.run("SlStep:SetValueStep(20)").unwrap();
    assert_eq!(s.eval::<f32>("return SlStep:GetValue()").unwrap(), 40.0);
    assert_eq!(s.eval::<i64>("return fires").unwrap(), 2);
}

#[test]
fn a_step_before_any_range_is_the_whole_call() {
    // With no range the step is stored and nothing else happens, so an `<OnLoad>` that sets a step
    // before a range runs no handler.
    let s = script();
    s.run(
        r#"
        fires = 0
        n = CreateFrame("Slider", "SlNoRange")
        n:SetScript("OnValueChanged", function() fires = fires + 1 end)
        n:SetValueStep(0.25)
    "#,
    )
    .unwrap();
    assert_eq!(
        s.eval::<f32>("return SlNoRange:GetValueStep()").unwrap(),
        0.25
    );
    assert_eq!(s.eval::<i64>("return fires").unwrap(), 0);
    let (min, max): (f32, f32) = s.eval("return SlNoRange:GetMinMaxValues()").unwrap();
    assert_eq!((min, max), (0.0, 0.0), "no range was pushed");
}

/// The Slider's `SetMinMaxValues` runs `OnMinMaxChanged(min, max)` on a new range (`0x96bbb0`,
/// `min` and `min + range`), before the held value re-clamps; a repeat runs nothing (`0x96c484`).
#[test]
fn slider_min_max_changes_fire_on_min_max_changed() {
    let s = script();
    s.run(
        r#"
        log = {}
        sl = CreateFrame("Slider", "RangeSlider")
        sl:SetScript("OnMinMaxChanged", function(self, mn, mx) table.insert(log, "range:" .. mn .. "-" .. mx) end)
        sl:SetScript("OnValueChanged", function(self, v) table.insert(log, "value:" .. v) end)
        sl:SetMinMaxValues(0, 10)
        sl:SetValue(8)
        sl:SetMinMaxValues(0, 10)
        sl:SetMinMaxValues(0, 5)
    "#,
    )
    .unwrap();
    assert_eq!(
        s.eval::<String>("return table.concat(log, ',')").unwrap(),
        "range:0-10,value:8,range:0-5,value:5"
    );
}
