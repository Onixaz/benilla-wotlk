//! Loader tests.

mod loader_tests {
    use crate::framexml;
    use crate::loader::*;
    use crate::order::ZTarget;
    use crate::script::{QuadContent, UiScript};

    fn no_files(_: &str) -> Option<Vec<u8>> {
        None
    }

    fn parse(text: &str) -> framexml::ParsedDocument {
        framexml::parse(text).expect("valid FrameXML")
    }

    /// The cooldown's XML load (`0x5eb0c0`): `reverse` and `drawEdge` reach the sweep, through a
    /// template as `TargetFrame.xml`'s aura cooldowns declare them; a bare one keeps both off.
    #[test]
    fn the_cooldown_xml_attributes_set_reverse_and_draw_edge() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Cooldown name="AuraCooldownTemplate" reverse="true" drawEdge="true" virtual="true">
                    <Size><AbsDimension x="21" y="21"/></Size>
                </Cooldown>
                <Frame name="AuraHost">
                    <Size><AbsDimension x="21" y="21"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                    <Frames>
                        <Cooldown name="$parentCooldown" inherits="AuraCooldownTemplate"/>
                        <Cooldown name="$parentForward" inherits="AuraCooldownTemplate"
                                  reverse="false"/>
                        <Cooldown name="$parentBare"/>
                        <Cooldown name="$parentYes" reverse="Yes" drawEdge="0"/>
                    </Frames>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let flags: (bool, bool, bool, bool, bool, bool, bool, bool) = s
            .eval(
                r#"
            return AuraHostCooldown:GetReverse(), AuraHostCooldown:GetDrawEdge(),
                   AuraHostForward:GetReverse(), AuraHostForward:GetDrawEdge(),
                   AuraHostBare:GetReverse(), AuraHostBare:GetDrawEdge(),
                   AuraHostYes:GetReverse(), AuraHostYes:GetDrawEdge()
        "#,
            )
            .unwrap();
        assert_eq!(
            flags,
            (true, true, false, true, false, false, true, false),
            "inherited, overridden, bare, first-character parse"
        );
    }

    /// `<Gradient>` is the four vertex colours (`0x486936`): over a `<Color>` solid as
    /// `CreditsFrame.xml` declares it, MinColor at the bottom. A `<Color>` beside a `file=`, and
    /// an `alpha=`, write those slots after it and replace it (`0x486a04`, `0x486ad1`).
    #[test]
    fn an_xml_gradient_colours_the_corners_until_a_later_colour() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let gradient = r#"<Gradient orientation="VERTICAL">
            <MinColor r="0" g="0" b="0" a="1"/><MaxColor r="0" g="0" b="0" a="0"/>
        </Gradient>"#;
        let texture = |name: &str, attrs: &str| {
            format!(
                r#"<Texture name="{name}" {attrs}><Size><AbsDimension x="8" y="8"/></Size>
                <Anchors><Anchor point="CENTER"/></Anchors>
                <Color r="1" g="0.5" b="1"/>{gradient}</Texture>"#
            )
        };
        let doc = parse(&format!(
            r#"<Ui><Frame name="GradHost">
                <Size><AbsDimension x="8" y="8"/></Size>
                <Anchors><Anchor point="CENTER"/></Anchors>
                <Layers><Layer level="ARTWORK">{}{}{}</Layer></Layers>
            </Frame></Ui>"#,
            texture("Solid", ""),
            texture("Filed", r#"file="Interface\X""#),
            texture("Faded", r#"alpha="1""#),
        ));
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        s.resolve();
        let drawn: Vec<_> = s
            .extract()
            .into_iter()
            .filter_map(|q| match q.content {
                QuadContent::Texture {
                    color, gradient, ..
                } => Some((color, gradient.map(|g| *g))),
                _ => None,
            })
            .collect();
        let (top, bottom) = ([0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(
            drawn,
            [
                (Some([1.0, 0.5, 1.0, 1.0]), Some([top, top, bottom, bottom])),
                (Some([1.0, 0.5, 1.0, 1.0]), None),
                // The solid times the white `alpha=` left.
                (Some([1.0, 0.5, 1.0, 1.0]), None),
            ]
        );
    }

    /// The minimap's XML load: `minimapArrowModel` goes to engine children 1-8,
    /// `minimapPlayerModel` to child 9 alone (`[Minimap+0x338]`); without the attributes the
    /// engine's default models stand. `Minimap.xml:97` sets both.
    #[test]
    fn the_minimap_model_attributes_name_the_nine_engine_children() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Minimap name="Minimap"
                         minimapArrowModel="Interface\Minimap\Rotating-MinimapArrow.mdl"
                         minimapPlayerModel="Interface\Minimap\MinimapArrow.mdl">
                    <Size><AbsDimension x="140" y="140"/></Size>
                    <Anchors><Anchor point="TOPRIGHT"/></Anchors>
                    <Frames>
                        <Frame name="MiniMapPingHost"/>
                    </Frames>
                </Minimap>
                <Minimap name="BareMinimap">
                    <Size><AbsDimension x="140" y="140"/></Size>
                    <Anchors><Anchor point="TOPLEFT"/></Anchors>
                </Minimap>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);

        for i in 1..=8 {
            assert_eq!(
                s.eval::<String>(&format!(
                    "return ({{Minimap:GetChildren()}})[{i}]:GetModel()"
                ))
                .unwrap(),
                "Interface\\Minimap\\Rotating-MinimapArrow.mdl",
                "engine child {i} takes minimapArrowModel"
            );
        }
        assert_eq!(
            s.eval::<String>("return ({Minimap:GetChildren()})[9]:GetModel()")
                .unwrap(),
            "Interface\\Minimap\\MinimapArrow.mdl",
            "child 9 — [Minimap+0x338] — takes minimapPlayerModel alone"
        );

        // The `<Frames>` child comes after the nine: the factory runs before the descent and both
        // append at the tail.
        assert_eq!(
            s.eval::<String>("return ({Minimap:GetChildren()})[10]:GetName()")
                .unwrap(),
            "MiniMapPingHost"
        );

        assert_eq!(
            s.eval::<String>("return ({BareMinimap:GetChildren()})[1]:GetModel()")
                .unwrap(),
            crate::widget::MINIMAP_DEFAULT_ARROW_MODEL
        );
        assert_eq!(
            s.eval::<String>("return ({BareMinimap:GetChildren()})[9]:GetModel()")
                .unwrap(),
            crate::widget::MINIMAP_DEFAULT_PLAYER_MODEL
        );
    }

    /// The stock FrameXML attaches with `parent=`; a `relativeTo`-less anchor measures from it.
    #[test]
    fn a_top_level_parent_attribute_attaches_and_anchors() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Frame name="Host">
                    <Size><AbsDimension x="200" y="100"/></Size>
                    <Anchors>
                        <Anchor point="TOPLEFT" relativePoint="TOPLEFT">
                            <Offset><AbsDimension x="100" y="-50"/></Offset>
                        </Anchor>
                    </Anchors>
                </Frame>
                <Frame name="Attached" parent="Host">
                    <Size><AbsDimension x="20" y="20"/></Size>
                    <Anchors>
                        <Anchor point="TOPLEFT">
                            <Offset><AbsDimension x="5" y="-5"/></Offset>
                        </Anchor>
                    </Anchors>
                </Frame>
                <Frame name="Orphan" parent="NoSuchFrame">
                    <Size><AbsDimension x="10" y="10"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        s.resolve();

        assert_eq!(
            s.eval::<String>("return Attached:GetParent():GetName()")
                .unwrap(),
            "Host",
            "the attribute supplied the parent"
        );
        // Host's TOPLEFT is screen (100, 550) in y-up; Attached hangs 5 in and 5 down from it.
        assert_eq!(
            s.eval::<(f64, f64)>("return Attached:GetLeft(), Attached:GetTop()")
                .unwrap(),
            (105.0, 545.0),
            "a relativeTo-less anchor measures from the PARENT, not the screen"
        );

        assert!(s.eval::<bool>("return Orphan ~= nil").unwrap());
        assert!(s.eval::<bool>("return Orphan:GetParent() == nil").unwrap());
        assert!(
            report.warnings.iter().any(|w| w.contains("NoSuchFrame")),
            "the unresolvable parent is named in a warning: {:?}",
            report.warnings
        );

        // A global that is not a frame is the same miss, not a raise.
        s.run("NotAFrame = { some = 'table' }").unwrap();
        let doc2 = parse(
            r#"<Ui>
                <Frame name="Confused" parent="NotAFrame">
                    <Size><AbsDimension x="10" y="10"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                </Frame>
            </Ui>"#,
        );
        let report2 = load(&s, &doc2, &no_files);
        assert!(report2.errors.is_empty(), "{:?}", report2.errors);
        assert!(s.eval::<bool>("return Confused ~= nil").unwrap());
        assert!(s
            .eval::<bool>("return Confused:GetParent() == nil")
            .unwrap());
        assert!(
            report2.warnings.iter().any(|w| w.contains("NotAFrame")),
            "a non-frame global of the right name is named too: {:?}",
            report2.warnings
        );
    }

    /// A miss stores 0 over the default parent, so the frame is built parentless; an empty
    /// `parent=""` keeps the default silently.
    #[test]
    fn a_parent_attribute_that_misses_leaves_the_frame_parentless() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Frame name="Enclosing">
                    <Size><AbsDimension x="200" y="100"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                    <Frames>
                        <Frame name="$parentMissed" parent="NotLoadedYet">
                            <Size><AbsDimension x="10" y="10"/></Size>
                            <Anchors><Anchor point="CENTER"/></Anchors>
                        </Frame>
                        <Frame name="$parentEmpty" parent="">
                            <Size><AbsDimension x="10" y="10"/></Size>
                            <Anchors><Anchor point="CENTER"/></Anchors>
                        </Frame>
                    </Frames>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        s.resolve();

        assert!(s.eval::<bool>("return TopMissed ~= nil").unwrap());
        assert!(
            s.eval::<bool>("return TopMissed:GetParent() == nil")
                .unwrap(),
            "a parent= that names nothing nulls the parent; it does not fall back"
        );
        // With no parent, `$parent` falls to the `"Top"` seed: `TopMissed`.
        assert!(s.eval::<bool>("return EnclosingMissed == nil").unwrap());
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w == "Couldn't find frame parent: NotLoadedYet"),
            "logged in the reference's own words: {:?}",
            report.warnings
        );

        assert_eq!(
            s.eval::<String>("return EnclosingEmpty:GetParent():GetName()")
                .unwrap(),
            "Enclosing",
            "parent=\"\" keeps the enclosing parent"
        );
        assert!(
            !report.warnings.iter().any(|w| w.contains("Empty")),
            "and says nothing about it: {:?}",
            report.warnings
        );
    }

    /// The reference attaches the parent before it applies `name=`, and `$parent` walks the real
    /// parent chain; `parent=` itself is never expanded.
    #[test]
    fn a_dollar_parent_name_resolves_against_the_parent_attribute() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Frame name="PlayerFrame">
                    <Size><AbsDimension x="200" y="100"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                </Frame>
                <Frame name="$parentClassIcon" parent="PlayerFrame">
                    <Size><AbsDimension x="20" y="20"/></Size>
                    <Anchors><Anchor point="TOPRIGHT"/></Anchors>
                    <Frames>
                        <Frame name="$parentDot">
                            <Size><AbsDimension x="4" y="4"/></Size>
                            <Anchors><Anchor point="CENTER"/></Anchors>
                        </Frame>
                    </Frames>
                </Frame>
                <Frame name="$parentLoose">
                    <Size><AbsDimension x="10" y="10"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                </Frame>
                <Frame name="Literal" parent="$parentPlayerFrame">
                    <Size><AbsDimension x="10" y="10"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        s.resolve();

        assert!(
            s.eval::<bool>("return PlayerFrameClassIcon ~= nil")
                .unwrap(),
            "the top-level $parent name took the parent= frame's name, not the lexical \"Top\""
        );
        assert!(s.eval::<bool>("return TopClassIcon == nil").unwrap());
        assert_eq!(
            s.eval::<String>("return PlayerFrameClassIcon:GetParent():GetName()")
                .unwrap(),
            "PlayerFrame",
            "and it is really attached there"
        );
        assert!(
            s.eval::<bool>("return PlayerFrameClassIconDot ~= nil")
                .unwrap(),
            "a nested child composes off the CORRECTED name"
        );

        // No attribute, no lexical parent: the `"Top"` seed.
        assert!(s.eval::<bool>("return TopLoose ~= nil").unwrap());

        // `parent=` is taken literally, so this one misses.
        assert!(s.eval::<bool>("return Literal:GetParent() == nil").unwrap());
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("$parentPlayerFrame")),
            "the unexpanded attribute is named verbatim in the warning: {:?}",
            report.warnings
        );
    }

    /// Names, `$parent`, bottom-up `OnLoad` and the anchored texture rect, end to end.
    #[test]
    fn synthetic_full_document_materializes() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.run("loadorder = {}").unwrap();

        let doc = parse(
            r#"<Ui>
                <Frame name="MyTemplate" virtual="true">
                    <Size><AbsDimension x="200" y="100"/></Size>
                </Frame>
                <Frame name="MyFrame" inherits="MyTemplate">
                    <Anchors>
                        <Anchor point="TOPLEFT" relativePoint="TOPLEFT">
                            <Offset><AbsDimension x="10" y="-20"/></Offset>
                        </Anchor>
                    </Anchors>
                    <Layers>
                        <Layer level="ARTWORK">
                            <Texture name="$parentTex">
                                <Color r="1" g="0" b="0" a="1"/>
                            </Texture>
                        </Layer>
                    </Layers>
                    <Frames>
                        <Frame name="$parentChild">
                            <Scripts>
                                <OnLoad>table.insert(loadorder, "child"); ChildLoaded = this:GetName()</OnLoad>
                            </Scripts>
                        </Frame>
                    </Frames>
                    <Scripts>
                        <OnLoad>table.insert(loadorder, "parent"); ParentLoaded = this:GetName()</OnLoad>
                    </Scripts>
                </Frame>
            </Ui>"#,
        );

        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(report.frames, 2, "parent + child materialized");

        assert!(s.eval::<bool>("return MyFrame ~= nil").unwrap());
        assert!(s.eval::<bool>("return MyFrameChild ~= nil").unwrap());
        assert!(s.eval::<bool>("return MyFrameTex ~= nil").unwrap());

        // Both handlers read their frame from `this`.
        assert_eq!(
            s.eval::<String>("return ChildLoaded").unwrap(),
            "MyFrameChild"
        );
        assert_eq!(s.eval::<String>("return ParentLoaded").unwrap(), "MyFrame");

        // Bottom-up: the child's OnLoad ran before the parent's.
        let order: Vec<String> = s.eval("return loadorder").unwrap();
        assert_eq!(order, vec!["child".to_string(), "parent".to_string()]);

        // TOPLEFT+(10,-20), 200x100 on 800x600: bottom 480, left 10, top 580, right 210.
        s.resolve();
        let quads = s.extract();
        let tex = quads
            .iter()
            .find(|q| matches!(&q.content, QuadContent::Texture { color: Some(_), .. }))
            .expect("the coloured texture quad");
        assert!(
            matches!(&tex.content, QuadContent::Texture { color: Some(c), path: None, .. } if *c == [1.0, 0.0, 0.0, 1.0])
        );
        assert_eq!(
            tex.rect,
            Some(crate::layout::Rect::new(480.0, 10.0, 580.0, 210.0))
        );
    }

    /// All three colour elements write the shared normal font (`0x96f8d0`), the last one winning,
    /// and `<PushedTextOffset>` sets the offset.
    #[test]
    fn a_button_s_xml_colours_write_its_normal_font() {
        let s = UiScript::new().unwrap();
        s.register_font_object(
            "SharedRow",
            crate::script::FontObject {
                color: Some([1.0, 1.0, 1.0, 1.0]),
                ..Default::default()
            },
        );
        let doc = parse(
            r#"<Ui>
                <Button name="Colored">
                    <NormalFont style="SharedRow"/>
                    <NormalColor r="0.5" g="0.5" b="0.5"/>
                    <PushedTextOffset><AbsDimension x="3" y="-4"/></PushedTextOffset>
                </Button>
                <Button name="Fontless">
                    <HighlightColor r="0.1" g="0.1" b="0.1"/>
                </Button>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(
            s.eval::<(f32, f32)>("return Colored:GetPushedTextOffset()")
                .unwrap(),
            (3.0, -4.0)
        );
        let red = s
            .eval::<f32>("local r = SharedRow:GetTextColor(); return r")
            .unwrap();
        assert_eq!(red, 0.5, "the shared object, not the button");
    }

    /// Expansion appends the instance's children after the template's and every `<Size>` applies
    /// in order, as the client processes each child, so the last wins.
    #[test]
    fn instance_size_overrides_template_size() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Button name="SizedTemplate" virtual="true">
                    <Size><AbsDimension x="80" y="22"/></Size>
                </Button>
                <Button name="SizedInstance" inherits="SizedTemplate">
                    <Size><AbsDimension x="125" y="21"/></Size>
                </Button>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(
            s.eval::<f32>("return SizedInstance:GetWidth()").unwrap(),
            125.0
        );
        assert_eq!(
            s.eval::<f32>("return SizedInstance:GetHeight()").unwrap(),
            21.0
        );
    }

    /// A region's `inherits=` is one name matched case-insensitively, as a frame's is, so a
    /// mis-cased template name still reaches the template.
    #[test]
    fn a_region_takes_a_mis_cased_template() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Texture name="MarkTemplate" virtual="true">
                    <Size><AbsDimension x="32" y="16"/></Size>
                </Texture>
                <Frame name="MarkHost">
                    <Layers><Layer level="ARTWORK">
                        <Texture name="$parentMark" inherits="marktemplate"/>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(
            s.eval::<f32>("return MarkHostMark:GetWidth()").unwrap(),
            32.0
        );
    }

    #[test]
    fn frame_set_all_points_pins_to_parent() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Frame name="PinHost">
                    <Size><AbsDimension x="300" y="200"/></Size>
                    <Anchors>
                        <Anchor point="TOPLEFT">
                            <Offset><AbsDimension x="40" y="-50"/></Offset>
                        </Anchor>
                    </Anchors>
                    <Frames>
                        <Frame name="PinChild" setAllPoints="true"/>
                    </Frames>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        s.resolve();
        assert_eq!(s.eval::<f32>("return PinChild:GetLeft()").unwrap(), 40.0);
        assert_eq!(s.eval::<f32>("return PinChild:GetTop()").unwrap(), 550.0);
        assert_eq!(s.eval::<f32>("return PinChild:GetWidth()").unwrap(), 300.0);
        assert_eq!(s.eval::<f32>("return PinChild:GetHeight()").unwrap(), 200.0);
    }

    /// `<Include>` recurses, which runs a path with a case-insensitive `.lua` suffix and parses
    /// anything else as XML; it never sniffs content.
    #[test]
    fn include_runs_a_lua_target_and_still_parses_an_xml_one() {
        let s = UiScript::new().unwrap();
        let provider = |path: &str| -> Option<Vec<u8>> {
            match path {
                "libs/Lib.lua" => Some(b"IncludedLua = 41 + 1".to_vec()),
                // Case-insensitive, exactly as the reference compares it.
                "libs/Shouty.LUA" => Some(b"ShoutyLua = true".to_vec()),
                "Sub.xml" => Some(br#"<Ui><Frame name="FromXmlInclude"/></Ui>"#.to_vec()),
                _ => None,
            }
        };
        let doc = parse(
            r#"<Ui>
                <Include file="libs\Lib.lua"/>
                <Include file="libs\Shouty.LUA"/>
                <Include file="Sub.xml"/>
                <Frame name="FromMain"/>
            </Ui>"#,
        );
        let report = load(&s, &doc, &provider);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(
            s.eval::<i64>("return IncludedLua").unwrap(),
            42,
            "a .lua Include must be executed as a chunk, not parsed as a document"
        );
        assert!(
            s.eval::<bool>("return ShoutyLua").unwrap(),
            "case-insensitive suffix"
        );
        assert_eq!(report.frames, 2);
        assert!(s
            .eval::<bool>("return FromXmlInclude ~= nil and FromMain ~= nil")
            .unwrap());
    }

    /// The reference logs the raise and falls through unconditionally.
    #[test]
    fn a_raising_lua_include_does_not_take_the_rest_of_the_document() {
        let s = UiScript::new().unwrap();
        let provider = |path: &str| -> Option<Vec<u8>> {
            match path {
                "Bad.lua" => Some(b"error('library exploded')".to_vec()),
                _ => None,
            }
        };
        let doc = parse(
            r#"<Ui>
                <Include file="Bad.lua"/>
                <Frame name="AfterTheBadInclude"/>
            </Ui>"#,
        );
        let report = load(&s, &doc, &provider);
        assert_eq!(
            report.errors.len(),
            1,
            "the raise is reported: {:?}",
            report.errors
        );
        assert!(report.errors[0].contains("Bad.lua"));
        assert!(
            s.eval::<bool>("return AfterTheBadInclude ~= nil").unwrap(),
            "the element after a failed Include must still be built"
        );
    }

    #[test]
    fn include_resolves_through_provider() {
        let s = UiScript::new().unwrap();
        let provider = |path: &str| -> Option<Vec<u8>> {
            match path {
                "Sub.xml" => Some(br#"<Ui><Frame name="FromInclude"/></Ui>"#.to_vec()),
                _ => None,
            }
        };
        let doc = parse(
            r#"<Ui>
                <Include file="Sub.xml"/>
                <Frame name="FromMain"/>
            </Ui>"#,
        );
        let report = load(&s, &doc, &provider);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.frames, 2);
        assert!(s
            .eval::<bool>("return FromInclude ~= nil and FromMain ~= nil")
            .unwrap());
    }

    /// The frame's XML load: a strata it does not know logs at severity 1 and skips
    /// `SetFrameStrata`.
    #[test]
    fn an_unknown_xml_frame_strata_warns_and_leaves_the_stratum_alone() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                 <Frame name="Bad" frameStrata="ARTWORK"/>
                 <Frame name="After"/>
               </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(
            report.errors.is_empty(),
            "nothing raised on the XML door: {:?}",
            report.errors
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("Unknown frame strata") && w.contains("ARTWORK")),
            "…and it is reported: {report:?}"
        );
        assert_eq!(
            s.eval::<String>("return Bad:GetFrameStrata()").unwrap(),
            "MEDIUM",
            "the frame keeps what it had — the ctor's MEDIUM ([+0xc0] = 3) in the base case"
        );
        assert!(
            s.eval::<bool>("return After ~= nil").unwrap(),
            "and the document carries on"
        );
    }

    /// The Lua `SetFrameStrata` raises on the same value (`luaL_error`).
    #[test]
    fn the_lua_setframestrata_still_raises_on_the_same_value() {
        let s = UiScript::new().unwrap();
        s.run(r#"f = CreateFrame("Frame", "Loud")"#).unwrap();
        let err = s
            .run(r#"f:SetFrameStrata("ARTWORK")"#)
            .unwrap_err()
            .to_string();
        assert!(err.contains("ARTWORK"), "{err}");
    }

    /// The reference sets the flag from a number, `0` included, and only reads it for any other
    /// argument (after `lua_isnumber`).
    #[test]
    fn framexml_debug_is_a_get_or_set_and_gates_the_loader_traces() {
        let s = UiScript::new().unwrap();
        let doc = || parse(r#"<Ui><Frame name="Traced"/></Ui>"#);

        assert_eq!(
            s.eval::<i32>("return FrameXML_Debug()").unwrap(),
            0,
            "boots 0"
        );
        assert!(
            load(&s, &doc(), &no_files).traces.is_empty(),
            "and off means no trace at all"
        );

        assert_eq!(s.eval::<i32>("return FrameXML_Debug(1)").unwrap(), 1);
        let on = load(&s, &doc(), &no_files);
        assert!(
            on.traces
                .iter()
                .any(|t| t.contains("Creating Frame named Traced")),
            "{on:?}"
        );

        assert_eq!(
            s.eval::<i32>("return FrameXML_Debug(nil)").unwrap(),
            1,
            "nil is a pure GET — the flag is untouched"
        );
        assert_eq!(
            s.eval::<i32>("return FrameXML_Debug(0)").unwrap(),
            0,
            "…but 0 is TRUTHY in Lua, so it really does disable it"
        );
        assert!(load(&s, &doc(), &no_files).traces.is_empty());
        // The stored value truncates toward zero.
        assert_eq!(s.eval::<i32>("return FrameXML_Debug(1.9)").unwrap(), 1);
    }

    /// `lua_isnumber` gates the set (`0x50f843`), so a non-numeric string or a boolean only reads,
    /// and the stored value is `_ftol2` (`0x50f857`): NaN and every number past the i32 range store
    /// -2^31, which is off.
    #[test]
    fn framexml_debug_sets_only_from_a_number_through_12340s_ftol() {
        let s = UiScript::new().unwrap();
        let debug = |arg: &str| {
            s.eval::<i64>(&format!("return FrameXML_Debug({arg})"))
                .unwrap()
        };
        assert_eq!(debug("1"), 1);
        assert_eq!(debug("true"), 1, "a boolean only reads");
        assert_eq!(debug("'yes'"), 1, "so does a string that is no number");
        assert_eq!(debug("'0x2'"), 2, "a numeric string is its number");
        assert_eq!(debug("2 ^ 32 + 1"), -2_147_483_648);
        assert!(
            load(&s, &parse(r#"<Ui><Frame name="Off"/></Ui>"#), &no_files)
                .traces
                .is_empty()
        );
        assert_eq!(debug("3"), 3);
        assert_eq!(debug("0 / 0"), -2_147_483_648);
        assert_eq!(debug("2 ^ 31"), -2_147_483_648);
        assert_eq!(debug("-2 ^ 31 - 1"), -2_147_483_648);
        assert_eq!(debug("-3.9"), -3);
    }

    /// The reference logs `Couldn't open %s` and carries on.
    #[test]
    fn missing_include_is_a_missing_file_not_an_error_and_continues() {
        let s = UiScript::new().unwrap();
        let doc = parse(r#"<Ui><Include file="Nope.xml"/><Frame name="Still"/></Ui>"#);
        let report = load(&s, &doc, &no_files);
        assert!(
            report.missing_files.iter().any(|e| e.contains("Nope.xml")),
            "an unresolved include drops a whole document and says so: {report:?}"
        );
        assert!(
            report.errors.is_empty(),
            "…but nothing raised, so it is not a script error: {:?}",
            report.errors
        );
        assert!(
            s.eval::<bool>("return Still ~= nil").unwrap(),
            "and the load continues past it"
        );
    }

    /// The reference logs `"Error loading %s"` for it and returns normally.
    #[test]
    fn missing_script_file_is_a_missing_file_not_an_error_and_continues() {
        let s = UiScript::new().unwrap();
        let doc = parse(r#"<Ui><Script file="Nope.lua"/><Frame name="Still"/></Ui>"#);
        let report = load(&s, &doc, &no_files);
        assert!(
            report.missing_files.iter().any(|e| e.contains("Nope.lua")),
            "{report:?}"
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(s.eval::<bool>("return Still ~= nil").unwrap());
    }

    #[test]
    fn a_script_file_that_raises_is_still_an_error() {
        let s = UiScript::new().unwrap();
        let doc = parse(r#"<Ui><Script file="Boom.lua"/><Frame name="Still"/></Ui>"#);
        let files = |req: &str| -> Option<Vec<u8>> {
            (req == "Boom.lua").then(|| b"error('boom')".to_vec())
        };
        let report = load(&s, &doc, &files);
        assert!(
            report.errors.iter().any(|e| e.contains("Boom.lua")),
            "a chunk that raised is an error, not a missing file: {report:?}"
        );
        assert!(report.missing_files.is_empty(), "{report:?}");
        assert!(s.eval::<bool>("return Still ~= nil").unwrap());
    }

    /// An `<Anchor>` with no `<Offset>` takes its own `x`/`y` (the layout frame's XML load,
    /// `0x48b2d0`), the form 3.3.5a's `CharacterCreate.xml` writes, for a frame and a texture.
    #[test]
    fn an_anchor_without_an_offset_takes_its_own_x_and_y() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Frame name="Holder">
                    <Size x="200" y="200"/>
                    <Anchors><Anchor point="TOPLEFT"/></Anchors>
                    <Layers><Layer><Texture name="HolderTex">
                        <Size x="10" y="10"/>
                        <Anchors><Anchor point="TOP" x="-50" y="-61"/></Anchors>
                    </Texture></Layer></Layers>
                    <Frames>
                        <Frame name="HolderKid">
                            <Size x="38" y="38"/>
                            <Anchors><Anchor point="TOP" x="-50" y="-61"/></Anchors>
                        </Frame>
                        <Frame name="HolderNext">
                            <Size x="38" y="38"/>
                            <Anchors>
                                <Anchor point="TOPLEFT" relativeTo="HolderKid" relativePoint="BOTTOMLEFT" x="0" y="-21"/>
                            </Anchors>
                        </Frame>
                    </Frames>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(
            s.eval::<(f64, f64, f64, f64, f64)>(
                "local _, _, _, x, y = HolderKid:GetPoint(1)                  local _, _, _, tx = HolderTex:GetPoint(1)                  local _, _, _, _, ny = HolderNext:GetPoint(1) return x, y, tx, ny, HolderKid:GetNumPoints()"
            )
            .unwrap(),
            (-50.0, -61.0, -50.0, -21.0, 1.0)
        );
    }

    #[test]
    fn parent_token_in_child_name_and_anchor_relative_to() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Frame name="PF">
                    <Size><AbsDimension x="100" y="100"/></Size>
                    <Anchors>
                        <Anchor point="TOPLEFT"><Offset><AbsDimension x="50" y="-50"/></Offset></Anchor>
                    </Anchors>
                    <Frames>
                        <Frame name="$parentInner">
                            <Size><AbsDimension x="100" y="100"/></Size>
                            <Anchors>
                                <Anchor point="TOPLEFT" relativeTo="$parent" relativePoint="TOPLEFT"/>
                            </Anchors>
                        </Frame>
                    </Frames>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(s.eval::<bool>("return PFInner ~= nil").unwrap());

        s.resolve();
        let quads = s.extract();
        let rects: Vec<_> = quads
            .iter()
            .filter_map(|q| match q.target {
                ZTarget::Frame(_) => q.rect,
                _ => None,
            })
            .collect();
        // The parent is Rect(450,50,550,150); the child, pinned TOPLEFT to TOPLEFT, matches it.
        let expected = crate::layout::Rect::new(450.0, 50.0, 550.0, 150.0);
        assert!(
            rects.iter().filter(|r| **r == expected).count() >= 2,
            "rects: {rects:?}"
        );
    }

    /// The stock trainer row's shape: its label hangs off `$parentHighlight`'s RIGHT
    /// (`ClassTrainerFrameTemplates.xml:67`).
    #[test]
    fn a_named_state_texture_is_an_anchor_target_for_its_sibling_label() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Button name="Row">
                    <Size><AbsDimension x="293" y="16"/></Size>
                    <Anchors>
                        <Anchor point="TOPLEFT"><Offset><AbsDimension x="22" y="-50"/></Offset></Anchor>
                    </Anchors>
                    <HighlightTexture name="$parentHighlight" file="Interface\Buttons\UI-PlusButton-Hilight">
                        <Size><AbsDimension x="16" y="16"/></Size>
                        <Anchors>
                            <Anchor point="LEFT"><Offset><AbsDimension x="3" y="0"/></Offset></Anchor>
                        </Anchors>
                    </HighlightTexture>
                    <ButtonText name="$parentText">
                        <Size><AbsDimension x="0" y="13"/></Size>
                        <Anchors>
                            <Anchor point="LEFT" relativeTo="$parentHighlight" relativePoint="RIGHT">
                                <Offset><AbsDimension x="2" y="1"/></Offset>
                            </Anchor>
                        </Anchors>
                    </ButtonText>
                    <NormalFont style="GameFontNormal"/>
                </Button>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        s.resolve();
        let (hl_right, text_left): (f64, f64) = s
            .eval("return RowHighlight:GetRight(), RowText:GetLeft()")
            .unwrap();
        assert_eq!(hl_right, 22.0 + 3.0 + 16.0);
        assert_eq!(
            text_left,
            hl_right + 2.0,
            "the label hangs off the highlight, not the button"
        );
        assert!(
            report
                .warnings
                .iter()
                .all(|w| !w.contains("does not resolve")),
            "no unresolved relativeTo: {:?}",
            report.warnings
        );
    }

    #[test]
    fn bad_handler_is_an_error_and_load_continues() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Frame name="Broken">
                    <Scripts><OnLoad>this that syntax error(((</OnLoad></Scripts>
                </Frame>
                <Frame name="Fine">
                    <Scripts><OnLoad>FineRan = true</OnLoad></Scripts>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert_eq!(report.frames, 2, "both frames still created");
        assert!(
            report.errors.iter().any(|e| e.contains("compiling")),
            "expected a compile error, got {:?}",
            report.errors
        );
        assert!(s.eval::<bool>("return Broken ~= nil").unwrap());
        assert!(s.eval::<bool>("return FineRan == true").unwrap());
    }

    /// A script element the widget type lacks is a load warning, not an error.
    #[test]
    fn unsupported_script_name_is_a_warning() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui><Frame name="Keyed"><Scripts><OnMessageScrollChanged>x = 1</OnMessageScrollChanged></Scripts></Frame></Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert_eq!(report.frames, 1);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report
            .warnings
            .iter()
            .any(|w| w.contains("OnMessageScrollChanged")));
    }

    /// The frame factory logs `"Unknown frame type: %s"` and builds nothing for the node or its
    /// `<Frames>`; only the Lua `CreateFrame` raises.
    #[test]
    fn an_unknown_xml_frame_type_is_logged_and_its_node_skipped() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                 <Bogus name="X"><Frames><Frame name="Inside"/></Frames></Bogus>
                 <Frame name="Real"/>
               </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(
            report.errors.is_empty(),
            "nothing raised on the XML door: {:?}",
            report.errors
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w == "Unknown frame type: Bogus"),
            "the reference's own wording, in the log channel: {:?}",
            report.warnings
        );
        assert_eq!(report.frames, 1, "only the real frame built");
        assert!(s.eval::<bool>("return X == nil and Inside == nil").unwrap());
        assert!(s.eval::<bool>("return Real ~= nil").unwrap());
        // The Lua door raises on the same lookup.
        let err = s.run(r#"CreateFrame("Bogus")"#).unwrap_err().to_string();
        assert!(err.contains("unknown frame type 'Bogus'"), "{err}");
    }

    /// A `.toc` line hands a listed `Bindings.xml` to the XML loader, so each `<Binding>` logs as
    /// an unknown frame type; the reference reads the bindings regardless.
    #[test]
    fn a_bindings_document_loaded_as_framexml_raises_nothing() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Bindings>
                 <Binding name="MONKEYDEV_STEPUP" header="MONKEYDEV">MonkeyStep_Inc()</Binding>
                 <Binding name="MONKEYDEV_STEPDOWN">MonkeyStep_Dec()</Binding>
               </Bindings>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(
            report
                .warnings
                .iter()
                .filter(|w| *w == "Unknown frame type: Binding")
                .count(),
            2,
            "one log line per <Binding>: {:?}",
            report.warnings
        );
        assert!(
            s.eval::<bool>("return MONKEYDEV_STEPUP == nil").unwrap(),
            "and no frame published under a binding's name"
        );
    }

    /// The WorldFrame type is one-shot, so a second `<WorldFrame>` is an unknown type.
    #[test]
    fn a_second_xml_world_frame_is_logged_not_raised() {
        let s = UiScript::new().unwrap();
        s.run(r#"CreateFrame("WorldFrame", "WorldFrame")"#).unwrap();
        let report = load(
            &s,
            &parse(r#"<Ui><WorldFrame name="Another"/></Ui>"#),
            &no_files,
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report
            .warnings
            .iter()
            .any(|w| w == "Unknown frame type: WorldFrame"));
        assert!(s.eval::<bool>("return Another == nil").unwrap());
    }

    /// `<StatusBar>` XML-load extras.
    #[test]
    fn statusbar_xml_extras_apply() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <StatusBar name="XmlBar" minValue="0" maxValue="100" defaultValue="50">
                    <Size><AbsDimension x="100" y="10"/></Size>
                    <Anchors>
                        <Anchor point="BOTTOMLEFT" relativePoint="BOTTOMLEFT">
                            <Offset><AbsDimension x="0" y="0"/></Offset>
                        </Anchor>
                    </Anchors>
                    <BarTexture file="Interface\TargetingFrame\UI-StatusBar"/>
                    <BarColor r="0.1" g="0.9" b="0.1"/>
                </StatusBar>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

        let ok: bool = s
            .eval(
                r#"
            local mn, mx = XmlBar:GetMinMaxValues()
            local r, g, b, a = XmlBar:GetStatusBarColor()
            return mn == 0 and mx == 100 and XmlBar:GetValue() == 50
                and XmlBar:GetOrientation() == "HORIZONTAL"
                and XmlBar:GetStatusBarTexture() ~= nil
                and r < 0.2 and g > 0.8 and a == 1
        "#,
            )
            .unwrap();
        assert!(ok, "XML attributes + children landed in the widget state");

        s.resolve();
        let bar = s
            .extract()
            .into_iter()
            .find(|q| {
                matches!(&q.content, QuadContent::Texture { path: Some(p), .. }
                    if p.contains("UI-StatusBar"))
            })
            .expect("bar fill quad");
        let r = bar.rect.expect("bar rect resolved");
        assert_eq!(
            (r.left, r.right, r.bottom, r.top),
            (0.0, 50.0, 0.0, 10.0),
            "defaultValue 50/100 fills half the 100px width"
        );
    }

    /// A node's `defaultValue` loads only with that node's own `minValue` and `maxValue`
    /// (`0x961f13`-`0x961f42` jump past it): a bar it skipped has never held a value, so its first
    /// `SetValue(0)` fires `OnValueChanged`, where one that loaded it holds 0 and fires nothing.
    #[test]
    fn statusbar_default_value_needs_its_own_nodes_range() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <StatusBar name="RangeTemplate" virtual="true" minValue="0" maxValue="1"/>
                <StatusBar name="DefaultTemplate" virtual="true" defaultValue="0"/>
                <StatusBar name="InheritedRangeBar" inherits="RangeTemplate" defaultValue="0"/>
                <StatusBar name="InheritedDefaultBar" inherits="DefaultTemplate" minValue="0" maxValue="1"/>
                <StatusBar name="OwnRangeBar" inherits="RangeTemplate" minValue="0" maxValue="1" defaultValue="0"/>
                <StatusBar name="FullBar" minValue="0" maxValue="1" defaultValue="0"/>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let fired = |bar: &str| {
            s.eval::<i64>(&format!(
                r#"local n = 0
                {bar}:SetScript("OnValueChanged", function() n = n + 1 end)
                {bar}:SetValue(0)
                return n"#
            ))
            .unwrap()
        };
        assert_eq!(fired("InheritedRangeBar"), 1, "the range is the template's");
        assert_eq!(
            fired("InheritedDefaultBar"),
            1,
            "the template's node had no range"
        );
        assert_eq!(fired("OwnRangeBar"), 0, "its own node carries the range");
        assert_eq!(fired("FullBar"), 0, "both range attributes");
    }

    /// `min, max, value` of a StatusBar or Slider.
    fn range_of(s: &UiScript, name: &str) -> (f32, f32, f32) {
        s.eval(&format!(
            "local min, max = {name}:GetMinMaxValues() return min, max, {name}:GetValue()"
        ))
        .unwrap()
    }

    /// A node with an empty or missing bound is skipped, its `defaultValue` with it, and the
    /// template's range and value stay (`0x961f39`, `0x961f42`; a Slider `0x96c678`, `0x96c67b`).
    #[test]
    fn an_incomplete_range_keeps_the_templates() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <StatusBar name="BarTpl" virtual="true" minValue="0" maxValue="100" defaultValue="40"/>
                <StatusBar name="EmptyBar" inherits="BarTpl" minValue="0" maxValue="" defaultValue="7"/>
                <StatusBar name="HalfBar" inherits="BarTpl" maxValue="5"/>
                <Slider name="SliderTpl" virtual="true" minValue="0" maxValue="100" defaultValue="40"/>
                <Slider name="EmptySlider" inherits="SliderTpl" minValue="0" maxValue="" defaultValue="7"/>
                <Slider name="HalfSlider" inherits="SliderTpl" maxValue="5"/>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        for name in ["EmptyBar", "HalfBar", "EmptySlider", "HalfSlider"] {
            assert_eq!(range_of(&s, name), (0.0, 100.0, 40.0), "{name}");
        }
    }

    /// A StatusBar range out of bounds warns and keeps the template's, and the node's
    /// `defaultValue` still loads against it (`0x961fb9`, `0x961fdc` reach `0x96200a`).
    #[test]
    fn a_rejected_statusbar_range_still_loads_its_default_value() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <StatusBar name="BarTpl" virtual="true" minValue="0" maxValue="100"/>
                <StatusBar name="WideBar" inherits="BarTpl" minValue="0" maxValue="2e12" defaultValue="150"/>
                <StatusBar name="SpreadBar" inherits="BarTpl" minValue="-1e12" maxValue="1e12" defaultValue="30"/>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(range_of(&s, "WideBar"), (0.0, 100.0, 100.0));
        assert_eq!(range_of(&s, "SpreadBar"), (0.0, 100.0, 30.0));
        assert_eq!(report.warnings.len(), 2, "{:?}", report.warnings);
    }

    /// A template's `defaultValue` is clamped to the template's range as that node loads, and the
    /// held value again by each later range, templates in the order `inherits` names them.
    #[test]
    fn a_templates_default_value_is_clamped_by_each_range_in_turn() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <StatusBar name="BarTpl" virtual="true" minValue="0" maxValue="100" defaultValue="150"/>
                <StatusBar name="WiderBar" inherits="BarTpl" minValue="0" maxValue="200"/>
                <StatusBar name="NarrowBar" virtual="true" minValue="0" maxValue="10" defaultValue="50"/>
                <StatusBar name="WideBar" virtual="true" minValue="0" maxValue="100"/>
                <StatusBar name="ListBar" inherits="NarrowBar, WideBar"/>
                <Slider name="SliderTpl" virtual="true" minValue="0" maxValue="100" defaultValue="150"/>
                <Slider name="WiderSlider" inherits="SliderTpl" minValue="0" maxValue="200"/>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(range_of(&s, "WiderBar"), (0.0, 200.0, 100.0));
        assert_eq!(range_of(&s, "ListBar"), (0.0, 100.0, 10.0));
        // Each Slider node snaps to its 0.001 step, so the held value is near 100, not exact.
        let (_, max, value) = range_of(&s, "WiderSlider");
        assert!(max == 200.0 && (value - 100.0).abs() < 1e-3, "{value}");
        s.run(r#"CreateFrame("StatusBar", "MadeBar", nil, "NarrowBar,WideBar")"#)
            .unwrap();
        assert_eq!(range_of(&s, "MadeBar"), (0.0, 100.0, 10.0));
    }

    /// Present, non-empty numbers are read by `0x76fb80`: a leading number, or 0.
    #[test]
    fn a_range_that_is_not_a_number_reads_as_its_leading_number() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <StatusBar name="TextBar" minValue="abc" maxValue="10px" defaultValue="4;"/>
                <StatusBar name="BarTpl" virtual="true" minValue="0" maxValue="100" defaultValue="40"/>
                <StatusBar name="ZeroBar" inherits="BarTpl" minValue="a" maxValue=" 9"/>
                <Slider name="TextSlider" minValue="abc" maxValue="10px" defaultValue="4;" valueStep="2x"/>
                <Slider name="SliderTpl" virtual="true" minValue="0" maxValue="100" defaultValue="40"/>
                <Slider name="ZeroSlider" inherits="SliderTpl" minValue="a" maxValue=" 9"/>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        for bar in ["TextBar", "TextSlider"] {
            assert_eq!(range_of(&s, bar), (0.0, 10.0, 4.0), "{bar}");
        }
        for bar in ["ZeroBar", "ZeroSlider"] {
            assert_eq!(range_of(&s, bar), (0.0, 0.0, 0.0), "{bar}");
        }
        assert_eq!(
            s.eval::<f32>("return TextSlider:GetValueStep()").unwrap(),
            2.0
        );
    }

    /// A Slider's `valueStep` needs no range, and every node sets one: without its own it sets
    /// 0.001 over the template's (`0x96c5ca`-`0x96c641`). A CreateFrame's own node does too
    /// (`0x81bddd`).
    #[test]
    fn every_slider_node_sets_a_value_step() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Slider name="StepTpl" virtual="true" valueStep="5"/>
                <Slider name="OwnStep" valueStep="5"/>
                <Slider name="LostStep" inherits="StepTpl"/>
                <Slider name="RangeTpl" virtual="true" minValue="0" maxValue="10" defaultValue="3" valueStep="2"/>
                <Slider name="SteppedTwice" inherits="RangeTpl"/>
                <Slider name="TinyStep" valueStep="0"/>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let step = |name: &str| {
            s.eval::<f32>(&format!("return {name}:GetValueStep()"))
                .unwrap()
        };
        assert_eq!(step("OwnStep"), 5.0);
        assert_eq!(step("LostStep"), 0.001);
        // `FLT_EPSILON` is within two of them of the ctor's 0, so nothing stores.
        assert_eq!(step("TinyStep"), 0.0);
        // 3 snaps to 4 on the template's step of 2, then stays on the instance's 0.001.
        let (_, _, value) = range_of(&s, "SteppedTwice");
        assert!((value - 4.0).abs() < 1e-5, "{value}");
        s.run(r#"CreateFrame("Slider", "MadeSlider", nil, "StepTpl")"#)
            .unwrap();
        assert_eq!(step("MadeSlider"), 0.001);
    }

    /// An anchorless `<Texture>` gets `SetAllPoints` after its XML load, so its `<Size>` goes
    /// unread: `StackSplitFrame.xml:10` authors 256×32 and draws 172×96.
    #[test]
    fn sized_anchorless_layer_texture_fills_its_frame() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Frame name="Plate">
                    <Size><AbsDimension x="172" y="96"/></Size>
                    <Anchors>
                        <Anchor point="BOTTOMLEFT"><Offset><AbsDimension x="10" y="10"/></Offset></Anchor>
                    </Anchors>
                    <Layers><Layer level="BACKGROUND">
                        <Texture file="Interface\Panel">
                            <Size><AbsDimension x="256" y="32"/></Size>
                        </Texture>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        s.resolve();
        let plate = s
            .extract()
            .into_iter()
            .find(|q| {
                matches!(&q.content,
                    QuadContent::Texture { path: Some(p), .. } if p == "Interface\\Panel")
            })
            .expect("the plate draws");
        let r = plate.rect.expect("the plate resolved");
        assert_eq!(
            (r.left, r.right, r.bottom, r.top),
            (10.0, 182.0, 10.0, 106.0),
            "implicit SetAllPoints fills the 172×96 frame; the 256×32 size is unread"
        );
    }

    /// A texture anchored to a region its inherited template builds is not anchorless: it keeps
    /// its `<Size>` and its one anchor, and no implicit `SetAllPoints`. 12340 loads the template
    /// whole before the frame's own XML (`0x493393`), so the template's `$parentText` exists when
    /// the frame's own layers anchor to it (`0x48b43d`). One whose target never comes is
    /// anchorless, and takes the implicit anchor.
    #[test]
    fn texture_anchored_to_a_template_region_keeps_its_size() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Button name="NavTemplate" virtual="true">
                    <Size><AbsDimension x="150" y="50"/></Size>
                    <ButtonText name="$parentText">
                        <Size x="40" y="10"/>
                        <Anchors><Anchor point="CENTER"/></Anchors>
                    </ButtonText>
                </Button>
                <Button name="Nav" inherits="NavTemplate">
                    <Anchors>
                        <Anchor point="BOTTOMLEFT"><Offset><AbsDimension x="10" y="10"/></Offset></Anchor>
                    </Anchors>
                    <Layers>
                        <Layer level="OVERLAY">
                            <Texture file="Interface\Arrow">
                                <Size x="22" y="23"/>
                                <Anchors>
                                    <Anchor point="LEFT" relativeTo="$parentText" relativePoint="RIGHT"/>
                                </Anchors>
                            </Texture>
                            <Texture file="Interface\Lost">
                                <Size x="22" y="23"/>
                                <Anchors>
                                    <Anchor point="LEFT" relativeTo="NoSuchRegion" relativePoint="RIGHT"/>
                                </Anchors>
                            </Texture>
                        </Layer>
                    </Layers>
                </Button>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        s.resolve();
        let rect_of = |want: &str| {
            s.extract()
                .into_iter()
                .find(|q| {
                    matches!(&q.content,
                        QuadContent::Texture { path: Some(p), .. } if p == want)
                })
                .and_then(|q| q.rect)
                .unwrap_or_else(|| panic!("{want} draws"))
        };
        let arrow = rect_of("Interface\\Arrow");
        assert_eq!(
            (arrow.left, arrow.right, arrow.bottom, arrow.top),
            (105.0, 127.0, 23.5, 46.5),
            "22×23 at the button text's right edge (the button's centre 85,35 + 20)"
        );
        let lost = rect_of("Interface\\Lost");
        assert_eq!(
            (lost.left, lost.right, lost.bottom, lost.top),
            (10.0, 160.0, 10.0, 60.0),
            "a missing target leaves it anchorless: the implicit SetAllPoints fills the frame"
        );
    }

    /// A FontString with no anchors gets one middle-row point from its justify word (`&7`: 1 LEFT,
    /// 4 RIGHT, else CENTER), so unlike a texture's its `<Size>` stays live.
    #[test]
    fn anchorless_fontstring_seats_at_its_justify_point() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Frame name="Page">
                    <Size><AbsDimension x="200" y="100"/></Size>
                    <Anchors>
                        <Anchor point="BOTTOMLEFT"><Offset><AbsDimension x="0" y="0"/></Offset></Anchor>
                    </Anchors>
                    <Layers><Layer level="ARTWORK">
                        <FontString name="SeatLeft" justifyH="LEFT" text="body">
                            <Size><AbsDimension x="80" y="20"/></Size>
                        </FontString>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        s.resolve();
        // LEFT to LEFT on the page's centreline, 80×20 from the size: [0,40]..[80,60].
        let (l, r, t, b) = s
            .eval::<(f64, f64, f64, f64)>(
                "return SeatLeft:GetLeft(), SeatLeft:GetRight(), SeatLeft:GetTop(), SeatLeft:GetBottom()",
            )
            .unwrap();
        assert_eq!(
            (l, r, b, t),
            (0.0, 80.0, 40.0, 60.0),
            "justifyH=LEFT seats the implicit single anchor at the page's LEFT, size live"
        );
    }

    /// The setter's implicit `SetAllPoints` is cleared before the authored anchors apply, so no
    /// implicit corner survives to weld the state texture to the button.
    #[test]
    fn anchored_state_texture_keeps_its_authored_anchors() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Button name="ScopedBtn">
                    <Size><AbsDimension x="36" y="36"/></Size>
                    <Anchors>
                        <Anchor point="BOTTOMLEFT"><Offset><AbsDimension x="100" y="100"/></Offset></Anchor>
                    </Anchors>
                    <NormalTexture file="Interface\Scoped">
                        <Size><AbsDimension x="24" y="24"/></Size>
                        <Anchors>
                            <Anchor point="TOPLEFT"><Offset><AbsDimension x="2" y="-2"/></Offset></Anchor>
                        </Anchors>
                    </NormalTexture>
                </Button>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        s.resolve();
        let scoped = s
            .extract()
            .into_iter()
            .find(|q| {
                matches!(&q.content,
                    QuadContent::Texture { path: Some(p), .. } if p == "Interface\\Scoped")
            })
            .expect("the state texture draws");
        let r = scoped.rect.expect("resolved");
        // Button [100,100]..[136,136]; TOPLEFT+2,-2 with 24×24 → [102,110]..[126,134].
        assert_eq!(
            (r.left, r.right, r.bottom, r.top),
            (102.0, 126.0, 110.0, 134.0),
            "authored anchors + size hold; no implicit corner welds it to the button"
        );
    }

    /// The reference names an XML handler's chunk `"*:%s"` by the handler alone, whatever the
    /// frame, and loads the raw body, so body line n is chunk line n.
    #[test]
    fn an_xml_handler_chunk_is_named_by_its_handler() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            "<Ui>\n\
             <Button name=\"NamedBtn\">\n\
             <Scripts>\n\
             <OnClick>\n\
             error(\"boom\")\n\
             </OnClick>\n\
             </Scripts>\n\
             </Button>\n\
             <Button>\n\
             <Scripts>\
             <OnLoad>BenillaAnon = this</OnLoad>\
             <OnClick>error(\"anon\")</OnClick>\
             </Scripts>\n\
             </Button>\n\
             <Button name=\"ProbeTmpl\" virtual=\"true\">\n\
             <Scripts><OnClick>error(\"tmpl\")</OnClick></Scripts>\n\
             </Button>\n\
             </Ui>",
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        s.run(r#"Made = CreateFrame("Button", "Made", nil, "ProbeTmpl")"#)
            .unwrap();

        let raised = |lua: &str| -> String {
            s.eval::<String>(&format!("local ok, e = pcall({lua}) return tostring(e)"))
                .unwrap()
        };

        // The `error` is on the body's second line: `:2:`.
        let named = raised(r#"NamedBtn:GetScript("OnClick")"#);
        assert!(
            named.starts_with(r#"[string "*:OnClick"]:2: boom"#),
            "{named}"
        );
        // A `CreateFrame` instance's template handler too.
        let made = raised(r#"Made:GetScript("OnClick")"#);
        assert!(
            made.starts_with(r#"[string "*:OnClick"]:1: tmpl"#),
            "{made}"
        );
        let anon = raised(r#"BenillaAnon:GetScript("OnClick")"#);
        assert!(
            anon.starts_with(r#"[string "*:OnClick"]:1: anon"#),
            "{anon}"
        );
    }

    /// An inline `<Script>` is `"%s:<Scripts>"` over the document's path with no `@`, so it reads
    /// `[string "…"]`; a `<Script file=>` is `"@%s"`.
    #[test]
    fn an_inline_script_chunk_is_named_for_the_document_not_as_a_file() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            "<Ui>\n<Script file=\"Sibling.lua\"/>\n<Script>\nBenillaInline = ({}).missing.deeper\n</Script>\n</Ui>",
        );
        let report = load_in(&s, &doc, "Interface/AddOns/Probe/Probe.xml", &|p: &str| {
            (p == "Interface/AddOns/Probe/Sibling.lua")
                .then(|| b"BenillaFile = ({}).missing.deeper".to_vec())
        });
        assert_eq!(report.errors.len(), 2, "{:?}", report.errors);
        assert!(
            report.errors[0].contains("Interface\\AddOns\\Probe\\Sibling.lua:1:"),
            "a <Script file=> chunk is still a plain `@`-path frame: {}",
            report.errors[0]
        );
        assert!(
            report.errors[1]
                .contains("[string \"Interface\\AddOns\\Probe\\Probe.xml:<Scripts>\"]:4:"),
            "an inline body is a `[string \"…\"]` frame naming the document: {}",
            report.errors[1]
        );
    }

    #[test]
    fn button_xml_extras_apply() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Button name="XmlBtn" text="Push Me">
                    <Size><AbsDimension x="64" y="24"/></Size>
                    <Anchors>
                        <Anchor point="BOTTOMLEFT" relativePoint="BOTTOMLEFT">
                            <Offset><AbsDimension x="0" y="0"/></Offset>
                        </Anchor>
                    </Anchors>
                    <NormalTexture file="Interface\B-Up"/>
                    <PushedTexture file="Interface\B-Down"/>
                    <HighlightTexture file="Interface\B-Hi"/>
                    <Scripts>
                        <OnClick>xml_clicked = true</OnClick>
                    </Scripts>
                </Button>
                <CheckButton name="XmlCheck" checked="true">
                    <Size><AbsDimension x="24" y="24"/></Size>
                    <Anchors>
                        <Anchor point="BOTTOMLEFT" relativePoint="BOTTOMLEFT">
                            <Offset><AbsDimension x="100" y="0"/></Offset>
                        </Anchor>
                    </Anchors>
                    <NormalTexture file="Interface\CB-Up"/>
                    <CheckedTexture file="Interface\CB-Check"/>
                </CheckButton>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

        let ok: bool = s
            .eval(
                r#"
            return XmlBtn:GetText() == "Push Me"
               and XmlBtn:GetNormalTexture() ~= nil
               and XmlBtn:GetPushedTexture() ~= nil
               and XmlCheck:GetChecked() == 1
        "#,
            )
            .unwrap();
        assert!(ok, "button XML attrs + textures landed");

        s.resolve();
        let texs: Vec<String> = s
            .extract()
            .iter()
            .filter_map(|q| match &q.content {
                QuadContent::Texture { path: Some(p), .. } => Some(p.clone()),
                _ => None,
            })
            .collect();
        assert!(texs.contains(&"Interface\\B-Up".into()));
        assert!(!texs.contains(&"Interface\\B-Down".into()));
        assert!(!texs.contains(&"Interface\\B-Hi".into()));
        assert!(texs.contains(&"Interface\\CB-Check".into()));

        s.mouse_button(30.0, 10.0, "LeftButton", true);
        s.mouse_button(30.0, 10.0, "LeftButton", false);
        assert!(s.eval::<bool>("return xml_clicked == true").unwrap());
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    #[test]
    fn button_state_texture_takes_size_and_anchors() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Button name="ScopedBtn">
                    <Size><AbsDimension x="100" y="30"/></Size>
                    <Anchors>
                        <Anchor point="BOTTOMLEFT" relativePoint="BOTTOMLEFT">
                            <Offset><AbsDimension x="0" y="0"/></Offset>
                        </Anchor>
                    </Anchors>
                    <HighlightTexture file="Interface\Scoped-Hi" alphaMode="ADD">
                        <Size><AbsDimension x="20" y="20"/></Size>
                        <Anchors><Anchor point="TOPLEFT" relativePoint="TOPLEFT"/></Anchors>
                    </HighlightTexture>
                </Button>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

        // Resolve first: hit-testing reads the resolved-rect cache.
        s.resolve();
        s.mouse_move(90.0, 15.0);
        s.resolve();
        let hi = s
            .extract()
            .into_iter()
            .find(|q| {
                matches!(&q.content, QuadContent::Texture { path: Some(p), .. }
                    if p.contains("Scoped-Hi"))
            })
            .expect("hovered highlight quad");
        let r = hi.rect.expect("highlight rect resolved");
        assert_eq!(
            (r.left, r.right, r.bottom, r.top),
            (0.0, 20.0, 10.0, 30.0),
            "highlight is the anchored 20px square at the button's TOPLEFT, not the whole button"
        );
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// `<EditBox>` XML-load extras.
    #[test]
    fn editbox_xml_extras_apply() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <EditBox name="XmlEdit" letters="5" numeric="true" countInvisibleLetters="true">
                    <Size><AbsDimension x="120" y="20"/></Size>
                    <Anchors>
                        <Anchor point="BOTTOMLEFT" relativePoint="BOTTOMLEFT">
                            <Offset><AbsDimension x="0" y="0"/></Offset>
                        </Anchor>
                    </Anchors>
                    <Scripts>
                        <OnTextChanged>typed = true</OnTextChanged>
                    </Scripts>
                </EditBox>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

        assert_eq!(s.eval::<i64>("return XmlEdit:GetNumLetters()").unwrap(), 0);
        assert_eq!(
            s.eval::<i64>("return XmlEdit:IsCountInvisibleLetters()")
                .unwrap(),
            1
        );
        s.run(r#"XmlEdit:Insert("12x")"#).unwrap(); // numeric: aborts
        s.run(r#"XmlEdit:Insert("123456")"#).unwrap(); // digits, capped at 5
        assert_eq!(
            s.eval::<String>("return XmlEdit:GetText()").unwrap(),
            "12345"
        );

        // A typed char marks the box changed; `OnTextChanged` fires on the next tick's drain.
        s.resolve();
        s.mouse_button(50.0, 10.0, "LeftButton", true);
        s.mouse_button(50.0, 10.0, "LeftButton", false);
        assert_eq!(s.focused_editbox_name().as_deref(), Some("XmlEdit"));
        s.run("typed = false").unwrap();
        assert!(s.char_input("7"));
        s.tick(0.0);
        assert!(s.eval::<bool>("return typed == true").unwrap());
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// The loader's `historyLines` (`0x96749c`) is `atoi`, with anything not above 0 stored as 0
    /// through the cap's store (`0x966fd0`), never through the Lua method, which raises its usage
    /// for a count not above 0 (`0x9767bc`). Stock `MoneyInputFrame.xml` and `MailFrame.xml` write
    /// `historyLines="0"`. `maxLines` (`0x96ad72`) is set only when `atoi` is above 0, else the
    /// ctor's 8 stays.
    #[test]
    fn line_counts_not_above_zero_load_without_an_error() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <EditBox name="HistTemplate" historyLines="3" virtual="true"/>
                <EditBox name="HistZero" historyLines="0"/>
                <EditBox name="HistNegative" historyLines="-4"/>
                <EditBox name="HistThree" historyLines="3"/>
                <EditBox name="HistInheritZero" inherits="HistTemplate" historyLines="0"/>
                <EditBox name="HistInheritThree" inherits="HistTemplate"/>
                <ScrollingMessageFrame name="LinesZero" maxLines="0"/>
                <ScrollingMessageFrame name="LinesNegative" maxLines="-2"/>
                <ScrollingMessageFrame name="LinesFive" maxLines="5"/>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let lines =
            |name: &str, getter: &str| s.eval::<i64>(&format!("return {name}:{getter}()")).unwrap();
        assert_eq!(lines("HistZero", "GetHistoryLines"), 0);
        assert_eq!(lines("HistNegative", "GetHistoryLines"), 0);
        assert_eq!(lines("HistThree", "GetHistoryLines"), 3);
        assert_eq!(lines("HistInheritZero", "GetHistoryLines"), 0);
        assert_eq!(lines("HistInheritThree", "GetHistoryLines"), 3);
        assert_eq!(lines("LinesZero", "GetMaxLines"), 8);
        assert_eq!(lines("LinesNegative", "GetMaxLines"), 8);
        assert_eq!(lines("LinesFive", "GetMaxLines"), 5);

        // The Lua methods still raise their usage for the same counts.
        for (call, usage) in [
            (
                "HistThree:SetHistoryLines(0)",
                "Usage: HistThree:SetHistoryLines(numLines)",
            ),
            (
                "LinesFive:SetMaxLines(0)",
                "Usage: LinesFive:SetMaxLines(maxLines)",
            ),
        ] {
            let e = s.run(call).unwrap_err().to_string();
            assert!(e.contains(usage), "{call}: {e}");
        }
        assert_eq!(lines("HistThree", "GetHistoryLines"), 3);
        assert_eq!(lines("LinesFive", "GetMaxLines"), 5);
    }

    /// Every integer attribute is read with the reference's atoi (`0x76f0d0`: an optional `-`,
    /// digits to the first other byte, no blank skip, no `+`) and skipped only when empty: `id`
    /// (`0x49039e`, a negative one skipped), `frameLevel` (`0x4935b4`, one not above 0 warns and
    /// sets nothing), `order` (`0x49ba5b`, the warning quoting the text), `letters` (`0x967338`),
    /// `historyLines` (`0x9674b4`) and `maxLines` (`0x96ad8a`). A Rust integer parse of the
    /// trimmed text took " 3" as 3 and skipped "3x".
    #[test]
    fn integer_attributes_are_read_with_the_reference_atoi() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Frame name="IdSpace" id=" 7"/>
                <Frame name="IdPlus" id="+7"/>
                <Frame name="IdTail" id="7x"/>
                <Frame name="IdNegative" id="-7"/>
                <Frame name="IdEmpty" id=""/>
                <Frame name="IdWrapped" id="3000000000"/>
                <Frame name="LevelTail" frameLevel="4x"/>
                <Frame name="LevelHost" frameLevel="5">
                    <Frames>
                        <Frame name="LevelPlain"/>
                        <Frame name="LevelZero" frameLevel="0"/>
                        <Frame name="LevelNegative" frameLevel="-3"/>
                        <Frame name="LevelSpace" frameLevel=" 4"/>
                        <Frame name="LevelWrapped" frameLevel="4294967295"/>
                    </Frames>
                </Frame>
                <Frame name="LevelEmpty" frameLevel=""/>
                <Frame name="AnimHost">
                    <Animations>
                        <AnimationGroup name="AnimHostGroup">
                            <Alpha name="AnimTail" order="3x"/>
                            <Alpha name="AnimSpace" order=" 2"/>
                        </AnimationGroup>
                    </Animations>
                </Frame>
                <EditBox name="LettersTail" letters="5x"/>
                <EditBox name="LettersSpace" letters=" 5"/>
                <EditBox name="HistTail" historyLines="2x"/>
                <EditBox name="HistPlus" historyLines="+2"/>
                <ScrollingMessageFrame name="LinesTail" maxLines="4x"/>
                <ScrollingMessageFrame name="LinesSpace" maxLines=" 4"/>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let get = |call: &str| s.eval::<i64>(&format!("return {call}")).unwrap();
        assert_eq!(
            get("IdSpace:GetID()"),
            0,
            "a leading blank stops the parse at 0"
        );
        assert_eq!(get("IdPlus:GetID()"), 0, "no unary plus");
        assert_eq!(
            get("IdTail:GetID()"),
            7,
            "digits up to the first other byte"
        );
        assert_eq!(get("IdNegative:GetID()"), 0, "a negative id is skipped");
        assert_eq!(get("IdEmpty:GetID()"), 0);
        assert_eq!(get("IdWrapped:GetID()"), 0, "negative in 32 bits: skipped");
        // Under a parent at level 5 a child keeps the level it was given (6), not 0.
        let level = get("LevelPlain:GetFrameLevel()");
        assert!(level > 0, "{level}");
        assert_eq!(get("LevelTail:GetFrameLevel()"), 4);
        assert_eq!(get("LevelZero:GetFrameLevel()"), level, "0 sets nothing");
        assert_eq!(
            get("LevelNegative:GetFrameLevel()"),
            level,
            "-3 sets nothing"
        );
        assert_eq!(
            get("LevelSpace:GetFrameLevel()"),
            level,
            "\" 4\" is 0: nothing"
        );
        assert_eq!(
            get("LevelWrapped:GetFrameLevel()"),
            level,
            "-1 in 32 bits: nothing"
        );
        assert!(
            !report
                .warnings
                .iter()
                .any(|w| w.ends_with("Unknown frame level: ")),
            "an empty attribute is skipped: {:?}",
            report.warnings
        );
        for text in [
            "Unknown frame level: 0",
            "Unknown frame level: -3",
            "Unknown frame level:  4",
            "Unknown frame level: 4294967295",
        ] {
            assert!(
                report.warnings.iter().any(|w| w.ends_with(text)),
                "{text}: {:?}",
                report.warnings
            );
        }
        assert_eq!(get("AnimTail:GetOrder()"), 3);
        assert_eq!(
            get("AnimSpace:GetOrder()"),
            1,
            "\" 2\" is 0, clamped to the first"
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.ends_with("Invalid order value:  2. Order must be between 1 and 100.")),
            "{:?}",
            report.warnings
        );
        assert_eq!(get("LettersTail:GetMaxLetters()"), 5);
        assert_eq!(get("LettersSpace:GetMaxLetters()"), 0);
        assert_eq!(get("HistTail:GetHistoryLines()"), 2);
        assert_eq!(
            get("HistPlus:GetHistoryLines()"),
            0,
            "\"+2\" is 0, stored as 0"
        );
        assert_eq!(get("LinesTail:GetMaxLines()"), 4);
        assert_eq!(
            get("LinesSpace:GetMaxLines()"),
            8,
            "\" 4\" is 0: the ctor's 8 stays"
        );
    }

    /// The EditBox ctor leaves autoFocus on (`flags = 1`), so the stock UI writes the attribute
    /// only as `autoFocus="false"`: ten times across FrameXML and GlueXML.
    #[test]
    fn an_editbox_flag_written_false_in_xml_turns_the_flag_off() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <EditBox name="OptOut" autoFocus="false"/>
                <EditBox name="OptIn" autoFocus="true"/>
                <EditBox name="Silent"/>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

        // Hidden first so `Show()` is a real transition: an autoFocus box takes focus on show.
        for (name, want) in [("OptOut", false), ("OptIn", true), ("Silent", true)] {
            s.run(&format!(
                "{name}:Hide(); {name}:ClearFocus(); {name}:Show()"
            ))
            .unwrap();
            assert_eq!(
                s.focused_editbox_name().as_deref() == Some(name),
                want,
                "{name}: autoFocus should be {want} (absent = the ctor default, ON)",
            );
            s.run(&format!("{name}:ClearFocus()")).unwrap();
        }
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// The flags read by the boolean parse (`0x815400`): GlueXML's `AccountLoginPasswordEdit` says
    /// `password="1"`, and the reference masks it.
    #[test]
    fn an_editbox_flag_written_as_a_digit_turns_the_flag_on() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <EditBox name="Pass" password="1">
                    <Size><AbsDimension x="200" y="20"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                </EditBox>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        s.run("Pass:SetText('secret')").unwrap();
        s.resolve();
        let shown = s.extract().into_iter().find_map(|q| match q.content {
            QuadContent::Text { text, .. } => text,
            _ => None,
        });
        assert_eq!(
            shown.as_deref(),
            Some("******"),
            "password=\"1\" masks the box"
        );
        assert_eq!(s.eval::<String>("return Pass:GetText()").unwrap(), "secret");

        for (v, want) in [
            ("1", true),
            ("9", true),
            ("Yes", true),
            ("true", true),
            ("on", true),
            ("Enabled", true),
            ("0", false),
            ("false", false),
            ("No", false),
            ("off", false),
            ("disabled", false),
            ("maybe", false),
        ] {
            assert_eq!(framexml::string_to_bool(v), want, "{v:?}");
        }
    }

    /// A texture element's `<Color>` beside a `file=` that loaded is its vertex colour, a tint on
    /// the art (`0x485f40`), on a `<Layers>` texture, a button state texture and a `<BarTexture>`
    /// alike; an all-zero colour or a file that failed tints nothing, and `alpha=`, read last,
    /// replaces the colour's alpha. The texture's `SetAlpha`/`GetAlpha` are that same alpha
    /// (`0x48c3e0`, `0x48c4c0`), so an `a=0` shine still fades in.
    #[test]
    fn a_colour_beside_a_texture_file_tints_it_and_its_alpha_is_the_tints() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.set_texture_probe(Box::new(|path: &str| !path.contains("Missing")));
        let doc = parse(
            r#"<Ui>
                <Frame name="Tint">
                    <Size><AbsDimension x="100" y="100"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                    <Layers><Layer level="ARTWORK">
                        <Texture name="TintBack" file="Interface\Back">
                            <Color r="1" g="1" b="1" a="0.6"/>
                        </Texture>
                        <Texture name="TintShine" file="Interface\Shine" alphaMode="ADD">
                            <Color r="1" g="1" b="1" a="0"/>
                        </Texture>
                        <Texture name="TintZero" file="Interface\Zero">
                            <Color r="0" g="0" b="0" a="0"/>
                        </Texture>
                        <Texture name="TintMissing" file="Interface\Missing">
                            <Color r="1" g="0" b="0"/>
                        </Texture>
                        <Texture name="TintLate" file="Interface\Late" alpha="0.25">
                            <Color r="0" g="0" b="0" a="0.85"/>
                        </Texture>
                    </Layer></Layers>
                    <Frames>
                        <Button name="TintButton">
                            <Size><AbsDimension x="10" y="10"/></Size>
                            <Anchors><Anchor point="CENTER"/></Anchors>
                            <NormalTexture file="Interface\Normal">
                                <Color r="0.2" g="0.4" b="0.8"/>
                            </NormalTexture>
                        </Button>
                        <StatusBar name="TintFill" minValue="0" maxValue="1" defaultValue="1">
                            <Size><AbsDimension x="10" y="10"/></Size>
                            <Anchors><Anchor point="CENTER"/></Anchors>
                            <BarTexture alpha="0.5"><Color r="1" g="0" b="0"/></BarTexture>
                        </StatusBar>
                        <StatusBar name="TintBar" minValue="0" maxValue="1" defaultValue="1">
                            <Size><AbsDimension x="10" y="10"/></Size>
                            <Anchors><Anchor point="CENTER"/></Anchors>
                            <BarTexture file="Interface\Bar">
                                <Color r="0.6" g="0.6" b="0.6" a="1"/>
                            </BarTexture>
                        </StatusBar>
                    </Frames>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let vertex = |s: &UiScript, name: &str| -> [f32; 4] {
            let (r, g, b, a): (f32, f32, f32, f32) =
                s.eval(&format!("return {name}:GetVertexColor()")).unwrap();
            [r, g, b, a]
        };
        assert_eq!(vertex(&s, "TintBack"), [1.0, 1.0, 1.0, 0.6], "a 60% tint");
        assert_eq!(vertex(&s, "TintShine"), [1.0, 1.0, 1.0, 0.0]);
        assert_eq!(
            vertex(&s, "TintZero"),
            [1.0; 4],
            "an all-zero colour is no tint"
        );
        assert_eq!(
            vertex(&s, "TintMissing"),
            [1.0; 4],
            "no tint on a file that failed"
        );
        assert_eq!(
            vertex(&s, "TintLate"),
            [0.0, 0.0, 0.0, 0.25],
            "alpha= after the colour"
        );
        assert_eq!(
            vertex(&s, "TintButton:GetNormalTexture()"),
            [0.2, 0.4, 0.8, 1.0]
        );
        assert_eq!(
            vertex(&s, "TintBar:GetStatusBarTexture()"),
            [0.6, 0.6, 0.6, 1.0]
        );
        assert_eq!(s.eval::<f32>("return TintBack:GetAlpha()").unwrap(), 0.6);
        assert_eq!(
            s.eval::<f32>("return TintFill:GetStatusBarTexture():GetAlpha()")
                .unwrap(),
            0.5,
            "a colour-filled bar's alpha= applies too"
        );

        // The drawn tint: texel × vertex colour, alpha included.
        s.resolve();
        let drawn = |s: &UiScript, file: &str| {
            s.extract()
                .into_iter()
                .find_map(|q| match q.content {
                    QuadContent::Texture {
                        path: Some(p),
                        color,
                        ..
                    } if p.contains(file) => Some(color.map(|c| c[3] * q.alpha)),
                    _ => None,
                })
                .expect("the texture's quad")
        };
        assert_eq!(
            drawn(&s, "Back"),
            Some(0.6),
            "the background draws see-through"
        );
        assert_eq!(drawn(&s, "Shine"), Some(0.0), "the shine starts invisible");

        // The shine fades in through `SetAlpha`, which keeps the tint's RGB; a 3-argument
        // `SetVertexColor` keeps the alpha (`0x48c1c0`).
        s.run("TintShine:SetAlpha(0.75)").unwrap();
        assert_eq!(vertex(&s, "TintShine"), [1.0, 1.0, 1.0, 0.75]);
        assert_eq!(drawn(&s, "Shine"), Some(0.75));
        s.run("TintShine:SetVertexColor(0, 1, 0)").unwrap();
        assert_eq!(s.eval::<f32>("return TintShine:GetAlpha()").unwrap(), 0.75);
    }

    /// A `file=` that fails to load warns and paints the opaque green (`0x485f40`); a file that
    /// loads keeps its art.
    #[test]
    fn an_xml_texture_file_that_fails_to_load_is_the_solid_green() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.set_texture_probe(Box::new(|path: &str| !path.contains("Nope")));
        let doc = parse(
            r#"<Ui>
                <Frame name="Green">
                    <Size><AbsDimension x="100" y="100"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                    <Layers><Layer level="ARTWORK">
                        <Texture name="$parentBad" file="Interface\Nope"/>
                        <Texture name="$parentGood" file="Interface\Real"/>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("Unable to load texture file Interface\\Nope")),
            "warnings: {:?}",
            report.warnings
        );
        s.resolve();
        let painted: Vec<_> = s
            .extract()
            .into_iter()
            .filter_map(|q| match q.content {
                QuadContent::Texture { path, color, .. } => Some((path, color)),
                _ => None,
            })
            .collect();
        assert!(
            painted.contains(&(None, Some([0.0, 1.0, 0.0, 1.0]))),
            "the failed file draws the opaque green: {painted:?}"
        );
        assert!(
            painted
                .iter()
                .any(|(p, _)| p.as_deref() == Some("Interface\\Real")),
            "the loaded file keeps its art: {painted:?}"
        );
    }

    /// An empty `file=""` is skipped (`0x485f40` checks `file && *file`), so `<Color>` still
    /// paints its solid fill without warning; non-layer XML textures (`0x815f40` → `0x485f40`)
    /// warn and paint opaque green when their `file=` fails the probe.
    #[test]
    fn xml_empty_file_keeps_color_and_slot_textures_fall_back_to_green() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s.set_texture_probe(Box::new(|path: &str| !path.contains("Nope")));
        let doc = parse(
            r#"<Ui>
                <Frame name="EmptyFileHost">
                    <Size><AbsDimension x="100" y="100"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                    <Layers><Layer level="ARTWORK">
                        <Texture name="$parentEmpty" file="">
                            <Color r="1" g="0" b="0" a="0.5"/>
                        </Texture>
                    </Layer></Layers>
                </Frame>
                <Button name="BadBtn">
                    <Size><AbsDimension x="64" y="24"/></Size>
                    <Anchors><Anchor point="TOPLEFT"/></Anchors>
                    <NormalTexture name="$parentNorm" file="Interface\NopeBtn"/>
                </Button>
                <StatusBar name="BadBar" minValue="0" maxValue="1" defaultValue="1">
                    <Size><AbsDimension x="100" y="12"/></Size>
                    <Anchors><Anchor point="TOP"/></Anchors>
                    <BarTexture file="Interface\NopeBar"/>
                </StatusBar>
                <Slider name="BadSlider" minValue="0" maxValue="1" defaultValue="0.5">
                    <Size><AbsDimension x="100" y="12"/></Size>
                    <Anchors><Anchor point="BOTTOM"/></Anchors>
                    <ThumbTexture name="$parentThumb" file="Interface\NopeThumb">
                        <Size><AbsDimension x="16" y="16"/></Size>
                    </ThumbTexture>
                </Slider>
                <ColorSelect name="BadColor">
                    <Size><AbsDimension x="64" y="64"/></Size>
                    <Anchors><Anchor point="RIGHT"/></Anchors>
                    <ColorWheelThumbTexture name="$parentThumb" file="Interface\NopeColor">
                        <Size><AbsDimension x="10" y="10"/></Size>
                    </ColorWheelThumbTexture>
                </ColorSelect>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        for missing in [
            "Texture BadBtnNorm: Unable to load texture file Interface\\NopeBtn",
            "Texture <unnamed>: Unable to load texture file Interface\\NopeBar",
            "Texture BadSliderThumb: Unable to load texture file Interface\\NopeThumb",
            "Texture BadColorThumb: Unable to load texture file Interface\\NopeColor",
        ] {
            assert!(
                report.warnings.iter().any(|w| w == missing),
                "expected warning {missing:?}, got: {:?}",
                report.warnings
            );
        }
        assert!(
            !report
                .warnings
                .iter()
                .any(|w| w.contains("EmptyFileHostEmpty")),
            "empty file= must not warn: {:?}",
            report.warnings
        );
        s.resolve();
        let painted: Vec<_> = s
            .extract()
            .into_iter()
            .filter_map(|q| match q.content {
                QuadContent::Texture { path, color, .. } => Some((path, color)),
                _ => None,
            })
            .collect();
        assert!(
            painted.contains(&(None, Some([1.0, 0.0, 0.0, 0.5]))),
            "empty file= keeps its <Color> fill: {painted:?}"
        );
        let greens = painted
            .iter()
            .filter(|&&(ref p, c)| p.is_none() && c == Some([0.0, 1.0, 0.0, 1.0]))
            .count();
        assert_eq!(
            greens, 4,
            "all four failed slot textures paint opaque green: {painted:?}"
        );
    }

    /// A failed `set_texture_file_direct` probe leaves the slot's existing path and desaturation
    /// untouched (`0x4859e0`).
    #[test]
    fn set_texture_file_direct_refusal_preserves_slot_state() {
        let mut s = UiScript::new().unwrap();
        s.set_texture_probe(Box::new(|path: &str| !path.contains("Nope")));
        s.run(
            r#"
            f = CreateFrame("Frame", "KeepHost")
            t = f:CreateTexture("KeepTex", "ARTWORK")
            t:SetTexture("Interface\\Good")
            t:SetDesaturated(true)
        "#,
        )
        .unwrap();
        let lua = s.lua();
        let t: mlua::Table = lua.globals().get("KeepTex").unwrap();
        let rh = crate::script::region::region_handle_of(lua, &t).unwrap();
        let ok = crate::script::region::paint::set_texture_file_direct(
            lua,
            rh,
            "Interface\\Nope",
            (true, true),
        );
        assert!(!ok);
        assert_eq!(
            s.eval::<String>("return KeepTex:GetTexture()").unwrap(),
            "Interface\\Good"
        );
        assert_eq!(s.eval::<i64>("return KeepTex:IsDesaturated()").unwrap(), 1);
    }

    /// Inherited template `<Color>` runs before the child's `alpha=` (`0x4873e0`), while an own
    /// `<Color>` beats an own `alpha=`, and `<ButtonText>` reads `alpha=` through `0x4873e0`.
    #[test]
    fn fontstring_template_color_and_buttontext_alpha_match_xml_order() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <FontString name="RedLabelTemplate" virtual="true" font="Fonts\FRIZQT__.TTF">
                    <FontHeight><AbsValue val="12"/></FontHeight>
                    <Color r="1" g="0" b="0"/>
                </FontString>
                <Frame name="FsOrderHost">
                    <Size><AbsDimension x="200" y="60"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                    <Layers><Layer level="ARTWORK">
                        <FontString name="$parentChildAlpha" inherits="RedLabelTemplate" alpha="0.5" text="a"/>
                        <FontString name="$parentOwnColor" alpha="0.25" text="b">
                            <Color r="0" g="0" b="1"/>
                        </FontString>
                    </Layer></Layers>
                </Frame>
                <Button name="AlphaBt">
                    <Size><AbsDimension x="80" y="20"/></Size>
                    <Anchors><Anchor point="TOPLEFT"/></Anchors>
                    <ButtonText name="$parentLabel" alpha="0.4" text="btn"/>
                </Button>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(
            s.eval::<(f32, f32, f32, f32)>("return FsOrderHostChildAlpha:GetTextColor()")
                .unwrap(),
            (1.0, 0.0, 0.0, 0.5)
        );
        assert_eq!(
            s.eval::<(f32, f32, f32, f32)>("return FsOrderHostOwnColor:GetTextColor()")
                .unwrap(),
            (0.0, 0.0, 1.0, 1.0)
        );
        assert_eq!(
            s.eval::<f32>("return AlphaBt:GetFontString():GetAlpha()")
                .unwrap(),
            0.4
        );
    }

    // ── TexCoords and font objects ──────────────────────────────────────────────────────────────

    /// The extracted quad carries the UV rect as `[left, right, top, bottom]`.
    #[test]
    fn texcoords_parse_to_uv_on_extracted_quad() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Frame name="TC">
                    <Size><AbsDimension x="100" y="100"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                    <Layers><Layer level="ARTWORK">
                        <Texture name="$parentArt" file="Interface\Foo">
                            <TexCoords left="0.0" right="0.5" top="0.25" bottom="0.75"/>
                        </Texture>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        s.resolve();
        let tex = s
            .extract()
            .into_iter()
            .find(|q| matches!(&q.content, QuadContent::Texture { path: Some(p), .. } if p.contains("Foo")))
            .expect("the Foo texture quad");
        assert!(
            matches!(
                &tex.content,
                QuadContent::Texture { tex_coords: Some(crate::script::TexCoords::Rect(tc)), .. }
                    if *tc == [0.0, 0.5, 0.25, 0.75]
            ),
            "got {:?}",
            tex.content
        );
    }

    #[test]
    fn font_inherits_chain_resolves_height_and_color_two_levels() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Font name="Base" font="Fonts\FRIZQT__.TTF" virtual="true">
                    <FontHeight><AbsValue val="12"/></FontHeight>
                    <Color r="1.0" g="0.82" b="0"/>
                </Font>
                <Font name="Mid" inherits="Base" virtual="true">
                    <Color r="1.0" g="1.0" b="1.0"/>
                </Font>
                <Font name="Leaf" inherits="Mid" virtual="true">
                    <FontHeight><AbsValue val="10"/></FontHeight>
                </Font>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

        let base = s.font_object("Base").expect("Base registered");
        assert_eq!(base.font.as_deref(), Some("Fonts\\FRIZQT__.TTF"));
        assert_eq!(base.height, Some(12.0));
        assert_eq!(base.color, Some([1.0, 0.82, 0.0, 1.0]));

        // Leaf: Base's face through Mid, Mid's white, its own height of 10.
        let leaf = s.font_object("Leaf").expect("Leaf registered");
        assert_eq!(leaf.font.as_deref(), Some("Fonts\\FRIZQT__.TTF"));
        assert_eq!(leaf.height, Some(10.0));
        assert_eq!(leaf.color, Some([1.0, 1.0, 1.0, 1.0]));
    }

    #[test]
    fn fontstring_inherits_reports_smaller_resolved_height() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Font name="GameFontNormal" font="Fonts\FRIZQT__.TTF" virtual="true">
                    <FontHeight><AbsValue val="12"/></FontHeight>
                    <Color r="1.0" g="0.82" b="0"/>
                </Font>
                <Font name="GameFontNormalSmall" font="Fonts\FRIZQT__.TTF" virtual="true">
                    <FontHeight><AbsValue val="10"/></FontHeight>
                    <Color r="1.0" g="0.82" b="0"/>
                </Font>
                <Frame name="FS">
                    <Size><AbsDimension x="100" y="30"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                    <Layers><Layer level="ARTWORK">
                        <FontString name="$parentBig" inherits="GameFontNormal" text="Big"/>
                        <FontString name="$parentSmall" inherits="GameFontNormalSmall" text="Small"/>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        s.resolve();

        let height_of = |s: &UiScript, want: &str| -> Option<f32> {
            s.extract().into_iter().find_map(|q| match q.content {
                QuadContent::Text {
                    text: Some(t),
                    font_height,
                    ..
                } if t == want => Some(font_height?),
                _ => None,
            })
        };
        assert_eq!(height_of(&s, "Big"), Some(12.0));
        assert_eq!(
            height_of(&s, "Small"),
            Some(10.0),
            "the *Small font object resolves to the smaller height"
        );

        let small = s
            .extract()
            .into_iter()
            .find(|q| matches!(&q.content, QuadContent::Text { text: Some(t), .. } if t == "Small"))
            .unwrap();
        assert!(matches!(
            &small.content,
            QuadContent::Text { font: Some(f), color: Some(c), .. }
                if f == "Fonts\\FRIZQT__.TTF" && *c == [1.0, 0.82, 0.0, 1.0]
        ));
    }

    #[test]
    fn fontstring_color_overrides_object_and_unknown_inherits_warns() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Font name="GameFontNormal" font="Fonts\FRIZQT__.TTF" virtual="true">
                    <FontHeight><AbsValue val="12"/></FontHeight>
                    <Color r="1.0" g="0.82" b="0"/>
                </Font>
                <Frame name="OV">
                    <Size><AbsDimension x="100" y="30"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                    <Layers><Layer level="ARTWORK">
                        <FontString name="$parentA" inherits="GameFontNormal" text="A">
                            <Color r="0.1" g="0.2" b="0.3" a="1.0"/>
                        </FontString>
                        <FontString name="$parentB" inherits="NoSuchFont" text="B"/>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert!(
            report.warnings.iter().any(|w| w.contains("NoSuchFont")),
            "unknown font object should warn: {:?}",
            report.warnings
        );
        s.resolve();
        // A's own <Color> wins over the object's gold; its height still comes from the object.
        let a = s
            .extract()
            .into_iter()
            .find(|q| matches!(&q.content, QuadContent::Text { text: Some(t), .. } if t == "A"))
            .unwrap();
        assert!(matches!(
            &a.content,
            QuadContent::Text { color: Some(c), font_height: Some(h), .. }
                if *c == [0.1, 0.2, 0.3, 1.0] && *h == 12.0
        ));
        assert!(s
            .extract()
            .into_iter()
            .any(|q| matches!(&q.content, QuadContent::Text { text: Some(t), .. } if t == "B")));
    }

    /// The chat edit box's shape. The engine assigns the text slot from the direct-child
    /// `<FontString>` at its XML load; it never searches the regions, so the header stays its own.
    #[test]
    fn editbox_adopts_special_fontstring_not_a_layers_header() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <EditBox name="EB" letters="255">
                    <Size><AbsDimension x="600" y="32"/></Size>
                    <Anchors>
                        <Anchor point="BOTTOMLEFT" relativePoint="BOTTOMLEFT">
                            <Offset><AbsDimension x="100" y="100"/></Offset>
                        </Anchor>
                    </Anchors>
                    <TextInsets><AbsInset left="47" right="13" top="0" bottom="0"/></TextInsets>
                    <Layers>
                        <Layer level="ARTWORK">
                            <FontString name="$parentHeader" text="Say:">
                                <Anchors>
                                    <Anchor point="LEFT"><Offset><AbsDimension x="13" y="0"/></Offset></Anchor>
                                </Anchors>
                            </FontString>
                        </Layer>
                    </Layers>
                    <FontString justifyH="LEFT"/>
                </EditBox>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

        s.run("EB:SetFocus()").unwrap();
        assert!(s.char_input("h"));
        assert!(s.char_input("i"));

        // Answer every text measure with a stand-in 30×12, then solve again.
        s.resolve();
        let answers: Vec<(u32, f32, f32, u64)> = s
            .fontstrings_needing_measure()
            .iter()
            .map(|r| (r.id, 30.0, 12.0, r.key))
            .collect();
        s.set_measured_text_unwrapped(&answers);
        s.resolve();

        let quads = s.extract();
        let header = quads
            .iter()
            .find(|q| matches!(&q.content, QuadContent::Text { text: Some(t), .. } if t == "Say:"))
            .expect("the header FontString still renders its own text");
        let typed = quads
            .iter()
            .find(|q| matches!(&q.content, QuadContent::Text { text: Some(t), .. } if t == "hi"))
            .expect("the typed text renders in the box's text region");

        // The header: its own LEFT+13 anchor and the 30×12 extent, centred on the 100..132 box.
        assert_eq!(
            header.rect,
            Some(crate::layout::Rect::new(110.0, 113.0, 122.0, 143.0)),
            "header must keep its own anchor + auto-size"
        );
        // Typed text rect: the box minus the XML `<TextInsets>` (47 left, 13 right).
        assert_eq!(
            typed.rect,
            Some(crate::layout::Rect::new(100.0, 147.0, 132.0, 687.0)),
            "the text region is anchored by the insets"
        );
    }

    /// Stock `TutorialFrame.xml:15`; drags like `CreateTitleRegion():SetAllPoints()` from Lua.
    #[test]
    fn title_region_element_builds_the_drag_handle_over_the_frame() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Frame name="Tut" enableMouse="true">
                    <Size><AbsDimension x="200" y="80"/></Size>
                    <Anchors><Anchor point="BOTTOMLEFT"><Offset><AbsDimension x="100" y="100"/></Offset></Anchor></Anchors>
                    <TitleRegion setAllPoints="true"/>
                </Frame>
                <Frame name="Plain" enableMouse="true">
                    <Size><AbsDimension x="200" y="80"/></Size>
                    <Anchors><Anchor point="BOTTOMLEFT"><Offset><AbsDimension x="400" y="100"/></Offset></Anchor></Anchors>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let left = |s: &mut UiScript, f: &str| {
            s.resolve();
            s.eval::<f64>(&format!("return {f}:GetLeft()")).unwrap()
        };
        assert_eq!(left(&mut s, "Tut"), 100.0);
        s.mouse_button(150.0, 150.0, "LeftButton", true);
        s.mouse_move(250.0, 150.0);
        assert_eq!(
            left(&mut s, "Tut"),
            200.0,
            "the element's title region drags the frame"
        );
        s.mouse_button(250.0, 150.0, "LeftButton", false);

        assert_eq!(left(&mut s, "Plain"), 400.0);
        s.mouse_button(450.0, 150.0, "LeftButton", true);
        s.mouse_move(550.0, 150.0);
        assert_eq!(left(&mut s, "Plain"), 400.0, "no element, no handle");
        s.mouse_button(550.0, 150.0, "LeftButton", false);
    }

    #[test]
    fn a_loader_built_title_region_emits_no_quad() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Frame name="Tut" enableMouse="true">
                    <Size><AbsDimension x="200" y="80"/></Size>
                    <Anchors><Anchor point="BOTTOMLEFT"><Offset><AbsDimension x="100" y="100"/></Offset></Anchor></Anchors>
                    <TitleRegion setAllPoints="true"/>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        s.resolve();
        let quads = s.extract();
        assert!(
            quads
                .iter()
                .all(|q| matches!(q.target, crate::order::ZTarget::Frame(_))),
            "a title region is a hit rectangle, never a quad: {quads:#?}"
        );
    }

    /// The stock micro-button: 29x58, `top="18"` insets (`MainMenuBarMicroButtons.xml:9`).
    #[test]
    fn hit_rect_insets_element_shrinks_the_mouse_rect() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Button name="Micro">
                    <Size><AbsDimension x="29" y="58"/></Size>
                    <Anchors><Anchor point="BOTTOMLEFT" relativePoint="BOTTOMLEFT"/></Anchors>
                    <HitRectInsets><AbsInset left="0" right="0" top="18" bottom="0"/></HitRectInsets>
                </Button>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        s.resolve();

        let (l, r, t, b) = s
            .eval::<(f64, f64, f64, f64)>("return Micro:GetHitRectInsets()")
            .unwrap();
        assert_eq!((l, r, t, b), (0.0, 0.0, 18.0, 0.0));
        assert_eq!(s.eval::<f64>("return Micro:GetHeight()").unwrap(), 58.0);
        // A button is mouse-enabled by construction, so the hit test is live.
        assert!(
            s.hit_test(14.0, 50.0).is_none(),
            "the dead 18-unit header must not capture"
        );
        assert!(s.hit_test(14.0, 20.0).is_some(), "the art band still hits");
    }

    /// The `<Scripts>` walker enables the mouse for `OnEnter`, `OnLeave`, `OnMouseDown`,
    /// `OnMouseUp` and `OnDragStart`, which is how the stock `GameTimeFrame` hovers; the Lua
    /// `SetScript` never does.
    #[test]
    fn scripts_block_mouse_handlers_auto_enable_mouse() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Frame name="Hoverable">
                    <Scripts><OnEnter>Hovered = true</OnEnter></Scripts>
                </Frame>
                <Frame name="DropTarget">
                    <Scripts><OnDragStop>Dropped = true</OnDragStop></Scripts>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert!(
            s.eval::<bool>("return Hoverable:IsMouseEnabled()").unwrap(),
            "an XML mouse handler arms EnableMouse like the attribute would"
        );
        assert!(
            !s.eval::<bool>("return DropTarget:IsMouseEnabled()")
                .unwrap(),
            "OnDragStop is outside the kind-2 name set"
        );
        s.run("rt = CreateFrame('Frame', 'Rt'); rt:SetScript('OnEnter', function() end)")
            .unwrap();
        assert!(
            !s.eval::<bool>("return Rt:IsMouseEnabled()").unwrap(),
            "a runtime-created frame still needs an explicit EnableMouse"
        );
    }

    /// The button's XML load (`0x96fed0`) reads one attribute on each state font, `style=`, and
    /// stores the named font object itself (`0x97001d`, `0x970088`, `0x9700ec` → the font lookup,
    /// `0x496f70`), which the 3.3.5a getters hand back (`0x977450`, `0x977750`, `0x9775d0`). The
    /// label takes the normal object's justify and paint.
    #[test]
    fn a_button_state_font_is_the_object_its_style_names() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Font name="StyleNormal" font="Fonts\FRIZQT__.TTF" justifyH="LEFT" virtual="true">
                    <FontHeight><AbsValue val="12"/></FontHeight>
                    <Color r="1" g="0.82" b="0"/>
                </Font>
                <Font name="StyleHighlight" inherits="StyleNormal" virtual="true">
                    <Color r="1" g="1" b="1"/>
                </Font>
                <Font name="StyleDisable" inherits="StyleNormal" virtual="true">
                    <Color r="0.5" g="0.5" b="0.5"/>
                </Font>
                <Button name="StyledRowTemplate" virtual="true">
                    <Size><AbsDimension x="200" y="16"/></Size>
                    <ButtonText name="$parentText">
                        <Anchors><Anchor point="LEFT"><Offset><AbsDimension x="20" y="0"/></Offset></Anchor></Anchors>
                    </ButtonText>
                    <NormalFont style="StyleNormal"/>
                    <HighlightFont style="StyleHighlight"/>
                    <DisabledFont style="StyleDisable"/>
                </Button>
                <Button name="StyledRow" inherits="StyledRowTemplate" text="Brotherhood of Thieves">
                    <Anchors><Anchor point="CENTER"/></Anchors>
                </Button>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);

        for (getter, font) in [
            ("GetNormalFontObject", "StyleNormal"),
            ("GetHighlightFontObject", "StyleHighlight"),
            ("GetDisabledFontObject", "StyleDisable"),
        ] {
            assert!(
                s.eval::<bool>(&format!("return StyledRow:{getter}() == {font}"))
                    .unwrap(),
                "{getter} answers the object <…Font style=\"{font}\"/> names"
            );
        }
        assert!(
            s.eval::<bool>("return StyledRowText:GetFontObject() == StyleNormal")
                .unwrap(),
            "the label is linked to the normal font object"
        );
        assert_eq!(
            s.eval::<String>("return StyledRowText:GetJustifyH()")
                .unwrap(),
            "LEFT",
            "the label takes the normal object's justify"
        );

        let label_color = |s: &mut UiScript| {
            s.resolve();
            s.extract()
                .into_iter()
                .find_map(|q| match q.content {
                    QuadContent::Text {
                        text: Some(t),
                        color,
                        ..
                    } if t == "Brotherhood of Thieves" => Some(color),
                    _ => None,
                })
                .expect("the label paints")
        };
        assert_eq!(
            label_color(&mut s),
            Some([1.0, 0.82, 0.0, 1.0]),
            "normal: gold"
        );
        s.run("StyledRow:LockHighlight()").unwrap();
        assert_eq!(
            label_color(&mut s),
            Some([1.0, 1.0, 1.0, 1.0]),
            "highlight: white"
        );
        s.run("StyledRow:UnlockHighlight() StyledRow:Disable()")
            .unwrap();
        assert_eq!(
            label_color(&mut s),
            Some([0.5, 0.5, 0.5, 1.0]),
            "disabled: grey"
        );
    }

    /// 12340 reads `style=` alone on a state font (`0x97001d`): `inherits=`, `font=` and `justifyH=`
    /// are not read, an empty `style` is skipped, and a name with no font object warns per state
    /// (`0x97005f`, `0x9700c6`, `0x970121`) and empties the slot. `<NormalText>`, `<HighlightText>`
    /// and `<DisabledText>` are not 3.3.5a elements, so they build no label and set no font.
    #[test]
    fn a_button_state_font_reads_style_alone() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Font name="SomeFont" font="Fonts\FRIZQT__.TTF" virtual="true">
                    <FontHeight><AbsValue val="12"/></FontHeight>
                </Font>
                <Button name="OldSpellings">
                    <NormalFont inherits="SomeFont" font="SomeFont" justifyH="LEFT"/>
                    <HighlightFont style=""/>
                    <NormalText name="$parentText" inherits="SomeFont" text="Threat"/>
                    <DisabledText inherits="SomeFont"/>
                </Button>
                <Button name="MissingStyle">
                    <NormalFont style="SomeFont"/>
                    <NormalFont style="NoSuchFont"/>
                    <HighlightFont style="NoSuchHighlight"/>
                    <DisabledFont style="NoSuchDisabled"/>
                </Button>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);

        for (button, getter) in [
            ("OldSpellings", "GetNormalFontObject"),
            ("OldSpellings", "GetHighlightFontObject"),
            ("OldSpellings", "GetDisabledFontObject"),
            ("MissingStyle", "GetNormalFontObject"),
            ("MissingStyle", "GetHighlightFontObject"),
            ("MissingStyle", "GetDisabledFontObject"),
        ] {
            assert_eq!(
                s.eval::<i64>(&format!("return select('#', {button}:{getter}())"))
                    .unwrap(),
                0,
                "{button}:{getter}() returns nothing: the slot is empty"
            );
        }
        assert!(
            s.eval::<bool>(
                "return OldSpellings:GetFontString() == nil and OldSpellingsText == nil"
            )
            .unwrap(),
            "<NormalText> builds no label"
        );
        for state in ["NORMAL font: NoSuchFont", "HIGHLIGHT font: NoSuchHighlight"] {
            assert!(
                report
                    .warnings
                    .iter()
                    .any(|w| w.contains(&format!("Couldn't find {state}"))),
                "a miss warns as 12340 does: {state} in {:?}",
                report.warnings
            );
        }
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("Couldn't find DISABLED font: NoSuchDisabled")),
            "{:?}",
            report.warnings
        );
    }

    /// `text=` resolves as a global on all three element shapes; a miss shows the raw value, as the
    /// reference's readers do, and a key-shaped miss warns.
    #[test]
    fn a_text_attribute_resolves_through_the_global_strings() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        // GlobalStrings.lua runs before any XML.
        s.run(r#"DELETE = "Delete" EXIT_GAME = "Exit Game" TITLE = "The Title""#)
            .unwrap();

        let doc = parse(
            r#"<Ui>
                <Frame name="Holder">
                    <Layers>
                        <Layer level="ARTWORK">
                            <FontString name="$parentTitle" text="TITLE"/>
                            <FontString name="$parentProse" text="No results found."/>
                        </Layer>
                    </Layers>
                    <Frames>
                        <Button name="$parentDelete" text="DELETE"/>
                        <Button name="$parentQuit">
                            <ButtonText name="$parentText" text="EXIT_GAME"/>
                        </Button>
                        <Button name="$parentGhost" text="NO_SUCH_KEY"/>
                    </Frames>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);

        let texts: Vec<String> = s
            .eval(
                "return HolderTitle:GetText(), HolderProse:GetText(), HolderDelete:GetText(), \
                 HolderQuit:GetText(), HolderGhost:GetText()",
            )
            .map(|(a, b, c, d, e): (String, String, String, String, String)| vec![a, b, c, d, e])
            .unwrap();
        assert_eq!(
            texts,
            vec![
                "The Title",
                "No results found.",
                "Delete",
                "Exit Game",
                "NO_SUCH_KEY",
            ]
        );
        // Only the key-shaped miss warns.
        assert_eq!(
            report
                .warnings
                .iter()
                .filter(|w| w.contains("GlobalStrings key"))
                .count(),
            1,
            "warnings: {:?}",
            report.warnings
        );
        assert!(report.warnings.iter().any(|w| w.contains("NO_SUCH_KEY")));
    }

    #[test]
    fn key_shape_is_screaming_snake_of_two_or_more() {
        for yes in ["DELETE", "EXIT_GAME", "CHARACTER_POINTS1_COLON", "AB", "A1"] {
            assert!(is_global_string_key(yes), "{yes} is key-shaped");
        }
        for no in ["X", "", "Send Mail", "No results found.", "Okay", "1", "12"] {
            assert!(!is_global_string_key(no), "{no} is not key-shaped");
        }
    }

    // ── <SimpleHTML> ─────────────────────────────────────────────────────────────────────────

    /// `file=` names a document read verbatim, never joined to the XML's own directory, whose text
    /// becomes the frame's, as the login screen's agreements load `eula.html`; a file that does not
    /// open leaves the frame empty.
    #[test]
    fn simplehtml_file_sets_the_documents_text() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Font name="DocFont" font="Fonts\FRIZQT__.TTF"><FontHeight val="12"/></Font>
                <SimpleHTML name="Doc" file="doc.html">
                    <Size><AbsDimension x="270" y="304"/></Size>
                    <Anchors><Anchor point="TOPLEFT"/></Anchors>
                    <FontString inherits="DocFont"/>
                </SimpleHTML>
                <SimpleHTML name="Gone" file="gone.html">
                    <Size><AbsDimension x="270" y="304"/></Size>
                    <Anchors><Anchor point="TOPLEFT"/></Anchors>
                    <FontString inherits="DocFont"/>
                </SimpleHTML>
            </Ui>"#,
        );
        let files = |req: &str| -> Option<Vec<u8>> {
            (req == "doc.html")
                .then(|| b"\xef\xbb\xbf<html><body><p>Hello</p></body></html>".to_vec())
        };
        let report = load_in(&s, &doc, "Interface/GlueXML/Doc.xml", &files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(
            s.eval::<(i64, String)>(
                "local r = Doc:GetRegions(); return Doc:GetNumRegions(), r:GetText()"
            )
            .unwrap(),
            (1, "Hello".to_string())
        );
        assert_eq!(s.eval::<i64>("return Gone:GetNumRegions()").unwrap(), 0);
    }

    /// The document is set before `hyperlinkFormat` is read (`0x96dbcf`, `0x96dbdd`), so its links
    /// take the default format and the next text's take the attribute's.
    #[test]
    fn a_simplehtml_file_is_set_before_the_hyperlink_format() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Font name="DocFont" font="Fonts\FRIZQT__.TTF"><FontHeight val="12"/></Font>
                <SimpleHTML name="Doc" file="doc.html" hyperlinkFormat="|H%s|h[%s]|h">
                    <Size><AbsDimension x="270" y="304"/></Size>
                    <Anchors><Anchor point="TOPLEFT"/></Anchors>
                    <FontString inherits="DocFont"/>
                </SimpleHTML>
            </Ui>"#,
        );
        const PAGE: &str = r#"<html><body><p><a href="u">x</a></p></body></html>"#;
        let files = |_: &str| Some(PAGE.as_bytes().to_vec());
        let report = load_in(&s, &doc, "Interface/GlueXML/Doc.xml", &files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let text = "return (Doc:GetRegions()):GetText()";
        assert_eq!(s.eval::<String>(text).unwrap(), "|Hu|hx|h");
        s.run(&format!("Doc:SetText([==[{PAGE}]==])")).unwrap();
        assert_eq!(s.eval::<String>(text).unwrap(), "|Hu|h[x]|h");
    }

    /// The style attributes the 12340 loaders read into the same bits the Lua setters write: a
    /// FontString's `wordwrap`, `nonspacewrap` and `indented` (`0x4873e0`), a texture's
    /// `nonBlocking` (`0x485f40`), and a font's `indented` (`0x497070`), which a message frame's
    /// or SimpleHTML's own `<FontString>` element sets on the frame's font, as stock
    /// `ChatFrame.xml` does for every chat window.
    #[test]
    fn the_style_attributes_load_into_their_flags() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Font name="IndentFont" font="Fonts\FRIZQT__.TTF" indented="true">
                    <FontHeight val="12"/>
                </Font>
                <Font name="IndentChild" inherits="IndentFont"/>
                <Frame name="StyleOwner">
                    <Layers><Layer level="ARTWORK">
                        <FontString name="StyleStr" wordwrap="false" nonspacewrap="false" indented="1"/>
                        <FontString name="PlainStr"/>
                        <Texture name="StyleTex" file="Interface\Icons\Spell" nonBlocking="true"/>
                    </Layer></Layers>
                </Frame>
                <ScrollingMessageFrame name="StyleChat">
                    <FontString inherits="IndentFont" justifyH="LEFT" indented="true"/>
                </ScrollingMessageFrame>
                <MessageFrame name="StylePlain">
                    <FontString justifyH="LEFT"/>
                </MessageFrame>
                <SimpleHTML name="StyleHtml">
                    <FontString indented="false"/>
                    <FontStringHeader2 indented="yes"/>
                </SimpleHTML>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let is = |lua: &str| s.eval::<bool>(&format!("return {lua}")).unwrap();
        assert!(is("StyleStr:CanWordWrap() == nil"));
        assert!(is("StyleStr:CanNonSpaceWrap() == nil"));
        // 12340's FontString answers the indented bit under the setter's name.
        assert!(is("StyleStr:SetIndentedWordWrap() == 1"));
        assert!(is(
            "PlainStr:CanWordWrap() == 1 and PlainStr:SetIndentedWordWrap() == nil"
        ));
        assert!(is("StyleTex:GetNonBlocking() == 1"));
        assert!(is("IndentFont:GetIndentedWordWrap() == 1"));
        assert!(is("IndentChild:GetIndentedWordWrap() == 1"));
        assert!(is("StyleChat:GetIndentedWordWrap() == 1"));
        assert!(is("StylePlain:GetIndentedWordWrap() == nil"));
        assert!(is("StyleHtml:GetIndentedWordWrap('P') == nil"));
        assert!(is("StyleHtml:GetIndentedWordWrap('H2') == 1"));
    }

    /// A `<Font>`'s `nonspacewrap` sets the font's bit `0x1000` (`0x497307`), and a FontString of
    /// that font inherits it through the mask `0x2107f` (`0x485317`) until it sets its own: its
    /// getter answers 1 and its draw carries the bit.
    #[test]
    fn a_fonts_nonspacewrap_reaches_its_font_strings() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Font name="NsFont" font="Fonts\FRIZQT__.TTF" nonspacewrap="true">
                    <FontHeight val="12"/>
                </Font>
                <Font name="NsChild" inherits="NsFont"/>
                <Frame name="NsOwner">
                    <Size x="200" y="100"/>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                    <Layers><Layer level="ARTWORK">
                        <FontString name="NsStr" inherits="NsChild" wordwrap="false" text="x">
                            <Size x="80" y="20"/>
                            <Anchors><Anchor point="TOPLEFT"/></Anchors>
                        </FontString>
                        <FontString name="NsOwn" inherits="NsFont" nonspacewrap="false"/>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let is = |lua: &str| s.eval::<bool>(&format!("return {lua}")).unwrap();
        assert!(
            is("NsStr:CanNonSpaceWrap() == 1"),
            "inherited from the font"
        );
        assert!(is("NsOwn:CanNonSpaceWrap() == nil"), "its own bit wins");
        s.resolve();
        let wrap = s
            .extract()
            .into_iter()
            .find_map(|q| match q.content {
                crate::script::QuadContent::Text {
                    text: Some(ref t),
                    wrap,
                    ..
                } if t == "x" => Some(wrap),
                _ => None,
            })
            .expect("NsStr's text quad");
        assert!(wrap.non_space_wrap && !wrap.word_wrap, "{wrap:?}");
    }

    /// A direct-child `<FontString>` declares element font 0 and `<FontStringHeader1>` element font
    /// 1, neither a region, and `hyperlinkFormat=` lands at `+0x360`; stock `ItemTextFrame.xml:214`
    /// uses the first.
    #[test]
    fn simplehtml_xml_declares_element_fonts_not_regions() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Font name="ItemTextFontNormal" font="Fonts\MORPHEUS.TTF" justifyH="LEFT">
                    <FontHeight val="15"/>
                    <Color r="0.18" g="0.12" b="0.06"/>
                </Font>
                <Font name="BookHeader" font="Fonts\SKURRI.TTF">
                    <FontHeight val="24"/>
                </Font>
                <SimpleHTML name="PageText" hyperlinkFormat="|H%s|h[%s]|h">
                    <Size><AbsDimension x="270" y="304"/></Size>
                    <Anchors><Anchor point="TOPLEFT"/></Anchors>
                    <FontString inherits="ItemTextFontNormal"/>
                    <FontStringHeader1 inherits="BookHeader"/>
                    <Scripts><OnLoad>LOADED = this:GetName()</OnLoad></Scripts>
                </SimpleHTML>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

        assert_eq!(s.eval::<String>("return LOADED").unwrap(), "PageText");
        assert_eq!(
            s.eval::<String>("return PageText:GetObjectType()").unwrap(),
            "SimpleHTML"
        );
        assert_eq!(
            s.eval::<String>("return PageText:GetHyperlinkFormat()")
                .unwrap(),
            "|H%s|h[%s]|h"
        );
        assert_eq!(
            s.eval::<(String, f32)>("local p, h = PageText:GetFont(); return p, h")
                .unwrap(),
            ("Fonts\\MORPHEUS.TTF".to_string(), 15.0)
        );
        assert_eq!(
            s.eval::<(String, f32)>("local p, h = PageText:GetFont(\"H1\"); return p, h")
                .unwrap(),
            ("Fonts\\SKURRI.TTF".to_string(), 24.0)
        );
        // Neither declaration became a region.
        let regions = {
            let lua = s.lua();
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let fh = model.arena.lookup("PageText").expect("frame");
            model.arena.frame(fh).expect("live").regions.len()
        };
        assert_eq!(regions, 0, "the font declarations created no regions");

        // Two blocks, the H1 in its declared face, at the frame's width.
        s.run(
            r#"PageText:SetText("<HTML><BODY><H1>Title</H1><P align=\"center\">Body</P></BODY></HTML>")"#,
        )
        .unwrap();
        let (kinds, fonts, widths) = {
            let lua = s.lua();
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let fh = model.arena.lookup("PageText").expect("frame");
            let blocks = &model.simple_html.get(&fh).expect("state").blocks;
            (
                blocks.len(),
                blocks
                    .iter()
                    .map(|rh| model.region_data[rh].font_path.clone())
                    .collect::<Vec<_>>(),
                blocks
                    .iter()
                    .map(|rh| model.region_data[rh].size)
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(kinds, 2);
        assert_eq!(
            fonts,
            [
                Some("Fonts\\SKURRI.TTF".to_string()),
                Some("Fonts\\MORPHEUS.TTF".to_string())
            ],
            "a DECLARED header font wins; the P falls through to its own"
        );
        assert_eq!(widths, [Some((270.0, 0.0)); 2]);
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// The button's XML load builds any `<...Texture>` child through the `<Layers>` texture adder;
    /// `SpellBookFrame.xml:36` writes a bare `<NormalTexture/>`.
    #[test]
    fn a_bare_state_texture_element_still_builds_its_region() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Button name="BareBtn">
                    <Size><AbsDimension x="32" y="32"/></Size>
                    <Anchors><Anchor point="CENTER"/></Anchors>
                    <NormalTexture/>
                    <DisabledTexture />
                </Button>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

        assert!(
            s.eval::<bool>("return BareBtn:GetNormalTexture() ~= nil")
                .unwrap(),
            "a bare <NormalTexture/> builds its region"
        );
        assert!(
            s.eval::<bool>("return BareBtn:GetDisabledTexture() ~= nil")
                .unwrap(),
            "a bare <DisabledTexture /> builds its region"
        );
        // Live enough for `SetTexCoord`, with no art of its own.
        s.run("BareBtn:GetNormalTexture():SetTexCoord(0.07, 0.93, 0.07, 0.93)")
            .unwrap();
        assert!(
            s.eval::<bool>("return BareBtn:GetNormalTexture():GetTexture() == nil")
                .unwrap(),
            "blank, not painted"
        );
    }

    /// A level that redeclares a state texture or the label builds a fresh object, and the set
    /// deletes the inherited one, its global included (`0x96f920`, `0x96f7b0`): the stock pet
    /// buttons keep only `$parentNormalTexture2`, and an unnamed `<ButtonText>` names nothing.
    #[test]
    fn a_redeclared_state_texture_or_label_deletes_the_inherited_one() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <CheckButton name="RedeclareBase" virtual="true">
                    <Size><AbsDimension x="36" y="36"/></Size>
                    <NormalTexture name="$parentNormalTexture" file="Interface\Buttons\Base"/>
                    <ButtonText name="$parentText"/>
                </CheckButton>
                <CheckButton name="RedeclaredButton" inherits="RedeclareBase">
                    <NormalTexture name="$parentNormalTexture2" file="Interface\Buttons\Leaf"/>
                    <ButtonText/>
                </CheckButton>
                <CheckButton name="SameNameButton" inherits="RedeclareBase">
                    <NormalTexture name="$parentNormalTexture" file="Interface\Buttons\Leaf"/>
                </CheckButton>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);

        let yes = |lua: &str| s.eval::<bool>(lua).unwrap();
        assert!(
            yes("return RedeclaredButtonNormalTexture == nil"),
            "the inherited global goes"
        );
        assert!(yes(
            "return RedeclaredButton:GetNormalTexture() == RedeclaredButtonNormalTexture2"
        ));
        let texture = |lua: &str| s.eval::<String>(lua).unwrap();
        assert_eq!(
            texture("return RedeclaredButtonNormalTexture2:GetTexture()"),
            r"Interface\Buttons\Leaf"
        );
        assert!(
            yes("return RedeclaredButtonText == nil"),
            "the named label goes"
        );
        assert!(yes("return RedeclaredButton:GetFontString() ~= nil \
             and RedeclaredButton:GetFontString():GetName() == nil"));
        // The new texture is made before the old is deleted, so a reused name ends unbound.
        assert!(yes("return SameNameButtonNormalTexture == nil"));
        assert_eq!(
            texture("return SameNameButton:GetNormalTexture():GetTexture()"),
            r"Interface\Buttons\Leaf"
        );
    }
    /// `<Layers>` and `<Backdrop>` link in document order, the template's before the instance's;
    /// a later `<Backdrop>` replaces the earlier one (`0x4932c0`, `0x4905a0`).
    #[test]
    fn layers_and_backdrop_keep_document_order() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = parse(
            r#"<Ui>
                <Frame name="DocOrderTemplate" virtual="true">
                    <Backdrop bgFile="tplbg"/>
                </Frame>
                <Frame name="LayersFirst">
                    <Layers><Layer level="BACKGROUND">
                        <Texture name="LayersFirstTex"/>
                    </Layer></Layers>
                    <Backdrop bgFile="bg" edgeFile="edge"><EdgeSize><AbsValue val="8"/></EdgeSize></Backdrop>
                </Frame>
                <Frame name="BackdropFirst">
                    <Backdrop bgFile="bg"/>
                    <Layers><Layer level="BACKGROUND">
                        <Texture name="BackdropFirstTex"/>
                    </Layer></Layers>
                </Frame>
                <Frame name="Inherited" inherits="DocOrderTemplate">
                    <Layers><Layer level="BORDER"><Texture name="InheritedTex"/></Layer></Layers>
                    <Backdrop bgFile="mine" alphaMode="ADD"/>
                </Frame>
            </Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);

        assert!(s
            .eval::<bool>("local a = LayersFirst:GetRegions() return a == LayersFirstTex")
            .unwrap());
        assert_eq!(
            s.eval::<i64>("return LayersFirst:GetNumRegions()").unwrap(),
            10
        );
        assert!(s
            .eval::<bool>(
                "local a, b = BackdropFirst:GetRegions() \
                 return a:GetTexture() == 'bg' and b == BackdropFirstTex"
            )
            .unwrap());
        // The template's backdrop replaced by the instance's, whose slot links after its Layers.
        assert_eq!(
            s.eval::<String>(
                "local a, b = Inherited:GetRegions() return tostring(a == InheritedTex) .. ':' .. b:GetTexture()"
            )
            .unwrap(),
            "true:mine"
        );
        assert_eq!(
            s.eval::<i64>("return Inherited:GetNumRegions()").unwrap(),
            2
        );
    }

    #[test]
    fn a_backdrop_alpha_mode_blends_its_edges() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui><Frame name="Blended"><Backdrop bgFile="bg" edgeFile="edge" alphaMode="ADD"/></Frame></Ui>"#,
        );
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(
            s.eval::<(String, String)>(
                "local a, b = Blended:GetRegions() return a:GetBlendMode(), b:GetBlendMode()"
            )
            .unwrap(),
            ("BLEND".to_string(), "ADD".to_string())
        );
    }
}

