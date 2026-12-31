//! The nameplate ABI as plate addons read it, one idiom per test; the region positions are 12340's
//! (`0x98f790`).

use crate::script::{
    PlateCastSource, PlateCastSpell, PlateGeometry, PlateState, PlateVisit, UiScript,
};

/// A VM with a `WorldFrame` to hang plates off, all [`UiScript::sync_nameplates`] requires.
fn vm() -> UiScript {
    let mut s = UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(r#"WorldFrame = CreateFrame("WorldFrame", "WorldFrame") WorldFrame:SetAllPoints()"#)
        .unwrap();
    s.resolve();
    s
}

/// A 1280 px window, where one gx unit is 1280 px, so the 0.1 × 0.025 plate is 128 × 32.
fn geometry() -> PlateGeometry {
    PlateGeometry {
        width: 128.0,
        height: 32.0,
        bar_off_x: 4.0,
        bar_off_y: 4.0,
        bar_width: 103.0,
        bar_height: 9.0,
        level_off_x: 11.8,
        level_off_y: 9.1,
        skull_size: 12.8,
        raid_size: 25.6,
        flash_width: 140.8,
        flash_height: 37.1,
        flash_off_x: -1.3,
        flash_off_y: -8.3,
        elite_width: 37.6,
        elite_height: 27.5,
        elite_off_x: 3.8,
        elite_off_y: -1.3,
        cast_off: 4.0,
        cast_icon_size: 12.8,
        name_height: 12.8,
        level_height: 11.0,
        shadow_offset: 1.0,
    }
}

fn plate(name: &str, health: f32, max: f32) -> PlateState {
    PlateState {
        // A hash of the name stands in for the GUID: stable per unit, distinct between units.
        key: name.bytes().map(u64::from).sum(),
        top_centre: (500.0, 400.0),
        health,
        max_health: max,
        bar_colour: [1.0, 0.0, 0.0],
        name: name.to_string(),
        level: Some(12),
        skull: false,
        level_colour: [1.0, 1.0, 0.0],
        elite: false,
        raid_icon: None,
        alpha: 1.0,
        lit: false,
        target: false,
        depth: 10.0,
        cast: None,
        threat: 0,
    }
}

/// A walk that visits exactly the shown units, in the states' order.
fn walk_of(states: &[PlateState]) -> Vec<PlateVisit> {
    states
        .iter()
        .enumerate()
        .map(|(i, state)| PlateVisit {
            key: state.key,
            state: Some(i as u32),
        })
        .collect()
}

/// A walk's unit the gate refused.
fn refused(state: &PlateState) -> PlateVisit {
    PlateVisit {
        key: state.key,
        state: None,
    }
}

/// A walk's unit whose plate shows, the `i`th of the states.
fn passed(state: &PlateState, i: u32) -> PlateVisit {
    PlateVisit {
        key: state.key,
        state: Some(i),
    }
}

/// Drive N plates and settle the layout, the way one app frame does.
fn drive(s: &mut UiScript, states: &[PlateState]) {
    s.sync_nameplates(geometry(), &walk_of(states), states);
    s.resolve();
}

/// The plate's middle: it hangs 32 units below its top centre (500, 400).
const ON_PLATE: (f32, f32) = (500.0, 384.0);

/// The world frame's focus pick at `point` with no target and no input held.
fn pick(s: &mut UiScript, point: (f32, f32)) -> Option<u64> {
    s.pick_nameplate_focus(point, None, false)
}

/// Pool slot `slot`'s focus look: the glow shown, the name yellow, the HIGHLIGHT layer on.
fn focus_look(s: &UiScript, slot: usize) -> (bool, bool, bool) {
    let lua = s.lua();
    let glow = s
        .eval::<bool>(&format!(
            "local p = select({}, WorldFrame:GetChildren()) \
             return (select(6, p:GetRegions())):IsShown() == 1",
            slot + 1
        ))
        .unwrap();
    let yellow = crate::script::nameplate::name_colour(lua, slot) == Some([1.0, 1.0, 0.0, 1.0]);
    let layer = crate::script::nameplate::highlight_enabled(lua, slot);
    (glow, yellow, layer)
}

/// The first plate's parent is the frame `Real` holds, and it sits where `top_centre` asks.
fn assert_on_the_world_frame(s: &mut UiScript, top_centre: (f64, f64)) {
    s.resolve();
    let (parented, x, top) = s
        .eval::<(bool, f64, f64)>(
            "local p = Real:GetChildren() local l, b, w, h = p:GetRect() \
             return p:GetParent() == Real, l + w / 2, b + h",
        )
        .unwrap();
    assert!(parented);
    assert_eq!((x.round(), top.round()), top_centre);
}

/// The plates hang from the world frame object (`0x4f90a9`, `0x725916`), whatever the global
/// `WorldFrame` holds.
#[test]
fn a_replaced_or_nil_world_frame_global_leaves_the_plates_in_place() {
    for swap in [
        "WorldFrame = CreateFrame('Frame') WorldFrame:SetWidth(5) WorldFrame:SetHeight(5) \
         WorldFrame:SetPoint('CENTER')",
        "WorldFrame = CreateFrame('Frame', 'WorldFrame')",
        "WorldFrame = nil",
    ] {
        let mut s = vm();
        s.run("Real = WorldFrame").unwrap();
        s.run(swap).unwrap();
        let mut states = [plate("Kobold", 80.0, 100.0)];
        drive(&mut s, &states);
        assert_on_the_world_frame(&mut s, (500.0, 400.0));
        states[0].top_centre = (300.0, 200.0);
        drive(&mut s, &states);
        assert_on_the_world_frame(&mut s, (300.0, 200.0));
    }
}

/// The world frame is found by its kind: another frame holding the name is not it.
#[test]
fn a_frame_that_only_has_the_world_frames_name_gets_no_plates() {
    let mut s = UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        "CreateFrame('Frame', 'WorldFrame') \
         Real = CreateFrame('WorldFrame') Real:SetAllPoints()",
    )
    .unwrap();
    s.resolve();
    drive(&mut s, &[plate("Kobold", 80.0, 100.0)]);
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetNumChildren()").unwrap(),
        0
    );
    assert_on_the_world_frame(&mut s, (500.0, 400.0));
}

/// The world frame's factory is spent by the first one, so Lua cannot make a second to mistake
/// for it.
#[test]
fn lua_cannot_make_a_second_world_frame() {
    let s = vm();
    assert!(s.run("CreateFrame('WorldFrame', 'Second')").is_err());
}

/// Plate addons walk only `WorldFrame:GetChildren()` past a count they never reset, so the list must not
/// shrink or reorder: a retired plate keeps its slot.
#[test]
fn the_worldframe_child_list_only_grows_and_keeps_its_order() {
    let mut s = vm();
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetNumChildren()").unwrap(),
        0
    );

    drive(
        &mut s,
        &[plate("Wolf", 30.0, 40.0), plate("Bear", 10.0, 90.0)],
    );
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetNumChildren()").unwrap(),
        2
    );

    // One unit leaves: its plate hides, and the list keeps its length.
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetNumChildren()").unwrap(),
        2
    );
    assert!(s
        .eval::<bool>(
            "local a, b = WorldFrame:GetChildren() return a:IsShown() == 1 and b:IsShown() == nil"
        )
        .unwrap());

    // A new unit takes the pooled plate back: the count stays 2.
    drive(
        &mut s,
        &[plate("Wolf", 30.0, 40.0), plate("Boar", 5.0, 50.0)],
    );
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetNumChildren()").unwrap(),
        2
    );
    assert_eq!(s.nameplate_pool_len(), 2);
}

/// The 3.3.5a plate test: a `WorldFrame` child with no name whose first region is the threat
/// flash's texture and whose second is the border's (`0x98f790`).
#[test]
fn a_plate_identifies_by_its_flash_and_border_textures() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert!(s
        .eval::<bool>(
            r#"
            local plate = WorldFrame:GetChildren()
            if plate:GetName() then return false end
            local flash, border = plate:GetRegions()
            return flash:GetObjectType() == "Texture"
               and flash:GetTexture() == "Interface\\TargetingFrame\\UI-TargetingFrame-Flash"
               and border:GetTexture() == "Interface\\Tooltips\\Nameplate-Border"
        "#
        )
        .unwrap());
}

/// Eleven regions in the constructor's creation order, each with its object type, draw layer, art
/// and blend mode, then two children, the health bar and the cast bar (`0x98f790`).
#[test]
fn the_region_and_child_tuples_are_eleven_and_two() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);

    assert_eq!(
        s.eval::<i64>("local p = WorldFrame:GetChildren() return p:GetNumRegions()")
            .unwrap(),
        11
    );
    assert_eq!(
        s.eval::<i64>("local p = WorldFrame:GetChildren() return p:GetNumChildren()")
            .unwrap(),
        2
    );
    let got: Vec<String> = s
        .eval(
            r#"
            local out = {}
            for _, r in ipairs({ WorldFrame:GetChildren():GetRegions() }) do
                local kind = r:GetObjectType()
                local art = kind == "Texture" and (r:GetTexture() or "-") or "-"
                local blend = kind == "Texture" and r:GetBlendMode() or "-"
                out[#out + 1] = table.concat({ kind, r:GetDrawLayer(), art, blend }, " ")
            end
            return out
        "#,
        )
        .unwrap();
    let want = [
        r"Texture BACKGROUND Interface\TargetingFrame\UI-TargetingFrame-Flash BLEND",
        r"Texture ARTWORK Interface\Tooltips\Nameplate-Border BLEND",
        r"Texture ARTWORK Interface\Tooltips\Nameplate-Border BLEND",
        r"Texture ARTWORK Interface\Tooltips\Nameplate-CastBar-Shield BLEND",
        r"Texture OVERLAY - BLEND",
        r"Texture HIGHLIGHT Interface\Tooltips\Nameplate-Glow ADD",
        r"FontString OVERLAY - -",
        r"FontString OVERLAY - -",
        r"Texture OVERLAY Interface\TargetingFrame\UI-TargetingFrame-Skull BLEND",
        r"Texture ARTWORK Interface\TargetingFrame\UI-RaidTargetingIcons BLEND",
        r"Texture BORDER Interface\Tooltips\EliteNameplateIcon BLEND",
    ];
    assert_eq!(got, want);
    // The flash's, the mirrored cast border's and the elite's texcoords, as `GetTexCoord` returns
    // them: upper-left, lower-left, upper-right, lower-right.
    let coords: Vec<f32> = s
        .eval(
            r#"
            local flash, _, cbborder, _, _, _, _, _, _, _, elite = WorldFrame:GetChildren():GetRegions()
            local out = {}
            for _, r in ipairs({ flash, cbborder, elite }) do
                for _, v in ipairs({ r:GetTexCoord() }) do out[#out + 1] = v end
            end
            return out
        "#,
        )
        .unwrap();
    #[rustfmt::skip]
    let want = [
        0.0, 0.53, 0.0, 0.6, 0.555, 0.53, 0.555, 0.6,
        1.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0,
        0.0, 0.0, 0.0, 0.84375, 0.578125, 0.0, 0.578125, 0.84375,
    ];
    assert_eq!(coords.len(), want.len());
    assert!(
        coords.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-6),
        "{coords:?}"
    );
    // The highlight is the one region the constructor hides.
    assert!(s
        .eval::<bool>(
            r#"
            local p = WorldFrame:GetChildren()
            local _, _, _, _, _, glow = p:GetRegions()
            local _, castbar = p:GetChildren()
            return glow:IsShown() == nil
               and castbar:GetObjectType() == "StatusBar"
               and castbar:IsShown() == nil
        "#
        )
        .unwrap());
    // The first child is the health bar: a StatusBar whose only region is its fill.
    assert!(s
        .eval::<bool>(
            r#"
            local p = WorldFrame:GetChildren()
            local healthbar = p:GetChildren()
            if healthbar:GetObjectType() ~= "StatusBar" then return false end
            if healthbar:GetNumRegions() ~= 1 then return false end
            local fill = healthbar:GetStatusBarTexture()
            return fill:GetTexture() == "Interface\\TargetingFrame\\UI-TargetingFrame-BarFill"
        "#
        )
        .unwrap());
}

/// The threat flash is the per-frame step's alone (`0x98e9f0`): a rebound plate's `OnShow` reads
/// the flash as the plate last held it, and the step writes it once the plate is up.
#[test]
fn a_rebound_plates_onshow_reads_the_flash_it_last_held() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(
        r#"FlashAtShow = nil
           local p = WorldFrame:GetChildren()
           p:HookScript("OnShow", function(self)
               FlashAtShow = self:GetRegions():IsShown() == 1
           end)"#,
    )
    .unwrap();
    drive(&mut s, &[]);
    s.run("WorldFrame:GetChildren():GetRegions():Show()")
        .unwrap();
    drive(&mut s, &[plate("Bear", 10.0, 90.0)]);
    assert!(s.eval::<bool>("return FlashAtShow == true").unwrap());
    assert!(s
        .eval::<bool>("return WorldFrame:GetChildren():GetRegions():IsShown() == nil")
        .unwrap());
}

