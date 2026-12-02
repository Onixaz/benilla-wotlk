//! `Screenshot()`, the engine verb behind the print-screen key: the `SCREENSHOT` binding calls
//! `TakeScreenshot()` (`WorldFrame.lua:46`), which hides the status text and calls this. It
//! stores the capture's request inside the call (`0x5150e0` -> `0x4a8550`) and returns nothing;
//! the outcome arrives later as `SCREENSHOT_SUCCEEDED` or `SCREENSHOT_FAILED`, so the "Screen
//! Captured" message never lands in the capture.

use mlua::Lua;

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    lua.globals().set(
        "Screenshot",
        lua.create_function(|lua, _: mlua::MultiValue| {
            super::calls::make(lua, super::ScriptCall::Screenshot);
            Ok(())
        })?,
    )?;
    Ok(())
}

impl super::UiScript {
    /// `Screenshot()` calls made with no host state lent to store them, each one capture.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_screenshot_asks(&mut self) -> u32 {
        self.take_calls_where(|c| matches!(c, super::ScriptCall::Screenshot).then_some(()))
            .len() as u32
    }
}