mod layer_blend_tests {
    use crate::framexml::parse;
    use crate::loader::*;
    use crate::script::{QuadContent, UiScript};

    fn no_files(_: &str) -> Option<Vec<u8>> {
        None
    }

    #[test]
    fn layers_texture_alpha_mode_add_reaches_the_quad() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Frame name="GlowHost">
                    <Size><AbsDimension x="100" y="30"/></Size>
                    <Anchors><Anchor point="BOTTOMLEFT" relativePoint="BOTTOMLEFT"/></Anchors>
                    <Layers><Layer level="OVERLAY">
                        <Texture name="GlowTex" file="Interface\Glow" alphaMode="ADD">
                            <Anchors><Anchor point="TOPLEFT"/><Anchor point="BOTTOMRIGHT"/></Anchors>
                        </Texture>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        )
        .unwrap();
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        let mut s = s;
        s.set_screen_size(800.0, 600.0);
        s.resolve();
        let additive = s
            .extract()
            .iter()
            .find_map(|q| match &q.content {
                QuadContent::Texture {
                    path: Some(p),
                    additive,
                    ..
                } if p == "Interface\\Glow" => Some(*additive),
                _ => None,
            })
            .expect("the layer texture extracted");
        assert!(additive, "alphaMode=ADD must ride into the quad blend flag");
    }
}

