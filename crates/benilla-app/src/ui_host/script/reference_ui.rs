//! The stock 1.12 FrameXML this client runs off the player's own patch chain, as the third
//! [`super::addons::Source`]; the parse, `<Include>` and `<Script file=>` resolution and chunk
//! naming are [`super::addons::Addon`]'s.
//!
//! The core is the chain's own `FrameXML.toc` ([`core`]), its rows in its order, as the UI init
//! walks it; benilla's layer (`assets/ui/layer.toc`) follows it. An entry with a path separator
//! comes off the chain, a bare filename is a file we ship ([`is_chain_entry`]). Without client data
//! the chain files are absent, and the log says so once.

use std::sync::OnceLock;

use benilla_formats::Chain;
use benilla_ui::toc::Toc;
use bevy::prelude::*;

use super::addons::{Addon, Source};

/// The addon name the stock files load under. FrameXML is not an addon: it gets no
/// `ADDON_LOADED`, and [`Addon::chunk_name`] names its chunks by chain path, as the 1.12 client
/// does, so an addon's `\AddOns\` debugstack pattern never matches a FrameXML frame.
pub(super) const NAME: &str = "FrameXML";

/// Whether a test kit's entry comes off the player's chain: it has a path separator. Decidable
/// because `assets/ui` is flat, which `manifest::tests` pins.
#[cfg(test)]
pub(super) fn is_chain_entry(entry: &str) -> bool {
    entry.contains('\\') || entry.contains('/')
}

/// The stock interface's table of contents, which the UI init hands to the `.toc` runner, once per
/// UI build, `ReloadUI` included.
pub(super) const TOC: &str = r"Interface\FrameXML\FrameXML.toc";

/// The stock key-binding commands, which the UI init loads after the [`TOC`] walk.
pub(super) const BINDINGS: &str = r"Interface\FrameXML\Bindings.xml";

/// The default key set, which the UI init reads.
pub(super) const DEFAULT_BINDINGS: &str = r"WTF\DefaultBindings.wtf";

/// The core interface: the chain's own [`TOC`], patched or not, as an [`Addon`] over the chain, or
/// `None` when the chain has no such file.
pub(super) fn core() -> Option<Addon> {
    read(TOC).map(|bytes| core_from(&benilla_ui::source::decode(&bytes)))
}

/// The core over `toc`'s text: each file line prefixed with the toc's own directory, in the toc's
/// order, as the runner builds its paths and dispatches each in turn.
pub(super) fn core_from(toc: &str) -> Addon {
    toc_addon(NAME, TOC, toc)
}

/// The glue screens' table of contents, which the glue builder hands to the same `.toc` runner,
/// once per glue build.
pub(super) const GLUE_TOC: &str = r"Interface\GlueXML\GlueXML.toc";

/// The name the stock glue files load under, as [`NAME`] is the in-game core's.
pub(super) const GLUE_NAME: &str = "GlueXML";

/// The glue screens' interface: the chain's own [`GLUE_TOC`] as an [`Addon`] over the chain, or
/// `None` when the chain has no such file.
pub(super) fn glue() -> Option<Addon> {
    read(GLUE_TOC).map(|bytes| toc_addon(GLUE_NAME, GLUE_TOC, &benilla_ui::source::decode(&bytes)))
}

/// The interface `toc_text` lists, the `.toc` at chain path `toc_path`: its rows under the toc's
/// own directory, in its order.
fn toc_addon(name: &str, toc_path: &str, toc_text: &str) -> Addon {
    let dir = toc_path.rsplit_once('\\').map_or("", |(d, _)| d);
    named_addon(
        name,
        Toc::parse(toc_text)
            .files
            .iter()
            .map(|f| format!("{dir}\\{f}"))
            .collect(),
    )
}

/// The stock interface as an [`Addon`] over the chain; `files` are full chain paths.
#[cfg(test)]
pub(super) fn addon(files: Vec<String>) -> Addon {
    named_addon(NAME, files)
}

/// [`addon`] under `name`.
fn named_addon(name: &str, files: Vec<String>) -> Addon {
    Addon::new(
        name.to_string(),
        Toc {
            directives: Vec::new(),
            files,
        },
        Source::Chain,
    )
}

/// One file's bytes off the player's patch chain, by internal path. Bytes, not a string: Lua
/// takes a chunk as stored, and a cp1252 file is not valid UTF-8.
pub(super) fn read(req: &str) -> Option<Vec<u8>> {
    #[cfg(test)]
    if let Some(overlaid) = fixture::read(req) {
        return overlaid;
    }
    if let Some(bytes) = read_loose(req) {
        return Some(bytes);
    }
    let chain = chain()?;
    match chain.read(req) {
        Ok(bytes) => Some(bytes),
        Err(e) => {
            debug!("ui_script: {req} is not in the patch chain: {e:#}");
            None
        }
    }
}

/// A bare file name off the install's loose files ([`crate::runtime::loose_files`]), before the
/// archives: the login screen's agreements (`<SimpleHTML file="eula.html">`) are found loose in the
/// locale's folder. Only a bare name looks on disk here; every chain path keeps reading the
/// archives alone. A bare name never fails the open on disk: the only absolute one, `X:name`, holds
/// a `:` in every probe, which finds nothing.
fn read_loose(req: &str) -> Option<Vec<u8>> {
    if req.contains(['\\', '/']) {
        return None;
    }
    crate::runtime::loose_files::read(req)
}

/// [`read`] for a file whose open takes a copy on disk at any path, as the default key set's does
/// (`0x5643c9`, flag 1): the install's loose files ([`crate::runtime::loose_files`]) first, then the
/// chain, unless the loose files fail the open.
pub(super) fn read_loose_first(req: &str) -> Option<Vec<u8>> {
    crate::runtime::loose_files::read_or_archives(req, || read(req))
}

/// The player's patch chain, opened once per process and shared by every VM. Process-local, not
/// the one [`benilla_assets`] holds: tests, the addon harness and a bare `UiScript` load the
/// interface with no Bevy world to ask.
fn chain() -> Option<&'static Chain> {
    static CHAIN: OnceLock<Option<Chain>> = OnceLock::new();
    CHAIN
        .get_or_init(|| {
            let Some(data) = benilla_formats::wow_data() else {
                warn!(
                    "ui_script: no client data — the stock interface, `FrameXML.toc` and every \
                     file it lists, is absent off the player's install, so its windows do not \
                     exist and addons that call their globals will raise"
                );
                return None;
            };
            match benilla_formats::open_chain(&data) {
                Ok(chain) => Some(chain),
                Err(e) => {
                    error!("ui_script: opening the patch chain to source the reference UI: {e:#}");
                    None
                }
            }
        })
        .as_ref()
}

/// `PaperDollItemFrame.dbc`'s rows off `chain`, the table the inventory verbs resolve a slot name
/// through; `None`, logged, when the chain lacks it.
pub(crate) fn paperdoll_rows(chain: &Chain) -> Option<Vec<benilla_ui::script::PaperDollSlotInfo>> {
    match benilla_formats::load_paperdoll_item_frame(chain) {
        Ok(catalog) => Some(
            catalog
                .rows()
                .iter()
                .map(|r| benilla_ui::script::PaperDollSlotInfo {
                    name: r.name.clone(),
                    texture: r.texture.clone(),
                    slot: r.slot,
                })
                .collect(),
        ),
        Err(e) => {
            warn!("ui_script: PaperDollItemFrame.dbc unavailable: {e:#}");
            None
        }
    }
}

/// Seat [`paperdoll_rows`] off the process chain on a VM born without them (a test's, the addon
/// harness's), as the world's VMs get them at birth; a VM holding a table keeps it.
pub(crate) fn seat_paperdoll_rows(script: &benilla_ui::script::UiScript) {
    static ROWS: OnceLock<Option<Vec<benilla_ui::script::PaperDollSlotInfo>>> = OnceLock::new();
    if script.has_paperdoll_item_frame() {
        return;
    }
    if let Some(rows) = ROWS.get_or_init(|| chain().and_then(paperdoll_rows)) {
        script.set_paperdoll_item_frame(rows.clone());
    }
}

/// Seat `ChrClasses.dbc`'s names off the process chain on a VM born without them (a test's, the
/// addon harness's), as the world's VMs get them at birth: stock `Constants.lua:87-88` fills
/// `LOCALIZED_CLASS_NAMES_MALE` and `_FEMALE` from them at load, and the reference always has the
/// table (a static client database), so `ChatConfigFrame.xml`'s class colour legend formats a
/// name for every token of `CLASS_SORT_ORDER`, which raises on a nil (`0x818304`). A VM holding
/// rows keeps them.
pub(crate) fn seat_class_names(script: &benilla_ui::script::UiScript) {
    static ROWS: OnceLock<Option<Vec<benilla_ui::script::ClassNames>>> = OnceLock::new();
    if script.has_class_names() {
        return;
    }
    let rows = ROWS.get_or_init(|| {
        let chain = chain()?;
        match benilla_formats::read_chr_classes(chain) {
            Ok(table) => Some(crate::runtime::chr_classes::ui_class_names(&table)),
            Err(e) => {
                warn!("ui_script: ChrClasses.dbc unavailable: {e:#}");
                None
            }
        }
    });
    if let Some(rows) = rows {
        script.set_class_names(rows.clone());
    }
}

/// Files a test lays over the chain, per test thread: an entry with bytes reads as a chain file,
/// one with `None` as a file the chain lacks, and any other path falls through to the chain.
#[cfg(test)]
pub(super) mod fixture {
    use std::cell::RefCell;
    use std::collections::HashMap;

    thread_local! {
        static OVERLAY: RefCell<HashMap<String, Option<Vec<u8>>>> = RefCell::new(HashMap::new());
    }

    fn key(path: &str) -> String {
        path.replace('/', "\\").to_ascii_lowercase()
    }

    /// Lays `files` over the chain until the guard drops.
    pub(in crate::ui_host::script) fn lay(files: &[(&str, Option<&[u8]>)]) -> Guard {
        OVERLAY.with(|o| {
            let mut o = o.borrow_mut();
            o.clear();
            for (path, bytes) in files {
                o.insert(key(path), bytes.map(<[u8]>::to_vec));
            }
        });
        Guard
    }

    /// The overlay's answer for `path`, `None` when it has no entry.
    pub(super) fn read(path: &str) -> Option<Option<Vec<u8>>> {
        OVERLAY.with(|o| o.borrow().get(&key(path)).cloned())
    }

    /// Clears the overlay on drop.
    pub(in crate::ui_host::script) struct Guard;

    impl Drop for Guard {
        fn drop(&mut self) {
            OVERLAY.with(|o| o.borrow_mut().clear());
        }
    }
}

#[cfg(test)]
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

#[cfg(test)]
mod tests {
    use benilla_ui::script::UiScript;

    /// A loaded VM answers `GetInventorySlotInfo` from the install's `PaperDollItemFrame.dbc`:
    /// each name its first row's number and texture verbatim, the third return 1 for slot 18 alone.
    #[test]
    fn a_loaded_vm_serves_the_installs_slot_rows() {
        let _data = benilla_formats::wow_data_or_skip!();
        let rows = super::paperdoll_rows(super::chain().expect("chain")).expect("the table");
        assert!(!rows.is_empty());
        let s = UiScript::new().unwrap();
        super::seat_paperdoll_rows(&s);
        for row in &rows {
            let first = rows
                .iter()
                .find(|r| r.name.eq_ignore_ascii_case(&row.name))
                .unwrap();
            let got = s
                .eval::<(i64, String, Option<i64>)>(&format!(
                    "return GetInventorySlotInfo({:?})",
                    row.name
                ))
                .unwrap();
            let relic = (first.slot == 18).then_some(1);
            assert_eq!(
                got,
                (i64::from(first.slot), first.texture.clone(), relic),
                "{}",
                row.name
            );
        }
    }

