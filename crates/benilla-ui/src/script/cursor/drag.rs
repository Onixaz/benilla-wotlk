//! The `RegisterForDrag` gesture: armed on a press, started past a threshold, ended on release.

use crate::script::Model;
use crate::widget::FrameHandle;

/// The squared drag-start distance (`0xac1264`), in the units the reference's cursor is in, where
/// the screen's diagonal is 1 (`0x47bf90`): 1% of the diagonal, whatever the UI scale.
const DRAG_START_DISTANCE_SQ: f32 = 0.0001;

/// One frame's drag record, kept on the frame as 12340 keeps it: armed (`[frame+0x11c]`) by a press
/// of a `RegisterForDrag` button, with that button (`[frame+0x124]`) and the press point
/// (`[frame+0x128]`, `[frame+0x12c]`), and `started` (`[frame+0x120]`) past the threshold.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DragRecord {
    pub(crate) button: String,
    pub(crate) start: (f32, f32),
    pub(crate) started: bool,
}

/// Whether `button` is one `h` registered for drag (`[frame+0x118]`).
fn registered(model: &Model, h: FrameHandle, button: &str) -> bool {
    model
        .drag_registered
        .get(&h)
        .is_some_and(|set| set.iter().any(|b| b.eq_ignore_ascii_case(button)))
}

/// A press on `h` (`0x48fc30`): a registered button arms the frame's record afresh, its start
/// cleared, whatever the record held (`0x48fc4d`-`0x48fc72`); any other button leaves it.
pub(crate) fn arm_drag(model: &mut Model, h: FrameHandle, button: &str, pos: (f32, f32)) {
    if registered(model, h, button) {
        model.drag.insert(
            h,
            DragRecord {
                button: button.to_string(),
                start: pos,
                started: false,
            },
        );
    }
}

/// The move's track test on the frames it reaches, in `frames`' order (`0x48f959`-`0x48f9b4`): the
/// first armed record not yet started that the cursor has carried past the threshold starts, and
/// its `OnDragStart` frame id and button come back for the caller to fire before the walk reaches
/// the next frame; a frame that died fires nothing and the test goes on.
pub(crate) fn start_next_drag(
    model: &mut Model,
    frames: &[FrameHandle],
    pos: (f32, f32),
) -> Option<(u32, String)> {
    // The pointer's units are the screen rect's own, so its diagonal scales the one to the other.
    let length_sq = |x: f32, y: f32| f64::from(x).powi(2) + f64::from(y).powi(2);
    let threshold_sq =
        f64::from(DRAG_START_DISTANCE_SQ) * length_sq(model.screen.right, model.screen.top);
    for &h in frames {
        let Some(record) = model.drag.get_mut(&h) else {
            continue;
        };
        if record.started {
            continue;
        }
        let (sx, sy) = record.start;
        // Only a distance below it waits (`0x48f992`-`0x48f99d`).
        if length_sq(pos.0 - sx, pos.1 - sy) < threshold_sq {
            continue;
        }
        record.started = true;
        let button = record.button.clone();
        // A dragged button un-presses at the threshold, not on leaving its rect: the button class's
        // `+0x74` override un-presses before firing `OnDragStart`.
        super::super::button::edge(model, h, crate::widget::ButtonState::on_drag_start);
        if model.arena.frame(h).is_some() {
            return Some((model.frame_id(h), button));
        }
    }
    None
}

/// A release on `h` (`0x48fce0`): a registered button disarms the frame's record (`0x48fd03`),
/// whichever button armed it, and answers whether its drag had started (`0x48fcfd`).
pub(crate) fn end_drag(model: &mut Model, h: FrameHandle, button: &str) -> bool {
    if !registered(model, h, button) {
        return false;
    }
    model.drag.remove(&h).is_some_and(|r| r.started)
}

/// Drop every record when the pointer leaves the window, whose release will never come; the
/// reference cannot lose one, as the OS captures the pointer. Returns the started ones' frames,
/// which must get `OnDragStop` or a frame one is moving follows the cursor.
pub(crate) fn abandon_drags(model: &mut Model) -> Vec<FrameHandle> {
    let mut started: Vec<FrameHandle> = model
        .drag
        .drain()
        .filter(|(_, r)| r.started)
        .map(|(h, _)| h)
        .collect();
    started.sort_by_key(|h| model.frame_to_id.get(h).copied());
    started
}