mod region_template_tests {
    use crate::framexml::parse;
    use crate::loader::*;
    use crate::script::{QuadContent, UiScript};

    fn no_files(_: &str) -> Option<Vec<u8>> {
        None
    }

    /// The instance's own nodes win over the template's.
    #[test]
    fn layers_texture_inherits_a_virtual_texture_template() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Texture name="BranchTemplate" file="Interface\Branches" virtual="true">
                    <Size><AbsDimension x="32" y="32"/></Size>
                    <Anchors><Anchor point="TOPLEFT"/></Anchors>
                </Texture>
                <Frame name="Host">
                    <Size><AbsDimension x="300" y="300"/></Size>
                    <Anchors><Anchor point="TOPLEFT" relativePoint="TOPLEFT"/></Anchors>
                    <Layers><Layer level="BACKGROUND">
                        <Texture name="Branch1" inherits="BranchTemplate"/>
                        <Texture name="Branch2" inherits="BranchTemplate">
                            <Size><AbsDimension x="64" y="16"/></Size>
                        </Texture>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        )
        .unwrap();
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert!(
            report.warnings.is_empty(),
            "a registered region template must splice silently: {:?}",
            report.warnings
        );
        let mut s = s;
        s.set_screen_size(800.0, 600.0);
        assert_eq!(
            s.eval::<(f64, f64)>("return Branch1:GetWidth(), Branch1:GetHeight()")
                .unwrap(),
            (32.0, 32.0)
        );
        assert_eq!(
            s.eval::<(f64, f64)>("return Branch2:GetWidth(), Branch2:GetHeight()")
                .unwrap(),
            (64.0, 16.0)
        );
        s.resolve();
        let branch_quads = s
            .extract()
            .iter()
            .filter(|q| {
                matches!(
                    &q.content,
                    QuadContent::Texture { path: Some(p), .. } if p == "Interface\\Branches"
                )
            })
            .count();
        assert_eq!(
            branch_quads, 2,
            "both templated textures extract with the template's file"
        );
    }

    #[test]
    fn fontstring_font_object_inherits_stays_out_of_the_template_path() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Font name="GameFontNormal" font="Fonts\FRIZQT__.TTF" virtual="true">
                    <FontHeight><AbsValue val="12"/></FontHeight>
                </Font>
                <Frame name="Host2">
                    <Size><AbsDimension x="100" y="30"/></Size>
                    <Anchors><Anchor point="TOPLEFT" relativePoint="TOPLEFT"/></Anchors>
                    <Layers><Layer level="ARTWORK">
                        <FontString name="Label" inherits="GameFontNormal" text="hello"/>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        )
        .unwrap();
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert!(
            report.warnings.is_empty(),
            "a font-object inherits must not warn as an unknown template: {:?}",
            report.warnings
        );
        assert_eq!(s.eval::<String>("return Label:GetText()").unwrap(), "hello");
        assert_eq!(
            s.eval::<(String, f32)>("local f, h = Label:GetFont() return f, h")
                .unwrap(),
            ("Fonts\\FRIZQT__.TTF".to_string(), 12.0),
            "a FontString that inherits a Font object reports that object's font"
        );
    }

    /// The reference's font registry compares names case-insensitively.
    #[test]
    fn a_font_object_inherits_resolves_whatever_its_case() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Font name="GameFontHighlightSmall" font="Fonts\FRIZQT__.TTF" virtual="true">
                    <FontHeight><AbsValue val="10"/></FontHeight>
                </Font>
                <Frame name="CaseHost">
                    <Size><AbsDimension x="100" y="30"/></Size>
                    <Anchors><Anchor point="TOPLEFT" relativePoint="TOPLEFT"/></Anchors>
                    <Layers><Layer level="ARTWORK">
                        <FontString name="CaseLabel" inherits="GameFontHighLightSmall" text="hi"/>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        )
        .unwrap();
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert!(
            report.warnings.is_empty(),
            "a differently-cased font name must resolve, not warn: {:?}",
            report.warnings
        );
        assert_eq!(
            s.eval::<(String, f32)>("local f, h = CaseLabel:GetFont() return f, h")
                .unwrap(),
            ("Fonts\\FRIZQT__.TTF".to_string(), 10.0),
            "the mis-cased inherit found the shipped font"
        );
    }

    /// Two hops: a FontString inherits a virtual FontString template, which inherits a font object.
    #[test]
    fn a_fontstring_template_carries_the_font_object_it_inherits() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <Font name="GameFontHighlight" font="Fonts\FRIZQT__.TTF" virtual="true">
                    <FontHeight><AbsValue val="12"/></FontHeight>
                </Font>
                <FontString name="LineTemplate" inherits="GameFontHighlight" virtual="true"
                            justifyH="LEFT"/>
                <Frame name="Host3">
                    <Size><AbsDimension x="100" y="30"/></Size>
                    <Anchors><Anchor point="TOPLEFT" relativePoint="TOPLEFT"/></Anchors>
                    <Layers><Layer level="ARTWORK">
                        <FontString name="Line1" inherits="LineTemplate" text="one"/>
                    </Layer></Layers>
                </Frame>
            </Ui>"#,
        )
        .unwrap();
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert_eq!(s.eval::<String>("return Line1:GetText()").unwrap(), "one");
        assert_eq!(
            s.eval::<(String, f32)>("local f, h = Line1:GetFont() return f, h")
                .unwrap(),
            ("Fonts\\FRIZQT__.TTF".to_string(), 12.0),
            "the font survives BOTH hops — template inheritance must not drop it"
        );
    }

    /// A virtual FontString template that carries its own file font and no font object, inherited
    /// inside a frame template (`Blizzard_DebugTools.xml`'s `EventTraceTimeFont`): 12340 loads the
    /// template's XML onto the string (`0x4873e0`), so it draws in the template's file and height
    /// and nothing asks for a font object of that name.
    #[test]
    fn a_fontstring_template_with_a_file_font_needs_no_font_object() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            r#"<Ui>
                <FontString name="TimeFontTemplate" font="Fonts\ARIALN.TTF" virtual="true">
                    <FontHeight><AbsValue val="10"/></FontHeight>
                </FontString>
                <Button name="RowTemplate" virtual="true">
                    <Size><AbsDimension x="100" y="16"/></Size>
                    <Layers><Layer level="ARTWORK">
                        <FontString name="$parentTime" inherits="TimeFontTemplate"/>
                    </Layer></Layers>
                </Button>
                <Button name="Row1" inherits="RowTemplate"/>
            </Ui>"#,
        )
        .unwrap();
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
        assert!(
            report
                .warnings
                .iter()
                .all(|w| !w.contains("TimeFontTemplate")),
            "no font-object lookup of a FontString template: {:?}",
            report.warnings
        );
        assert_eq!(
            s.eval::<(String, f32)>("local f, h = Row1Time:GetFont() return f, h")
                .unwrap(),
            ("Fonts\\ARIALN.TTF".to_string(), 10.0),
        );
    }
}