    /// A bare VM takes `ChrClasses.dbc`'s names off the install, so stock `Constants.lua` fills
    /// `LOCALIZED_CLASS_NAMES_MALE` with every row's token, as the reference's static table does;
    /// a VM given rows keeps its own.
    #[test]
    fn a_bare_vm_fills_the_class_tables_from_the_installs_rows() {
        let _data = benilla_formats::wow_data_or_skip!();
        let table = benilla_formats::read_chr_classes(super::chain().expect("chain"))
            .expect("ChrClasses.dbc");
        assert!(!table.names().is_empty());
        let s = UiScript::new().unwrap();
        super::seat_class_names(&s);
        // 12340's pick (0x7159e0): the asked gender's column, else the other's, else the name.
        let pick = |first: &str, second: &str, name: &str| -> String {
            [first, second, name]
                .into_iter()
                .find(|t| !t.is_empty())
                .unwrap_or_default()
                .to_owned()
        };
        for row in table.names() {
            let got: (String, String) = s
                .eval(&format!(
                    "local m, f = {{}}, {{}} FillLocalizedClassList(m, false) \
                     FillLocalizedClassList(f, true) return m[{0:?}], f[{0:?}]",
                    row.file
                ))
                .unwrap();
            let want = (
                pick(&row.male, &row.female, &row.name),
                pick(&row.female, &row.male, &row.name),
            );
            assert_eq!(got, want, "{}", row.file);
        }

        let own = UiScript::new().unwrap();
        own.set_class_names(vec![
            benilla_ui::script::ClassNames {
                file: "WARRIOR".into(),
                name: "Own".into(),
                female: "Own female".into(),
                male: "Own male".into(),
            },
            benilla_ui::script::ClassNames {
                file: "PRIEST".into(),
                name: "Own priest".into(),
                female: "Own priestess".into(),
                male: String::new(),
            },
        ]);
        super::seat_class_names(&own);
        let got: (String, String, String, String, Option<String>) = own
            .eval(
                "local m, f = {}, {} FillLocalizedClassList(m) FillLocalizedClassList(f, true) \
                 return m.WARRIOR, f.WARRIOR, m.PRIEST, f.PRIEST, m.MAGE",
            )
            .unwrap();
        assert_eq!(
            got,
            (
                "Own male".into(),
                "Own female".into(),
                "Own priestess".into(),
                "Own priestess".into(),
                None
            ),
            "its own rows stand, each gender's column picked as 12340 picks it"
        );
    }

    /// Both stock class colour legends (`ChatConfigFrame.xml`'s `ClassColorLegendTemplate`) load
    /// without a raise and name every class of `CLASS_SORT_ORDER` after its colour: the template
    /// formats `LOCALIZED_CLASS_NAMES_MALE[token]` with `%s`, which raises on a nil (`0x818304`).
    #[test]
    fn the_stock_class_colour_legends_name_every_class() {
        let _data = benilla_formats::wow_data_or_skip!();
        let s = crate::ui_host::script::test_ui::stock_ui(1024.0, 768.0);
        for legend in [
            "ChatConfigChatSettingsClassColorLegend",
            "ChatConfigChannelSettingsClassColorLegend",
        ] {
            let bad: Vec<String> = s
                .eval(&format!(
                    "local out = {{}} \
                     for i, token in ipairs(CLASS_SORT_ORDER) do \
                       local name = LOCALIZED_CLASS_NAMES_MALE[token] \
                       local got = {legend}.classStrings[i]:GetText() or '' \
                       if type(name) ~= 'string' or name == '' \
                         or got:sub(1, 4) ~= '|cff' or not got:find(name, 11, true) then \
                         out[#out + 1] = token .. ': ' .. got \
                       end \
                     end return out"
                ))
                .unwrap();
            assert!(bad.is_empty(), "{legend}: {bad:?}");
        }
        assert!(s.errors().is_empty(), "errors: {:?}", s.errors());
    }

    /// A kit that loads stock `Constants.lua` without the core loader gets the class tables too.
    #[test]
    fn a_kit_loading_the_constants_gets_the_class_tables() {
        let _data = benilla_formats::wow_data_or_skip!();
        let s = UiScript::new().unwrap();
        crate::ui_host::script::test_ui::load_ui(&s, "Interface\\FrameXML\\GlobalStrings.lua");
        crate::ui_host::script::test_ui::load_ui(&s, "Interface\\FrameXML\\Constants.lua");
        let n: i64 = s
            .eval(
                "local n = 0 for _, token in ipairs(CLASS_SORT_ORDER) do \
                   if type(LOCALIZED_CLASS_NAMES_MALE[token]) == 'string' \
                     and type(LOCALIZED_CLASS_NAMES_FEMALE[token]) == 'string' then n = n + 1 end \
                 end return n",
            )
            .unwrap();
        assert_eq!(n, 10, "every token of CLASS_SORT_ORDER has both names");
    }

    /// The UI globals saved per character are exactly the ones the stock files `RegisterForSave`,
    /// each live once the interface is up. 12340 registers one, `ChannelFrame.lua`'s
    /// `CHANNELPULLOUT_OPTIONS`, and keeps every other option in a CVar (`cvars::REGISTERED`), so
    /// an extra name is a saved global benilla invented.
    #[test]
    fn our_saved_ui_globals_are_the_ones_the_stock_files_register() {
        let _data = benilla_formats::wow_data_or_skip!();

        let mut theirs = std::collections::BTreeSet::new();
        for entry in &gated_chain_entries() {
            for src in entry_sources(entry) {
                for chunk in src.split("RegisterForSave(\"").skip(1) {
                    if let Some(end) = chunk.find('"') {
                        theirs.insert(chunk[..end].to_string());
                    }
                }
            }
        }
        assert!(
            theirs.contains("CHANNELPULLOUT_OPTIONS"),
            "the scan found {theirs:?} — it broke, not the reference"
        );

        let mut s = UiScript::new().expect("VM");
        s.set_screen_size(1024.0, 768.0);
        seat_a_player(&mut s);
        let failures = super::super::manifest::load_default_ui(&s);
        assert!(failures.is_empty(), "the default UI: {failures:#?}");

        let ours: std::collections::BTreeSet<String> =
            s.saved_variable_names().into_iter().collect();
        assert_eq!(ours, theirs, "the saved UI globals");
        for name in &ours {
            assert!(
                s.eval::<bool>(&format!("return {name} ~= nil")).unwrap(),
                "{name} is registered for save but nil after the load"
            );
        }
    }

    /// Blanks the contents of every Lua string literal (`"…"`, `'…'`, `[[…]]`), keeping the
    /// quotes, so a pattern like `"/([^%s]+)%s(.*)"` cannot read as a call to `s`.
    fn strip_strings(text: &str) -> String {
        let b: Vec<char> = text.chars().collect();
        let mut out = String::with_capacity(text.len());
        let mut i = 0;
        while i < b.len() {
            let c = b[i];
            if c == '"' || c == '\'' {
                out.push(c);
                i += 1;
                while i < b.len() && b[i] != c && b[i] != '\n' {
                    if b[i] == '\\' {
                        i += 1;
                    }
                    i += 1;
                }
                if i < b.len() && b[i] == c {
                    out.push(c);
                    i += 1;
                }
                continue;
            }
            if c == '[' && i + 1 < b.len() && b[i + 1] == '[' {
                out.push_str("[[");
                i += 2;
                while i + 1 < b.len() && !(b[i] == ']' && b[i + 1] == ']') {
                    i += 1;
                }
                if i + 1 < b.len() {
                    out.push_str("]]");
                    i += 2;
                }
                continue;
            }
            out.push(c);
            i += 1;
        }
        out
    }

    fn strip_comments(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut in_xml = false;
        let mut in_lua_block = false;
        for line in text.lines() {
            let mut rest = line;
            let mut kept = String::new();
            loop {
                if in_xml {
                    match rest.find("-->") {
                        Some(i) => {
                            in_xml = false;
                            rest = &rest[i + 3..];
                        }
                        None => break,
                    }
                } else if in_lua_block {
                    match rest.find("]]") {
                        Some(i) => {
                            in_lua_block = false;
                            rest = &rest[i + 2..];
                        }
                        None => break,
                    }
                } else {
                    let xml = rest.find("<!--");
                    let lua = rest.find("--");
                    match (xml, lua) {
                        (Some(x), Some(l)) if x <= l => {
                            kept.push_str(&rest[..x]);
                            in_xml = true;
                            rest = &rest[x + 4..];
                        }
                        (_, Some(l)) => {
                            kept.push_str(&rest[..l]);
                            if rest[l..].starts_with("--[[") {
                                in_lua_block = true;
                                rest = &rest[l + 4..];
                            } else {
                                // A plain `--` comment runs to end of line. Strings are not
                                // tracked, so a `"--"` in one also cuts the line: this can
                                // hide a call, never invent one.
                                rest = "";
                                break;
                            }
                        }
                        (Some(x), None) => {
                            kept.push_str(&rest[..x]);
                            in_xml = true;
                            rest = &rest[x + 4..];
                        }
                        (None, None) => break,
                    }
                }
            }
            if !in_xml && !in_lua_block {
                kept.push_str(rest);
            }
            out.push_str(&kept);
            out.push('\n');
        }
        out
    }

    /// A chain entry that resolved to nothing would leave its globals nil with no error, and a
    /// collision's winner is invisible until an addon calls the wrong body; both are asserted.
    #[test]
    fn a_chain_entry_loads_and_the_later_line_owns_the_collision() {
        let _data = benilla_formats::wow_data_or_skip!();
        let mut s = UiScript::new().expect("VM");
        s.set_screen_size(1024.0, 768.0);

        seat_a_player(&mut s);
        let failures = super::super::manifest::load_default_ui(&s);
        assert!(failures.is_empty(), "the default UI: {failures:#?}");

        // Only the stock `ContainerFrame.lua` defines these.
        for name in [
            "ContainerFrameItemButton_OnEnter",
            "ContainerFrameItemButton_OnClick",
            "ContainerFrameItemButton_OnLoad",
            "ContainerFrameItemButton_OnDrag",
        ] {
            assert!(
                s.eval::<bool>(&format!("return type({name}) == \"function\""))
                    .unwrap(),
                "{name} must come from the sourced reference file"
            );
        }
        // Its constants, which addons read directly.
        assert_eq!(s.eval::<i64>("return NUM_BAG_FRAMES").unwrap(), 4);
        assert_eq!(s.eval::<i64>("return NUM_CONTAINER_FRAMES").unwrap(), 13);
        // `PaperDollFrame.lua` arrives through `PaperDollFrame.xml`'s `<Script file=>`: a chain
        // `.xml` brings its `.lua`.
        assert!(s
            .eval::<bool>("return type(PaperDollItemSlotButton_OnLoad) == \"function\"")
            .unwrap());

        // The character sheet runs the stock bodies alone, with no `BenillaPaperDollSlot_OnLoad`.
        assert!(
            s.eval::<bool>(
                "return type(PaperDollFrame_SetLevel) == \"function\" \
                 and type(CHARACTERFRAME_SUBFRAMES) == \"table\" \
                 and table.getn(CHARACTERFRAME_SUBFRAMES) == 5 \
                 and BenillaPaperDollSlot_OnLoad == nil"
            )
            .unwrap(),
            "the character sheet's bodies must be the reference's own now"
        );

        // Of two definitions of a plain Lua global the later stands; `publish_global`'s
        // non-overwriting rule applies to frames only.
        s.run("function _order_probe() return 1 end").unwrap();
        s.run("function _order_probe() return 2 end").unwrap();
        assert_eq!(
            s.eval::<i64>("return _order_probe()").unwrap(),
            2,
            "the later definition of a colliding name is the live one"
        );
        assert!(s.errors().is_empty(), "{:#?}", s.errors());
    }

    /// Which unmigrated stock FrameXML window loads clean on top of the shipped manifest, each
    /// asked of the real loader in a fresh VM. Clean means it loads, not that it works: nothing
    /// behind a click or an event runs. A failure in a frame name a file of ours also declares is
    /// suspect: `publish_global` does not overwrite, so `_G` keeps our frame while the stock
    /// handlers write to theirs; re-measure with ours removed. Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "instrument: run by hand when choosing the next window to migrate"]
    fn chain_readiness_report() {
        let _data = benilla_formats::wow_data_or_skip!();

        // The stock toc's order, off the chain; a file's position there is where its manifest line
        // goes, so the report prints it.
        let toc = String::from_utf8_lossy(
            &super::read("Interface\\FrameXML\\FrameXML.toc").expect("the reference's own toc"),
        )
        .into_owned();
        let stock: Vec<String> = toc
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !l.starts_with('#') && l.ends_with(".xml"))
            .map(str::to_string)
            .collect();

        let migrated: Vec<String> = super::core()
            .expect("the player's FrameXML.toc")
            .toc
            .files
            .iter()
            .filter(|f| super::is_chain_entry(f))
            .map(|f| {
                f.rsplit(['\\', '/'])
                    .next()
                    .unwrap_or(f.as_str())
                    .to_string()
            })
            .collect();

        println!(
            "\n=== migration readiness — {} stock windows ===",
            stock.len()
        );
        println!(
            "{:>3}  {:<32} what stops it (empty = loads clean)",
            "pos", "file"
        );

