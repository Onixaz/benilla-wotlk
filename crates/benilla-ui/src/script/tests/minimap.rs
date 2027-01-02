//! The Minimap widget kind: the zoom API and the extracted content hole.

use super::common::script;
use crate::script::live::{lending, test_view, TestView};
use crate::script::*;
use crate::widget::{MINIMAP_DEFAULT_ZOOM, MINIMAP_ENGINE_CHILDREN, MINIMAP_ZOOM_LEVELS};

/// `GetPlayerFacing` (`0x60a490`) reads what the camera follows, 0 with no camera, and is a game
/// verb alone; the camera's facing paints nothing.
#[test]
fn player_facing_reads_the_camera_target_and_zero_with_no_camera() {
    let s = script();
    s.run(
        r#"
        assert(type(GetPlayerFacing) == "function")
        assert(select('#', GetPlayerFacing()) == 1)
        assert(GetPlayerFacing() == 0)
        "#,
    )
    .unwrap();
    let quiet = s.visual_epoch();
    let mut view = TestView::default();
    lending(&mut view, || {
        for facing in [1.25, 4.5] {
            test_view(|v| v.minimap.camera_facing = Some(facing));
            assert_eq!(s.eval::<f32>("return GetPlayerFacing()").unwrap(), facing);
            assert_eq!(s.visual_epoch(), quiet, "a camera facing paints nothing");
        }
        test_view(|v| v.minimap.camera_facing = None);
        assert_eq!(s.eval::<f32>("return GetPlayerFacing()").unwrap(), 0.0);
    });
    assert!(UiScript::new_glue()
        .unwrap()
        .eval::<bool>("return GetPlayerFacing == nil")
        .unwrap());
}

/// The minimap's layer update turns its arrow to what the camera follows (`0x57c6a0` ->
/// `0x57bcc0`), the facing `GetPlayerFacing` reads too (`0x60a490`), so a far-sight subject turns
/// both; an addon's `SetFacing` on the arrow moves neither the verb nor the next update's turn.
#[test]
fn player_facing_and_the_minimap_arrow_follow_the_camera_target() {
    let mut s = script();
    s.run(
        r#"
        local m = CreateFrame("Minimap", "Minimap")
        Arrow = ({m:GetChildren()})[9]
        "#,
    )
    .unwrap();
    let mut view = TestView::default();
    view.minimap.camera_facing = Some(0.5);
    lending(&mut view, || {
        s.tick(0.0);
        s.run(
            r#"
            assert(GetPlayerFacing() == 0.5 and Arrow:GetFacing() == 0.5)
            Arrow:SetFacing(1)
            assert(GetPlayerFacing() == 0.5)
            "#,
        )
        .unwrap();
        s.tick(0.0);
        assert_eq!(s.eval::<f32>("return Arrow:GetFacing()").unwrap(), 0.5);
    });
}

/// The upper-left corner a turn by `angle` about the centre writes (`0x483120`).
fn ul_corner(angle: f32) -> (f32, f32) {
    let (s, c) = (angle - std::f32::consts::FRAC_PI_4).sin_cos();
    (s + 0.5, 0.5 - c)
}

/// `rotateMinimap` holds the arrow at 0 (`0x57bce1`) and turns the compass by minus the facing in
/// the draw (`0x581e80` -> `0x57d5b0`); off, the compass turns back to 0.
#[test]
fn a_rotating_minimap_holds_the_arrow_and_turns_the_compass() {
    let mut s = script();
    s.register_cvars([("rotateMinimap", "1")]);
    s.run(
        r#"
        local m = CreateFrame("Minimap", "Minimap")
        Arrow = ({m:GetChildren()})[9]
        MinimapCompassTexture = m:CreateTexture("MinimapCompassTexture")
        "#,
    )
    .unwrap();
    let mut view = TestView::default();
    view.minimap.camera_facing = Some(1.0);
    lending(&mut view, || {
        s.tick(0.0);
        assert_eq!(s.eval::<f32>("return Arrow:GetFacing()").unwrap(), 0.0);
        let ul: (f32, f32) = s
            .eval("return MinimapCompassTexture:GetTexCoord()")
            .unwrap();
        let want = ul_corner(-1.0);
        assert!(
            (ul.0 - want.0).abs() < 1e-5 && (ul.1 - want.1).abs() < 1e-5,
            "{ul:?}"
        );
        s.run("SetCVar('rotateMinimap', '0')").unwrap();
        s.tick(0.0);
        assert_eq!(s.eval::<f32>("return Arrow:GetFacing()").unwrap(), 1.0);
        let ul: (f32, f32) = s
            .eval("return MinimapCompassTexture:GetTexCoord()")
            .unwrap();
        let zero = ul_corner(0.0);
        assert!(
            (ul.0 - zero.0).abs() < 1e-5 && (ul.1 - zero.1).abs() < 1e-5,
            "{ul:?}"
        );
    });
}