/// Chunk naming: the file and line a `<Script>` raise reports.
mod chunk_name_tests {
    use crate::framexml;
    use crate::loader::*;
    use crate::script::UiScript;

    fn no_files(_: &str) -> Option<Vec<u8>> {
        None
    }

    fn parse(text: &str) -> framexml::ParsedDocument {
        framexml::parse(text).expect("valid FrameXML")
    }

    /// An inline block is padded to its line in the file, so a raise reports the file's line.
    #[test]
    fn a_script_raise_names_its_own_file_and_line() {
        let s = UiScript::new().unwrap();
        // `error()` with no level prefixes `chunkname:line:`, as a real raise does.
        let doc = parse(
            "<Ui>\n\
             <Frame name=\"Pad\"/>\n\
             <Script>\n\
             local x\n\
             error(\"boom\")\n\
             </Script>\n\
             </Ui>",
        );
        let report = load_in(&s, &doc, "Bagnon/src/main.xml", &no_files);
        let err = report.errors.join("\n");
        // Backslashes, and the reference's `"%s:<Scripts>"` form.
        assert!(
            err.contains("Bagnon\\src\\main.xml:"),
            "the raise must name the document, got: {err}"
        );
        // `error("boom")` is line 5 of the literal; unpadded it would read `:2:`.
        assert!(
            err.contains("main.xml:<Scripts>\"]:5:"),
            "the line must be the FILE's line, not the block's, got: {err}"
        );
    }