/// Each plate's level and its two bars' levels, in child order.
fn levels(s: &mut UiScript) -> Vec<(i64, i64, i64)> {
    s.eval::<Vec<Vec<i64>>>(
        "local out = {}
         for _, p in ipairs({ WorldFrame:GetChildren() }) do
             local bar, cast = p:GetChildren()
             out[#out + 1] = { p:GetFrameLevel(), bar:GetFrameLevel(), cast:GetFrameLevel() }
         end
         return out",
    )
    .unwrap()
    .into_iter()
    .map(|l| (l[0], l[1], l[2]))
    .collect()
}

/// The constructor seats each bar a level under its plate (`0x98fa1a`-`0x98fa2c`,
/// `0x98fb36`-`0x98fb48`); the per-frame step lifts the target's plate to 20 and any other to 10,
/// shifting the bars with it (`0x98e9f9`-`0x98ea22`), and takes an addon's level back.
#[test]
fn the_target_plate_steps_to_level_20_and_the_rest_to_10() {
    let mut s = vm();
    let mut wolf = plate("Wolf", 30.0, 40.0);
    let mut bear = plate("Bear", 10.0, 90.0);
    wolf.target = true;
    drive(&mut s, &[wolf.clone(), bear.clone()]);
    assert_eq!(levels(&mut s), vec![(20, 19, 19), (10, 9, 9)]);

    // The target moves: the two plates swap levels on the next step.
    wolf.target = false;
    bear.target = true;
    drive(&mut s, &[wolf.clone(), bear.clone()]);
    assert_eq!(levels(&mut s), vec![(10, 9, 9), (20, 19, 19)]);

    // An addon's level lasts until the next step.
    s.run("WorldFrame:GetChildren():SetFrameLevel(3)").unwrap();
    drive(&mut s, &[wolf, bear]);
    assert_eq!(levels(&mut s), vec![(10, 9, 9), (20, 19, 19)]);
}

/// A rebound plate's `OnShow` reads the level the last unit left, its bars' too; the step after the
/// show writes the new unit's (`0x7256f9` ahead of `0x98e9f0`).
#[test]
fn a_rebound_plates_onshow_reads_the_level_it_last_held() {
    let mut s = vm();
    let mut wolf = plate("Wolf", 30.0, 40.0);
    wolf.target = true;
    drive(&mut s, std::slice::from_ref(&wolf));
    s.run(
        r#"local p = WorldFrame:GetChildren()
           p:HookScript("OnShow", function(self)
               local bar = self:GetChildren()
               LevelAtShow = { self:GetFrameLevel(), bar:GetFrameLevel() }
           end)"#,
    )
    .unwrap();
    drive(&mut s, &[]);
    drive(&mut s, &[plate("Bear", 10.0, 90.0)]);
    assert_eq!(
        s.eval::<Vec<i64>>("return LevelAtShow").unwrap(),
        vec![20, 19]
    );
    assert_eq!(levels(&mut s), vec![(10, 9, 9)]);
}

/// The flash shown and its vertex colour as the first plate holds them.
fn flash(s: &mut UiScript) -> (bool, [f64; 4]) {
    let (shown, r, g, b, a) = s
        .eval::<(bool, f64, f64, f64, f64)>(
            "local f = WorldFrame:GetChildren():GetRegions()
             local r, g, b, a = f:GetVertexColor()
             return f:IsShown() == 1, r, g, b, a",
        )
        .unwrap();
    (shown, [r, g, b, a])
}

/// The per-frame step's flash (`0x98e9f0`): a status past 1 with the warning flag on shows in the
/// status's colour from `0xad2d70` (`0x98eb23`-`0x98eb44`), the colour `GetThreatStatusColor`
/// gives one less; a status of 0 or 1, or the flag off, hides (`0x98eb58`).
#[test]
fn the_flash_shows_the_players_threat_status_while_the_warning_is_on() {
    let mut s = vm();
    s.register_cvars([("threatWarning", "3")]);
    let mut wolf = plate("Wolf", 30.0, 40.0);
    for status in [0, 1] {
        wolf.threat = status;
        drive(&mut s, std::slice::from_ref(&wolf));
        assert!(!flash(&mut s).0, "status {status}");
    }
    for status in 2..=4u8 {
        wolf.threat = status;
        drive(&mut s, std::slice::from_ref(&wolf));
        let (r, g, b) = s
            .eval::<(f64, f64, f64)>(&format!("return GetThreatStatusColor({})", status - 1))
            .unwrap();
        let (shown, colour) = flash(&mut s);
        assert!(shown, "status {status}");
        for (got, want) in colour.into_iter().zip([r, g, b, 1.0]) {
            assert!((got - want).abs() < 1e-3, "status {status}: {colour:?}");
        }
    }
    // The flag off hides the flash whatever the status; an addon's show lasts until the next step.
    s.set_cvar_host("threatWarning", "0");
    drive(&mut s, std::slice::from_ref(&wolf));
    assert!(!flash(&mut s).0);
    s.run("WorldFrame:GetChildren():GetRegions():Show()")
        .unwrap();
    drive(&mut s, std::slice::from_ref(&wolf));
    assert!(!flash(&mut s).0);
}

/// A rebound plate's `OnShow` reads the flash the last unit left, its colour too; the step after
/// the show writes the new unit's (`0x7256f9` ahead of `0x98e9f0`).
#[test]
fn a_rebound_plate_keeps_the_last_units_threat_flash_through_onshow() {
    let mut s = vm();
    s.register_cvars([("threatWarning", "3")]);
    let mut wolf = plate("Wolf", 30.0, 40.0);
    wolf.threat = 4;
    drive(&mut s, std::slice::from_ref(&wolf));
    s.run(
        r#"FlashAtShow = nil
           local p = WorldFrame:GetChildren()
           p:HookScript("OnShow", function(self)
               local f = self:GetRegions()
               local r, g, b = f:GetVertexColor()
               FlashAtShow = { f:IsShown() == 1, r, g, b }
           end)"#,
    )
    .unwrap();
    drive(&mut s, &[]);
    let mut bear = plate("Bear", 10.0, 90.0);
    bear.threat = 3;
    drive(&mut s, std::slice::from_ref(&bear));
    let (shown, r, g, b) = s
        .eval::<(bool, f64, f64, f64)>("return unpack(FlashAtShow)")
        .unwrap();
    assert!(shown);
    assert!((r - 1.0).abs() < 1e-3 && g.abs() < 1e-3 && b.abs() < 1e-3);
    let (shown, colour) = flash(&mut s);
    assert!(shown);
    assert!((colour[1] - 0.6).abs() < 1e-3 && colour[2].abs() < 1e-3);
}

/// The elite icon is written by the initialise (`0x98f75e`) ahead of the show (`0x7256f9`): a
/// rebound plate's `OnShow` reads the new unit's icon, shown for an elite after a normal unit.
#[test]
fn a_rebound_plates_onshow_reads_the_new_units_elite_icon() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(
        r#"EliteAtShow = nil
           local p = WorldFrame:GetChildren()
           p:HookScript("OnShow", function(self)
               EliteAtShow = select(11, self:GetRegions()):IsShown() == 1
           end)"#,
    )
    .unwrap();
    assert!(s
        .eval::<bool>("return select(11, WorldFrame:GetChildren():GetRegions()):IsShown() == nil")
        .unwrap());
    drive(&mut s, &[]);
    let mut bear = plate("Bear", 10.0, 90.0);
    bear.elite = true;
    drive(&mut s, &[bear]);
    assert!(s.eval::<bool>("return EliteAtShow == true").unwrap());
}

/// The elite icon (`0x98e6e0`) shows for the bind's elite, and its CENTER sits on the level
/// text's CENTER at (+0.003, -0.001) gx; the skull's on the level's own CENTER (`0x98f790`).
#[test]
fn the_elite_icon_and_skull_seat_on_the_level_text() {
    let mut s = vm();
    let mut wolf = plate("Wolf", 30.0, 40.0);
    wolf.elite = true;
    drive(&mut s, &[wolf]);
    let got: Vec<f32> = s
        .eval(
            r#"
            local _, _, _, _, _, _, _, level, skull, _, elite = WorldFrame:GetChildren():GetRegions()
            local lx, ly = level:GetCenter()
            local ex, ey = elite:GetCenter()
            local sx, sy = skull:GetCenter()
            return { elite:IsShown() or 0, ex - lx, ey - ly, sx - lx, sy - ly,
                     elite:GetWidth(), elite:GetHeight() }
        "#,
        )
        .unwrap();
    let want = [1.0, 3.8, -1.3, 0.0, 0.0, 37.6, 27.5];
    assert!(
        got.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-3),
        "{got:?}"
    );
}

/// The elite icon is the bind's alone (`0x98f75e` is the writer's only call): a unit that turns
/// elite under a held plate keeps it hidden until the plate is bound afresh.
#[test]
fn the_elite_icon_is_written_by_a_bind_alone() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive(&mut s, std::slice::from_ref(&wolf));
    let elite_shown = |s: &mut UiScript| {
        s.eval::<bool>("return (select(11, WorldFrame:GetChildren():GetRegions())):IsShown() == 1")
            .unwrap()
    };
    assert!(!elite_shown(&mut s));
    let mut elite = wolf.clone();
    elite.elite = true;
    drive(&mut s, &[elite.clone()]);
    assert!(!elite_shown(&mut s), "held plate keeps its bind's look");
    drive(&mut s, &[]);
    drive(&mut s, &[elite]);
    assert!(elite_shown(&mut s), "a fresh bind writes it");
}

const BOLT_ICON: &str = r"Interface\Icons\Spell_Fire_FlameBolt";

/// A Fireball from `start_ms` to `end_ms` on the `GetTime` clock, shielded or not.
fn bolt(start_ms: f64, end_ms: f64, shielded: bool) -> PlateCastSource {
    PlateCastSource {
        spell_id: 133,
        channel: false,
        start_ms,
        end_ms,
        not_interruptible: shielded,
        spell: Some(PlateCastSpell {
            icon: Some(BOLT_ICON.into()),
        }),
    }
}

/// `state` as the player's target running `cast`: the one plate the feed writes (`0x720e6d`).
fn targeted(state: &PlateState, cast: Option<PlateCastSource>) -> PlateState {
    PlateState {
        target: true,
        cast,
        ..state.clone()
    }
}

/// The cast bar (`0x98f040`): shown with its value, the casting colour and the spell icon; its
/// border is the plate's size, mirrored, half a plate down; the bar's BOTTOMRIGHT is inset 0.003125
/// gx left and up from the border's, and the icon sits 0.0092 gx right of the border's
/// BOTTOMLEFT, 0.0071 up.
#[test]
fn the_cast_bar_shows_under_the_health_bar() {
    let mut s = vm();
    let wolf = targeted(&plate("Wolf", 30.0, 40.0), Some(bolt(0.0, 2_500.0, false)));
    drive_at(&mut s, 1.0, &[wolf]);
    let got: (bool, f32, f32, f32, String) = s
        .eval(
            r#"
            local p = WorldFrame:GetChildren()
            local _, _, border, shield, icon = p:GetRegions()
            local _, bar = p:GetChildren()
            local lo, hi = bar:GetMinMaxValues()
            return border:IsShown() == 1 and shield:IsShown() == nil and icon:IsShown() == 1
                   and bar:IsShown() == 1,
                bar:GetValue(), lo, hi, icon:GetTexture()
        "#,
        )
        .unwrap();
    assert_eq!(
        got,
        (
            true,
            1.0,
            0.0,
            2.5,
            r"Interface\Icons\Spell_Fire_FlameBolt".to_string()
        )
    );
    let rects: Vec<f32> = s
        .eval::<Vec<f32>>(
            r#"
            local p = WorldFrame:GetChildren()
            local _, _, border, _, icon = p:GetRegions()
            local _, bar = p:GetChildren()
            local ix, iy = icon:GetCenter()
            return { p:GetTop(), p:GetBottom(), border:GetTop(), border:GetBottom(),
                     border:GetLeft(), border:GetRight(), bar:GetRight(), bar:GetBottom(),
                     bar:GetWidth(), bar:GetHeight(), ix, iy, icon:GetWidth() }
        "#,
        )
        .unwrap();
    // The plate hangs from (500, 400): top 400, bottom 368, centre 384.
    let want = [
        400.0, 368.0, 384.0, 352.0, 436.0, 564.0, 560.0, 356.0, 103.0, 9.0, 447.8, 361.1, 12.8,
    ];
    assert_eq!(rects.len(), want.len());
    assert!(
        rects.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-3),
        "{rects:?}"
    );
    let r = s
        .eval::<String>(
            r#"local _, bar = WorldFrame:GetChildren():GetChildren()
               local r, g, b = bar:GetStatusBarTexture():GetVertexColor()
               return string.format("%.2f %.2f %.2f", r, g, b)"#,
        )
        .unwrap();
    assert_eq!(r, "1.00 0.70 0.00", "the casting colour");
}

/// A cast that cannot be interrupted shows the shield in place of the border, the bar inset down
/// rather than up and the icon level with the border's bottom (`0x98f17b`-`0x98f254`); a stop
/// hides the bar and its art.
#[test]
fn the_shield_moves_the_bar_and_icon_and_the_stop_hides_all() {
    let mut s = vm();
    let mut wolf = targeted(&plate("Wolf", 30.0, 40.0), Some(bolt(0.0, 2_500.0, true)));
    drive_at(&mut s, 1.0, std::slice::from_ref(&wolf));
    let got: Vec<f32> = s
        .eval::<Vec<f32>>(
            r#"
            local p = WorldFrame:GetChildren()
            local _, _, border, shield, icon = p:GetRegions()
            local _, bar = p:GetChildren()
            local _, iy = icon:GetCenter()
            return { border:IsShown() or 0, shield:IsShown() or 0, bar:GetBottom(), iy,
                     shield:GetTop() }
        "#,
        )
        .unwrap();
    assert_eq!(got, vec![0.0, 1.0, 348.0, 352.0, 368.0]);
    wolf.cast = None;
    drive_at(&mut s, 1.0, &[wolf]);
    assert!(s
        .eval::<bool>(
            r#"
            local p = WorldFrame:GetChildren()
            local _, _, border, shield, icon = p:GetRegions()
            local _, bar = p:GetChildren()
            return bar:IsShown() == nil and border:IsShown() == nil and shield:IsShown() == nil
                   and icon:IsShown() == nil
        "#
        )
        .unwrap());
}

