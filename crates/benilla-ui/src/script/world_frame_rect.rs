//! The world frame's laid-out rect, for the host that draws, picks and projects the world in it.

use crate::layout::Rect;

use super::clip::scroll_clip_sources;
use super::pointer::rect_hits;
use super::UiScript;

/// Where the world frame lies, in the root's units, y up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldFrameRect {
    /// Its rect as laid out (`[frame+0x64]`-`[frame+0x70]`), past the screen where its anchors put
    /// it there; `None` while they give it none, where the reference's resize ends ahead of its
    /// size-changed call (`0x489592`) and the frame's own copies keep the last.
    pub rect: Option<Rect>,
    /// The screen it is laid out on.
    pub screen: Rect,
    /// Whether a wheel notch's walk stops at it (`0x494915`-`0x494940`): it is shown and takes the
    /// wheel, and its own hit rect, past the screen or empty, holds the last mouse event's point.
    pub wheel: bool,
}

impl UiScript {
    /// The world frame's rect at the last layout drain, `None` with no world frame made: the hit
    /// test in its walk slot reads the drain ahead of the walk (`0x495389`), the world update and
    /// the render the one behind it (`0x4953d3`), or a getter's own in between. The frame is found
    /// by its kind, so neither its global name nor its methods can be replaced from under it.
    pub fn world_frame_rect(&self) -> Option<WorldFrameRect> {
        let model = self.model_ref();
        let &frame = model.arena.world_frame_kinds().first()?;
        // Only a frame under a scroll frame is clipped (bit `0x2000`, `0x48f74c`).
        let clips = match model.arena.frame(frame)?.parent {
            Some(_) => scroll_clip_sources(&model),
            None => Default::default(),
        };
        let (x, y) = model.cursor_pos;
        Some(WorldFrameRect {
            rect: model.resolved.get(&frame).copied(),
            screen: model.screen,
            wheel: model.arena.is_visible(frame)
                && model.arena.is_mouse_wheel_enabled(frame)
                && rect_hits(&model, &clips, frame, x, y),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A VM on a 1024 by 768 screen whose world frame covers it, as `WorldFrame.xml` has it.
    fn stock() -> UiScript {
        let mut s = UiScript::new().expect("a VM");
        s.set_screen_size(1024.0, 768.0);
        s.run(r#"CreateFrame("WorldFrame", "WorldFrame"):SetAllPoints()"#)
            .expect("the world frame");
        s.resolve();
        s
    }

    fn rect(s: &UiScript) -> Option<(f32, f32, f32, f32)> {
        let r = s.world_frame_rect().expect("a world frame").rect?;
        Some((r.left, r.bottom, r.right, r.top))
    }

    #[test]
    fn the_stock_world_frame_is_the_whole_screen() {
        let s = stock();
        let w = s.world_frame_rect().expect("a world frame");
        assert_eq!(w.rect, Some(w.screen));
        assert_eq!(rect(&s), Some((0.0, 0.0, 1024.0, 768.0)));
    }

    #[test]
    fn a_vm_with_no_world_frame_has_no_rect_to_give() {
        let mut s = UiScript::new().expect("a VM");
        s.resolve();
        assert_eq!(s.world_frame_rect(), None);
    }

    /// The rect is the layout's, unclamped, at the drain that settles the write.
    #[test]
    fn a_set_point_reaches_it_at_the_next_drain() {
        let mut s = stock();
        s.run(
            r#"WorldFrame:ClearAllPoints()
               WorldFrame:SetPoint("TOPLEFT", -100, -68)
               WorldFrame:SetPoint("BOTTOMRIGHT", -24, 100)"#,
        )
        .expect("the anchors");
        s.resolve();
        assert_eq!(rect(&s), Some((-100.0, 100.0, 1000.0, 700.0)));
    }

    /// `OnUpdate`s run between the walk's two drains, so what one writes is there behind the tick.
    #[test]
    fn an_on_updates_set_point_is_there_behind_the_tick() {
        let mut s = stock();
        s.run(
            r#"local f = CreateFrame("Frame")
               f:SetScript("OnUpdate", function()
                   WorldFrame:ClearAllPoints()
                   WorldFrame:SetPoint("BOTTOMLEFT", 10, 20)
                   WorldFrame:SetWidth(300) WorldFrame:SetHeight(200)
               end)"#,
        )
        .expect("the frame");
        s.tick(0.01);
        assert_eq!(rect(&s), Some((10.0, 20.0, 310.0, 220.0)));
    }

    /// Neither the global nor its methods lead to it.
    #[test]
    fn a_replaced_global_or_method_changes_nothing() {
        let mut s = stock();
        s.run(
            r#"local real = WorldFrame
               real.GetRect = function() return 1, 2, 3, 4 end
               WorldFrame = CreateFrame("Frame", "WorldFrame")
               WorldFrame:SetWidth(5) WorldFrame:SetHeight(5) WorldFrame:SetPoint("CENTER")
               real:ClearAllPoints()
               real:SetPoint("TOPLEFT") real:SetWidth(512) real:SetHeight(384)"#,
        )
        .expect("the swap");
        s.resolve();
        assert_eq!(rect(&s), Some((0.0, 384.0, 512.0, 768.0)));
    }

    /// Cleared anchors leave the last rect (`0x48a200` requests no resize); one anchor and no size
    /// give none, where the host keeps the last, as the reference's fields do.
    #[test]
    fn cleared_anchors_keep_the_rect_and_unsizable_ones_give_none() {
        let mut s = stock();
        s.run("WorldFrame:ClearAllPoints()").expect("the clear");
        s.resolve();
        assert_eq!(rect(&s), Some((0.0, 0.0, 1024.0, 768.0)));
        s.run(r#"WorldFrame:SetPoint("TOPLEFT", 10, -10)"#)
            .expect("the anchor");
        s.resolve();
        let w = s.world_frame_rect().expect("a world frame");
        assert_eq!((w.rect, w.screen.right), (None, 1024.0));
    }

    /// The wheel's walk stops at the world frame where its own hit rect, insets and all, holds the
    /// last mouse event's point (`0x494939`), while it is shown and takes the wheel.
    #[test]
    fn a_notch_stops_at_it_where_its_hit_rect_holds_the_pointer() {
        let mut s = stock();
        let mut at = |chunk: &str, x: f32, y: f32| {
            s.run(chunk).expect("the chunk");
            s.resolve();
            s.mouse_move(x, y);
            s.world_frame_rect().expect("a world frame").wheel
        };
        assert!(at("", 100.0, 300.0));
        let inset = r#"WorldFrame:SetPoint("TOPLEFT", 256, 0)"#;
        assert!(!at(inset, 100.0, 300.0));
        assert!(at("", 256.0, 300.0), "its edge is its own (`0x488d40`)");
        assert!(!at(
            "WorldFrame:SetHitRectInsets(100, 0, 0, 0)",
            300.0,
            300.0
        ));
        assert!(at("", 400.0, 300.0));
        assert!(!at("WorldFrame:EnableMouseWheel(false)", 400.0, 300.0));
        assert!(at("WorldFrame:EnableMouseWheel(true)", 400.0, 300.0));
        assert!(!at("WorldFrame:Hide()", 400.0, 300.0));
    }
}
