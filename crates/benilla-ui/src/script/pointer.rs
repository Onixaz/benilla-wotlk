//! Pointer input dispatch: the hit test, and the mouse move, button and wheel entry points that
//! turn host pointer events into script handler calls. [`cursor`] owns the payload and
//! gesture state; this file dispatches.
//!
//! A frame captures the cursor when it is mouse-enabled and effective-visible and its rect and
//! effective ScrollFrame clip hold the point, taking the first in the order of the hover walk,
//! which [`crate::order::hit_test`] implements.

use mlua::Value;

use crate::layout::Rect;
use crate::order;
use crate::widget::{ButtonState, FrameHandle};

use super::clip::{effective_clip, scroll_clip_sources};
use super::{button, cursor, editbox, event, Model, UiScript};

/// The double-click interval, 300 ms, a constant in the Button mouse-up dispatcher. It is not the
/// OS double-click time (`GetDoubleClickTime` is not imported) and not a CVar, and there is no
/// distance limit: each release only has to hit the frame.
pub(super) const DOUBLE_CLICK_SECS: f64 = 0.300;

/// Install `GetCursorPosition()` and `GetMouseFocus()`. The cursor is in UI units, as 1.12
/// answers it; the engine's y-up UI space is 1:1 logical pixels, so no scale factor applies.
pub(super) fn install(lua: &mlua::Lua) -> mlua::Result<()> {
    lua.globals().set(
        "GetCursorPosition",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(model.cursor_pos)
        })?,
    )?;

    // `GetMouseFocus()`: the hover frame `[root+0x78]` (`0x516bfd`), a disabled Button included, as its frame
    // object (not its name), or nil.
    lua.globals().set(
        "GetMouseFocus",
        lua.create_function(|lua, ()| {
            let id = {
                let mut model = crate::script::model_mut_of(lua);
                // A frame destroyed since the hover answers nil.
                model
                    .mouseover
                    .filter(|&h| model.arena.frame(h).is_some())
                    .map(|h| model.frame_id(h))
            };
            match id {
                Some(id) => Ok(Value::Table(super::object::frame_wrapper(lua, id)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;

    // `IsMouseButtonDown([button])` (`0x5148b0`): by index, by name, or any button; 1 or nil.
    lua.globals().set(
        "IsMouseButtonDown",
        lua.create_function(|lua, button: Value| {
            let mask = match &button {
                Value::Integer(i) => index_to_mouse_button(*i as u32),
                Value::Number(n) => index_to_mouse_button(*n as i64 as u32),
                // `lua_isnumber` takes a numeric string as a number first.
                Value::String(s) => {
                    match s.to_str().ok().and_then(|t| t.trim().parse::<f64>().ok()) {
                        Some(n) => index_to_mouse_button(n as i64 as u32),
                        None => string_to_mouse_button(&s.to_string_lossy()),
                    }
                }
                _ => u32::MAX,
            };
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            Ok(super::binding_abi::flag(
                model.mouse_buttons_down & mask != 0,
            ))
        })?,
    )?;
    Ok(())
}

/// The index-to-button map (`0x5eec20`): 1 left, 2 right, 3 middle, `n` up to 31 `Button<n>`.
fn index_to_mouse_button(index: u32) -> u32 {
    match index {
        1 => 0x1,
        2 => 0x4,
        3 => 0x2,
        4..=31 => 1 << (index - 1),
        _ => 0,
    }
}

/// The name-to-button map (`0x7dc010`), case-insensitive: left 1, middle 2, right 4, `Button<n>`.
pub(super) fn string_to_mouse_button(name: &str) -> u32 {
    if name.eq_ignore_ascii_case("LeftButton") {
        return 0x1;
    }
    if name.eq_ignore_ascii_case("MiddleButton") {
        return 0x2;
    }
    if name.eq_ignore_ascii_case("RightButton") {
        return 0x4;
    }
    let digits = name
        .get(..6)
        .filter(|p| p.eq_ignore_ascii_case("Button"))
        .and_then(|_| name.get(6..));
    match digits.and_then(|d| d.parse::<u32>().ok()) {
        Some(n @ 4..=31) if !digits.is_some_and(|d| d.starts_with(['0', '+'])) => 1 << (n - 1),
        _ => 0,
    }
}

/// Whether `h` is the world frame, whose mouse hits belong to the 3D world; it wins the hover walk
/// only when nothing else mouse-enabled is under the cursor.
pub(super) fn is_world_handle(model: &Model, h: FrameHandle) -> bool {
    model
        .arena
        .frame(h)
        .is_some_and(|f| f.kind == crate::widget::FrameKind::WorldFrame)
}

/// Whether `(x, y)` falls inside one of this frame's hyperlink spans, the engine half of the
/// reference's per-span hyperlink-button children.
fn link_span_hit(model: &Model, fh: FrameHandle, x: f32, y: f32) -> bool {
    model
        .link_spans
        .get(&fh)
        .is_some_and(|spans| spans.iter().any(|(r, _, _)| point_in_rect(*r, x, y)))
}

/// A Minimap the hover walk ran the track update of ([`UiScript::minimap_track_walk`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MinimapTrack {
    pub id: u32,
    /// The frame's rect at the call, root units, y-up.
    pub rect: Rect,
    /// The walk stopped on it: its track update claimed the pointer (`0x57c738`).
    pub landed: bool,
}

impl UiScript {
    /// Whether a frame id names the world frame: hit-tested like any frame, so scripts on it fire,
    /// but not counted by the app as over the UI.
    pub fn is_world_frame(&self, id: u32) -> bool {
        let model = self.model_ref();
        model
            .id_to_frame
            .get(&id)
            .is_some_and(|h| is_world_handle(&model, *h))
    }

    /// Whether a frame holds the mouse capture, the frame an earlier press went to whose button is
    /// still down (the capture the mouse-down handler tests at `0x495514`).
    pub fn mouse_capture_held(&self) -> bool {
        self.model_ref().mouse_capture.is_some()
    }

    /// Whether a modifier drag or a title-region move runs (`[top+0xd10]` 1 or 2), which the
    /// mouse-up handler ends ahead of the game UI's filter (`0x4947ec`-`0x4947fb`).
    pub fn auto_move_held(&self) -> bool {
        self.model_ref()
            .moving
            .as_ref()
            .is_some_and(|m| m.auto_stop)
    }

    /// The world frame's layer update, its focus test (`0x4fa091`, `0x4fa094`): whether the world
    /// frame holds the mouse focus now. A nameplate never takes it, its mouse disabled
    /// (`0x98ffb9`): the world frame picks the plate under the pointer itself.
    pub fn world_holds_mouse_focus(&self) -> bool {
        let model = self.model_ref();
        model.mouseover.is_some_and(|h| is_world_handle(&model, h))
    }

    /// The world frame's layer update, its frame leg (`0x4fa147`-`0x4fa21d`): with the mouse
    /// focus another frame that is explicitly protected (`0x4fa151`), the stock
    /// `SecureButton_GetModifiedUnit` is called secure (`0x4fa1e5`) with it and the running macro or
    /// binding's button (`[0xbeaf48]`, `0x4fa1d2`), and its answer resolved as a unit token
    /// (`0x4fa211` -> `0x60abf0`). `Some` is an object hit (`0x4fa21d`), its guid `None` where the
    /// token names nobody.
    pub fn mouse_focus_unit(&self) -> Option<Option<u64>> {
        super::world_loan::assert_not_held();
        let (id, button) = {
            let mut model = super::model_mut_of(&self.lua);
            let focus = model
                .mouseover
                .filter(|&h| model.arena.frame(h).is_some())?;
            if is_world_handle(&model, focus) || !model.protected_frames.contains(&focus) {
                return None;
            }
            (model.frame_id(focus), model.click_button.clone())
        };
        let frame = super::object::frame_wrapper(&self.lua, id).ok()?;
        let lookup = super::stdlib::focus_unit(&self.lua).ok()?;
        let token =
            super::taint::run_as(0, || lookup.call::<Option<mlua::String>>((frame, button)))
                .ok()
                .flatten()?;
        let model = self.model_ref();
        model.resolve_token(&token.to_string_lossy()).ok()
    }

    /// The Minimaps whose track update the last hover walk ran (`0x4946a0`-`0x4946db`): in walk
    /// order each shown mouse-enabled Minimap up to the frame the walk stopped on, or every one
    /// when no frame claimed the pointer; none past a frame above that claimed it. Each rect is
    /// resolved at the call (`0x57c7e9` -> `0x489230`), in root units, with the walk's cursor.
    pub fn minimap_track_walk(&self) -> (Vec<MinimapTrack>, (f32, f32)) {
        super::object::layout_methods::settle(&self.lua);
        let model = self.model_ref();
        let stop = model.mouseover;
        let sorted = order::traversal(&model.arena);
        let mut walked = Vec::new();
        for fh in order::walk_order(&sorted, &model.arena) {
            let landed = stop == Some(fh);
            let minimap = model
                .arena
                .frame(fh)
                .is_some_and(|f| f.kind == crate::widget::FrameKind::Minimap);
            if minimap && model.arena.is_mouse_enabled(fh) {
                if let (Some(rect), Some(&id)) =
                    (model.resolved.get(&fh), model.frame_to_id.get(&fh))
                {
                    walked.push(MinimapTrack {
                        id,
                        rect: *rect,
                        landed,
                    });
                }
            }
            if landed {
                break;
            }
        }
        (walked, model.cursor_pos)
    }

    /// The mouse capture's track update, which the move runs ahead of the walk
    /// (`0x494680`-`0x494690`): a Minimap that took the press tests the cursor against its own
    /// shown, clipped hit rect (`0x48f9d0` -> `0x48f730`), whatever frame is over it now, and
    /// misses off it (`0x57c73f`).
    fn minimap_capture_track(&self) -> Option<super::MinimapTrackAsk> {
        super::object::layout_methods::settle(&self.lua);
        let model = self.model_ref();
        let fh = model.mouse_capture?;
        if model
            .arena
            .frame(fh)
            .is_none_or(|f| f.kind != crate::widget::FrameKind::Minimap)
        {
            return None;
        }
        let (x, y) = model.cursor_pos;
        let rect = model.resolved.get(&fh).copied();
        let hit = rect.filter(|r| {
            model.arena.is_visible(fh)
                && point_in_rect(hit_rect(&model, fh, *r), x, y)
                && effective_clip(&model, &scroll_clip_sources(&model), fh)
                    .is_none_or(|c| point_in_rect(c, x, y))
        });
        Some(match hit {
            Some(rect) => super::MinimapTrackAsk::At {
                rect,
                cursor: (x, y),
            },
            None => super::MinimapTrackAsk::Miss,
        })
    }

    /// The move's Minimap track updates (`0x57c720`), each hovered set and tooltip decided by the
    /// host over its lent state: the capture's first ([`Self::minimap_capture_track`]), then the
    /// walk's, none when no Minimap was walked, a miss when the walk passed one without stopping
    /// on it (`0x57c73f`).
    fn minimap_track(&mut self) {
        if let Some(ask) = self.minimap_capture_track() {
            let _ = super::calls::ask_host(&self.lua, &super::HostAsk::MinimapTrack(ask));
        }
        let (walked, cursor) = self.minimap_track_walk();
        if walked.is_empty() {
            return;
        }
        let ask = match walked.iter().find(|m| m.landed) {
            Some(m) => super::MinimapTrackAsk::At {
                rect: m.rect,
                cursor,
            },
            None => super::MinimapTrackAsk::Miss,
        };
        let _ = super::calls::ask_host(&self.lua, &super::HostAsk::MinimapTrack(ask));
    }

    /// The handle of the frame that captures `(x, y)`, for a caller that checks it against a
    /// handle set taken earlier (an anonymous frame has no name). Needs [`Self::resolve`] first.
    pub fn hit_test_frame(&self, x: f32, y: f32) -> Option<FrameHandle> {
        let model = self.model_ref();
        let sorted = order::traversal(&model.arena);
        let scroll_sources = scroll_clip_sources(&model);
        order::hit_test(&sorted, &model.arena, order::EventList::Mouse, |fh| {
            frame_hits(&model, &scroll_sources, fh, x, y)
        })
    }

    /// The frame that takes a wheel notch at `(x, y)`, and whether its `OnMouseWheel` does: the walk
    /// down the wheel frames (`0x494915`) passes one whose rect misses (`0x494940`) and one with no
    /// script (`0x48fdb0`), and the world frame takes a notch without one (`0x4f5c80`).
    fn wheel_taker(&self, x: f32, y: f32) -> Option<(u32, bool)> {
        let model = self.model_ref();
        let sorted = order::traversal(&model.arena);
        let scroll_sources = scroll_clip_sources(&model);
        let scripted = |fh: FrameHandle| {
            model
                .scripts
                .get(&fh)
                .is_some_and(|s| s.contains("OnMouseWheel"))
        };
        let fh = order::hit_test(&sorted, &model.arena, order::EventList::Wheel, |fh| {
            // The wheel flag alone: the wheel index is separate from the mouse's.
            model.arena.is_mouse_wheel_enabled(fh)
                && (scripted(fh) || is_world_handle(&model, fh))
                && rect_hits(&model, &scroll_sources, fh, x, y)
        })?;
        Some((model.frame_to_id.get(&fh).copied()?, scripted(fh)))
    }

    /// [`Self::hit_test_frame`] as a frame id, the id the app and the Lua bindings use.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<u32> {
        let hit = self.hit_test_frame(x, y)?;
        self.model_ref().frame_to_id.get(&hit).copied()
    }

    /// The name of the frame [`Self::hit_test`] captures at `(x, y)`, for tests and probes.
    pub fn hit_test_name(&self, x: f32, y: f32) -> Option<String> {
        let id = self.hit_test(x, y)?;
        let model = self.model_ref();
        let fh = model.id_to_frame.get(&id).copied()?;
        model.arena.frame(fh)?.name.clone()
    }

    /// The hyperlink span of frame `id` under `(x, y)`. A message frame or SimpleHTML with its
    /// links off has none (`0x9699c0`, `0x96d500`).
    fn link_span_at(&self, id: u32, x: f32, y: f32) -> Option<(String, String)> {
        let model = self.model_ref();
        let fh = model.id_to_frame.get(&id).filter(|fh| {
            !matches!(
                model.arena.frame(**fh).map(|f| &f.kind_state),
                Some(crate::widget::KindState::ScrollingMessage(smf))
                    if !smf.hyperlinks_enabled
            ) && model
                .simple_html
                .get(*fh)
                .is_none_or(|s| s.hyperlinks_enabled)
        })?;
        model
            .link_spans
            .get(fh)?
            .iter()
            .find(|(r, _, _)| point_in_rect(*r, x, y))
            .map(|(_, l, m)| (l.clone(), m.clone()))
    }

    /// Runs one of frame `id`'s hyperlink scripts: Enter (`0x978420`), Leave (`0x978480`) or Click
    /// (`0x9784e0`). An HTML frame keeps its page meanwhile, a `SetText` in the script doing
    /// nothing.
    fn fire_link_script(&mut self, id: u32, script: &str, args: Vec<Value>) {
        self.mark_link_script(id, true);
        if let Err(e) = event::fire_widget_handler(&self.lua, id, script, args) {
            self.push_error(e);
        }
        self.mark_link_script(id, false);
    }

    fn mark_link_script(&mut self, id: u32, running: bool) {
        let mut model = self.model_mut();
        let Some(fh) = model.id_to_frame.get(&id).copied() else {
            return;
        };
        if let Some(html) = model.simple_html.get_mut(&fh) {
            html.link_script_running = running;
        }
    }

    /// Fires `OnHyperlinkLeave` and `OnHyperlinkEnter(link, text)` as the pointer crosses a span.
    fn cross_link_spans(&mut self, hovered: Option<u32>, x: f32, y: f32) {
        let under = hovered.and_then(|id| {
            self.link_span_at(id, x, y)
                .map(|(link, markup)| (id, link, markup))
        });
        let held = self.model_ref().hovered_link.clone();
        if held == under {
            return;
        }
        self.model_mut().hovered_link = under.clone();
        for (script, span) in [("OnHyperlinkLeave", held), ("OnHyperlinkEnter", under)] {
            let Some((id, link, markup)) = span else {
                continue;
            };
            let args = (
                self.lua.create_string(&link),
                self.lua.create_string(&markup),
            );
            if let (Ok(l), Ok(m)) = args {
                self.fire_link_script(id, script, vec![Value::String(l), Value::String(m)]);
            }
        }
    }

    /// Move the cursor to `(x, y)`. When the hovered frame changes, fires `OnLeave(self, true)` on
    /// the old one if still live and `OnEnter(self, true)` on the new; a disabled Button takes the
    /// hover but fires neither ([`button::hover_notify_runs`]). Drags and frame moves advance
    /// first. Returns the hovered frame id.
    pub fn mouse_move(&mut self, x: f32, y: f32) -> Option<u32> {
        self.mouse_walk(x, y, false)
    }

    /// Whether the layer update's repick walk is armed (`0x512dd8`, read at `0x4953db`).
    /// A read for the cross-crate tests of the mouse-mode switch; the engine never calls it.
    pub fn hover_repick_armed(&self) -> bool {
        self.model_ref().hover_repick
    }

    /// Arm the layer update's repick walk at the saved pointer position (`0x512dd8`),
    /// without bumping the visual epoch unless the repick itself changes hover state.
    pub fn request_hover_repick(&mut self) {
        if self.model_ref().hover_repick {
            return;
        }
        let quiet = self.visual_epoch();
        self.model_mut().hover_repick = true;
        self.restore_epoch(quiet);
    }

    /// The move's track walk (`0x494690`, `0x4946a0`-`0x4946db`): the capture's drag track first,
    /// then each frame from the top down, whose track tests its own drag record, fires its
    /// `OnDragStart` (`0x48f9aa`, `0x48f9b4`) and then hit-tests that frame alone (`0x48f9d0`); the
    /// first hit is the stop frame. Each strata list's cursor is past the firing frame before its
    /// track runs (`0x4946c2`) and moves with every frame a handler links or unlinks ahead of it
    /// (`0x4956eb`-`0x4956f5`, `0x49573f`-`0x495749`), so the walk goes on with the first frame
    /// placed after the firing frame's place before its handler. Returns the stop frame and whether
    /// a drag started.
    fn track_drags(&mut self, x: f32, y: f32) -> (Option<u32>, bool) {
        let mut started = false;
        // The capture's track (`0x494690`), its hit ignored.
        let capture = {
            let mut model = self.model_mut();
            let capture = model.mouse_capture.filter(|c| model.drag.contains_key(c));
            capture.and_then(|c| cursor::start_next_drag(&mut model, &[c], (x, y)))
        };
        if let Some((id, button)) = capture {
            started = true;
            self.fire_drag_start(id, &button);
        }
        // The firing frame and its place in the walk before its handler ran.
        let mut fired: Option<(FrameHandle, order::WalkPlace)> = None;
        loop {
            let step = {
                let mut model = self.model_mut();
                let sources = scroll_clip_sources(&model);
                // The firing frame's own hit test after its handler (`0x48f9d0`), shown or not
                // and whatever its mouse flag.
                if let Some((fh, _)) = fired {
                    if rect_hits(&model, &sources, fh, x, y) {
                        return (model.frame_to_id.get(&fh).copied(), true);
                    }
                }
                let sorted = order::traversal(&model.arena);
                let walk: Vec<FrameHandle> = order::walk_order(&sorted, &model.arena).collect();
                let mut step = WalkStep::Stop(None);
                for fh in walk {
                    let Some(place) = order::WalkPlace::of(&model.arena, fh) else {
                        continue;
                    };
                    if fired.is_some_and(|(_, at)| !place.after(at)) {
                        continue;
                    }
                    if model.drag.contains_key(&fh) && model.arena.is_mouse_enabled(fh) {
                        if let Some((id, button)) =
                            cursor::start_next_drag(&mut model, &[fh], (x, y))
                        {
                            step = WalkStep::Fire {
                                fh,
                                place,
                                id,
                                button,
                            };
                            break;
                        }
                    }
                    if frame_hits(&model, &sources, fh, x, y) {
                        step = WalkStep::Stop(model.frame_to_id.get(&fh).copied());
                        break;
                    }
                }
                step
            };
            match step {
                WalkStep::Stop(hit) => return (hit, started),
                WalkStep::Fire {
                    fh,
                    place,
                    id,
                    button,
                } => {
                    started = true;
                    self.fire_drag_start(id, &button);
                    fired = Some((fh, place));
                }
            }
        }
    }

    /// A drag record's `OnDragStart(button)` through the frame's script (`0x48f9b4`).
    fn fire_drag_start(&mut self, id: u32, button: &str) {
        match self.lua.create_string(button) {
            Ok(btn) => {
                if let Err(e) = event::fire_widget_handler(
                    &self.lua,
                    id,
                    "OnDragStart",
                    vec![Value::String(btn)],
                ) {
                    self.push_error(e);
                }
            }
            Err(e) => self.push_error(e),
        }
    }

    /// [`Self::mouse_move`], or with `repick` the layer update's walk at the saved event
    /// (`0x4953f8`). Returns at once on an unmoved cursor (`0x4945fb`–`0x494619` -> `0x494663`),
    /// and while a frame moves or sizes only advances it with no hit test (`0x494633` ->
    /// `0x49465e` -> `0x494663`).
    pub(crate) fn mouse_walk(&mut self, x: f32, y: f32, repick: bool) -> Option<u32> {
        // The focus as the move starts (`0x4945d7`), which the walk's stop frame is compared with.
        let (still, moving_or_sizing, current_hover, start_focus) = {
            let model = self.model_ref();
            let start = model.mouseover.filter(|&h| model.arena.frame(h).is_some());
            let current = start.and_then(|h| model.frame_to_id.get(&h).copied());
            (
                model.cursor_walked && model.cursor_pos == (x, y) && model.color_drag.is_none(),
                model.moving.is_some() || model.sizing.is_some(),
                current,
                start,
            )
        };
        // A move to a new place replaces the kept event, its button none (`0x47fec2`, `0x49462c`).
        if !repick
            && self.model_ref().cursor_pos != (x, y)
            && self.model_ref().stored_press.is_some()
        {
            let quiet = self.visual_epoch();
            self.model_mut().stored_press = None;
            self.restore_epoch(quiet);
        }
        if !repick && still {
            return current_hover;
        }
        if moving_or_sizing {
            let mut model = self.model_mut();
            model.cursor_pos = (x, y);
            model.cursor_walked = true;
            super::object::advance_move(&mut model, (x, y));
            super::object::advance_size(&mut model, (x, y));
            return current_hover;
        }
        // A drag-active EditBox extends its selection on every move.
        editbox::drag_update(&self.lua, x, y);
        let quiet = self.visual_epoch();
        // Drags advance on every move, before the hover test: a drag within one frame crosses no
        // hover boundary.
        let (slider_change, color_change) = {
            let mut model = self.model_mut();
            model.cursor_pos = (x, y);
            model.cursor_walked = true;
            // The colour picker fires on every move, not only on a change: it has no change gate.
            (
                super::slider::drag_move(&mut model, x, y),
                super::colorselect::drag_move(&mut model, x, y),
            )
        };
        // A thumb drag fires `OnValueChanged`.
        if let Some((id, value)) = slider_change {
            if let Err(e) = event::fire_widget_handler(
                &self.lua,
                id,
                "OnValueChanged",
                vec![Value::Number(f64::from(value))],
            ) {
                self.push_error(e);
            }
        }
        if let Some((id, r, g, b)) = color_change {
            if let Err(e) = super::colorselect::fire_by_id(&self.lua, id, r, g, b) {
                self.push_error(e);
            }
        }
        let (new_id, drag_started) = self.track_drags(x, y);
        #[allow(clippy::type_complexity)]
        let (leave_id, enter_id, minimap_exit, world_exit, hover_changed): (
            Option<u32>,
            Option<u32>,
            Option<FrameHandle>,
            bool,
            bool,
        ) = {
            let mut model = self.model_mut();
            let new_handle = new_id.and_then(|id| model.id_to_frame.get(&id).copied());
            // Against the focus the move started with, whatever a drag start's handler did to it
            // since (`0x4946e5`-`0x4946ea`); a changed one runs that focus's exit (`0x494704`).
            if new_handle == start_focus {
                (None, None, None, false, false)
            } else {
                let old_handle = start_focus.filter(|&h| model.arena.frame(h).is_some());
                let old_id = old_handle.and_then(|h| model.frame_to_id.get(&h).copied());
                // A Minimap losing the focus hides `GameTooltip` in its cursor exit (`0x494704` ->
                // `0x57d580`, the hide at `0x57d58c`), whoever owns it; its blip masks stay.
                let minimap_exit = old_handle
                    .filter(|&h| {
                        model
                            .arena
                            .frame(h)
                            .is_some_and(|f| f.kind == crate::widget::FrameKind::Minimap)
                    })
                    .and_then(|_| model.arena.lookup("GameTooltip"));
                // The focus leaving the world frame.
                let world_exit = old_handle.is_some_and(|h| is_world_handle(&model, h))
                    && !new_handle.is_some_and(|h| is_world_handle(&model, h));
                model.mouseover = new_handle;
                if let Some(h) = old_handle {
                    button::hover_step(&mut model, h, false);
                }
                if let Some(h) = new_handle {
                    button::hover_step(&mut model, h, true);
                }
                // Crossing a button's boundary changes no button state: the enter/leave notifies
                // read `[+0x328]` only as a disabled guard, so a press walked off a button stays
                // pushed until the drag start un-presses a drag-registered one. A disabled Button
                // runs neither script, on either side, and is still the hover: the reference moves
                // `[root+0x78]` before either notify (`0x4946f1`).
                let old_id = old_id.filter(|_| button::hover_notify_runs(&model, old_handle));
                let enter_id = new_id.filter(|_| button::hover_notify_runs(&model, new_handle));
                (old_id, enter_id, minimap_exit, world_exit, true)
            }
        };
        if !hover_changed && slider_change.is_none() && color_change.is_none() && !drag_started {
            self.restore_epoch(quiet);
        }
        // The walk's track updates, ahead of the old focus's exit (`0x4946d5` before `0x494704`).
        self.minimap_track();
        // The Minimap's exit hides the tooltip before its base exit runs `OnLeave` (`0x57d59b`).
        if let Some(tip) = minimap_exit {
            super::tooltip::hide_tooltip(&self.lua, tip);
        }
        if let Some(oid) = leave_id {
            if let Err(e) =
                event::fire_widget_handler(&self.lua, oid, "OnLeave", vec![Value::Boolean(true)])
            {
                self.push_error(e);
            }
        }
        // The world frame's exit, behind its `OnLeave` (`0x4f5c23`) and ahead of the new focus's
        // enter (`0x494704` before `0x494719`): the host runs its track with nothing (`0x4f5c4d`).
        if world_exit {
            let _ = super::calls::ask_host(&self.lua, &super::HostAsk::WorldFrameExit);
        }
        if let Some(nid) = enter_id {
            if let Err(e) =
                event::fire_widget_handler(&self.lua, nid, "OnEnter", vec![Value::Boolean(true)])
            {
                self.push_error(e);
            }
        }
        self.cross_link_spans(new_id, x, y);
        new_id
    }

    /// Whether `(x, y)` is inside the frame's title region. A new title region has no anchors and
    /// hits nothing until `SetPoint`/`SetAllPoints` (`CreateTitleRegion`).
    fn title_region_hit(&self, h: crate::widget::FrameHandle, x: f32, y: f32) -> bool {
        let model = self.model_ref();
        model
            .arena
            .frame(h)
            .and_then(|f| f.title_region)
            .and_then(|rh| model.region_resolved.get(&rh))
            .is_some_and(|r| point_in_rect(*r, x, y))
    }

    /// The event layer's button word, as `IsMouseButtonDown` reads it: left `0x1`, middle `0x2`,
    /// right `0x4`, then `Button4` and `Button5`.
    pub fn mouse_buttons_held(&self) -> u32 {
        self.model_ref().mouse_buttons_down
    }

    /// The event layer's button word (`0xb41834`), which `IsMouseButtonDown` reads (`0x47d1d0` at
    /// `0x5148d9`): a press sets its bit as its message is dispatched (`0x47fe54`), a release
    /// clears it (`0x47ff38`), whatever the handlers then do with the message.
    pub fn set_mouse_button_held(&mut self, button: &str, down: bool) {
        let bit = string_to_mouse_button(button);
        let mut model = self.model_mut();
        if down {
            model.mouse_buttons_down |= bit;
        } else {
            model.mouse_buttons_down &= !bit;
        }
    }

    /// A press as the mouse-down handler takes it, its event kept on the top (`0x4954cc`) ahead of
    /// the game UI's filter.
    pub fn store_mouse_press(&mut self, button: &str) {
        let quiet = self.visual_epoch();
        self.model_mut().stored_press = Some(button.to_string());
        self.restore_epoch(quiet);
    }

    /// The mouse entering relative mode moves the mouse focus to the world frame (`0x493fb0` at
    /// `0x512d7d`): the old focus's exit runs its `OnLeave` with no motion and the world frame's
    /// enter its `OnEnter` (no event, `0x493fd7`, `0x493fe9`), then a capture another frame holds
    /// gets the kept event as a mouse-up through its own handler (`0x49402c`, `0x494041`), with its
    /// button, `UNKNOWN` after a move (`0x96f6ba`), at the screen origin (`0x494021`-`0x494029`),
    /// where a Button's hit test runs (`0x96fb9f`), and is cleared (`0x494043`). The pointer stays.
    pub fn mouse_focus_to_world(&mut self) {
        let world = {
            let model = self.model_ref();
            model
                .frame_to_id
                .iter()
                .find(|(h, _)| is_world_handle(&model, **h))
                .map(|(h, id)| (*h, *id))
        };
        let world_handle = world.map(|(h, _)| h);
        let (leave_id, enter_id, minimap_exit) = {
            let mut model = self.model_mut();
            let old = model.mouseover;
            if old == world_handle {
                (None, None, None)
            } else {
                let old_id = old.and_then(|h| {
                    model
                        .arena
                        .frame(h)
                        .is_some()
                        .then(|| model.frame_to_id.get(&h).copied())
                        .flatten()
                });
                // A Minimap's exit hides `GameTooltip` (`0x57d58c`) ahead of its `OnLeave`.
                let minimap_exit = old
                    .filter(|&h| {
                        model
                            .arena
                            .frame(h)
                            .is_some_and(|f| f.kind == crate::widget::FrameKind::Minimap)
                    })
                    .and_then(|_| model.arena.lookup("GameTooltip"));
                model.mouseover = world_handle;
                if let Some(h) = old {
                    button::hover_step(&mut model, h, false);
                }
                if let Some(h) = world_handle {
                    button::hover_step(&mut model, h, true);
                }
                let leave = old_id.filter(|_| button::hover_notify_runs(&model, old));
                let enter = world
                    .map(|(_, id)| id)
                    .filter(|_| button::hover_notify_runs(&model, world_handle));
                (leave, enter, minimap_exit)
            }
        };
        if let Some(tip) = minimap_exit {
            super::tooltip::hide_tooltip(&self.lua, tip);
        }
        for (id, script) in [(leave_id, "OnLeave"), (enter_id, "OnEnter")] {
            if let Some(id) = id {
                if let Err(e) =
                    event::fire_widget_handler(&self.lua, id, script, vec![Value::Boolean(false)])
                {
                    self.push_error(e);
                }
            }
        }
        let (capture, button) = {
            let model = self.model_ref();
            (
                model.mouse_capture,
                model
                    .stored_press
                    .clone()
                    .unwrap_or_else(|| "UNKNOWN".to_string()),
            )
        };
        let Some(capture) = capture.filter(|&h| Some(h) != world_handle) else {
            return;
        };
        // The frame half alone: no button word, raise or move test runs for it, and no hyperlink
        // leg, which the capture's handler never runs. Its drop goes to the mouse focus, the world
        // frame now (`0x48fd2c`).
        self.frame_mouse_button(0.0, 0.0, &button, false, world.map(|(_, id)| id), false);
        let mut model = self.model_mut();
        model.mouse_capture = None;
        model.mouse_down_on.retain(|_, h| *h != capture);
    }

    /// A press or release the game UI's filter sends straight to the world frame while the mouse
    /// is in relative mode (`0x51fac0`-`0x51faf9`): no hit test, raise or capture, only the world
    /// frame's own handler's frame half. A press arms its drag and runs its `OnMouseDown`
    /// (`0x48fc30`); a release ends a drag it started (`0x48fd14`), else runs its `OnMouseUp`
    /// (`0x48fd84`).
    pub fn world_frame_mouse_button(&mut self, button: &str, down: bool) {
        let target = {
            let model = self.model_ref();
            model
                .frame_to_id
                .iter()
                .find(|(h, _)| is_world_handle(&model, **h))
                .map(|(h, id)| (*h, *id))
        };
        let Some((h, id)) = target else {
            return;
        };
        let at = self.model_ref().cursor_pos;
        let ended = {
            let mut model = self.model_mut();
            if down {
                cursor::arm_drag(&mut model, h, button, at);
                false
            } else {
                cursor::end_drag(&mut model, h, button)
            }
        };
        if ended {
            self.fire_drag_stop(h);
            // The drop goes to the mouse focus as the release reads it (`[root+0x78]` at
            // `0x48fd16`-`0x48fd2c`), none with none.
            let focus = {
                let model = self.model_ref();
                model
                    .mouseover
                    .and_then(|f| model.frame_to_id.get(&f).copied())
            };
            if let Some(focus) = focus {
                if let Err(e) =
                    event::fire_widget_handler(&self.lua, focus, "OnReceiveDrag", Vec::new())
                {
                    self.push_error(e);
                }
            }
            return;
        }
        let script = if down { "OnMouseDown" } else { "OnMouseUp" };
        let btn = match self.lua.create_string(button) {
            Ok(s) => Value::String(s),
            Err(e) => return self.push_error(e),
        };
        if let Err(e) = event::fire_widget_handler(&self.lua, id, script, vec![btn]) {
            self.push_error(e);
        }
    }

    /// A mouse button press or release at `(x, y)`; `button` is the WoW name (`"LeftButton"`, …).
    /// `OnClick` follows the `RegisterForClicks` mask ([`button::wants_click`], default
    /// `LeftButtonUp`): a press fires it on the button's Down bit, a release on the pressed frame
    /// on its Up bit. Its `down` argument is not 1.12, whose firer passes only the button name.
    /// Returns whether the UI consumed the event.
    pub fn mouse_button(&mut self, x: f32, y: f32, button: &str, down: bool) -> bool {
        let hit_id = self.hit_test(x, y);
        self.set_mouse_button_held(button, down);
        if down {
            self.store_mouse_press(button);
        }
        // ── The raise, first ────────────────────────────────────────────────────────────────────
        //
        // The press handler raises the capture (`root+0x80`) else the hover frame (`root+0x7c`),
        // called unguarded, before the title-region test: a click on a child or a title bar brings
        // its window forward, and a chorded press raises the window being dragged. The release
        // handler never raises.
        if down {
            let target = self.model_ref().mouse_capture;
            if let Some(t) = target.or_else(|| self.hit_test_frame(x, y)) {
                let mut model = self.model_mut();
                super::object::toplevel::raise(&mut model, t);
            }
        }
        // ── The title region swallows the press ─────────────────────────────────────────────────
        //
        // A press inside the title region starts a mode-2 move and ends there: the mouse-down
        // dispatcher tests the region first and only a miss reaches the capture and `OnMouseDown`.
        // So no `OnMouseDown`, drag arm, `OnClick` or double-click stamp, and the event is
        // consumed.
        if down {
            let capture = self.model_ref().mouse_capture;
            if let Some(h) = capture.or_else(|| self.hit_test_frame(x, y)) {
                if self.title_region_hit(h, x, y) {
                    set_field!(self, cursor_pos, (x, y));
                    crate::script::object::movable::start_title_move(&mut self.model_mut(), h);
                    return true;
                }
            }
        }
        // ── The release ends a title move ───────────────────────────────────────────────────────
        //
        // The release handler cancels move modes 1 (modifier drag) and 2 (title region) on release
        // and leaves mode 3 (`StartMoving`) to the addon's `StopMovingOrSizing`;
        // `FrameMove::auto_stop` is that distinction.
        if !down
            && self
                .model_ref()
                .moving
                .as_ref()
                .is_some_and(|m| m.auto_stop)
        {
            crate::script::object::movable::stop_auto_move(&mut self.model_mut());
        }
        set_field!(self, cursor_pos, (x, y));
        self.frame_mouse_button(x, y, button, down, hit_id, true)
    }

    /// The frame half of a button message whose event carries `(x, y)`, past the top's raise,
    /// title and move tests: the capture, else on a press the frame `hit_id` names, runs its own
    /// handler, and whether a frame other than the world frame took it; `links` runs a release's
    /// hyperlink leg. The pointer is not moved.
    fn frame_mouse_button(
        &mut self,
        x: f32,
        y: f32,
        button: &str,
        down: bool,
        hit_id: Option<u32>,
        links: bool,
    ) -> bool {
        // The frame this event goes to: a held capture takes every press and release, chorded ones
        // too (`0x495470`, `0x4947a0`), and only a press with none falls to the hit frame.
        let target_id: Option<u32> = {
            let model = self.model_ref();
            match model.mouse_capture {
                Some(h) => model.frame_to_id.get(&h).copied(),
                None if down => hit_id,
                None => None,
            }
        };
        // The `GetTime()` clock for the double-click detector, read before the borrow.
        let now = self.now();
        let btn = match self.lua.create_string(button) {
            Ok(s) => Value::String(s),
            Err(e) => {
                self.push_error(e);
                return hit_id.is_some();
            }
        };
        #[allow(clippy::type_complexity)]
        let (click_id, drag_ended, slider_jump, double_id, color_jump): (
            Option<u32>,
            Option<FrameHandle>,
            Option<(u32, f32)>,
            Option<u32>,
            Option<(u32, f64, f64, f64)>,
        ) = {
            let mut model = self.model_mut();
            let hit_handle = target_id.and_then(|id| model.id_to_frame.get(&id).copied());
            // A Button's own hit rect (`0x96fabb`, `0x96fbb1`), whatever frame is over it now.
            let inside = |model: &super::Model, h| {
                model
                    .resolved
                    .get(&h)
                    .is_some_and(|r| point_in_rect(hit_rect(model, h, *r), x, y))
            };
            if down {
                let displaced = match hit_handle {
                    Some(h) => model.mouse_down_on.insert(button.to_string(), h),
                    None => model.mouse_down_on.remove(button),
                };
                // The press edge, `SetButtonState(PUSHED)` (`0x96fb50`), on any Button the cursor
                // is inside: a chorded press landing outside the capture's rect pushes nothing.
                if let Some(h) = hit_handle
                    .filter(|&h| button::wants_press_visual(&model, h) && inside(&model, h))
                {
                    button::edge(&mut model, h, ButtonState::on_mouse_down);
                }
                // A press while this mouse button still holds another frame means a release was
                // lost (a focus loss); that frame gets it so it does not stay pushed. The
                // reference's capture never loses one.
                if let Some(h) = displaced.filter(|&h| Some(h) != hit_handle) {
                    button::edge(&mut model, h, ButtonState::on_mouse_up);
                }
                // The press stores the frame it went to as the capture `root+0x80`.
                model.mouse_capture = hit_handle;
                // That frame's own drag record, every other frame's kept (`0x48fc4d`).
                if let Some(h) = hit_handle {
                    cursor::arm_drag(&mut model, h, button, (x, y));
                }
                // A left press on a Slider grabs the thumb, or on the track seats the thumb under
                // the cursor first (the returned value jump).
                let jump = if button == "LeftButton" {
                    super::slider::begin_drag(&mut model, hit_handle, x, y)
                } else {
                    None
                };
                // A left press in a ColorSelect's wheel or value strip also jumps the colour to the
                // click point: its press handler calls its cursor handler.
                let color_jump = if button == "LeftButton" {
                    super::colorselect::begin_drag(&mut model, hit_handle, x, y)
                } else {
                    None
                };
                let click = hit_handle
                    .filter(|&h| button::wants_click(&model, h, button, false) && inside(&model, h))
                    .and(target_id);
                (click, None, jump, None, color_jump)
            } else {
                model.mouse_down_on.remove(button);
                // The release handler clears the capture only when no button is still held, so a
                // chorded release keeps it.
                if model.mouse_down_on.is_empty() {
                    model.mouse_capture = None;
                }
                if button == "LeftButton" {
                    super::slider::end_drag(&mut model);
                    super::colorselect::end_drag(&mut model);
                }
                // The frame's own record ends (`0x48fd03`); a started drag's frame is answered.
                let ended = hit_handle.filter(|&h| cursor::end_drag(&mut model, h, button));
                let started = ended.is_some();
                // A click needs the Button still PUSHED (`0x96fb60`) and the cursor inside it,
                // read before the release edge below un-pushes it.
                let click = if started {
                    None
                } else {
                    hit_handle
                        .filter(|&h| {
                            button::release_can_click(&model, h)
                                && inside(&model, h)
                                && button::wants_click(&model, h, button, true)
                        })
                        .and(target_id)
                };
                // The release edge, `SetButtonState(NORMAL)`, on the pressed frame wherever the
                // cursor is, skipped after a started drag, which already un-pressed it.
                if let (Some(h), false) = (hit_handle, started) {
                    button::edge(&mut model, h, ButtonState::on_mouse_up);
                }
                // The double click, on the release that qualified as a click: the reference's
                // mouse-up dispatcher fires `OnDoubleClick` instead of the second `OnClick`, only
                // for a frame with an `OnDoubleClick` script (`[+0x4d4] != 0`). What suppresses the
                // click suppresses it too.
                let target = click.and(hit_handle);
                let double = target.filter(|&h| {
                    model
                        .scripts
                        .get(&h)
                        .is_some_and(|s| s.contains("OnDoubleClick"))
                        && model
                            .last_click
                            .get(&h)
                            .is_some_and(|&t| now - t <= DOUBLE_CLICK_SECS)
                });
                if let Some(h) = double {
                    // A double clears the stamp, so clicks pair: four fast clicks are click,
                    // double, click, double.
                    model.last_click.remove(&h);
                } else if let Some(h) = target {
                    // A single stamps the detector whether or not an `OnClick` script is bound.
                    model.last_click.insert(h, now);
                }
                let double_id = double.and_then(|h| model.frame_to_id.get(&h).copied());
                let click = if double_id.is_some() { None } else { click };
                (click, ended, None, double_id, None)
            }
        };
        // A track press's value jump fires `OnValueChanged` first, outside the borrow.
        if let Some((id, value)) = slider_jump {
            if let Err(e) = event::fire_widget_handler(
                &self.lua,
                id,
                "OnValueChanged",
                vec![Value::Number(f64::from(value))],
            ) {
                self.push_error(e);
            }
        }
        if let Some((id, r, g, b)) = color_jump {
            if let Err(e) = super::colorselect::fire_by_id(&self.lua, id, r, g, b) {
                self.push_error(e);
            }
        }
        // ── `OnMouseUp` goes to the capture ─────────────────────────────────────────────────────
        //
        // The release handler reads only the capture `[mgr+0x80]`, never the hover frame, so a
        // press on A released over B fires `OnMouseUp` on A, and a press that captured nothing
        // fires nothing. A resize grip dragged out from under the cursor still gets its
        // `OnMouseUp`, so its resize ends.
        //
        // A started drag ends there instead: `OnDragStop` on the frame, `OnReceiveDrag` on the
        // mouse focus, and no `OnMouseUp` (`0x48fd14`, `0x48fd2c`, `0x48fd41`).
        let script = if down { "OnMouseDown" } else { "OnMouseUp" };
        if let Some(source) = drag_ended {
            self.fire_drag_stop(source);
            if let Some(id) = hit_id {
                if let Err(e) =
                    event::fire_widget_handler(&self.lua, id, "OnReceiveDrag", Vec::new())
                {
                    self.push_error(e);
                }
            }
        } else if let Some(id) = target_id {
            if let Err(e) = event::fire_widget_handler(&self.lua, id, script, vec![btn.clone()]) {
                self.push_error(e);
            }
        }
        // A release in a hyperlink span fires `OnHyperlinkClick(link, markup, button)` on the
        // owning frame, except after a started drag.
        if !down && links && drag_ended.is_none() {
            if let Some(id) = hit_id {
                if let Some((link, markup)) = self.link_span_at(id, x, y) {
                    let args = match (
                        self.lua.create_string(&link),
                        self.lua.create_string(&markup),
                    ) {
                        (Ok(l), Ok(m)) => {
                            vec![Value::String(l), Value::String(m), btn.clone()]
                        }
                        _ => Vec::new(),
                    };
                    if !args.is_empty() {
                        self.fire_link_script(id, "OnHyperlinkClick", args);
                    }
                }
            }
        }
        // A press of any button in an EditBox places the cursor, starts a selection drag and focuses
        // it whatever its `autoFocus`, before any `OnClick`; any release ends the drag.
        if down {
            if let Some(id) = target_id {
                editbox::click(&self.lua, id, x, y);
            }
        } else {
            editbox::drag_end(&self.lua);
        }
        if let Some(id) = click_id {
            // A disabled Button gets no click, not even a CheckButton's toggle.
            super::taint::with_hardware_event(&self.lua, || {
                button::input_click(&self.lua, id, button, down);
            });
        }
        // `OnDoubleClick(self, button)` in place of `OnClick`, with the same click sound: its firer
        // is the twin of `OnClick`'s and passes only the button name of the completing release.
        if let Some(id) = double_id {
            let mut fired = Ok(());
            super::taint::with_hardware_event(&self.lua, || {
                button::run_click(&self.lua, id, button, || {
                    fired = event::fire_widget_handler(&self.lua, id, "OnDoubleClick", vec![btn])
                        .map(drop);
                });
            });
            if let Err(e) = fired {
                self.push_error(e);
            }
        }
        // A world-frame capture is not the UI consuming the event: the reference runs its
        // `OnMouseDown` without consuming, then the `BUTTON1`/`BUTTON2` binding, the world click.
        target_id.is_some_and(|id| !self.is_world_frame(id))
    }

    /// Fire `OnDragStop` on a frame whose started drag ended; a frame that died since the press
    /// fires nothing.
    pub(super) fn fire_drag_stop(&mut self, source: crate::widget::FrameHandle) {
        let id = {
            let model = self.model_ref();
            model
                .arena
                .frame(source)
                .is_some()
                .then(|| model.frame_to_id.get(&source).copied())
                .flatten()
        };
        if let Some(id) = id {
            if let Err(e) = event::fire_widget_handler(&self.lua, id, "OnDragStop", Vec::new()) {
                self.push_error(e);
            }
        }
    }

    /// A wheel notch at `(x, y)`: fires `OnMouseWheel(self, delta)` on the frame that takes it, hover,
    /// capture and `EnableMouse` ignored. Returns whether the world frame took it with no script of
    /// its own, whose handler then runs the notch's binding (`0x4f5cce`, `0x4f5ce9`). `delta` passes
    /// through as given; the reference passes only its sign, `+1` or `-1`.
    pub fn mouse_wheel(&mut self, x: f32, y: f32, delta: f32) -> bool {
        let Some((id, scripted)) = self.wheel_taker(x, y) else {
            return false;
        };
        if !scripted {
            return true;
        }
        if let Err(e) = event::fire_widget_handler(
            &self.lua,
            id,
            "OnMouseWheel",
            vec![Value::Number(f64::from(delta))],
        ) {
            self.push_error(e);
        }
        false
    }
}

/// Point-in-rect in UI space (y-up), inclusive on all four edges, as the reference's probe tests
/// it.
pub(super) fn point_in_rect(r: Rect, x: f32, y: f32) -> bool {
    x >= r.left && x <= r.right && y >= r.bottom && y <= r.top
}

/// A frame's mouse rect (`0x48fa20`): its raw hit-rect insets times its effective scale, against
/// the resolved rect.
fn hit_rect(model: &Model, fh: FrameHandle, r: Rect) -> Rect {
    let scale = super::object::layout_methods::eff_scale(model, fh);
    inset_rect(r, model.arena.hit_rect_insets(fh).map(|v| v * scale))
}

/// `r` shrunk by `[left, right, top, bottom]` insets in root units (y-up); an over-shrunk rect
/// collapses to empty rather than inverting.
fn inset_rect(r: Rect, [left, right, top, bottom]: [f32; 4]) -> Rect {
    Rect {
        left: r.left + left,
        right: (r.right - right).max(r.left + left),
        top: r.top - top,
        bottom: (r.bottom + bottom).min(r.top - top),
    }
}

/// One step of the move's track walk: a drag record started on `fh`, at `place` in the walk, whose
/// handler runs before the walk goes on, or the walk's stop frame.
enum WalkStep {
    Fire {
        fh: FrameHandle,
        place: order::WalkPlace,
        id: u32,
        button: String,
    },
    Stop(Option<u32>),
}

/// A frame the walk reaches and its own hit test (`0x48f730`): in the mouse list, or over one of its
/// hyperlink spans, with the cursor in its hit rect and clip. The chat frame takes no mouse
/// (`[+0xcc] = 0`); the reference gives each span a mouse-enabled hyperlink-button child that routes
/// its scripts to the parent, so a chat window hits only over a link and drags by its tab, not its
/// body.
fn frame_hits(
    model: &Model,
    sources: &crate::widget::HandleMap<FrameHandle, Rect>,
    fh: FrameHandle,
    x: f32,
    y: f32,
) -> bool {
    (model.arena.is_mouse_enabled(fh) || link_span_hit(model, fh, x, y))
        && rect_hits(model, sources, fh, x, y)
}

/// The hit test alone (`0x48f730`): the laid-out rect (`0x48f736`) and the clip, never the mouse
/// flag.
pub(super) fn rect_hits(
    model: &Model,
    sources: &crate::widget::HandleMap<FrameHandle, Rect>,
    fh: FrameHandle,
    x: f32,
    y: f32,
) -> bool {
    model
        .resolved
        .get(&fh)
        .is_some_and(|r| point_in_rect(hit_rect(model, fh, *r), x, y))
        && effective_clip(model, sources, fh).is_none_or(|c| point_in_rect(c, x, y))
}
