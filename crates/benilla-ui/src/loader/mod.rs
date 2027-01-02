//! The FrameXML loader: builds live frames from a parsed document ([`crate::framexml`]) by driving
//! the Lua object model ([`crate::script`]) as an addon does, never the arena directly.
//!
//! The caller's `files` provider supplies bytes, so the loader does no IO; a `<Script file=>`
//! chunk reaches Lua as the bytes on disk, as `luaL_loadbuffer` receives them. The loader joins a
//! relative path to its file's directory ([`join_ref`]); the provider decides what it may reach.
//!
//! Lua handles are never accumulated breadth-wise (MAXCSTACK): a frame's wrapper and `OnLoad`
//! live only across its own subtree build, and everything durable lives Lua-side.

use std::collections::{HashMap, HashSet};

use mlua::{Function, ObjectLike, Table, Value};

use crate::framexml::{self, Element, ParsedDocument, ScriptRef, TopLevel};
use crate::script::{FontObject, JustifyH, JustifyV, Outline, UiScript};
use crate::status;

mod anims;
mod backdrop;
mod geometry;
mod regions;
mod scripts;
mod widgets;

/// The outcome of a [`load`]; nothing aborts a load, as the reference logs and continues.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadReport {
    /// Issues that dropped nothing, and the document layer's parse warnings. An unknown frame type
    /// drops its node yet lands here: the reference logs it and goes on.
    pub warnings: Vec<String>,
    /// Failures the reference raises on: a handler that fails to compile, a method call that
    /// errors, a malformed included document.
    pub errors: Vec<String>,
    /// Each of [`Self::errors`]'s bare Lua message when not already dispatched synchronously by
    /// `protected_call` (`None` when already dispatched).
    pub bare_errors: Vec<Option<String>>,
    /// `<Include file=>` and `<Script file=>` paths the provider lacks. The reference logs
    /// `"Couldn't open %s"` or `"Error loading %s"` and goes on; kept apart from `warnings` so a
    /// load that resolved nothing is not clean.
    pub missing_files: Vec<String>,
    /// Frame instances `CreateFrame` built.
    pub frames: usize,
    /// Trace lines, only while `FrameXML_Debug` is on: the reference's flag boots 0 and its loader
    /// traces gate on `flag > 0`. A trace is severity 0, not a warning.
    pub traces: Vec<String>,
    /// The document's own load status, the lines reports into its record for `Logs\FrameXML.log`:
    /// the traces, each `<Include>` or `<Script file=>` that did not open or parse, and each
    /// included document's own record under its banner. The caller closes it under the document's
    /// banner ([`crate::status::Status::close_into`]).
    pub status: crate::status::Status,
}

