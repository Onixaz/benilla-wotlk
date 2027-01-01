//! `UIParent`'s scale from the `uiScale` and `useUiScale` rows: their callbacks write it inside the
//! set (`0x518b60`, `0x5237e0`), a script's and the engine's own alike, and the host's tick writes
//! it for a new window size.

use super::{sstr_to_int, Model, ModelCell, UiScript};

/// The scale on a window `width` × `height` px. With `useUiScale` on it is `uiScale`, floored at
/// 0.64 (`0x513240`); off, `768 / height` above 768 px tall and 1.0 at or below, held to [0.9, 1.0]
/// (`0x51fb80`). Both cap it at `aspect × 0.75` on a window narrower than 4:3, so the UI's
/// 1024-unit width still fits. `env` (`$WOW_UI_SCALE`) outranks both rows.
pub fn resolve_ui_scale(
    env: Option<f32>,
    use_ui_scale: bool,
    ui_scale: f32,
    width: f32,
    height: f32,
) -> f32 {
    if let Some(env) = env {
        return env;
    }
    let aspect = if height > 0.0 {
        width / height
    } else {
        4.0 / 3.0
    };
    let narrow = |scale: f32| {
        if aspect * 3.0 < 4.0 && aspect * 0.75 <= scale {
            aspect * 0.75
        } else {
            scale
        }
    };
    if use_ui_scale {
        narrow(ui_scale).max(0.64)
    } else {
        let scale = if height > 768.0 { 768.0 / height } else { 1.0 };
        narrow(scale).max(0.9).max(0.64)
    }
}

/// The two rows' change callbacks, run ahead of the store on every set, the value unchanged or
/// not. `uiScale`'s does nothing while `useUiScale` is off (`0x518b6c`); `useUiScale`'s takes
/// `uiScale`'s stored value when turned on and the screen-size scale when turned off (`0x5237ef`).
pub(super) fn cvar_callback(lua: &mlua::Lua, name: &str, value: &str) {
    let switched = name.eq_ignore_ascii_case("useUiScale");
    if !switched && !name.eq_ignore_ascii_case("uiScale") {
        return;
    }
    // A value the host's table refuses moves no row, so it moves no scale.
    let Ok(number) = value.trim().parse::<f32>() else {
        return;
    };
    let scale = {
        let model = lua.app_data_ref::<ModelCell>().expect("model app_data set");
        let (Some(switch), Some(row)) = (model.cvars.get("useuiscale"), model.cvars.get("uiscale"))
        else {
            return;
        };
        let (on, ui_scale) = if switched {
            let stored = row.value.trim().parse().unwrap_or(0.0);
            (sstr_to_int(value) != 0, stored)
        } else if sstr_to_int(&switch.value) != 0 {
            (true, number)
        } else {
            return;
        };
        let (width, height) = window_px(&model);
        resolve_ui_scale(model.ui_scale_env, on, ui_scale, width, height)
    };
    UiScript::in_call(lua).write_ui_scale(scale);
}

/// The window's size in px; the root's own where no host has said.
fn window_px(model: &Model) -> (f32, f32) {
    model.ui_scale_window.unwrap_or((
        model.screen.right - model.screen.left,
        model.screen.top - model.screen.bottom,
    ))
}

impl UiScript {
    /// What the two rows' callbacks resolve the scale from beside the rows: the window's size in
    /// px and `$WOW_UI_SCALE`.
    pub fn set_ui_scale_inputs(&mut self, width: f32, height: f32, env: Option<f32>) {
        set_field!(self, ui_scale_window, Some((width, height)));
        set_field!(self, ui_scale_env, env);
    }

    /// The host's write of a resolved scale: nothing while it is the one last written, so an
    /// addon's own `UIParent:SetScale` stands until the window or a row moves it. `true` when it
    /// wrote.
    pub fn set_ui_scale(&mut self, scale: f32) -> bool {
        if self.model_ref().ui_scale == Some(scale) {
            return false;
        }
        self.write_ui_scale(scale)
    }

    /// Make `scale` `UIParent`'s own, update the layout, then fire `UPDATE_FLOATING_CHAT_WINDOWS`
    /// for the chat frames that place themselves by the screen size (`0x513240`: the write
    /// `0x48f580`, forced, the layout `0x4898b0`, the event). `false` with no `UIParent` yet, as the
    /// reference skips all three until the FrameXML load has found one.
    fn write_ui_scale(&mut self, scale: f32) -> bool {
        let Some(h) = self.model_ref().arena.lookup("UIParent") else {
            return false;
        };
        let mut model = self.model_mut();
        model.ui_scale = Some(scale);
        model.set_frame_scale(h, scale);
        drop(model);
        // Every drawn size moved, so every text metric on the new raster is owed again.
        self.invalidate_text_measures();
        self.resolve();
        self.fire_event("UPDATE_FLOATING_CHAT_WINDOWS", vec![]);
        true
    }
}