/// The constructor (`0x98f790`) anchors the name `BOTTOM` to `CENTER` and the level `CENTER` to
/// level `CENTER` to `BOTTOMRIGHT`, the reference's own anchors.
#[test]
fn the_two_fontstring_anchors_are_what_nameplates_validates() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert!(s
        .eval::<bool>(
            r#"
            local plate = WorldFrame:GetChildren()
            local Name, Level
            for _, region in ipairs({ plate:GetRegions() }) do
                if region:GetObjectType() == "FontString" then
                    local point, _, relativePoint = region:GetPoint()
                    if point == "BOTTOM" and relativePoint == "CENTER" then Name = region end
                    if point == "CENTER" and relativePoint == "BOTTOMRIGHT" then Level = region end
                end
            end
            return Name ~= nil and Level ~= nil
        "#
        )
        .unwrap());
}

/// `GetValue` is raw health, `[bar+0x320]`, not the fill fraction, and `GetMinMaxValues` is
/// `(0, maxHealth)` (`0x990280`); plate addons divide them.
#[test]
fn the_healthbar_reports_raw_health_and_its_max() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert!(s
        .eval::<bool>(
            r#"
            local healthbar = WorldFrame:GetChildren():GetChildren()
            local min, max = healthbar:GetMinMaxValues()
            return healthbar:GetValue() == 30 and min == 0 and max == 40
        "#
        )
        .unwrap());
}

/// Plate frames are born anonymous (`0x98f790`), and plate addons skip any named WorldFrame child.
#[test]
fn a_plate_is_anonymous() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert!(s
        .eval::<bool>("return WorldFrame:GetChildren():GetName() == nil")
        .unwrap());
}

/// The plate constructor (`0x98f790`) marks it explicitly protected, and the parent it protects is
/// `WorldFrame`; a QuestPOIFrame (`0x58ff50`) is born so too.
#[test]
fn a_plate_and_a_quest_poi_frame_are_born_protected() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(
        r#"
        local a, b = WorldFrame:GetChildren():IsProtected()
        assert(a == 1 and b == 1)
        a, b = WorldFrame:IsProtected()
        assert(a == 1 and b == nil)
        a, b = CreateFrame("QuestPOIFrame"):IsProtected()
        assert(a == 1 and b == 1)
        "#,
    )
    .unwrap();
}

/// Addons key per-plate state on the pooled plate frame (`[0xadaa94]`): a retired plate returns
/// as the same Lua object when bound again.
#[test]
fn a_retired_plate_returns_as_the_same_lua_object() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run("FirstPlate = WorldFrame:GetChildren()").unwrap();
    drive(&mut s, &[]);
    drive(&mut s, &[plate("Bear", 10.0, 90.0)]);
    assert!(s
        .eval::<bool>("return WorldFrame:GetChildren() == FirstPlate")
        .unwrap());
}

/// A released plate hides at once, fires its `OnHide`, and the next sync binds the unit a plate again (`0x725840`); another unit's plate is untouched.
#[test]
fn a_released_plate_hides_and_the_next_sync_rebinds_it() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    let bear = plate("Bear", 10.0, 90.0);
    drive(&mut s, &[wolf.clone(), bear.clone()]);
    s.run(
        r#"
        Hides = 0
        for _, p in ipairs({ WorldFrame:GetChildren() }) do
            p:HookScript("OnHide", function() Hides = Hides + 1 end)
        end
    "#,
    )
    .unwrap();
    s.release_nameplate(wolf.key);
    s.release_nameplate(0xdead);
    assert_eq!(s.eval::<i64>("return Hides").unwrap(), 1);
    let shown = |s: &UiScript| {
        s.eval::<i64>(
            "local n = 0 for _, p in ipairs({ WorldFrame:GetChildren() }) do if p:IsShown() then n = n + 1 end end return n",
        )
        .unwrap()
    };
    assert_eq!(shown(&s), 1);
    drive(&mut s, &[wolf, bear]);
    assert_eq!(shown(&s), 2);
    assert_eq!(s.eval::<i64>("return Hides").unwrap(), 1);
}

/// The pool is keyed by the unit's GUID, not by the driver's distance order, which changes when two
/// units cross; addons cache per-unit state on the plate.
#[test]
fn a_plate_belongs_to_its_unit_across_a_sort_order_swap() {
    let mut s = vm();
    drive(
        &mut s,
        &[plate("Wolf", 30.0, 40.0), plate("Bear", 10.0, 90.0)],
    );
    s.run(
        r#"
        WolfPlate = nil
        for _, p in ipairs({ WorldFrame:GetChildren() }) do
            local _, _, _, _, _, _, name = p:GetRegions()
            if name:GetText() == "Wolf" then WolfPlate = p end
        end
    "#,
    )
    .unwrap();
    assert!(s.eval::<bool>("return WolfPlate ~= nil").unwrap());

    // The units cross: the driver now sorts Bear first.
    drive(
        &mut s,
        &[plate("Bear", 10.0, 90.0), plate("Wolf", 30.0, 40.0)],
    );
    assert!(s
        .eval::<bool>(
            r#"
            local _, _, _, _, _, _, name = WolfPlate:GetRegions()
            return name:GetText() == "Wolf"
        "#
        )
        .unwrap());
}

/// The target's plate stays at alpha 1 (`0x98e9f0`), and addons find it by `GetAlpha() == 1`; with a
/// target up, every other plate is dimmed.
#[test]
fn the_target_plate_is_the_opaque_one() {
    let mut s = vm();
    let mut target = plate("Wolf", 30.0, 40.0);
    let mut other = plate("Bear", 10.0, 90.0);
    target.alpha = 1.0;
    other.alpha = 0.5;
    drive(&mut s, &[target, other]);
    assert!(s
        .eval::<bool>(
            "local a, b = WorldFrame:GetChildren() return a:GetAlpha() == 1 and b:GetAlpha() < 1"
        )
        .unwrap());
}

/// The health bar's parent is the plate frame (`0x98f790`), so its `OnValueChanged` reaches the plate via `self:GetParent()`; the reference sets
/// the bar from a GUID-watch callback that fires the handler, as the driver's write does here.
#[test]
fn an_engine_health_write_fires_onvaluechanged_with_the_plate_as_parent() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(
        r#"
        Fired = 0
        ParentIsPlate = false
        local plate = WorldFrame:GetChildren()
        local healthbar = plate:GetChildren()
        healthbar:SetScript("OnValueChanged", function()
            Fired = Fired + 1
            ParentIsPlate = (this:GetParent() == plate)
        end)
    "#,
    )
    .unwrap();
    drive(&mut s, &[plate("Wolf", 12.0, 40.0)]);
    assert_eq!(s.eval::<i64>("return Fired").unwrap(), 1);
    assert!(s.eval::<bool>("return ParentIsPlate").unwrap());
    // Unmoved health fires nothing: the driver writes only what changed.
    drive(&mut s, &[plate("Wolf", 12.0, 40.0)]);
    assert_eq!(s.eval::<i64>("return Fired").unwrap(), 1);
}