/// Materialize a parsed FrameXML document into live frames in `script`, in document order. `files`
/// returns a path's bytes; a `None` is a [`LoadReport::missing_files`] row.
pub fn load(
    script: &UiScript,
    doc: &ParsedDocument,
    files: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> LoadReport {
    load_in(script, doc, "", files)
}

/// [`load`] for a document at `path` in the provider's path space (`/`-separated, `""` for none),
/// which its relative references resolve against and its inline `<Script>` chunks are named after.
pub fn load_in(
    script: &UiScript,
    doc: &ParsedDocument,
    path: &str,
    files: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> LoadReport {
    load_into(script.lua(), doc, path, files)
}

/// [`load_in`] for a real addon, passing `(addon_name, addon_table)` to every `<Script file=>`
/// and `<Include>` `.lua` chunk (`0x5f8200`, `0x813ee0`, `0x818ed8`). Inline `<Script>` bodies
/// keep no varargs.
pub fn load_in_addon(
    script: &UiScript,
    doc: &ParsedDocument,
    path: &str,
    files: &dyn Fn(&str) -> Option<Vec<u8>>,
    addon_name: &str,
    addon_table: &Table,
) -> LoadReport {
    load_into_under_inner(
        script.lua(),
        doc,
        path,
        files,
        "",
        Some((addon_name, addon_table)),
    )
}

/// [`load_in`] on the VM directly, for a Lua binding (`LoadAddOn`), which holds only `&Lua`.
pub fn load_into(
    lua: &mlua::Lua,
    doc: &ParsedDocument,
    path: &str,
    files: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> LoadReport {
    load_into_under(lua, doc, path, files, "")
}

/// [`load_into`] for a provider whose path space sits under `status_root` in the install's, so
/// the status lines name the install path (`LoadAddOn` reads under `Interface\AddOns\`).
pub fn load_into_under(
    lua: &mlua::Lua,
    doc: &ParsedDocument,
    path: &str,
    files: &dyn Fn(&str) -> Option<Vec<u8>>,
    status_root: &str,
) -> LoadReport {
    load_into_under_inner(lua, doc, path, files, status_root, None)
}

/// [`load_into_under`] for a real addon, passing `(addon_name, addon_table)` to every file chunk
/// (`0x5f8200`, `0x818ed8`).
pub fn load_into_under_addon(
    lua: &mlua::Lua,
    doc: &ParsedDocument,
    path: &str,
    files: &dyn Fn(&str) -> Option<Vec<u8>>,
    status_root: &str,
    addon_name: &str,
    addon_table: &Table,
) -> LoadReport {
    load_into_under_inner(
        lua,
        doc,
        path,
        files,
        status_root,
        Some((addon_name, addon_table)),
    )
}

fn load_into_under_inner(
    lua: &mlua::Lua,
    doc: &ParsedDocument,
    path: &str,
    files: &dyn Fn(&str) -> Option<Vec<u8>>,
    status_root: &str,
    addon: Option<(&str, &Table)>,
) -> LoadReport {
    let mut loader = Loader {
        lua,
        files,
        path: path.to_string(),
        status_root,
        addon,
        report: LoadReport::default(),
        warned: HashSet::new(),
        deferred_anchors: Vec::new(),
    };
    loader.report.warnings.extend(doc.warnings.iter().cloned());
    loader.load_doc(doc);
    loader.report
}

/// What a runtime template application reports: its warnings, and its errors, each the decorated
/// text and the bare Lua message.
#[derive(Debug, Default)]
pub struct TemplateReport {
    /// The loader's warnings.
    pub warnings: Vec<String>,
    /// `(decorated, bare)`: `None` when `protected_call` already dispatched to the error handler.
    pub errors: Vec<(String, Option<String>)>,
}

impl TemplateReport {
    fn of(report: LoadReport) -> Self {
        Self {
            warnings: report.warnings,
            errors: report.errors.into_iter().zip(report.bare_errors).collect(),
        }
    }

    /// Hand the report to the VM's retained channels: warnings to the host, errors through the
    /// host drain and (for undispatched ones) the Lua error handler.
    pub(crate) fn publish(self, lua: &mlua::Lua) {
        if self.warnings.is_empty() && self.errors.is_empty() {
            return;
        }
        let mut model = crate::script::model_mut_of(lua);
        for w in self.warnings {
            model.record_warning(w);
        }
        for (host, bare) in self.errors {
            match bare {
                Some(bare) => model.record_script_error(host, bare),
                None => model.record_host_error(host),
            }
        }
    }
}

/// Apply a template to an existing frame, `CreateFrame`'s fourth argument. Returns the warnings,
/// then the errors. The frame always survives: an unknown name leaves it bare, as in the
/// reference, and only virtual elements are registered. The frame's own name is the `$parent`
/// base (`MyButton` makes `$parentText` `MyButtonText`). Runs inside the `CreateFrame` binding, so
/// it enters at [`Loader::decorate`]: [`Loader::materialize`] would recurse.
pub fn apply_template(
    lua: &mlua::Lua,
    wrapper: &Table,
    kind: &str,
    template: &str,
) -> TemplateReport {
    let template = template.trim();
    if template.is_empty() {
        return TemplateReport::default();
    }
    // A template never reads a file: `<Include>` and `<Script file=>` are top-level only.
    let no_files = |_: &str| -> Option<Vec<u8>> { None };
    let mut loader = Loader {
        lua,
        files: &no_files,
        path: String::new(),
        status_root: "",
        addon: None,
        report: LoadReport::default(),
        warned: HashSet::new(),
        deferred_anchors: Vec::new(),
    };

    let (own_name, parent_name) = loader.frame_names(wrapper);
    let self_name = own_name.clone().unwrap_or_else(|| parent_name.clone());
    let dbg = format!(
        "CreateFrame(\"{kind}\", \"{}\", inherits=\"{template}\")",
        own_name.as_deref().unwrap_or("<unnamed>")
    );

    // Diagnostic only: `expand` does not say what kind a template was declared as. A tag of a class
    // the created kind derives from (`IsObjectType`'s chain) applies whole.
    let chain = crate::script::frame_kind_from_tag(kind).map_or(&[][..], |k| k.type_chain());
    let mut notes = Vec::new();
    let mut any_resolved = false;
    {
        let model = loader.model();
        let templates = model.framexml_templates.borrow();
        // Looked up as `framexml::expand` looks it up (exact, then case-folded); keep them in step.
        for name in framexml::inherit_names(template) {
            let Some(el) = templates.get(name).or_else(|| {
                templates
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
                    .map(|(_, v)| v)
            }) else {
                continue;
            };
            any_resolved = true;
            let tag = &el.tag;
            if tag.eq_ignore_ascii_case("Texture") || tag.eq_ignore_ascii_case("FontString") {
                notes.push(format!(
                    "{dbg}: '{name}' is a <{tag}> REGION template, not a frame template; its \
                     frame-shaped content still applies, its region-only content cannot"
                ));
            } else if !tag.eq_ignore_ascii_case(kind)
                && !chain.iter().any(|t| tag.eq_ignore_ascii_case(t))
            {
                notes.push(format!(
                    "{dbg}: '{name}' is a <{tag}>, but a {kind} was created; the frame keeps the \
                     kind CreateFrame was given, so the <{tag}>-only parts of the template do not \
                     apply"
                ));
            }
        }
    }
    if !any_resolved {
        notes.push(format!(
            "{dbg}: no template of that name is registered — the frame exists and is usable, but \
             it is bare (only a `virtual=\"true\"` element is ever registered as a template)"
        ));
    }
    loader.report.warnings.extend(notes);

    // The XML `inherits=` expansion, cached by `(kind, template)` so repeated `CreateFrame`
    // instances of one template reuse a single `Arc<Element>`; its warnings get the `CreateFrame`
    // call as a prefix.
    let first = loader.report.warnings.len();
    let expanded = loader.expand_inherits_cached(kind, template);
    for w in &mut loader.report.warnings[first..] {
        *w = format!("{dbg}: {w}");
    }

    loader.decorate(&expanded, wrapper, &self_name, &parent_name, &dbg);

    TemplateReport::of(loader.report)
}

/// Apply a `<Texture>` or `<FontString>` template to a region `CreateTexture` or `CreateFontString`
/// just made (`0x773c40`): the template node's XML load on the new region, `$parent` its owner's
/// name. Returns the warnings, then the errors.
pub fn apply_region_template(
    lua: &mlua::Lua,
    region: &Table,
    tag: &str,
    template: &str,
) -> TemplateReport {
    let no_files = |_: &str| -> Option<Vec<u8>> { None };
    let mut loader = Loader {
        lua,
        files: &no_files,
        path: String::new(),
        status_root: "",
        addon: None,
        report: LoadReport::default(),
        warned: HashSet::new(),
        deferred_anchors: Vec::new(),
    };
    let (own_name, parent_name) = loader.frame_names(region);
    let dbg = format!(
        "Create{tag}(\"{}\", inherits=\"{template}\")",
        own_name.as_deref().unwrap_or("<unnamed>")
    );
    let expanded = loader.expand_inherits_cached(tag, template.trim());
    let anim_base = own_name.unwrap_or_else(|| parent_name.clone());
    loader.load_region(&expanded, region, &anim_base, &parent_name, &dbg);
    TemplateReport::of(loader.report)
}

/// Join a FrameXML reference to its file's directory, lexically: `\` and `/` both separate, `..`
/// walks up. A `..` above the root is kept, not clamped, so the provider can refuse the escape.
pub fn join_ref(base: &str, path: &str) -> String {
    let path = path.replace('\\', "/");
    let combined = if path.starts_with('/') || base.is_empty() {
        path.trim_start_matches('/').to_string()
    } else {
        format!("{base}/{path}")
    };
    let mut out: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => match out.last() {
                Some(&"..") | None => out.push(".."),
                _ => {
                    out.pop();
                }
            },
            s => out.push(s),
        }
    }
    out.join("/")
}

/// A model widget kind, whose XML load reads `scale=` as the model's scale; `ModelFFX` shares it
/// (its second vtable's slot 2).
pub(super) fn model_kind_tag(tag: &str) -> bool {
    crate::script::frame_kind_from_tag(tag).is_some_and(crate::widget::FrameKind::is_model)
}

impl Loader<'_> {
    /// A provider path as a status line names it: under [`Loader::status_root`], `\`-separated.
    fn status_path(&self, path: &str) -> String {
        status::install_path(&format!("{}{path}", self.status_root))
    }

    /// `FrameXML_Debug` above 0, read where the reference reads it, at each close.
    fn debug(&self) -> bool {
        self.model().framexml_debug.get() > 0
    }
}