        let mut clean = Vec::new();
        for (i, name) in stock.iter().enumerate() {
            let pos = i + 1;
            if migrated.iter().any(|m| m == name) {
                println!("{pos:>3}  {name:<32} — already migrated");
                continue;
            }
            let mut s = UiScript::new().expect("VM");
            s.set_screen_size(1024.0, 768.0);
            seat_a_player(&mut s);
            let base = super::super::manifest::load_default_ui(&s);
            assert!(base.is_empty(), "the shipped manifest itself: {base:#?}");
            s.resolve();
            let before = s.errors().len();

            let path = format!("Interface\\FrameXML\\{name}");
            let addon = super::addon(vec![path.clone()]);
            let mut said = addon.load_files(&s, std::slice::from_ref(&path));
            s.resolve();
            said.extend(s.errors().into_iter().skip(before));

            if said.is_empty() {
                clean.push((pos, name.clone()));
                println!("{pos:>3}  {name:<32} CLEAN");
            } else {
                // One line per distinct complaint: a verb twelve frames miss is one fact.
                let mut seen: Vec<String> = Vec::new();
                for e in said {
                    let one = e.lines().next().unwrap_or("").trim().to_string();
                    let one = if one.len() > 140 {
                        format!("{}…", &one[..140])
                    } else {
                        one
                    };
                    if !one.is_empty() && !seen.contains(&one) {
                        seen.push(one);
                    }
                }
                println!("{pos:>3}  {name:<32} {} issue(s)", seen.len());
                for one in seen.iter().take(6) {
                    println!("         · {one}");
                }
                if seen.len() > 6 {
                    println!("         · … and {} more", seen.len() - 6);
                }
            }
        }