/// A sync and a retire run the plates' handlers inside the call, at each write, as the plate's
/// show and hide run their scripts in the call (`0x7256f9`, `0x725870`) and a bar's set value
/// fires its script as any other does.
#[test]
fn a_sync_runs_the_plates_handlers_inside_the_sync() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(
        r#"
        Seen = {}
        local plate = WorldFrame:GetChildren()
        local healthbar = plate:GetChildren()
        healthbar:SetScript("OnValueChanged", function(self, v) Seen[#Seen + 1] = "value " .. v end)
        plate:SetScript("OnHide", function() Seen[#Seen + 1] = "hide" end)
    "#,
    )
    .unwrap();
    let wolf = [plate("Wolf", 12.0, 40.0)];
    s.sync_nameplates(geometry(), &walk_of(&wolf), &wolf);
    assert_eq!(
        s.eval::<String>("return table.concat(Seen, ',')").unwrap(),
        "value 12",
        "the handler ran inside the sync"
    );
    s.retire_nameplates(&[refused(&wolf[0])]);
    assert_eq!(
        s.eval::<String>("return table.concat(Seen, ',')").unwrap(),
        "value 12,hide",
        "the handler ran inside the retire"
    );
    assert!(s.take_errors().is_empty());
}

/// Each plate's handlers run at its own step, before the next unit's plate is written, as the
/// world render's walk gates one unit at a time (`0x4f90af` -> `0x4f6a77` -> `0x72b350`): the
/// plate's show runs `OnShow` in the call (`0x7256f9`) and its hide `OnHide` (`0x725870`), so the
/// first plate's handler sees the second not yet written. A bind loads the bar ahead of the show
/// (`0x98f47f` -> `0x990280` inside `0x7256ee`, the value at `0x990300`), so the bar's handler
/// reads its plate still hidden, and a pooled plate's bar keeps its value across the release
/// (`0x725840` only hides), so a rebind at the held value fires nothing (`0x9618dd`-`0x9618ea`).
/// The units' order is the walk's, here the test's own: benilla's driver walks its query, not yet
/// the object list (#1769).
#[test]
fn a_plates_handlers_run_before_the_next_plate_is_written() {
    let mut s = vm();
    drive(
        &mut s,
        &[plate("Wolf", 30.0, 40.0), plate("Bear", 10.0, 90.0)],
    );
    s.run(
        r#"
        Seen = {}
        local plates = { WorldFrame:GetChildren() }
        local function shown()
            local n = 0
            for _, p in ipairs(plates) do if p:IsShown() then n = n + 1 end end
            return n
        end
        for i, p in ipairs(plates) do
            p:SetScript("OnHide", function() Seen[#Seen + 1] = "hide" .. i .. ":" .. shown() end)
            p:SetScript("OnShow", function() Seen[#Seen + 1] = "show" .. i .. ":" .. shown() end)
            local other = plates[3 - i]:GetChildren()
            p:GetChildren():SetScript("OnValueChanged", function(_, v)
                local at = p:IsShown() and "shown" or "hidden"
                Seen[#Seen + 1] = "value" .. i .. ":" .. v .. "/" .. other:GetValue() .. ":" .. at
            end)
        end
    "#,
    )
    .unwrap();
    let seen = |s: &UiScript| {
        s.eval::<String>("local t = table.concat(Seen, ',') Seen = {} return t")
            .unwrap()
    };
    let (wolf, bear) = (plate("Wolf", 20.0, 40.0), plate("Bear", 5.0, 90.0));
    drive(&mut s, &[wolf.clone(), bear.clone()]);
    assert_eq!(seen(&s), "value1:20/10:shown,value2:5/20:shown");
    // Both gates refuse: each plate hides in the walk's order, not the pool's.
    s.sync_nameplates(geometry(), &[refused(&bear), refused(&wolf)], &[]);
    assert_eq!(seen(&s), "hide2:1,hide1:0");
    // Wolf returns at the health its bar holds: no value event. Bear's moved: its bar's handler
    // runs while its plate is still hidden, ahead of the show.
    drive(&mut s, &[wolf, plate("Bear", 7.0, 90.0)]);
    assert_eq!(seen(&s), "show1:1,value2:7/20:hidden,show2:2");
    assert!(s.take_errors().is_empty());
}

/// The plate bar's load is the status bar's own two setters: the range set fires
/// `OnMinMaxChanged` when the pair moved and re-sets the held value (`0x9902e4` -> `0x961800`,
/// `0x961859`, `0x96187b`), and the value set fires `OnValueChanged` with the clamped value only
/// when the bar does not already hold it (`0x990300` -> `0x961890`, `0x9618dd`-`0x9618ea`,
/// `0x961910`).
#[test]
fn a_plate_bars_scripts_follow_its_held_range_and_value() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 20.0, 40.0)]);
    s.run(
        r#"
        Seen = {}
        local bar = WorldFrame:GetChildren():GetChildren()
        bar:SetScript("OnValueChanged", function(_, v) Seen[#Seen + 1] = "value " .. v end)
        bar:SetScript("OnMinMaxChanged", function(_, lo, hi)
            Seen[#Seen + 1] = "range " .. lo .. "-" .. hi .. " at " .. bar:GetValue()
        end)
    "#,
    )
    .unwrap();
    let seen = |s: &UiScript| {
        s.eval::<String>("local t = table.concat(Seen, ',') Seen = {} return t")
            .unwrap()
    };
    // A max-only change: the range's script, and the held value stands, silent.
    drive(&mut s, &[plate("Wolf", 20.0, 60.0)]);
    assert_eq!(seen(&s), "range 0-60 at 20");
    // The max falls under the held value: the range's re-set clamps it and says so; the value set
    // that follows finds the bar at the clamp and is silent.
    drive(&mut s, &[plate("Wolf", 20.0, 10.0)]);
    assert_eq!(seen(&s), "range 0-10 at 20,value 10");
    // A health over the max clamps to the value the bar holds: nothing.
    drive(&mut s, &[plate("Wolf", 15.0, 10.0)]);
    assert_eq!(seen(&s), "");
    drive(&mut s, &[plate("Wolf", 4.0, 10.0)]);
    assert_eq!(seen(&s), "value 4");
    assert!(s.take_errors().is_empty());
}

/// A bind loads the bar before it writes the new unit's look: the plate's initialise has stored
/// the guid (`0x98f3a2`, `0x98f3c4`) and whitened the name (`0x98f3ca`) when the bar's load runs
/// (`0x98f47f`), and the name's text (`0x98f746`), the level (`0x98f756`) and the raid mark
/// (`0x98f778`) follow it, ahead of the show (`0x7256f9`). So the bar's handlers at a rebind read
/// the pooled plate's previous unit under a white name, though it was released hovered and
/// yellow, and the `OnShow` the new one.
#[test]
fn a_rebinds_bar_scripts_read_the_plates_previous_look() {
    let mut s = vm();
    let mut wolf = plate("Wolf", 20.0, 40.0);
    wolf.raid_icon = Some(7);
    drive(&mut s, &[wolf]);
    pick(&mut s, ON_PLATE);
    let name_colour = s
        .lua()
        .create_function(|lua, ()| {
            let c = crate::script::nameplate::name_colour(lua, 0);
            Ok(if c == Some([1.0, 1.0, 1.0, 1.0]) {
                "white"
            } else {
                "tinted"
            })
        })
        .unwrap();
    s.lua().globals().set("NameColour", name_colour).unwrap();
    assert_eq!(s.eval::<String>("return NameColour()").unwrap(), "tinted");
    s.run(
        r#"
        Seen = {}
        local p = WorldFrame:GetChildren()
        local _, _, _, _, _, _, name, level, _, raid = p:GetRegions()
        local function look(what)
            Seen[#Seen + 1] = what .. " " .. name:GetText() .. "/" .. level:GetText() .. "/"
                .. (raid:IsShown() and "marked" or "plain") .. "/"
                .. (p:IsShown() and "shown" or "hidden") .. "/" .. NameColour()
        end
        local bar = p:GetChildren()
        bar:SetScript("OnMinMaxChanged", function() look("range") end)
        bar:SetScript("OnValueChanged", function() look("value") end)
        p:SetScript("OnShow", function() look("show") end)
    "#,
    )
    .unwrap();
    drive(&mut s, &[]);
    let mut bear = plate("Bear", 7.0, 90.0);
    bear.level = Some(30);
    drive(&mut s, &[bear]);
    assert_eq!(
        s.eval::<String>("return table.concat(Seen, ',')").unwrap(),
        "range Wolf/12/marked/hidden/white,value Wolf/12/marked/hidden/white,\
         show Bear/30/plain/shown/white"
    );
    assert!(s.take_errors().is_empty());
}

/// The cast bar's write goes through the bar's two setters and shows the bar after them
/// (`0x98f040`): the range's script only on a new pair (`0x98f071` -> `0x961800`), the value's
/// with the bar still hidden (`0x98f08b` -> `0x961890`), then the show (`0x98f305`), and the icon's
/// art only after it (`0x98f347`). A value past the max writes nothing (`0x98f057` -> `0x98f379`).
/// The stop is the same writer with zeros (`0x715b40`): both setters, then the hide (`0x98f361`),
/// whose `OnHide` runs ahead of the art's hides (`0x98e7f2`, then `0x98e804`, `0x98e816`,
/// `0x98e828`).
#[test]
fn a_cast_bars_scripts_follow_its_setters_then_its_show() {
    let mut s = vm();
    let mut wolf = targeted(&plate("Wolf", 20.0, 40.0), None);
    drive_at(&mut s, 2.0, std::slice::from_ref(&wolf));
    s.run(
        r#"
        Seen = {}
        local p = WorldFrame:GetChildren()
        local _, _, border, shield, icon = p:GetRegions()
        local _, bar = p:GetChildren()
        local function at() return bar:IsShown() and "shown" or "hidden" end
        bar:SetScript("OnMinMaxChanged", function(_, lo, hi)
            Seen[#Seen + 1] = "range " .. lo .. "-" .. hi .. " at " .. bar:GetValue() .. " " .. at()
        end)
        bar:SetScript("OnValueChanged", function(_, v) Seen[#Seen + 1] = "value " .. v .. " " .. at() end)
        bar:SetScript("OnShow", function()
            Seen[#Seen + 1] = "show " .. bar:GetValue() .. " " .. tostring(icon:GetTexture())
        end)
        bar:SetScript("OnHide", function()
            Seen[#Seen + 1] = "hide " .. tostring(border:IsShown()) .. tostring(shield:IsShown())
                .. tostring(icon:IsShown())
        end)
    "#,
    )
    .unwrap();
    let seen = |s: &UiScript| {
        s.eval::<String>("local t = table.concat(Seen, ',') Seen = {} return t")
            .unwrap()
    };
    // Every frame below is at the same clock: the step moves nothing.
    wolf.cast = Some(bolt(1_000.0, 3_500.0, false));
    drive_at(&mut s, 2.0, std::slice::from_ref(&wolf));
    assert_eq!(
        seen(&s),
        "range 0-2.5 at 0 hidden,value 1 hidden,show 1 nil"
    );
    // A push over the same range: only the value's script.
    wolf.cast = Some(bolt(500.0, 3_000.0, false));
    drive_at(&mut s, 2.0, std::slice::from_ref(&wolf));
    assert_eq!(seen(&s), "value 1.5 shown");
    // A push whose value is past the max: the writer returns ahead of both setters.
    wolf.cast = Some(bolt(0.0, 1_000.0, false));
    drive_at(&mut s, 2.0, std::slice::from_ref(&wolf));
    assert_eq!(seen(&s), "");
    assert_eq!(
        s.eval::<f32>(
            "local _, bar = WorldFrame:GetChildren():GetChildren() return bar:GetValue()"
        )
        .unwrap(),
        1.5
    );
    wolf.cast = None;
    drive_at(&mut s, 2.0, std::slice::from_ref(&wolf));
    assert_eq!(seen(&s), "range 0-0 at 1.5 shown,value 0 shown,hide 1nil1");
    let art: bool = s
        .eval(
            r#"local _, _, border, shield, icon = WorldFrame:GetChildren():GetRegions()
            return not (border:IsShown() or shield:IsShown() or icon:IsShown())"#,
        )
        .unwrap();
    assert!(art, "the art hides after the bar");
    // The stopped plate's next bind finds the cast bar at 0..0 and 0 already: no script.
    drive_at(&mut s, 2.0, &[]);
    drive_at(&mut s, 2.0, &[wolf]);
    assert_eq!(seen(&s), "");
    assert!(s.take_errors().is_empty());
}

/// The fade's end is the step's bare hide (`0x98ebd4` -> `0x98ee0c`): the bar keeps the range and
/// the value it held and only its `OnHide` runs. The hide does nothing at all on a bar whose own
/// shown flag is clear (`0x98e7e9`): a bar a script hid keeps its art through the stop.
#[test]
fn a_cast_bars_bare_hide_keeps_its_range_and_a_hidden_bars_art() {
    let mut s = vm();
    let mut wolf = targeted(&plate("Wolf", 20.0, 40.0), Some(bolt(0.0, 2_500.0, false)));
    drive_at(&mut s, 1.0, std::slice::from_ref(&wolf));
    s.run(
        r#"
        Seen = {}
        local _, bar = WorldFrame:GetChildren():GetChildren()
        bar:SetScript("OnMinMaxChanged", function() Seen[#Seen + 1] = "range" end)
        bar:SetScript("OnValueChanged", function() Seen[#Seen + 1] = "value" end)
        bar:SetScript("OnHide", function() Seen[#Seen + 1] = "hide" end)
    "#,
    )
    .unwrap();
    let read = |s: &UiScript| {
        s.eval::<String>(
            r#"local p = WorldFrame:GetChildren()
            local _, _, border, _, icon = p:GetRegions()
            local _, bar = p:GetChildren()
            local lo, hi = bar:GetMinMaxValues()
            local t = table.concat(Seen, ',') Seen = {}
            return t .. "|" .. lo .. "-" .. hi .. " " .. bar:GetValue() .. "|"
                .. tostring(border:IsShown()) .. tostring(icon:IsShown())"#,
        )
        .unwrap()
    };
    // The cast runs out: its value at the max, the fade started.
    drive_at(&mut s, 3.0, std::slice::from_ref(&wolf));
    assert_eq!(read(&s), "value|0-2.5 2.5|11");
    drive_at(&mut s, 4.0, std::slice::from_ref(&wolf));
    assert_eq!(read(&s), "hide|0-2.5 2.5|nilnil");
    // A script hides the shown bar itself: the stop's hide then leaves the art alone.
    wolf.cast = Some(bolt(3_500.0, 6_000.0, false));
    drive_at(&mut s, 4.0, std::slice::from_ref(&wolf));
    s.run("local _, bar = WorldFrame:GetChildren():GetChildren() bar:Hide() Seen = {}")
        .unwrap();
    wolf.cast = None;
    drive_at(&mut s, 4.0, &[wolf]);
    assert_eq!(read(&s), "range,value|0-0 0|11");
    assert!(s.take_errors().is_empty());
}

/// Only the writer shows the cast bar (`0x98f305`): the per-frame step sets the value alone
/// (`0x98edfe`) against the bar's own range (`0x98ed14`, `0x98ed88`), tints and fades, and hides
/// (`0x98ee0c`). So a bar a script hid mid-cast takes the step's values hidden, with no `OnShow`,
/// and comes back with the next push.
#[test]
fn a_cast_bar_a_script_hid_stays_hidden_until_the_next_push() {
    let mut s = vm();
    let mut wolf = targeted(&plate("Wolf", 20.0, 40.0), Some(bolt(0.0, 2_500.0, false)));
    drive_at(&mut s, 1.0, std::slice::from_ref(&wolf));
    s.run(
        r#"
        Seen = {}
        local p = WorldFrame:GetChildren()
        local _, _, border = p:GetRegions()
        local _, bar = p:GetChildren()
        bar:Hide()
        border:SetVertexColor(0.2, 0.4, 0.6)
        bar:SetMinMaxValues(0, 2)
        bar:SetScript("OnShow", function() Seen[#Seen + 1] = "show" end)
        bar:SetScript("OnMinMaxChanged", function(_, lo, hi) Seen[#Seen + 1] = "range " .. hi end)
        bar:SetScript("OnValueChanged", function(_, v) Seen[#Seen + 1] = "value " .. v end)
    "#,
    )
    .unwrap();
    let read = |s: &UiScript| {
        s.eval::<String>(
            r#"local p = WorldFrame:GetChildren()
            local _, _, border = p:GetRegions()
            local _, bar = p:GetChildren()
            local r, g, b, a = border:GetVertexColor()
            local t = table.concat(Seen, ',') Seen = {}
            return t .. "|" .. tostring(bar:IsShown()) .. "|"
                .. string.format("%.1f %.1f %.1f %.1f", r, g, b, a)"#,
        )
        .unwrap()
    };
    // The step moves the value: its script, the range a script set left alone, no show.
    drive_at(&mut s, 1.5, std::slice::from_ref(&wolf));
    assert_eq!(read(&s), "value 1.5|nil|0.2 0.4 0.6 1.0");
    // It runs out at the script's max, 2, not the pushed 2.5.
    drive_at(&mut s, 2.5, std::slice::from_ref(&wolf));
    assert_eq!(read(&s), "value 2|nil|0.2 0.4 0.6 1.0");
    // The fade scales the art's alpha (`0x98ec17`).
    drive_at(&mut s, 3.0, std::slice::from_ref(&wolf));
    assert_eq!(read(&s), "|nil|0.2 0.4 0.6 0.5");
    // The next push writes the range and shows the bar again.
    wolf.cast = Some(bolt(2_500.0, 5_000.0, false));
    drive_at(&mut s, 3.0, &[wolf]);
    assert_eq!(read(&s), "range 2.5,value 0.5,show|1|1.0 1.0 1.0 1.0");
    assert!(s.take_errors().is_empty());
}

/// Every shown push writes the bar's and the icon's points (`0x98f237` or `0x98f2be`, `0x98f2fa`),
/// whatever the plate held before: a pooled plate last seated for a shielded cast, bound again
/// with a push that hid the bar (a trade skill, `0x98f0cd`), seats the next plain cast at the
/// border's offsets.
#[test]
fn a_shown_push_seats_the_cast_bar_whatever_the_plate_last_held() {
    let mut s = vm();
    let wolf = targeted(&plate("Wolf", 20.0, 40.0), Some(bolt(0.0, 2_500.0, true)));
    drive_at(&mut s, 1.0, &[wolf]);
    drive_at(&mut s, 1.0, &[]);
    let trade = PlateCastSource {
        spell: None,
        ..bolt(0.0, 2_500.0, false)
    };
    let mut bear = targeted(&plate("Bear", 7.0, 40.0), Some(trade));
    drive_at(&mut s, 1.0, std::slice::from_ref(&bear));
    bear.cast = Some(bolt(500.0, 3_000.0, false));
    drive_at(&mut s, 1.0, &[bear]);
    let got: Vec<f32> = s
        .eval::<Vec<f32>>(
            r#"
            local p = WorldFrame:GetChildren()
            local _, _, border, shield, icon = p:GetRegions()
            local _, bar = p:GetChildren()
            local _, iy = icon:GetCenter()
            return { border:IsShown() or 0, shield:IsShown() or 0, bar:IsShown() or 0,
                     bar:GetBottom(), iy }
        "#,
        )
        .unwrap();
    let want = [1.0, 0.0, 1.0, 356.0, 361.1];
    assert!(
        got.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-3),
        "{got:?}"
    );
}

/// Every bind resets the cast bar inside the plate's initialise, the range to 0..0 (`0x98f648`)
/// and the value to 0 (`0x98f661`), between the health bar's load and the name's text: a pooled
/// plate that last held a cast fires the cast bar's scripts while it still reads the previous
/// unit's name, and its cast bar answers 0, 0 and 0.
#[test]
fn a_bind_resets_the_cast_bar_ahead_of_the_new_units_name() {
    let mut s = vm();
    let wolf = targeted(&plate("Wolf", 20.0, 40.0), Some(bolt(0.0, 2_500.0, false)));
    drive_at(&mut s, 1.0, &[wolf]);
    s.run(
        r#"
        Seen = {}
        local p = WorldFrame:GetChildren()
        local _, _, _, _, _, _, name = p:GetRegions()
        local health, bar = p:GetChildren()
        health:SetScript("OnValueChanged", function() Seen[#Seen + 1] = "health" end)
        bar:SetScript("OnMinMaxChanged", function(_, lo, hi)
            Seen[#Seen + 1] = "range " .. lo .. "-" .. hi .. " at " .. bar:GetValue() .. " " .. name:GetText()
        end)
        bar:SetScript("OnValueChanged", function(_, v) Seen[#Seen + 1] = "value " .. v .. " " .. name:GetText() end)
        p:SetScript("OnShow", function() Seen[#Seen + 1] = "show " .. name:GetText() end)
    "#,
    )
    .unwrap();
    drive_at(&mut s, 1.0, &[]);
    drive_at(&mut s, 1.0, &[plate("Bear", 7.0, 40.0)]);
    assert_eq!(
        s.eval::<String>("return table.concat(Seen, ',')").unwrap(),
        "health,range 0-0 at 1 Wolf,value 0 Wolf,show Bear"
    );
    let got: (f32, f32, f32) = s
        .eval(
            r#"local _, bar = WorldFrame:GetChildren():GetChildren()
            local lo, hi = bar:GetMinMaxValues()
            return lo, hi, bar:GetValue()"#,
        )
        .unwrap();
    assert_eq!(got, (0.0, 0.0, 0.0));
    assert!(s.take_errors().is_empty());
}

/// The cast run lives on the plate (`[plate+0x2f4]`, `+0x2fc`): the release only hides the plate
/// (`0x725870`), the initialise resets range, value and colour alone (`0x98f648`-`0x98f69c`) and
/// the bind's feed writes no plate but the target's (`0x725755` -> `0x720e6d`). So a plate released
/// mid-cast and bound to a unit that is not the target keeps its bar shown, steps it past the
/// reset's 0..0 into the green fade (`0x98ed88`-`0x98ede1`) and runs its own `OnHide` only when
/// that fade ends (`0x98ebd4` -> `0x98ee0c`).
#[test]
fn a_released_plate_runs_its_cast_on_under_a_non_target() {
    let mut s = vm();
    let wolf = targeted(&plate("Wolf", 20.0, 40.0), Some(bolt(0.0, 2_500.0, false)));
    drive_at(&mut s, 1.0, &[wolf]);
    s.run(
        r#"
        Seen = {}
        local _, bar = WorldFrame:GetChildren():GetChildren()
        bar:SetScript("OnHide", function() Seen[#Seen + 1] = "hide" end)
    "#,
    )
    .unwrap();
    let read = |s: &UiScript| {
        s.eval::<String>(
            r#"local _, bar = WorldFrame:GetChildren():GetChildren()
            local r, g, b = bar:GetStatusBarColor()
            local t = table.concat(Seen, ',') Seen = {}
            return t .. "|" .. tostring(bar:IsShown()) .. "|"
                .. string.format("%.1f %.1f %.1f", r, g, b)"#,
        )
        .unwrap()
    };
    // The release hides the plate and so the bar under it; the bar's own shown flag stands.
    drive_at(&mut s, 1.2, &[]);
    assert_eq!(read(&s), "hide|1|1.0 0.7 0.0");
    let bear = plate("Bear", 7.0, 40.0);
    drive_at(&mut s, 1.5, std::slice::from_ref(&bear));
    assert_eq!(
        read(&s),
        "|1|0.0 1.0 0.0",
        "shown, run out over 0..0: green"
    );
    drive_at(&mut s, 2.0, std::slice::from_ref(&bear));
    assert_eq!(read(&s), "|1|0.0 1.0 0.0", "half way through the fade");
    drive_at(&mut s, 2.5, std::slice::from_ref(&bear));
    assert_eq!(read(&s), "hide|nil|0.0 1.0 0.0", "the fade ran out");
    assert!(s.take_errors().is_empty());
}

/// The feed writes the target's plate alone (`0x720e6d`-`0x720e82`): a plate whose unit is not the
/// target runs no cast-bar script whatever its unit or the target casts, and its bar steps on as
/// it stood.
#[test]
fn a_non_target_plate_runs_no_cast_bar_script_on_the_targets_cast_changes() {
    let mut s = vm();
    let mut wolf = targeted(&plate("Wolf", 20.0, 40.0), None);
    let mut bear = plate("Bear", 7.0, 40.0);
    drive_at(&mut s, 1.0, &[wolf.clone(), bear.clone()]);
    s.run(
        r#"
        Seen = {}
        local _, p = WorldFrame:GetChildren()
        local _, bar = p:GetChildren()
        for _, script in ipairs({ "OnMinMaxChanged", "OnValueChanged", "OnShow", "OnHide" }) do
            bar:SetScript(script, function() Seen[#Seen + 1] = script end)
        end
    "#,
    )
    .unwrap();
    // The bear's own cast in its state is not read: it is not the target.
    bear.cast = Some(bolt(0.0, 2_500.0, false));
    for (t, cast) in [
        (1.0, Some(bolt(0.0, 2_500.0, false))),
        (1.5, Some(bolt(1_000.0, 4_000.0, true))),
        (2.0, None),
    ] {
        wolf.cast = cast;
        drive_at(&mut s, t, &[wolf.clone(), bear.clone()]);
    }
    s.feed_nameplate_cast(wolf.key, Some(&bolt(1_500.0, 3_000.0, false)));
    assert_eq!(
        s.eval::<String>("return table.concat(Seen, ',')").unwrap(),
        ""
    );
    assert!(s.take_errors().is_empty());
}

/// The stop (`0x715b20` -> `0x715b40`), as the target change runs it on the old target's plate
/// (`0x524278`): the range and the value to 0 and the bar hidden at once, its `OnHide` in the call;
/// a unit holding no plate writes nothing (`0x715b26`).
#[test]
fn the_stop_zeroes_and_hides_the_plates_bar() {
    let mut s = vm();
    let wolf = targeted(&plate("Wolf", 20.0, 40.0), Some(bolt(0.0, 2_500.0, false)));
    drive_at(&mut s, 1.0, std::slice::from_ref(&wolf));
    s.run(
        r#"
        Seen = {}
        local _, bar = WorldFrame:GetChildren():GetChildren()
        bar:SetScript("OnHide", function()
            local lo, hi = bar:GetMinMaxValues()
            Seen[#Seen + 1] = "hide " .. lo .. "-" .. hi .. " " .. bar:GetValue()
        end)
    "#,
    )
    .unwrap();
    s.feed_nameplate_cast(plate("Bear", 1.0, 1.0).key, None);
    s.feed_nameplate_cast(wolf.key, None);
    assert_eq!(
        s.eval::<String>("return table.concat(Seen, ',')").unwrap(),
        "hide 0-0 0"
    );
}

/// The feed's values are unsigned ms differences (`0x720eb2`-`0x720eb4`, `0x720f23`-`0x720f25`): a
/// cast pushed ahead of its start or a channel past its end is a value past the max, which the
/// setter refuses (`0x98f057`); a channel drains from its time left and a cast pushed at its very
/// end starts the fade in red (`0x98f1c9`).
#[test]
fn the_feed_values_a_cast_and_a_channel_by_the_clock() {
    let mut s = vm();
    let read = |s: &UiScript| {
        s.eval::<String>(
            r#"local _, bar = WorldFrame:GetChildren():GetChildren()
            local lo, hi = bar:GetMinMaxValues()
            local r, g, b = bar:GetStatusBarColor()
            return lo .. "-" .. hi .. " " .. bar:GetValue() .. " " .. tostring(bar:IsShown())
                .. string.format(" %.1f %.1f %.1f", r, g, b)"#,
        )
        .unwrap()
    };
    let early = targeted(
        &plate("Wolf", 20.0, 40.0),
        Some(bolt(2_000.0, 4_000.0, false)),
    );
    drive_at(&mut s, 1.0, &[early]);
    assert_eq!(
        read(&s),
        "0-0 0 nil 0.7 0.0 1.0",
        "ahead of its start: the reset stands"
    );
    let drain = PlateCastSource {
        channel: true,
        ..bolt(0.0, 5_000.0, false)
    };
    let mut wolf = targeted(&plate("Wolf", 20.0, 40.0), Some(drain.clone()));
    drive_at(&mut s, 1.0, std::slice::from_ref(&wolf));
    assert_eq!(read(&s), "0-5 4 1 1.0 0.7 0.0");
    drive_at(&mut s, 2.0, std::slice::from_ref(&wolf));
    assert_eq!(read(&s), "0-5 3 1 1.0 0.7 0.0", "drains");
    wolf.cast = Some(PlateCastSource {
        end_ms: 1_000.0,
        ..drain
    });
    drive_at(&mut s, 2.0, std::slice::from_ref(&wolf));
    assert_eq!(read(&s), "0-5 3 1 1.0 0.7 0.0", "past its end: no write");
    wolf.cast = Some(bolt(0.0, 2_000.0, false));
    drive_at(&mut s, 2.0, &[wolf]);
    assert_eq!(read(&s), "0-2 2 1 1.0 0.0 0.0", "at its end: red");
}

/// `showVKeyCastbar` "0" hides every plate's bar at the step and drops the run (`0x98eb5d`-
/// `0x98eb67` -> `0x98e7e0`), so turning it back on mid-cast shows nothing until the next push.
#[test]
fn the_cast_bar_cvar_hides_the_bar_and_drops_the_run() {
    let mut s = vm();
    s.register_cvars([("showVKeyCastbar", "1")]);
    let shown = |s: &UiScript| {
        s.eval::<bool>(
            "local _, bar = WorldFrame:GetChildren():GetChildren() return bar:IsShown() == 1",
        )
        .unwrap()
    };
    let mut wolf = targeted(&plate("Wolf", 20.0, 40.0), Some(bolt(0.0, 2_000.0, false)));
    drive_at(&mut s, 0.5, std::slice::from_ref(&wolf));
    assert!(shown(&s));
    s.set_cvar_host("showVKeyCastbar", "0");
    drive_at(&mut s, 0.6, std::slice::from_ref(&wolf));
    assert!(!shown(&s));
    s.set_cvar_host("showVKeyCastbar", "1");
    drive_at(&mut s, 0.7, std::slice::from_ref(&wolf));
    assert!(!shown(&s), "no push since, nothing to show");
    wolf.cast = Some(bolt(0.0, 3_000.0, false));
    drive_at(&mut s, 0.8, &[wolf]);
    assert!(shown(&s), "a pushback re-pushes");
}

/// One walk binds and releases (`0x4d4b64`-`0x4d4b92`): a unit ahead in it shows its plate before a
/// later unit's is released (`0x72b37d`, `0x72b38c`), so the arriving unit takes a new plate while
/// the departing one still holds its own, and the `OnHide` sees both others shown. There is no
/// release pass ahead of the binds.
#[test]
fn a_walk_binds_and_releases_in_its_own_order() {
    let mut s = vm();
    let (wolf, bear, cat) = (
        plate("Wolf", 30.0, 40.0),
        plate("Bear", 10.0, 90.0),
        plate("Cat", 7.0, 9.0),
    );
    drive(&mut s, &[wolf.clone(), bear.clone()]);
    s.run(
        r#"
        Seen = {}
        local function shown()
            local n = 0
            for _, p in ipairs({ WorldFrame:GetChildren() }) do if p:IsShown() then n = n + 1 end end
            return n
        end
        for i, p in ipairs({ WorldFrame:GetChildren() }) do
            p:SetScript("OnHide", function() Seen[#Seen + 1] = "hide" .. i .. ":" .. shown() end)
        end
    "#,
    )
    .unwrap();
    // Cat arrives ahead of Wolf in the walk, Wolf's gate refuses, Bear stays.
    let states = [cat.clone(), bear.clone()];
    s.sync_nameplates(
        geometry(),
        &[passed(&cat, 0), refused(&wolf), passed(&bear, 1)],
        &states,
    );
    assert_eq!(
        s.eval::<String>("return table.concat(Seen, ',')").unwrap(),
        "hide1:2"
    );
    assert_eq!(s.nameplate_pool_len(), 3, "Cat took a new plate");
    // A unit the walk no longer names left the world: its plate is released ahead of the walk
    // (`0x734bd0`), so the next arrival finds a plate free.
    s.run("Seen = {}").unwrap();
    let states = [wolf.clone(), cat.clone()];
    s.sync_nameplates(geometry(), &[passed(&wolf, 0), passed(&cat, 1)], &states);
    assert_eq!(
        s.eval::<String>("return table.concat(Seen, ',')").unwrap(),
        "hide2:1"
    );
    assert_eq!(s.nameplate_pool_len(), 3);
    assert!(s.take_errors().is_empty());
}

/// The seats follow the whole walk (`0x4f90dd` -> `0x725890`, the point at `0x725916`): the bind
/// stores only the unit's position (`0x7256fe`-`0x725719`), so a plate's `OnShow` reads the point
/// its last life left and the new one stands once the sync returns.
#[test]
fn a_plates_onshow_runs_ahead_of_the_frames_seat() {
    let mut s = vm();
    let mut wolf = plate("Wolf", 30.0, 40.0);
    drive(&mut s, &[wolf.clone()]);
    s.run(
        r#"
        Plate = WorldFrame:GetChildren()
        Plate:SetScript("OnShow", function(self) AtShow = select(4, self:GetPoint()) end)
    "#,
    )
    .unwrap();
    drive(&mut s, &[]);
    wolf.top_centre = (100.0, 200.0);
    drive(&mut s, &[wolf]);
    assert_eq!(s.eval::<f64>("return AtShow").unwrap(), 500.0);
    assert_eq!(
        s.eval::<f64>("return (select(4, Plate:GetPoint()))")
            .unwrap(),
        100.0
    );
}

/// The driver writes a plate's static properties once, at creation (`0x98f790`), so an addon's
/// takeover (blanking regions or reparenting the raid icon) survives.
#[test]
fn the_driver_does_not_overwrite_an_addons_takeover() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(
        r#"
        local plate = WorldFrame:GetChildren()
        for _, region in ipairs({ plate:GetRegions() }) do
            if region.SetTexture then region:SetTexture("") end
        end
    "#,
    )
    .unwrap();
    // Several frames of driving: health moves and the plate re-seats.
    for hp in [29.0, 28.0, 27.0] {
        let mut state = plate("Wolf", hp, 40.0);
        state.top_centre = (500.0 + hp, 400.0);
        drive(&mut s, &[state]);
    }
    assert!(s
        .eval::<bool>(
            r#"
            local _, border = WorldFrame:GetChildren():GetRegions()
            return border:GetTexture() == "" or border:GetTexture() == nil
        "#
        )
        .unwrap());
}

/// The glow art has no alpha and is mostly black, so the reference blends it ADD; as BLEND it is an
/// opaque box. Deviation: we paint no rim, which reads as hard edges in our pipeline, but the
/// region stays shown, ADD and textured. The border check fails an empty extract.
#[test]
fn a_hovered_plate_emits_no_glow_quad() {
    use crate::script::QuadContent;
    let mut s = vm();
    let mut p = plate("Wolf", 30.0, 40.0);
    p.lit = true;
    drive(&mut s, &[p]);
    pick(&mut s, ON_PLATE);

    assert!(s
        .eval::<bool>(
            r#"local _, _, _, _, _, glow = WorldFrame:GetChildren():GetRegions()
               return glow:IsShown() == 1
                  and glow:GetTexture() == "Interface\\Tooltips\\Nameplate-Glow"
                  and glow:GetBlendMode() == "ADD""#
        )
        .unwrap());

    let paths: Vec<String> = s
        .extract()
        .iter()
        .filter_map(|q| match &q.content {
            QuadContent::Texture { path, .. } => path.clone(),
            _ => None,
        })
        .collect();
    assert!(
        !paths.iter().any(|p| p.contains("Nameplate-Glow")),
        "the hovered plate's glow must not be painted; quads were {paths:?}"
    );
    assert!(
        paths.iter().any(|p| p.contains("Nameplate-Border")),
        "the plate's border must still paint; quads were {paths:?}"
    );
}

/// Text on a plate skips the UI grid snap: the plate's rect snaps to the finer device grid as it
/// slides, and a text top snapped to the logical grid would jump a pixel against it. The flag is
/// the owning frame's, so an addon's own string on the plate gets it too.
#[test]
fn the_plates_texts_carry_the_world_seat_and_its_textures_do_not() {
    use crate::script::QuadContent;
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);

    let seats: Vec<(String, bool)> = s
        .extract()
        .iter()
        .filter_map(|q| match &q.content {
            QuadContent::Text {
                text: Some(t),
                world_seat,
                ..
            } => Some((t.clone(), *world_seat)),
            _ => None,
        })
        .collect();
    assert_eq!(
        seats,
        vec![("Wolf".to_string(), true), ("12".to_string(), true)],
        "the plate draws exactly its name and level, both seated off the UI grid"
    );

    // A FontString on an ordinary frame stays on the grid.
    s.run(
        r#"local f = CreateFrame("Frame", "Chrome", UIParent) f:SetAllPoints()
           local t = f:CreateFontString("ChromeText") t:SetFont('Fonts/FRIZQT__.TTF', 12) t:SetAllPoints() t:SetText("Chrome")"#,
    )
    .unwrap();
    s.resolve();
    assert!(s.extract().iter().any(|q| matches!(
        &q.content,
        QuadContent::Text { text: Some(t), world_seat: false, .. } if t == "Chrome"
    )));

    // An addon's own string on the plate, as pfUI draws its text, gets the same seat.
    s.run(
        r#"local plate = WorldFrame:GetChildren()
           local t = plate:CreateFontString() t:SetFont('Fonts/FRIZQT__.TTF', 12) t:SetAllPoints() t:SetText("pfName")"#,
    )
    .unwrap();
    s.resolve();
    assert!(
        s.extract().iter().any(|q| matches!(
            &q.content,
            QuadContent::Text { text: Some(t), world_seat: true, .. } if t == "pfName"
        )),
        "an addon's FontString on the plate seats off the UI grid too"
    );
}

/// Only the stock glow art on an ADD region goes unpainted; an addon's own glow texture paints.
#[test]
fn an_addon_that_retextures_the_glow_gets_its_art_painted() {
    use crate::script::QuadContent;
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    pick(&mut s, ON_PLATE);
    s.run(
        r#"local _, _, _, _, _, glow = WorldFrame:GetChildren():GetRegions()
           glow:SetTexture("Interface\\AddOns\\pfUI\\img\\glow")"#,
    )
    .unwrap();
    s.resolve();

    assert!(s
        .extract()
        .iter()
        .filter_map(|q| match &q.content {
            QuadContent::Texture { path, .. } => path.clone(),
            _ => None,
        })
        .any(|p| p.contains("pfUI")));
}

/// The focus gain (`0x98e910`) shows the glow and the lose (`0x98e980`) hides it, so `glow:IsShown()` tracks mouseover
/// though it paints nothing.
#[test]
fn the_glow_region_is_the_mouseover_signal() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert!(s
        .eval::<bool>(
            "local _, _, _, _, _, glow = WorldFrame:GetChildren():GetRegions() return glow:IsShown() == nil"
        )
        .unwrap());
    pick(&mut s, ON_PLATE);
    assert!(s
        .eval::<bool>(
            "local _, _, _, _, _, glow = WorldFrame:GetChildren():GetRegions() return glow:IsShown() == 1"
        )
        .unwrap());
}

/// The level and the skull (the boss type flag `0x715d70`, or ten levels up `0x98efa7`) share one
/// seat (`0x98ef10`), toggling the level text and skull region mutually exclusively.
#[test]
fn the_skull_replaces_the_level_number() {
    let mut s = vm();
    let mut skulled = plate("Wolf", 30.0, 40.0);
    skulled.skull = true;
    drive(&mut s, &[skulled]);
    assert!(s
        .eval::<bool>(
            r#"
            local _, _, _, _, _, _, _, level, levelicon = WorldFrame:GetChildren():GetRegions()
            return level:IsShown() == nil and levelicon:IsShown() == 1
                   and levelicon:IsVisible() == 1
        "#
        )
        .unwrap());
}

/// A level not yet known, with no skull, leaves the seat empty.
#[test]
fn a_unit_with_no_level_yet_wears_no_skull() {
    let mut s = vm();
    let mut unknown = plate("Wolf", 30.0, 40.0);
    unknown.level = None;
    drive(&mut s, &[unknown]);
    assert!(s
        .eval::<bool>(
            r#"
            local _, _, _, _, _, _, _, level, levelicon = WorldFrame:GetChildren():GetRegions()
            return level:IsShown() == nil and levelicon:IsShown() == nil
        "#
        )
        .unwrap());
}

/// Each plate's level seat in child order: the level's text, then `level` or `skull` for the
/// region shown.
fn seats(s: &mut UiScript) -> String {
    s.eval::<String>(
        r#"
        local out = {}
        for _, p in ipairs({ WorldFrame:GetChildren() }) do
            local _, _, _, _, _, _, _, level, skull = p:GetRegions()
            out[#out + 1] = (level:GetText() or "") .. "/"
                .. (level:IsShown() and "level" or skull:IsShown() and "skull" or "empty")
        end
        return table.concat(out, ",")
    "#,
    )
    .unwrap()
}

/// A held plate's level seat is written at the bind alone: a level, colour or skull moving in the
/// walk's state leaves it as written (`0x72576e` writes it only under the levels flag), so a
/// reaction flip alone neither shows nor hides the skull.
#[test]
fn a_held_plates_level_seat_holds_between_writes() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    let mut moved = plate("Wolf", 30.0, 40.0);
    moved.level = Some(13);
    moved.level_colour = [1.0, 0.0, 0.0];
    drive(&mut s, &[moved.clone()]);
    assert_eq!(seats(&mut s), "12/level");
    moved.skull = true;
    drive(&mut s, &[moved]);
    assert_eq!(seats(&mut s), "12/level");
}

/// A unit's level handler (`0x72e3a0`) rewrites its held plate's seat in the call
/// (`0x72e425` -> `0x98ef10`); a unit with no plate writes nothing.
#[test]
fn a_units_level_move_rewrites_its_plates_level() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive(&mut s, std::slice::from_ref(&wolf));
    let view = crate::script::PlateLevel {
        level: Some(14),
        skull: false,
        colour: [1.0, 0.0, 0.0],
    };
    s.update_nameplate_level(wolf.key, view);
    s.update_nameplate_level(wolf.key + 1, view);
    s.resolve();
    assert_eq!(seats(&mut s), "14/level");
    // The walk after it keeps the written seat, though its state still says 12.
    drive(&mut s, &[wolf]);
    assert_eq!(seats(&mut s), "14/level");
}

/// The skull hides the level and leaves its text as it stood (`0x98ef5a`-`0x98ef79` skip the
/// text's write at `0x98f032`).
#[test]
fn a_skulled_plate_keeps_its_old_level_text() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive(&mut s, std::slice::from_ref(&wolf));
    s.update_nameplate_level(
        wolf.key,
        crate::script::PlateLevel {
            level: Some(70),
            skull: true,
            colour: [1.0, 0.1, 0.1],
        },
    );
    s.resolve();
    assert_eq!(seats(&mut s), "12/skull");
}

/// Our level's handler sets the levels flag (`0x6d6709` -> `0x7153a0`): the next walk rewrites every
/// held plate's seat from its state (`0x72576e` -> `0x725778`), an addon's text with it, and with
/// the flag cleared after the walk (`0x4f90bd`) the walk after that writes none.
#[test]
fn the_levels_flag_rewrites_every_held_plate_at_the_next_walk() {
    let mut s = vm();
    let (mut wolf, mut bear) = (plate("Wolf", 30.0, 40.0), plate("Bear", 7.0, 90.0));
    drive(&mut s, &[wolf.clone(), bear.clone()]);
    s.run("select(8, (WorldFrame:GetChildren()):GetRegions()):SetText('addon')")
        .unwrap();
    wolf.level = Some(20);
    bear.skull = true;
    s.set_nameplate_levels(true);
    drive(&mut s, &[wolf.clone(), bear.clone()]);
    s.set_nameplate_levels(false);
    assert_eq!(seats(&mut s), "20/level,12/skull");
    wolf.level = Some(21);
    bear.skull = false;
    drive(&mut s, &[wolf, bear]);
    assert_eq!(seats(&mut s), "20/level,12/skull");
}

#[test]
fn a_plate_created_after_the_first_frame_is_laid_out() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    // A second unit on a later frame, with no free slot and no geometry change.
    drive(
        &mut s,
        &[plate("Wolf", 30.0, 40.0), plate("Bear", 10.0, 90.0)],
    );
    let (w, h): (f32, f32) = s
        .eval("local _, b = WorldFrame:GetChildren() return b:GetWidth(), b:GetHeight()")
        .unwrap();
    assert_eq!((w, h), (128.0, 32.0), "the second plate has the plate size");
    // Its regions are anchored to it, or `GetLeft` would not answer.
    assert!(s
        .eval::<bool>(
            r#"local _, b = WorldFrame:GetChildren()
               local _, border = b:GetRegions()
               return border:GetLeft() == b:GetLeft() and border:GetRight() == b:GetRight()"#
        )
        .unwrap());
}

/// An addon's own frame parented to `WorldFrame` shares the child list
/// with the plates, whose `GetName` is always nil.
#[test]
fn an_addon_frame_under_the_worldframe_is_not_a_plate() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(r#"CreateFrame("Frame", "pfUICombatScreen", WorldFrame)"#)
        .unwrap();
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetNumChildren()").unwrap(),
        2
    );
    assert_eq!(
        s.eval::<i64>(
            r#"
            local found = 0
            for _, frame in ipairs({ WorldFrame:GetChildren() }) do
                local _, region = frame:GetRegions()
                if not frame:GetName() and region and region.GetTexture
                   and region:GetTexture() == "Interface\\Tooltips\\Nameplate-Border" then
                    found = found + 1
                end
            end
            return found
        "#
        )
        .unwrap(),
        1
    );
}

/// 12340's plate is a plain frame (`0x98f7ad`) with its mouse event disabled (`0x98ffb5`,
/// `0x98ffb9`): no Button methods, no click, no mouse.
#[test]
fn a_plate_is_a_plain_frame_with_its_mouse_off() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    assert!(s
        .eval::<bool>(
            r#"local p = WorldFrame:GetChildren()
               return p:GetObjectType() == "Frame" and not p:IsObjectType("Button")
                  and p.Click == nil and not p:IsMouseEnabled()"#
        )
        .unwrap());
    assert!(s
        .eval::<bool>(
            r#"local p = WorldFrame:GetChildren()
               return not pcall(p.SetScript, p, "OnClick", function() end)"#
        )
        .unwrap());
}

/// The pointer passes through a plate to the world frame (`0x98ffb9`): crossing onto and off one
/// runs no `OnEnter` or `OnLeave` and the focus stays the world frame; a pointer click over it is
/// no plate click. Leaving it for another frame is the world frame's `OnLeave`.
#[test]
fn the_pointer_passes_through_a_plate_to_the_world_frame() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    s.run(
        r#"Seen = {}
           WorldFrame:SetScript("OnEnter", function() Seen[#Seen + 1] = "enter" end)
           WorldFrame:SetScript("OnLeave", function() Seen[#Seen + 1] = "leave" end)
           local p = WorldFrame:GetChildren()
           p:SetScript("OnEnter", function() Seen[#Seen + 1] = "plate enter" end)
           p:SetScript("OnLeave", function() Seen[#Seen + 1] = "plate leave" end)
           local f = CreateFrame("Button", "Chrome", UIParent)
           f:SetWidth(20) f:SetHeight(20) f:SetPoint("BOTTOMLEFT", 0, 0)"#,
    )
    .unwrap();
    s.resolve();
    s.mouse_move(800.0, 600.0);
    s.run("Seen = {}").unwrap();
    s.mouse_move(ON_PLATE.0, ON_PLATE.1);
    s.mouse_move(800.0, 600.0);
    s.mouse_move(ON_PLATE.0, ON_PLATE.1);
    assert_eq!(
        s.eval::<String>("return table.concat(Seen, ',')").unwrap(),
        ""
    );
    assert!(s
        .eval::<bool>("return GetMouseFocus() == WorldFrame")
        .unwrap());
    s.mouse_button(ON_PLATE.0, ON_PLATE.1, "LeftButton", true);
    s.mouse_button(ON_PLATE.0, ON_PLATE.1, "LeftButton", false);
    assert!(s.take_script_calls().is_empty(), "no plate click");
    s.mouse_move(10.0, 10.0);
    assert_eq!(
        s.eval::<String>("return table.concat(Seen, ',')").unwrap(),
        "leave"
    );
}

/// The pick (`0x7271d0`) focuses the plate under the point and answers its unit; off every plate
/// the focus clears. The gain (`0x98e910`) shows the glow, turns the name yellow and enables the
/// HIGHLIGHT layer; the lose (`0x98e980`) undoes all three.
#[test]
fn the_pick_focuses_the_plate_under_the_point() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    let key = wolf.key;
    drive(&mut s, &[wolf]);
    assert_eq!(s.nameplate_focus(), None);
    assert_eq!(pick(&mut s, ON_PLATE), Some(key));
    assert_eq!(s.nameplate_focus(), Some(key));
    assert_eq!(focus_look(&s, 0), (true, true, true));
    assert_eq!(pick(&mut s, (50.0, 50.0)), None);
    assert_eq!(s.nameplate_focus(), None);
    assert_eq!(focus_look(&s, 0), (false, false, false));
}

/// Any of `[input+4] & 0x6000003` returns at once (`0x7271db`): the old focus stands, on or off a
/// plate.
#[test]
fn held_input_keeps_the_old_focus() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    let key = wolf.key;
    drive(&mut s, &[wolf]);
    assert_eq!(s.pick_nameplate_focus(ON_PLATE, None, true), None);
    pick(&mut s, ON_PLATE);
    assert_eq!(s.pick_nameplate_focus((50.0, 50.0), None, true), Some(key));
    assert_eq!(focus_look(&s, 0), (true, true, true));
}

/// The pick passes over the target's plate (`0x72720e`-`0x727227`).
#[test]
fn the_targets_plate_is_never_picked() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    let key = wolf.key;
    drive(&mut s, &[wolf]);
    // A fresh plate's HIGHLIGHT layer is off, as the frame constructor leaves it (`0x49263e`).
    assert_eq!(focus_look(&s, 0), (false, false, false));
    assert_eq!(s.pick_nameplate_focus(ON_PLATE, Some(key), false), None);
    // Never gained: the constructor's hidden glow, the bind's white name, the layer still off.
    assert_eq!(focus_look(&s, 0), (false, false, false));
}

/// Among overlapping plates the smaller depth wins, whatever the seat order: a candidate replaces
/// the best only when the best's key is strictly greater (`0x727258`-`0x72727b`).
#[test]
fn the_nearer_of_overlapping_plates_wins() {
    let mut s = vm();
    let mut wolf = plate("Wolf", 30.0, 40.0);
    let mut bear = plate("Bear", 30.0, 40.0);
    wolf.depth = 12.0;
    bear.depth = 5.0;
    drive(&mut s, &[wolf.clone(), bear.clone()]);
    assert_eq!(pick(&mut s, ON_PLATE), Some(bear.key));
    (wolf.depth, bear.depth) = (5.0, 12.0);
    drive(&mut s, &[bear.clone(), wolf.clone()]);
    assert_eq!(pick(&mut s, ON_PLATE), Some(wolf.key));
    // The change ran the lose on the old plate and the gain on the new.
    assert_eq!(focus_look(&s, 1), (false, false, false));
    assert_eq!(focus_look(&s, 0), (true, true, true));
}

/// An equal depth keeps the plate earlier in seat order (`test ah,0x41` at `0x727278`).
#[test]
fn an_equal_depth_keeps_the_earlier_plate() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    let bear = plate("Bear", 30.0, 40.0);
    drive(&mut s, &[wolf.clone(), bear.clone()]);
    assert_eq!(pick(&mut s, ON_PLATE), Some(wolf.key));
    drive(&mut s, &[bear.clone(), wolf.clone()]);
    pick(&mut s, (50.0, 50.0));
    assert_eq!(pick(&mut s, ON_PLATE), Some(bear.key));
}

/// The terrain-only spell's clear (`0x715c40`) runs the focused plate's lose step.
#[test]
fn the_terrain_spell_clear_runs_the_lose_step() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    pick(&mut s, ON_PLATE);
    s.clear_nameplate_focus();
    assert_eq!(s.nameplate_focus(), None);
    assert_eq!(focus_look(&s, 0), (false, false, false));
}

/// A release zeroes the focus with no lose step (`0x72584d`-`0x725855`): the pooled plate keeps its
/// glow, its HIGHLIGHT layer and its yellow name. The bind whitens the name (`0x98f3ca`) and zeroes
/// the damage timer (`0x98f730`), so the first step writes it back yellow for the still-drawn glow
/// (`0x98ea5e`).
#[test]
fn a_release_drops_the_focus_with_no_lose_step() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive(&mut s, std::slice::from_ref(&wolf));
    pick(&mut s, ON_PLATE);
    s.release_nameplate(wolf.key);
    assert_eq!(s.nameplate_focus(), None);
    assert_eq!(focus_look(&s, 0), (true, true, true));
    drive(&mut s, &[plate("Bear", 30.0, 40.0)]);
    assert_eq!(focus_look(&s, 0), (true, true, true));
}

/// The plate's init sets the cast bar's range and then its value 0 (`0x98f648`, `0x98f661`): a
/// later `SetValue(0)` is the held value and fires no `OnValueChanged` (`0x9618d8`).
#[test]
fn an_idle_cast_bars_first_set_value_of_zero_fires_nothing() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    let fired = s
        .eval::<i64>(
            r#"local _, bar = WorldFrame:GetChildren():GetChildren()
            local n = 0
            bar:SetScript("OnValueChanged", function() n = n + 1 end)
            bar:SetValue(0)
            return n"#,
        )
        .unwrap();
    assert_eq!(fired, 0);
}

/// The init resets the cast bar to 0..0 and 0, then its colour to (0.7, 0, 1, 1) (`0x98f648`, `0x98f661`, `0x98f689`).
#[test]
fn an_idle_bound_plates_cast_bar_holds_the_resets_range_value_and_colour() {
    let mut s = vm();
    drive(&mut s, &[plate("Wolf", 30.0, 40.0)]);
    let got = s
        .eval::<Vec<f32>>(
            r#"local _, bar = WorldFrame:GetChildren():GetChildren()
            local lo, hi = bar:GetMinMaxValues()
            local r, g, b, a = bar:GetStatusBarColor()
            return { lo, hi, bar:GetValue(), r, g, b, a }"#,
        )
        .unwrap();
    assert_eq!(got, vec![0.0, 0.0, 0.0, 0.7, 0.0, 1.0, 1.0]);
}

const RED: Option<[f32; 4]> = Some([1.0, 0.0, 0.0, 1.0]);
const WHITE: Option<[f32; 4]> = Some([1.0, 1.0, 1.0, 1.0]);
const YELLOW: Option<[f32; 4]> = Some([1.0, 1.0, 0.0, 1.0]);

/// One frame `secs` after the clock's start: the UI clock set, then the plate walk.
fn drive_at(s: &mut UiScript, secs: f64, states: &[PlateState]) {
    s.set_now(secs);
    drive(s, states);
}

/// A hit sets the timer to 5000 ms and the name red (`0x98e5c7`); the per-frame step runs it down
/// by the frame's ms and at 0 or under writes the name white (`0x98ea31`-`0x98ea7e`).
#[test]
fn a_hit_reddens_the_name_for_five_seconds() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive_at(&mut s, 0.0, std::slice::from_ref(&wolf));
    assert_eq!(name_colour(&s, 0), WHITE);
    s.nameplate_damage_feedback(wolf.key);
    assert_eq!(name_colour(&s, 0), RED);
    drive_at(&mut s, 2.0, std::slice::from_ref(&wolf));
    drive_at(&mut s, 4.75, std::slice::from_ref(&wolf));
    assert_eq!(name_colour(&s, 0), RED);
    drive_at(&mut s, 5.0, std::slice::from_ref(&wolf));
    assert_eq!(name_colour(&s, 0), WHITE);
}

/// The gain and lose skip the name while the timer is above 0 (`0x98e929`, `0x98e999`), and the
/// step's restore takes yellow while the glow is drawn (`0x98ea5e`).
#[test]
fn a_hover_keeps_the_red_and_the_restore_turns_a_focused_name_yellow() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive_at(&mut s, 0.0, std::slice::from_ref(&wolf));
    s.nameplate_damage_feedback(wolf.key);
    assert_eq!(pick(&mut s, ON_PLATE), Some(wolf.key));
    assert_eq!(name_colour(&s, 0), RED);
    pick(&mut s, (50.0, 50.0));
    assert_eq!(name_colour(&s, 0), RED);
    pick(&mut s, ON_PLATE);
    drive_at(&mut s, 5.0, std::slice::from_ref(&wolf));
    assert_eq!(name_colour(&s, 0), YELLOW);
    // Past the restore the gain and lose write the name again.
    pick(&mut s, (50.0, 50.0));
    assert_eq!(name_colour(&s, 0), WHITE);
}

/// The step writes the name only while the timer is in [0, 1): once below 0 it stops, so an
/// addon's colour holds (`0x98ea2d`).
#[test]
fn a_spent_timer_leaves_an_addons_name_colour() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive_at(&mut s, 0.0, std::slice::from_ref(&wolf));
    drive_at(&mut s, 0.1, std::slice::from_ref(&wolf));
    s.run("(select(7, WorldFrame:GetChildren():GetRegions())):SetTextColor(0, 0, 1)")
        .unwrap();
    drive_at(&mut s, 0.2, std::slice::from_ref(&wolf));
    assert_eq!(name_colour(&s, 0), Some([0.0, 0.0, 1.0, 1.0]));
}

/// The step converts the frame's seconds to ms by truncation (`0x98ea31`-`0x98ea3a`, `0x88b9c0`):
/// 4999.6 ms leaves 1 ms, and a 0.4 ms frame takes none of it.
#[test]
fn the_step_truncates_the_frames_ms() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive_at(&mut s, 0.0, std::slice::from_ref(&wolf));
    s.nameplate_damage_feedback(wolf.key);
    drive_at(&mut s, 4.9996, std::slice::from_ref(&wolf));
    assert_eq!(name_colour(&s, 0), RED);
    drive_at(&mut s, 5.0, std::slice::from_ref(&wolf));
    assert_eq!(name_colour(&s, 0), RED);
    drive_at(&mut s, 5.002, std::slice::from_ref(&wolf));
    assert_eq!(name_colour(&s, 0), WHITE);
}

/// The initialise zeroes the timer (`0x98f730`): a plate released red under the cursor keeps its
/// glow, and bound to the next unit its first step writes the name yellow for that glow
/// (`0x98ea5e`); a leftover timer would hold the bind's white (`0x98f3ca`).
#[test]
fn a_bind_clears_the_damage_timer() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive_at(&mut s, 0.0, std::slice::from_ref(&wolf));
    s.nameplate_damage_feedback(wolf.key);
    pick(&mut s, ON_PLATE);
    assert_eq!(name_colour(&s, 0), RED);
    drive_at(&mut s, 1.0, &[]);
    drive_at(&mut s, 1.5, &[plate("Bear", 30.0, 40.0)]);
    assert_eq!(name_colour(&s, 0), YELLOW);
}

/// A unit holding no plate writes nothing (`0x715d66`).
#[test]
fn a_hit_on_a_unit_with_no_plate_writes_nothing() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive_at(&mut s, 0.0, std::slice::from_ref(&wolf));
    s.nameplate_damage_feedback(plate("Bear", 1.0, 1.0).key);
    assert_eq!(name_colour(&s, 0), WHITE);
}

fn name_colour(s: &UiScript, slot: usize) -> Option<[f32; 4]> {
    crate::script::nameplate::name_colour(s.lua(), slot)
}

/// The per-frame step (`0x98e9f0`) is the plate frame's layer update (`0x494a10`): while an addon
/// hides the plate frame, its damage timer pauses and its frame level stays as set; showing the
/// plate again resumes the step.
#[test]
fn a_hidden_plate_skips_its_per_frame_step() {
    let mut s = vm();
    let wolf = plate("Wolf", 30.0, 40.0);
    drive_at(&mut s, 0.0, std::slice::from_ref(&wolf));
    s.nameplate_damage_feedback(wolf.key);
    s.run("local p = WorldFrame:GetChildren(); p:SetFrameLevel(42); p:Hide()")
        .unwrap();
    drive_at(&mut s, 6.0, std::slice::from_ref(&wolf));
    assert_eq!(name_colour(&s, 0), RED, "damage timer paused while hidden");
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetChildren():GetFrameLevel()")
            .unwrap(),
        42,
        "frame level untouched while hidden"
    );
    s.run("WorldFrame:GetChildren():Show()").unwrap();
    drive_at(&mut s, 12.0, std::slice::from_ref(&wolf));
    assert_eq!(name_colour(&s, 0), WHITE, "timer expires once shown again");
    assert_eq!(
        s.eval::<i64>("return WorldFrame:GetChildren():GetFrameLevel()")
            .unwrap(),
        10
    );
}

/// The cast setter (`0x98f040`) tints only the region it shows: the border when interruptible,
/// the shield when non-interruptible (`0x98f17b`-`0x98f254`, `0x98f259`).
#[test]
fn a_cast_push_tints_only_the_shown_border_or_shield() {
    let mut s = vm();
    let mut wolf = plate("Wolf", 30.0, 40.0);
    wolf.target = true;
    drive_at(&mut s, 0.0, std::slice::from_ref(&wolf));
    s.run(
        r#"local _, _, cb, cs = WorldFrame:GetChildren():GetRegions()
           cb:SetVertexColor(0.2, 0.3, 0.4, 1)
           cs:SetVertexColor(0.2, 0.3, 0.4, 1)"#,
    )
    .unwrap();
    let mut cast = PlateCastSource {
        spell_id: 133,
        channel: false,
        start_ms: 0.0,
        end_ms: 2000.0,
        not_interruptible: false,
        spell: Some(PlateCastSpell { icon: None }),
    };
    wolf.cast = Some(cast.clone());
    drive_at(&mut s, 0.5, std::slice::from_ref(&wolf));
    let (br, sr): (f64, f64) = s
        .eval(
            r#"local _, _, cb, cs = WorldFrame:GetChildren():GetRegions()
               return (select(1, cb:GetVertexColor())), (select(1, cs:GetVertexColor()))"#,
        )
        .unwrap();
    assert!((br - 1.0).abs() < 1e-3, "shown border tinted white: {br}");
    assert!(
        (sr - 0.2).abs() < 1e-3,
        "hidden shield kept addon tint: {sr}"
    );

    s.run("(select(3, WorldFrame:GetChildren():GetRegions())):SetVertexColor(0.5, 0.6, 0.7, 1)")
        .unwrap();
    cast.not_interruptible = true;
    wolf.cast = Some(cast);
    drive_at(&mut s, 0.6, std::slice::from_ref(&wolf));
    let (br2, sr2): (f64, f64) = s
        .eval(
            r#"local _, _, cb, cs = WorldFrame:GetChildren():GetRegions()
               return (select(1, cb:GetVertexColor())), (select(1, cs:GetVertexColor()))"#,
        )
        .unwrap();
    assert!(
        (br2 - 0.5).abs() < 1e-3,
        "hidden border kept addon tint: {br2}"
    );
    assert!((sr2 - 1.0).abs() < 1e-3, "shown shield tinted white: {sr2}");
}

/// With `nameplateAllowOverlap` on, the seat writes each plate's frame depth (`0x72591b`-`0x72592c`),
/// visible through child frames' `GetEffectiveDepth()` (the plate itself carries flag `0x40000`).
/// With overlap off, the spread solver writes no depth (`0x7258c1`-`0x7258dd`).
#[test]
fn overlap_seat_writes_frame_depth_and_spread_leaves_it() {
    let mut s = vm();
    s.set_nameplate_overlap(true);
    let mut wolf = plate("Wolf", 30.0, 40.0);
    wolf.depth = 12.5;
    drive(&mut s, std::slice::from_ref(&wolf));
    assert!(s
        .eval::<bool>("return WorldFrame:GetChildren():GetDepth() == nil")
        .unwrap());
    let eff: f64 = s
        .eval("local bar = WorldFrame:GetChildren():GetChildren(); return bar:GetEffectiveDepth()")
        .unwrap();
    assert!((eff - 12.5).abs() < 1e-3, "expected 12.5, got {eff}");

    s.set_nameplate_overlap(false);
    wolf.depth = 25.0;
    drive(&mut s, std::slice::from_ref(&wolf));
    let eff2: f64 = s
        .eval("local bar = WorldFrame:GetChildren():GetChildren(); return bar:GetEffectiveDepth()")
        .unwrap();
    assert!(
        (eff2 - 12.5).abs() < 1e-3,
        "spread mode leaves depth untouched, got {eff2}"
    );
}

/// A held plate's bar colour holds between 12340's set points: a plain walk ignores a changed
/// `bar_colour`, while a direct write (`0x98ee30`) and the colours flag (`0x7153c0`, bit `0x4`)
/// rewrite it (`0x72577d` -> `0x72578d`).
#[test]
fn a_held_plates_bar_colour_holds_between_writes() {
    let mut s = vm();
    let mut wolf = plate("Wolf", 30.0, 40.0);
    wolf.bar_colour = [1.0, 0.0, 0.0];
    drive(&mut s, std::slice::from_ref(&wolf));
    let bar_rgb = |s: &UiScript| -> (f64, f64, f64) {
        s.eval("local bar = WorldFrame:GetChildren():GetChildren(); return bar:GetStatusBarColor()")
            .unwrap()
    };
    assert_eq!(bar_rgb(&s), (1.0, 0.0, 0.0));

    // Walk without the colours flag keeps the held colour.
    wolf.bar_colour = [0.0, 1.0, 0.0];
    drive(&mut s, std::slice::from_ref(&wolf));
    assert_eq!(bar_rgb(&s), (1.0, 0.0, 0.0));

    // Direct write (`0x98ee30`) updates the bar immediately.
    s.update_nameplate_colour(wolf.key, [0.0, 1.0, 0.0]);
    assert_eq!(bar_rgb(&s), (0.0, 1.0, 0.0));

    // Deferred colours flag (`0x7153c0`) rewrites on the next walk.
    wolf.bar_colour = [0.0, 0.0, 1.0];
    s.set_nameplate_colours(true);
    drive(&mut s, std::slice::from_ref(&wolf));
    s.set_nameplate_colours(false);
    assert_eq!(bar_rgb(&s), (0.0, 0.0, 1.0));
}

/// Syncing a settled nameplate with no state or seat change keeps `visual_epoch` put so the
/// extract gate can skip the walk; a real move or state change still advances it.
#[test]
fn a_settled_nameplate_sync_leaves_visual_epoch_unchanged() {
    let mut s = vm();
    let mut wolf = plate("Wolf", 30.0, 40.0);
    // Two syncs + a tick let the initial bind, level step and damage timer settle.
    drive(&mut s, std::slice::from_ref(&wolf));
    s.tick(0.016);
    drive(&mut s, std::slice::from_ref(&wolf));
    s.resolve();

    let epoch = s.visual_epoch();
    s.tick(0.016);
    drive(&mut s, std::slice::from_ref(&wolf));
    assert_eq!(
        s.visual_epoch(),
        epoch,
        "an unchanged nameplate sync must not bump visual_epoch"
    );

    // Moving the plate's seat must bump visual_epoch.
    wolf.top_centre = (35.0, 42.0);
    drive(&mut s, std::slice::from_ref(&wolf));
    assert_ne!(
        s.visual_epoch(),
        epoch,
        "a moved nameplate seat must bump visual_epoch"
    );

    // Settled again at the new seat.
    s.resolve();
    let epoch2 = s.visual_epoch();
    s.tick(0.016);
    drive(&mut s, std::slice::from_ref(&wolf));
    assert_eq!(
        s.visual_epoch(),
        epoch2,
        "a repeat sync at the new seat must keep visual_epoch put"
    );
}

/// The extract gate's contract over the plate walk: a frame that leaves `visual_epoch` put must
/// extract exactly what the last frame that moved it did, since the gate reuses that list. Each
/// write the walk makes (threat flash, raid icon, target level, alpha, lit, name, the damage
/// timer's expiry, the seat, the overlap depth, the colours and levels flags, a bind and a retire)
/// is driven alone, then held a frame, and every frame is checked against the held list.
#[test]
fn a_plate_frame_that_keeps_visual_epoch_extracts_the_held_list() {
    struct Gate {
        epoch: u64,
        held: Vec<crate::script::ExtractedQuad>,
        frames: u32,
        held_frames: u32,
    }
    impl Gate {
        fn frame(&mut self, s: &mut UiScript, states: &[PlateState], what: &str) {
            s.tick(0.016);
            drive(s, states);
            self.check(s, what);
        }
        fn check(&mut self, s: &UiScript, what: &str) {
            self.frames += 1;
            let fresh = s.extract();
            if s.visual_epoch() == self.epoch {
                self.held_frames += 1;
                assert!(
                    fresh == self.held,
                    "{what}: visual_epoch stood still but the extract moved"
                );
            } else {
                self.epoch = s.visual_epoch();
                self.held = fresh;
            }
        }
        /// The change's frame, then two quiet frames the gate would skip.
        fn step(&mut self, s: &mut UiScript, states: &[PlateState], what: &str) {
            for _ in 0..3 {
                self.frame(s, states, what);
            }
        }
    }

    let mut s = vm();
    let mut wolf = plate("Wolf", 30.0, 40.0);
    let bear = plate("Bear", 10.0, 90.0);
    let mut g = Gate {
        epoch: s.visual_epoch(),
        held: s.extract(),
        frames: 0,
        held_frames: 0,
    };
    g.step(&mut s, std::slice::from_ref(&wolf), "bind");

    for threat in [3, 2, 0] {
        wolf.threat = threat;
        g.step(&mut s, std::slice::from_ref(&wolf), "threat");
    }
    for icon in [Some(7), Some(2), None] {
        wolf.raid_icon = icon;
        g.step(&mut s, std::slice::from_ref(&wolf), "raid icon");
    }
    for target in [true, false] {
        wolf.target = target;
        g.step(&mut s, std::slice::from_ref(&wolf), "target level");
    }
    wolf.alpha = 0.5;
    g.step(&mut s, std::slice::from_ref(&wolf), "alpha");
    wolf.lit = true;
    g.step(&mut s, std::slice::from_ref(&wolf), "lit");
    wolf.lit = false;
    g.step(&mut s, std::slice::from_ref(&wolf), "unlit");
    wolf.name = "Worg".to_string();
    g.step(&mut s, std::slice::from_ref(&wolf), "name");
    wolf.health = 12.0;
    g.step(&mut s, std::slice::from_ref(&wolf), "health");

    // A hit reddens the name; the timer runs down over quiet frames and its expiry whitens it.
    s.nameplate_damage_feedback(wolf.key);
    g.check(&s, "damage feedback");
    for _ in 0..8 {
        s.tick(1.0);
        drive(&mut s, std::slice::from_ref(&wolf));
        g.check(&s, "damage timer");
    }

    wolf.top_centre = (520.0, 410.0);
    g.step(&mut s, std::slice::from_ref(&wolf), "seat");
    s.set_nameplate_overlap(true);
    g.check(&s, "overlap on");
    wolf.depth = 14.0;
    g.step(&mut s, std::slice::from_ref(&wolf), "overlap depth");
    s.set_nameplate_overlap(false);
    g.step(&mut s, std::slice::from_ref(&wolf), "overlap off");

    s.set_nameplate_colours(true);
    wolf.bar_colour = [0.0, 1.0, 0.0];
    g.step(&mut s, std::slice::from_ref(&wolf), "colours flag");
    s.set_nameplate_colours(false);
    s.set_nameplate_levels(true);
    wolf.level = Some(14);
    g.step(&mut s, std::slice::from_ref(&wolf), "levels flag");
    s.set_nameplate_levels(false);
    wolf.skull = true;
    g.step(&mut s, std::slice::from_ref(&wolf), "skull held");

    let both = [wolf.clone(), bear.clone()];
    g.step(&mut s, &both, "second bind");
    g.step(&mut s, std::slice::from_ref(&bear), "retire");

    // Proves the run: most frames were ones the gate skips, each checked against the held list.
    assert!(
        g.held_frames * 2 > g.frames,
        "only {} of {} frames held the epoch",
        g.held_frames,
        g.frames
    );
}