    #[test]
    fn an_included_documents_script_names_the_included_file() {
        let s = UiScript::new().unwrap();
        let inner = "<Ui>\n<Script>\nerror(\"inner\")\n</Script>\n</Ui>";
        let files = |req: &str| -> Option<Vec<u8>> {
            (req == "Addon/sub/inner.xml").then(|| inner.as_bytes().to_vec())
        };
        let doc = parse("<Ui>\n<Include file=\"sub\\inner.xml\"/>\n</Ui>");
        let report = load_in(&s, &doc, "Addon/outer.xml", &files);
        let err = report.errors.join("\n");
        assert!(
            err.contains("Addon\\sub\\inner.xml:<Scripts>\"]:3:"),
            "the INCLUDED file and its line, not the includer's: {err}"
        );
        assert!(
            !err.contains("outer.xml"),
            "the includer must not be blamed: {err}"
        );
    }

    /// The line comes from the text child's own range, not the element's, which the `<![CDATA[`
    /// opener would offset.
    #[test]
    fn a_cdata_script_block_reports_the_files_line() {
        let s = UiScript::new().unwrap();
        let doc = parse(
            "<Ui>\n\
             <Frame name=\"A\"/>\n\
             <Frame name=\"B\"/>\n\
             <Script><![CDATA[\n\
             local ok = 1\n\
             error(\"cdata boom\")\n\
             ]]></Script>\n\
             </Ui>",
        );
        let report = load_in(&s, &doc, "Ours/Bag.xml", &no_files);
        let err = report.errors.join("\n");
        assert!(
            err.contains("Ours\\Bag.xml:<Scripts>\"]:6:"),
            "line 6 is `error(\"cdata boom\")` in the literal above, got: {err}"
        );
    }