/// The directory part of a provider path, `""` for a bare name.
fn dir_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(i) => &path[..i],
        None => "",
    }
}

struct Loader<'a> {
    /// The VM, not a `UiScript`: a Lua binding such as `LoadAddOn` holds only `&Lua`, and loads
    /// an addon synchronously from inside the binding, as the reference does.
    pub(super) lua: &'a mlua::Lua,
    pub(super) files: &'a dyn Fn(&str) -> Option<Vec<u8>>,
    /// The current document's path: its directory resolves relative references, the whole path
    /// names inline `<Script>` chunks. Swapped for each nested include and restored after.
    pub(super) path: String,
    /// What the provider's path space sits under in the install's, for the status lines.
    pub(super) status_root: &'a str,
    /// `(addon_name, addon_table)` passed to file chunks (`0x818ed8`); `None` for FrameXML/GlueXML.
    pub(super) addon: Option<(&'a str, &'a Table)>,
    // The template and font registries live on the `Model` and persist across loads: the
    // reference's template table is global, so `MerchantFrame.xml` inherits a template
    // `CharacterFrameTemplates.xml` registered. Fonts are their own namespace, stored flattened.
    pub(super) report: LoadReport,
    /// Warn-once keys.
    pub(super) warned: HashSet<String>,
    /// Anchors whose named `relativeTo` did not exist yet, applied once the enclosing frame's
    /// subtree is built: the reference resolves anchors at layout, this loader at `SetPoint`, so a
    /// target built later waits here (`ClassTrainerFrameTemplates.xml:67` hangs the label off the
    /// highlight). Each `decorate` drains its own.
    pub(super) deferred_anchors: Vec<DeferredAnchor>,
}

/// One `SetPoint` held until its target exists.
pub(super) struct DeferredAnchor {
    pub(super) wrapper: Table,
    /// A region wrapper (`call_region`) rather than a frame's (`call`).
    pub(super) region: bool,
    pub(super) args: (String, Option<String>, String, f32, f32),
    pub(super) dbg: String,
}