#[cfg(test)]
mod tests {
    use crate::script::cursor::{CursorItem, CursorPayload};
    use crate::script::UiScript;

    fn drag_script() -> UiScript {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(800.0, 600.0);
        s
    }

    #[test]
    fn drag_start_stop_and_receive_suppress_onclick() {
        let mut s = drag_script();
        s.run(
            r#"
            drag_starts, drag_stops, receives = 0, 0, 0
            click_a, click_b = 0, 0
            drag_button = nil
            local a = CreateFrame("Button", "A")
            a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(400); a:SetHeight(600); a:EnableMouse(true)
            a:RegisterForDrag("LeftButton")
            a:SetScript("OnDragStart", function(self, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) local self, button = this, arg1 drag_starts = drag_starts + 1; drag_button = button end)
            a:SetScript("OnDragStop", function() local self = this drag_stops = drag_stops + 1 end)
            a:SetScript("OnClick", function() local self = this click_a = click_a + 1 end)
            local b = CreateFrame("Button", "B")
            b:SetPoint("BOTTOMLEFT", 400, 0); b:SetWidth(400); b:SetHeight(600); b:EnableMouse(true)
            b:SetScript("OnReceiveDrag", function() local self = this receives = receives + 1 end)
            b:SetScript("OnClick", function() local self = this click_b = click_b + 1 end)
            "#,
        )
        .unwrap();
        s.resolve();

        s.mouse_button(100.0, 300.0, "LeftButton", true); // press inside A
        s.mouse_move(102.0, 300.0); // 2px: under the threshold
        assert_eq!(s.eval::<i64>("return drag_starts").unwrap(), 0);

        s.mouse_move(110.0, 300.0); // 10px from the press: starts
        assert_eq!(s.eval::<i64>("return drag_starts").unwrap(), 1);
        assert_eq!(
            s.eval::<String>("return drag_button").unwrap(),
            "LeftButton"
        );

        s.mouse_move(120.0, 300.0); // further movement doesn't re-fire
        assert_eq!(s.eval::<i64>("return drag_starts").unwrap(), 1);

        s.mouse_move(600.0, 300.0); // over B now
        let consumed = s.mouse_button(600.0, 300.0, "LeftButton", false); // release over B
        assert!(consumed);
        assert_eq!(
            s.eval::<i64>("return drag_stops").unwrap(),
            1,
            "OnDragStop on the source"
        );
        assert_eq!(
            s.eval::<i64>("return receives").unwrap(),
            1,
            "OnReceiveDrag on the target"
        );
        assert_eq!(
            s.eval::<i64>("return click_a").unwrap(),
            0,
            "no OnClick on the source"
        );
        assert_eq!(
            s.eval::<i64>("return click_b").unwrap(),
            0,
            "no OnClick on the target"
        );
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// Whether a press at `from` moved to `to` starts the drag of a frame under a `UIParent` of
    /// `scale`, on a screen of `size`.
    fn starts(size: (f32, f32), scale: f32, from: (f32, f32), to: (f32, f32)) -> bool {
        let mut s = UiScript::new().unwrap();
        s.set_screen_size(size.0, size.1);
        s.run(
            r#"
            drag_starts = 0
            CreateFrame("Frame", "UIParent"):SetAllPoints()
            local a = CreateFrame("Button", "A", UIParent)
            a:SetAllPoints(); a:EnableMouse(true)
            a:RegisterForDrag("LeftButton")
            a:SetScript("OnDragStart", function() drag_starts = drag_starts + 1 end)
            "#,
        )
        .unwrap();
        s.set_ui_scale(scale);
        s.resolve();
        s.mouse_button(from.0, from.1, "LeftButton", true);
        s.mouse_move(to.0, to.1);
        assert!(s.errors().is_empty(), "{:?}", s.errors());
        s.eval::<i64>("return drag_starts").unwrap() == 1
    }

    /// The threshold is 1% of the screen's diagonal (`0x48f992`, `0x47bf90`) on any aspect and in
    /// any direction, and no UI scale enters it.
    #[test]
    fn a_drag_starts_at_one_hundredth_of_the_screen_diagonal() {
        for (w, h) in [
            (1024.0, 768.0),
            (1920.0, 1080.0),
            (768.0 * 16.0 / 9.0, 768.0),
        ] {
            let one_percent = f32::hypot(w, h) * 0.01;
            for scale in [0.64, 1.0, 1.5] {
                for (dx, dy) in [(1.0, 0.0), (0.0, -1.0), (-0.6, 0.8)] {
                    let to = |part: f32| {
                        let d = one_percent * part;
                        (300.0 + dx * d, 300.0 + dy * d)
                    };
                    let at = format!("{w}x{h}, scale {scale}, towards ({dx}, {dy})");
                    assert!(!starts((w, h), scale, (300.0, 300.0), to(0.99)), "{at}");
                    assert!(starts((w, h), scale, (300.0, 300.0), to(1.01)), "{at}");
                }
            }
        }
    }

    /// The compare waits only below the threshold (`0x48f99a`-`0x48f99d`): at 800x600, whose
    /// diagonal is 1000, 10 starts and the next lower `f32` does not.
    #[test]
    fn a_drag_starts_at_the_threshold_itself() {
        let ten = 10.0_f32;
        let below = f32::from_bits(ten.to_bits() - 1);
        assert!(!starts((800.0, 600.0), 1.0, (0.0, 300.0), (below, 300.0)));
        assert!(starts((800.0, 600.0), 1.0, (0.0, 300.0), (ten, 300.0)));
    }

    #[test]
    fn drag_release_on_the_source_still_suppresses_onclick() {
        // A Button fires OnClick on a same-frame release; a started drag suppresses it.
        let mut s = drag_script();
        s.run(
            r#"
            clicks = 0
            local a = CreateFrame("Button", "A")
            a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(400); a:SetHeight(600); a:EnableMouse(true)
            a:RegisterForDrag("LeftButton")
            a:SetScript("OnClick", function() local self = this clicks = clicks + 1 end)
            "#,
        )
        .unwrap();
        s.resolve();

        s.mouse_button(100.0, 300.0, "LeftButton", true);
        s.mouse_move(110.0, 300.0); // starts the drag
        s.mouse_button(100.0, 300.0, "LeftButton", false); // released back on A
        assert_eq!(s.eval::<i64>("return clicks").unwrap(), 0);
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    #[test]
    fn drag_not_started_leaves_the_ordinary_click_path_untouched() {
        let mut s = drag_script();
        s.run(
            r#"
            clicks = 0
            local a = CreateFrame("Button", "A")
            a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(400); a:SetHeight(600); a:EnableMouse(true)
            a:RegisterForDrag("LeftButton")
            a:SetScript("OnClick", function() local self = this clicks = clicks + 1 end)
            "#,
        )
        .unwrap();
        s.resolve();

        s.mouse_button(100.0, 300.0, "LeftButton", true);
        s.mouse_move(101.0, 300.0); // 1px: never starts
        s.mouse_button(100.0, 300.0, "LeftButton", false);
        assert_eq!(
            s.eval::<i64>("return clicks").unwrap(),
            1,
            "a plain click still fires"
        );
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// The world drop runs on a world click's release, never on a drag release.
    #[test]
    fn drag_release_over_nothing_keeps_carrying_no_popup() {
        let mut s = drag_script();
        s.run(
            r#"
            heard = 0
            local a = CreateFrame("Button", "A")
            a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(400); a:SetHeight(600); a:EnableMouse(true)
            a:RegisterForDrag("LeftButton")
            local f = CreateFrame("Frame", "Listener")
            f:RegisterEvent("DELETE_ITEM_CONFIRM")
            f:SetScript("OnEvent", function() heard = heard + 1 end)
            "#,
        )
        .unwrap();
        s.resolve();
        s.set_item_template(
            117,
            crate::script::ItemTemplateView {
                name: "Tough Jerky".into(),
                quality: 1,
                ..Default::default()
            },
        );
        s.set_cursor_for_test(CursorPayload::Item(CursorItem {
            bar_placeable: true,
            bag: 0,
            slot: 1,
            guid: 0,
            item_id: 117,
            texture: None,
            link: Some("|cffffffff|Hitem:117|h[Tough Jerky]|h|r".into()),
            count: None,
            quality: Some(3),
            equip: Default::default(),
        }));

        s.mouse_button(100.0, 300.0, "LeftButton", true); // press inside A
        s.mouse_move(110.0, 300.0); // starts the drag
        s.mouse_button(-50.0, -50.0, "LeftButton", false); // released over the world
        s.tick(0.01);
        assert_eq!(s.eval::<i64>("return heard").unwrap(), 0, "no popup");
        assert!(s.cursor_item().is_some(), "the payload keeps carrying");

        // The pointer alone never drops: the app judges the press pick and the click test.
        s.mouse_button(-50.0, -50.0, "LeftButton", true);
        assert!(!s.mouse_button(-50.0, -50.0, "LeftButton", false));
        s.tick(0.01);
        assert_eq!(s.eval::<i64>("return heard").unwrap(), 0);

        assert!(s.world_drop_click(crate::script::WorldPick::Terrain));
        s.tick(0.01);
        assert_eq!(s.eval::<i64>("return heard").unwrap(), 1);
        assert!(
            s.cursor_item().is_some(),
            "the payload stays until the popup decides"
        );
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    #[test]
    fn world_click_over_nothing_drops_a_held_item() {
        let mut s = drag_script();
        s.run(
            r#"
            heard, name, quality = 0, nil, nil
            local f = CreateFrame("Frame", "Listener")
            f:RegisterEvent("DELETE_ITEM_CONFIRM")
            f:SetScript("OnEvent", function(self, event, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) local self, event, n, q = this, event, arg1, arg2 heard = heard + 1; name = n; quality = q end)
            "#,
        )
        .unwrap();
        s.resolve();
        s.set_item_template(
            117,
            crate::script::ItemTemplateView {
                name: "Tough Jerky".into(),
                quality: 1,
                ..Default::default()
            },
        );
        s.set_cursor_for_test(CursorPayload::Item(CursorItem {
            bar_placeable: true,
            bag: 0,
            slot: 1,
            guid: 0,
            item_id: 117,
            texture: None,
            link: None,
            count: None,
            quality: None,
            equip: Default::default(),
        }));

        assert!(s.world_drop_click(crate::script::WorldPick::Nothing));
        s.tick(0.01);
        assert_eq!(s.eval::<i64>("return heard").unwrap(), 1);
        assert_eq!(s.eval::<String>("return name").unwrap(), "Tough Jerky");
        assert_eq!(s.eval::<i64>("return quality").unwrap(), 1);
        assert!(s.cursor_item().is_some(), "the payload stays held");
    }

    #[test]
    fn a_world_frame_click_with_no_payload_consumes_nothing() {
        let mut s = drag_script();
        s.run(r#"WorldFrame = CreateFrame("WorldFrame", "WorldFrame") WorldFrame:SetAllPoints()"#)
            .unwrap();
        s.resolve();
        s.mouse_button(400.0, 300.0, "LeftButton", true);
        assert!(
            !s.mouse_button(400.0, 300.0, "LeftButton", false),
            "a bare world click is the world's, not the interface's"
        );
    }

    /// A non-item payload's world click clears it silently; a drag release keeps it.
    #[test]
    fn world_click_with_a_spell_payload_clears_silently() {
        let mut s = drag_script();
        s.run(
            r#"
            heard = 0
            local a = CreateFrame("Frame", "A")
            a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(400); a:SetHeight(600); a:EnableMouse(true)
            a:RegisterForDrag("LeftButton")
            local f = CreateFrame("Frame", "Listener")
            f:RegisterEvent("DELETE_ITEM_CONFIRM")
            f:SetScript("OnEvent", function() heard = heard + 1 end)
            "#,
        )
        .unwrap();
        s.resolve();
        s.set_cursor_for_test(CursorPayload::Spell(crate::script::cursor::CursorSpell {
            passive: false,
            book_slot: 1,
            book_type: "spell".into(),
            spell_id: 1,
            texture: None,
        }));

        s.mouse_button(100.0, 300.0, "LeftButton", true);
        s.mouse_move(110.0, 300.0);
        s.mouse_button(-50.0, -50.0, "LeftButton", false); // drag release: keeps carrying
        assert!(s.cursor_payload().is_some(), "a drag release never drops");

        assert!(s.world_drop_click(crate::script::WorldPick::Nothing));
        s.tick(0.01);
        assert_eq!(
            s.eval::<i64>("return heard").unwrap(),
            0,
            "no delete popup for a spell"
        );
        assert!(s.cursor_payload().is_none(), "cleared silently");
    }

    #[test]
    fn a_gesture_the_pointer_carries_out_of_the_window_still_fires_its_stop() {
        let mut s = drag_script();
        s.run(
            r#"
            stops = 0
            local a = CreateFrame("Frame", "A")
            a:SetPoint("BOTTOMLEFT", 100, 100); a:SetWidth(200); a:SetHeight(100)
            a:EnableMouse(true); a:SetMovable(true)
            a:RegisterForDrag("LeftButton")
            a:SetScript("OnDragStart", function() this:StartMoving() end)
            a:SetScript("OnDragStop", function() stops = stops + 1; this:StopMovingOrSizing() end)
            "#,
        )
        .unwrap();
        s.resolve();

        s.mouse_button(150.0, 150.0, "LeftButton", true);
        s.mouse_move(200.0, 200.0); // past the threshold: OnDragStart, StartMoving
        s.mouse_move(250.0, 250.0); // StartMoving anchors on its call; this move carries
        s.resolve();
        let carried: f32 = s.eval("return A:GetLeft()").unwrap();
        assert_eq!(carried, 150.0, "the frame followed the cursor's 50px");

        s.pointer_left_window();
        assert_eq!(
            s.eval::<i64>("return stops").unwrap(),
            1,
            "the abandon fires the same OnDragStop a release would"
        );

        // The move slot is free: nothing follows the cursor.
        s.mouse_move(600.0, 500.0);
        s.resolve();
        assert_eq!(
            s.eval::<f32>("return A:GetLeft()").unwrap(),
            carried,
            "the frame stayed where the abandoned drag left it"
        );
        // Fires once, not once per frame the pointer stays outside.
        s.pointer_left_window();
        s.pointer_left_window();
        assert_eq!(s.eval::<i64>("return stops").unwrap(), 1);
    }

    /// A press goes to the capture (`0x495527`), whose record a button it did not register for
    /// leaves alone (`0x48fc48`): the left drag in flight survives a right press and ends once, at
    /// the left release (`0x48fd14`).
    #[test]
    fn a_press_of_another_button_leaves_the_drag_in_flight() {
        let mut s = drag_script();
        s.run(
            r#"
            stops, starts = 0, 0
            local a = CreateFrame("Frame", "A")
            a:SetPoint("BOTTOMLEFT", 100, 100); a:SetWidth(200); a:SetHeight(100)
            a:EnableMouse(true); a:SetMovable(true)
            a:RegisterForDrag("LeftButton")
            a:SetScript("OnDragStart", function() starts = starts + 1; this:StartMoving() end)
            a:SetScript("OnDragStop", function() stops = stops + 1; this:StopMovingOrSizing() end)
            "#,
        )
        .unwrap();
        s.resolve();

        s.mouse_button(150.0, 150.0, "LeftButton", true);
        s.mouse_move(200.0, 200.0);
        assert_eq!(s.eval::<i64>("return starts").unwrap(), 1);

        s.mouse_button(200.0, 200.0, "RightButton", true);
        s.mouse_button(200.0, 200.0, "RightButton", false);
        assert_eq!(
            s.eval::<i64>("return stops").unwrap(),
            0,
            "the right press and release leave the left drag running"
        );
        s.mouse_button(200.0, 200.0, "LeftButton", false);
        assert_eq!(s.eval::<i64>("return stops").unwrap(), 1);
        assert_eq!(s.eval::<i64>("return starts").unwrap(), 1);
    }

    /// Each frame keeps its own record (`[frame+0x11c]`, `[frame+0x120]`): the world frame's drag,
    /// armed by a relative-mode press (`0x51fac0`) and started on a move the walk took down to it
    /// (`0x4946d5`), stands while a left press arms a frame above it, and ends at its own release
    /// with `OnDragStop` and no `OnMouseUp` (`0x48fd14`-`0x48fd41`), its `OnReceiveDrag` on the
    /// mouse focus, the frame under the pointer (`0x48fd16`-`0x48fd2c`).
    #[test]
    fn two_frames_keep_their_drags_apart() {
        let mut s = drag_script();
        s.run(
            r#"
            seen = {}
            local function log(f, what) return function(_, b) seen[#seen + 1] = f .. " " .. what .. (b and (" " .. b) or "") end end
            WorldFrame = CreateFrame("WorldFrame", "WorldFrame") WorldFrame:SetAllPoints()
            WorldFrame:EnableMouse(true)
            WorldFrame:RegisterForDrag("RightButton")
            local a = CreateFrame("Frame", "A")
            a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(400); a:SetHeight(600); a:EnableMouse(true)
            a:RegisterForDrag("LeftButton")
            for _, f in ipairs({ WorldFrame, a }) do
                local n = f:GetName()
                for _, what in ipairs({ "OnDragStart", "OnDragStop", "OnReceiveDrag", "OnMouseDown", "OnMouseUp" }) do
                    f:SetScript(what, log(n, what))
                end
            end
            "#,
        )
        .unwrap();
        s.resolve();

        s.mouse_move(600.0, 300.0);
        s.world_frame_mouse_button("RightButton", true);
        s.mouse_move(620.0, 300.0); // the walk reaches the world frame: its drag starts
        s.mouse_move(100.0, 300.0);
        s.mouse_button(100.0, 300.0, "LeftButton", true); // A arms its own record
        s.world_frame_mouse_button("RightButton", false);
        s.mouse_move(120.0, 300.0); // A's drag starts
        s.mouse_button(120.0, 300.0, "LeftButton", false);
        let seen: Vec<String> = s.eval("return seen").unwrap();
        assert_eq!(
            seen,
            [
                "WorldFrame OnMouseDown RightButton",
                "WorldFrame OnDragStart RightButton",
                "A OnMouseDown LeftButton",
                "WorldFrame OnDragStop",
                "A OnReceiveDrag",
                "A OnDragStart LeftButton",
                "A OnDragStop",
                "A OnReceiveDrag",
            ]
        );
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// Each frame's track fires its `OnDragStart` before the walk reaches the next (`0x494690`,
    /// `0x48f9b4`, `0x4946a0`-`0x4946d5`): the capture's handler mouse-disables a frame further
    /// down, which takes it out of the walk (`0x48f6f0` only unregisters it; its record stays,
    /// cleared only at `0x4909e5`), so that frame's drag never starts in the same move.
    #[test]
    fn a_drag_start_handler_that_disables_a_lower_frame_stops_its_start() {
        let mut s = drag_script();
        s.run(
            r#"
            seen = {}
            WorldFrame = CreateFrame("WorldFrame", "WorldFrame") WorldFrame:SetAllPoints()
            WorldFrame:EnableMouse(true)
            WorldFrame:RegisterForDrag("RightButton")
            local a = CreateFrame("Frame", "A")
            a:SetPoint("BOTTOMLEFT", 0, 0); a:SetWidth(200); a:SetHeight(200); a:EnableMouse(true)
            a:RegisterForDrag("LeftButton")
            a:SetScript("OnDragStart", function() seen[#seen + 1] = "A" WorldFrame:EnableMouse(false) end)
            WorldFrame:SetScript("OnDragStart", function() seen[#seen + 1] = "WorldFrame" end)
            "#,
        )
        .unwrap();
        s.resolve();

        s.mouse_move(100.0, 100.0);
        s.world_frame_mouse_button("RightButton", true); // the world frame arms
        s.mouse_move(102.0, 100.0); // under its threshold
        s.mouse_button(102.0, 100.0, "LeftButton", true); // A arms and takes the capture
        s.mouse_move(100.0, 500.0); // past both thresholds, onto the world frame
        let seen: Vec<String> = s.eval("return seen").unwrap();
        assert_eq!(seen, ["A"]);
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// The walk resumes at the frame whose `OnDragStart` ran (`0x4946b0`-`0x4946c2`, `0x48f9b4`,
    /// then its own hit test at `0x48f9d0`): a frame that handler shows above it is not tested in
    /// this move, so the stop frame is the first hit at or below the firing frame
    /// (`0x4946d7`-`0x4946db`) and the shown frame takes the hover at the next move.
    #[test]
    fn a_frame_shown_above_the_firing_frame_waits_for_the_next_move() {
        let mut s = drag_script();
        s.run(
            r#"
            seen = {}
            WorldFrame = CreateFrame("WorldFrame", "WorldFrame") WorldFrame:SetAllPoints()
            WorldFrame:EnableMouse(true)
            WorldFrame:RegisterForDrag("RightButton")
            WorldFrame:SetScript("OnDragStart", function() seen[#seen + 1] = "WorldFrame" C:Show() end)
            WorldFrame:SetScript("OnEnter", function() seen[#seen + 1] = "enter WorldFrame" end)
            local c = CreateFrame("Frame", "C")
            c:SetFrameStrata("DIALOG"); c:SetAllPoints(); c:EnableMouse(true); c:Hide()
            c:SetScript("OnEnter", function() seen[#seen + 1] = "enter C" end)
            "#,
        )
        .unwrap();
        s.resolve();

        s.mouse_move(100.0, 100.0);
        s.world_frame_mouse_button("RightButton", true); // the world frame arms
        s.mouse_move(300.0, 500.0); // past its threshold
        let seen: Vec<String> = s.eval("return seen").unwrap();
        assert_eq!(seen, ["enter WorldFrame", "WorldFrame"]);
        assert_eq!(s.hit_test_name(300.0, 500.0).as_deref(), Some("C"));
        s.mouse_move(301.0, 500.0); // the next move's walk reaches C
        let seen: Vec<String> = s.eval("return seen").unwrap();
        assert_eq!(seen, ["enter WorldFrame", "WorldFrame", "enter C"]);
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// A walk for the resume tests: a small world frame at the top left whose `OnDragStart` runs
    /// `handler`, and frames named in `below` covering the screen, each logging its `OnEnter`.
    fn resume_script(setup: &str, handler: &str) -> UiScript {
        let mut s = drag_script();
        s.run(&format!(
            r#"
            seen = {{}}
            WorldFrame = CreateFrame("WorldFrame", "WorldFrame")
            WorldFrame:SetPoint("TOPLEFT", 0, 0); WorldFrame:SetWidth(100); WorldFrame:SetHeight(100)
            WorldFrame:EnableMouse(true)
            WorldFrame:RegisterForDrag("RightButton")
            local function cover(name, strata)
                local f = CreateFrame("Frame", name)
                f:SetFrameStrata(strata); f:SetAllPoints(); f:EnableMouse(true)
                f:SetScript("OnEnter", function() seen[#seen + 1] = "enter " .. name end)
                return f
            end
            {setup}
            WorldFrame:SetScript("OnDragStart", function(self) seen[#seen + 1] = "WorldFrame" {handler} end)
            "#
        ))
        .unwrap();
        s.resolve();
        s.mouse_move(50.0, 550.0);
        s.world_frame_mouse_button("RightButton", true); // the world frame arms
        s.mouse_move(400.0, 300.0); // past its threshold, off it, onto the covers
        s
    }

    /// The firing frame hides itself and its shown child, which stood ahead of it in the walk: the
    /// cursor moves back by both (`0x49573f`-`0x495749`), so the walk goes on with the frame just
    /// below the firing frame, which takes the hover.
    #[test]
    fn a_drag_start_that_hides_its_frame_goes_on_with_the_frame_below() {
        let s = resume_script(
            r#"WorldFrame:SetFrameStrata("DIALOG")
            local k = CreateFrame("Frame", "K", WorldFrame); k:SetWidth(10); k:SetHeight(10); k:SetPoint("TOPLEFT")
            cover("D1", "MEDIUM"); cover("D2", "LOW")"#,
            "self:Hide()",
        );
        let seen: Vec<String> = s.eval("return seen").unwrap();
        assert_eq!(seen, ["WorldFrame", "enter D1"]);
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// The firing frame moves to a lower strata, unlinked from its list behind the cursor and
    /// linked into one the walk has yet to reach (`0x493f30`, `0x4960d0`), so the frames between
    /// its two places are still walked and the first of them takes the hover.
    #[test]
    fn a_drag_start_that_lowers_its_frame_still_walks_the_frames_between() {
        let s = resume_script(
            r#"WorldFrame:SetFrameStrata("DIALOG")
            cover("D1", "MEDIUM"); cover("D2", "BACKGROUND")"#,
            r#"self:SetFrameStrata("LOW")"#,
        );
        let seen: Vec<String> = s.eval("return seen").unwrap();
        assert_eq!(seen, ["WorldFrame", "enter D1"]);
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// The firing frame moves to a higher strata, and a frame there the walk has passed takes the
    /// mouse: both stand behind the cursor (`0x4956eb`-`0x4956f5`), so neither is walked again and
    /// the frame below the firing frame's old place takes the hover.
    #[test]
    fn a_drag_start_that_raises_its_frame_walks_no_frame_twice() {
        let s = resume_script(
            r#"WorldFrame:SetFrameStrata("MEDIUM")
            local e = cover("E", "HIGH"); e:EnableMouse(false)
            cover("D1", "LOW")"#,
            r#"E:EnableMouse(true) self:SetFrameStrata("TOOLTIP")"#,
        );
        let seen: Vec<String> = s.eval("return seen").unwrap();
        assert_eq!(seen, ["WorldFrame", "enter D1"]);
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }
    /// A frame linked before the firing frame in its plane, its mouse off, has it turned on by the
    /// handler: the mouse list takes it at the tail of its level (`0x48f6d0` -> `0x495670`), behind
    /// the firing frame though drawn below it, so the walk reaches it and it takes the hover.
    #[test]
    fn a_drag_start_that_turns_on_an_earlier_linked_frames_mouse_walks_it() {
        let s = resume_script(
            r#"local e = cover("E", "DIALOG"); e:EnableMouse(false)
            WorldFrame:SetFrameStrata("DIALOG")
            cover("D1", "LOW")"#,
            "E:EnableMouse(true)",
        );
        let seen: Vec<String> = s.eval("return seen").unwrap();
        assert_eq!(seen, ["WorldFrame", "enter E"]);
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }

    /// The firing frame turns its own mouse off with the cursor still on it: its hit test after the
    /// handler reads the rect alone (`0x48f9d0` -> `0x48f730`), so it is still the stop frame, the
    /// focus the move started with (`0x4946e5`), and nothing enters. Its leave ran inside the call
    /// (`0x4959e0`) and the repick it armed (`0x4959c2`) gives the hover to the frame below.
    #[test]
    fn a_drag_start_that_turns_off_its_own_mouse_still_stops_the_walk() {
        let mut s = resume_script(
            r#"WorldFrame:SetFrameStrata("DIALOG"); WorldFrame:SetAllPoints()
            WorldFrame:SetScript("OnLeave", function() seen[#seen + 1] = "leave WorldFrame" end)
            cover("D1", "BACKGROUND")"#,
            "self:EnableMouse(false)",
        );
        let seen: Vec<String> = s.eval("return seen").unwrap();
        assert_eq!(seen, ["WorldFrame", "leave WorldFrame"]);
        assert_eq!(
            s.eval::<Option<String>>("local f = GetMouseFocus() return f and f:GetName()")
                .unwrap(),
            None
        );
        assert!(s.hover_repick_armed());
        s.tick(0.016);
        let seen: Vec<String> = s.eval("return seen").unwrap();
        assert_eq!(seen, ["WorldFrame", "leave WorldFrame", "enter D1"]);
        assert!(s.errors().is_empty(), "{:?}", s.errors());
    }
}