    #[test]
    fn a_script_file_chunk_is_named_after_that_file() {
        let s = UiScript::new().unwrap();
        let files = |req: &str| -> Option<Vec<u8>> {
            (req == "Addon/code.lua").then(|| b"\nerror(\"from lua\")\n".to_vec())
        };
        let doc = parse("<Ui>\n<Script file=\"code.lua\"/>\n</Ui>");
        let report = load_in(&s, &doc, "Addon/host.xml", &files);
        let err = report.errors.join("\n");
        assert!(
            err.contains("Addon\\code.lua:2:"),
            "the .lua file and its own line: {err}"
        );
    }
}

#[test]
fn join_ref_resolves_relative_framexml_paths() {
    use super::join_ref;
    assert_eq!(
        join_ref("Bagnon/src", "templates.xml"),
        "Bagnon/src/templates.xml"
    );
    assert_eq!(
        join_ref("Bagnon/src", "..\\..\\BagBrother\\core\\core.xml"),
        "BagBrother/core/core.xml"
    );
    assert_eq!(join_ref("", "Fonts.xml"), "Fonts.xml");
    assert_eq!(join_ref("a/b", "./c//d.xml"), "a/b/c/d.xml");
    // An escape above the root survives, so the provider can refuse it.
    assert_eq!(join_ref("a", "../../secret"), "../secret");
    assert_eq!(join_ref("", "../secret"), "../secret");
    // A leading `/` re-roots rather than meaning the filesystem root.
    assert_eq!(join_ref("a/b", "/c.xml"), "c.xml");
}