impl Loader<'_> {
    /// Record a Lua failure: `text` the decorated line, the error's own bare message beside it.
    pub(super) fn report_error(&mut self, text: String, e: &mlua::Error) {
        self.report.errors.push(text);
        self.report
            .bare_errors
            .push(Some(crate::script::lua_message(e)));
    }

    /// Record a Lua failure whose `protected_call` already invoked the error handler synchronously.
    pub(super) fn report_dispatched_error(&mut self, text: String) {
        self.report.errors.push(text);
        self.report.bare_errors.push(None);
    }

    pub(super) fn lua(&self) -> &mlua::Lua {
        self.lua
    }

    /// The current document's directory, which its relative references resolve against.
    fn base(&self) -> &str {
        dir_of(&self.path)
    }

    /// Run a file chunk (bytes, as on disk) in the one global state, named after its path, with the
    /// addon's `(name, table)` varargs when loading an addon (`0x818ed8`). The name matters:
    /// unnamed, mlua's `#[track_caller]` `load` names it after this Rust line.
    fn run(&self, chunk: &[u8], path: &str) -> mlua::Result<()> {
        // The reference's file chunk name, `"@%s"` (a file name to `luaO_chunkid`), with `\`
        // separators as in `crate::script::addon_chunk_name`.
        let name = format!("@{}", path.replace('/', "\\"));
        let loaded = self
            .lua
            .load(chunk)
            .set_name(&name)
            .set_mode(mlua::ChunkMode::Text);
        match self.addon {
            Some((addon_name, addon_table)) => loaded.call::<()>((addon_name, addon_table.clone())),
            None => loaded.exec(),
        }
    }

    /// Run a chunk under a complete chunk name, for a producer whose name is not a path.
    fn run_named(&self, chunk: &[u8], name: &str) -> mlua::Result<()> {
        self.lua
            .load(chunk)
            .set_name(name)
            .set_mode(mlua::ChunkMode::Text)
            .exec()
    }

    fn model(&self) -> crate::script::ModelGuard<'_> {
        crate::script::model_mut_of(self.lua)
    }

    /// Run a widget handler with the client's calling convention, from `&Lua`.
    pub(super) fn invoke_handler(
        &self,
        wrapper: &mlua::Table,
        func: &mlua::Function,
    ) -> mlua::Result<()> {
        crate::script::event::invoke_with_globals(self.lua, wrapper.clone(), func, None, Vec::new())
    }

    pub(super) fn warn_once(&mut self, key: &str, msg: impl Into<String>) {
        if self.warned.insert(key.to_string()) {
            self.report.warnings.push(msg.into());
        }
    }

    /// Resolve `text=` as a global-string key, so `GlobalStrings.lua` must run before any XML. A
    /// miss comes back empty and all three `text=` readers then show the raw value. The warning on
    /// a key-shaped miss is benilla's own.
    pub(super) fn resolve_text(&mut self, raw: &str, dbg: &str) -> String {
        if let Ok(s) = self.lua().globals().get::<String>(raw) {
            return s;
        }
        if is_global_string_key(raw) {
            self.warn_once(
                &format!("gs:{raw}"),
                format!(
                    "{dbg}: text=\"{raw}\" is shaped like a GlobalStrings key but no such string \
                     global exists — showing the key"
                ),
            );
        }
        raw.to_string()
    }

    /// Walk one document's top-level items in order.
    pub(super) fn load_doc(&mut self, doc: &ParsedDocument) {
        for item in &doc.items {
            match item {
                TopLevel::Include(path) => self.do_include(path),
                // Deviation: a `<Script file=>` value with a separator joins the including
                // document's directory, like a bare name. The reference uses it verbatim against
                // the install directory, the root scans from Storm's base path (the basename retry
                // is off), where a stock install has no such file, so joining breaks nothing.
                TopLevel::Script(ScriptRef::File(path)) => {
                    let joined = join_ref(self.base(), path);
                    match (self.files)(&joined) {
                        Some(bytes) => {
                            if let Err(e) = self.run(crate::source::chunk(&bytes), &joined) {
                                self.report_error(format!("<Script file=\"{path}\">: {e}"), &e);
                            }
                        }
                        None => {
                            // The chunk arm, whatever the extension.
                            let line = status::missing(&self.status_path(&joined), true);
                            self.report.status.report(status::FAILURE, line);
                            self.report.missing_files.push(format!(
                                "<Script file=\"{path}\">: no provider hit for \"{joined}\"; \
                                 every handler in it is missing"
                            ))
                        }
                    }
                }
                TopLevel::Script(ScriptRef::Inline { body, line }) => {
                    // Deviation: padded to the block's line, so a raise reports a line a reader can
                    // find in the file; the reference counts from the body's first line.
                    let mut chunk = "\n".repeat(line.saturating_sub(1) as usize).into_bytes();
                    chunk.extend_from_slice(body.as_bytes());
                    // The reference names an inline body `"%s:<Scripts>"` over the document's path
                    // with no `@`, so a raise reads
                    // `[string "Interface\FrameXML\Foo.xml:<Scripts>"]`, not a file path.
                    let name = format!("{}:<Scripts>", self.path.replace('/', "\\"));
                    if let Err(e) = self.run_named(&chunk, &name) {
                        self.report_error(format!("inline <Script>: {e}"), &e);
                    }
                }
                TopLevel::Font(el) => self.do_font(el),
                TopLevel::Template(el) => {
                    // Registered raw with the current file's taint (`0x813be0` stores `0xd4139c`);
                    // `expand` resolves its own `inherits` at instantiation while each inherited
                    // `<Scripts>` handler retains its authoring template's taint (`0x48f400`).
                    if let Some(name) = el.name() {
                        let taint = crate::script::taint::running();
                        let mut stamped = el.clone();
                        if taint != 0 {
                            stamped.stamp_taint(taint);
                        }
                        let model = self.model();
                        model
                            .framexml_templates
                            .borrow_mut()
                            .insert(name.to_string(), stamped);
                        model.framexml_expanded_cache.borrow_mut().clear();
                    }
                }
                TopLevel::Instance(el) => {
                    let taint = crate::script::taint::running();
                    if taint != 0 {
                        let mut stamped = el.clone();
                        stamped.stamp_taint(taint);
                        let expanded = self.expand(&stamped);
                        self.materialize(&expanded, None, framexml::DEFAULT_PARENT_NAME);
                    } else {
                        let expanded = self.expand(el);
                        self.materialize(&expanded, None, framexml::DEFAULT_PARENT_NAME);
                    }
                }
            }
        }
    }

    pub(super) fn do_include(&mut self, path: &str) {
        let joined = join_ref(self.base(), path);
        let Some(bytes) = (self.files)(&joined) else {
            // Reported into this document's record, before the included one has its own.
            let line = status::missing(&self.status_path(&joined), status::runs_as_lua(&joined));
            self.report.status.report(status::FAILURE, line);
            self.report.missing_files.push(format!(
                "<Include file=\"{path}\">: no provider hit for \"{joined}\"; the whole \
                 document it names is missing"
            ));
            return;
        };
        // `<Include>` recurses into the reference's load-one-file routine, which dispatches on the
        // resolved path's extension, never its content: a `.lua` suffix runs the file as a chunk,
        // anything else parses as XML. A `.toc` line goes through the same routine.
        if status::runs_as_lua(&joined) {
            if let Err(e) = self.run(crate::source::chunk(&bytes), &joined) {
                self.report_error(format!("<Include file=\"{path}\">: {e}"), &e);
            }
            return;
        }
        // Only an included document is decoded to text: roxmltree parses `&str`.
        match framexml::parse(&crate::source::decode(&bytes)) {
            Ok(sub) => {
                self.report.warnings.extend(sub.warnings.iter().cloned());
                // The included document resolves and names against its own path until it is done,
                // and reports into a record of its own, closed under its banner.
                let outer = std::mem::replace(&mut self.path, joined.clone());
                let outer_status = std::mem::take(&mut self.report.status);
                self.load_doc(&sub);
                self.path = outer;
                let own = std::mem::replace(&mut self.report.status, outer_status);
                let banner = status::file_banner(&self.status_path(&joined));
                let debug = self.debug();
                own.close_into(&mut self.report.status, debug, banner);
            }
            Err(e) => {
                let line = status::unparsed(&self.status_path(&joined));
                self.report.status.report(status::FAILURE, line);
                self.report_dispatched_error(format!("<Include file=\"{path}\">: {e}"));
            }
        }
    }

    /// Resolve `inherits=` against the persistent template registry without cloning non-inheriting
    /// elements or rebuilding temporary registry views.
    pub(super) fn expand<'b>(&mut self, el: &'b Element) -> std::borrow::Cow<'b, Element> {
        if el.attr("inherits").is_none() {
            return std::borrow::Cow::Borrowed(el);
        }
        let mut warns = Vec::new();
        let out = {
            let model = self.model();
            let templates = model.framexml_templates.borrow();
            let fonts = model.framexml_fonts.borrow();
            framexml::expand_known_owned(el, &templates, &fonts, &mut warns)
        };
        self.report.warnings.extend(warns);
        std::borrow::Cow::Owned(out)
    }

    /// Cached expansion for a runtime `inherits=` node (`CreateFrame` / `CreateTexture` /
    /// `CreateFontString`), keyed by `(tag, inherits)`.
    pub(super) fn expand_inherits_cached(
        &mut self,
        tag: &str,
        inherits: &str,
    ) -> std::sync::Arc<Element> {
        let key = (tag.to_string(), inherits.to_string());
        let hit = {
            self.model()
                .framexml_expanded_cache
                .borrow()
                .get(&key)
                .cloned()
        };
        if let Some((cached, warns)) = hit {
            self.report.warnings.extend(warns);
            return cached;
        }
        let node = framexml::inherits_node(tag, inherits);
        let mut warns = Vec::new();
        let expanded = {
            let model = self.model();
            let templates = model.framexml_templates.borrow();
            let fonts = model.framexml_fonts.borrow();
            std::sync::Arc::new(framexml::expand_known_owned(
                &node, &templates, &fonts, &mut warns,
            ))
        };
        self.report.warnings.extend(warns.iter().cloned());
        self.model()
            .framexml_expanded_cache
            .borrow_mut()
            .insert(key, (expanded.clone(), warns));
        expanded
    }

    /// [`Loader::expand`] for a region, only when `inherits=` names a registered element template:
    /// a FontString's `inherits=` usually names a font object, which passes through unwarned.
    pub(super) fn expand_region<'b>(&mut self, el: &'b Element) -> std::borrow::Cow<'b, Element> {
        if el
            .attr("inherits")
            .is_some_and(|inherits| self.names_template(inherits))
        {
            self.expand(el)
        } else {
            std::borrow::Cow::Borrowed(el)
        }
    }

    /// A top-level `<Font name=…>`: flatten its `inherits=` chain (fonts inherit only fonts),
    /// register the [`FontObject`] and store the flattened element for later fonts to inherit.
    pub(super) fn do_font(&mut self, el: &Element) {
        let Some(name) = el.name().map(str::to_string) else {
            return;
        };
        let merged = {
            let model = self.model();
            let fonts = model.framexml_fonts.borrow();
            let empty_fonts = HashMap::new();
            let mut warns = Vec::new();
            let merged = framexml::expand_known_owned(el, &fonts, &empty_fonts, &mut warns);
            drop(fonts);
            drop(model);
            self.report.warnings.extend(warns);
            merged
        };

        let font = font_object_from_element(&merged);
        {
            let mut model = self.model();
            model
                .font_objects_by_lower
                .insert(name.to_ascii_lowercase(), font);
            model
                .framexml_fonts
                .borrow_mut()
                .insert(name.clone(), merged);
            model.framexml_expanded_cache.borrow_mut().clear();
        }
        // In 1.12 a named `<Font>` is also a Lua global, the object `SetFontObject` takes.
        if let Err(e) = crate::script::font::publish(self.lua(), &name) {
            self.report
                .warnings
                .push(format!("<Font name=\"{name}\">: {e}"));
        }
    }

    /// Build one template-expanded frame element, its nested `<Frames>`, then its `OnLoad`
    /// (bottom-up). `parent` is the lexically enclosing frame, which `parent=` overrides; `None`
    /// when the frame type is unknown, which skips the subtree.
    pub(super) fn materialize(
        &mut self,
        el: &Element,
        parent: Option<&Table>,
        parent_name: &str,
    ) -> Option<Table> {
        // Only creation lives here: everything after `CreateFrame` is `decorate`, which
        // `apply_template` enters for a frame that already exists.

        // 0 · The type lookup. The frame instantiation checks the tag before reading `parent=`;
        //     a miss logs `"Unknown frame type: %s"`, builds nothing for the node and goes on to
        //     the next sibling. Only the Lua door raises.
        if crate::script::object::registered_frame_kind(self.lua(), &el.tag).is_none() {
            self.report
                .warnings
                .push(format!("Unknown frame type: {}", el.tag));
            return None;
        }

        // 1a · `parent=` wins over the lexical parent, unexpanded: the reference hands the raw
        //      value to the by-name lookup. A miss is logged and stores 0 over the default
        //      parent, so the frame is built parentless; an empty `parent=""` keeps the default
        //      parent silently.
        //      `None`: no attribute, or an empty one. `Some(None)`: a miss, parentless and logged.
        let attr_parent: Option<Option<Table>> =
            el.attr("parent")
                .filter(|name| !name.is_empty())
                .map(|name| {
                    // Only a frame counts: the by-name lookup reads the frame registry, so a
                    // non-frame global of that name is a miss. A frame wrapper is the one table
                    // carrying lightuserdata at `[0]`.
                    let hit =
                        self.lua().globals().get::<Table>(name).ok().filter(|t| {
                            matches!(t.raw_get::<Value>(0), Ok(Value::LightUserData(_)))
                        });
                    if hit.is_none() {
                        // The reference's own wording.
                        self.report
                            .warnings
                            .push(format!("Couldn't find frame parent: {name}"));
                    }
                    hit
                });
        let parent = match &attr_parent {
            Some(resolved) => resolved.as_ref(),
            None => parent,
        };

        // 1b · The name resolves after the parent, against it. The frame instantiation passes
        //      the parent to the constructor before it applies `name=`, and the name set
        //      expands `$parent` by walking the real parent chain to the nearest name, seeded
        //      `"Top"`. The base is the parent frame's own name, not the
        //      attribute text; a nulled parent leaves the `"Top"` seed.
        let attr_parent_name: Option<String> =
            attr_parent.as_ref().map(|resolved| match resolved {
                Some(p) => {
                    let (own, ancestor) = self.frame_names(p);
                    own.filter(|n| !n.is_empty()).unwrap_or(ancestor)
                }
                None => framexml::DEFAULT_PARENT_NAME.to_string(),
            });
        let parent_name = attr_parent_name.as_deref().unwrap_or(parent_name);
        let resolved_name: Option<String> = el
            .name()
            .map(|raw| framexml::resolve_name(raw, parent_name));

        // 1 · `CreateFrame(tag, name, parent)`; the type is known, so an error is a real raise.
        let create: Function = match self.lua().globals().get("CreateFrame") {
            Ok(f) => f,
            Err(e) => {
                self.report
                    .errors
                    .push(format!("CreateFrame global missing: {e}"));
                return None;
            }
        };
        let wrapper: Table =
            match create.call((el.tag.clone(), resolved_name.clone(), parent.cloned())) {
                Ok(w) => w,
                Err(e) => {
                    self.report_error(
                        format!(
                            "CreateFrame(<{}>{}): {e}",
                            el.tag,
                            resolved_name
                                .as_deref()
                                .map(|n| format!(" name=\"{n}\""))
                                .unwrap_or_default()
                        ),
                        &e,
                    );
                    return None;
                }
            };
        self.report.frames += 1;
        if let Some(p) = parent {
            self.bind_parent_key(el, p, &wrapper);
        }

        let dbg_name = resolved_name
            .clone()
            .unwrap_or_else(|| format!("<{}>", el.tag));

        // One of the reference's five loader traces: the frame instantiation's
        // `"-- Creating %s named %s"`, gated `flag > 0`; the first `%s` is the tag.
        if self.debug() {
            let trace = format!("-- Creating {} named {dbg_name}", el.tag);
            self.report.status.report(status::TRACE, trace.clone());
            self.report.traces.push(trace);
        }

        // `$parent` for its contents; a nameless frame passes its nearest named ancestor on.
        let self_name = resolved_name.as_deref().unwrap_or(parent_name).to_string();

        self.decorate(el, &wrapper, &self_name, parent_name, &dbg_name);
        Some(wrapper)
    }

    /// Everything a frame element does to an existing frame, from its XML attributes to its
    /// `OnLoad` (last, bottom-up); shared by [`Self::materialize`] and [`apply_template`].
    /// `$parent` is `self_name` in this frame's contents and `parent_name` in its own anchors.
    pub(super) fn decorate(
        &mut self,
        el: &Element,
        wrapper: &Table,
        self_name: &str,
        parent_name: &str,
        dbg_name: &str,
    ) {
        // This frame's deferred anchors drain before its OnLoad; a nested frame drains its own.
        let deferred_mark = self.deferred_anchors.len();
        // The load mark (`+0x130`): no show, hide or enable script runs on it until `<Frames>`.
        let loading = crate::script::object::frame_handle_of(self.lua(), wrapper).ok();
        if let Some(h) = loading {
            self.model().xml_loading.insert(h);
        }
        // 1b · <Animations>, which the region base's XML load reads first (`0x488670`); each
        //      group's `OnLoad` runs here.
        self.apply_animations(el, wrapper, self_name, dbg_name);
        // 2 · The XML attributes.
        self.apply_attrs(el, wrapper, dbg_name);
        // 2b · <Attributes>, stored before any script can read them.
        self.apply_frame_attributes(el, wrapper, dbg_name);
        // 3 · <Size> and 4 · <Anchors> (the layout geometry base).
        self.apply_size(el, wrapper, dbg_name);
        self.apply_anchors(el, wrapper, parent_name, dbg_name);
        // 5 · <Layers> and <Backdrop> in document order, the XML load's child walk (`0x4932c0`):
        //     both link regions at the tail, so a template's come before the instance's.
        for child in &el.children {
            if child.tag.eq_ignore_ascii_case("Layers") {
                // `$parent` in a region name is this frame.
                self.apply_layers(child, wrapper, self_name, dbg_name);
            } else if child.tag.eq_ignore_ascii_case("Backdrop") {
                self.apply_backdrop(child, wrapper, dbg_name);
            }
        }
        // 5·b · a direct-child `<FontString>`: the widget's own text font (EditBox, message frame).
        self.apply_special_fontstrings(el, wrapper, self_name, dbg_name);
        // 5a' · <TitleRegion>: the drag handle, through the API's own CreateTitleRegion.
        self.apply_title_region(el, wrapper, self_name, dbg_name);
        // 5b · per-kind XML-load extras, each gated on the element's own tag,
        //      so a Frame wearing a <Button> template skips the Button steps.
        self.apply_statusbar(el, wrapper, dbg_name);
        self.apply_slider(el, wrapper, self_name, dbg_name);
        self.apply_colorselect(el, wrapper, self_name, dbg_name);
        self.apply_button(el, wrapper, self_name, dbg_name);
        self.apply_editbox(el, wrapper, dbg_name);
        self.apply_messageframe(el, wrapper, dbg_name);
        self.apply_simplehtml(el, wrapper, dbg_name);
        self.apply_minimap(el, wrapper, dbg_name);
        self.apply_cooldown(el, wrapper, dbg_name);
        // 6 · <Scripts> handlers; OnLoad is captured to fire bottom-up below.
        let onload = self.apply_scripts(el, wrapper, dbg_name);

        // 7 · <ScrollChild>, read by the ScrollFrame's own XML load (`0x96b920`) for each
        //     template and then the instance, so it is whole, its `OnLoad` included, before the
        //     `<Frames>` the post-load pass builds (`0x48f400`) and before this frame's `OnLoad`.
        //     Its first child is built like a `<Frames>` child and becomes the scroll child; the
        //     last one built wins. An empty one only warns.
        if el.tag.eq_ignore_ascii_case("ScrollFrame") {
            for sc in children_named(el, "ScrollChild") {
                let Some(child) = sc.children.first() else {
                    // The reference's wording.
                    self.report.warnings.push(format!(
                        "Frame {dbg_name}: Scroll frame created without scroll child"
                    ));
                    continue;
                };
                let expanded = self.expand(child);
                let Some(child_wrapper) = self.materialize(&expanded, Some(wrapper), self_name)
                else {
                    continue; // materialize already reported why
                };
                if let Err(e) = wrapper.call_method::<()>("SetScrollChild", child_wrapper) {
                    self.report
                        .errors
                        .push(format!("{dbg_name}: <ScrollChild>: {e}"));
                }
            }
        }

        // 7a · the load mark clears (`0x490421`): a `<Frames>` child's `OnLoad` runs our scripts.
        if let Some(h) = loading {
            self.model().xml_loading.remove(&h);
        }

        // 7b · nested <Frames>, template's then instance's, whose OnLoads fire before ours
        //      (`0x48f400`, called at `0x490493`).
        for frames_el in children_named(el, "Frames") {
            for child in &frames_el.children {
                let expanded = self.expand(child);
                self.materialize(&expanded, Some(wrapper), self_name);
            }
        }

        // 7c · deferred anchors: every child exists now, as at the reference's layout pass.
        self.drain_deferred_anchors(deferred_mark);
        // 8 · this frame's OnLoad, now that its subtree is complete (bottom-up).
        if let Some((func, onload_taint)) = onload {
            self.fire_onload(wrapper, &func, onload_taint, dbg_name);
        }
        // 9 · its `OnShow`, if it ends its load visible.
        if let Some(h) = loading {
            self.fire_onshow_after_load(h, dbg_name);
        }
    }

    /// `<Attributes><Attribute name type value/></Attributes>`: `type` defaults to `string`; `nil`,
    /// `boolean` and `number` convert the value, and a missing value is an error except for `nil`.
    /// Each lands in the frame's attribute table without the change notifier.
    fn apply_frame_attributes(&mut self, el: &Element, wrapper: &Table, dbg: &str) {
        for attrs in children_named(el, "Attributes") {
            for a in &attrs.children {
                if !a.tag.eq_ignore_ascii_case("Attribute") {
                    self.report
                        .warnings
                        .push(format!("Frame {dbg}: Unknown attributes element {}", a.tag));
                    continue;
                }
                let Some(name) = a.attr("name").filter(|n| !n.is_empty()) else {
                    self.report
                        .warnings
                        .push(format!("Frame {dbg}: attribute element missing name"));
                    continue;
                };
                let kind = a.attr("type").unwrap_or("string");
                let value = match (kind.to_ascii_lowercase().as_str(), a.attr("value")) {
                    ("nil", _) => Value::Nil,
                    (_, None) => {
                        self.report.warnings.push(format!(
                            "Frame {dbg}: attribute element named {name} missing value"
                        ));
                        continue;
                    }
                    ("boolean", Some(v)) => Value::Boolean(v.eq_ignore_ascii_case("true")),
                    ("number", Some(v)) => Value::Number(v.trim().parse().unwrap_or(0.0)),
                    (_, Some(v)) => match self.lua().create_string(v) {
                        Ok(s) => Value::String(s),
                        Err(e) => {
                            self.report_error(format!("Frame {dbg}: {e}"), &e);
                            continue;
                        }
                    },
                };
                if let Err(e) = crate::script::object::attributes::store_from_xml(
                    self.lua(),
                    wrapper,
                    name,
                    value,
                ) {
                    self.report
                        .errors
                        .push(format!("Frame {dbg}: attribute {name}: {e}"));
                }
            }
        }
    }

    /// `parentKey="k"`: `parent.k = child`, set at creation, so the child's `OnLoad` and every
    /// ancestor's, which fire later, read it. Only on a target whose loader reads the attribute.
    pub(super) fn bind_parent_key(&mut self, el: &Element, parent: &Table, child: &Table) {
        let Some(key) = el.attr("parentKey").filter(|k| !k.is_empty()) else {
            return;
        };
        if let Err(e) = parent.set(key, child) {
            self.report_error(format!("parentKey=\"{key}\": {e}"), &e);
        }
    }

    /// Apply one anchor, deferring it (when `may_defer`) while its named `relativeTo` is unbuilt.
    pub(super) fn apply_anchor(&mut self, d: DeferredAnchor, may_defer: bool) {
        let named_id: Option<u32> = match d.args.1.as_deref() {
            Some(name) => {
                match crate::script::object::anchor_args::resolve_xml_relative_to_id(
                    self.lua(),
                    name,
                ) {
                    Some(id) => Some(id),
                    // Not built yet: retry once the subtree is complete; a miss then is real.
                    None if may_defer => {
                        self.deferred_anchors.push(d);
                        return;
                    }
                    None => {
                        self.report
                            .warnings
                            .push(format!("{}: Couldn't find relative frame: {name}", d.dbg));
                        return;
                    }
                }
            }
            None => None,
        };
        let DeferredAnchor {
            wrapper,
            region,
            args: (point_str, _, rel_point_str, x, y),
            dbg,
        } = d;
        let Some(point) = crate::script::object::point_from_str(&point_str) else {
            let e = mlua::Error::runtime(format!("{dbg}: SetPoint(): Unknown region point"));
            self.report_error(format!("{dbg}: SetPoint: {e}"), &e);
            return;
        };
        let Some(rel_point) = crate::script::object::point_from_str(&rel_point_str) else {
            let e = mlua::Error::runtime(format!("{dbg}: SetPoint(): Unknown region point"));
            self.report_error(format!("{dbg}: SetPoint: {e}"), &e);
            return;
        };
        if region {
            let rh = match crate::script::region::region_handle_of(self.lua(), &wrapper) {
                Ok(rh) => rh,
                Err(e) => {
                    self.report_error(format!("{dbg}: region SetPoint: {e}"), &e);
                    return;
                }
            };
            let mut model = self.model();
            let me = model.region_id(rh);
            let rel_to_id =
                named_id.unwrap_or_else(|| crate::script::region::region_owner_id(&mut model, rh));
            if rel_to_id == me {
                let who = model
                    .region_name_by_id
                    .get(&me)
                    .cloned()
                    .unwrap_or_else(|| crate::script::object::anchor_args::UNNAMED.to_string());
                drop(model);
                let e =
                    mlua::Error::runtime(format!("{who}:SetPoint(): trying to anchor to itself"));
                self.report_error(format!("{dbg}: region SetPoint: {e}"), &e);
                return;
            }
            crate::script::region::set_region_point_direct(
                &mut model, rh, point, rel_to_id, rel_point, x, y,
            );
        } else {
            let h = match crate::script::object::frame_handle_of(self.lua(), &wrapper) {
                Ok(h) => h,
                Err(e) => {
                    self.report_error(format!("{dbg}: SetPoint: {e}"), &e);
                    return;
                }
            };
            let mut model = self.model();
            let me = model.frame_id(h);
            let rel_to_id = named_id.unwrap_or_else(|| {
                crate::script::object::layout_methods::default_parent_id(&mut model, h)
            });
            if rel_to_id == me {
                let who = model
                    .arena
                    .frame(h)
                    .and_then(|f| f.name.clone())
                    .unwrap_or_else(|| crate::script::object::anchor_args::UNNAMED.to_string());
                drop(model);
                let e =
                    mlua::Error::runtime(format!("{who}:SetPoint(): trying to anchor to itself"));
                self.report_error(format!("{dbg}: SetPoint: {e}"), &e);
                return;
            }
            crate::script::object::layout_methods::set_frame_point_direct(
                &mut model, h, point, rel_to_id, rel_point, x, y,
            );
        }
    }

    /// Apply the anchors deferred since `mark`, in order; a target still missing now warns.
    pub(super) fn drain_deferred_anchors(&mut self, mark: usize) {
        let pending: Vec<DeferredAnchor> = self.deferred_anchors.drain(mark..).collect();
        let mut regions: Vec<Table> = Vec::new();
        for d in pending {
            if d.region && !regions.contains(&d.wrapper) {
                regions.push(d.wrapper.clone());
            }
            self.apply_anchor(d, false);
        }
        // A region whose every authored anchor missed its target is anchorless: it takes the
        // implicit anchor it was held back from.
        for wrapper in regions {
            if let Err(e) =
                crate::script::region::implicit_creation_anchor_lua(self.lua(), &wrapper)
            {
                self.report_error(format!("implicit anchor: {e}"), &e);
            }
        }
    }

    /// Whether one of the region's anchors waits in [`Self::deferred_anchors`].
    pub(super) fn region_anchor_deferred(&self, wrapper: &Table) -> bool {
        self.deferred_anchors
            .iter()
            .any(|d| d.region && d.wrapper == *wrapper)
    }

    fn frame_names(&self, wrapper: &Table) -> (Option<String>, String) {
        let Ok(id) = crate::script::object::decode_id(wrapper) else {
            return (None, framexml::DEFAULT_PARENT_NAME.to_string());
        };
        let model = self.model();
        let (own, mut cur) = if let Some(&h) = model.id_to_frame.get(&id) {
            (
                model.arena.frame(h).and_then(|f| f.name.clone()),
                model.arena.frame(h).and_then(|f| f.parent),
            )
        } else if let Some(&rh) = model.id_to_region.get(&id) {
            (
                model.region_name_by_id.get(&id).cloned(),
                model.arena.region(rh).map(|r| r.owner),
            )
        } else {
            return (None, framexml::DEFAULT_PARENT_NAME.to_string());
        };
        // The widget's own name and its nearest named ancestor's, else `"Top"`, bounded so a
        // malformed chain cannot hang.
        for _ in 0..64 {
            let Some(p) = cur else {
                break;
            };
            let Some(f) = model.arena.frame(p) else {
                break;
            };
            if let Some(name) = f.name.clone() {
                return (own, name);
            }
            cur = f.parent;
        }
        (own, framexml::DEFAULT_PARENT_NAME.to_string())
    }
}