/// With no disc mask the draw returns before the compass turn (`0x581e89`), so the compass keeps
/// its last corners while the facing moves and `rotateMinimap` goes off; a mask again turns it.
#[test]
fn a_disc_without_a_mask_leaves_the_compass_where_it_was() {
    let mut s = script();
    s.register_cvars([("rotateMinimap", "1")]);
    s.run(
        r#"
        local m = CreateFrame("Minimap", "Minimap")
        MinimapCompassTexture = m:CreateTexture("MinimapCompassTexture")
        "#,
    )
    .unwrap();
    let ul = |s: &UiScript| -> (f32, f32) {
        s.eval("return MinimapCompassTexture:GetTexCoord()")
            .unwrap()
    };
    let near = |got: (f32, f32), want: (f32, f32)| {
        assert!(
            (got.0 - want.0).abs() < 1e-5 && (got.1 - want.1).abs() < 1e-5,
            "{got:?} vs {want:?}"
        );
    };
    let mut view = TestView::default();
    view.minimap.camera_facing = Some(1.0);
    lending(&mut view, || {
        s.tick(0.0);
        near(ul(&s), ul_corner(-1.0));
        test_view(|v| {
            v.minimap.no_mask = true;
            v.minimap.camera_facing = Some(2.0);
        });
        s.tick(0.0);
        near(ul(&s), ul_corner(-1.0));
        s.run("SetCVar('rotateMinimap', '0')").unwrap();
        s.tick(0.0);
        near(ul(&s), ul_corner(-1.0));
        test_view(|v| v.minimap.no_mask = false);
        s.tick(0.0);
        near(ul(&s), ul_corner(0.0));
    });
}

/// `GetZoom`/`SetZoom` over the live indices; `SetZoom` clamps to 0..=5.
#[test]
fn minimap_zoom_api_and_extract() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        m = CreateFrame("Minimap", "TestMinimap")
        m:SetWidth(140); m:SetHeight(140); m:SetPoint("TOPRIGHT", 0, 0)
    "#,
    )
    .unwrap();

    // Both indices seed from the CVar default "3", not 0.
    assert_eq!(
        s.eval::<u8>("return m:GetZoom()").unwrap(),
        MINIMAP_DEFAULT_ZOOM
    );
    assert_eq!(
        s.eval::<u8>("return m:GetZoomLevels()").unwrap(),
        MINIMAP_ZOOM_LEVELS
    );
    s.run("m:SetZoom(3)").unwrap();
    assert_eq!(s.eval::<u8>("return m:GetZoom()").unwrap(), 3);
    s.run("m:SetZoom(99)").unwrap();
    assert_eq!(
        s.eval::<u8>("return m:GetZoom()").unwrap(),
        MINIMAP_ZOOM_LEVELS - 1,
        "SetZoom clamps at levels-1 like the client's"
    );
    // The level is truncated to an int64's low dword and compared unsigned (`0x57c003`,
    // `0x7f3afb`): a negative one clamps to 5, a fraction truncates toward zero.
    s.run("m:SetZoom(0) m:SetZoom(-2)").unwrap();
    assert_eq!(s.eval::<u8>("return m:GetZoom()").unwrap(), 5);
    s.run("m:SetZoom(2.9)").unwrap();
    assert_eq!(s.eval::<u8>("return m:GetZoom()").unwrap(), 2);
    s.run("m:SetZoom('-0.5')").unwrap();
    assert_eq!(
        s.eval::<u8>("return m:GetZoom()").unwrap(),
        0,
        "a numeric string is a number"
    );
    // Only a changed index sets the CVar (`0x7f3b07`-`0x7f3b0b`).
    s.register_cvars([("minimapZoom", "4"), ("minimapInsideZoom", "3")]);
    s.run("m:SetZoom(0)").unwrap();
    assert_eq!(
        s.eval::<String>("return GetCVar('minimapZoom')").unwrap(),
        "4",
        "an unchanged index leaves the CVar"
    );
    let err = s.run("m:SetZoom('x')").unwrap_err().to_string();
    assert!(err.contains("Usage: SetZoom(level)"), "{err}");
    assert_eq!(s.eval::<u8>("return m:GetZoom()").unwrap(), 0);

    s.resolve();
    let mm = s
        .extract()
        .into_iter()
        .find(|q| matches!(&q.content, QuadContent::Minimap { .. }))
        .expect("the Minimap content quad");
    assert!(
        mm.rect.is_some(),
        "a sized+anchored Minimap resolves a rect"
    );

    // The zoom methods exist only on the Minimap kind; addons duck-type on them.
    s.run(r#"plain = CreateFrame("Frame", "PlainF")"#).unwrap();
    assert!(
        s.eval::<bool>("return plain.SetZoom == nil").unwrap(),
        "SetZoom must resolve nil on a plain Frame"
    );
}

/// `GetZoom` and `SetZoom` never read `self` (`0x57bf90`, `0x57bfd0`): a dot call or another
/// frame as `self` reaches the same statics.
#[test]
fn minimap_zoom_ignores_self() {
    let s = script();
    s.run(
        r#"
        m = CreateFrame("Minimap", "TestMinimap")
        plain = CreateFrame("Frame", "PlainF")
    "#,
    )
    .unwrap();
    s.run("m.SetZoom(plain, 4)").unwrap();
    assert_eq!(s.eval::<u8>("return m.GetZoom()").unwrap(), 4);
    s.run("m.SetZoom(nil, 1)").unwrap();
    assert_eq!(s.eval::<u8>("return m.GetZoom(plain)").unwrap(), 1);
    assert_eq!(s.eval::<u8>("return m.GetZoom(42)").unwrap(), 1);
    let err = s.run("m.SetZoom(plain)").unwrap_err().to_string();
    assert!(err.contains("Usage: SetZoom(level)"), "{err}");
}