/// The handler calling convention (`crate::script::event::script_parameters`).
mod script_args_tests {
    use crate::framexml;
    use crate::loader::load;
    use crate::script::UiScript;

    fn no_files(_: &str) -> Option<Vec<u8>> {
        None
    }

    const DOC: &str = r#"<Ui>
        <Button name="ArgsProbe">
            <Size><AbsDimension x="10" y="10"/></Size>
            <Anchors><Anchor point="CENTER"/></Anchors>
            <Scripts>
                <OnLoad>LoadSelf = self; LoadThis = this; this:RegisterEvent("ARGS_PROBE")</OnLoad>
                <OnEvent>EventSelf = self; EventName = event; EventArg = ...; EventArg1 = arg1</OnEvent>
                <OnUpdate>UpdateSelf = self; UpdateElapsed = elapsed; UpdateArg1 = arg1</OnUpdate>
                <OnClick>ClickSelf = self; ClickButton = button; ClickArgs = { arg1, arg2 }</OnClick>
            </Scripts>
        </Button>
    </Ui>"#;

    fn loaded() -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = framexml::parse(DOC).expect("valid FrameXML");
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        s.fire_event(
            "ARGS_PROBE",
            vec![crate::script::ScriptValue::Str("payload".into())],
        );
        s.tick(0.25);
        s.run("ArgsProbe:Click()").unwrap();
        s
    }

    #[test]
    fn an_xml_handler_gets_self_and_its_named_arguments() {
        let s = loaded();
        assert!(s.errors().is_empty(), "{:?}", s.errors());
        let is_probe = |g: &str| s.eval::<bool>(&format!("return {g} == ArgsProbe")).unwrap();
        for g in [
            "LoadSelf",
            "LoadThis",
            "EventSelf",
            "UpdateSelf",
            "ClickSelf",
        ] {
            assert!(is_probe(g), "{g} is the frame");
        }
        assert_eq!(s.eval::<String>("return EventName").unwrap(), "ARGS_PROBE");
        assert_eq!(s.eval::<String>("return EventArg").unwrap(), "payload");
        assert_eq!(s.eval::<f64>("return UpdateElapsed").unwrap(), 0.25);
        assert_eq!(
            s.eval::<String>("return ClickButton").unwrap(),
            "LeftButton"
        );
    }

    /// `0x819ea0` sets one `argN` global per argument after the event name, for every script
    /// that takes arguments, and restores each after the call.
    #[test]
    fn a_handler_sees_its_arguments_as_arg_globals() {
        let s = loaded();
        assert!(s.errors().is_empty(), "{:?}", s.errors());
        assert_eq!(s.eval::<String>("return EventArg1").unwrap(), "payload");
        assert_eq!(s.eval::<f64>("return UpdateArg1").unwrap(), 0.25);
        assert!(s
            .eval::<bool>("return ClickArgs[1] == 'LeftButton' and ClickArgs[2] == false")
            .unwrap());
        assert!(
            s.eval::<bool>("return arg1 == nil and arg2 == nil and this == nil and event == nil")
                .unwrap(),
            "every global is restored after its handler"
        );
    }

    /// An argument past the twentieth still gets its global, and a nested call with fewer
    /// arguments (`Click()`'s two) sets only its own, leaving the outer handler's third in place.
    #[test]
    fn arg_globals_are_unbounded_and_nest() {
        let mut s = UiScript::new().unwrap();
        s.run(
            "local b = CreateFrame('Button', 'NestProbe')              b:SetScript('OnClick', function() InnerSaw = { arg1, arg3 } end)              local f = CreateFrame('Frame') f:RegisterEvent('OUTER')              f:SetScript('OnEvent', function()                  OuterArg22 = arg22                  NestProbe:Click()                  OuterAfter = { arg1, arg3 }              end)",
        )
        .unwrap();
        s.fire_event(
            "OUTER",
            (1..=22).map(crate::script::ScriptValue::Int).collect(),
        );
        assert!(s.errors().is_empty(), "{:?}", s.errors());
        assert_eq!(s.eval::<i64>("return OuterArg22").unwrap(), 22);
        assert!(s
            .eval::<bool>("return InnerSaw[1] == 'LeftButton' and InnerSaw[2] == 3")
            .unwrap());
        assert!(s
            .eval::<bool>("return OuterAfter[1] == 1 and OuterAfter[2] == 3")
            .unwrap());
        assert!(s
            .eval::<bool>("return arg1 == nil and arg22 == nil")
            .unwrap());
    }

    #[test]
    fn a_set_script_function_gets_self_and_its_arguments() {
        let mut s = UiScript::new().unwrap();
        s.run(
            "local f = CreateFrame('Frame', 'SetScriptProbe') f:RegisterEvent('ARGS_PROBE') \
             f:SetScript('OnEvent', function(self, event, a) Got = { self, event, a } end)",
        )
        .unwrap();
        s.fire_event(
            "ARGS_PROBE",
            vec![crate::script::ScriptValue::Str("x".into())],
        );
        assert!(s
            .eval::<bool>(
                "return Got[1] == SetScriptProbe and Got[2] == 'ARGS_PROBE' and Got[3] == 'x'"
            )
            .unwrap());
    }

    const NAMED_DOC: &str = r#"<Ui>
        <Script>
            function Named_OnUpdate(self, elapsed) NamedSelf = self; NamedElapsed = elapsed end
            function Named_OnLoad(self) NamedLoaded = self end
        </Script>
        <Frame name="NamedProbe">
            <Scripts>
                <OnLoad function="Named_OnLoad"/>
                <OnUpdate function="Named_OnUpdate">BodyRan = true</OnUpdate>
                <OnShow function="NoSuchFunction"/>
                <OnHide function="">EmptyNameBodyRan = true</OnHide>
            </Scripts>
        </Frame>
    </Ui>"#;

    fn named() -> (UiScript, crate::loader::LoadReport) {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = framexml::parse(NAMED_DOC).expect("valid FrameXML");
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        s.tick(0.25);
        (s, report)
    }

    /// `WorldFrame.xml`'s `<OnUpdate function="WorldFrame_OnUpdate"/>`: the global is the
    /// handler, called with the script's own arguments, and it wins over a body.
    #[test]
    fn a_wotlk_function_attribute_binds_the_global_over_the_body() {
        let (s, _) = named();
        assert!(s.errors().is_empty(), "{:?}", s.errors());
        assert!(s.eval::<bool>("return NamedLoaded == NamedProbe").unwrap());
        assert!(s.eval::<bool>("return NamedSelf == NamedProbe").unwrap());
        assert_eq!(s.eval::<f64>("return NamedElapsed").unwrap(), 0.25);
        assert!(s.eval::<bool>("return BodyRan == nil").unwrap());
        assert!(s
            .eval::<bool>("return NamedProbe:GetScript('OnUpdate') == Named_OnUpdate")
            .unwrap());
        // An empty name is no name: the body stands.
        s.run("NamedProbe:Hide()").unwrap();
        assert!(s.eval::<bool>("return EmptyNameBodyRan == true").unwrap());
    }

    #[test]
    fn a_wotlk_function_attribute_naming_nothing_logs_and_clears() {
        let (s, report) = named();
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w == "Frame NamedProbe: Unknown function NoSuchFunction in element OnShow"),
            "{:?}",
            report.warnings
        );
        assert!(s
            .eval::<bool>("return NamedProbe:GetScript('OnShow') == nil")
            .unwrap());
    }

    #[test]
    fn redefining_a_template_invalidates_the_expanded_template_cache() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc1 = framexml::parse(
            r#"<Ui>
                <Frame name="CacheBase" virtual="true">
                    <Size><AbsDimension x="100" y="40"/></Size>
                </Frame>
                <Frame name="CacheChild" inherits="CacheBase" virtual="true"/>
            </Ui>"#,
        )
        .unwrap();
        let r1 = load(&s, &doc1, &no_files);
        assert!(r1.errors.is_empty(), "{:?}", r1.errors);
        s.run(r#"A = CreateFrame("Frame", "CacheA", nil, "CacheChild")"#)
            .unwrap();
        assert_eq!(s.eval::<f64>("return CacheA:GetWidth()").unwrap(), 100.0);

        // Redefine the base template: the cached expansion for CacheChild must be invalidated.
        let doc2 = framexml::parse(
            r#"<Ui>
                <Frame name="CacheBase" virtual="true">
                    <Size><AbsDimension x="220" y="40"/></Size>
                </Frame>
            </Ui>"#,
        )
        .unwrap();
        let r2 = load(&s, &doc2, &no_files);
        assert!(r2.errors.is_empty(), "{:?}", r2.errors);
        s.run(r#"B = CreateFrame("Frame", "CacheB", nil, "CacheChild")"#)
            .unwrap();
        assert_eq!(s.eval::<f64>("return CacheB:GetWidth()").unwrap(), 220.0);
    }

    #[test]
    fn direct_template_instantiation_preserves_frame_region_and_script_parity() {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        let doc = framexml::parse(
            r#"<Ui>
                <Font name="ParityFont" font="Fonts\FRIZQT__.TTF" virtual="true">
                    <FontHeight><AbsValue val="14"/></FontHeight>
                </Font>
                <Frame name="DirectParityTemplate" virtual="true" hidden="true" alpha="0.5"
                       frameStrata="DIALOG" frameLevel="7" id="42" clampedToScreen="true"
                       dontSavePosition="true">
                    <Size><AbsDimension x="160" y="64"/></Size>
                    <HitRectInsets><AbsInset left="2" right="3" top="4" bottom="5"/></HitRectInsets>
                    <Layers>
                        <Layer level="ARTWORK">
                            <Texture name="$parentBg" parentKey="bg" file="Interface\Buttons\WHITE8X8"
                                     horizTile="true" vertTile="false" alphaMode="ADD">
                                <Size><AbsDimension x="80" y="32"/></Size>
                                <Anchors>
                                    <Anchor point="TOPLEFT" x="6" y="-4"/>
                                </Anchors>
                                <TexCoords left="0.1" right="0.9" top="0.2" bottom="0.8"/>
                            </Texture>
                            <FontString name="$parentLabel" parentKey="label" inherits="ParityFont"
                                        justifyH="LEFT" justifyV="TOP" spacing="3"
                                        nonspacewrap="true" wordwrap="false" indented="true">
                                <Anchors>
                                    <Anchor point="LEFT" relativeTo="$parentBg" relativePoint="RIGHT" x="4" y="0"/>
                                </Anchors>
                                <Color r="0.25" g="0.5" b="0.75" a="1.0"/>
                            </FontString>
                        </Layer>
                    </Layers>
                    <Scripts>
                        <OnEnter>self.entered = true</OnEnter>
                        <OnMouseWheel>self.wheeled = true</OnMouseWheel>
                        <OnKeyDown>self.keyed = true</OnKeyDown>
                    </Scripts>
                </Frame>
            </Ui>"#,
        )
        .unwrap();
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);

        s.run(r#"P = CreateFrame("Frame", "ParityInst", nil, "DirectParityTemplate")"#)
            .unwrap();
        s.run(
            r#"
            local l, r, t, b = P:GetHitRectInsets()
            local ulx, uly, llx, lly, urx, ury, lrx, lry = P.bg:GetTexCoord()
            local cr, cg, cb, ca = P.label:GetTextColor()
            local pt, rel, rpt, ox, oy = P.label:GetPoint(1)
            assert(not P:IsShown(), "hidden")
            assert(math.abs(P:GetAlpha() - 127 / 255) < 1e-9, "alpha")
            assert(P:GetFrameStrata() == "DIALOG", "strata")
            assert(P:GetFrameLevel() == 7, "level")
            assert(P:GetID() == 0, "template id is not inherited")
            assert(P:IsClampedToScreen() == 1, "clampedToScreen")
            assert(P:GetDontSavePosition() == 1, "dontSavePosition")
            assert(P:GetWidth() == 160 and P:GetHeight() == 64, "size")
            assert(l == 2 and r == 3 and t == 4 and b == 5, "hitRectInsets")
            assert(P:IsMouseEnabled() == 1, "mouse")
            assert(P:IsMouseWheelEnabled() == 1, "wheel")
            assert(P:IsKeyboardEnabled() == 1, "keyboard")
            assert(P.bg:GetWidth() == 80 and P.bg:GetHeight() == 32, "bg size")
            assert(P.bg:GetBlendMode() == "ADD", "blend")
            assert(P.bg:GetHorizTile() == 1 and P.bg:GetVertTile() == nil, "tile")
            assert(math.abs(ulx - 0.1) < 1e-4 and math.abs(ury - 0.2) < 1e-4, "tc ul/ur")
            assert(math.abs(lrx - 0.9) < 1e-4 and math.abs(lry - 0.8) < 1e-4, "tc lr")
            assert(P.label:GetJustifyH() == "LEFT" and P.label:GetJustifyV() == "TOP", "justify")
            assert(P.label:GetSpacing() == 3, "spacing")
            assert(P.label:CanNonSpaceWrap() == 1, "nonspacewrap")
            assert(P.label:CanWordWrap() == nil, "wordwrap")
            assert(P.label:SetIndentedWordWrap() == 1, "indented")
            assert(math.abs(cr - 0.25) < 1e-4 and math.abs(cg - 0.5) < 1e-4
                and math.abs(cb - 0.75) < 1e-4 and math.abs(ca - 1.0) < 1e-4, "color")
            assert(pt == "LEFT" and rel == P.bg and rpt == "RIGHT"
                and ox == 4 and oy == 0, "anchor")
            "#,
        )
        .unwrap();
    }

    /// A scroll frame and a scrolling message frame take the wheel from `<OnMouseWheel>`, their own
    /// or a template's (`0x49020e`), and not from their constructors.
    #[test]
    fn an_on_mouse_wheel_element_gives_the_scrolling_kinds_the_wheel() {
        let s = UiScript::new().unwrap();
        let doc = framexml::parse(
            r#"<Ui>
                <ScrollFrame name="WheelScrollTpl" virtual="true">
                    <Scripts><OnMouseWheel></OnMouseWheel></Scripts>
                </ScrollFrame>
                <ScrollFrame name="BareScroll"/>
                <ScrollFrame name="TplScroll" inherits="WheelScrollTpl"/>
                <ScrollingMessageFrame name="BareMsg"/>
                <ScrollingMessageFrame name="XmlMsg">
                    <Scripts><OnMouseWheel>self.wheeled = true</OnMouseWheel></Scripts>
                </ScrollingMessageFrame>
            </Ui>"#,
        )
        .unwrap();
        let report = load(&s, &doc, &no_files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        s.run(
            r#"
            assert(not BareScroll:IsMouseWheelEnabled(), "BareScroll")
            assert(not BareMsg:IsMouseWheelEnabled(), "BareMsg")
            assert(TplScroll:IsMouseWheelEnabled() == 1, "TplScroll")
            assert(XmlMsg:IsMouseWheelEnabled() == 1, "XmlMsg")
            "#,
        )
        .unwrap();
    }
}

/// Addon file varargs (`0x5f8200`, `0x813ee0`, `0x818ed8`): XML `<Script file=>` and `<Include>`
/// `.lua` chunks get `(addon_name, addon_table)`; inline `<Script>` and core FrameXML get none.
mod addon_varargs_tests {
    use crate::framexml;
    use crate::loader::{load_in, load_in_addon};
    use crate::script::UiScript;

    #[test]
    fn addon_xml_file_chunks_share_varargs_while_inline_script_gets_none() {
        let s = UiScript::new().unwrap();
        let table = s.lua().create_table().unwrap();
        let files = |req: &str| -> Option<Vec<u8>> {
            match req {
                "Interface/AddOns/Demo/a.lua" => Some(
                    b"local n, t = ...; A_Name = n; A_Count = select('#', ...); t.from_a = 11"
                        .to_vec(),
                ),
                "Interface/AddOns/Demo/b.lua" => Some(
                    b"local n, t = ...; B_Name = n; B_SeenA = t.from_a; t.from_b = 22".to_vec(),
                ),
                "Interface/AddOns/Demo/sub.xml" => {
                    Some(b"<Ui><Script file=\"c.lua\"/></Ui>".to_vec())
                }
                "Interface/AddOns/Demo/c.lua" => Some(
                    b"local n, t = ...; C_Name = n; C_SeenB = t.from_b; t.from_c = 33".to_vec(),
                ),
                _ => None,
            }
        };
        let doc = framexml::parse(
            "<Ui>\
                <Script file=\"a.lua\"/>\
                <Include file=\"b.lua\"/>\
                <Include file=\"sub.xml\"/>\
                <Script>InlineCount = select('#', ...)</Script>\
             </Ui>",
        )
        .unwrap();
        let report = load_in_addon(
            &s,
            &doc,
            "Interface/AddOns/Demo/Demo.xml",
            &files,
            "Demo",
            &table,
        );
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(s.eval::<String>("return A_Name").unwrap(), "Demo");
        assert_eq!(s.eval::<i64>("return A_Count").unwrap(), 2);
        assert_eq!(s.eval::<String>("return B_Name").unwrap(), "Demo");
        assert_eq!(s.eval::<i64>("return B_SeenA").unwrap(), 11);
        assert_eq!(s.eval::<String>("return C_Name").unwrap(), "Demo");
        assert_eq!(s.eval::<i64>("return C_SeenB").unwrap(), 22);
        assert_eq!(s.eval::<i64>("return InlineCount").unwrap(), 0);
        assert_eq!(table.get::<i64>("from_c").unwrap(), 33);
    }

    #[test]
    fn core_xml_file_chunks_get_no_varargs() {
        let s = UiScript::new().unwrap();
        let files = |req: &str| -> Option<Vec<u8>> {
            (req == "Interface/FrameXML/Core.lua").then(|| b"CoreCount = select('#', ...)".to_vec())
        };
        let doc = framexml::parse("<Ui><Script file=\"Core.lua\"/></Ui>").unwrap();
        let report = load_in(&s, &doc, "Interface/FrameXML/Core.xml", &files);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(s.eval::<i64>("return CoreCount").unwrap(), 0);
    }

    #[test]
    fn script_file_and_lua_include_errors_populate_bare_errors() {
        let s = UiScript::new().unwrap();
        let files = |req: &str| -> Option<Vec<u8>> {
            match req {
                "Addon/a.lua" => Some(b"error('boom a')".to_vec()),
                "Addon/b.lua" => Some(b"error('boom b')".to_vec()),
                _ => None,
            }
        };
        let doc =
            framexml::parse("<Ui><Script file=\"a.lua\"/><Include file=\"b.lua\"/></Ui>").unwrap();
        let report = load_in(&s, &doc, "Addon/host.xml", &files);
        assert_eq!(report.errors.len(), 2);
        assert_eq!(report.bare_errors.len(), report.errors.len());
        assert!(report.bare_errors[0]
            .as_deref()
            .is_some_and(|m| m.contains("boom a")));
        assert!(report.bare_errors[1]
            .as_deref()
            .is_some_and(|m| m.contains("boom b")));
    }

    #[test]
    fn inherited_secure_template_scripts_keep_secure_taint_across_addon_templates() {
        let s = UiScript::new().unwrap();
        let no_files = |_: &str| -> Option<Vec<u8>> { None };

        // Register a secure base template (taint 0), as FrameXML registers `SecureHandlers.xml`.
        let secure_doc = framexml::parse(
            "<Ui>\
                <Frame name=\"SecureBaseTpl\" virtual=\"true\">\
                    <Scripts>\
                        <OnLoad>SecureOnLoadWasSecure = issecure()</OnLoad>\
                        <OnAttributeChanged>SecureAttrWasSecure = issecure()</OnAttributeChanged>\
                    </Scripts>\
                </Frame>\
             </Ui>",
        )
        .unwrap();
        let r = load_in(&s, &secure_doc, "Interface/FrameXML/Secure.xml", &no_files);
        assert!(r.errors.is_empty(), "{:?}", r.errors);

        // An insecure addon defines a wrapper template inheriting `SecureBaseTpl` and instantiates
        // it via `CreateFrame`, plus sets an attribute from insecure code.
        s.with_addon_owner("DragonUI", || {
            let addon_doc = framexml::parse(
                "<Ui>\
                    <Frame name=\"AddonWrapTpl\" inherits=\"SecureBaseTpl\" virtual=\"true\">\
                        <Scripts>\
                            <OnClick>AddonClickWasSecure = issecure()</OnClick>\
                        </Scripts>\
                    </Frame>\
                 </Ui>",
            )
            .unwrap();
            let r = load_in(
                &s,
                &addon_doc,
                "Interface/AddOns/DragonUI/ui.xml",
                &no_files,
            );
            assert!(r.errors.is_empty(), "{:?}", r.errors);
            s.run(
                "local f = CreateFrame('Button', 'TestWrapBtn', UIParent, 'AddonWrapTpl') \
                 f:SetAttribute('state-vis', 'show') \
                 f:Click()",
            )
            .unwrap();
        });

        assert_eq!(
            s.eval::<Option<i64>>("return SecureOnLoadWasSecure")
                .unwrap(),
            Some(1),
            "inherited secure template OnLoad must run secure"
        );
        assert_eq!(
            s.eval::<Option<i64>>("return SecureAttrWasSecure").unwrap(),
            Some(1),
            "inherited secure template OnAttributeChanged must run secure"
        );
        assert_eq!(
            s.eval::<Option<i64>>("return AddonClickWasSecure").unwrap(),
            None,
            "addon's own template handler must stay tainted"
        );
    }
}
