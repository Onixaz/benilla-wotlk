use mlua::{Function, ObjectLike, Table};

use crate::framexml::Element;
use crate::widget::KeyboardChannel;

use super::{children_named, Loader};

impl Loader<'_> {
    /// `<Scripts>`: `SetScript` for each handler under its authoring template/file's taint
    /// (`0x48f400`, `0x48fef0`). Returns the `OnLoad` and its taint, which the caller fires
    /// bottom-up.
    pub(super) fn apply_scripts(
        &mut self,
        el: &Element,
        wrapper: &Table,
        dbg: &str,
    ) -> Option<(Function, u8)> {
        let mut onload = None;
        let mut scripts_iter = children_named(el, "Scripts").peekable();
        scripts_iter.peek()?;
        let Ok(h) = crate::script::object::frame_handle_of(self.lua(), wrapper) else {
            return None;
        };
        // The owner's name only words the unknown-function warning; the chunk is `*:<Handler>`.
        let owner = self
            .model()
            .arena
            .frame(h)
            .and_then(|f| f.name.clone())
            .unwrap_or_else(|| "<unnamed>".to_string());
        for scripts in scripts_iter {
            for handler in &scripts.children {
                let name = handler.tag.clone();
                let handler_taint = handler.taint;
                // An empty body clears the handler to nil, but a whitespace one is an empty
                // function: `SetScript` tests only NULL and the first byte, and nothing trims the
                // body. The stock blanks (`BuffFrame.xml:101`) are whitespace, so their `GetScript`
                // answers a function.
                let cleared = handler.body.is_empty();
                let func = if let Some(global) = self.function_attribute(handler) {
                    self.named_handler(&global, &name, &owner)
                } else if cleared {
                    None
                } else {
                    match crate::script::taint::run_as(handler_taint, || {
                        self.compile_handler(handler, &name, dbg)
                    }) {
                        Some(f) => Some(f),
                        None => continue,
                    }
                };
                let kind = match crate::script::object::events_regions::script_kind_or_raise(
                    self.lua(),
                    wrapper,
                    &name,
                ) {
                    Ok(k) => k,
                    Err(e) => {
                        self.warn_once(
                            &format!("script:{name}"),
                            format!("{dbg}: SetScript(\"{name}\") unsupported in v1: {e}"),
                        );
                        continue;
                    }
                };
                if let Err(e) = crate::script::taint::run_as(handler_taint, || {
                    crate::script::object::events_regions::set_script(
                        self.lua(),
                        wrapper,
                        kind,
                        func.clone(),
                    )
                }) {
                    self.warn_once(
                        &format!("script:{name}"),
                        format!("{dbg}: SetScript(\"{name}\") unsupported in v1: {e}"),
                    );
                    continue;
                }
                // After each `SetScript` the XML walker enables the handler's input kind: these
                // five arm the mouse (`OnDragStop` and `OnReceiveDrag` do not), `OnMouseWheel` the
                // wheel (kind 3). The Lua `SetScript` never does.
                const MOUSE_KIND: [&str; 5] = [
                    "OnEnter",
                    "OnLeave",
                    "OnMouseDown",
                    "OnMouseUp",
                    "OnDragStart",
                ];
                if MOUSE_KIND.iter().any(|k| name.eq_ignore_ascii_case(k)) {
                    match crate::script::taint::gate(self.lua(), wrapper) {
                        Ok(true) => crate::script::event::set_mouse_enabled(self.lua(), h, true),
                        Ok(false) => {}
                        Err(e) => self.report_error(format!("{dbg}: EnableMouse: {e}"), &e),
                    }
                }
                if name.eq_ignore_ascii_case("OnMouseWheel") {
                    match crate::script::taint::gate(self.lua(), wrapper) {
                        Ok(true) => self.model().arena.set_mouse_wheel_enabled(h, true),
                        Ok(false) => {}
                        Err(e) => self.report_error(format!("{dbg}: EnableMouseWheel: {e}"), &e),
                    }
                }
                // XML enables only the handler's event (`0x4900d7`, `0x490130`).
                let channel = if name.eq_ignore_ascii_case("OnChar") {
                    Some(KeyboardChannel::Char)
                } else if name.eq_ignore_ascii_case("OnKeyDown")
                    || name.eq_ignore_ascii_case("OnKeyUp")
                {
                    Some(KeyboardChannel::KeyDown)
                } else {
                    None
                };
                if let Some(channel) = channel {
                    match crate::script::taint::gate(self.lua(), wrapper) {
                        Ok(true) => self.model().arena.set_keyboard_channel(h, channel, true),
                        Ok(false) => {}
                        Err(e) => self.report_error(format!("{dbg}: EnableKeyboard: {e}"), &e),
                    }
                }
                if name.eq_ignore_ascii_case("OnLoad") {
                    // A cleared `OnLoad` also unsets a template's, or the caller would fire it.
                    onload = func.map(|f| (f, handler_taint));
                }
            }
        }
        onload
    }

    /// The non-empty `function=` of a handler element, on a target whose loader reads it.
    fn function_attribute(&self, handler: &Element) -> Option<String> {
        handler
            .attr("function")
            .filter(|f| !f.is_empty())
            .map(str::to_string)
    }

    /// 3.3.5a's `function="Name"` (`0x490009`): `_G[Name]`, read raw (`0x84e600`) once at load,
    /// is the handler and the body is unused. A nil logs `"Frame %s: Unknown function %s in
    /// element %s"` (`0x9eb7f0`) and clears the handler. Deviation: a non-function value, which
    /// the reference keeps until a call fails, is logged the same way and cleared.
    pub(super) fn named_handler(
        &mut self,
        global: &str,
        name: &str,
        owner: &str,
    ) -> Option<Function> {
        match self.lua().globals().raw_get::<mlua::Value>(global) {
            Ok(mlua::Value::Function(f)) => Some(f),
            _ => {
                self.report.warnings.push(format!(
                    "Frame {owner}: Unknown function {global} in element {name}"
                ));
                None
            }
        }
    }

    /// Compile a handler body as `LoadXML_Scripts` (`0x48fef0`) does: formatted into `return
    /// function(<params>) %s end` ([`crate::script::event::script_parameters`]), the body on the
    /// first line so its line numbers hold, the chunk named `*:<Handler>` (`0x9eb83c`), and
    /// compiled once: the reference caches the function on the XML node and every instance of a
    /// template shares it. Keyed here by handler and body, as an expanded template clones its
    /// nodes. A `function=` replaces the body before this is reached ([`Self::named_handler`]).
    pub(super) fn compile_handler(
        &mut self,
        handler: &Element,
        name: &str,
        dbg: &str,
    ) -> Option<Function> {
        // The raw body, never trimmed: a whitespace body is a real empty chunk (`apply_scripts`).
        let body = handler.body.as_str();
        if body.is_empty() {
            return None;
        }
        let cache = self.handler_cache();
        let key = format!("{}\0{name}\0{body}", handler.taint);
        if let Some(f) = cache
            .as_ref()
            .and_then(|c| c.raw_get::<Option<Function>>(key.as_str()).ok().flatten())
        {
            return Some(f);
        }
        let params = crate::script::event::script_parameters(name);
        let source = format!("return function({params}) {body} end");
        let compiled = self
            .lua()
            .load(source.as_str())
            .set_name(format!("*:{name}"))
            .set_mode(mlua::ChunkMode::Text)
            .into_function()
            .and_then(|chunk| chunk.call::<Function>(()));
        match compiled {
            Ok(f) => {
                if let Some(c) = cache {
                    let _ = c.raw_set(key, f.clone());
                }
                Some(f)
            }
            Err(e) => {
                self.report
                    .errors
                    .push(format!("{dbg}: compiling <{name}>: {e}"));
                None
            }
        }
    }

    /// The VM's compiled XML handlers, by handler and body.
    fn handler_cache(&self) -> Option<Table> {
        const KEY: &str = "benilla.xml_handlers";
        let lua = self.lua();
        if let Ok(t) = lua.named_registry_value::<Table>(KEY) {
            return Some(t);
        }
        let t = lua.create_table().ok()?;
        lua.set_named_registry_value(KEY, &t).ok()?;
        Some(t)
    }

    /// Fire a captured `OnLoad` under its authoring taint and the event path's convention (`this`
    /// set and restored); an error is recorded, never propagated.
    pub(super) fn fire_onload(&mut self, wrapper: &Table, func: &Function, taint: u8, dbg: &str) {
        if let Err(e) = crate::script::taint::run_as(taint, || self.invoke_handler(wrapper, func)) {
            self.report_dispatched_error(format!("{dbg}: OnLoad: {e}"));
        }
    }

    /// The post-load pass (`0x49058b`) runs `OnShow` after `OnLoad` for a frame visible at the end
    /// of its load, even one a `<Frames>` child's `OnLoad` has already shown (`0x4902d0`).
    pub(super) fn fire_onshow_after_load(&mut self, h: crate::widget::FrameHandle, dbg: &str) {
        let id = {
            let mut model = self.model();
            if !model.arena.is_visible(h) {
                return;
            }
            model.frame_id(h)
        };
        if let Err(e) =
            crate::script::event::fire_widget_handler(self.lua(), id, "OnShow", Vec::new())
        {
            self.report_dispatched_error(format!("{dbg}: OnShow: {e}"));
        }
    }

    /// Call a frame-wrapper method, recording (not propagating) any error.
    pub(super) fn call(
        &mut self,
        wrapper: &Table,
        method: &str,
        args: impl mlua::IntoLuaMulti,
        dbg: &str,
    ) {
        if let Err(e) = wrapper.call_method::<()>(method, args) {
            self.report_error(format!("{dbg}: {method}: {e}"), &e);
        }
    }

    /// Call a region-wrapper method, recording (not propagating) any error.
    pub(super) fn call_region(
        &mut self,
        region: &Table,
        method: &str,
        args: impl mlua::IntoLuaMulti,
        dbg: &str,
    ) {
        if let Err(e) = region.call_method::<()>(method, args) {
            self.report
                .errors
                .push(format!("{dbg}: region {method}: {e}"));
        }
    }
}