/// Two zoom indices, outdoor and indoor, picked by the WMO inside flag; each persists across the
/// transition.
#[test]
fn minimap_indoor_and_outdoor_zoom_indices_are_independent() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        m = CreateFrame("Minimap", "TestMinimap")
        m:SetWidth(140); m:SetHeight(140); m:SetPoint("TOPRIGHT", 0, 0)
    "#,
    )
    .unwrap();

    let mut view = TestView::default();
    lending(&mut view, || {
        s.run("m:SetZoom(2)").unwrap();
        assert_eq!(s.eval::<u8>("return m:GetZoom()").unwrap(), 2);

        test_view(|v| v.minimap.inside = true);
        assert_eq!(
            s.eval::<u8>("return m:GetZoom()").unwrap(),
            MINIMAP_DEFAULT_ZOOM,
            "indoors reads the separate indoor index, not the outdoor 2"
        );
        s.run("m:SetZoom(5)").unwrap();
        assert_eq!(s.eval::<u8>("return m:GetZoom()").unwrap(), 5);

        test_view(|v| v.minimap.inside = false);
        assert_eq!(
            s.eval::<u8>("return m:GetZoom()").unwrap(),
            2,
            "the outdoor index survived an indoor zoom"
        );
    });
}

/// `SetZoom` writes the live index and its CVar (`minimapInsideZoom` inside a WMO, `minimapZoom`
/// outside), as the client's zoom setter sets the CVar (`0x7f3b09`, `0x7f3b2d`).
#[test]
fn setzoom_persists_the_level_through_the_cvar_it_belongs_to() {
    let mut s = script();
    s.register_cvars([("minimapZoom", "3"), ("minimapInsideZoom", "3")]);
    s.run(r#"m = CreateFrame("Minimap", "TestMinimap")"#)
        .unwrap();

    s.run("m:SetZoom(5)").unwrap();
    assert_eq!(
        s.take_cvar_changes(),
        vec![("minimapZoom".to_string(), "5".to_string())]
    );
    assert_eq!(s.cvar("minimapInsideZoom").as_deref(), Some("3"));

    let mut view = TestView::default();
    view.minimap.inside = true;
    lending(&mut view, || s.run("m:SetZoom(0)").unwrap());
    assert_eq!(
        s.take_cvar_changes(),
        vec![("minimapInsideZoom".to_string(), "0".to_string())]
    );
    assert_eq!(s.cvar("minimapZoom").as_deref(), Some("5"));

    // A no-op zoom queues nothing.
    lending(&mut view, || s.run("m:SetZoom(0)").unwrap());
    assert!(s.take_cvar_changes().is_empty());
}

/// The live indices are statics outside the VM (`0xaf4e4c`, `0xaf4e50`): `GetZoom` reads the lent
/// view's, `SetZoom` writes them (`0x7f3b09`), and a fresh VM, as a reload builds, reads what the
/// last one left, never its CVar.
#[test]
fn the_zoom_indices_live_in_the_view_and_outlast_the_vm() {
    let mut view = TestView::default();
    view.minimap.zoom = Some([1, 4]);
    let s = script();
    s.register_cvars([("minimapZoom", "3"), ("minimapInsideZoom", "3")]);
    s.run(r#"m = CreateFrame("Minimap", "TestMinimap")"#)
        .unwrap();
    lending(&mut view, || {
        assert_eq!(s.eval::<u8>("return m:GetZoom()").unwrap(), 1);
        test_view(|v| v.minimap.inside = true);
        assert_eq!(s.eval::<u8>("return m:GetZoom()").unwrap(), 4);
        s.run("m:SetZoom(2)").unwrap();
    });
    assert_eq!(view.minimap.zoom, Some([1, 2]), "the indoor static took it");
    drop(s);
    let s = script();
    s.register_cvars([("minimapZoom", "5"), ("minimapInsideZoom", "5")]);
    s.run(r#"m = CreateFrame("Minimap", "TestMinimap")"#)
        .unwrap();
    view.minimap.inside = false;
    lending(&mut view, || {
        assert_eq!(
            s.eval::<u8>("return m:GetZoom()").unwrap(),
            1,
            "the new VM reads the static, not minimapZoom"
        );
    });
}

/// With no host CVars (a bare harness, a glue-only run) the engine-side write is a silent no-op.
#[test]
fn zooming_without_a_registered_cvar_table_is_silent() {
    let mut s = script();
    s.run(r#"m = CreateFrame("Minimap", "TestMinimap") m:SetZoom(4)"#)
        .unwrap();
    assert_eq!(s.eval::<u8>("return m:GetZoom()").unwrap(), 4);
    assert!(s.take_cvar_changes().is_empty());
    assert!(
        s.take_warnings().is_empty(),
        "no warning for an engine write"
    );
}

/// The layer update stores the facing the draw turns the map and arrow by (`0x57bcc0`, read at
/// `0x5820af`/`0x5820e5`): a turn with nothing else moving re-reads the Minimap's own entry.
#[test]
fn a_turn_on_a_quiet_ui_reaches_the_minimap_entry() {
    let mut s = script();
    s.run(
        "m = CreateFrame('Minimap', 'Minimap') m:SetPoint('TOPLEFT') m:SetWidth(140)          m:SetHeight(140)",
    )
    .unwrap();
    let facing = |q: &[ExtractedQuad]| {
        q.iter()
            .find_map(|q| match q.content {
                QuadContent::Minimap { facing, .. } => Some(facing),
                _ => None,
            })
            .expect("the Minimap content quad")
    };
    let mut view = TestView::default();
    let mut turn = |s: &mut UiScript, f: f32| {
        lending(&mut view, || {
            test_view(|v| v.minimap.camera_facing = Some(f));
            s.tick(0.0);
        });
    };
    turn(&mut s, 0.5);
    s.resolve();
    let held = s.extract();
    assert_eq!(facing(&held), 0.5);
    let (epoch, paint) = (s.visual_epoch(), s.paint_epoch());
    turn(&mut s, 2.0);
    assert_eq!(s.visual_epoch(), epoch, "a turn moves no layout");
    assert_ne!(s.paint_epoch(), paint, "a turn repaints the Minimap");
    let patched = s.extract_patched(&held).expect("a paint-only patch");
    assert_eq!(facing(&patched), 2.0);
    assert_eq!(patched, s.extract());
    // An unchanged facing paints nothing.
    let paint = s.paint_epoch();
    turn(&mut s, 2.0);
    assert_eq!(s.paint_epoch(), paint);
}

/// Before its first layer update a Minimap draws at the ctor's facing, `-10000` (`0x57dcb3` loads
/// `0x9ea4cc` into `+0x2a4` at `0x57dcc0`), as 12340's draw reads it (`0x5820af`); a camera with no
/// layer update between leaves it there.
#[test]
fn a_minimap_draws_at_the_ctors_facing_until_its_first_layer_update() {
    let mut s = script();
    s.run("m = CreateFrame('Minimap', 'Minimap') m:SetPoint('TOPLEFT') m:SetWidth(140) m:SetHeight(140)")
        .unwrap();
    s.resolve();
    let facing = |q: &[ExtractedQuad]| {
        q.iter()
            .find_map(|q| match q.content {
                QuadContent::Minimap { facing, .. } => Some(facing),
                _ => None,
            })
            .expect("the Minimap content quad")
    };
    assert_eq!(facing(&s.extract()), -10000.0);
    let mut view = TestView::default();
    lending(&mut view, || {
        test_view(|v| v.minimap.camera_facing = Some(1.5));
        s.tick(0.0);
    });
    assert_eq!(facing(&s.extract()), 1.5, "the first layer update turns it");
}

/// The minimap's constructor builds nine model children before the XML `<Frames>` descent, the last
/// being the player arrow `[Minimap+0x338]`, so `({Minimap:GetChildren()})[9]` is the arrow;
/// Questie and pfQuest read the player's heading from it.
#[test]
fn a_minimap_is_born_with_nine_model_children_and_the_ninth_is_the_player_arrow() {
    let mut s = script();
    s.run(r#"m = CreateFrame("Minimap", "TestMinimap")"#)
        .unwrap();

    assert_eq!(
        s.eval::<usize>("return m:GetNumChildren()").unwrap(),
        MINIMAP_ENGINE_CHILDREN,
        "a fresh Minimap has the ctor's nine and nothing else"
    );
    assert_eq!(
        s.eval::<String>("return ({m:GetChildren()})[9]:GetObjectType()")
            .unwrap(),
        "Model",
        "all nine are Models — index 9 included"
    );
    assert!(s
        .eval::<bool>(
            "local n = 0 for _, c in ipairs({m:GetChildren()}) do \
             if c:GetObjectType() == 'Model' then n = n + 1 end end return n == 9"
        )
        .unwrap());

    // The arrow's own model facing is 0 until the app pushes, the ctor default.
    s.run("function ArrowFacing() return ({Minimap:GetChildren()})[9]:GetFacing() end")
        .unwrap();
    s.run(r#"Minimap = m"#).unwrap();
    assert_eq!(s.eval::<f32>("return ArrowFacing()").unwrap(), 0.0);

    // The layer update turns the arrow to the camera target's facing, unchanged.
    let mut view = TestView::default();
    let mut turn = |s: &mut UiScript, facing: f32| {
        lending(&mut view, || {
            test_view(|v| v.minimap.camera_facing = Some(facing));
            s.tick(0.0);
        });
    };
    turn(&mut s, 2.5);
    assert_eq!(s.eval::<f32>("return ArrowFacing()").unwrap(), 2.5);

    // The arrow's pane is never anchored, so a turn moves no mutation count; one an addon anchors
    // paints its facing.
    s.resolve();
    turn(&mut s, 2.5);
    let settled = s.visual_epoch();
    turn(&mut s, 1.0);
    assert_eq!(
        s.visual_epoch(),
        settled,
        "an unanchored pane paints nothing"
    );
    s.run("Minimap:SetPoint('TOPLEFT') Minimap:SetWidth(140) Minimap:SetHeight(140)")
        .unwrap();
    s.run("({Minimap:GetChildren()})[9]:SetAllPoints(Minimap)")
        .unwrap();
    s.resolve();
    let settled = s.visual_epoch();
    turn(&mut s, 2.0);
    assert_ne!(s.visual_epoch(), settled, "an anchored pane redraws");
    s.run("({Minimap:GetChildren()})[9]:ClearAllPoints()")
        .unwrap();
    s.resolve();

    // An addon's own child lands at index 10 and does not displace the arrow.
    s.run(r#"extra = CreateFrame("Frame", nil, m)"#).unwrap();
    turn(&mut s, -1.25);
    assert_eq!(s.eval::<f32>("return ArrowFacing()").unwrap(), -1.25);
    assert_eq!(
        s.eval::<usize>("return m:GetNumChildren()").unwrap(),
        MINIMAP_ENGINE_CHILDREN + 1
    );
    assert_eq!(
        s.eval::<String>("return ({m:GetChildren()})[10]:GetObjectType()")
            .unwrap(),
        "Frame"
    );

    // The model files come from the minimap's XML load, so a Lua-built one has none.
    assert!(s
        .eval::<Option<String>>("return ({m:GetChildren()})[9]:GetModel()")
        .unwrap()
        .is_none_or(|p| p.is_empty()));
}

/// `SetBlipTexture(file)` hands the minimap its object-blip atlas, which the blips draw from
/// (`0x583eee`); one that does not load is handed too, as it replaces the drawn atlas before the
/// setter raises. An empty name is a usage error and hands nothing.
#[test]
fn set_blip_texture_hands_the_minimap_its_atlas() {
    let mut s = script();
    s.run(r#"m = CreateFrame("Minimap", "TestMinimap")"#)
        .unwrap();
    let mut view = TestView::default();
    lending(&mut view, || {
        s.run(r#"m:SetBlipTexture("Interface\\AddOns\\BlipRepro\\objecticons")"#)
            .unwrap();
        assert!(s.run(r#"m:SetBlipTexture("")"#).is_err());
        assert_eq!(
            test_view(|v| v.minimap.blips.clone()),
            vec!["Interface\\AddOns\\BlipRepro\\objecticons".to_string()]
        );
    });
    s.set_texture_size_probe(Box::new(|_| None));
    let mut view = TestView::default();
    lending(&mut view, || {
        let err = s
            .run(r#"m:SetBlipTexture("Interface\\Missing")"#)
            .unwrap_err();
        assert!(err.to_string().contains("Couldn't load the file"), "{err}");
        assert_eq!(
            test_view(|v| v.minimap.blips.clone()),
            vec!["Interface\\Missing".to_string()]
        );
    });
}

/// `SetMaskTexture(file)` loads the mask in the call (`0x583860`): a non-string is the usage
/// error, a file that does not load raises its error, and there is no getter.
#[test]
fn set_mask_texture_loads_in_the_call() {
    let s = script();
    s.run(r#"m = CreateFrame("Minimap", "TestMinimap")"#)
        .unwrap();
    let mut view = TestView::default();
    lending(&mut view, || {
        s.run(r#"m:SetMaskTexture("Interface\\AddOns\\Sq\\mask")"#)
            .unwrap();
        assert_eq!(
            test_view(|v| v.minimap.masks.clone()),
            vec!["Interface\\AddOns\\Sq\\mask".to_string()]
        );
        let usage = s.run("m:SetMaskTexture(nil)").unwrap_err().to_string();
        assert!(
            usage.contains("Usage: TestMinimap:SetMaskTexture(\"file\")"),
            "{usage}"
        );
        test_view(|v| v.minimap.mask_fails = true);
        let load = s
            .run(r#"m:SetMaskTexture("Nope")"#)
            .unwrap_err()
            .to_string();
        assert!(
            load.contains("TestMinimap:SetMaskTexture(): Couldn't load the file Nope"),
            "{load}"
        );
    });
    assert!(s.eval::<bool>("return m.GetMaskTexture == nil").unwrap());
}

/// `PingLocation` seats in the call (`0x57ed70`): `MINIMAP_PING` fires before the call returns,
/// as `player`, with the offsets `GetPingPosition` answers (`0x57efe0`); the packet goes out only
/// in a party or raid (`0x57ef25`), and nothing happens without the player object.
#[test]
fn ping_location_seats_and_fires_inside_the_call() {
    let mut s = script();
    s.run(
        r#"
        m = CreateFrame("Minimap", "Minimap")
        m:SetWidth(140); m:SetHeight(140); m:SetPoint("CENTER")
        Seen = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("MINIMAP_PING")
        f:SetScript("OnEvent", function(_, e, unit, x, y)
            Seen[#Seen + 1] = string.format("%s %.3f %.3f", unit, x, y)
        end)
        "#,
    )
    .unwrap();
    s.resolve();
    let mut view = TestView::default();
    lending(&mut view, || {
        s.run("m:PingLocation(35, 0)").unwrap();
        assert_eq!(
            s.eval::<usize>("return #Seen").unwrap(),
            0,
            "no player object"
        );
        test_view(|v| {
            v.player = Some(7);
            v.minimap.player_xy = Some((100.0, 50.0));
        });
        let at_call = s
            .eval::<String>("m:PingLocation(35, 0) return Seen[1] or 'none'")
            .unwrap();
        assert_eq!(at_call, "player 0.250 0.000", "fired inside the call");
        let (x, y): (f32, f32) = s.eval("return m:GetPingPosition()").unwrap();
        assert!((x - 0.25).abs() < 1e-4 && y.abs() < 1e-4, "{x} {y}");
        assert!(
            test_view(|v| v.minimap.pings_sent.is_empty()),
            "solo: no packet"
        );
        // Walking half the offset east moves the read, not the stored point.
        let radius = crate::widget::minimap_view_radius(3, 3, false);
        test_view(|v| v.minimap.player_xy = Some((100.0, 50.0 - radius * 0.25)));
        let (x, _): (f32, f32) = s.eval("return m:GetPingPosition()").unwrap();
        assert!((x - 0.125).abs() < 1e-4, "{x}");
    });
}

/// `PingLocation` (`0x57ed70`) divides the frame's y by its width (`0x57ee5f`) and its x by its
/// height (`0x57ee71`), so on a 200 by 100 minimap a y of 20 is a tenth of the view diameter north
/// and an x of 20 a fifth east, read back by `GetPingPosition` and carried by `MINIMAP_PING`.
#[test]
fn ping_location_divides_y_by_the_width_and_x_by_the_height() {
    let mut s = script();
    s.run(
        r#"
        m = CreateFrame("Minimap", "Minimap")
        m:SetWidth(200); m:SetHeight(100); m:SetPoint("CENTER")
        Seen = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("MINIMAP_PING")
        f:SetScript("OnEvent", function(_, e, unit, x, y)
            Seen[#Seen + 1] = string.format("%s %.3f %.3f", unit, x, y)
        end)
        "#,
    )
    .unwrap();
    s.resolve();
    let mut view = TestView::default();
    lending(&mut view, || {
        test_view(|v| {
            v.player = Some(7);
            v.minimap.player_xy = Some((100.0, 50.0));
        });
        s.run("m:PingLocation(0, 20)").unwrap();
        let (x, y): (f32, f32) = s.eval("return m:GetPingPosition()").unwrap();
        assert!(x.abs() < 1e-4 && (y - 0.1).abs() < 1e-4, "north: {x} {y}");
        s.run("m:PingLocation(20, 0)").unwrap();
        let (x, y): (f32, f32) = s.eval("return m:GetPingPosition()").unwrap();
        assert!((x - 0.2).abs() < 1e-4 && y.abs() < 1e-4, "east: {x} {y}");
        assert_eq!(
            s.eval::<String>("return table.concat(Seen, '|')").unwrap(),
            "player 0.000 0.100|player 0.200 0.000"
        );
    });
}

/// `PingLocation` reads the size slots (`0x57ee5f`, `0x57ee71`), not the laid-out span: a 100 by
/// 100 minimap stretched to 300 wide by its anchors still pings a y of 20 as a fifth of the view
/// diameter, as `GetWidth` answers 100 there.
#[test]
fn ping_location_reads_the_set_size_past_a_stretch() {
    let mut s = script();
    s.run(
        r#"
        m = CreateFrame("Minimap", "Minimap")
        m:SetWidth(100); m:SetHeight(100)
        m:SetPoint("LEFT", UIParent, "CENTER", -150, 0)
        m:SetPoint("RIGHT", UIParent, "CENTER", 150, 0)
        "#,
    )
    .unwrap();
    s.resolve();
    assert_eq!(s.eval::<f32>("return m:GetWidth()").unwrap(), 100.0);
    assert_eq!(
        s.eval::<f32>("return m:GetRight() - m:GetLeft()").unwrap(),
        300.0
    );
    let mut view = TestView::default();
    lending(&mut view, || {
        test_view(|v| {
            v.player = Some(7);
            v.minimap.player_xy = Some((100.0, 50.0));
        });
        s.run("m:PingLocation(0, 20)").unwrap();
        let (x, y): (f32, f32) = s.eval("return m:GetPingPosition()").unwrap();
        assert!(x.abs() < 1e-4 && (y - 0.2).abs() < 1e-4, "{x} {y}");
    });
}

/// `PingLocation` tests both offsets with `lua_isnumber` (`0x57edbb`, `0x57edce`): a numeric
/// string is a number, and any other value pings at the player's own point without an error
/// (`0x57eefd`, the offsets at 0 from `0x57eda2`), the receiver unread on that path (`0x57edfa`).
#[test]
fn ping_location_pings_at_the_player_when_an_offset_is_not_a_number() {
    let mut s = script();
    s.run(
        r#"
        m = CreateFrame("Minimap", "Minimap")
        m:SetWidth(140); m:SetHeight(140); m:SetPoint("CENTER")
        Seen = {}
        local f = CreateFrame("Frame")
        f:RegisterEvent("MINIMAP_PING")
        f:SetScript("OnEvent", function(_, e, unit, x, y)
            Seen[#Seen + 1] = string.format("%s %.3f %.3f", unit, x, y)
        end)
        "#,
    )
    .unwrap();
    s.resolve();
    let mut view = TestView::default();
    lending(&mut view, || {
        test_view(|v| {
            v.player = Some(7);
            v.minimap.player_xy = Some((100.0, 50.0));
        });
        s.run("m:PingLocation('35', '0')").unwrap();
        for call in [
            "m:PingLocation('a', 'b')",
            "m:PingLocation({}, 0)",
            "m:PingLocation(35, true)",
            "m:PingLocation(35)",
            "m.PingLocation(nil, 'a', 0)",
        ] {
            s.run(call).unwrap_or_else(|e| panic!("{call}: {e}"));
        }
        assert_eq!(
            s.eval::<String>("return table.concat(Seen, '|')").unwrap(),
            ["player 0.250 0.000"; 1]
                .into_iter()
                .chain(["player 0.000 0.000"; 5])
                .collect::<Vec<_>>()
                .join("|")
        );
        let (x, y): (f32, f32) = s.eval("return m:GetPingPosition()").unwrap();
        assert!(x.abs() < 1e-4 && y.abs() < 1e-4, "{x} {y}");
        let err = s.run("m.PingLocation(nil, 1, 2)").unwrap_err().to_string();
        assert!(err.contains("non-table object"), "{err}");
    });
}

/// A minimap sized by its anchors alone has zero slots, where 12340 divides by zero; benilla takes
/// the laid-out span instead (docs/deviations/bugs.md), so the ping stays finite.
#[test]
fn ping_location_on_an_anchor_sized_minimap_takes_the_laid_out_span() {
    let mut s = script();
    s.run(
        r#"
        m = CreateFrame("Minimap", "Minimap")
        m:SetPoint("TOPLEFT", UIParent, "CENTER", -100, 50)
        m:SetPoint("BOTTOMRIGHT", UIParent, "CENTER", 100, -50)
        "#,
    )
    .unwrap();
    s.resolve();
    assert_eq!(s.eval::<f32>("return m:GetWidth(true)").unwrap(), 0.0);
    let mut view = TestView::default();
    lending(&mut view, || {
        test_view(|v| {
            v.player = Some(7);
            v.minimap.player_xy = Some((100.0, 50.0));
        });
        s.run("m:PingLocation(20, 20)").unwrap();
        let (x, y): (f32, f32) = s.eval("return m:GetPingPosition()").unwrap();
        assert!((x - 0.2).abs() < 1e-4 && (y - 0.1).abs() < 1e-4, "{x} {y}");
    });
}

/// The hover walk calls each frame's track update top-down and stops at the first that claims the
/// pointer (`0x4946a0`-`0x4946db`): over the Minimap its track update runs and lands, over a
/// mouse-enabled child above it the walk stops first and the Minimap's never runs, and off every
/// frame the walk reaches the Minimap, whose track update misses.
#[test]
fn the_hover_walk_runs_the_minimaps_track_update_only_when_it_reaches_it() {
    let mut s = script();
    s.run(
        r#"
        m = CreateFrame("Minimap", "Minimap")
        m:SetWidth(140); m:SetHeight(140)
        m:SetPoint("BOTTOMLEFT", UIParent, "BOTTOMLEFT", 0, 0)
        b = CreateFrame("Button", "MinimapZoomIn", m)
        b:SetWidth(20); b:SetHeight(20)
        b:SetPoint("BOTTOMLEFT", m, "BOTTOMLEFT", 0, 0)
        "#,
    )
    .unwrap();
    s.resolve();
    let walk = |s: &mut UiScript, x: f32, y: f32| {
        s.mouse_move(x, y);
        let (walked, cursor) = s.minimap_track_walk();
        assert_eq!(cursor, (x, y), "the walk's cursor");
        walked
            .iter()
            .map(|m| {
                let r = m.rect;
                (m.landed, (r.left, r.bottom, r.right, r.top))
            })
            .collect::<Vec<_>>()
    };
    let rect = (0.0, 0.0, 140.0, 140.0);
    assert_eq!(walk(&mut s, 70.0, 70.0), [(true, rect)], "over the Minimap");
    assert_eq!(
        walk(&mut s, 10.0, 10.0),
        [],
        "the button above claimed it first"
    );
    assert_eq!(
        walk(&mut s, 600.0, 400.0),
        [(false, rect)],
        "off every frame"
    );
    // The rect is the one at the call: a move after the walk is read.
    s.run(r#"m:SetPoint("BOTTOMLEFT", UIParent, "BOTTOMLEFT", 0, 20)"#)
        .unwrap();
    let (walked, _) = s.minimap_track_walk();
    assert_eq!(walked[0].rect.bottom, 20.0);
}

/// The host-side alpha read for a frame the app draws itself, such as the stock `MiniMapPing`.
#[test]
fn frame_effective_alpha_reads_the_shown_frames_alpha() {
    let s = UiScript::new().unwrap();
    s.run(
        r#"p = CreateFrame("Frame", "PingParent")
           f = CreateFrame("Model", "PingModel", p) f:SetAlpha(0.5) f:Hide()"#,
    )
    .unwrap();
    assert_eq!(s.frame_effective_alpha("PingModel"), None, "hidden");
    assert_eq!(s.frame_effective_alpha("NoSuchFrame"), None);
    s.run("f:Show()").unwrap();
    let a = s.frame_effective_alpha("PingModel").expect("shown");
    assert_eq!(a, 127.0 / 255.0, "the frame's alpha byte");
    s.run("p:Hide()").unwrap();
    assert_eq!(
        s.frame_effective_alpha("PingModel"),
        None,
        "hidden through the parent"
    );
}

/// An empty name clears the player texture and answers success (`0x485a21` to `0x485ac0`), so the
/// arrow draws at no size; naming a file again brings it back. Carbonite clears it with `""`.
#[test]
fn an_empty_player_texture_clears_the_arrow_without_raising() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    // Only the stock arrow resolves, so the empty name cannot pass as a loaded file.
    s.set_texture_size_probe(Box::new(|p| {
        (p == "Interface\\Minimap\\MinimapArrow").then_some((32, 32))
    }));
    s.run(
        r#"
        m = CreateFrame("Minimap", "TestMinimap")
        m:SetWidth(140); m:SetHeight(140); m:SetPoint("TOPRIGHT", 0, 0)
        m:SetPlayerTextureHeight(40); m:SetPlayerTextureWidth(40)
    "#,
    )
    .unwrap();
    let arrow = |s: &mut crate::script::UiScript| {
        s.resolve();
        let mm = s
            .extract()
            .into_iter()
            .find(|q| matches!(&q.content, QuadContent::Minimap { .. }))
            .expect("the Minimap content quad");
        let QuadContent::Minimap { player_texture, .. } = mm.content else {
            unreachable!()
        };
        player_texture
    };
    s.run(r#"m:SetPlayerTexture("")"#)
        .expect("an empty name is a clear, not a load failure");
    assert_eq!(
        arrow(&mut s),
        [0.0, 0.0],
        "a cleared texture draws no arrow"
    );
    s.run(r#"m:SetPlayerTexture("Interface\\Minimap\\MinimapArrow")"#)
        .unwrap();
    assert_eq!(arrow(&mut s), [40.0, 40.0], "a named file draws again");
    let err = s
        .run(r#"m:SetPlayerTexture("Interface\\NoSuchArrow")"#)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("TestMinimap:SetPlayerTexture(): Couldn't load the file"),
        "a file that does not load still raises (`0x57e1b1`): {err}"
    );
}

/// `MinimapPing_OnLoad` sizes the player texture 40 by 40 (`Minimap.lua:11-12`); it rides the
/// content quad scaled like the rect, and a non-number raises the named Usage.
#[test]
fn the_player_texture_size_rides_extraction_scaled_like_the_rect() {
    let mut s = script();
    s.set_screen_size(800.0, 600.0);
    s.run(
        r#"
        m = CreateFrame("Minimap", "TestMinimap")
        m:SetWidth(140); m:SetHeight(140); m:SetPoint("TOPRIGHT", 0, 0)
        m:SetScale(2)
        m:SetPlayerTextureHeight(40); m:SetPlayerTextureWidth(30)
    "#,
    )
    .unwrap();
    s.resolve();
    let mm = s
        .extract()
        .into_iter()
        .find(|q| matches!(&q.content, QuadContent::Minimap { .. }))
        .expect("the Minimap content quad");
    let QuadContent::Minimap { player_texture, .. } = mm.content else {
        unreachable!()
    };
    assert_eq!(player_texture, [60.0, 80.0]);
    let err = s.run("m:SetPlayerTextureHeight()").unwrap_err().to_string();
    assert!(
        err.contains("TestMinimap:SetPlayerTextureHeight(height)"),
        "{err}"
    );
}

/// The calendar's date verbs read the game clock at the call (`0x5b8160` reads `0xd37fa0`,
/// `0xd37fa8`, `0xd37fa4`), the object `GetGameTime` reads, not the minute the last tick ran on.
#[test]
fn the_calendar_date_verbs_read_the_game_clock_at_the_call() {
    let mut s = script();
    // The last minute tick ran on the 3rd of March 2026, a Tuesday.
    s.calendar_minute_tick(WowTime {
        weekday: 2,
        ..WowTime::date(2, 2, 26)
    });
    let mut view = TestView::default();
    lending(&mut view, || {
        test_view(|v| {
            v.minimap.game_clock = Some(WowTime {
                hour: 0,
                minute: 5,
                weekday: 3,
                ..WowTime::date(2, 3, 26)
            });
        });
        let date: String = s.eval("return strjoin('/', CalendarGetDate())").unwrap();
        assert_eq!(
            date, "4/3/4/2026",
            "weekday, month, day, year of the clock now"
        );
        let month: String = s.eval("return strjoin('/', CalendarGetMonth())").unwrap();
        assert!(month.starts_with("3/2026/31/"), "{month}");
    });
    // With no view lent, the last tick's.
    let date: String = s.eval("return strjoin('/', CalendarGetDate())").unwrap();
    assert_eq!(date, "3/3/3/2026");
}

/// A calendar packet the in-turn feed applies reads the game clock the feed set for it, the one
/// its handler read at the packet as 12340's reads `0xd37f98`, so a VM no minute tick has reached
/// yet still dates it: an
/// invite to an event still ahead on that clock is pending, and an unset clock dates nothing
/// ahead (`0x76c970`).
#[test]
fn a_calendar_packet_reads_the_clock_the_feed_read_at_its_call() {
    let pending_after = |clock: Option<WowTime>| -> i64 {
        let mut s = script();
        s.set_calendar_player(Some(CalendarPlayerView {
            guid: 0x10,
            level: 80,
            guild_id: 0,
            arena_teams: [0; 3],
            pvp_faction: 1,
            faction_group: 1,
        }));
        // The 1st of November 2026, read by the feed; the event is on the 1st of December.
        s.set_calendar_feed_clock(clock);
        s.calendar_packet(CalendarWire::SendCalendar(Box::new(CalendarSnapshotView {
            invites: vec![CalendarInviteRefView {
                event_id: 7,
                invite_id: 70,
                status: 0,
                rank: 0,
                invite_type: 0,
                inviter: 0x20,
            }],
            events: vec![CalendarEventRowView {
                event_id: 7,
                title: "Naxx".into(),
                event_type: 0,
                start: WowTime {
                    hour: 20,
                    ..WowTime::date(11, 0, 26)
                }
                .encode(),
                flags: 0,
                texture: -1,
                creator: 0x20,
            }],
            ..Default::default()
        })));
        s.set_calendar_feed_clock(None);
        s.eval("return CalendarGetNumPendingInvites()").unwrap()
    };
    assert_eq!(
        pending_after(Some(WowTime::date(10, 0, 26))),
        1,
        "ahead on the clock"
    );
    assert_eq!(pending_after(None), 0, "an unset clock");
}