/// Iterate an element's direct children whose tag matches `tag` (case-insensitively).
pub(super) fn children_named<'a>(
    el: &'a Element,
    tag: &'a str,
) -> impl Iterator<Item = &'a Element> {
    el.children
        .iter()
        .filter(move |c| c.tag.eq_ignore_ascii_case(tag))
}

/// Whether a `text=` value is shaped like a GlobalStrings key: `SCREAMING_SNAKE` with a letter, two
/// characters or more (a one-character `text="X"` is a glyph).
fn is_global_string_key(s: &str) -> bool {
    s.len() >= 2
        && s.chars().any(|c| c.is_ascii_uppercase())
        && s.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// An `x`/`y` pair from a `<Size>`/`<Offset>`: its `<AbsDimension>` child, else its own attributes.
pub(super) fn abs_dim(el: &Element) -> (Option<f32>, Option<f32>) {
    let src = children_named(el, "AbsDimension").next().unwrap_or(el);
    let x = src.attr("x").and_then(|v| v.trim().parse::<f32>().ok());
    let y = src.attr("y").and_then(|v| v.trim().parse::<f32>().ok());
    (x, y)
}

/// Read an RGBA colour from a `<Color r= g= b= a=/>` element (`a` defaults to 1.0).
pub(super) fn color_of(el: &Element) -> [f32; 4] {
    let c = |k: &str, d: f32| {
        el.attr(k)
            .and_then(|v| v.trim().parse::<f32>().ok())
            .unwrap_or(d)
    };
    [c("r", 0.0), c("g", 0.0), c("b", 0.0), c("a", 1.0)]
}

/// A `<TexCoords>` child's UV rect `(l, r, t, b)`; one missing an edge is ignored (full UVs).
pub(super) fn tex_coords_of(el: &Element) -> Option<(f32, f32, f32, f32)> {
    let tc = children_named(el, "TexCoords").next()?;
    let edge = |k: &str| tc.attr(k).and_then(|v| v.trim().parse::<f32>().ok());
    Some((edge("left")?, edge("right")?, edge("top")?, edge("bottom")?))
}

/// An integer attribute as the reference's loader reads each one (`id` `0x49039e`, `frameLevel`
/// `0x4935b4`, `order` `0x49ba5b`, `letters` `0x967338`, `historyLines` `0x9674b4`, `maxLines`
/// `0x96ad8a`): absent or empty, nothing; else its atoi (`0x76f0d0`), so `" 3"`, `"+3"` and `"x"`
/// are 0 and `"3x"` is 3.
pub(super) fn int_attr(el: &Element, key: &str) -> Option<i64> {
    el.attr(key)
        .filter(|v| !v.is_empty())
        .map(crate::script::reference_atoi)
}

/// A `<FontHeight>`-style scalar: its `<AbsValue val=>` child, else its own `val=`.
pub(super) fn abs_value(el: &Element) -> Option<f32> {
    let src = children_named(el, "AbsValue").next().unwrap_or(el);
    src.attr("val").and_then(|v| v.trim().parse::<f32>().ok())
}

/// A [`FontObject`] from a flattened `<Font>`. The merge appends inherited nodes first, so the last
/// `<FontHeight>`, `<Color>` and `<Shadow>` win.
pub(super) fn font_object_from_element(el: &Element) -> FontObject {
    let justify_h = el
        .attr("justifyH")
        .map(|j| match j.to_ascii_uppercase().as_str() {
            "LEFT" => JustifyH::Left,
            "RIGHT" => JustifyH::Right,
            _ => JustifyH::Center,
        });
    let justify_v = el
        .attr("justifyV")
        .map(|j| match j.to_ascii_uppercase().as_str() {
            "TOP" => JustifyV::Top,
            "BOTTOM" => JustifyV::Bottom,
            _ => JustifyV::Middle,
        });
    // `<Shadow>` inherits like any child: `MasterFont`'s (1,-1) black reaches every `GameFont*`
    // (`Fonts.xml:55`).
    let shadow = children_named(el, "Shadow").last().map(|sh| {
        let offset = children_named(sh, "Offset")
            .next()
            .map(abs_dim)
            .map(|(x, y)| [x.unwrap_or(0.0), y.unwrap_or(0.0)])
            .unwrap_or([0.0, 0.0]);
        let color = children_named(sh, "Color")
            .next()
            .map(color_of)
            .unwrap_or([0.0, 0.0, 0.0, 1.0]);
        crate::script::FontShadow { offset, color }
    });
    FontObject {
        font: el.attr("font").map(str::to_string),
        height: children_named(el, "FontHeight").last().and_then(abs_value),
        color: children_named(el, "Color").last().map(color_of),
        outline: el.attr("outline").map(Outline::parse).unwrap_or_default(),
        justify_h,
        justify_v,
        shadow,
        spacing: el
            .attr("spacing")
            .and_then(|v| v.trim().parse::<f32>().ok()),
        // `indented`, read by the font's XML load (`0x497070`).
        indented_word_wrap: regions::xml_flag(el, "indented").unwrap_or(false),
        // `nonspacewrap`, read just before it (`0x497307`).
        non_space_wrap: regions::xml_flag(el, "nonspacewrap").unwrap_or(false),
    }
}

#[cfg(test)]
mod tests;