        println!("\n=== loads clean today: {} ===", clean.len());
        for (pos, name) in &clean {
            println!("  {pos:>3}  {name}");
        }
    }

    /// What each unmigrated stock window would cost to build. Its calls (the `.xml` and every
    /// `.lua` it sources, comments stripped), minus what it defines and what the loaded interface
    /// has, split against the reference's `_G` (`reference/3.3.5a-globals.tsv`):
    ///
    /// * `engine`: a reference engine binding we lack, the real work.
    /// * `fx`: a FrameXML function, which arrives with the file named beside it; a `<?>` is
    ///   usually a LoadOnDemand `Blizzard_*` addon's, which the chain reads out of `patch.MPQ`.
    /// * `method`: a `:Name(` call no widget of ours answers to, whatever the receiver.
    /// * `LOAD`: what loading the stock file on top of the manifest raised.
    ///
    /// A name in neither half of the reference's `_G` is dropped: 1.12's widget methods are not
    /// globals. A name reached through `getglobal` is invisible. Run with `--ignored --nocapture`.
    #[test]
    #[ignore = "instrument: run by hand when choosing what to build next"]
    fn chain_gap_report() {
        let _data = benilla_formats::wow_data_or_skip!();

        // The reference's `_G`, each name with its origin (`engine`, `framexml`, `lua`).
        let tsv = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../reference/3.3.5a-globals.tsv"
        );
        let text = std::fs::read_to_string(tsv).expect("the reference surface");
        let mut origin: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
        for line in text.lines().filter(|l| !l.starts_with('#')) {
            let mut f = line.split('\t');
            if let (Some(name), Some(_kind), Some(from)) = (f.next(), f.next(), f.next()) {
                origin.insert(name, from);
            }
        }

        // What this client answers to with the whole interface up, engine and FrameXML alike.
        let mut s = UiScript::new().expect("VM");
        s.set_screen_size(1024.0, 768.0);
        seat_a_player(&mut s);
        let failures = super::super::manifest::load_default_ui(&s);
        assert!(failures.is_empty(), "the shipped manifest: {failures:#?}");
        let have: std::collections::HashSet<String> = s
            .eval::<Vec<String>>(
                "local t = {} for k in pairs(_G) do table.insert(t, k) end return t",
            )
            .expect("dump _G")
            .into_iter()
            .collect();

        // `:Name(`: a method call, receiver unknown.
        let called_methods = |text: &str| -> std::collections::HashSet<String> {
            let b: Vec<char> = text.chars().collect();
            let mut out = std::collections::HashSet::new();
            let mut i = 1;
            while i < b.len() {
                // `::` is not a method call.
                if b[i - 1] == ':' && (i < 2 || b[i - 2] != ':') && b[i].is_ascii_alphabetic() {
                    let mut j = i;
                    while j < b.len() && super::is_word(b[j]) {
                        j += 1;
                    }
                    let mut k = j;
                    while k < b.len() && b[k] == ' ' {
                        k += 1;
                    }
                    if k < b.len() && b[k] == '(' {
                        out.insert(b[i..j].iter().collect::<String>());
                    }
                    i = j;
                    continue;
                }
                i += 1;
            }
            out
        };

        // Asked of a real widget of each type, not enumerated: a widget's methods come through an
        // `__index` function, so there is no table to walk.
        let answers = |s: &UiScript, names: &[String]| -> std::collections::HashSet<String> {
            let list = names
                .iter()
                .map(|n| format!("{n:?}"))
                .collect::<Vec<_>>()
                .join(",");
            s.eval::<Vec<String>>(&format!(
                r#"
                local want = {{{list}}}
                local probes = {{ GameTooltip }}
                local types = {{
                    "Frame", "Button", "CheckButton", "StatusBar", "EditBox",
                    "ScrollFrame",
                    "Slider", "ColorSelect", "MessageFrame", "ScrollingMessageFrame",
                    "SimpleHTML", "Model", "PlayerModel", "DressUpModel", "TabardModel",
                    "Minimap", "MovieFrame",
                }}
                for i = 1, table.getn(types) do
                    local ok, w = pcall(function()
                        return CreateFrame(types[i], "BenillaGapProbe" .. i, UIParent)
                    end)
                    if ok and w then table.insert(probes, w) end
                end
                local host = CreateFrame("Frame", "BenillaGapProbeHost", UIParent)
                table.insert(probes, host:CreateTexture())
                table.insert(probes, host:CreateFontString())
                local out = {{}}
                for i = 1, table.getn(want) do
                    local name, found = want[i], false
                    for j = 1, table.getn(probes) do
                        local ok, v = pcall(function() return probes[j][name] end)
                        if ok and type(v) == "function" then found = true break end
                    end
                    if found then table.insert(out, name) end
                end
                return out
            "#
            ))
            .expect("probe the widget method surface")
            .into_iter()
            .collect()
        };
        // A broken probe would empty the `method` column silently.
        let control: Vec<String> = ["SetPoint", "SetMerchantItem", "BenillaNotAMethod"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let got = answers(&s, &control);
        assert!(
            got.contains("SetPoint")
                && got.contains("SetMerchantItem")
                && !got.contains("BenillaNotAMethod"),
            "the method probe is not working — it answered {got:?} for {control:?}"
        );

        let migrated: std::collections::HashSet<String> = super::core()
            .expect("the player's FrameXML.toc")
            .toc
            .files
            .iter()
            .filter(|f| super::is_chain_entry(f))
            .filter_map(|f| f.rsplit(['\\', '/']).next().map(str::to_string))
            .collect();

        let toc = String::from_utf8_lossy(
            &super::read("Interface\\FrameXML\\FrameXML.toc").expect("the reference's own toc"),
        )
        .into_owned();
        let stock: Vec<String> = toc
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#') && l.ends_with(".xml"))
            .map(str::to_string)
            .collect();

        // The `.lua` files a stock `.xml` sources through `<Script file=>`: the window's own code.
        let sourced_luas = |xml_leaf: &str| -> Vec<String> {
            let Some(b) = super::read(&format!("Interface\\FrameXML\\{xml_leaf}")) else {
                return Vec::new();
            };
            let text = String::from_utf8_lossy(&b).into_owned();
            let mut out = Vec::new();
            for (i, _) in text.match_indices("<Script") {
                let rest = &text[i..];
                let Some(end) = rest.find("/>").or_else(|| rest.find('>')) else {
                    continue;
                };
                let tag = &rest[..end];
                if let Some(fi) = tag.find("file=\"") {
                    let after = &tag[fi + 6..];
                    if let Some(q) = after.find('"') {
                        let leaf = after[..q].rsplit(['\\', '/']).next().unwrap_or("");
                        if leaf.ends_with(".lua") {
                            out.push(leaf.to_string());
                        }
                    }
                }
            }
            out
        };

        // `function Name(` in every stock `.xml` and each `.lua` it sources (`ActionBarFrame.xml`
        // sources `ActionButton.lua`), so an `fx` gap can name the file that holds it.
        let mut home: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        for f in &stock {
            let mut cands = vec![f.clone(), format!("{}.lua", &f[..f.len() - 4])];
            cands.extend(sourced_luas(f));
            for cand in cands {
                let Some(bytes) = super::read(&format!("Interface\\FrameXML\\{cand}")) else {
                    continue;
                };
                for line in String::from_utf8_lossy(&bytes).lines() {
                    if let Some(rest) = line.trim_start().strip_prefix("function ") {
                        let name: String = rest
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect();
                        if !name.is_empty() {
                            home.entry(name).or_insert_with(|| cand.clone());
                        }
                    }
                }
            }
        }

        let called = |text: &str| -> std::collections::HashSet<String> {
            let b: Vec<char> = text.chars().collect();
            let mut out = std::collections::HashSet::new();
            let mut i = 0;
            while i < b.len() {
                // A global call: capitalised, not inside a word, and not after `.` (a field call,
                // which arrives with its table) or `:` (the method scan's).
                let after_field = i > 0 && (b[i - 1] == '.' || b[i - 1] == ':');
                if b[i].is_ascii_uppercase()
                    && !after_field
                    && (i == 0 || !super::is_word(b[i - 1]))
                {
                    let mut j = i;
                    while j < b.len() && super::is_word(b[j]) {
                        j += 1;
                    }
                    let mut k = j;
                    while k < b.len() && b[k] == ' ' {
                        k += 1;
                    }
                    if k < b.len() && b[k] == '(' {
                        out.insert(b[i..j].iter().collect::<String>());
                    }
                    i = j;
                    continue;
                }
                i += 1;
            }
            out
        };

        println!("\n=== gap report — what each unmigrated window would cost ===");
        #[allow(clippy::type_complexity)] // (blockers, file, engine, fx, method, load errors)
        let mut rows: Vec<(
            usize,
            String,
            Vec<String>,
            Vec<String>,
            Vec<String>,
            Vec<String>,
        )> = Vec::new();
        for f in &stock {
            if migrated.contains(f) {
                continue;
            }
            // The window is its `.xml` plus every `.lua` it sources.
            let mut text = String::new();
            let mut parts = vec![f.clone(), format!("{}.lua", &f[..f.len() - 4])];
            parts.extend(sourced_luas(f));
            for cand in parts {
                if let Some(b) = super::read(&format!("Interface\\FrameXML\\{cand}")) {
                    text.push_str(&String::from_utf8_lossy(&b));
                }
            }
            let text = strip_comments(&text);
            // A bare call can name a local: `StaticPopup.lua:1853` reads a dialog's `OnAccept`
            // into one and calls it.
            let locals: std::collections::HashSet<String> = text
                .lines()
                .filter_map(|l| l.trim_start().strip_prefix("local "))
                .map(|r| {
                    r.chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect::<String>()
                })
                .filter(|n| !n.is_empty())
                .collect();
            let own: std::collections::HashSet<String> = text
                .lines()
                .filter_map(|l| l.trim_start().strip_prefix("function "))
                .map(|r| {
                    r.chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect::<String>()
                })
                .collect();
            let (mut eng, mut fx) = (Vec::new(), Vec::new());
            let mut names: Vec<String> = called(&text)
                .into_iter()
                .filter(|c| !own.contains(c) && !locals.contains(c) && !have.contains(c))
                .collect();
            names.sort();
            for c in names {
                match origin.get(c.as_str()).copied() {
                    Some("engine") => eng.push(c),
                    Some(_) => {
                        let h = home.get(&c).cloned().unwrap_or_else(|| "?".into());
                        fx.push(format!("{c}<{h}>"));
                    }
                    None => {} // not a global; the `:Name(` scan below sees it
                }
            }
            // A method is never a global, so `own` and `have` do not apply to it. The load pass
            // sees what neither census can, a missing widget type. A window we also ship is suspect
            // there: `publish_global` does not overwrite, so `_G` keeps our frame while the stock
            // handlers write to theirs.
            let ours_too = !migrated.contains(f)
                && std::fs::metadata(
                    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                        .join("assets/ui")
                        .join(f),
                )
                .is_ok();
            let loads = {
                let mut probe = UiScript::new().expect("VM");
                probe.set_screen_size(1024.0, 768.0);
                seat_a_player(&mut probe);
                let base = super::super::manifest::load_default_ui(&probe);
                assert!(base.is_empty(), "the shipped manifest itself: {base:#?}");
                probe.resolve();
                let before = probe.errors().len();
                let path = format!("Interface\\FrameXML\\{f}");
                let addon = super::addon(vec![path.clone()]);
                let mut said = addon.load_files(&probe, std::slice::from_ref(&path));
                probe.resolve();
                said.extend(probe.errors().into_iter().skip(before));
                said
            };

            let mut asked: Vec<String> = called_methods(&text).into_iter().collect();
            asked.sort();
            let known = answers(&s, &asked);
            let mut meth: Vec<String> = asked.into_iter().filter(|m| !known.contains(m)).collect();
            meth.sort();
            // A suspect LOAD line is not counted as a blocker.
            let load_blockers = if ours_too { 0 } else { loads.len() };
            let loads: Vec<String> = loads
                .into_iter()
                .map(|e| {
                    let one = e.replace('\n', " ");
                    let mark = if ours_too {
                        " (ours too — suspect)"
                    } else {
                        ""
                    };
                    format!("{mark}   {}", &one[..one.len().min(150)])
                })
                .collect();
            rows.push((
                eng.len() + meth.len() + load_blockers,
                f.clone(),
                eng,
                fx,
                meth,
                loads,
            ));
        }
        rows.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        for (n, f, eng, fx, meth, loads) in &rows {
            println!("{n:>3} blocker(s)  {f}");
            if !eng.is_empty() {
                println!("            engine: {}", eng.join(" "));
            }
            if !meth.is_empty() {
                println!("            method: {}", meth.join(" "));
            }
            for e in loads {
                println!("            LOAD:{e}");
            }
            if !fx.is_empty() {
                println!("            fx:     {}", fx.join(" "));
            }
        }
        // Unblocked: no missing global, method or load. `fx` names arrive with their own file, so
        // they do not count.
        let free: Vec<&String> = rows.iter().filter(|r| r.0 == 0).map(|r| &r.1).collect();
        println!(
            "\n=== {} windows are UNBLOCKED — no missing global, no missing method, and the \
             stock file loads clean on top of our manifest ===",
            free.len()
        );
        for f in free {
            println!("  {f}");
        }
    }

    /// Every function a file of ours defines that a chain entry also defines, and which one stands
    /// by load order; every frame name a stock window we do not load shares with a file of ours
    /// (such a pair cannot load side by side); every function of ours whose parameter count
    /// differs from the reference's. Run before attempting a window swap.
    #[test]
    #[ignore = "instrument: run by hand before attempting a window swap"]
    fn shadowed_reference_functions() {
        let _data = benilla_formats::wow_data_or_skip!();

        // Every `name="X"` a document declares, minus the `$parent`-relative ones.
        let declares = |text: &str| -> Vec<String> {
            let mut out = Vec::new();
            for (i, _) in text.match_indices("name=\"") {
                let rest = &text[i + 6..];
                let Some(end) = rest.find('"') else { continue };
                let name = &rest[..end];
                if name.starts_with('$') || name.is_empty() {
                    continue;
                }
                // A template's name is a registry key, not a frame, but two files holding one is
                // the same collision, so templates count too.
                out.push(name.to_string());
            }
            out
        };

        // `function Name(a, b)` to its name and parameter count. Lua never raises on an argument
        // count, so a difference is silent: ours wider breaks when our file goes, ours narrower
        // when a stock caller arrives.
        let params_in = |text: &str| -> Vec<(String, usize)> {
            let mut out = Vec::new();
            for line in text.lines() {
                let Some(rest) = line.trim_start().strip_prefix("function ") else {
                    continue;
                };
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if name.is_empty() {
                    continue;
                }
                let Some(open) = rest.find('(') else { continue };
                let Some(close) = rest[open..].find(')') else {
                    continue;
                };
                let args = rest[open + 1..open + close].trim();
                // `...` is a vararg, which has no fixed arity to compare.
                let n = if args.is_empty() || args == "..." {
                    0
                } else {
                    args.split(',').count()
                };
                out.push((name, n));
            }
            out
        };

        let defined_in = |text: &str| -> Vec<String> {
            text.lines()
                .filter_map(|l| l.trim_start().strip_prefix("function "))
                .map(|r| {
                    r.chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect::<String>()
                })
                .filter(|n| !n.is_empty())
                .collect()
        };

        // Every function each chain entry and its same-name `.lua` define.
        let toc = &super::super::manifest::manifest_files();
        // Load order: each manifest entry at its line, ours included (`ours_wins` reads both
        // sides), then each reached addon's files after everything.
        let chain = gated_chain_entries();
        let pos: std::collections::HashMap<&String, usize> = toc
            .iter()
            .enumerate()
            .map(|(k, f)| (f, k))
            .chain(
                chain
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| !toc.contains(f))
                    .map(|(k, f)| (f, toc.len() + k)),
            )
            .collect();
        let mut chain_home: std::collections::HashMap<String, (String, usize)> =
            std::collections::HashMap::new();
        let mut chain_frames: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for entry in &chain {
            let leaf = entry.rsplit(['\\', '/']).next().unwrap_or(entry);
            let mut cands = vec![entry.clone()];
            if let Some(stem) = entry.strip_suffix(".xml") {
                cands.push(format!("{stem}.lua"));
            }
            for cand in cands {
                let Some(b) = super::read(&cand.replace('\\', "/")) else {
                    continue;
                };
                let text = String::from_utf8_lossy(&b).into_owned();
                for name in defined_in(&text) {
                    let at = pos[entry];
                    chain_home.entry(name).or_insert_with(|| {
                        (cand.rsplit('/').next().unwrap_or(leaf).to_string(), at)
                    });
                }
            }
        }

        // Against everything our files define.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/ui");
        let mut hits: Vec<(String, String, String, bool)> = Vec::new();
        for entry in toc.iter().filter(|f| !super::is_chain_entry(f)) {
            let Ok(text) = std::fs::read_to_string(dir.join(entry)) else {
                continue;
            };
            for name in defined_in(&text) {
                if let Some((home, at)) = chain_home.get(&name) {
                    // Load order settles it: the later definition is the one that stands.
                    let ours_wins = pos[entry] > *at;
                    hits.push((name, entry.clone(), home.clone(), ours_wins));
                }
            }
        }
        hits.sort();
        hits.dedup();
        // Frame names and arities from every window in the stock toc, loaded or not: one we do
        // not load is the one whose names can collide.
        let ref_toc = String::from_utf8_lossy(
            &super::read("Interface\\FrameXML\\FrameXML.toc").expect("the reference's own toc"),
        )
        .into_owned();
        let mut ref_arity: std::collections::HashMap<String, (usize, String)> =
            std::collections::HashMap::new();
        for line in ref_toc.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') || !line.ends_with(".xml") {
                continue;
            }
            for cand in [line.to_string(), format!("{}.lua", &line[..line.len() - 4])] {
                let Some(b) = super::read(&format!("Interface/FrameXML/{cand}")) else {
                    continue;
                };
                let text = String::from_utf8_lossy(&b).into_owned();
                if cand.ends_with(".xml") {
                    for name in declares(&text) {
                        chain_frames.entry(name).or_insert_with(|| line.to_string());
                    }
                }
                for (name, n) in params_in(&text) {
                    ref_arity.entry(name).or_insert((n, cand.clone()));
                }
            }
        }
        assert!(
            chain_frames.contains_key("GameTooltip") && chain_frames.contains_key("PetFrame"),
            "the stock frame-name scan found nothing recognisable ({} names) — an empty answer \
             here reads as \"no collisions\", which is what the first version of this reported \
             for the wrong reason",
            chain_frames.len()
        );

        // The frame-name half, over stock windows the manifest does not already load.
        let mut frame_hits: Vec<(String, String, String)> = Vec::new();
        for entry in toc.iter().filter(|f| !super::is_chain_entry(f)) {
            let Ok(text) = std::fs::read_to_string(dir.join(entry)) else {
                continue;
            };
            for name in declares(&text) {
                if let Some(home) = chain_frames.get(&name) {
                    // The leaf compared whole: a suffix test would take `UIOptionsFrame.xml` for
                    // `OptionsFrame.xml`, a different window.
                    let already = toc
                        .iter()
                        .filter(|f| super::is_chain_entry(f))
                        .any(|f| f.rsplit(['\\', '/']).next() == Some(home.as_str()));
                    if !already {
                        frame_hits.push((name, entry.clone(), home.clone()));
                    }
                }
            }
        }
        frame_hits.sort();
        frame_hits.dedup();

        println!("\n=== names ours redefines that a CHAIN entry already defines ===");
        println!("{:<36} {:<28} {:<34} winner", "name", "ours", "chain");
        for (name, ours, home, ours_wins) in &hits {
            let w = if *ours_wins { "OURS" } else { "the chain's" };
            println!("{name:<36} {ours:<28} {home:<34} {w}");
        }

        // Grouped by our file, the unit of work.
        let mut by_file: std::collections::BTreeMap<&String, usize> =
            std::collections::BTreeMap::new();
        for (_, ours, _, _) in &hits {
            *by_file.entry(ours).or_default() += 1;
        }
        println!(
            "\n=== {} collisions, across {} of our files ===",
            hits.len(),
            by_file.len()
        );
        for (f, n) in &by_file {
            println!("  {n:>3}  {f}");
        }

        // The arity half: it bites without both files loading, so it is a section of its own.
        let mut arity: Vec<(String, String, usize, usize, String)> = Vec::new();
        for entry in toc.iter().filter(|f| !super::is_chain_entry(f)) {
            let Ok(text) = std::fs::read_to_string(dir.join(entry)) else {
                continue;
            };
            for (name, ours_n) in params_in(&text) {
                if let Some((ref_n, home)) = ref_arity.get(&name) {
                    if *ref_n != ours_n {
                        arity.push((name, entry.clone(), ours_n, *ref_n, home.clone()));
                    }
                }
            }
        }
        arity.sort();
        arity.dedup();
        println!(
            "\n=== {} signatures of ours differ in ARITY from the reference's ===",
            arity.len()
        );
        println!("{:<34} {:<26} ours ref  direction", "name", "ours");
        for (name, ours, a, b, home) in &arity {
            // Which swap the difference bites on; both directions are silent.
            let dir = if a > b {
                "ours WIDER  — bites when OUR file goes"
            } else {
                "ours NARROWER — bites when THEIRS arrives"
            };
            println!("{name:<34} {ours:<26} {a:>4} {b:>3}  {dir} — ref in {home}");
        }

        // The frame half, grouped by stock window: can this one be added?
        let mut by_stock: std::collections::BTreeMap<&String, std::collections::BTreeSet<&String>> =
            std::collections::BTreeMap::new();
        for (_, ours, home) in &frame_hits {
            by_stock.entry(home).or_default().insert(ours);
        }
        println!(
            "\n=== {} FRAME-NAME collisions: {} stock windows we do not load already have their \
             names declared by a file of ours ===",
            frame_hits.len(),
            by_stock.len()
        );
        for (stock, ours) in &by_stock {
            let n = frame_hits.iter().filter(|(_, _, h)| h == *stock).count();
            let mine: Vec<&str> = ours.iter().map(|s| s.as_str()).collect();
            println!("  {n:>3}  {stock:<34} vs {}", mine.join(", "));
        }
    }

    /// Every global a migrated window calls exists once the shipped interface is up. Loading never
    /// runs the body that calls it, so a missing one raises on the first click that reaches it.
    /// Bare `name(` calls in each chain file and its `.lua`, minus its own functions and locals,
    /// count when the reference's `_G` has them (`reference/3.3.5a-globals.tsv`). Blind to names
    /// reached through `getglobal` and to widget methods; it checks existence, not the body.
    #[test]
    fn every_global_a_migrated_window_calls_is_answered() {
        let _data = benilla_formats::wow_data_or_skip!();

        // The reference's `_G`, which filters out locals, fields and widget methods.
        let tsv = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../reference/3.3.5a-globals.tsv"
        );
        let text = std::fs::read_to_string(tsv).expect("the reference surface");
        let reference: std::collections::HashSet<&str> = text
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split('\t').next())
            .collect();

        let mut s = UiScript::new().expect("VM");
        s.set_screen_size(1024.0, 768.0);
        seat_a_player(&mut s);
        let failures = super::super::manifest::load_default_ui(&s);
        assert!(failures.is_empty(), "the shipped manifest: {failures:#?}");
        // The interface includes every LoadOnDemand addon it reaches: `ActionButton.lua` calls
        // `MacroFrame_SaveMacro`, which `Blizzard_MacroUI.lua` defines once `ShowMacroFrame`
        // loads it.
        for name in reached_addons() {
            super::super::test_ui::seat_chain_addon(&mut s, &name);
            s.run(&format!("UIParentLoadAddOn(\"{name}\")")).unwrap();
            assert!(
                s.eval::<bool>(&format!("return IsAddOnLoaded(\"{name}\") == 1"))
                    .unwrap(),
                "{name}: reached, seated, and did not load: {:?}",
                s.errors()
            );
        }
        let have: std::collections::HashSet<String> = s
            .eval::<Vec<String>>(
                "local t = {} for k in pairs(_G) do table.insert(t, k) end return t",
            )
            .expect("dump _G")
            .into_iter()
            .collect();

        // Open gaps by feature, each a 12340 global a stock window calls and nothing answers yet.
        // The assertion below refuses a name whose gap has closed.
        const KNOWN: &[(&str, &[&str])] = &[
            (
                "Real ID: 12340's Battle.net verbs, not built; a 3.3.5a server has no Battle.net service",
                &[
                    "BNAcceptFriendInvite",
                    "BNCreateConversation",
                    "BNDeclineFriendInvite",
                    "BNGetConversationInfo",
                    "BNGetCustomMessageTable",
                    "BNGetFriendInviteInfo",
                    "BNGetInfo",
                    "BNGetNumFriendToons",
                    "BNGetSelectedBlock",
                    "BNGetSelectedFriend",
                    "BNGetSelectedToonBlock",
                    "BNInviteToConversation",
                    "BNIsFriend",
                    "BNIsSelf",
                    "BNIsToonBlocked",
                    "BNLeaveConversation",
                    "BNListConversation",
                    "BNRemoveFriend",
                    "BNReportPlayer",
                    "BNRequestFOFInfo",
                    "BNSendConversationMessage",
                    "BNSendFriendInvite",
                    "BNSendFriendInviteByID",
                    "BNSendWhisper",
                    "BNSetAFK",
                    "BNSetBlocked",
                    "BNSetCustomMessage",
                    "BNSetDND",
                    "BNSetFriendNote",
                    "BNSetSelectedBlock",
                    "BNSetSelectedFriend",
                    "BNSetSelectedToonBlock",
                    "BNSetToonBlocked",
                ],
            ),
            (
                "voice chat, not built",
                &[
                    "ChannelSilenceVoice",
                    "ChannelUnSilenceVoice",
                    "SetActiveVoiceChannelBySessionID",
                ],
            ),
            (
                "the knowledge base behind the help frame, not built",
                &[
                    "KBArticle_BeginLoading",
                    "KBQuery_BeginLoading",
                    "KBSetup_BeginLoading",
                    "KBSetup_IsLoaded",
                ],
            ),
            (
                "names the reference's `_G` happens to hold, called here as a parameter: `func` in `Blizzard_Calendar.lua`, `updateFunc` in `TargetFrame.lua`",
                &[
                    "func",
                    "updateFunc",
                ],
            ),
        ];
        let mut missing: Vec<(String, String)> = Vec::new();
        for entry in &gated_chain_entries() {
            // `GlobalStrings.lua` only assigns strings; it calls nothing.
            if entry.ends_with("GlobalStrings.lua") {
                continue;
            }
            let leaf = entry.rsplit(['\\', '/']).next().unwrap_or(entry);
            let mut text = String::new();
            let mut cands = vec![entry.replace('\\', "/")];
            if let Some(stem) = entry.strip_suffix(".xml") {
                cands.push(format!("{stem}.lua").replace('\\', "/"));
            }
            for cand in &cands {
                if let Some(b) = super::read(cand) {
                    text.push_str(&String::from_utf8_lossy(&b));
                    text.push('\n');
                }
            }
            let text = strip_strings(&strip_comments(&text));
            let defines: std::collections::HashSet<String> = text
                .lines()
                .filter_map(|l| l.trim_start().strip_prefix("function "))
                .map(|r| r.chars().take_while(|c| super::is_word(*c)).collect())
                .collect();

            // A call is `name(` not after `.` or `:`, in any case: `floor` and `format` are 1.12
            // globals too. Names bound locally (`local X`, `local function X`, a `for` loop's
            // variables) are not globals: `StaticPopup.lua:1853` calls a dialog's `OnAccept`
            // through a local, and `ChatFrame.lua:2170` calls each `SlashCmdList` entry as
            // `value(msg)`.
            let mut locals: std::collections::HashSet<String> = std::collections::HashSet::new();
            for line in text.lines() {
                let l = line.trim_start();
                let rest = if let Some(r) = l.strip_prefix("local function ") {
                    Some(r)
                } else if let Some(r) = l.strip_prefix("local ") {
                    Some(r)
                } else {
                    l.strip_prefix("for ")
                };
                if let Some(rest) = rest {
                    for name in rest
                        .split(['=', ' ', '\t'])
                        .take_while(|w| *w != "in" && *w != "=" && !w.starts_with('('))
                        .flat_map(|w| w.split(','))
                        .map(|w| w.trim())
                        .filter(|w| !w.is_empty())
                    {
                        let name: String =
                            name.chars().take_while(|c| super::is_word(*c)).collect();
                        if !name.is_empty() {
                            locals.insert(name);
                        }
                    }
                }
            }

            let b: Vec<char> = text.chars().collect();
            let mut called: std::collections::HashSet<String> = std::collections::HashSet::new();
            let mut i = 0;
            while i < b.len() {
                if (b[i].is_ascii_alphabetic() || b[i] == '_')
                    && (i == 0 || !super::is_word(b[i - 1]))
                    && (i == 0 || (b[i - 1] != '.' && b[i - 1] != ':'))
                {
                    let mut j = i;
                    while j < b.len() && super::is_word(b[j]) {
                        j += 1;
                    }
                    let mut k = j;
                    while k < b.len() && b[k].is_whitespace() {
                        k += 1;
                    }
                    if k < b.len() && b[k] == '(' {
                        called.insert(b[i..j].iter().collect());
                    }
                    i = j;
                    continue;
                }
                i += 1;
            }

            let mut gaps: Vec<&String> = called
                .iter()
                .filter(|n| !defines.contains(*n))
                .filter(|n| !locals.contains(*n))
                .filter(|n| reference.contains(n.as_str()))
                .filter(|n| !have.contains(*n))
                .collect();
            gaps.sort();
            for n in gaps {
                missing.push((leaf.to_string(), n.clone()));
            }
        }
        missing.sort();

        let news: Vec<String> = missing
            .iter()
            .filter(|(_, n)| !KNOWN.iter().any(|(_, names)| names.contains(&n.as_str())))
            .map(|(f, n)| format!("{f} calls {n}, which nothing answers to"))
            .collect();
        assert!(
            news.is_empty(),
            "a MIGRATED window calls a global this client does not have — load-clean and dead on \
             the first click that reaches it:\n  {}",
            news.join("\n  ")
        );

        // The other direction: a `KNOWN` entry whose gap has closed goes with the fix.
        let stale: Vec<String> = KNOWN
            .iter()
            .flat_map(|(why, names)| names.iter().map(move |n| (*why, *n)))
            .filter(|(_, kn)| !missing.iter().any(|(_, n)| n == kn))
            .map(|(why, kn)| format!("{kn} — claimed: {why}"))
            .collect();
        assert!(
            stale.is_empty(),
            "{} KNOWN entr(y/ies) name a gap that is closed — delete them:\n  {}",
            stale.len(),
            stale.join("\n  ")
        );
    }

    /// A chain `.xml` whose own `.lua` no chain file sources needs the `.lua` as a manifest line, as
    /// the stock toc lists `TextStatusBar.lua`; 12340's `OptionsPanelTemplates.lua` is sourced by
    /// `AudioOptionsPanels.xml` and `VideoOptionsPanels.xml` instead. Without either, every global
    /// the file should define reads nil, and nothing errors.
    #[test]
    fn every_chain_xml_brings_its_own_lua() {
        let _data = benilla_formats::wow_data_or_skip!();
        let toc = &super::super::manifest::manifest_files();
        let listed: std::collections::HashSet<&str> = toc
            .iter()
            .map(|f| f.rsplit(['\\', '/']).next().unwrap_or(f))
            .collect();

        // Every `.lua` a chain `.xml` sources, by leaf.
        let entries = gated_chain_entries();
        let mut sourced_anywhere = std::collections::HashSet::new();
        for entry in &entries {
            if let Some(xml) = super::read(&entry.replace('\\', "/")) {
                let text = String::from_utf8_lossy(&xml).to_ascii_lowercase();
                for chunk in text.split("file=\"").skip(1) {
                    if let Some(end) = chunk.find('"') {
                        let leaf = chunk[..end].rsplit(['\\', '/']).next().unwrap_or_default();
                        sourced_anywhere.insert(leaf.to_string());
                    }
                }
            }
        }

        let mut orphans = Vec::new();
        for entry in &entries {
            let leaf = entry.rsplit(['\\', '/']).next().unwrap_or(entry);
            let Some(stem) = leaf.strip_suffix(".xml") else {
                continue;
            };
            let lua = format!("{stem}.lua");
            // No sibling in the archive means there is nothing to miss.
            if super::read(&format!("Interface/FrameXML/{lua}")).is_none() {
                continue;
            }
            assert!(
                super::read(&entry.replace('\\', "/")).is_some(),
                "{entry}: not in the chain"
            );
            let sourced = sourced_anywhere.contains(&lua.to_ascii_lowercase());
            if !sourced && !listed.contains(lua.as_str()) {
                orphans.push(format!(
                    "no chain file sources {lua}, and {lua} is not a manifest entry"
                ));
            }
        }
        assert!(
            orphans.is_empty(),
            "a chain window whose code never loads — silent, every global it defines reads nil:\n  {}",
            orphans.join("\n  ")
        );
    }

    #[test]
    fn a_separator_is_what_makes_an_entry_the_players_own_file() {
        assert!(super::is_chain_entry(
            "Interface\\FrameXML\\ContainerFrame.xml"
        ));
        assert!(super::is_chain_entry(
            "Interface/FrameXML/ContainerFrame.xml"
        ));
        assert!(!super::is_chain_entry("BagFrame.xml"));
        assert!(!super::is_chain_entry("ScrollTemplates.xml"));
    }
    /// Every global function and virtual template a manifest entry declares, including the
    /// functions of each `.lua` a chain `.xml` sources.
    fn declared_by(entry: &str) -> std::collections::BTreeSet<String> {
        fn attr(tag: &str, key: &str) -> Option<String> {
            let pat = format!("{key}=\"");
            let mut from = 0;
            while let Some(i) = tag[from..].find(&pat) {
                let at = from + i;
                let before_ok = at == 0
                    || tag[..at]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_whitespace());
                let rest = &tag[at + pat.len()..];
                if before_ok {
                    return rest.find('"').map(|j| rest[..j].to_string());
                }
                from = at + pat.len();
            }
            None
        }
        fn harvest(text: &str, out: &mut std::collections::BTreeSet<String>) {
            for line in text.lines() {
                if let Some(rest) = line.trim_start().strip_prefix("function ") {
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if !name.is_empty() && rest[name.len()..].trim_start().starts_with('(') {
                        out.insert(name);
                    }
                }
            }
            for chunk in text.split('<').skip(1) {
                let Some(end) = chunk.find('>') else { continue };
                let tag = &chunk[..end];
                if tag.contains("virtual=\"true\"") {
                    if let Some(n) = attr(tag, "name") {
                        out.insert(n);
                    }
                }
            }
        }

        let mut out = std::collections::BTreeSet::new();
        let text = if super::is_chain_entry(entry) {
            let Some(bytes) = super::read(&entry.replace('\\', "/")) else {
                return out;
            };
            String::from_utf8_lossy(&bytes).into_owned()
        } else {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("assets/ui")
                .join(entry);
            match std::fs::read_to_string(&path) {
                Ok(t) => t,
                Err(_) => return out,
            }
        };
        harvest(&text, &mut out);

        // A chain `.xml`'s `<Script file=>`, resolved in the `.xml`'s own folder.
        if super::is_chain_entry(entry) && entry.to_ascii_lowercase().ends_with(".xml") {
            let dir = {
                let p = entry.replace('\\', "/");
                p.rsplit_once('/')
                    .map(|(d, _)| d.to_string())
                    .unwrap_or_default()
            };
            for chunk in text.split('<').skip(1) {
                let Some(end) = chunk.find('>') else { continue };
                let tag = &chunk[..end];
                if !tag.trim_start().starts_with("Script") {
                    continue;
                }
                let Some(file) = attr(tag, "file") else {
                    continue;
                };
                if !file.to_ascii_lowercase().ends_with(".lua") {
                    continue;
                }
                if let Some(bytes) = super::read(&format!("{dir}/{}", file.replace('\\', "/"))) {
                    harvest(&String::from_utf8_lossy(&bytes), &mut out);
                }
            }
        }
        out
    }

    /// The later line wins (a template is a `HashMap::insert`, a function an overwrite), so a
    /// function or template of ours that a later chain entry redeclares is dead while still on
    /// disk. Ours overriding a stock one from a later line is not checked here.
    #[test]
    fn nothing_we_ship_is_shadowed_by_a_later_chain_entry() {
        let _data = benilla_formats::wow_data_or_skip!();
        let toc = &super::super::manifest::manifest_files();
        let mut ours: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        let mut shadowed: Vec<String> = Vec::new();
        for entry in toc.iter() {
            let names = declared_by(entry);
            if super::is_chain_entry(entry) {
                for n in names {
                    if let Some(file) = ours.remove(&n) {
                        shadowed.push(format!("{n}  (ours in {file}, the chain's in {entry})"));
                    }
                }
            } else {
                for n in names {
                    ours.insert(n, entry.clone());
                }
            }
        }
        shadowed.sort();
        assert!(
            shadowed.is_empty(),
            "dead copies — declared by one of ours, then overwritten by a later chain entry:\n  {}",
            shadowed.join("\n  ")
        );
    }

    /// An inherited template nothing declares is only a warning: the frame is built bare, with none
    /// of the template's regions, children or `<Scripts>`, so its `<OnLoad>` state stays nil.
    #[test]
    fn every_template_the_manifest_inherits_is_declared_by_the_manifest() {
        let _data = benilla_formats::wow_data_or_skip!();
        let toc = &super::super::manifest::manifest_files();

        let mut declared: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut wanted: Vec<(String, String)> = Vec::new();
        for entry in toc.iter() {
            // `<Include>` counts: the stock toc lists two `*Templates.xml`; the rest arrive with
            // the window that includes them, as `HonorFrame.xml` does `HonorFrameTemplates.xml`.
            let mut text = String::new();
            for src in entry_sources(entry) {
                text.push_str(&src);
                text.push('\n');
            }
            if text.is_empty() {
                continue;
            }
            for chunk in text.split('<').skip(1) {
                let Some(end) = chunk.find('>') else { continue };
                let tag = &chunk[..end];
                if tag.contains("virtual=\"true\"") {
                    if let Some(n) = tag_attr(tag, "name") {
                        declared.insert(n);
                    }
                }
                if let Some(list) = tag_attr(tag, "inherits") {
                    for name in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        wanted.push((name.to_string(), entry.clone()));
                    }
                }
            }
        }

        // Templates a load-on-demand addon declares, inherited only inside a virtual template the
        // inheriting code instantiates after loading that addon.
        const LOAD_ON_DEMAND: &[(&str, &str)] = &[(
            "AchievementIconFrameTemplate",
            // `AlertFrames.lua` runs `AchievementFrame_LoadUI()` before it creates an
            // `AchievementAlertFrameTemplate` frame.
            "Blizzard_AchievementUI",
        )];
        let mut missing: Vec<String> = wanted
            .into_iter()
            .filter(|(n, _)| !declared.contains(n))
            .filter(|(n, _)| !LOAD_ON_DEMAND.iter().any(|(t, _)| t == n))
            .map(|(n, e)| format!("{n}  (inherited in {e})"))
            .collect();
        missing.sort();
        missing.dedup();
        assert!(
            missing.is_empty(),
            "the manifest inherits templates it never loads — the frames are built BARE, with no \
             scripts, and nothing errors:\n  {}",
            missing.join("\n  ")
        );
    }

    /// One `name="…"`-style attribute out of a raw tag, matched only at a token boundary.
    fn tag_attr(tag: &str, key: &str) -> Option<String> {
        let pat = format!("{key}=\"");
        let mut from = 0;
        while let Some(i) = tag[from..].find(&pat) {
            let at = from + i;
            let boundary = at == 0
                || tag[..at]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_whitespace());
            let rest = &tag[at + pat.len()..];
            if boundary {
                return rest.find('"').map(|j| rest[..j].to_string());
            }
            from = at + pat.len();
        }
        None
    }

    /// The LoadOnDemand `Blizzard_*` addons the interface reaches: each one a
    /// `UIParentLoadAddOn("…")` literal names in our files or a chain entry's sources
    /// (`UIParent.lua`'s `*_LoadUI` loaders, `UIOptionsFrame.lua`'s combat-text load). Like the
    /// stock toc, the manifest has no row for them.
    fn reached_addons() -> Vec<String> {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/ui");
        let mut out: Vec<String> = Vec::new();
        for entry in &super::super::manifest::manifest_files() {
            let texts = if super::is_chain_entry(entry) {
                entry_sources(entry)
            } else {
                std::fs::read_to_string(dir.join(entry))
                    .into_iter()
                    .collect()
            };
            for text in texts {
                let text = strip_comments(&text);
                for (i, _) in text.match_indices("UIParentLoadAddOn(\"Blizzard_") {
                    let rest = &text[i + "UIParentLoadAddOn(\"".len()..];
                    if let Some(end) = rest.find('"') {
                        let name = rest[..end].to_string();
                        if !out.contains(&name) {
                            out.push(name);
                        }
                    }
                }
            }
        }
        out.sort();
        out
    }

    /// Every chain file the shipped interface loads, in load order: the manifest's chain entries,
    /// then each reached addon's files in its own toc order.
    fn gated_chain_entries() -> Vec<String> {
        let mut out: Vec<String> = super::core()
            .expect("the player's FrameXML.toc")
            .toc
            .files
            .iter()
            .filter(|f| super::is_chain_entry(f))
            .cloned()
            .collect();
        for name in reached_addons() {
            let bytes =
                super::read(&format!("Interface/AddOns/{name}/{name}.toc")).unwrap_or_else(|| {
                    panic!("{name}: reached by UIParentLoadAddOn, not on the chain")
                });
            let toc = benilla_ui::toc::Toc::parse(&benilla_ui::source::decode(&bytes));
            for file in &toc.files {
                out.push(format!(
                    "Interface\\AddOns\\{name}\\{}",
                    file.replace('/', "\\")
                ));
            }
        }
        out
    }

    fn entry_sources(entry: &str) -> Vec<String> {
        fn read_one(path: &str, chain: bool) -> Option<String> {
            if chain {
                let bytes = super::read(&path.replace('\\', "/"))?;
                return Some(String::from_utf8_lossy(&bytes).into_owned());
            }
            std::fs::read_to_string(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("assets/ui")
                    .join(path),
            )
            .ok()
        }
        let chain = super::is_chain_entry(entry);
        let dir = {
            let p = entry.replace('\\', "/");
            p.rsplit_once('/').map(|(d, _)| d.to_string())
        };
        let mut out = Vec::new();
        let mut queue = vec![entry.to_string()];
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        while let Some(path) = queue.pop() {
            if !seen.insert(path.clone()) {
                continue;
            }
            let Some(text) = read_one(&path, chain) else {
                continue;
            };
            for chunk in text.split('<').skip(1) {
                let Some(end) = chunk.find('>') else { continue };
                let tag = &chunk[..end];
                // `<Include>` brings a sibling document and `<Script file=>` the code, where
                // nearly every `RegisterEvent` lives; both resolve in the entry's own folder.
                let kind = tag.trim_start();
                if !kind.starts_with("Include") && !kind.starts_with("Script") {
                    continue;
                }
                if let Some(file) = tag_attr(tag, "file") {
                    let next = match &dir {
                        Some(d) => format!("{d}/{}", file.replace('\\', "/")),
                        None => file.replace('\\', "/"),
                    };
                    queue.push(next);
                }
            }
            out.push(text);
        }
        out
    }

    /// A faux list follows its bar only through `FauxScrollFrame_OnVerticalScroll`
    /// (`UIPanelTemplates.lua:228`), called from the owner's own `<OnVerticalScroll>`; 1.12 has no
    /// `updateFunc` field. Without the handler the bar moves, the list never does, and nothing
    /// errors.
    #[test]
    fn every_faux_scroll_frame_declares_its_own_on_vertical_scroll() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/ui");
        let mut unwired: Vec<String> = Vec::new();
        let mut stale: Vec<String> = Vec::new();
        for file in std::fs::read_dir(&dir).expect("assets/ui").flatten() {
            let path = file.path();
            if path.extension().is_none_or(|e| e != "xml") {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).unwrap_or_default();

            for line in text.lines() {
                let code = line.trim_start();
                if code.starts_with("--") || code.starts_with("<!--") {
                    continue;
                }
                if code.contains(".updateFunc") && code.contains('=') && !code.contains("==") {
                    stale.push(format!("{name}: {}", code.trim()));
                }
            }

            // Each `<ScrollFrame … inherits="…FauxScrollFrameTemplate">` up to its close.
            let mut from = 0;
            while let Some(i) = text[from..].find("<ScrollFrame ") {
                let start = from + i;
                let Some(gt) = text[start..].find('>') else {
                    break;
                };
                let tag = &text[start..start + gt];
                from = start + gt;
                if !tag.contains("FauxScrollFrameTemplate") {
                    continue;
                }
                // A virtual template is not a list; each instance declares its own handler.
                if tag.contains("virtual=\"true\"") {
                    continue;
                }
                let Some(end) = text[start..].find("</ScrollFrame>") else {
                    continue;
                };
                let body = &text[start..start + end];
                if !body.contains("OnVerticalScroll") {
                    let who = tag_attr(tag, "name").unwrap_or_else(|| "?".into());
                    unwired.push(format!("{name}: {who}"));
                }
            }
        }
        assert!(
            unwired.is_empty(),
            "a faux list with no <OnVerticalScroll> — its bar moves and the list never follows:\n  {}",
            unwired.join("\n  ")
        );
        assert!(
            stale.is_empty(),
            "`frame.updateFunc` is our retired kit's field; the reference has none:\n  {}",
            stale.join("\n  ")
        );
    }
    /// `text` with every whitespace run before a `.` removed, so a chain rustfmt split across lines
    /// reads as one call.
    fn glue_chains(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut pending = String::new();
        for c in text.chars() {
            if c.is_whitespace() {
                pending.push(c);
            } else {
                if c != '.' {
                    out.push_str(&pending);
                }
                pending.clear();
                out.push(c);
            }
        }
        out.push_str(&pending);
        out
    }

    /// Every event a chain file registers is fired by something here or listed in `UNPRODUCED`. An
    /// event name is a plain string at both ends, so a listener nothing feeds is silent; a new one
    /// means a window migration brought it.
    #[test]
    fn every_event_a_chain_file_registers_has_a_producer() {
        let _data = benilla_formats::wow_data_or_skip!();

        // Names built at runtime, which a literal scan cannot see; each entry is a promise that
        // something fires it.
        const CONSTRUCTED: &[&str] = &[
            // `frames/unit.rs` builds `UNIT_{}` and `UNIT_MAX{}` over `power_token`'s six
            // resources.
            "UNIT_MANA",
            "UNIT_RAGE",
            "UNIT_FOCUS",
            "UNIT_ENERGY",
            "UNIT_HAPPINESS",
            "UNIT_RUNIC_POWER",
            "UNIT_MAXMANA",
            "UNIT_MAXRAGE",
            "UNIT_MAXFOCUS",
            "UNIT_MAXENERGY",
            "UNIT_MAXHAPPINESS",
            "UNIT_MAXRUNIC_POWER",
        ];

        // Registered by a chain file we load and fired by nothing here; each says why.
        // The 3.3.5a listeners still to be fed, by feature.
        const R_1: &str = "a 12340 event nothing here fires yet";
        const R_2: &str = "Real ID: 12340's Battle.net events, not built; a 3.3.5a server has no Battle.net service";
        const R_3: &str = "the knowledge base behind the help frame, not built";
        const R_4: &str = "movie playback and the Mac movie recorder, not built";
        const R_5: &str = "a prefix the stock Lua concatenates a power token onto; the built names are in CONSTRUCTED";
        const R_6: &str = "voice chat, not built";
        const UNPRODUCED: &[(&str, &str)] = &[
            // ── The stock `UIParent.lua`'s listeners first, then the other files' ──
            ("FRIENDLIST_SHOW", R_1),
            ("MAIL_LOCK_SEND_ITEMS", R_1),
            ("PET_BAR_HIDE", R_1),
            ("UPDATE_STEALTH", R_1),
            ("WOW_MOUSE_NOT_FOUND", R_1),
            ("BN_BLOCK_LIST_UPDATED", R_2),
            ("BN_CHAT_CHANNEL_CLOSED", R_2),
            ("BN_CHAT_CHANNEL_CREATE_FAILED", R_2),
            ("BN_CHAT_CHANNEL_CREATE_SUCCEEDED", R_2),
            ("BN_CHAT_CHANNEL_JOINED", R_2),
            ("BN_CHAT_CHANNEL_LEFT", R_2),
            ("BN_CONNECTED", R_2),
            ("BN_CUSTOM_MESSAGE_CHANGED", R_2),
            ("BN_CUSTOM_MESSAGE_LOADED", R_2),
            ("BN_DISCONNECTED", R_2),
            ("BN_FRIEND_ACCOUNT_OFFLINE", R_2),
            ("BN_FRIEND_ACCOUNT_ONLINE", R_2),
            ("BN_FRIEND_INFO_CHANGED", R_2),
            ("BN_FRIEND_INVITE_ADDED", R_2),
            ("BN_FRIEND_INVITE_LIST_INITIALIZED", R_2),
            ("BN_FRIEND_INVITE_REMOVED", R_2),
            ("BN_FRIEND_LIST_SIZE_CHANGED", R_2),
            ("BN_MATURE_LANGUAGE_FILTER", R_2),
            ("BN_NEW_PRESENCE", R_2),
            ("BN_REQUEST_FOF_FAILED", R_2),
            ("BN_REQUEST_FOF_SUCCEEDED", R_2),
            ("BN_SELF_ONLINE", R_2),
            ("BN_TOON_NAME_UPDATED", R_2),
            ("KNOWLEDGE_BASE_ARTICLE_LOAD_FAILURE", R_3),
            ("KNOWLEDGE_BASE_ARTICLE_LOAD_SUCCESS", R_3),
            ("KNOWLEDGE_BASE_QUERY_LOAD_FAILURE", R_3),
            ("KNOWLEDGE_BASE_QUERY_LOAD_SUCCESS", R_3),
            ("KNOWLEDGE_BASE_SERVER_MESSAGE", R_3),
            ("KNOWLEDGE_BASE_SETUP_LOAD_FAILURE", R_3),
            ("KNOWLEDGE_BASE_SETUP_LOAD_SUCCESS", R_3),
            ("KNOWLEDGE_BASE_SYSTEM_MOTD_UPDATE", R_3),
            ("MOVIE_COMPRESSING_PROGRESS", R_4),
            ("MOVIE_RECORDING_PROGRESS", R_4),
            ("MOVIE_UNCOMPRESSED_MOVIE", R_4),
            ("UNIT_", R_5),
            ("UNIT_MAX", R_5),
            ("VOICE_CHANNEL_STATUS_UPDATE", R_6),
            ("VOICE_CHAT_ENABLED_UPDATE", R_6),
            ("VOICE_LEFT_SESSION", R_6),
            ("VOICE_PLATE_START", R_6),
            ("VOICE_PLATE_STOP", R_6),
            ("VOICE_PUSH_TO_TALK_START", R_6),
            ("VOICE_PUSH_TO_TALK_STOP", R_6),
            ("VOICE_SELF_MUTE", R_6),
            ("VOICE_SESSIONS_UPDATE", R_6),
            ("VOICE_START", R_6),
            ("VOICE_STATUS_UPDATE", R_6),
            ("VOICE_STOP", R_6),
            (
                "BILLING_NAG_DIALOG",
                "UIParent.lua — the subscription-time nag; vmangos never sends it",
            ),
            (
                "IGR_BILLING_NAG_DIALOG",
                "UIParent.lua — the internet-cafe billing nag, likewise never sent",
            ),
            (
                "TRADE_REQUEST",
                "UIParent.lua — the trade ASK dialog, and the one entry on this list that is \
                 UNPRODUCEABLE rather than unbuilt: the 5875 client registers the event and \
                 signals it from NOWHERE (a whole-image census: no signal site passes its id, \
                 `0x11d`), so StaticPopupDialogs[\"TRADE\"] is \
                 dead code THERE too, and benilla leaves it unproduced: \
                 producing this would be a divergence, not a fix",
            ),
            (
                "CLOSE_WORLD_MAP",
                "WorldMapFrame.lua — the engine-side close the reference fires when the map is \
                 shut from outside its own frame; benilla closes the map through the frame's own \
                 hide path only",
            ),
            ("DISPLAY_SIZE_CHANGED", "the four paperdoll files"),
            (
                "SHOW_COMPARE_TOOLTIP",
                "PaperDollFrame.lua — the second `TRADE_REQUEST`: event 377 is \
                 registered in 5875 and signalled from NOWHERE (zero fire sites in the whole \
                 image), so this listener is dead code THERE \
                 too. benilla once fired it, and later drove the plates itself on a \
                 shift-held hover; both were supersets. Nothing in this engine seats a \
                 shopping plate now — the reference's own callers do (`MerchantFrame.xml:63-80`, \
                 the auction rows), which is the whole of the compare in 1.12.1. Producing this \
                 event would be a divergence, not a fix",
            ),
            ("SYSMSG", "UIErrorsFrame.lua"),
            (
                "ZONE_UNDER_ATTACK",
                "ChatFrame.lua — the stock frame formats the line on this event; benilla writes \
                 `SMSG_ZONE_UNDER_ATTACK`'s line straight to the channel windows \
                 (`frames::chat::broadcast`) and fires nothing",
            ),
        ];

        let mut fired: std::collections::HashSet<String> =
            CONSTRUCTED.iter().map(|s| (*s).to_string()).collect();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .join("crates");
        let caps = |lit: &str| {
            !lit.is_empty()
                && lit
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
        };
        // The event-name table an indirect fire reads: `"EVENT", vec!`, a match arm
        // `=> "EVENT",`, or a lone `"EVENT"` as a block arm's value.
        let scan_arms = |text: &str, fired: &mut std::collections::HashSet<String>| {
            const SHAPE: &str = "\", vec!";
            for (i, _) in text.match_indices(SHAPE) {
                let before = &text[..i];
                let Some(q) = before.rfind('"') else { continue };
                let lit = &before[q + 1..];
                if caps(lit) {
                    fired.insert(lit.to_string());
                }
            }
            let lines: Vec<&str> = text.lines().map(str::trim).collect();
            for (i, t) in lines.iter().enumerate() {
                let (t, arm_value) = match t.find("=> \"") {
                    Some(k) => (t[k + 3..].trim_end_matches(','), true),
                    None => (*t, false),
                };
                let Some(lit) = t.strip_prefix('"').and_then(|x| x.strip_suffix('"')) else {
                    continue;
                };
                if arm_value && caps(lit) {
                    fired.insert(lit.to_string());
                    continue;
                }
                let arm = i > 0
                    && lines[i - 1].ends_with('{')
                    && lines.get(i + 1).is_some_and(|n| n.starts_with('}'));
                if arm && caps(lit) {
                    fired.insert(lit.to_string());
                }
            }
        };
        // An indirect fire names a const or a function, whose literal may live in another file
        // (`frames::chat::event::event_name`, for the fire in `frames::chat::frames`).
        let mut indirect: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut texts: Vec<String> = Vec::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    let text = std::fs::read_to_string(&p).unwrap_or_default();
                    // rustfmt splits a long chain at its dots, so the three shapes are matched
                    // with the whitespace before each `.` removed.
                    let text = glue_chains(&text);
                    // A verb's own event, `model.raise(name, args)`, fires too.
                    const CALLS: [&str; 3] = [
                        concat!("fire_event", "("),
                        concat!("fire_event_into", "("),
                        concat!(".raise", "("),
                    ];
                    let mut fires_indirectly = false;
                    for call in CALLS {
                        let mut from = 0;
                        while let Some(i) = text[from..].find(call) {
                            let at = from + i + call.len();
                            from = at;
                            let rest = text[at..].trim_start();
                            let rest = rest.strip_prefix("lua,").map_or(rest, str::trim_start);
                            if let Some(body) = rest.strip_prefix('"') {
                                if let Some(end) = body.find('"') {
                                    fired.insert(body[..end].to_string());
                                }
                            } else {
                                fires_indirectly = true;
                                let ident: String = rest
                                    .chars()
                                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                                    .collect();
                                if !ident.is_empty() {
                                    indirect.insert(ident);
                                }
                            }
                        }
                    }
                    if fires_indirectly {
                        scan_arms(&text, &mut fired);
                    }
                    // A fire reaches its name through tables, matches and the engines' own queues
                    // as often as through a literal argument, so every upper-snake literal outside
                    // a comment counts. A test's synthetic names and the gates' own lists never do.
                    let path = p.to_string_lossy();
                    let listing = ["test", "gate", "reference_ui.rs"]
                        .iter()
                        .any(|k| path.contains(k));
                    if !listing {
                        for line in text.lines() {
                            // A GlobalStrings key shares its event's spelling and fires nothing.
                            if line.contains("global_string") {
                                continue;
                            }
                            let code = line.split("//").next().unwrap_or_default();
                            for (k, lit) in code.split('"').enumerate() {
                                if k % 2 == 1 && lit.len() > 3 && caps(lit) {
                                    fired.insert(lit.to_string());
                                }
                            }
                        }
                    }
                    texts.push(text);
                }
            }
        }
        for text in &texts {
            for ident in &indirect {
                let decl = format!("const {ident}: &str = \"");
                if let Some(k) = text.find(&decl) {
                    let body = &text[k + decl.len()..];
                    if let Some(end) = body.find('"') {
                        fired.insert(body[..end].to_string());
                    }
                }
                if text.contains(&format!("fn {ident}(")) {
                    scan_arms(text, &mut fired);
                }
            }
        }

        let mut dead: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        for entry in &gated_chain_entries() {
            for text in entry_sources(entry) {
                let mut from = 0;
                while let Some(i) = text[from..].find("RegisterEvent(") {
                    let at = from + i + "RegisterEvent(".len();
                    from = at;
                    let rest = text[at..].trim_start();
                    if let Some(body) = rest.strip_prefix('"') {
                        if let Some(end) = body.find('"') {
                            let ev = &body[..end];
                            if !fired.contains(ev) {
                                dead.entry(ev.to_string()).or_insert_with(|| entry.clone());
                            }
                        }
                    }
                }
            }
        }

        let expected: std::collections::HashSet<&str> =
            UNPRODUCED.iter().map(|(e, _)| *e).collect();
        let surprises: Vec<String> = dead
            .iter()
            .filter(|(e, _)| !expected.contains(e.as_str()))
            .map(|(e, f)| format!("{e}  (registered in {f})"))
            .collect();
        assert!(
            surprises.is_empty(),
            "a chain file listens for an event NOTHING fires, and it is not one of the known gaps \
             — a window migration brought a listener with no producer:\n  {}",
            surprises.join("\n  ")
        );

        let fixed: Vec<&str> = UNPRODUCED
            .iter()
            .map(|(e, _)| *e)
            .filter(|e| !dead.contains_key(*e))
            .collect();
        assert!(
            fixed.is_empty(),
            "these now HAVE a producer — take them out of UNPRODUCED so the list keeps meaning \
             what it says:\n  {fixed:?}"
        );
    }

    /// Seats a player before a probe loads the manifest, as the live client always has one by
    /// then: the stock macro window formats `UnitName("player")` into a tab label in its `OnLoad`,
    /// and without a player that raises like a load failure.
    fn seat_a_player(s: &mut UiScript) {
        super::super::test_ui::seat_login(s);
    }

    /// The secure-handler files and `BNConversations.lua` run to their end: each calls a global at
    /// file scope (`newproxy`, `BNGetMaxPlayersInConversation`), and a raise there leaves every
    /// global after it nil.
    #[test]
    fn the_secure_handler_and_conversation_files_load_whole() {
        let _data = benilla_formats::wow_data_or_skip!();
        let mut s = UiScript::new().expect("VM");
        s.set_screen_size(1024.0, 768.0);
        seat_a_player(&mut s);
        let failures = super::super::manifest::load_default_ui(&s);
        let ours: Vec<&String> = failures
            .iter()
            .filter(|f| {
                [
                    "RestrictedEnvironment.lua",
                    "RestrictedFrames.lua",
                    "RestrictedExecution.lua",
                    "SecureHandlers.lua",
                    "BNConversations.lua",
                ]
                .iter()
                .any(|file| f.contains(file))
            })
            .collect();
        assert!(ours.is_empty(), "{ours:#?}");
        // The last global function each file defines.
        for name in ["SecureHandler_OnLoad", "BNConversationButton_UpdateTarget"] {
            assert!(
                s.eval::<bool>(&format!("return type({name}) == \"function\""))
                    .unwrap(),
                "{name}"
            );
        }
        assert_eq!(
            s.eval::<i64>("return BN_CONVERSATION_MAX_CHANNEL_MEMBERS == nil and 1 or 0")
                .unwrap(),
            1,
            "no Real ID, so the cap reads nil as on the reference"
        );
    }

    /// The installed secure handlers require real XML protection, including its explicit bit.
    #[test]
    fn secure_templates_execute_and_wrap_scripts_with_protected_headers() {
        let _data = benilla_formats::wow_data_or_skip!();
        let mut s = UiScript::new().expect("VM");
        s.set_screen_size(1024.0, 768.0);
        seat_a_player(&mut s);
        let _ = super::super::manifest::load_default_ui(&s);
        let before = s.errors().len();
        s.run(
            r#"
            local parent = CreateFrame("Frame")
            local header = CreateFrame("Frame", nil, parent, "SecureHandlerBaseTemplate")
            local a,b = header:IsProtected(); assert(a == 1 and b == 1)
            local a,b = parent:IsProtected(); assert(a == 1 and b == nil)
            SecureHandlerExecute(header, 'self:SetAttribute("executed", 17)')
            assert(header:GetAttribute("executed") == 17)
            local button = CreateFrame("Button", nil, nil, "SecureActionButtonTemplate")
            SecureHandlerWrapScript(button, "OnClick", header,
                'owner:SetAttribute("clicked", true)')
            button:Click()
            assert(header:GetAttribute("clicked") == true)
            local ok,err = pcall(SecureHandlerWrapScript, button, "OnClick", parent, '')
            assert(not ok and string.find(err, "explicitly protected"))
            "#,
        )
        .unwrap();
        assert_eq!(s.errors().len(), before, "{:?}", s.errors());
    }

    /// The stock handle's binding methods (`RestrictedFrames.lua`, `HANDLE:SetBinding` and kin)
    /// run from a wrapped click's secure snippet in combat (#370): a plain override and a spell
    /// override stand over the saved binding, `ClearBinding` takes one key back, and
    /// `ClearBindings` restores the saved one.
    #[test]
    fn the_stock_handle_binding_methods_override_and_restore() {
        let _data = benilla_formats::wow_data_or_skip!();
        let mut s = UiScript::new().expect("VM");
        s.set_screen_size(1024.0, 768.0);
        seat_a_player(&mut s);
        let _ = super::super::manifest::load_default_ui(&s);
        let before = s.errors().len();
        s.run(
            r#"
            SetBinding("F7", "JUMP")
            local header = CreateFrame("Frame", nil, UIParent, "SecureHandlerBaseTemplate")
            BindButton = CreateFrame("Button", "BindButton", UIParent, "SecureActionButtonTemplate")
            BindButton:RegisterForClicks("AnyUp")
            SecureHandlerWrapScript(BindButton, "OnClick", header, [[
                if button == "LeftButton" then
                    owner:SetBinding(false, "F7", "TOGGLEAUTORUN")
                    owner:SetBindingSpell(true, "F8", "Fireball")
                    owner:SetBindingClick(false, "F9", "BindButton", "RightButton")
                    owner:SetBindingMacro(false, "F10", 3)
                    owner:SetBindingItem(false, "F11", "Hearthstone")
                elseif button == "RightButton" then
                    owner:ClearBinding("F8")
                else
                    owner:ClearBindings()
                end
            ]])
            "#,
        )
        .unwrap();
        s.set_regen_enabled(false);
        s.run(r#"BindButton:Click("LeftButton")"#).unwrap();
        let action = |s: &UiScript, key: &str| -> String {
            s.eval(&format!("return GetBindingAction('{key}', true)"))
                .unwrap()
        };
        assert_eq!(action(&s, "F7"), "TOGGLEAUTORUN", "{:?}", s.errors());
        assert_eq!(action(&s, "F8"), "SPELL Fireball");
        assert_eq!(action(&s, "F9"), "CLICK BindButton:RightButton");
        assert_eq!(action(&s, "F10"), "MACRO 3");
        assert_eq!(action(&s, "F11"), "ITEM Hearthstone");
        assert_eq!(
            s.eval::<String>("return GetBindingAction('F7')").unwrap(),
            "JUMP",
            "the saved binding is untouched underneath"
        );
        s.run(r#"BindButton:Click("RightButton")"#).unwrap();
        assert_eq!(action(&s, "F8"), "");
        assert_eq!(action(&s, "F7"), "TOGGLEAUTORUN");
        s.run(r#"BindButton:Click("MiddleButton")"#).unwrap();
        assert_eq!(action(&s, "F7"), "JUMP", "the saved binding is back");
        assert!(s.override_bindings().is_empty());
        assert_eq!(s.errors().len(), before, "{:?}", s.errors());
    }

    /// The stock secure code's two `GetRect` callers run clean (#1270): a restricted snippet
    /// reads its frame handle's rect (`RestrictedFrames.lua`), and the hover driver reads every
    /// frame `RegisterAutoHide` lists, each update (`SecureHoverDriver.lua`), hiding the frame
    /// once the cursor has been off it for the delay.
    #[test]
    fn the_stock_get_rect_callers_run_clean() {
        let _data = benilla_formats::wow_data_or_skip!();
        let mut s = UiScript::new().expect("VM");
        s.set_screen_size(1024.0, 768.0);
        seat_a_player(&mut s);
        let _ = super::super::manifest::load_default_ui(&s);
        let before = s.errors().len();
        s.run(
            r#"
            RectHeader = CreateFrame("Frame", nil, UIParent, "SecureHandlerBaseTemplate")
            RectHeader:SetWidth(100) RectHeader:SetHeight(50)
            RectHeader:SetPoint("BOTTOMLEFT", UIParent, "BOTTOMLEFT", 200, 300)
            "#,
        )
        .unwrap();
        s.resolve();
        s.run(
            r#"
            SecureHandlerExecute(RectHeader,
                'local l, b, w, h = self:GetRect() self:SetAttribute("rect", l .. "," .. b .. "," .. w .. "," .. h)')
            AutoHideBox = CreateFrame("Frame", "AutoHideBox", UIParent, "SecureHandlerBaseTemplate")
            AutoHideBox:SetWidth(40) AutoHideBox:SetHeight(40) AutoHideBox:SetPoint("CENTER")
            RegisterAutoHide(AutoHideBox, 0.1)
            "#,
        )
        .unwrap();
        assert_eq!(
            s.eval::<String>("return RectHeader:GetAttribute('rect')")
                .unwrap(),
            "200,300,100,50"
        );
        s.resolve();
        // The countdown starts when the cursor leaves the box it was on: the driver's updates
        // then read the box's rect and hide it after 0.1 s.
        s.mouse_move(512.0, 384.0);
        s.tick(0.05);
        assert!(s.eval::<bool>("return AutoHideBox:IsShown() == 1").unwrap());
        s.mouse_move(10.0, 10.0);
        for _ in 0..10 {
            s.tick(0.05);
        }
        assert_eq!(s.errors().len(), before, "{:?}", s.errors());
        assert!(
            !s.eval::<bool>("return AutoHideBox:IsShown() == 1").unwrap(),
            "the driver hid the box"
        );
    }

    /// The stock UI's style attributes reach the flags their getters answer: every chat window's
    /// font is `indented` (`ChatFrame.xml:19`), and the aura and gear-set icons are `nonBlocking`
    /// (`BuffFrame.xml:8`, `PaperDollFrame.xml:154`), the second a button's normal-texture slot.
    #[test]
    fn the_stock_style_attributes_reach_their_getters() {
        let _data = benilla_formats::wow_data_or_skip!();
        let mut s = UiScript::new().expect("VM");
        s.set_screen_size(1024.0, 768.0);
        seat_a_player(&mut s);
        let _ = super::super::manifest::load_default_ui(&s);
        s.run(
            r#"CreateFrame("Button", "StyleAura", UIParent, "AuraButtonTemplate")
               CreateFrame("CheckButton", "StyleGearSet", UIParent, "GearSetPopupButtonTemplate")"#,
        )
        .unwrap();
        for (lua, what) in [
            (
                "ChatFrame1:GetIndentedWordWrap() == 1",
                "the chat font is indented",
            ),
            (
                "StyleAuraIcon:GetNonBlocking() == 1",
                "the aura icon is non-blocking",
            ),
            (
                "StyleGearSetIcon:GetNonBlocking() == 1",
                "the gear-set icon is non-blocking",
            ),
        ] {
            assert!(s.eval::<bool>(&format!("return {lua}")).unwrap(), "{what}");
        }
    }

    /// 1.12.1 producers still to remove, each with what replaces it; the list only shrinks.
    const STILL_1_12_EVENTS: &[(&str, &str)] = &[];

    /// Every event benilla fires exists in the 3.3.5a client: an event it can dispatch is a
    /// NUL-terminated string in `WoW.exe`, and a name missing there no stock listener can ever
    /// receive. Test files are skipped; they fire synthetic names (`E3`) on purpose.
    #[test]
    fn every_event_we_fire_is_an_event_the_reference_has() {
        let data = benilla_formats::wow_data_or_skip!();
        let exe = data.parent().expect("install root").join("WoW.exe");
        let Ok(bytes) = std::fs::read(&exe) else {
            eprintln!("skipping: no WoW.exe at {exe:?}");
            return;
        };

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .join("crates");
        let mut fired: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                if p.extension().is_none_or(|x| x != "rs") {
                    continue;
                }
                // A test's own synthetic events are not a surface we ship.
                if p.to_string_lossy().contains("test") {
                    continue;
                }
                let text = std::fs::read_to_string(&p).unwrap_or_default();
                // Every send: the VM's own, the handler queue's, and the per-token unit signals,
                // whose event is the first upper-case literal among the call's arguments. Split so
                // this file cannot match its own walker.
                const CALLS: [&str; 5] = [
                    concat!("fire_event", "("),
                    concat!(".fire", "("),
                    concat!("fire_unit_event", "("),
                    concat!("unit_signal", "("),
                    concat!("watch_signal", "("),
                ];
                let event_name = |n: &str| {
                    n.len() > 2
                        && n.bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                        && n.as_bytes()[0].is_ascii_uppercase()
                };
                for call in CALLS {
                    let mut from = 0;
                    while let Some(i) = text[from..].find(call) {
                        let at = from + i + call.len();
                        from = at;
                        // The call's arguments, to the statement's end.
                        let args = &text[at..];
                        let args = &args[..args.find(';').unwrap_or(args.len()).min(200)];
                        let Some(open) = args.find('"') else {
                            continue;
                        };
                        let body = &args[open + 1..];
                        if let Some(end) = body.find('"') {
                            if event_name(&body[..end]) {
                                fired
                                    .entry(body[..end].to_string())
                                    .or_insert_with(|| p.display().to_string());
                            }
                        }
                    }
                }
            }
        }
        assert!(
            fired.len() > 100,
            "the walker found only {} fired events — it stopped matching, which would make this \
             gate silently vacuous",
            fired.len()
        );

        let ghosts: Vec<String> = fired
            .iter()
            // A `BENILLA_` prefix marks an event as ours, never mistaken for a reference name.
            .filter(|(ev, _)| !ev.starts_with("BENILLA_"))
            .filter(|(ev, _)| !STILL_1_12_EVENTS.iter().any(|(e, _)| e == ev))
            .filter(|(ev, _)| {
                let needle: Vec<u8> = ev.bytes().chain(std::iter::once(0)).collect();
                !bytes.windows(needle.len()).any(|w| w == needle)
            })
            .map(|(ev, at)| format!("{ev}  (fired from {at})"))
            .collect();
        assert!(
            ghosts.is_empty(),
            "benilla fires {} event(s) the 3.3.5a client does not have — a 1.12.1 name, or one \
             invented here. Nothing in the stock UI can ever listen for these:\n  {}",
            ghosts.len(),
            ghosts.join("\n  ")
        );
        // A listed producer that is gone leaves the list.
        let stale: Vec<&str> = STILL_1_12_EVENTS
            .iter()
            .map(|(e, _)| *e)
            .filter(|e| !fired.contains_key(*e))
            .collect();
        assert!(
            stale.is_empty(),
            "no longer fired, drop them from the list: {stale:?}"
        );
    }
}
