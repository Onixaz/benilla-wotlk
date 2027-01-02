use crate::script::UiScript;

fn script() -> UiScript {
    let s = UiScript::new().unwrap();
    s.run(r#"F = CreateFrame("Frame", "AnimF", UIParent) F:SetSize(10, 10) F:SetPoint("CENTER")"#)
        .unwrap();
    s
}

fn eval(s: &UiScript, code: &str) -> f64 {
    s.eval::<f64>(code).unwrap()
}

#[test]
fn an_alpha_fades_the_frame_and_the_saved_alpha_returns_at_the_end() {
    let mut s = script();
    s.run(
        r#"log = {}
        G = F:CreateAnimationGroup("AnimFGroup")
        A = G:CreateAnimation("Alpha")
        A:SetChange(-1) A:SetDuration(1)
        A:SetScript("OnFinished", function() log[#log + 1] = "anim" end)
        G:SetScript("OnFinished", function(_, r) log[#log + 1] = "group:" .. tostring(r) end)
        G:Play()"#,
    )
    .unwrap();
    assert!(s.eval::<bool>("return G:IsPlaying()").unwrap());
    assert_eq!(
        s.eval::<String>("return G:GetName()").unwrap(),
        "AnimFGroup"
    );
    s.tick(0.5);
    let a = eval(&s, "return F:GetAlpha()");
    assert!((a - 0.5).abs() < 0.01, "half way: {a}");
    s.tick(0.6);
    assert_eq!(
        eval(&s, "return F:GetAlpha()"),
        1.0,
        "restored after the group"
    );
    assert_eq!(
        s.eval::<String>("return table.concat(log, ',')").unwrap(),
        "anim,group:false"
    );
    assert!(!s.eval::<bool>("return G:IsPlaying()").unwrap());
}

/// 12340 saves the effective alpha (`0x491aaa`), restores it as the own one (`0x48ebb7`) and steps
/// from the effective one (`0x48f8e4`), so a parent at byte 127 counts twice while the group plays
/// and the frame keeps 127 as its own after it.
#[test]
fn an_alpha_under_a_faded_parent_steps_from_the_effective_alpha() {
    let mut s = script();
    s.run(
        r#"P = CreateFrame("Frame", nil, UIParent) F:SetParent(P) P:SetAlpha(0.5)
        G = F:CreateAnimationGroup()
        A = G:CreateAnimation("Alpha") A:SetChange(-0.2) A:SetDuration(1)
        G:Play()"#,
    )
    .unwrap();
    let bytes = |s: &UiScript| {
        s.eval::<String>(
            r#"return format("%.2f/%.2f", F:GetAlpha() * 255, F:GetEffectiveAlpha() * 255)"#,
        )
        .unwrap()
    };
    s.tick(0.5);
    // 127 × 127 / 255 = 63, less 51 × 0.5 truncated.
    assert_eq!(bytes(&s), "38.00/18.00");
    s.tick(0.6);
    assert_eq!(bytes(&s), "127.00/63.00");
}

#[test]
fn orders_play_in_turn_with_their_delays() {
    let mut s = script();
    s.run(
        r#"G = F:CreateAnimationGroup()
        A1 = G:CreateAnimation("Alpha") A1:SetChange(-1) A1:SetDuration(0) A1:SetOrder(1)
        A2 = G:CreateAnimation("Alpha") A2:SetChange(1) A2:SetDuration(1) A2:SetOrder(2)
        A2:SetStartDelay(1)
        G:Play()"#,
    )
    .unwrap();
    assert_eq!(eval(&s, "return G:GetDuration()"), 2.0);
    assert_eq!(eval(&s, "return G:GetMaxOrder()"), 2.0);
    s.tick(0.5);
    assert_eq!(
        eval(&s, "return F:GetAlpha()"),
        0.0,
        "the first order took it to 0"
    );
    assert!(s.eval::<bool>("return A2:IsDelaying()").unwrap());
    s.tick(1.0);
    let a = eval(&s, "return F:GetAlpha()");
    assert!((a - 0.5).abs() < 0.01, "the second half way in: {a}");
}

#[test]
fn a_repeating_group_loops_and_stop_ends_it_requested() {
    let mut s = script();
    s.run(
        r#"log = {}
        G = F:CreateAnimationGroup() G:SetLooping("REPEAT")
        A = G:CreateAnimation("Animation") A:SetDuration(1)
        G:SetScript("OnLoop", function(_, st) log[#log + 1] = st end)
        G:SetScript("OnStop", function(_, r) log[#log + 1] = "stop:" .. tostring(r) end)
        G:Play()"#,
    )
    .unwrap();
    s.tick(1.1);
    s.tick(1.0);
    s.run("G:Stop()").unwrap();
    assert_eq!(
        s.eval::<String>("return table.concat(log, ',')").unwrap(),
        "FORWARD,FORWARD,stop:true"
    );
    assert_eq!(s.eval::<String>("return G:GetLoopState()").unwrap(), "NONE");
}

#[test]
fn a_hidden_frame_does_not_tick_its_groups() {
    let mut s = script();
    s.run(
        r#"G = F:CreateAnimationGroup() A = G:CreateAnimation() A:SetDuration(1) G:Play()
        F:Hide()"#,
    )
    .unwrap();
    s.tick(2.0);
    assert!(s.eval::<bool>("return G:IsPlaying()").unwrap());
    s.run("F:Show()").unwrap();
    s.tick(1.1);
    assert!(!s.eval::<bool>("return G:IsPlaying()").unwrap());
}

#[test]
fn a_translation_moves_the_drawn_quad_not_the_layout() {
    let mut s = script();
    s.run(
        r#"T = F:CreateTexture() T:SetAllPoints() T:SetTexture(1, 1, 1)
        G = T:CreateAnimationGroup()
        M = G:CreateAnimation("Translation") M:SetOffset(100, 0) M:SetDuration(1)
        G:Play()"#,
    )
    .unwrap();
    s.resolve();
    let left = eval(&s, "return T:GetLeft()");
    s.tick(0.5);
    s.resolve();
    assert_eq!(eval(&s, "return T:GetLeft()"), left, "the layout stands");
    let quads = s.extract();
    let drawn = quads
        .iter()
        .filter_map(|q| q.rect)
        .any(|r| (f64::from(r.left) - (left + 50.0)).abs() < 0.5);
    assert!(drawn, "no quad moved by half the offset");
}

#[test]
fn xml_groups_bind_their_keys_and_play_from_their_onload() {
    let mut s = UiScript::new().unwrap();
    let doc = crate::framexml::parse(
        r#"<Ui>
        <Frame name="XmlAnimFrame" parent="UIParent">
            <Size x="10" y="10"/>
            <Anchors><Anchor point="CENTER"/></Anchors>
            <Animations>
                <AnimationGroup name="$parentTimer" parentKey="timer">
                    <Animation name="$parentWait" duration="1" order="1" parentKey="wait">
                        <Scripts><OnFinished>done = (done or 0) + 1</OnFinished></Scripts>
                    </Animation>
                    <Scripts><OnLoad>self:Play()</OnLoad></Scripts>
                </AnimationGroup>
                <AnimationGroup parentKey="fade">
                    <Alpha change="-1" duration="0.5" order="1"/>
                </AnimationGroup>
            </Animations>
        </Frame>
        </Ui>"#,
    )
    .unwrap();
    let report = crate::loader::load_in(&s, &doc, "test.xml", &|_| None);
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    assert!(s
        .eval::<bool>("return XmlAnimFrame.timer == XmlAnimFrameTimer and XmlAnimFrame.timer.wait == XmlAnimFrameTimerWait")
        .unwrap());
    assert!(s
        .eval::<bool>("return XmlAnimFrame.timer:IsPlaying()")
        .unwrap());
    assert_eq!(
        s.eval::<String>("return XmlAnimFrame.fade:GetAnimations():GetObjectType()")
            .unwrap(),
        "Alpha"
    );
    s.tick(1.1);
    assert_eq!(eval(&s, "return done"), 1.0);
    assert_eq!(
        s.eval::<String>("return XmlAnimFrameTimerWait:GetRegionParent():GetName()")
            .unwrap(),
        "XmlAnimFrame"
    );
}

/// `CreateTexture(name, layer, template)` loads the virtual texture into the new region, its
/// `<Animations>` included, as `Blizzard_GlyphUI`'s sparkles are made (`GlyphSparkleTexture`).
#[test]
fn a_texture_made_from_a_template_gets_its_animations() {
    let s = UiScript::new().unwrap();
    let doc = crate::framexml::parse(
        r#"<Ui>
        <Texture name="SparkleTemplate" alphaMode="ADD" hidden="true" virtual="true">
            <Size x="13" y="13"/>
            <Animations>
                <AnimationGroup name="$parentAnimGroup" parentKey="animGroup">
                    <Translation name="$parentTranslate" parentKey="translate"/>
                </AnimationGroup>
            </Animations>
        </Texture>
        <Frame name="SparkleHost" parent="UIParent"><Size x="100" y="100"/></Frame>
        </Ui>"#,
    )
    .unwrap();
    let report = crate::loader::load_in(&s, &doc, "test.xml", &|_| None);
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    s.run(
        r#"
        local t = SparkleHost:CreateTexture("SparkleHostSparkle1", "OVERLAY", "SparkleTemplate")
        assert(t.animGroup == SparkleHostSparkle1AnimGroup, "the group binds its key")
        assert(t.animGroup.translate:GetObjectType() == "Translation")
        assert(not t:IsShown(), "hidden as the template says")
        assert(t:GetWidth() == 13, "sized as the template says")
        t.animGroup.translate:SetOffset(10, 20)
        t.animGroup.translate:SetDuration(1)
        t.animGroup.translate:Play()
        assert(t.animGroup:IsPlaying())
        "#,
    )
    .unwrap();
}

/// `F` and the templates in `xml`, which must load clean.
fn script_with(xml: &str) -> UiScript {
    let s = script();
    let report = load(&s, xml);
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    s
}

fn load(s: &UiScript, xml: &str) -> crate::loader::LoadReport {
    let doc = crate::framexml::parse(&format!("<Ui>{xml}</Ui>")).unwrap();
    crate::loader::load_in(s, &doc, "test.xml", &|_| None)
}

const FADE: &str = r#"
    <AnimationGroup name="FadeTemplate" virtual="true" parentKey="fade" looping="REPEAT"
            initialOffsetX="5" initialOffsetY="6">
        <Alpha name="$parentOut" parentKey="out" change="-1" duration="2" order="2"/>
        <Scripts>
            <OnLoad>loads = (loads or "") .. "template:" .. tostring(self:GetName()) .. ";"</OnLoad>
            <OnPlay>played = "template"</OnPlay>
        </Scripts>
    </AnimationGroup>"#;

/// `0x49a060`: the template node loads first, then the group's own node, and the post-load runs
/// once over both.
#[test]
fn an_xml_group_loads_its_template_then_its_own_node() {
    let s = script_with(FADE);
    let report = load(
        &s,
        r#"<Frame name="Host"><Animations>
            <AnimationGroup name="$parentAnim" parentKey="own" inherits="fadetemplate">
                <Alpha change="1" duration="1" order="1"/>
                <Scripts><OnPlay>played = "own"</OnPlay></Scripts>
            </AnimationGroup>
        </Animations></Frame>"#,
    );
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    s.run(
        r#"
        local g = HostAnim
        assert(Host.own == g and Host.fade == g, "both nodes' parentKey")
        assert(g:GetLooping() == "REPEAT")
        local a, b, c = g:GetAnimations()
        assert(a == HostAnimOut and a == g.out, "the template's, under the group's name")
        assert(b:GetChange() == 1 and c == nil, "then the group's own")
        assert(g:GetDuration() == 3 and g:GetMaxOrder() == 2)
        assert(loads == "template:HostAnim;", loads)
        g:Play()
        assert(played == "own", "the group's own script replaces the template's")
        "#,
    )
    .unwrap();
}

/// Every load writes the initial offset, 0 for an absent attribute (`0x49a060`), as an alpha's
/// does its change (`0x49c170`); a rotation's angle stays where the node has none (`0x49bc10`).
#[test]
fn a_second_load_clears_the_offset_and_keeps_what_it_does_not_write() {
    let s = script_with(&format!(
        r#"{FADE}
        <AnimationGroup name="BareTemplate" virtual="true" inherits="FadeTemplate"/>
        <Alpha name="AlphaTemplate" virtual="true" change="-1" duration="2" startDelay="1"/>
        <Rotation name="TurnTemplate" virtual="true" degrees="90">
            <Origin point="TOPLEFT"/>
        </Rotation>
        <AnimationGroup name="Derived" virtual="true">
            <Alpha inherits="AlphaTemplate" duration="3"/>
            <Rotation inherits="TurnTemplate" duration="1"/>
        </AnimationGroup>"#
    ));
    s.run(
        r#"
        local x, y = F:CreateAnimationGroup("One", "FadeTemplate"):GetInitialOffset()
        assert(x == 5 and y == 6, "one load keeps the template's offset")
        x, y = F:CreateAnimationGroup("Two", "BareTemplate"):GetInitialOffset()
        assert(x == 0 and y == 0, "the second load clears it")
        assert(Two:GetLooping() == "REPEAT", "and leaves the looping")
        local alpha, turn = F:CreateAnimationGroup(nil, "Derived"):GetAnimations()
        assert(alpha:GetChange() == 0 and alpha:GetDuration() == 3 and alpha:GetStartDelay() == 1)
        assert(math.abs(turn:GetDegrees() - 90) < 0.001 and turn:GetOrigin() == "TOPLEFT")
        "#,
    )
    .unwrap();
}

/// `0x49e350`: the group is named, loaded and post-loaded before the call returns.
#[test]
fn a_created_group_runs_its_templates_onload_before_the_call_returns() {
    let s = script_with(FADE);
    s.run(
        r#"
        local g = F:CreateAnimationGroup("FadeA", "FadeTemplate")
        assert(loads == "template:FadeA;", tostring(loads))
        assert(g == FadeA and F.fade == g and g.out == FadeAOut)
        assert(g:GetDuration() == 2, "sorted and totalled")
        local t = F:CreateTexture("Tex")
        t:CreateAnimationGroup(nil, "FadeTemplate")
        assert(TexOut ~= nil and t.fade.out == TexOut, "$parent past an unnamed group is its owner")
        "#,
    )
    .unwrap();
}

/// `0x4a7e00`: the template's order stands, one without joins the last order, and the `OnLoad`
/// runs before either.
#[test]
fn a_created_animation_takes_its_templates_order_or_the_last() {
    let mut s = script_with(
        r#"
        <Alpha name="Ordered" virtual="true" change="-0.5" duration="1" order="3"/>
        <Alpha name="Unordered" virtual="true" change="-0.25" duration="2">
            <Scripts><OnLoad>seen = self:GetName() .. self:GetOrder()</OnLoad></Scripts>
        </Alpha>
        <Alpha name="SelfOrdered" virtual="true" change="-0.5" duration="1">
            <Scripts><OnLoad>self:SetOrder(2)</OnLoad></Scripts>
        </Alpha>"#,
    );
    s.run(
        r#"
        G = F:CreateAnimationGroup()
        assert(G:CreateAnimation("Alpha", nil, "Ordered"):GetOrder() == 3)
        local b = G:CreateAnimation("Alpha", "Late", "Unordered")
        assert(b == Late and b:GetOrder() == 3, "the last order")
        assert(seen == "Late0", "no order yet in its OnLoad: " .. tostring(seen))
        assert(G:GetDuration() == 2, "both in one order")
        H = F:CreateAnimationGroup()
        assert(H:CreateAnimation("Alpha", nil, "SelfOrdered"):GetOrder() == 2)
        H:Play()
        "#,
    )
    .unwrap();
    // Listed once, though its `OnLoad` set its order: one step of -0.5, not two.
    s.tick(0.5);
    let a = eval(&s, "return F:GetAlpha()");
    assert!((a - 0.75).abs() < 0.01, "a quarter down: {a}");
}

/// An unknown name and one already loading: a warning in XML (`0x49a060`, `0x49b810`), and the
/// load goes on; an error from Lua, before anything is made (`0x49e350`, `0x4a7e00`).
#[test]
fn unknown_and_recursive_templates_warn_in_xml_and_raise_from_lua() {
    let s = script_with(
        r#"
        <AnimationGroup name="Loop" virtual="true" inherits="LOOP" looping="BOUNCE">
            <Scripts><OnLoad>
                ok, err = pcall(F.CreateAnimationGroup, F, "Inner", "Loop")
                ok2, err2 = pcall(self.CreateAnimation, self, "Alpha", "InnerAnim", "Loop")
            </OnLoad></Scripts>
        </AnimationGroup>"#,
    );
    let report = load(
        &s,
        r#"<Frame name="Host"><Animations>
            <AnimationGroup name="HostA" inherits="Nope"><Alpha inherits="Nada" duration="1"/></AnimationGroup>
            <AnimationGroup name="HostB" inherits="Loop"><Scripts><OnLoad>b = 1</OnLoad></Scripts></AnimationGroup>
        </Animations></Frame>"#,
    );
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    assert_eq!(
        report.warnings,
        [
            "Couldn't find inherited node: Nope",
            "Couldn't find inherited node: Nada",
            "Recursively inherited node: LOOP",
        ]
    );
    s.run(
        r#"
        assert(HostA:GetDuration() == 1 and HostB:GetLooping() == "BOUNCE" and b == 1)
        local function raises(want, f, ...)
            local ok, e = pcall(f, ...)
            assert(not ok and string.find(tostring(e), want, 1, true), tostring(e))
        end
        local count = select('#', F:GetAnimationGroups())
        raises([[AnimF:CreateAnimationGroup(): Couldn't find inherited node "Nope"]],
            F.CreateAnimationGroup, F, "Never", "Nope")
        raises([[<unnamed>:CreateAnimationGroup(): Couldn't find inherited node ""]],
            F.CreateAnimationGroup, CreateFrame("Frame"), nil, "")
        assert(Never == nil and select('#', F:GetAnimationGroups()) == count, "nothing was made")
        F:CreateAnimationGroup("Five", 5) -- only a string is read
        raises([[<unnamed>:CreateAnimation(): Couldn't find inherited node "Nope"]],
            Five.CreateAnimation, F:CreateAnimationGroup(), "Alpha", nil, "Nope")
        -- A Lua load holds its template through the OnLoad, and lets it go after.
        for _ = 1, 2 do
            ok, ok2 = nil, nil
            F:CreateAnimationGroup("Outer", "Loop")
            assert(ok == false and ok2 == false)
            assert(string.find(tostring(err), [[AnimF:CreateAnimationGroup(): Recursively inherited node "Loop"]], 1, true), tostring(err))
            assert(string.find(tostring(err2), [[Outer:CreateAnimation(): Recursively inherited node "Loop"]], 1, true), tostring(err2))
        end
        assert(Inner == nil and InnerAnim == nil)
        "#,
    )
    .unwrap();
}

/// A handler that does not compile is reported from a template applied by Lua too.
#[test]
fn a_templates_broken_handler_is_reported() {
    let mut s = script_with(
        r#"<Alpha name="Broken" virtual="true"><Scripts><OnPlay>this is not Lua</OnPlay></Scripts></Alpha>"#,
    );
    s.run(r#"F:CreateAnimationGroup():CreateAnimation("Alpha", nil, "Broken")"#)
        .unwrap();
    let errors = s.take_errors();
    assert!(
        errors.iter().any(|e| e.contains("compiling <OnPlay>")),
        "{errors:#?}"
    );
}

/// An 80 by 80 texture in the middle of a 200 by 200 frame, with a FontString, playing nothing.
fn icon() -> UiScript {
    let mut s = UiScript::new().unwrap();
    s.run(
        r#"F = CreateFrame("Frame", "IconF", UIParent) F:SetSize(200, 200) F:SetPoint("CENTER")
        T = F:CreateTexture() T:SetSize(80, 80) T:SetPoint("CENTER") T:SetTexture("icon")
        function play(owner, kind)
            local g = owner:CreateAnimationGroup()
            local a = g:CreateAnimation(kind)
            a:SetDuration(1) a:SetEndDelay(10)
            g:Play()
            return a, g
        end"#,
    )
    .unwrap();
    s.resolve();
    s
}

/// The `icon` texture's drawn corners from its centre at rest: TL, TR, BR, BL.
fn drawn(s: &mut UiScript) -> [[f32; 2]; 4] {
    s.resolve();
    let cx: f64 = eval(s, "return (F:GetLeft() + F:GetRight()) / 2");
    let cy: f64 = eval(s, "return (F:GetBottom() + F:GetTop()) / 2");
    let quads = s.extract();
    let q = quads
        .iter()
        .find(|q| {
            matches!(&q.content, crate::script::QuadContent::Texture { path: Some(p), .. } if p == "icon")
        })
        .expect("the icon draws");
    let r = q.rect.unwrap();
    let c = q.corners.as_deref().copied().unwrap_or([
        [r.left, r.top],
        [r.right, r.top],
        [r.right, r.bottom],
        [r.left, r.bottom],
    ]);
    c.map(|[x, y]| [x - cx as f32, y - cy as f32])
}

#[track_caller]
fn at(s: &mut UiScript, want: [[f32; 2]; 4]) {
    let got = drawn(s);
    let near = got
        .iter()
        .flatten()
        .zip(want.iter().flatten())
        .all(|(a, b)| (a - b).abs() < 0.01);
    assert!(near, "drawn at {got:?}, want {want:?}");
}

const REST: [[f32; 2]; 4] = [[-40.0, 40.0], [40.0, 40.0], [40.0, -40.0], [-40.0, -40.0]];

/// `0x48ba80`: counter-clockwise about the origin.
#[test]
fn a_rotation_turns_the_quad_about_its_origin() {
    let mut s = icon();
    s.run(r#"A = play(T, "Rotation") A:SetDegrees(90)"#)
        .unwrap();
    s.tick(1.0);
    // The top left corner goes to the bottom left.
    at(
        &mut s,
        [[-40.0, -40.0], [-40.0, 40.0], [40.0, 40.0], [40.0, -40.0]],
    );

    let mut s = icon();
    s.run(r#"A = play(T, "Rotation") A:SetDegrees(180) A:SetOrigin("BOTTOMLEFT", 0, 0)"#)
        .unwrap();
    s.tick(0.5);
    at(
        &mut s,
        [
            [-120.0, -40.0],
            [-120.0, 40.0],
            [-40.0, 40.0],
            [-40.0, -40.0],
        ],
    );
}

/// `0x48bb80`: each corner's distance from the origin grows by `(scale - 1) * progress`.
#[test]
fn a_scale_grows_the_quad_from_its_origin_with_progress() {
    let mut s = icon();
    s.run(r#"A = play(T, "Scale") A:SetScale(2, 2)"#).unwrap();
    s.tick(0.5);
    at(
        &mut s,
        [[-60.0, 60.0], [60.0, 60.0], [60.0, -60.0], [-60.0, -60.0]],
    );

    let mut s = icon();
    s.run(r#"A = play(T, "Scale") A:SetScale(1.5, 0.5) A:SetOrigin("TOPLEFT", 10, 0)"#)
        .unwrap();
    s.tick(1.0);
    at(
        &mut s,
        [[-45.0, 40.0], [75.0, 40.0], [75.0, 0.0], [-45.0, 0.0]],
    );
}

/// `0x48b890`: the origin is a point of the quad as the earlier animations left it, plus the offset
/// turned with it.
#[test]
fn an_animation_after_a_rotation_uses_the_turned_origin() {
    let mut s = icon();
    s.run(
        r#"R = play(T, "Rotation") R:SetDegrees(90)
        S = play(T, "Scale") S:SetScale(2, 2) S:SetOrigin("TOPRIGHT", 10, 0)"#,
    )
    .unwrap();
    s.tick(1.0);
    // Turned, the top right corner is at (-40, 40) and the offset points up: origin (-40, 50).
    at(
        &mut s,
        [
            [-40.0, -130.0],
            [-40.0, 30.0],
            [120.0, 30.0],
            [120.0, -130.0],
        ],
    );
}

/// `0x490770` restores a child frame's quads in its own layer update, after the parent's group
/// moved them: as 12340 draws it, only the frame's own texture and text move.
#[test]
fn a_frames_effect_moves_its_own_regions_and_leaves_a_child_frame_at_rest() {
    let mut s = icon();
    s.run(
        r#"S = F:CreateFontString() S:SetFont("Fonts/FRIZQT__.TTF", 12) S:SetPoint("CENTER") S:SetText("own")
        C = CreateFrame("Frame", nil, F) C:SetAllPoints()
        U = C:CreateTexture() U:SetSize(20, 20) U:SetPoint("CENTER") U:SetTexture("child")
        V = C:CreateFontString() V:SetFont("Fonts/FRIZQT__.TTF", 12) V:SetPoint("CENTER") V:SetText("word")
        A, G = play(F, "Rotation") A:SetDegrees(90) A:SetOrigin("CENTER", 0, 0)
        B = G:CreateAnimation("Scale") B:SetScale(3, 3) B:SetDuration(1) B:SetEndDelay(10)
        M = G:CreateAnimation("Translation") M:SetOffset(0, 60) M:SetDuration(1) M:SetEndDelay(10)
        G:Stop() G:Play()"#,
    )
    .unwrap();
    // The other quads by what they show: the rect and whether it turned.
    let quad = |s: &mut UiScript, want: &str| {
        use crate::script::QuadContent;
        s.resolve();
        let quads = s.extract();
        let q = quads
            .iter()
            .find(|q| match &q.content {
                QuadContent::Texture { path: Some(p), .. } => p == want,
                QuadContent::Text { text: Some(t), .. } => t == want,
                _ => false,
            })
            .expect("it draws");
        (q.rect.unwrap(), q.corners.is_some())
    };
    let [own, child, word] = ["own", "child", "word"].map(str::to_string);
    let still = quad(&mut s, &own).0;
    let child_still = quad(&mut s, &child);
    let word_still = s
        .extract()
        .iter()
        .find(|q| matches!(&q.content, crate::script::QuadContent::Text { text: Some(t), .. } if *t == word))
        .and_then(|q| q.rect)
        .unwrap();
    s.tick(1.0);
    at(
        &mut s,
        [
            [-120.0, -60.0],
            [-120.0, 180.0],
            [120.0, 180.0],
            [120.0, -60.0],
        ],
    );
    let (moved, turned) = quad(&mut s, &own);
    assert!(!turned, "a FontString does not turn");
    assert_eq!(
        (
            moved.left,
            moved.right,
            moved.top - still.top,
            moved.height()
        ),
        (still.left, still.right, 60.0, still.height())
    );
    assert_eq!(quad(&mut s, &child), child_still);
    let word_now = s
        .extract()
        .iter()
        .find(|q| matches!(&q.content, crate::script::QuadContent::Text { text: Some(t), .. } if *t == word))
        .and_then(|q| q.rect);
    assert_eq!(word_now, Some(word_still));
    s.run("G:Stop()").unwrap();
    s.tick(0.1);
    at(&mut s, REST);
    assert_eq!(quad(&mut s, &own).0, still);
}

/// A child frame the walk updates before its parent, by level or stratum, is restored first and so
/// keeps the parent's move.
#[test]
fn a_child_frame_updated_before_its_parent_keeps_the_parents_move() {
    for below in [
        "C:SetFrameLevel(F:GetFrameLevel() - 1)",
        "F:SetFrameStrata('HIGH') C:SetFrameStrata('LOW')",
    ] {
        let mut s = icon();
        s.run(&format!(
            r#"F:SetFrameLevel(5)
            C = CreateFrame("Frame", nil, F) C:SetAllPoints()
            T:SetParent(C) T:ClearAllPoints() T:SetPoint("CENTER")
            {below}
            M = play(F, "Translation") M:SetOffset(0, 60)"#
        ))
        .unwrap();
        s.tick(1.0);
        at(&mut s, REST.map(|[x, y]| [x, y + 60.0]));
    }
}

/// `0x497720`, `0x4980d0`, and the usage errors of `0x4a6650`, `0x4a6340`, `0x4a6410`, `0x4a61f0`.
#[test]
fn scale_floors_at_a_thousandth_and_the_setters_raise_their_usage() {
    let s = icon();
    s.run(
        r#"S = T:CreateAnimationGroup():CreateAnimation("Scale", "Sc")
        R = T:CreateAnimationGroup():CreateAnimation("Rotation", "Ro")"#,
    )
    .unwrap();
    for (x, y) in [("0", "0"), ("-2", "0.0005")] {
        s.run(&format!("S:SetScale({x}, {y})")).unwrap();
        assert_eq!(
            s.eval::<String>("return format('%.14g %.14g', S:GetScale())")
                .unwrap(),
            "0.00099998712539673 0.00099998712539673"
        );
    }
    s.run("S:SetScale('1.5', 0.5)").unwrap();
    assert_eq!(eval(&s, "local x = S:GetScale() return x"), 1.5);
    for (call, usage) in [
        ("S:SetScale(2)", "Usage: Sc:SetScale(x, y)"),
        ("S:SetScale(2, 'a')", "Usage: Sc:SetScale(x, y)"),
        ("R:SetDegrees()", "Usage: Ro:SetDegrees(degrees)"),
        ("R:SetRadians({})", "Usage: Ro:SetRadians(radians)"),
        (
            "R:SetOrigin('TOP', 1)",
            "Usage: Ro:SetOrigin(point, offsetX, offsetY)",
        ),
        (
            "S:SetOrigin(nil, 1, 1)",
            "Usage: Sc:SetOrigin(point, offsetX, offsetY)",
        ),
    ] {
        let e = s.run(call).unwrap_err().to_string();
        assert!(e.contains(usage), "{call}: {e}");
    }
}

/// A loop that overran undoes the full apply (`0x49b679`) before the next pass, so the quad is the
/// new pass's alone, never flipped (`docs/DEVIATIONS.md`, "Bugs in 12340").
#[test]
fn a_scale_loop_overrun_takes_the_full_scale_back() {
    let mut s = icon();
    s.run(
        r#"local g = T:CreateAnimationGroup() g:SetLooping("REPEAT")
        local a = g:CreateAnimation("Scale") a:SetScale(2, 2) a:SetDuration(1)
        g:Play()"#,
    )
    .unwrap();
    s.tick(1.25);
    // 80 doubled, halved back, then the new pass at a quarter: 100 across, upright.
    at(&mut s, REST.map(|p| p.map(|v| v * 1.25)));
}

/// The lengths are tested in layout units (1280 UI units at 4:3): an offset under 0.625 UI units is
/// none (`0x497ff0`, `0x4981f0`, `0x4985a0`), an origin's under 0.442 is kept and not used
/// (`0x48b9ca`).
#[test]
fn a_short_offset_is_none() {
    let s = icon();
    s.run(
        r#"M, G = play(T, "Translation") P = T:CreateAnimationGroup():CreateAnimation("Path")
        C = P:CreateControlPoint()"#,
    )
    .unwrap();
    for (x, want) in [(0.62, 0.0), (0.63, 0.63)] {
        for (set, get) in [
            ("M:SetOffset", "M:GetOffset"),
            ("C:SetOffset", "C:GetOffset"),
            ("G:SetInitialOffset", "G:GetInitialOffset"),
        ] {
            s.run(&format!("{set}({x}, 0)")).unwrap();
            let kept: f64 = eval(&s, &format!("local x = {get}() return x"));
            assert!((kept - want).abs() < 1e-6, "{set}({x}): {kept}");
        }
    }

    for (x, shift) in [(0.44, 0.0), (0.45, -0.45)] {
        let mut s = icon();
        s.run(&format!(
            r#"A = play(T, "Scale") A:SetScale(2, 2) A:SetOrigin("CENTER", {x}, 0)"#
        ))
        .unwrap();
        s.tick(1.0);
        at(&mut s, REST.map(|[cx, cy]| [cx * 2.0 + shift, cy * 2.0]));
        let kept: f64 = eval(&s, "local _, x = A:GetOrigin() return x");
        assert!((kept - x).abs() < 1e-6, "{kept}");
    }
}

/// `0x49bd20`: the XML factors take the floor, an absent one too.
#[test]
fn an_xml_scale_takes_the_floor() {
    let s = UiScript::new().unwrap();
    let doc = crate::framexml::parse(
        r#"<Ui><Frame name="XmlScaleF" parent="UIParent"><Animations>
            <AnimationGroup parentKey="g"><Scale parentKey="s" scaleX="2" duration="1"/>
            <Scale parentKey="low" scaleX="0.0x" scaleY="" duration="1"/></AnimationGroup>
        </Animations></Frame></Ui>"#,
    )
    .unwrap();
    let report = crate::loader::load_in(&s, &doc, "test.xml", &|_| None);
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    assert_eq!(
        s.eval::<String>("return format('%.14g %.14g', XmlScaleF.g.s:GetScale())")
            .unwrap(),
        "2 0.00099998712539673"
    );
    // The warning quotes the attribute as written; an empty one has none.
    let low: Vec<_> = report
        .warnings
        .iter()
        .filter(|w| w.contains("Invalid scale"))
        .collect();
    assert_eq!(low.len(), 1, "{low:?}");
    assert!(
        low[0].ends_with("Invalid scaleX value: 0.0x. Value must be at least 0.001."),
        "{low:?}"
    );
}

/// `0x49bf00`, `0x4987e0`: a Path's curve and control points, each point named, keyed and placed by
/// its node. No order is read; the post-load numbers them as they stand (`0x49af20`).
#[test]
fn an_xml_path_builds_its_curve_and_control_points() {
    let s = script();
    let report = load(
        &s,
        r#"
        <ControlPoint name="PointTemplate" virtual="true" parentKey="from" offsetX="9" offsetY="9"/>
        <Path name="PathTemplate" virtual="true" curve="smooth" duration="1">
            <ControlPoints><ControlPoint offsetX="1" offsetY="2"/></ControlPoints>
            <Scripts><OnLoad>orders = select('#', self:GetControlPoints()) .. ":" .. self:GetMaxOrder()</OnLoad></Scripts>
        </Path>
        <Frame name="Host"><Animations><AnimationGroup name="$parentAnim">
            <Path name="$parentPath" inherits="PathTemplate">
                <ControlPoints>
                    <ControlPoint name="$parentA" parentKey="a" offsetX="30" offsetY="-40" order="7"/>
                    <ControlPoint inherits="PointTemplate" offsetX="5"/>
                    <Nonsense/>
                </ControlPoints>
            </Path>
            <Path curve="wavy"/>
        </AnimationGroup></Animations></Frame>"#,
    );
    assert!(report.errors.is_empty(), "{:#?}", report.errors);
    assert_eq!(report.warnings.len(), 2, "{:#?}", report.warnings);
    assert!(report.warnings[0].ends_with("Unknown child node in ControlPoints element: Nonsense"));
    assert!(report.warnings[1].ends_with("Invalid curve value: wavy"));
    s.run(
        r#"
        local p = HostAnimPath
        assert(p:GetCurve() == "SMOOTH", "the template's curve stands")
        local one, two, three, four = p:GetControlPoints()
        assert(three and not four)
        assert(two == HostAnimPathA and p.a == two and p.from == three)
        assert(one:GetOrder() == 1 and two:GetOrder() == 2 and three:GetOrder() == 3)
        assert(orders == "3:3", "ordered before the OnLoad: " .. tostring(orders))
        local x, y = one:GetOffset() assert(x == 1 and y == 2)
        x, y = two:GetOffset() assert(x == 30 and y == -40)
        x, y = three:GetOffset() assert(x == 5 and y == 0, "the second load clears the template's y")
        "#,
    )
    .unwrap();
}

/// `CreateControlPoint([name [, inherits [, order]]])` (`0x4a7bf0`).
#[test]
fn a_created_control_point_loads_its_template() {
    let s = script_with(
        r#"
        <ControlPoint name="PointTemplate" virtual="true" parentKey="key" offsetX="3" offsetY="4"/>
        <ControlPoint name="LoopPoint" virtual="true" inherits="LoopPoint" offsetX="6"/>"#,
    );
    s.run(
        r#"
        P = F:CreateAnimationGroup():CreateAnimation("Path", "ThePath")
        local a = P:CreateControlPoint("$parentA", "PointTemplate", 4)
        assert(a == ThePathA and P.key == a and a:GetOrder() == 4)
        local x, y = a:GetOffset() assert(x == 3 and y == 4)
        assert(P:CreateControlPoint(nil, "LoopPoint"):GetOffset() == 6, "a loop only warns")
        local n = select('#', P:GetControlPoints())
        local ok, e = pcall(P.CreateControlPoint, P, "Never", "Nope")
        assert(not ok and string.find(tostring(e),
            [[ThePath:CreateControlPoint(): Couldn't find inherited node "Nope"]], 1, true), tostring(e))
        assert(Never == nil and select('#', P:GetControlPoints()) == n, "nothing was made")
        "#,
    )
    .unwrap();
}

/// A name given to a create call expands a leading `$parent` to the first name above (`0x48b540`).
#[test]
fn a_created_name_expands_its_parent_token() {
    let s = script();
    s.run(
        r#"
        local g = F:CreateAnimationGroup("$parentGroup")
        assert(g == AnimFGroup and g:GetName() == "AnimFGroup")
        assert(g:CreateAnimation("Alpha", "$PARENTFade") == AnimFGroupFade)
        local bare = F:CreateTexture():CreateAnimationGroup()
        assert(bare:CreateAnimation("Alpha", "$parentDeep") == AnimFDeep, "past the unnamed ones")
        F:CreateTexture("Tex"):CreateAnimationGroup("$parentSpin")
        assert(TexSpin ~= nil)
        CreateFrame("Frame"):CreateAnimationGroup("$parentLost")
        assert(TopLost ~= nil, "no name above")
        assert(F:CreateAnimationGroup(5):GetName() == "5" and F:CreateAnimationGroup(""):GetName() == nil)
        "#,
    )
    .unwrap();
}
