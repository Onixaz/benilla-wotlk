//! Where interfaces come from: addon discovery under [`root`] and the load walk ([`AddonWalk`]).
//! An [`Addon`] is a name, a parsed `.toc` and the [`Source`] its files come from. The core
//! interface (the chain's own FrameXML) and benilla's layer (the compiled-in tree) are two more,
//! but not for the lifecycle: they load outside the addon load
//! ([`super::manifest::UiLoad`]), get no `ADDON_LOADED` and have no registry row.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use bevy::prelude::*;

use benilla_protocol::messages::AddonReply;
use benilla_ui::script::{EnableHash, EnableLists, ScriptValue, UiScript};
use benilla_ui::status::{self, Status};
use benilla_ui::toc::Toc;

use super::content;

/// The VM instruction bound for one addon's load, shared with the addon harness: about 50x the
/// corpus's heaviest (4M), so an addon that crosses it is in a runaway loop and fails alone.
pub(crate) const LOAD_INSTRUCTION_BUDGET: u64 = 200_000_000;

/// Where one interface's files come from.
#[derive(Clone)]
pub(super) enum Source {
    /// The layer's own files: the compiled-in tree, shadowed by `assets/ui` in a dev build.
    Builtin,
    /// The AddOns root on disk, not this addon's own folder: a request under `Interface/AddOns/`
    /// maps onto it, so a dependent can reach a shared library addon beside it.
    Dir(PathBuf),
    /// The player's patch chain ([`super::reference_ui`]), by full chain path, `/` and `\` alike.
    Chain,
}

/// One loadable interface: a name, its parsed manifest, and where its files come from.
#[derive(Clone)]
pub(super) struct Addon {
    /// The folder name (`"FrameXML"` for the core and `"benilla"` for the layer, which have no
    /// registry row): what the AddOn API keys on and what `ADDON_LOADED` carries.
    pub(super) name: String,
    /// The parsed `.toc`: the ordered file list plus every directive.
    pub(super) toc: Toc,
    source: Source,
}

impl Addon {
    /// An interface from an explicit source, for [`super::reference_ui::addon`].
    pub(super) fn new(name: String, toc: Toc, source: Source) -> Self {
        Addon { name, toc, source }
    }

    /// benilla's layer, [`super::manifest::LAYER_MANIFEST`], which is in the binary and so cannot
    /// be missing.
    pub(super) fn layer() -> Self {
        Self::shipped(super::manifest::LAYER_MANIFEST)
    }

    /// The interface one shipped `.toc` names.
    fn shipped(manifest: &str) -> Self {
        let toc = content::read(manifest)
            .map(|t| Toc::parse(&t))
            .unwrap_or_else(|| {
                error!("ui_script: {manifest} is not in the shipped UI — it will not load");
                Toc::default()
            });
        Addon {
            name: "benilla".to_string(),
            toc,
            source: Source::Builtin,
        }
    }

    /// One file's bytes, by a path already resolved into the source's path space. A `Dir` reads
    /// under the AddOns root, then the chain ([`read_addon_file`]); only the flat shipped tree falls
    /// back to the basename, which for a `Dir` would rescue an escaping path. Bytes, not text: a
    /// `.lua` reaches Lua as it is on disk.
    fn read(&self, req: &str) -> Option<Vec<u8>> {
        match &self.source {
            Source::Builtin => {
                let norm = req.replace('\\', "/");
                let base = norm.rsplit('/').next().unwrap_or(&norm).to_string();
                content::read(&norm)
                    .or_else(|| content::read(&base))
                    .map(String::into_bytes)
            }
            Source::Dir(root) => read_addon_file(root, req),
            Source::Chain => super::reference_ui::read(req),
        }
    }

    /// Whether this is a real addon (folder addon or `Blizzard_*` chain addon) that receives
    /// `(addon_name, addon_table)` varargs (`0x5f8200`), as opposed to core `FrameXML` (`0x52a980`),
    /// `GlueXML` (`0x4da5f0`), or benilla's shipped layer.
    fn is_real_addon(&self) -> bool {
        match &self.source {
            Source::Dir(_) => true,
            Source::Chain => {
                self.name != super::reference_ui::NAME
                    && self.name != super::reference_ui::GLUE_NAME
            }
            Source::Builtin => false,
        }
    }

    /// The base this addon's manifest entries resolve against: `Interface/AddOns/<Folder>` for a
    /// `Dir` and a chain `Blizzard_*` addon, empty for the shipped flat tree and the full chain
    /// paths of the in-game core and the glue.
    fn prefix(&self) -> String {
        match &self.source {
            Source::Chain
                if self.name == super::reference_ui::NAME
                    || self.name == super::reference_ui::GLUE_NAME =>
            {
                String::new()
            }
            Source::Builtin => String::new(),
            Source::Dir(_) | Source::Chain => format!("{ADDONS_PREFIX}{}", self.name),
        }
    }

    /// The chunk name, which addons parse: `"@%s"` over the resolved install path, built by the
    /// reference for every `.lua`, as for `<Script file=>`. Ace2 libraries find their addon by
    /// splitting a `debugstack` frame on `\AddOns\` (`AceDB-2.0.lua:742`). The shipped flat tree
    /// keeps [`benilla_ui::script::addon_chunk_name`].
    fn chunk_name(&self, file: &str, path: &str) -> String {
        match &self.source {
            Source::Builtin => benilla_ui::script::addon_chunk_name(&self.name, file),
            Source::Dir(_) | Source::Chain => format!("@{}", path.replace('/', "\\")),
        }
    }

    /// Load this addon's `.toc`-listed file at `index` as [`Addon::load`] does, reporting into
    /// `toc`, the `.toc`'s load record: one file a call, so a load can stop between files.
    /// `addon_table` is the load's private table ([`Addon::private_table`]), made once for all its
    /// files.
    fn load_file(
        &self,
        script: &UiScript,
        index: usize,
        toc: &mut Status,
        addon_table: Option<&mlua::Table>,
    ) -> Vec<String> {
        let file = std::slice::from_ref(&self.toc.files[index]);
        // A folder addon runs tainted; the core's and the chain's secure files carry no owner.
        if matches!(self.source, Source::Dir(_)) {
            return script.with_addon_owner(&self.name, || {
                self.load_files_with(script, file, toc, addon_table)
            });
        }
        self.load_files_with(script, file, toc, addon_table)
    }

    /// Load this addon's `.toc`-listed files, in listed order, reporting into `toc`, the `.toc`'s
    /// load record. Each error is logged as it happens and also returned, tagged
    /// `"<Addon>/<file>: <error>"`, for the tests to assert empty.
    #[cfg(test)]
    fn load(&self, script: &UiScript, toc: &mut Status) -> Vec<String> {
        // A folder addon runs tainted; the core's and the chain's secure files carry no owner.
        if matches!(self.source, Source::Dir(_)) {
            return script.with_addon_owner(&self.name, || {
                self.load_files_into(script, &self.toc.files, toc)
            });
        }
        self.load_files_into(script, &self.toc.files, toc)
    }

    /// [`Addon::load_files_into`] with the load record dropped.
    pub(super) fn load_files(&self, script: &UiScript, files: &[String]) -> Vec<String> {
        self.load_files_into(script, files, &mut Status::default())
    }

    /// [`Addon::load`] over an explicit slice. A manifest lists both kinds of file (the reference's
    /// `FrameXML.toc` opens with `GlobalStrings.lua`): a `.lua` runs as a chunk in the shared
    /// state, anything else is parsed as FrameXML and materialized. What the reference's `.toc`
    /// runner reports goes into `toc`: a file that did not open or parse, and each document's own
    /// record under its banner.
    pub(super) fn load_files_into(
        &self,
        script: &UiScript,
        files: &[String],
        toc: &mut Status,
    ) -> Vec<String> {
        let addon_table = self.private_table(script);
        self.load_files_with(script, files, toc, addon_table.as_ref())
    }

    /// One fresh private table for a real addon's load, shared by every `.lua` file the load runs
    /// (`0x5f8200`); `None` for the core and benilla's layer, whose files get no varargs.
    fn private_table(&self, script: &UiScript) -> Option<mlua::Table> {
        self.is_real_addon()
            .then(|| script.lua().create_table().expect("addon private table"))
    }

    /// [`Addon::load_files_into`] with the load's private table given, so a load run a file at a
    /// time keeps one table across its files.
    fn load_files_with(
        &self,
        script: &UiScript,
        files: &[String],
        toc: &mut Status,
        addon_table: Option<&mlua::Table>,
    ) -> Vec<String> {
        let mut failures = Vec::new();
        // The `<Include>` / `<Script file=>` provider; `read` is the sandbox.
        let provider = |req: &str| -> Option<Vec<u8>> { self.read(req) };
        for file in files {
            // Resolved once into the source's path space, for `read` and the loader alike.
            let path = benilla_ui::loader::join_ref(&self.prefix(), file);
            let Some(bytes) = self.read(&path) else {
                toc.report(status::FAILURE, status::missing(&path, is_lua(file)));
                let e = format!("{}/{file}: not found", self.name);
                // Severity follows whose manifest is wrong. Ours, or the core's (a shipped file, or
                // a `FrameXML.toc` row the player's chain lacks), is an ERROR. A player's addon is
                // the package's fault, which the reference skips silently, and an ERROR line fails
                // `smoke.sh`.
                match self.source {
                    Source::Builtin | Source::Chain => error!("ui_script: {e}"),
                    Source::Dir(_) => warn!("ui_script: {e}"),
                }
                // Retained for the player: the commonest way an addon fails with nothing on screen.
                script.report_load_failure(&e);
                failures.push(e);
                continue;
            };
            if is_lua(file) {
                // What `<Script file=>` gets: one chunk in the one global state, in manifest order,
                // as the addon load hands every listed file.
                let chunk_name = self.chunk_name(file, &path);
                let res = match addon_table {
                    Some(table) => {
                        script.run_chunk_named_with_addon(&bytes, &chunk_name, &self.name, table)
                    }
                    None => script.run_chunk_named(&bytes, &chunk_name),
                };
                match res {
                    Ok(()) => info!("ui_script: {}/{file} ran", self.name),
                    Err(e) => {
                        let host = format!("{}/{file}: {e}", self.name);
                        error!("ui_script: {host}");
                        // A script error: it reaches the player through the Lua error handler.
                        script.report_script_error(&host, &benilla_ui::script::lua_message(&e));
                        failures.push(host);
                    }
                }
                continue;
            }
            let doc = match benilla_ui::framexml::parse(&benilla_ui::source::decode(&bytes)) {
                Ok(d) => d,
                Err(e) => {
                    toc.report(status::FAILURE, status::unparsed(&path));
                    let e = format!("{}/{file}: {e}", self.name);
                    error!("ui_script: parsing {e}");
                    // No dialog, as the reference only logs it (FrameXML.log); still retained.
                    script.report_load_failure(&e);
                    failures.push(e);
                    continue;
                }
            };
            // The loader resolves relative references against the document's own directory, and
            // names the file a raise came from.
            let mut report = match addon_table {
                Some(table) => benilla_ui::loader::load_in_addon(
                    script, &doc, &path, &provider, &self.name, table,
                ),
                None => benilla_ui::loader::load_in(script, &doc, &path, &provider),
            };
            std::mem::take(&mut report.status).close_into(
                toc,
                script.framexml_debug(),
                status::file_banner(&path),
            );
            // `FrameXML_Debug` traces go to the log only: the reference files them at severity 0 in
            // a per-document record whose surface is untraced.
            for t in &report.traces {
                info!("ui_script({}/{file}): {t}", self.name);
            }
            for w in &report.warnings {
                warn!("ui_script({}/{file}): {w}", self.name);
                // Retained for `/errors` too, here because only this caller knows the file.
                script.report_warning(&format!("{}/{file}: {w}", self.name));
            }
            // A file the document names and the provider lacks is a `.toc` line naming no file:
            // never a script error, as the reference logs `Couldn't open %s` and carries on, but a
            // `failures` entry, so our boot tests catch one in a core or layer document.
            for m in &report.missing_files {
                let e = format!("{}/{file}: {m}", self.name);
                match self.source {
                    Source::Builtin | Source::Chain => error!("ui_script: {e}"),
                    Source::Dir(_) => warn!("ui_script: {e}"),
                }
                script.report_load_failure(&e);
                failures.push(e);
            }
            for (e, bare) in report.errors.iter().zip(&report.bare_errors) {
                error!("ui_script({}/{file}): {e}", self.name);
                let host = format!("{}/{file}: {e}", self.name);
                // A script error, as in the Lua arm; `_ERRORMESSAGE`'s IsVisible guard shows only
                // a burst's first, as in the reference.
                match bare {
                    Some(bare) => script.report_script_error(&host, bare),
                    None => script.report_load_failure(&host),
                }
                failures.push(host);
            }
            info!(
                "ui_script: {}/{file} loaded ({} frames materialized)",
                self.name, report.frames
            );
        }
        failures
    }
}

/// Whether a manifest entry is a Lua chunk: by extension, case-insensitively, with `\` a
/// separator like `/` (a `.toc` is written for a Windows client).
pub(crate) fn is_lua(entry: &str) -> bool {
    entry
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(entry)
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("lua"))
}

/// The one file namespace, install-relative, as in the reference: it answers a name from the
/// install tree's hash index, then the archive chain, after collapsing `..`. So an addon's
/// `..\Blizzard_AuctionUI\…` reaches the archive behind a `.pub`-only folder. Only a path under
/// `Interface/AddOns/` touches the filesystem, and never above the AddOns root.
pub(crate) fn read_addon_file(root: &Path, req: &str) -> Option<Vec<u8>> {
    under_addons(req)
        .and_then(|rel| benilla_ui::source::read_under(root, rel))
        .or_else(|| super::reference_ui::read(&req.replace('/', "\\")))
}

/// `req` with the `Interface/AddOns/` prefix stripped, or `None` without it; matched
/// case-insensitively, as the reference is a Windows client (`Interface\Addons\` is the same path).
fn under_addons(req: &str) -> Option<&str> {
    let rest = req.get(ADDONS_PREFIX.len()..)?;
    req.get(..ADDONS_PREFIX.len())
        .filter(|p| p.eq_ignore_ascii_case(ADDONS_PREFIX))
        .map(|_| rest)
}

/// A `Dir` addon's base before its folder name ([`Addon::prefix`]), `/`-separated as `join_ref` is.
const ADDONS_PREFIX: &str = "Interface/AddOns/";

/// The addon folder ([`crate::runtime::local_state::addons_dir`]): `<benilla-config>/AddOns/`, or a
/// drop-in `Wow.exe`'s `Interface\AddOns\`, as the reference reads; `None` under `$WOW_CAPTURE`.
/// Addon textures and fonts resolve onto it too.
pub(crate) fn root() -> Option<PathBuf> {
    crate::runtime::local_state::addons_dir()
}

/// The 23 `Blizzard_*` addons a 3.3.5a chain carries (`Interface\AddOns\Blizzard_*\*.toc`, all
/// `## Interface: 30300`), by folder name in ascending ASCII order. Probed against the chain.
const BLIZZARD_ADDONS: [&str; 23] = [
    "Blizzard_AchievementUI",
    "Blizzard_ArenaUI",
    "Blizzard_AuctionUI",
    "Blizzard_BarbershopUI",
    "Blizzard_BattlefieldMinimap",
    "Blizzard_BindingUI",
    "Blizzard_Calendar",
    "Blizzard_CombatLog",
    "Blizzard_CombatText",
    "Blizzard_DebugTools",
    "Blizzard_GMChatUI",
    "Blizzard_GMSurveyUI",
    "Blizzard_GlyphUI",
    "Blizzard_GuildBankUI",
    "Blizzard_InspectUI",
    "Blizzard_ItemSocketingUI",
    "Blizzard_MacroUI",
    "Blizzard_RaidUI",
    "Blizzard_TalentUI",
    "Blizzard_TimeManager",
    "Blizzard_TokenUI",
    "Blizzard_TradeSkillUI",
    "Blizzard_TrainerUI",
];

/// The Blizzard addons the chain carries as registry rows: the LoadOnDemand ones for
/// `UIParentLoadAddOn`, and `Blizzard_TokenUI`, which has no `## LoadOnDemand`, so the startup
/// walk loads it (`0x5f7ff0`).
fn chain_addons() -> Vec<Addon> {
    BLIZZARD_ADDONS
        .iter()
        .filter_map(|name| {
            let bytes = super::reference_ui::read(&format!("Interface/AddOns/{name}/{name}.toc"))?;
            let toc = Toc::parse(&benilla_ui::source::decode(&bytes));
            Some(Addon {
                name: (*name).to_string(),
                toc,
                source: Source::Chain,
            })
        })
        .collect()
}

/// Every registered addon in registration order, the archive pass before the loose folders and a
/// name's first registration winning: the addon scan walks each archive's `(listfile)` in line
/// order before the `FindFirstFileW` walk, and the registration returns on a name-hash hit and
/// tail-inserts. That order is the Lua index space, and in the one shared Lua state it decides
/// whose copy of a global wins.
fn discover() -> Vec<Addon> {
    // The archive pass, in `BLIZZARD_ADDONS` order: the shipped `patch.MPQ` listfile's too.
    let mut found = chain_addons();
    // The loose pass, minus the names the archive registered.
    let seen: HashSet<String> = found.iter().map(|a| a.name.to_ascii_lowercase()).collect();
    found.extend(
        discover_folder()
            .into_iter()
            .filter(|a| !seen.contains(&a.name.to_ascii_lowercase())),
    );
    found
}

/// Sort folder names into NTFS directory order. The reference's loose pass (`FindFirstFileW`) sorts
/// nothing, so its order is the host filesystem's, and the addon corpus was written against NTFS: a
/// directory's `$I30` index is ordered by `COLLATION_FILE_NAME`, UTF-16 units compared through
/// `$UpCase`, a tie broken by the raw units. With every addon in one Lua state, this order decides
/// which copy of a shared library wins. Sorted on every host, Windows included, so a capture and
/// the addon harness are deterministic.
pub(crate) fn sort_by_directory_order(names: &mut [String]) {
    names.sort_by_cached_key(|n| collation_key(n));
}

/// One name's `COLLATION_FILE_NAME` key: the upcased UTF-16 units, then the raw ones as the
/// tiebreak the rule specifies for names equal but for case.
fn collation_key(name: &str) -> (Vec<u16>, Vec<u16>) {
    let upper: String = name.chars().map(upcase_unit).collect();
    (
        upper.encode_utf16().collect(),
        name.encode_utf16().collect(),
    )
}

/// `$UpCase`'s mapping for one character, 1:1 or none: the table maps each of the 65536 UTF-16
/// units to one unit, so a character whose uppercase is longer (`ß` to `SS`) stays as it is.
fn upcase_unit(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => c,
    }
}

/// The player's own addons: every folder under the AddOns root with a `<Name>.toc`, in
/// [`sort_by_directory_order`].
pub(super) fn discover_folder() -> Vec<Addon> {
    let Some(root) = root() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Vec::new(); // no addon folder is the normal case, not an error
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .collect();
    sort_by_directory_order(&mut names);
    names
        .into_iter()
        .filter_map(|name| {
            let dir = root.join(&name);
            // A folder with no `<Name>.toc` is not an addon; the reference skips it silently too.
            let text = manifest_in(&dir, &name)?;
            Some(Addon {
                name,
                toc: Toc::parse(&text),
                // The root, not `dir`, so a sibling library addon is reachable.
                source: Source::Dir(root.clone()),
            })
        })
        .collect()
}

/// `<dir>/<name>.toc`, matched case-insensitively as on the reference's Windows filesystem
/// (`MyAddon/myaddon.toc` is an addon there). Decoded, not read as UTF-8: one cp1252 byte in a
/// `## Notes:` line must not make the addon vanish.
fn manifest_in(dir: &Path, name: &str) -> Option<String> {
    let want = format!("{name}.toc");
    let entry = std::fs::read_dir(dir).ok()?.flatten().find(|e| {
        e.file_name()
            .to_str()
            .is_some_and(|f| f.eq_ignore_ascii_case(&want))
    })?;
    let bytes = std::fs::read(entry.path()).ok()?;
    Some(benilla_ui::source::decode(&bytes).into_owned())
}

/// The AddOn API's registry row for one discovered addon.
fn info_for(addon: &Addon) -> benilla_ui::script::AddOnInfo {
    let mut info = info_from_toc(&addon.name, &addon.toc);
    info.chain = matches!(addon.source, Source::Chain);
    info
}

/// [`info_for`] once the server has replied: an addon it bans is marked, any addon, stock or not
/// (`0x5f79a0`).
fn info_under(addon: &Addon, reply: Option<&AddonReply>) -> benilla_ui::script::AddOnInfo {
    let mut info = info_for(addon);
    info.banned = reply.is_some_and(|reply| {
        crate::ui_host::banned_addons::refuses(reply, &addon.name, addon.toc.directive("Version"))
    });
    info
}

/// [`info_for`]'s body, shared with `addon_harness` so its survey seats the registry row
/// production does.
pub(crate) fn info_from_toc(name: &str, toc: &Toc) -> benilla_ui::script::AddOnInfo {
    benilla_ui::script::AddOnInfo {
        name: name.to_owned(),
        title: toc.directive("Title").map(str::to_owned),
        notes: toc.directive("Notes").map(str::to_owned),
        url: toc.directive("URL").map(str::to_owned),
        // `## Secure: 1` grants nothing; it only sets `GetAddOnInfo`'s security answer.
        secure: toc.directive("Secure").map(str::trim) == Some("1"),
        load_on_demand: toc.load_on_demand(),
        dependencies: toc.dependencies().into_iter().map(str::to_owned).collect(),
        directives: toc.directives.clone(),
        files: toc.files.clone(),
        saved_variables: toc
            .list("SavedVariables")
            .into_iter()
            .map(str::to_owned)
            .collect(),
        saved_variables_per_character: toc
            .list("SavedVariablesPerCharacter")
            .into_iter()
            .map(str::to_owned)
            .collect(),
        // Visible to `GetAddOnInfo(index)` until `SMSG_ADDON_INFO` hides it: the server's verdict
        // on a `## Secure:` record, not a directive.
        hidden: false,
        banned: false,       // `info_under`'s
        enabled: true,       // until the enable state says otherwise
        saved_enabled: true, // re-stamped from `enabled` at registration
        loaded: false,
        // The version gate's dword: the leading integer, 0 when absent (out of date, not unknown).
        interface: toc.interface_version(),
        chain: false, // `info_for` stamps the chain rows; the harness's rows are folder addons
    }
}

/// Parse `AddOns.txt` as the enable-state read (`0x5f91e0`) does: tokens split on `\r`, `\n` and
/// `"`, each `<AddOnName>: <value>` at its first `:`, spaces skipped; `disabled` in any case
/// disables, any other value enables, and a token with no name or no value is skipped.
fn parse_enable_state(text: &str) -> Vec<(String, bool)> {
    text.split(['\r', '\n', '"'])
        .filter_map(|line| {
            let (name, state) = line.split_once(':')?;
            let (name, state) = (name.trim(), state.trim());
            (!name.is_empty() && !state.is_empty())
                .then(|| (name.to_string(), !state.eq_ignore_ascii_case("disabled")))
        })
        .collect()
}

/// The file as the enable-state write writes it, `"%s: %s\r\n"` a row (`0xa1d8e8`).
fn render_enable_state(states: &[(String, bool)]) -> String {
    let mut out = String::new();
    for (name, enabled) in states {
        out.push_str(name);
        out.push_str(if *enabled {
            ": enabled\r\n"
        } else {
            ": disabled\r\n"
        });
    }
    out
}

/// Where this character's enable state lives, or `None` with no identity yet / no install.
pub(crate) fn enable_state_path(identity: Option<&(String, String)>) -> Option<PathBuf> {
    let (realm, character) = identity?;
    crate::runtime::local_state::addons_state_path(realm, character)
}

// ── The enable store: the reference's `ADDONSTATELIST` ──

/// The reference's addon-state list: a node per character in `SMSG_CHAR_ENUM` order, rebuilt whole
/// (then a callback fills a node per record through the per-character load), each holding that
/// character's enable hash. A character with no file is an empty node, whose enable bit is answered
/// from the others.
#[derive(Default)]
pub(crate) struct EnableStore {
    /// The nodes, in character-list order.
    lists: EnableLists,
}

impl EnableStore {
    /// A node per character, each from its own `AddOns.txt`; a character with none reads the
    /// account-wide file instead and is dirty (`0x5f9382`), so its first save writes its own; a
    /// character with neither still gets an empty node.
    pub(crate) fn load(realm: &str, characters: &[String]) -> Self {
        let read = |path: Option<PathBuf>| {
            path.and_then(|p| std::fs::read(p).ok())
                .map(|b| parse_enable_state(&benilla_ui::source::decode(&b)))
        };
        let nodes = characters
            .iter()
            .map(|character| {
                let id = (realm.to_string(), character.clone());
                let hash = match read(enable_state_path(Some(&id))) {
                    Some(rows) => EnableHash::from_rows(rows),
                    None => match read(crate::runtime::local_state::addons_state_account_path()) {
                        Some(rows) => EnableHash::from_account_rows(rows),
                        None => EnableHash::default(),
                    },
                };
                (character.clone(), hash)
            })
            .collect();
        Self {
            lists: EnableLists::new(nodes),
        }
    }

    /// The bit a character gets from the query with the compute flag (`0x5f7d70`): its explicit
    /// row, else the explicit rows' aggregate, else `## DefaultState`. No node at all, or no
    /// character, takes `## DefaultState`; from our callers a named character always has a node
    /// ([`store_nodes`]).
    pub(crate) fn enabled_for(
        &self,
        addon: &str,
        default_state: bool,
        character: Option<&str>,
    ) -> bool {
        match character {
            Some(c) => self.lists.state(addon, default_state, Some(c)) != 0,
            None => default_state,
        }
    }

    /// The setter: `None` is every node (the glue's All), a name its one node; a name with no node
    /// is a no-op, as the setter never creates one.
    #[cfg(test)]
    pub(crate) fn set(&mut self, addon: &str, character: Option<&str>, on: bool) {
        self.lists.set(addon, character, on);
    }

    /// The writer, glue `SaveAddOns`: each dirty node's file, rewritten from its hash; a clean node
    /// is skipped and its file left as it is.
    #[cfg(test)]
    pub(crate) fn save(&mut self, realm: &str) {
        for (name, rows) in self.lists.take_dirty() {
            write_enable_state(Some(&(realm.to_string(), name)), &rows);
        }
    }

    pub(crate) fn node(&self, character: &str) -> Option<&EnableHash> {
        self.lists.node(character)
    }

    /// The nodes as loaded, for the glue AddOns screen to answer and set live.
    fn into_lists(self) -> EnableLists {
        self.lists
    }
}

/// The store's nodes for a load: the realm's character list, plus the loading character when the
/// caller had no list to give (a test, a capture), so its own file is still read.
fn store_nodes(identity: Option<&(String, String)>, roster: &[String]) -> Vec<String> {
    let mut names = roster.to_vec();
    if let Some((_, character)) = identity {
        if !names.iter().any(|n| n.eq_ignore_ascii_case(character)) {
            names.push(character.clone());
        }
    }
    names
}

/// Write one character's enable hash as its whole file, a line per entry, as the writer creates it
/// afresh (`CREATE_ALWAYS`). The hash holds every row the file had, so an uninstalled addon's row
/// survives and a name keeps its spelling.
pub(crate) fn write_enable_state(identity: Option<&(String, String)>, rows: &[(String, bool)]) {
    let Some(path) = enable_state_path(identity) else {
        return; // no character picked, or no state folder
    };
    let created = !path.exists();
    match crate::runtime::local_state::write_atomic(&path, &render_enable_state(rows)) {
        Ok(()) => info!("addons: wrote {} ({} rows)", path.display(), rows.len()),
        Err(e) => warn!("addons: cannot write {}: {e}", path.display()),
    }
    // A file the writer creates drops the loose-file index; one it rewrites does not (`0x5f7750`,
    // `0x5f782a`).
    if created {
        crate::runtime::loose_files::drop_index();
    }
}

/// Write the current character's enable hash at shutdown, the reference's last step (after the
/// saved-variables files), only when a verb changed it this session.
pub(crate) fn save_enable_state(script: &UiScript, identity: Option<&(String, String)>) {
    if let Some(rows) = script.take_addon_enable_rows() {
        write_enable_state(identity, &rows);
    }
}

/// Write every loaded addon's saved variables at shutdown, as the addon unload (`0x5f5620`) does
/// after the flat files and before `AddOns.txt`: both `SavedVariables` folders are made, then each
/// loaded addon's declared set is written, with the one-time `.bak`, or its file deleted when it
/// declares none, the per-character one from the realm-less folder too (`0xa1d7e8`). An addon that
/// never loaded keeps its files. A name with a byte outside `[0-9A-Za-z_]` below `0x80` is not
/// written (`0x5f57e1`).
pub(crate) fn save_addon_variables(script: &mut UiScript, identity: Option<&(String, String)>) {
    let account = crate::runtime::local_state::addon_saved_account_dir();
    let character =
        identity.and_then(|(r, c)| crate::runtime::local_state::addon_saved_character_dir(r, c));
    let legacy = identity.and_then(|(_, c)| crate::runtime::local_state::addon_saved_legacy_dir(c));
    for dir in [&account, &character].into_iter().flatten() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Whether the save added a file or deleted one, which drops the loose-file index.
    let mut changed = false;
    for (name, account_names, character_names) in script.addon_saved_variable_sets() {
        let scopes = [
            (&account, &account_names, None),
            (&character, &character_names, legacy.as_ref()),
        ];
        for (dir, names, old_dir) in scopes {
            let Some(dir) = dir else { continue };
            let path = dir.join(format!("{name}.lua"));
            if names.is_empty() {
                for stale in
                    std::iter::once(path).chain(old_dir.map(|d| d.join(format!("{name}.lua"))))
                {
                    if stale.is_file() {
                        changed = true;
                        if std::fs::remove_file(&stale).is_ok() {
                            info!("ui_script: deleted {}", stale.display());
                        }
                    }
                }
                continue;
            }
            if script.saved_file_held(&path) {
                // It failed to load this session, so its globals are the addon's defaults, and
                // writing them would replace the player's file.
                warn!(
                    "ui_script: {} did not load this session — left as it is",
                    path.display()
                );
                continue;
            }
            let names: Vec<String> = names
                .iter()
                .filter(|n| {
                    n.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80)
                })
                .cloned()
                .collect();
            let body = script.saved_variables_bytes_for(&names);
            changed |= !path.exists();
            match crate::runtime::local_state::write_saved_file(&path, &body) {
                Ok(()) => info!("ui_script: wrote {}", path.display()),
                Err(e) => warn!("ui_script: cannot write {}: {e}", path.display()),
            }
        }
    }
    // A file created or deleted drops the loose-file index; one rewritten does not (`0x5f5921`,
    // `0x5f5889`, `0x5f5a3f`, `0x5f5a8d`, `0x5f5ab9`).
    if changed {
        crate::runtime::loose_files::drop_index();
    }
}

/// Seat the glue VM's AddOn registry: every discovered addon, the realm's per-character lists the
/// AddOns screen answers from (no character is logged in), and the array the server's
/// `SMSG_ADDON_INFO` builds, when it has answered. Nothing loads.
pub(crate) fn register_for_glue(
    script: &mut UiScript,
    realm: &str,
    roster: &[String],
    reply: Option<&AddonReply>,
) {
    let addons = discover();
    let infos: Vec<_> = addons.iter().map(|a| info_under(a, reply)).collect();
    let defaults = addons.iter().map(|a| a.toc.default_state()).collect();
    script.register_addons(infos, root(), None, None);
    // Seats each registry enable bit from the lists too, as the glue's loadable test asks them.
    script.set_glue_addon_enable(EnableStore::load(realm, roster).into_lists(), defaults);
    if let Some(reply) = reply {
        script.note_addon_info_reply(&reply.hidden);
    }
}

/// `SaveAddOns` on the glue (`0x4dcac0`): each dirty node's whole file, from its rows.
pub(crate) fn save_glue_addons(realm: &str, lists: &[benilla_ui::script::GlueAddonList]) {
    for list in lists {
        write_enable_state(
            Some(&(realm.to_string(), list.character.clone())),
            &list.rows,
        );
    }
}

/// Load every discovered third-party addon at world entry (the UI init), returning every load error
/// tagged by addon. `&mut` because each `ADDON_LOADED` fires ([`UiScript::fire_event`]) before the
/// next addon's files run, as in the reference.
#[cfg(test)]
pub(super) fn load_third_party(
    script: &mut UiScript,
    identity: Option<&(String, String)>,
    roster: &[String],
    version_check: bool,
) -> Vec<String> {
    let mut walk = AddonWalk::plan(identity, roster, version_check, None);
    walk.register(script);
    while walk.step(script) {}
    walk.into_failures()
}

/// The addon load as a resumable walk, a file a [`AddonWalk::step`], so the in-game UI load can
/// spread it over frames: the reference's TOC loader reports each file to the loading screen,
/// which repaints from inside the load (`0x814340` -> `0x40af90` -> `0x40a920`). The order is
/// [`AddonWalk::begin`]'s: dependencies depth first, as a recursion would take them.
pub(super) struct AddonWalk {
    addons: Vec<Addon>,
    /// The registry rows, handed to the VM by [`AddonWalk::register`].
    infos: Option<Vec<benilla_ui::script::AddOnInfo>>,
    store: EnableStore,
    /// The `(realm, character)` the walk was planned for.
    identity: Option<(String, String)>,
    state: Walk,
    /// The next top-level addon, in directory order.
    next: usize,
    /// The addons being loaded, the outermost first: what a recursion's call stack would hold.
    stack: Vec<Frame>,
    /// Files run so far.
    files_run: usize,
    /// How the last top-level addon's load ended.
    #[cfg(test)]
    last: Option<Result<(), ()>>,
}

/// One addon of [`AddonWalk::stack`] and how far its load has got.
struct Frame {
    addon: usize,
    stage: Stage,
}

/// An addon's load in [`Walk`]'s order.
enum Stage {
    /// Its optional dependencies, the next one's index.
    Optional(usize),
    /// Its required dependencies, the next one's index.
    Required(usize),
    /// Its `.toc` files, the next one's index, the `.toc`'s load record, and the load's private
    /// table, shared by every one of its files (`0x5f8200`).
    Files(usize, Status, Option<mlua::Table>),
}

/// What [`AddonWalk::begin`] made of a name.
enum Begun {
    /// Answered at once: loaded before, failed before, missing, disabled, out of date or a cycle.
    Answered(Result<(), ()>),
    /// Its load starts: a frame is on the stack.
    Started,
}

impl AddonWalk {
    /// Discover the addons and resolve each enable bit: no VM is touched.
    pub(super) fn plan(
        identity: Option<&(String, String)>,
        roster: &[String],
        version_check: bool,
        reply: Option<&AddonReply>,
    ) -> Self {
        let addons = discover();
        // Registered even when empty: `GetNumAddOns()` must answer 0, not a previous session's
        // list.
        let mut infos: Vec<_> = addons.iter().map(|a| info_under(a, reply)).collect();
        // Each enable bit through the reference's query: the character's explicit row, else what
        // the realm's other characters agree on, else the manifest's `## DefaultState`.
        let store = EnableStore::load(
            identity
                .map(|(realm, _)| realm.as_str())
                .unwrap_or_default(),
            &store_nodes(identity, roster),
        );
        let character = identity.map(|(_, c)| c.as_str());
        for (info, addon) in infos.iter_mut().zip(addons.iter()) {
            info.enabled = store.enabled_for(&info.name, addon.toc.default_state(), character);
        }
        let disabled: HashSet<String> = infos
            .iter()
            .filter(|i| !i.enabled)
            .map(|i| i.name.to_ascii_lowercase())
            .collect();
        let banned: HashSet<String> = infos
            .iter()
            .filter(|i| i.banned)
            .map(|i| i.name.to_ascii_lowercase())
            .collect();
        Self {
            addons,
            infos: Some(infos),
            store,
            identity: identity.cloned(),
            state: Walk {
                disabled,
                banned,
                version_check,
                ..Walk::default()
            },
            next: 0,
            stack: Vec::new(),
            files_run: 0,
            #[cfg(test)]
            last: None,
        }
    }

    /// The files the walk is expected to run: every enabled, current, non-LoadOnDemand addon's.
    /// An estimate for the loading bar: a failed dependency runs fewer.
    pub(super) fn planned_files(&self) -> usize {
        self.addons
            .iter()
            .filter(|a| {
                !a.toc.load_on_demand()
                    && !self.state.disabled.contains(&a.name.to_ascii_lowercase())
                    && !self.state.banned.contains(&a.name.to_ascii_lowercase())
                    && benilla_ui::script::addon_gate::version_reason(
                        a.toc.interface_version(),
                        self.state.version_check,
                    )
                    .is_none()
            })
            .map(|a| a.toc.files.len())
            .sum()
    }

    /// Files run so far.
    pub(super) fn files_run(&self) -> usize {
        self.files_run
    }

    /// Hand the registry and the enable state to the VM, before any addon file runs.
    pub(super) fn register(&mut self, script: &mut UiScript) {
        // Chain rows read their files off the player's patch chain.
        script.set_addon_chain_reader(Box::new(super::reference_ui::read));
        script.register_addons(
            self.infos.take().unwrap_or_default(),
            root(),
            crate::runtime::local_state::addon_saved_account_dir(),
            self.identity
                .as_ref()
                .and_then(|(r, c)| crate::runtime::local_state::addon_saved_character_dir(r, c)),
        );
        // The verbs write through the character's own hash, so logout saves only what they changed.
        script.set_addon_enable_hash(
            self.identity
                .as_ref()
                .and_then(|(_, c)| self.store.node(c))
                .cloned()
                .unwrap_or_default(),
        );
        if self.addons.is_empty() {
            return;
        }
        info!(
            "ui_script: {} addon(s) found: {}",
            self.addons.len(),
            self.addons
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    /// Run the walk up to its next file, and that file: `false` once every addon is done.
    pub(super) fn step(&mut self, script: &mut UiScript) -> bool {
        loop {
            if self.stack.is_empty() && !self.start_next(script) {
                return false;
            }
            if self.advance(script) {
                return true;
            }
        }
    }

    /// One move of the innermost addon's load: `true` when it ran a file.
    fn advance(&mut self, script: &mut UiScript) -> bool {
        {
            let Some(frame) = self.stack.last_mut() else {
                return false;
            };
            let addon = &self.addons[frame.addon];
            match &mut frame.stage {
                // Optional dependencies first: a failure is ignored, a present one still loads
                // first.
                Stage::Optional(i) => {
                    if let Some(dep) = addon
                        .toc
                        .optional_dependencies()
                        .get(*i)
                        .map(|d| d.to_string())
                    {
                        *i += 1;
                        let _ = self.begin(script, &dep);
                    } else {
                        frame.stage = Stage::Required(0);
                    }
                }
                // Hard dependencies: a failure aborts this addon and nothing else.
                Stage::Required(i) => {
                    if let Some(dep) = addon.toc.dependencies().get(*i).map(|d| d.to_string()) {
                        *i += 1;
                        if let Begun::Answered(Err(())) = self.begin(script, &dep) {
                            self.block(script, &dep);
                        }
                    } else {
                        self.state.loading.pop();
                        frame.stage =
                            Stage::Files(0, Status::default(), addon.private_table(script));
                    }
                }
                Stage::Files(i, toc, addon_table) => {
                    if *i < addon.toc.files.len() {
                        let failures = addon.load_file(script, *i, toc, addon_table.as_ref());
                        *i += 1;
                        self.state.failures.extend(failures);
                        self.files_run += 1;
                        return true;
                    }
                    let toc = std::mem::take(toc);
                    let index = frame.addon;
                    self.state.finish(script, &self.addons[index], toc);
                    self.complete(script, Ok(()));
                }
            }
        }
        false
    }

    /// Start the next top-level addon; `false` when none is left.
    fn start_next(&mut self, script: &mut UiScript) -> bool {
        while let Some(addon) = self.addons.get(self.next) {
            self.next += 1;
            // `## LoadOnDemand: 1` waits for `LoadAddOn`: the reference loads only records whose
            // LoadOnDemand byte is 0.
            if addon.toc.load_on_demand() {
                info!(
                    "ui_script: {} is LoadOnDemand — not loaded (no LoadAddOn() yet)",
                    addon.name
                );
                continue;
            }
            // Re-armed per addon, so one runaway cannot fail every addon after it; a dependency
            // chain loads under its dependent's arming, as in the harness's survey.
            script.set_instruction_budget(LOAD_INSTRUCTION_BUDGET);
            let name = addon.name.clone();
            if let Begun::Started = self.begin(script, &name) {
                return true;
            }
            self.log_spent(script, &name);
        }
        false
    }

    /// A heavy load gets a line: this counter is what the budget was chosen from.
    fn log_spent(&self, script: &UiScript, name: &str) {
        let spent = script.instructions_used();
        if spent > 1_000_000 {
            info!("ui_script: {name} spent {spent} VM instructions loading");
        }
    }

    /// Begin one addon's load by name: [`Walk::check`], then its frame.
    fn begin(&mut self, script: &mut UiScript, name: &str) -> Begun {
        // Key on the addon's own spelling: a `.toc` may name a dependency in any case, and keying
        // on the caller's would load the same addon twice.
        let Some(index) = self
            .addons
            .iter()
            .position(|a| a.name.eq_ignore_ascii_case(name))
        else {
            // Not installed: the caller decides whether that is fatal.
            return Begun::Answered(Err(()));
        };
        match self.state.check(script, &self.addons[index]) {
            Some(answer) => Begun::Answered(answer),
            None => {
                self.state.loading.push(self.addons[index].name.clone());
                self.stack.push(Frame {
                    addon: index,
                    stage: Stage::Optional(0),
                });
                Begun::Started
            }
        }
    }

    /// The innermost addon's required dependency `dep` did not load: it fails.
    fn block(&mut self, script: &mut UiScript, dep: &str) {
        self.state.loading.pop();
        let index = self.stack.last().expect("a blocked addon is loading").addon;
        let name = self.addons[index].name.clone();
        let e = format!("{name}: required dependency {dep} is missing or failed");
        error!("ui_script: {e}");
        // Retained for the player, who can usually fix it by installing the dependency.
        script.report_load_failure(&e);
        self.state.failures.push(e);
        self.state.failed.insert(name);
        self.complete(script, Err(()));
    }

    /// The innermost addon's load ended with `result`: its dependent takes it as a recursion's
    /// return value, and a top-level addon's end logs its cost.
    fn complete(&mut self, script: &mut UiScript, result: Result<(), ()>) {
        let done = self.stack.pop().expect("a loading addon");
        let Some(parent) = self.stack.last() else {
            #[cfg(test)]
            {
                self.last = Some(result);
            }
            let name = self.addons[done.addon].name.clone();
            self.log_spent(script, &name);
            return;
        };
        // An optional dependency's answer is ignored; a required one's failure blocks its
        // dependent.
        if let (Stage::Required(i), Err(())) = (&parent.stage, result) {
            let dep = self.addons[parent.addon]
                .toc
                .dependencies()
                .get(i - 1)
                .map(|d| d.to_string())
                .unwrap_or_default();
            self.block(script, &dep);
        }
    }

    /// Every load error so far, tagged by addon.
    pub(super) fn into_failures(self) -> Vec<String> {
        self.state.failures
    }
}

/// The walk's bookkeeping, for [`AddonWalk`].
#[derive(Default)]
struct Walk {
    loaded: HashSet<String>,
    /// Addons whose load failed, so a later dependent gets the same answer without a rerun.
    failed: HashSet<String>,
    /// The current dependency chain, for cycle detection and for naming the cycle when it happens.
    loading: Vec<String>,
    failures: Vec<String>,
    /// Addons the player turned off, lowercased; empty means every addon is enabled.
    disabled: HashSet<String>,
    /// Addons the server's reply bans, lowercased.
    banned: HashSet<String>,
    /// `checkAddonVersion`: when on, an addon whose `## Interface` is not exactly the client's is
    /// skipped like a disabled one, and a dependent gets `Err` (`DEP_INTERFACE_VERSION`); one below
    /// 20000 is skipped either way (`INCOMPATIBLE`).
    version_check: bool,
}

#[cfg(test)]
impl Walk {
    /// Load one addon of `all` by name, its dependencies first; `Err` means it did not load.
    fn load(&mut self, script: &mut UiScript, all: &[Addon], name: &str) -> Result<(), ()> {
        let mut walk = AddonWalk {
            addons: all.to_vec(),
            infos: None,
            store: EnableStore::default(),
            identity: None,
            state: std::mem::take(self),
            next: all.len(),
            stack: Vec::new(),
            files_run: 0,
            last: None,
        };
        let result = match walk.begin(script, name) {
            Begun::Answered(answer) => answer,
            Begun::Started => {
                while !walk.stack.is_empty() {
                    walk.advance(script);
                }
                walk.last.take().expect("the addon's load ended")
            }
        };
        *self = walk.state;
        result
    }
}

impl Walk {
    /// One addon's load, in the addon load's order: optional dependencies (failures ignored),
    /// required ones (a failure aborts only this addon), the `.toc` files in order, `Bindings.xml`,
    /// the account then per-character saved variables, then `ADDON_LOADED` (event 429), whose
    /// handlers see the restored values. The reference then loads the addons whose `## LoadWith`
    /// names this one; this walk does not.
    ///
    /// The checks ahead of a load: `Some` answers at once, `None` means the load goes ahead.
    fn check(&mut self, script: &mut UiScript, addon: &Addon) -> Option<Result<(), ()>> {
        let key = addon.name.as_str();
        if self.loaded.contains(key) {
            return Some(Ok(()));
        }
        if self.failed.contains(key) {
            return Some(Err(()));
        }
        // Disabled is the player's choice, not a failure: nothing is pushed to `failures`, and a
        // dependent still gets `Err` (the reference's `DEP_DISABLED`).
        if self.disabled.contains(&key.to_ascii_lowercase()) {
            info!("ui_script: {key} is disabled — not loaded");
            self.failed.insert(addon.name.clone());
            return Some(Err(()));
        }
        // Banned next (`0x5f7e90`), silent as a disabled one is; a dependent reads `DEP_BANNED`.
        if self.banned.contains(&key.to_ascii_lowercase()) {
            info!("ui_script: {key} is banned — not loaded");
            self.failed.insert(addon.name.clone());
            return Some(Err(()));
        }
        // The version arm, the load gate's check 6 (`0x5f7f17`): after the enable state, before
        // the dependency loop. Not a failure either: the AddOns screens show it, and the Load out
        // of date AddOns checkbox loads an out-of-date addon anyway, never an incompatible one.
        if let Some(reason) = benilla_ui::script::addon_gate::version_reason(
            addon.toc.interface_version(),
            self.version_check,
        ) {
            info!(
                "ui_script: {key} is {reason} (## Interface: {}, client {}) — not loaded",
                addon.toc.interface_version(),
                benilla_ui::script::addon_gate::CLIENT_INTERFACE
            );
            self.failed.insert(addon.name.clone());
            return Some(Err(()));
        }
        if self.loading.iter().any(|n| n == key) {
            let chain = self.loading.join(" → ");
            let e = format!("{key}: dependency cycle ({chain} → {key})");
            error!("ui_script: {e}");
            script.report_load_failure(&e);
            self.failures.push(e);
            self.failed.insert(addon.name.clone());
            return Some(Err(()));
        }
        None
    }

    /// The end of one addon's load, after its files ran into `toc`: the records, `Bindings.xml`,
    /// the saved variables, then `ADDON_LOADED`.
    fn finish(&mut self, script: &mut UiScript, addon: &Addon, toc: Status) {
        // The add-on's record: its `.toc`'s under that banner, then its own banner, merged into the
        // UI load's.
        let debug = script.framexml_debug();
        let mut own = Status::default();
        let toc_path = status::addon_toc_path(&addon.name);
        toc.close_into(&mut own, debug, status::toc_banner(&toc_path));
        let mut block = Status::default();
        own.close_into(&mut block, debug, status::addon_banner(&addon.name));
        script.report_load_status(block);
        // `Bindings.xml`, after the files whose functions a binding calls, through the addon's own
        // sandboxed reader; absent is normal.
        let bindings_xml = benilla_ui::loader::join_ref(&addon.prefix(), "Bindings.xml");
        if let Some(bytes) = addon.read(&bindings_xml) {
            let text = benilla_ui::source::decode(&bytes);
            // Its `<ModifiedClick>` rows too, after the core's (`0x562dd0` from the same loader).
            if let Ok(clicks) = benilla_ui::bindings_xml::parse_modified_clicks(&text) {
                script.register_modified_clicks(&clicks);
            }
            match benilla_ui::bindings_xml::parse(&text) {
                Ok(bindings) => script.register_addon_bindings(&addon.name, &bindings),
                Err(e) => {
                    let e = format!("{}/Bindings.xml: {e}", addon.name);
                    error!("ui_script: {e}");
                    script.report_load_failure(&e);
                    self.failures.push(e);
                }
            }
        }
        // The saved variables, account then per-character: after the files set their defaults,
        // before `ADDON_LOADED`.
        script.load_addon_saved_variables(&addon.name);
        self.loaded.insert(addon.name.clone());
        script.mark_addon_loaded(&addon.name);
        // `arg1` is the addon's own folder name, whatever case a dependent used. Marked loaded
        // first: the reference sets `[rec+0x18]`, so a handler's `IsAddOnLoaded` about itself is
        // true.
        script.fire_event("ADDON_LOADED", vec![ScriptValue::Str(addon.name.clone())]);
    }
}

/// [`load_third_party`] over the addons `names` in the AddOns folder `root`, every one enabled: the
/// chain's `Blizzard_*` rows registered ahead of the folder's, as [`discover`] orders them, the
/// folder's in directory order, then the startup walk, `LoadOnDemand` ones left for `LoadAddOn`
/// (the stock `UIParentLoadAddOn` among them). The corpus tests' load, through the client's own.
/// Returns the load errors.
#[cfg(test)]
pub(super) fn load_folder(script: &mut UiScript, root: &Path, names: &[&str]) -> Vec<String> {
    let mut names: Vec<String> = names.iter().map(|n| (*n).to_string()).collect();
    sort_by_directory_order(&mut names);
    let mut addons = chain_addons();
    addons.extend(names.iter().filter_map(|n| {
        let toc = Toc::parse(&manifest_in(&root.join(n), n)?);
        Some(Addon::new(n.clone(), toc, Source::Dir(root.to_path_buf())))
    }));
    script.set_addon_chain_reader(Box::new(super::reference_ui::read));
    script.register_addons(
        addons.iter().map(info_for).collect(),
        Some(root.to_path_buf()),
        None,
        None,
    );
    let mut state = Walk::default();
    for addon in &addons {
        if addon.toc.load_on_demand() {
            continue;
        }
        script.set_instruction_budget(LOAD_INSTRUCTION_BUDGET);
        let _ = state.load(script, &addons, &addon.name);
    }
    state.failures
}

#[cfg(test)]
mod tests {
    /// NTFS `$I30` order, not byte order: case folds away and `_` (0x5F) sorts after `Z` (0x5A).
    #[test]
    fn the_walk_orders_names_the_way_ntfs_lists_a_directory() {
        let mut names: Vec<String> = [
            "_LazyPig",
            "Zorlen",
            "zBar",
            "oRA2",
            "FuBar_TinyTipFu",
            "Fubar_EmoteFu",
            "!OmniCC",
            "Ace2",
            "AceGUI",
        ]
        .iter()
        .map(|s| (*s).to_string())
        .collect();
        sort_by_directory_order(&mut names);

        assert_eq!(
            names,
            vec![
                // `!` (0x21) sorts ahead of every letter.
                "!OmniCC",
                // The digit `2` (0x32) before `G` (0x47).
                "Ace2",
                "AceGUI",
                // Case folded: `E` < `T` decides it, not `u` vs `B`.
                "Fubar_EmoteFu",
                "FuBar_TinyTipFu",
                "oRA2",
                "zBar",
                "Zorlen",
                "_LazyPig",
            ]
        );

        // Byte order disagrees, so this fails if the key becomes `str`'s `Ord`.
        let mut plain = names.clone();
        plain.sort();
        assert_ne!(plain, names, "NTFS collation is not byte order");
    }

    /// The `COLLATION_FILE_NAME` tie: names equal but for case compare the raw units, uppercase
    /// (0x41) before lowercase (0x61), so a case-sensitive host still sorts deterministically.
    #[test]
    fn names_equal_but_for_case_break_the_tie_uppercase_first() {
        let mut names: Vec<String> = ["fubar", "FuBar", "FUBAR"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        sort_by_directory_order(&mut names);
        assert_eq!(names, vec!["FUBAR", "FuBar", "fubar"]);
    }

    /// `$UpCase` maps one unit to one: `ß` stays, where `to_uppercase` gives `SS`.
    #[test]
    fn the_upcase_fold_is_one_to_one_like_the_table_it_models() {
        assert_eq!(upcase_unit('a'), 'A');
        assert_eq!(upcase_unit('_'), '_');
        assert_eq!(upcase_unit('ß'), 'ß');
        assert_eq!(upcase_unit('é'), 'É');
    }

    /// The addon scan reads the archives before the loose folders, and returns on a name already
    /// registered.
    #[test]
    fn the_archive_pass_registers_first_and_wins_a_duplicate() {
        let _data = benilla_formats::wow_data_or_skip!();
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("scanorder");
        let chain = chain_addons();
        if chain.is_empty() {
            eprintln!("skipping: the chain carries no Blizzard addon rows");
            return;
        }
        let collide = chain[0].name.clone();
        write_addon(
            &home,
            &collide,
            "## Interface: 30300\n## Title: Impostor\n",
            &[],
        );
        write_addon(&home, "Loose", "## Interface: 30300\n", &[]);

        let found = discover();
        let names: Vec<&str> = found.iter().map(|a| a.name.as_str()).collect();

        let first_loose = names.iter().position(|n| *n == "Loose").expect("Loose");
        assert_eq!(
            first_loose,
            chain.len(),
            "the loose folder follows all {} archive rows: {names:?}",
            chain.len()
        );

        assert_eq!(
            names.iter().filter(|n| **n == collide).count(),
            1,
            "{collide} is registered once: {names:?}"
        );
        let row = found.iter().find(|a| a.name == collide).unwrap();
        assert!(
            matches!(row.source, Source::Chain),
            "the archive's copy won"
        );
        assert_ne!(
            row.toc.directive("Title"),
            Some("Impostor"),
            "the loose manifest did not overwrite the archive's"
        );
    }

    /// The registry's Blizzard rows are the built-ins the logon reports, name for name.
    #[test]
    fn the_blizzard_rows_are_the_stock_secure_addons() {
        let secure: Vec<&str> = benilla_protocol::messages::STOCK_SECURE_ADDONS_WOTLK
            .iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(secure, BLIZZARD_ADDONS);
    }

    /// Every 3.3.5a Blizzard addon is a chain-sourced row at 30300, LoadOnDemand but for
    /// `Blizzard_TokenUI`, and the core, the chain's `FrameXML.toc`, lists none.
    #[test]
    fn the_chain_carries_blizzards_addons_as_registry_rows() {
        let _data = benilla_formats::wow_data_or_skip!();
        let rows = chain_addons();
        let names: Vec<&str> = rows.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(
            names, BLIZZARD_ADDONS,
            "every Blizzard addon is on the chain"
        );
        for a in &rows {
            assert_eq!(
                a.toc.load_on_demand(),
                a.name != "Blizzard_TokenUI",
                "{} loads on demand",
                a.name
            );
        }
        for a in &rows {
            assert_eq!(
                a.toc.interface_version(),
                benilla_ui::script::addon_gate::CLIENT_INTERFACE,
                "{} is the client's version",
                a.name
            );
            assert!(
                matches!(a.source, Source::Chain),
                "{} comes off the chain",
                a.name
            );
            assert!(
                info_for(a).chain,
                "{}'s registry row is marked chain-sourced",
                a.name
            );
        }
        assert!(
            !super::super::reference_ui::core()
                .expect("the player's FrameXML.toc")
                .toc
                .files
                .iter()
                .any(|f| f.replace('/', "\\").starts_with("Interface\\AddOns\\")),
            "the core lists a Blizzard addon; the reference registers each from its own folder"
        );
    }

    use super::*;

    /// [`load_third_party`] on a VM with no FrameXML: the chain's one startup addon,
    /// `Blizzard_TokenUI`, needs the stock UI, so these walks read it as absent.
    fn load_bare(
        script: &mut UiScript,
        identity: Option<&(String, String)>,
        roster: &[String],
        version_check: bool,
    ) -> Vec<String> {
        let _hidden = super::super::reference_ui::fixture::lay(&[(
            "Interface/AddOns/Blizzard_TokenUI/Blizzard_TokenUI.toc",
            None,
        )]);
        load_third_party(script, identity, roster, version_check)
    }

    /// Build an addon over a temp AddOns root, so the walk can be tested without an install.
    fn dir_addon(root: &Path, name: &str, toc: &str) -> Addon {
        let folder = root.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(format!("{name}.toc")), toc).unwrap();
        Addon {
            name: name.to_string(),
            toc: Toc::parse(toc),
            source: Source::Dir(root.to_path_buf()),
        }
    }

    /// A sibling library addon is reachable (`Bagnon/src/main.xml` includes
    /// `..\..\BagBrother\core\core.xml`), the machine is not; paths go through `join_ref` first.
    #[test]
    fn the_sandbox_is_the_addons_root_not_one_addon() {
        use benilla_ui::loader::join_ref;
        let tmp =
            std::env::temp_dir().join(format!("benilla-addon-escape-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = tmp.join("AddOns");
        std::fs::create_dir_all(root.join("Probe/src")).unwrap();
        std::fs::create_dir_all(root.join("ProbeLib/core")).unwrap();
        std::fs::write(tmp.join("secret.txt"), "no").unwrap();
        std::fs::write(root.join("Probe/src/own.txt"), "yes").unwrap();
        std::fs::write(root.join("ProbeLib/core/lib.xml"), "sibling").unwrap();
        let addon = Addon {
            name: "Probe".into(),
            toc: Toc::default(),
            source: Source::Dir(root),
        };

        assert_eq!(addon.prefix(), "Interface/AddOns/Probe");
        let src = "Interface/AddOns/Probe/src";

        assert_eq!(
            addon.read(&join_ref(src, "own.txt")).as_deref(),
            Some(&b"yes"[..])
        );
        assert_eq!(
            addon
                .read(&join_ref(src, "..\\..\\ProbeLib\\core\\lib.xml"))
                .as_deref(),
            Some(&b"sibling"[..]),
            "a shared library addon must be reachable from the addon that includes it"
        );

        // Above the AddOns root touches no file: the collapsed path leaves `Interface/AddOns/` and
        // can only ask the archive chain. `secret.txt` beside the root is unreachable.
        assert!(addon.read(&join_ref(src, "../../../secret.txt")).is_none());
        assert!(addon
            .read(&join_ref("Interface/AddOns/Probe", "..\\secret.txt"))
            .is_none());
        assert!(
            addon
                .read(&join_ref(src, "../../../../../../../../etc/passwd"))
                .is_none(),
            "over-consuming `..` cannot walk out of the install either"
        );
        // `join_ref` re-roots a leading `/` at the base; with none it is a bare relative name, a
        // chain lookup that misses.
        assert_eq!(join_ref("", "/etc/hosts"), "etc/hosts");
        assert!(addon.read(&join_ref("", "/etc/hosts")).is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A `.toc`-listed `Bindings.xml` is walked as FrameXML, each `<Binding>` an unknown frame
    /// type, which the reference logs and carries on.
    #[test]
    fn a_toc_listed_bindings_xml_is_not_a_script_error() {
        let tmp =
            std::env::temp_dir().join(format!("benilla-addon-tocbindings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = tmp.join("AddOns");
        std::fs::create_dir_all(root.join("Probe")).unwrap();
        std::fs::write(
            root.join("Probe/Bindings.xml"),
            r#"<Bindings>
  <Binding name="PROBE_STEPUP" header="PROBE">ProbeStep_Inc()</Binding>
  <Binding name="PROBE_STEPDOWN">ProbeStep_Dec()</Binding>
</Bindings>"#,
        )
        .unwrap();
        std::fs::write(root.join("Probe/Probe.lua"), "PROBE_RAN = 1").unwrap();
        let addon = Addon {
            name: "Probe".into(),
            toc: Toc::parse("## Interface: 30300\nBindings.xml\nProbe.lua\n"),
            source: Source::Dir(root),
        };

        let script = UiScript::new().unwrap();
        let failures = addon.load(&script, &mut Status::default());
        assert!(
            failures.is_empty(),
            "a listed Bindings.xml costs log lines, not script errors: {failures:?}"
        );
        assert!(
            script.eval::<bool>("return PROBE_RAN == 1").unwrap(),
            "and the manifest carries on to the next line"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A `.toc` line resolves against the addon folder, `<Script file=X>` against
    /// `dirname(referrer)`, and both chunks are `"@%s"` of the path.
    #[test]
    fn an_xml_referenced_lua_is_named_like_a_toc_listed_one() {
        let tmp =
            std::env::temp_dir().join(format!("benilla-addon-chunkname-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = tmp.join("AddOns");
        std::fs::create_dir_all(root.join("Probe/Core")).unwrap();
        std::fs::write(
            root.join("Probe/listed.lua"),
            "LISTED = debugstack(1, 1, 0)",
        )
        .unwrap();
        std::fs::write(
            root.join("Probe/Core/viaxml.lua"),
            "VIAXML = debugstack(1, 1, 0)",
        )
        .unwrap();
        std::fs::write(
            root.join("Probe/Core/doc.xml"),
            r#"<Ui><Script file="viaxml.lua"/></Ui>"#,
        )
        .unwrap();
        let toc = "## Interface: 30300\nlisted.lua\nCore\\doc.xml\n";
        let addon = Addon {
            name: "Probe".into(),
            toc: Toc::parse(toc),
            source: Source::Dir(root),
        };

        let script = UiScript::new().unwrap();
        assert!(addon.load(&script, &mut Status::default()).is_empty());

        // The exact pattern the libraries run, on each file's own traceback.
        let folder = |global: &str| -> Option<String> {
            script
                .eval::<Option<String>>(&format!(
                    "local _,_,f = string.find({global} or \"\", \"\\\\AddOns\\\\(.-)\\\\\") return f"
                ))
                .unwrap()
        };
        assert_eq!(
            folder("LISTED").as_deref(),
            Some("Probe"),
            "a manifest-listed file has always been named right"
        );
        assert_eq!(
            folder("VIAXML").as_deref(),
            Some("Probe"),
            "and an XML-referenced one must be named the same way — this was nil"
        );
        // Both chunks carry the full install path that `\AddOns\` is split out of.
        for g in ["LISTED", "VIAXML"] {
            let frame = script.eval::<String>(&format!("return {g}")).unwrap();
            assert!(
                frame.contains("Interface\\AddOns\\Probe\\"),
                "{g} is named after the install path, not the AddOns root: {frame}"
            );
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_missing_required_dep_drops_only_its_dependent() {
        let tmp =
            std::env::temp_dir().join(format!("benilla-addon-deps-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let all = vec![
            dir_addon(&tmp, "Alone", "## Interface: 30300\n"),
            dir_addon(
                &tmp,
                "NeedsGhost",
                "## Interface: 30300\n## Dependencies: Ghost\n",
            ),
            dir_addon(
                &tmp,
                "WantsGhost",
                "## Interface: 30300\n## OptionalDeps: Ghost\n",
            ),
        ];
        let mut script = UiScript::new().unwrap();
        let mut w = Walk::default();
        for a in &all {
            let _ = w.load(&mut script, &all, &a.name);
        }
        assert!(w.loaded.contains("Alone"), "an independent addon loads");
        assert!(
            w.loaded.contains("WantsGhost"),
            "a MISSING OPTIONAL dependency must not block its dependent"
        );
        assert!(
            !w.loaded.contains("NeedsGhost"),
            "a missing REQUIRED dependency must block its dependent"
        );
        assert_eq!(
            w.failures.len(),
            1,
            "and reports exactly that one: {:?}",
            w.failures
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// End to end through `framexml::parse`, the loader and the VM: a `.toc`, an XML frame, an
    /// `<Include>`d file, a sibling library addon and Lua that calls a client-API global.
    #[test]
    fn a_third_party_addon_loads_from_a_folder_with_no_rust() {
        let tmp =
            std::env::temp_dir().join(format!("benilla-addon-e2e-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dir = tmp.join("ProbeAddon");
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(tmp.join("ProbeLib/core")).unwrap();
        // Bagnon's shape: the manifest names one file in a subfolder with a backslash path, which
        // reaches a sibling file by bare name and a shared library addon by `..\..`.
        std::fs::write(
            dir.join("ProbeAddon.toc"),
            "## Interface: 30300\n## Title: Probe\nsrc\\main.xml\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("src/main.xml"),
            r#"<Ui>
  <Include file="templates.xml"/>
  <Include file="..\..\ProbeLib\core\lib.xml"/>
  <Script file="core.lua"/>
  <Frame name="ProbeAddonFrame" parent="UIParent">
    <Size><AbsDimension x="100" y="50"/></Size>
    <Anchors><Anchor point="CENTER"/></Anchors>
    <Scripts><OnLoad>ProbeAddonLoaded = GetTime() ~= nil and ProbeAddonGreeting == 'hello'</OnLoad></Scripts>
  </Frame>
</Ui>"#,
        )
        .unwrap();
        std::fs::write(dir.join("src/core.lua"), "ProbeAddonGreeting = 'hello'\n").unwrap();
        std::fs::write(
            dir.join("src/templates.xml"),
            "<Ui><Script>ProbeAddonInclude = true</Script></Ui>",
        )
        .unwrap();
        // The library includes a file of its own by bare name, so the base follows the include.
        std::fs::write(
            tmp.join("ProbeLib/core/lib.xml"),
            "<Ui><Include file=\"deep.xml\"/><Script>ProbeLibLoaded = true</Script></Ui>",
        )
        .unwrap();
        std::fs::write(
            tmp.join("ProbeLib/core/deep.xml"),
            "<Ui><Script>ProbeLibDeep = true</Script></Ui>",
        )
        .unwrap();

        let addon = Addon {
            name: "ProbeAddon".into(),
            toc: Toc::parse(&std::fs::read_to_string(dir.join("ProbeAddon.toc")).unwrap()),
            source: Source::Dir(tmp.clone()),
        };
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        let failures = addon.load(&script, &mut Status::default());
        assert!(failures.is_empty(), "addon load errors: {failures:#?}");

        assert_eq!(
            script.eval::<bool>("return ProbeAddonInclude == true").ok(),
            Some(true),
            "a bare-name <Include> resolves against the including file's directory (src/), not \
             the addon root, which is where Bagnon's `templates.xml` is found"
        );
        assert_eq!(
            script.eval::<bool>("return ProbeLibLoaded == true").ok(),
            Some(true),
            "`..\\..\\ProbeLib\\core\\lib.xml` reaches a sibling addon, the shared-library \
             pattern a per-addon sandbox would block"
        );
        assert_eq!(
            script.eval::<bool>("return ProbeLibDeep == true").ok(),
            Some(true),
            "and the sibling's own bare-name <Include> resolved against ITS folder, so the base \
             follows the include tree down rather than staying on the includer"
        );
        assert_eq!(
            script
                .eval::<bool>("return ProbeAddonGreeting == 'hello'")
                .ok(),
            Some(true),
            "a <Script file=> ran, resolved the same relative way as an <Include>"
        );
        assert_eq!(
            script.eval::<bool>("return ProbeAddonLoaded == true").ok(),
            Some(true),
            "the frame's OnLoad ran, reached a client-API global (GetTime), AND saw the value the \
             manifest's earlier .lua file set — so the two kinds load into one shared state, in \
             manifest order"
        );
        assert_eq!(
            script
                .eval::<bool>("return getglobal('ProbeAddonFrame') ~= nil")
                .ok(),
            Some(true),
            "the addon's frame materialized under the same global namespace ours use"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn a_dependency_named_in_another_case_loads_once() {
        let tmp = std::env::temp_dir().join(format!(
            "benilla-addon-case-key-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // `Bump.xml` counts its own runs, so a second load is observable.
        let shared = tmp.join("Shared");
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::write(shared.join("Shared.toc"), "## Interface: 30300\nBump.xml\n").unwrap();
        std::fs::write(
            shared.join("Bump.xml"),
            "<Ui><Script>SharedLoads = (SharedLoads or 0) + 1</Script></Ui>",
        )
        .unwrap();
        let all = vec![
            Addon {
                name: "Shared".into(),
                toc: Toc::parse(&std::fs::read_to_string(shared.join("Shared.toc")).unwrap()),
                source: Source::Dir(tmp.clone()),
            },
            dir_addon(
                &tmp,
                "UpperDep",
                "## Interface: 30300\n## Dependencies: SHARED\n",
            ),
            dir_addon(
                &tmp,
                "LowerDep",
                "## Interface: 30300\n## Dependencies: shared\n",
            ),
        ];
        let mut script = UiScript::new().unwrap();
        let mut w = Walk::default();
        for a in &all {
            let _ = w.load(&mut script, &all, &a.name);
        }
        assert!(w.failures.is_empty(), "no failures: {:?}", w.failures);
        assert_eq!(
            script.eval::<i64>("return SharedLoads").ok(),
            Some(1),
            "the shared dependency's files ran exactly once"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A dependency cycle is reported once and does not recurse forever.
    #[test]
    fn a_dependency_cycle_is_caught() {
        let tmp =
            std::env::temp_dir().join(format!("benilla-addon-cycle-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let all = vec![
            dir_addon(&tmp, "Ping", "## Interface: 30300\n## Dependencies: Pong\n"),
            dir_addon(&tmp, "Pong", "## Interface: 30300\n## Dependencies: Ping\n"),
        ];
        let mut script = UiScript::new().unwrap();
        let mut w = Walk::default();
        for a in &all {
            let _ = w.load(&mut script, &all, &a.name);
        }
        assert!(w.loaded.is_empty(), "neither side of a cycle loads");
        assert!(
            w.failures.iter().any(|f| f.contains("cycle")),
            "the cycle is named: {:?}",
            w.failures
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn lua_entries_are_told_apart_from_framexml() {
        assert!(is_lua("Core.lua"));
        assert!(is_lua("Libs\\LibStub\\LibStub.LUA"));
        assert!(is_lua("deep/nested/file.Lua"));
        assert!(!is_lua("Frames.xml"));
        assert!(!is_lua("Bindings.XML"));
        assert!(!is_lua("README"));
        assert!(!is_lua("weird.lua.xml"));
    }

    /// A folder with no `.toc` is not an addon; one whose `.toc` differs only in case is.
    #[test]
    fn discovery_matches_the_manifest_case_insensitively() {
        let tmp =
            std::env::temp_dir().join(format!("benilla-addon-case-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("Cased")).unwrap();
        std::fs::create_dir_all(tmp.join("Bare")).unwrap();
        std::fs::write(tmp.join("Cased/cased.TOC"), "## Interface: 30300\n").unwrap();
        std::fs::write(tmp.join("Bare/notes.txt"), "not an addon").unwrap();
        assert!(manifest_in(&tmp.join("Cased"), "Cased").is_some());
        assert!(manifest_in(&tmp.join("Bare"), "Bare").is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    // ───────────────────────────── lifecycle events ─────────────────────────────

    /// A frame that appends `"<event>:<arg1>"` to `EventLog` for each event it registers, loaded as
    /// an addon file so the events travel a real addon's `<OnEvent>` path.
    fn recorder_xml(events: &[&str]) -> String {
        let registers: String = events
            .iter()
            .map(|e| format!("this:RegisterEvent(\"{e}\");"))
            .collect();
        format!(
            r#"<Ui>
  <Frame name="EventProbeFrame" parent="UIParent">
    <Scripts>
      <OnLoad>{registers}</OnLoad>
      <OnEvent>table.insert(EventLog, event .. ":" .. tostring((...)));</OnEvent>
    </Scripts>
  </Frame>
</Ui>"#
        )
    }

    fn event_log(script: &UiScript) -> Vec<String> {
        script
            .eval::<Vec<String>>("return EventLog")
            .expect("EventLog")
    }

    /// Addons guard their handler with `if arg1 == "MyAddon" then`, so a wrong `arg1` looks like
    /// the event never arriving.
    #[test]
    fn addon_loaded_carries_the_addons_own_name_and_fires_after_its_files() {
        let tmp =
            std::env::temp_dir().join(format!("benilla-addon-loaded-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dir = tmp.join("EventProbe");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("EventProbe.toc"),
            "## Interface: 30300\nprobe.lua\nprobe.xml\n",
        )
        .unwrap();
        // File-scope Lua runs before the event; its marker proves the order.
        std::fs::write(
            dir.join("probe.lua"),
            "EventLog = {}\ntable.insert(EventLog, \"files-ran\")\n",
        )
        .unwrap();
        std::fs::write(dir.join("probe.xml"), recorder_xml(&["ADDON_LOADED"])).unwrap();

        let all = vec![Addon {
            name: "EventProbe".into(),
            toc: Toc::parse(&std::fs::read_to_string(dir.join("EventProbe.toc")).unwrap()),
            source: Source::Dir(tmp.clone()),
        }];
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        let mut w = Walk::default();
        let _ = w.load(&mut script, &all, "EventProbe");
        assert!(w.failures.is_empty(), "load errors: {:?}", w.failures);

        assert_eq!(
            event_log(&script),
            vec!["files-ran", "ADDON_LOADED:EventProbe"],
            "the addon's own files run first, THEN ADDON_LOADED with its own folder name as arg1 \
             (the addon load: files)"
        );
    }

    /// FrameXML gets no `ADDON_LOADED` in the reference, and our interface loads like it, through
    /// [`super::manifest`] and never the walk; this loads both ways and reads the log.
    #[test]
    fn the_builtin_interface_never_fires_addon_loaded() {
        let tmp = std::env::temp_dir().join(format!(
            "benilla-addon-builtin-silent-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let dir = tmp.join("EventProbe");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("EventProbe.toc"),
            "## Interface: 30300\nprobe.xml\n",
        )
        .unwrap();
        std::fs::write(dir.join("probe.xml"), recorder_xml(&["ADDON_LOADED"])).unwrap();

        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        script.run("EventLog = {}").unwrap();

        let all = vec![Addon {
            name: "EventProbe".into(),
            toc: Toc::parse(&std::fs::read_to_string(dir.join("EventProbe.toc")).unwrap()),
            source: Source::Dir(tmp.clone()),
        }];
        let mut w = Walk::default();
        let _ = w.load(&mut script, &all, "EventProbe");
        // The core, loaded as production loads it: the chain's own toc, not the walk.
        let _ = super::super::manifest::load_core(&script);

        let log = event_log(&script);
        assert!(
            !log.iter().any(|e| e.contains("benilla")),
            "benilla must never appear in an ADDON_LOADED: {log:?}"
        );
        assert_eq!(
            log,
            vec!["ADDON_LOADED:EventProbe"],
            "exactly the one third-party addon announced itself"
        );
    }

    /// The UI init loads the addons (each `ADDON_LOADED`) and fires `VARIABLES_LOADED`;
    /// `PLAYER_LOGIN` comes after, on a fresh login from the player's create, on a `/reload`.
    #[test]
    fn the_ui_init_events_fire_in_the_reference_order() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp =
            std::env::temp_dir().join(format!("benilla-addon-order-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let home = tmp.join("benilla-config");
        let dir = home.join("Interface/AddOns").join("EventProbe");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("EventProbe.toc"),
            "## Interface: 30300\nprobe.xml\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("probe.xml"),
            recorder_xml(&["ADDON_LOADED", "VARIABLES_LOADED", "PLAYER_LOGIN"]),
        )
        .unwrap();

        // Hermetic: the state folder is the tempdir, so discovery finds only this addon.
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let _h = crate::runtime::local_state::test_env::EnvGuard::set(
            "BENILLA_HOME",
            home.to_str().unwrap(),
        );

        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        script.run("EventLog = {}").unwrap();
        let failures = load_bare(&mut script, None, &[], true);
        assert!(failures.is_empty(), "load errors: {failures:?}");
        crate::frames::lifecycle::finish_ui_load(&mut script);

        assert_eq!(
            event_log(&script),
            vec![
                "ADDON_LOADED:EventProbe",
                "VARIABLES_LOADED:nil",
                "PLAYER_LOGIN:nil",
            ],
            "every non-LoadOnDemand addon's ADDON_LOADED precedes VARIABLES_LOADED, which \
             precedes PLAYER_LOGIN"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    // ────────────────────────── the AddOn API and enable state ──────────────────────────

    /// An AddOns root under a temp `benilla-config`, `BENILLA_HOME` on it while the guard lives.
    fn hermetic_root(tag: &str) -> (PathBuf, crate::runtime::local_state::test_env::EnvGuard) {
        // The pid keeps two test binaries running at once from wiping each other's tree.
        let tmp =
            std::env::temp_dir().join(format!("benilla-addon-api-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let home = tmp.join("benilla-config");
        std::fs::create_dir_all(home.join("Interface/AddOns")).unwrap();
        let guard = crate::runtime::local_state::test_env::EnvGuard::set(
            "BENILLA_HOME",
            home.to_str().unwrap(),
        );
        (home, guard)
    }

    /// The load gate's check 6: exact `==` to 30300, a missing `## Interface` is 0 and
    /// incompatible, and a gated addon's dependent is blocked; `checkAddonVersion` off loads the
    /// out-of-date ones and still holds the incompatible one.
    #[test]
    fn the_version_gate_holds_the_walk_and_force_load_opens_it() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (home, _guard) = hermetic_root("version-gate");
        write_addon(
            &home,
            "Fresh",
            "## Interface: 30300\nmain.lua\n",
            &[("main.lua", "FreshRan = true\n")],
        );
        write_addon(
            &home,
            "Old",
            "## Interface: 30200\nmain.lua\n",
            &[("main.lua", "OldRan = true\n")],
        );
        write_addon(
            &home,
            "Silent",
            "main.lua\n", // no ## Interface: parses as 0, incompatible
            &[("main.lua", "SilentRan = true\n")],
        );
        write_addon(
            &home,
            "NeedsOld",
            "## Interface: 30300\n## Dependencies: Old\nmain.lua\n",
            &[("main.lua", "NeedsOldRan = true\n")],
        );

        let mut script = UiScript::new().unwrap();
        let failures = load_bare(&mut script, None, &[], true);
        assert!(
            failures.iter().any(|f| f.contains("NeedsOld")),
            "the gated dependency is the dependent's failure: {failures:?}"
        );
        assert_eq!(
            script.eval::<bool>("return FreshRan == true").ok(),
            Some(true)
        );
        assert_eq!(
            script
                .eval::<bool>("return OldRan == nil and SilentRan == nil")
                .ok(),
            Some(true),
            "out-of-date and incompatible addons are held by the gate"
        );
        assert_eq!(
            script.eval::<bool>("return NeedsOldRan == nil").ok(),
            Some(true),
            "…and so is their dependent (DEP_INTERFACE_VERSION territory)"
        );

        // Force-load: the same folder, with the checkbox's other state.
        let mut open = UiScript::new().unwrap();
        let failures = load_bare(&mut open, None, &[], false);
        assert!(failures.is_empty(), "force-load load errors: {failures:?}");
        assert_eq!(
            open.eval::<bool>("return OldRan == true and NeedsOldRan == true")
                .ok(),
            Some(true),
            "'Load out of date AddOns' loads the out-of-date addon and its dependent"
        );
        assert_eq!(
            open.eval::<bool>("return SilentRan == nil").ok(),
            Some(true),
            "but not an incompatible one (`0x5f7f25` returns before the check is read)"
        );
    }

    fn write_addon(home: &Path, name: &str, toc: &str, files: &[(&str, &str)]) {
        let dir = home.join("Interface/AddOns").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{name}.toc")), toc).unwrap();
        for (f, body) in files {
            std::fs::write(dir.join(f), body).unwrap();
        }
    }

    /// [`write_addon`] with raw bytes, for files that are not UTF-8.
    fn write_addon_bytes(home: &Path, name: &str, toc: &[u8], files: &[(&str, &[u8])]) {
        let dir = home.join("Interface/AddOns").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{name}.toc")), toc).unwrap();
        for (f, body) in files {
            std::fs::write(dir.join(f), body).unwrap();
        }
    }

    /// A cp1252 `.toc` is still a manifest, a BOM'd `.lua` runs, and a cp1252 `.lua` is found. Lua
    /// 5.0 strings are bytes and the reference hands `luaL_loadbuffer` the file unmodified, so a
    /// cp1252 literal keeps its byte length.
    #[test]
    fn an_addon_whose_files_are_not_utf8_still_loads() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (home, _guard) = hermetic_root("encoding");
        // `## Title:` holds a cp1252 a-umlaut (0xE4).
        let mut toc = b"## Interface: 30300\n## Title: Sch\xE4tze\nlocale.lua\nboot.lua\n".to_vec();
        toc.splice(0..0, [0xEFu8, 0xBB, 0xBF]); // and a BOM on the manifest too
        write_addon_bytes(
            &home,
            "Umlaut",
            &toc,
            &[
                ("locale.lua", &b"UmlautWord = \"Sch\xE4tze\"\n"[..]),
                // A BOM'd chunk: valid UTF-8, three bytes the lexer cannot start on.
                (
                    "boot.lua",
                    &b"\xEF\xBB\xBFUmlautLoaded = true\nUmlautLen = string.len(UmlautWord)\n"[..],
                ),
            ],
        );

        let mut script = UiScript::new().unwrap();
        let failures = load_bare(&mut script, None, &[], true);
        assert!(failures.is_empty(), "load errors: {failures:?}");

        // Discovery found it. One, not 23: `SMSG_ADDON_INFO` answers status 2 for the
        // chain's 22 secure rows, and the Lua index space drops them.
        seat_stock_addon_reply(&mut script);
        assert_eq!(script.eval::<i64>("return GetNumAddOns()").ok(), Some(1));
        assert_eq!(
            script
                .eval::<String>("return GetAddOnMetadata('Umlaut', 'Title')")
                .ok(),
            Some("Sch\u{e4}tze".to_string()),
            "the manifest's cp1252 title decoded to the glyph its author typed, not to nothing"
        );
        assert_eq!(
            script.eval::<bool>("return UmlautLoaded == true").ok(),
            Some(true),
            "a BOM'd .lua ran — the three-byte mark was stripped, not handed to the lexer"
        );
        // The cp1252 literal is still bytes, as in the reference.
        assert_eq!(
            script.eval::<i64>("return UmlautLen").ok(),
            Some(7),
            "`Sch\\xE4tze` is 7 bytes in the file and must be 7 bytes in Lua — transcoding the \
             chunk to UTF-8 would make it 8 and silently move every string.sub in the addon"
        );
    }

    /// A row for an addon not installed now survives the AddOns screen's write: the loader put it
    /// in the hash, and the writer writes the hash.
    #[test]
    fn the_addons_screen_write_keeps_the_rows_the_file_had() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (home, _guard) = hermetic_root("screenwrite");
        let id = ("Realm".to_string(), "Char".to_string());
        let path = enable_state_path(Some(&id)).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "Gone: disabled\nStays: enabled\n").unwrap();

        let mut store = EnableStore::load("Realm", &["Char".to_string()]);
        store.set("Stays", Some("char"), false);
        store.set("New", None, true);
        store.save("Realm");

        let written = std::fs::read_to_string(&path).unwrap();
        assert!(
            written.contains("Gone: disabled"),
            "an uninstalled addon's choice survives — {written:?}"
        );
        assert!(
            written.contains("Stays: disabled"),
            "the edit applied — {written:?}"
        );
        assert!(
            written.contains("New: enabled"),
            "a new row appended — {written:?}"
        );
        let _ = home;
    }

    /// Seat the `SMSG_ADDON_INFO` reply hiding the secure addons, as world entry does: the Lua
    /// index space does not exist until the server answers, as in the reference.
    fn seat_stock_addon_reply(script: &mut UiScript) {
        let hidden: Vec<String> = benilla_protocol::messages::STOCK_SECURE_ADDONS_WOTLK
            .iter()
            .map(|a| a.name.to_string())
            .collect();
        script.note_addon_info_reply(&hidden);
    }

    /// The in-game `GetAddOnInfo` answers seven values,
    /// `name, title, notes, enabled, loadable, reason, security`; glue's answers eight, with `url`
    /// at slot 4.
    #[test]
    fn get_addon_info_returns_the_manifests_own_title_and_notes() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("info");
        write_addon(
            &home,
            "Probe",
            "## Interface: 30300\n## Title: Probe Title\n## Notes: What it does\n## URL: http://example\n## Version: 1.2\n",
            &[],
        );
        let mut script = UiScript::new().unwrap();
        let _ = load_bare(&mut script, None, &[], true);

        // One, not 23: the chain's 22 secure rows are hidden by the reply.
        seat_stock_addon_reply(&mut script);
        assert_eq!(script.eval::<i64>("return GetNumAddOns()").ok(), Some(1));
        assert_eq!(
            script
                .eval::<Vec<String>>(
                    "local n,t,no,e,l,r,s,extra = GetAddOnInfo(1) \
                     return { n, t, no, tostring(e), tostring(l), tostring(r), s, \
                              tostring(extra) }"
                )
                .ok(),
            Some(vec![
                "Probe".into(),
                "Probe Title".into(),
                "What it does".into(),
                "1".into(),   // enabled: slot 4 in-game, where glue's binding has url
                "1".into(),   // loadable
                "nil".into(), // no reason: it loads
                "INSECURE".into(),
                // No eighth value in-game (glue's `newVersion`).
                "nil".into(),
            ])
        );
        // AceLibrary's guard, `local name, _, _, enabled, loadable = GetAddOnInfo(major)`: with
        // `url` in slot 4, `enabled` would be nil and Ace would silently skip its dependency.
        assert_eq!(
            script
                .eval::<bool>(
                    "local _, _, _, enabled, loadable = GetAddOnInfo('Probe') \
                     if enabled and loadable then return true else return false end"
                )
                .ok(),
            Some(true),
            "Ace's `if enabled and loadable` must pass for an enabled, loadable addon"
        );

        // Both spellings of the argument, and the raw directives.
        assert_eq!(
            script
                .eval::<String>("return (GetAddOnInfo('probe'))")
                .ok()
                .as_deref(),
            Some("Probe"),
            "index OR name, case-insensitively — the reference's verbs all take either"
        );
        assert_eq!(
            script
                .eval::<String>("return GetAddOnMetadata(1, 'Version')")
                .ok()
                .as_deref(),
            Some("1.2")
        );
        assert_eq!(
            script
                .eval::<bool>("return IsAddOnLoaded('Probe') == 1")
                .ok(),
            Some(true)
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// An addon the enable file does not mention loads, so a dropped-in folder just works.
    #[test]
    fn a_disabled_addon_does_not_load_and_an_unlisted_one_does() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("disable");
        write_addon(
            &home,
            "Off",
            "## Interface: 30300\nran.lua\n",
            &[("ran.lua", "OffRan = true")],
        );
        write_addon(
            &home,
            "On",
            "## Interface: 30300\nran.lua\n",
            &[("ran.lua", "OnRan = true")],
        );
        // "On" is absent from the file.
        std::fs::create_dir_all(home.join("WTF/Account/TESTACCT/Realm/Char")).unwrap();
        std::fs::write(
            home.join("WTF/Account/TESTACCT/Realm/Char/AddOns.txt"),
            "Off: disabled\r\n",
        )
        .unwrap();

        let mut script = UiScript::new().unwrap();
        let id = ("Realm".to_string(), "Char".to_string());
        let failures = load_bare(&mut script, Some(&id), &[], true);

        assert!(
            failures.is_empty(),
            "a disabled addon is a player's choice, never a load failure: {failures:?}"
        );
        assert_eq!(
            script.eval::<bool>("return OffRan == nil").ok(),
            Some(true),
            "the disabled addon's files must not have run"
        );
        assert_eq!(
            script.eval::<bool>("return OnRan == true").ok(),
            Some(true),
            "an addon the file never mentions is enabled — a dropped-in folder just works"
        );
        assert_eq!(
            script
                .eval::<Vec<String>>(
                    "local _,_,_,_,l,r = GetAddOnInfo('Off') return { tostring(l), tostring(r) }"
                )
                .ok(),
            Some(vec!["nil".into(), "DISABLED".into()]),
            "not loadable, with the reference's own reason token"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// `LoadAddOn` is synchronous: `UIParentLoadAddOn` uses the addon's frames on the next line.
    #[test]
    fn a_load_on_demand_addon_loads_only_when_asked() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("lod");
        write_addon(
            &home,
            "Demand",
            "## Interface: 30300\n## Title: Demand\n## LoadOnDemand: 1\nlate.lua\nlate.xml\n",
            &[
                ("late.lua", "DemandRan = true"),
                (
                    "late.xml",
                    "<Ui><Frame name=\"DemandFrame\" parent=\"UIParent\"><Scripts>\
                     <OnEvent>DemandEvent = ...</OnEvent></Scripts></Frame>\
                     <Script>DemandFrame:RegisterEvent(\"ADDON_LOADED\")</Script></Ui>",
                ),
            ],
        );
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        let _ = load_bare(&mut script, None, &[], true);

        // Discovered and described, not run; one row, the chain's 22 hidden by the reply.
        seat_stock_addon_reply(&mut script);
        assert_eq!(script.eval::<i64>("return GetNumAddOns()").ok(), Some(1));
        assert_eq!(
            script
                .eval::<bool>("return IsAddOnLoadOnDemand(1) == 1")
                .ok(),
            Some(true)
        );
        assert_eq!(
            script.eval::<bool>("return DemandRan == nil").ok(),
            Some(true),
            "a LoadOnDemand addon must not run at startup"
        );
        assert_eq!(
            script
                .eval::<bool>("return IsAddOnLoaded('Demand') == nil")
                .ok(),
            Some(true)
        );

        assert_eq!(
            script
                .eval::<Vec<String>>(
                    "local loaded, reason = LoadAddOn('Demand') \
                     return { tostring(loaded), tostring(reason), tostring(DemandRan), \
                              tostring(getglobal('DemandFrame') ~= nil) }"
                )
                .ok(),
            Some(vec!["1".into(), "nil".into(), "true".into(), "true".into()]),
            "LoadAddOn returns loaded=1 and its files have ALREADY run when it returns — the \
             reference's UIParentLoadAddOn uses the addon's frames on the next line"
        );
        assert_eq!(
            script
                .eval::<bool>("return IsAddOnLoaded('Demand') == 1")
                .ok(),
            Some(true)
        );
        // A demand load fires ADDON_LOADED too, at the same position: after the files.
        assert_eq!(
            script.eval::<String>("return DemandEvent").ok().as_deref(),
            Some("Demand"),
            "the addon's own frame, registered by its own XML, saw its own ADDON_LOADED"
        );
        // A second load is a no-op that still answers success, as the reference does.
        assert_eq!(
            script
                .eval::<String>("local l = LoadAddOn('Demand') return tostring(l)")
                .ok()
                .as_deref(),
            Some("1")
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// A runtime `LoadAddOn`'s misses are one block appended to `Logs\FrameXML.log`: the add-on's
    /// banner, its toc's, then each document by its own record, an included miss under its
    /// includer's banner.
    #[test]
    fn a_load_addon_appends_its_misses_as_one_block() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("lod-log");
        write_addon(
            &home,
            "Demand",
            "## Interface: 30300\n## LoadOnDemand: 1\nlate.xml\ngone.xml\ngone.lua\n",
            &[("late.xml", "<Ui><Include file=\"nope.xml\"/></Ui>")],
        );
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        let _ = load_bare(&mut script, None, &[], true);
        seat_stock_addon_reply(&mut script);
        assert!(script.take_load_log_writes().is_empty());
        script.run("LoadAddOn('Demand')").unwrap();
        assert_eq!(
            script.take_load_log_writes(),
            vec![benilla_ui::status::LogWrite::Append(
                [
                    "Loading add-on Demand",
                    "** Loading table of contents Interface\\AddOns\\Demand\\Demand.toc",
                    "++ Loading file Interface\\AddOns\\Demand\\late.xml",
                    "Couldn't open Interface\\AddOns\\Demand\\nope.xml",
                    "Couldn't open Interface\\AddOns\\Demand\\gone.xml",
                    "Error loading Interface\\AddOns\\Demand\\gone.lua",
                ]
                .map(String::from)
                .to_vec()
            )]
        );
        script.run("LoadAddOn('Demand')").unwrap();
        assert!(
            script.take_load_log_writes().is_empty(),
            "an already loaded add-on reports nothing"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// A LoadOnDemand options package on a dependency the startup walk loaded (`/msbt`'s shape):
    /// without the walk's `mark_addon_loaded` stamp, `LoadAddOn` would run the dependency again.
    #[test]
    fn a_load_on_demand_addon_loads_on_top_of_an_already_loaded_dependency() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("lod-dep");
        write_addon(
            &home,
            "Base",
            "## Interface: 30300\n## Title: Base\nbase.lua\n",
            &[("base.lua", "BaseRan = true")],
        );
        write_addon(
            &home,
            "BaseOptions",
            "## Interface: 30300\n## Title: Base Options\n## Dependencies: Base\n             ## LoadOnDemand: 1\nopts.lua\n",
            &[("opts.lua", "OptsRan = BaseRan")],
        );
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        let _ = load_bare(&mut script, None, &[], true);

        assert_eq!(
            script
                .eval::<bool>("return IsAddOnLoaded('Base') == 1")
                .ok(),
            Some(true),
            "a startup-loaded addon reads as loaded, else a dependent's LoadAddOn reruns it"
        );
        assert_eq!(
            script.eval::<bool>("return OptsRan == nil").ok(),
            Some(true),
            "and the LoadOnDemand package has not run"
        );

        // `UIParentLoadAddOn`'s own two lines, in order: load, then use what it created.
        assert_eq!(
            script
                .eval::<Vec<String>>(
                    "local loaded, reason = LoadAddOn('BaseOptions') \
                     return { tostring(loaded), tostring(reason), tostring(OptsRan), \
                              tostring(IsAddOnLoaded('BaseOptions')) }"
                )
                .ok(),
            Some(vec!["1".into(), "nil".into(), "true".into(), "1".into()]),
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// A demand load treats a `.toc` line naming a missing file as the startup walk does: the
    /// reference logs `Couldn't open %s` and carries on.
    #[test]
    fn a_missing_manifest_file_does_not_fail_a_demand_load() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("lod-missing-file");
        write_addon(
            &home,
            "Holey",
            "## Interface: 30300\n## Title: Holey\n## LoadOnDemand: 1\n\
             Locale-koKR.lua\nreal.lua\n",
            // `Locale-koKR.lua` is listed and not written.
            &[("real.lua", "HoleyRan = true")],
        );
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        let _ = load_bare(&mut script, None, &[], true);

        assert_eq!(
            script
                .eval::<Vec<String>>(
                    "local loaded, reason = LoadAddOn('Holey') \
                     return { tostring(loaded), tostring(reason), tostring(HoleyRan), \
                              tostring(IsAddOnLoaded('Holey')) }"
                )
                .ok(),
            Some(vec!["1".into(), "nil".into(), "true".into(), "1".into()]),
            "the addon loads, its remaining files run, and it reads as loaded"
        );
        // A warning, never a script error: the addon harness and `smoke.sh` both count errors.
        assert!(
            script.take_errors().is_empty(),
            "a missing manifest entry must not reach the script-error channel"
        );
        let warnings = script.take_warnings();
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("Holey/Locale-koKR.lua") && w.contains("not found")),
            "…but it must still be said out loud: {warnings:?}"
        );
        assert!(
            script
                .diagnostics()
                .iter()
                .any(|d| d.message.contains("Holey/Locale-koKR.lua")),
            "the miss is retained in the diagnostic log"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// The reason tokens are the reference's own: `UIParent.lua:642` looks up
    /// `getglobal("ADDON_"..reason)` for the label, so an invented token renders as nil.
    #[test]
    fn load_addon_answers_with_the_references_reason_tokens() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("reasons");
        write_addon(&home, "Plain", "## Interface: 30300\n", &[]);
        write_addon(
            &home,
            "Off",
            "## Interface: 30300\n## LoadOnDemand: 1\n",
            &[],
        );
        std::fs::create_dir_all(home.join("WTF/Account/TESTACCT/Realm/Char")).unwrap();
        std::fs::write(
            home.join("WTF/Account/TESTACCT/Realm/Char/AddOns.txt"),
            "Off: disabled\r\n",
        )
        .unwrap();

        let mut script = UiScript::new().unwrap();
        let id = ("Realm".to_string(), "Char".to_string());
        let _ = load_bare(&mut script, Some(&id), &[], true);

        for (call, want) in [
            ("LoadAddOn('NoSuchAddon')", "MISSING"),
            ("LoadAddOn('Off')", "DISABLED"),
            // Loaded at startup, as it is not LoadOnDemand: the success case.
            ("LoadAddOn('Plain')", "nil"),
        ] {
            assert_eq!(
                script
                    .eval::<String>(&format!("local _, r = {call} return tostring(r)"))
                    .ok()
                    .as_deref(),
                Some(want),
                "{call}"
            );
        }
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// The load gate's check 3 is `(name, character, useDefault = 1)`. `Contested` is the control:
    /// the roster disagrees about it, so the newcomer gets its `## DefaultState`.
    #[test]
    fn a_character_with_no_file_inherits_the_rosters_unanimous_disable() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("inherit");
        write_addon(
            &home,
            "Shunned",
            "## Interface: 30300\nran.lua\n",
            &[("ran.lua", "ShunnedRan = true")],
        );
        write_addon(
            &home,
            "Contested",
            "## Interface: 30300\nran.lua\n",
            &[("ran.lua", "ContestedRan = true")],
        );
        // Two characters with files: both turned `Shunned` off, they disagree about `Contested`.
        for (who, contested) in [("Onemage", false), ("Onerogue", true)] {
            let id = ("Realm".to_string(), who.to_string());
            write_enable_state(
                Some(&id),
                &[("Shunned".into(), false), ("Contested".into(), contested)],
            );
        }
        let roster = [
            "Onemage".to_string(),
            "Onerogue".to_string(),
            "Freshling".to_string(),
        ];

        let fresh = ("Realm".to_string(), "Freshling".to_string());
        assert!(
            !enable_state_path(Some(&fresh)).unwrap().exists(),
            "the premise: a newly created character has written nothing"
        );
        let mut script = UiScript::new().unwrap();
        let _ = load_bare(&mut script, Some(&fresh), &roster, true);

        assert_eq!(
            script.eval::<bool>("return ShunnedRan == nil").ok(),
            Some(true),
            "the unanimous disable reaches the character who never expressed one"
        );
        assert_eq!(
            script.eval::<bool>("return ContestedRan == true").ok(),
            Some(true),
            "…and a contested addon falls to its `## DefaultState`, which is enabled"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// The glue AddOns screen answers from the lists live: with no `AddOns.txt` anywhere, one
    /// character's untick turns All off at once, `SaveAddOns` writes only that character's file,
    /// and a reseat from the files reads the same.
    #[test]
    fn the_glue_screen_reads_a_per_character_untick_at_once_and_after_a_reseat() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("glue-untick");
        write_addon(&home, "Alpha", "## Interface: 30300\n", &[]);
        let roster: Vec<String> = ["Ann", "Bob", "Cid"].map(String::from).to_vec();
        let all = "return GetAddOnEnableState(nil, 1)";

        let mut s = UiScript::new_glue().unwrap();
        register_for_glue(&mut s, "Realm", &roster, Some(&AddonReply::default()));
        assert_eq!(s.eval::<f64>(all).unwrap(), 2.0);
        s.run("DisableAddOn('Bob', 1)").unwrap();
        assert_eq!(
            s.eval::<f64>(all).unwrap(),
            0.0,
            "Bob's lone row is the aggregate"
        );
        s.run("SaveAddOns()").unwrap();
        for request in s.take_glue_asks() {
            if let benilla_ui::script::GlueRequest::SaveAddOns(lists) = request {
                save_glue_addons("Realm", &lists);
            }
        }
        let file = |who: &str| enable_state_path(Some(&("Realm".into(), who.into()))).unwrap();
        assert_eq!(
            std::fs::read_to_string(file("Bob")).unwrap(),
            "Alpha: disabled\r\n"
        );
        assert!(!file("Ann").exists(), "a clean node writes nothing");

        let mut again = UiScript::new_glue().unwrap();
        register_for_glue(&mut again, "Realm", &roster, Some(&AddonReply::default()));
        assert_eq!(
            again.eval::<f64>(all).unwrap(),
            0.0,
            "the same after a reseat"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// A ban on one version refuses that addon and its dependent, in the world and on the glue's
    /// list, and leaves another version of it alone.
    #[test]
    fn an_addon_the_reply_bans_does_not_load_and_says_so() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("banned");
        for (name, toc) in [
            ("Cheat", "## Version: 1.0\n## URL: here\n"),
            ("Leaner", "## Dependencies: Cheat\n"),
            ("Mended", "## Version: 1.1\n"),
        ] {
            write_addon(
                &home,
                name,
                &format!("## Interface: 30300\n{toc}ran.lua\n"),
                &[("ran.lua", &format!("{name}Ran = true"))],
            );
        }
        let reply = AddonReply {
            ban_list: vec![
                crate::ui_host::banned_addons::ban_of(1, "Cheat", "1.0", 1),
                crate::ui_host::banned_addons::ban_of(2, "Mended", "1.0", 1),
            ],
            ..Default::default()
        };

        // As in [`load_bare`]: this VM has no FrameXML for the chain's startup addon.
        let _hidden = super::super::reference_ui::fixture::lay(&[(
            "Interface/AddOns/Blizzard_TokenUI/Blizzard_TokenUI.toc",
            None,
        )]);
        let mut s = UiScript::new().unwrap();
        let mut walk = AddonWalk::plan(None, &[], true, Some(&reply));
        walk.register(&mut s);
        while walk.step(&mut s) {}
        assert_eq!(
            walk.into_failures(),
            ["Leaner: required dependency Cheat is missing or failed"],
            "the ban itself is no load error"
        );
        let ran: (bool, bool, bool) = s
            .eval("return CheatRan ~= nil, LeanerRan ~= nil, MendedRan ~= nil")
            .unwrap();
        assert_eq!(ran, (false, false, true));
        let of = |name: &str| -> (Option<String>, String) {
            s.eval(&format!("return select(6, GetAddOnInfo('{name}'))"))
                .unwrap()
        };
        assert_eq!(of("Cheat"), (Some("BANNED".into()), "BANNED".into()));
        assert_eq!(of("Leaner"), (Some("DEP_BANNED".into()), "INSECURE".into()));
        assert_eq!(of("Mended"), (None, "INSECURE".into()));

        let mut glue = UiScript::new_glue().unwrap();
        register_for_glue(&mut glue, "Realm", &[], Some(&reply));
        let shown: (String, Option<String>, Option<String>, String) = glue
            .eval(
                "for i = 1, GetNumAddOns() do\n\
                 local name, _, _, url, _, reason, security = GetAddOnInfo(i)\n\
                 if name == 'Cheat' then return name, url, reason, security end\n\
                 end",
            )
            .unwrap();
        assert_eq!(
            shown,
            ("Cheat".into(), None, Some("BANNED".into()), "BANNED".into())
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// A name on no node passes every node and takes the `DefaultState ? 2 : 0` epilogue; `Known`,
    /// with a node and no row, is the control.
    #[test]
    fn an_unknown_character_takes_the_manifest_default_not_the_aggregate() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("unknown-char");
        // `OptIn` ships `DefaultState: disabled`, so the epilogue's two outcomes differ.
        write_addon(&home, "Shunned", "## Interface: 30300\n", &[]);
        write_addon(
            &home,
            "OptIn",
            "## Interface: 30300\n## DefaultState: disabled\n",
            &[],
        );
        for who in ["Onemage", "Onerogue"] {
            let id = ("Realm".to_string(), who.to_string());
            write_enable_state(
                Some(&id),
                &[("Shunned".into(), false), ("OptIn".into(), true)],
            );
        }
        let roster = [
            "Onemage".to_string(),
            "Onerogue".to_string(),
            "Known".to_string(),
        ];
        let store = EnableStore::load("Realm", &roster);

        // `Known` has a node and no rows: both addons inherit their unanimous aggregate.
        assert!(!store.enabled_for("Shunned", true, Some("Known")));
        assert!(store.enabled_for("OptIn", false, Some("Known")));

        // `Stranger` is on no node: each addon answers its own manifest default.
        assert!(store.enabled_for("Shunned", true, Some("Stranger")));
        assert!(!store.enabled_for("OptIn", false, Some("Stranger")));
        // `None` (nobody picked yet) is the same epilogue.
        assert!(store.enabled_for("Shunned", true, None));
        assert!(!store.enabled_for("OptIn", false, None));
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    #[test]
    fn the_enable_state_round_trips_through_the_file() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("roundtrip");
        write_addon(&home, "Keep", "## Interface: 30300\n", &[]);
        write_addon(
            &home,
            "Drop",
            "## Interface: 30300\nran.lua\n",
            &[("ran.lua", "DropRan = true")],
        );
        let id = ("Realm".to_string(), "Char".to_string());

        let mut script = UiScript::new().unwrap();
        let _ = load_bare(&mut script, Some(&id), &[], true);
        script.run("DisableAddOn('Drop')").unwrap();
        save_enable_state(&script, Some(&id));

        let written =
            std::fs::read_to_string(home.join("WTF/Account/TESTACCT/Realm/Char/AddOns.txt"))
                .unwrap();
        assert_eq!(
            written, "Drop: disabled\r\n",
            "one line per hash entry, and the hash holds only the toggled addon: no \
             `Keep`, no `Blizzard_*` row"
        );

        let mut next = UiScript::new().unwrap();
        let _ = load_bare(&mut next, Some(&id), &[], true);
        assert_eq!(
            next.eval::<bool>("return DropRan == nil").ok(),
            Some(true),
            "the disable survived the session"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// A session whose verbs changed nothing leaves the node clean, and the writer skips a clean
    /// node: no file is created, and one that exists keeps its bytes, even through a verb that sets
    /// a row to the value it already has and a toggle `ResetDisabledAddOns` reverts (reloads the
    /// hash clean).
    #[test]
    fn a_session_that_toggles_nothing_writes_nothing() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("untouched");
        write_addon(&home, "Keep", "## Interface: 30300\n", &[]);
        write_addon(&home, "Off", "## Interface: 30300\n", &[]);
        let fresh = ("Realm".to_string(), "Fresh".to_string());
        let mut script = UiScript::new().unwrap();
        let _ = load_bare(&mut script, Some(&fresh), &[], true);
        crate::frames::lifecycle::shutdown_ui_state(&mut script, Some(&fresh));
        assert!(
            !enable_state_path(Some(&fresh)).unwrap().exists(),
            "a login and logout with no toggle creates no AddOns file"
        );

        let id = ("Realm".to_string(), "Char".to_string());
        let path = enable_state_path(Some(&id)).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let before = "off: disabled\nstray line\n";
        std::fs::write(&path, before).unwrap();
        for (lua, why) in [
            ("DisableAddOn('Off')", "a row set to the value it has"),
            (
                "DisableAddOn('Keep') ResetDisabledAddOns()",
                "a toggle reverted",
            ),
        ] {
            let mut script = UiScript::new().unwrap();
            let _ = load_bare(&mut script, Some(&id), &[], true);
            script.run(lua).unwrap();
            crate::frames::lifecycle::shutdown_ui_state(&mut script, Some(&id));
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                before,
                "{why} leaves the file as it was"
            );
        }
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// The issue's example end to end, through the logout writer and the query: Alice and Bob have
    /// both played with `Shared` installed, then Bob turns it off. Alice, with no row of her own,
    /// and a character created afterwards both follow Bob.
    #[test]
    fn a_character_that_never_chose_follows_the_realms_other_characters() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("follow");
        write_addon(
            &home,
            "Shared",
            "## Interface: 30300\nran.lua\n",
            &[("ran.lua", "SharedRan = true")],
        );
        let roster = ["Alice".to_string(), "Bob".to_string()];
        let session = |who: &str, roster: &[String], lua: &str| -> bool {
            let id = ("Realm".to_string(), who.to_string());
            let mut script = UiScript::new().unwrap();
            script.set_screen_size(1024.0, 768.0);
            let _ = load_bare(&mut script, Some(&id), roster, true);
            let ran = script.eval::<bool>("return SharedRan == true").unwrap();
            script.run(lua).unwrap();
            crate::frames::lifecycle::shutdown_ui_state(&mut script, Some(&id));
            ran
        };
        assert!(session("Alice", &roster, ""), "enabled by default");
        assert!(session("Bob", &roster, "DisableAddOn('Shared')"));
        assert!(
            !session("Alice", &roster, ""),
            "Alice's first logout wrote no row, so she follows Bob's disable"
        );
        let with_new = ["Alice".to_string(), "Bob".to_string(), "Newbie".to_string()];
        assert!(
            !session("Newbie", &with_new, ""),
            "and so does a character created afterwards"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    // ───────────────────────────── saved variables ─────────────────────────────

    /// The account file, then the per-character one, then `ADDON_LOADED`: the file-scope default is
    /// set, overwritten, then read by the handler.
    #[test]
    fn an_addons_saved_variables_survive_the_session() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("saved");
        write_addon(
            &home,
            "Keeper",
            "## Interface: 30300\n## SavedVariables: KeeperDB\n\
             ## SavedVariablesPerCharacter: KeeperChar\nkeeper.lua\nkeeper.xml\n",
            &[
                (
                    "keeper.lua",
                    "KeeperDB = { count = 0 }\nKeeperChar = 'default'\n",
                ),
                (
                    "keeper.xml",
                    "<Ui><Frame name=\"KeeperFrame\"><Scripts>\
                     <OnEvent>KeeperSawAtEvent = KeeperDB.count</OnEvent></Scripts></Frame>\
                     <Script>KeeperFrame:RegisterEvent(\"ADDON_LOADED\")</Script></Ui>",
                ),
            ],
        );
        let id = ("Realm".to_string(), "Char".to_string());

        // ── session one: defaults, then the addon changes them ──
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        let failures = load_bare(&mut script, Some(&id), &[], true);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(
            script.eval::<i64>("return KeeperSawAtEvent").ok(),
            Some(0),
            "first run: no file yet, so ADDON_LOADED sees the file-scope default"
        );
        script
            .run("KeeperDB.count = 7 KeeperDB.note = 'hi' KeeperChar = 'mine'")
            .unwrap();
        crate::frames::lifecycle::shutdown_ui_state(&mut script, Some(&id));

        // ── session two: a fresh VM reads them back ──
        let mut next = UiScript::new().unwrap();
        next.set_screen_size(1024.0, 768.0);
        let failures = load_bare(&mut next, Some(&id), &[], true);
        assert!(failures.is_empty(), "{failures:?}");
        assert_eq!(
            next.eval::<i64>("return KeeperDB.count").ok(),
            Some(7),
            "the saved value overwrote the addon's own file-scope default"
        );
        assert_eq!(
            next.eval::<String>("return KeeperDB.note").ok().as_deref(),
            Some("hi"),
            "a table round-trips whole, not just the scalar that changed"
        );
        assert_eq!(
            next.eval::<String>("return KeeperChar").ok().as_deref(),
            Some("mine"),
            "the per-character file loaded too"
        );
        assert_eq!(
            next.eval::<i64>("return KeeperSawAtEvent").ok(),
            Some(7),
            "ADDON_LOADED handlers see the RESTORED value — the whole reason the event is last"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// The reference writer's grammar (`0x8183a0`) in the addon's two files, split by scope: CRLF,
    /// bracketed keys, TAB indent, a trailing comma on every entry, the array part as list items.
    /// Asserted as bytes, not by reloading; the hash part's lines in any order.
    #[test]
    fn the_saved_file_bytes_match_the_recorded_grammar() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("grammar");
        write_addon(
            &home,
            "Gram",
            "## Interface: 30300\n## SavedVariables: GramDB\n\
             ## SavedVariablesPerCharacter: GramChar\ngram.lua\n",
            &[("gram.lua", "GramDB = {}\nGramChar = 0\n")],
        );
        let id = ("Realm".to_string(), "Char".to_string());
        let mut script = UiScript::new().unwrap();
        let _ = load_bare(&mut script, Some(&id), &[], true);
        script
            .run("GramDB = { ['on'] = true, ['n'] = 2, ['s'] = 'a\\\"b', ['t'] = { 1 } } GramChar = 5")
            .unwrap();
        crate::frames::lifecycle::shutdown_ui_state(&mut script, Some(&id));

        let account =
            std::fs::read_to_string(home.join("WTF/Account/TESTACCT/SavedVariables/Gram.lua"))
                .unwrap();
        assert!(
            account.starts_with("\r\nGramDB = {\r\n") && account.ends_with("\r\n}\r\n"),
            "{account:?}"
        );
        for line in [
            "\t[\"n\"] = 2,\r\n",
            "\t[\"on\"] = true,\r\n",
            "\t[\"s\"] = \"a\\\"b\",\r\n",
            "\t[\"t\"] = {\r\n\t\t1, -- [1]\r\n\t},\r\n",
        ] {
            assert!(account.contains(line), "{line:?} in {account:?}");
        }
        assert!(!account.contains("GramChar"), "account file: {account}");
        let per_char = std::fs::read_to_string(
            home.join("WTF/Account/TESTACCT/Realm/Char/SavedVariables/Gram.lua"),
        )
        .unwrap();
        assert_eq!(per_char, "\r\nGramChar = 5\r\n");
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// The writers drop the loose-file index when they add a file or delete one, and keep it when
    /// they only rewrite: `AddOns.txt` (`0x5f7750`, `0x5f782a`) and an addon's saved variables
    /// (`0x5f5921`, `0x5f5a3f`, `0x5f5ab9`).
    #[test]
    fn a_file_added_or_deleted_drops_the_loose_file_index() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("loose-drop");
        let _g = crate::runtime::loose_files::lay(Vec::new());
        let built = || {
            let _ = crate::runtime::loose_files::read("x");
            crate::runtime::loose_files::is_built()
        };
        let id = ("Realm".to_string(), "Char".to_string());

        assert!(built());
        write_enable_state(Some(&id), &[("Kept".to_string(), false)]);
        assert!(!crate::runtime::loose_files::is_built(), "a new AddOns.txt");
        assert!(built());
        // Rewritten with Kept enabled, so that it loads below and has saved variables to write.
        write_enable_state(Some(&id), &[("Kept".to_string(), true)]);
        assert!(
            crate::runtime::loose_files::is_built(),
            "AddOns.txt rewritten"
        );

        write_addon(
            &home,
            "Kept",
            "## Interface: 30300\n## SavedVariables: KeptDB\nkept.lua\n",
            &[("kept.lua", "KeptDB = 1\n")],
        );
        write_addon(&home, "Plain", "## Interface: 30300\n", &[]);
        let mut script = UiScript::new().unwrap();
        let _ = load_bare(&mut script, Some(&id), &[], true);
        save_addon_variables(&mut script, Some(&id));
        assert!(
            !crate::runtime::loose_files::is_built(),
            "a new saved-variables file"
        );
        assert!(built());
        save_addon_variables(&mut script, Some(&id));
        assert!(
            crate::runtime::loose_files::is_built(),
            "the saved variables rewritten"
        );
        let stale = home.join("WTF/Account/TESTACCT/SavedVariables/Plain.lua");
        std::fs::write(&stale, "PlainDB = 1\n").unwrap();
        save_addon_variables(&mut script, Some(&id));
        assert!(!stale.exists());
        assert!(
            !crate::runtime::loose_files::is_built(),
            "a saved-variables file deleted"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// `PLAYER_LOGOUT` fires before the writes, so a value its handler sets reaches the file.
    #[test]
    fn player_logout_fires_before_the_write() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("logout");
        write_addon(
            &home,
            "Last",
            "## Interface: 30300\n## SavedVariables: LastDB\nlast.lua\nlast.xml\n",
            &[
                ("last.lua", "LastDB = 'unset'"),
                (
                    "last.xml",
                    "<Ui><Frame name=\"LastFrame\"><Scripts>\
                     <OnEvent>if event == \"PLAYER_LOGOUT\" then LastDB = 'written at logout' end</OnEvent>\
                     </Scripts></Frame>\
                     <Script>LastFrame:RegisterEvent(\"PLAYER_LOGOUT\")</Script></Ui>",
                ),
            ],
        );
        let id = ("Realm".to_string(), "Char".to_string());
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        let _ = load_bare(&mut script, Some(&id), &[], true);
        crate::frames::lifecycle::shutdown_ui_state(&mut script, Some(&id));

        let written =
            std::fs::read_to_string(home.join("WTF/Account/TESTACCT/SavedVariables/Last.lua"))
                .unwrap();
        assert!(
            written.contains("LastDB = \"written at logout\""),
            "the value the PLAYER_LOGOUT handler set must reach the file — if the write ran \
             first this reads 'unset':\n{written}"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// A loaded addon that declares no saved variables has its old files deleted, the realm-less
    /// per-character one too (`0x5f5a55`); an addon that did not load keeps its files.
    #[test]
    fn a_loaded_addon_declaring_nothing_loses_its_old_files() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("undeclared");
        write_addon(&home, "Bare", "## Interface: 30300\n", &[]);
        write_addon(
            &home,
            "Later",
            "## Interface: 30300\n## LoadOnDemand: 1\n",
            &[],
        );
        let acc = home.join("WTF/Account/TESTACCT");
        let stale = [
            acc.join("SavedVariables/Bare.lua"),
            acc.join("Realm/Char/SavedVariables/Bare.lua"),
            acc.join("Char/SavedVariables/Bare.lua"),
        ];
        let kept = acc.join("SavedVariables/Later.lua");
        for f in stale.iter().chain([&kept]) {
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "\r\nOLD = 1\r\n").unwrap();
        }
        let id = ("Realm".to_string(), "Char".to_string());
        let mut script = UiScript::new().unwrap();
        let _ = load_bare(&mut script, Some(&id), &[], true);
        crate::frames::lifecycle::shutdown_ui_state(&mut script, Some(&id));

        for f in &stale {
            assert!(!f.exists(), "{} deleted", f.display());
        }
        assert!(
            kept.exists(),
            "a load-on-demand addon that never loaded keeps its file"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// A character with no `AddOns.txt` reads the account-wide one and saves it as its own at the
    /// next shutdown, toggled or not (`0x5f9382`); the account-wide file is never written.
    #[test]
    fn the_account_wide_enable_file_seeds_a_character_without_one() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("account-wide");
        write_addon(
            &home,
            "Off",
            "## Interface: 30300\nran.lua\n",
            &[("ran.lua", "OffRan = true")],
        );
        let wide = home.join("WTF/Account/TESTACCT/AddOns.txt");
        std::fs::create_dir_all(wide.parent().unwrap()).unwrap();
        std::fs::write(&wide, "Off: disabled\r\n").unwrap();

        let id = ("Realm".to_string(), "Char".to_string());
        let mut script = UiScript::new().unwrap();
        let _ = load_bare(&mut script, Some(&id), &[], true);
        assert_eq!(
            script.eval::<bool>("return OffRan == nil").ok(),
            Some(true),
            "the account-wide row disabled it"
        );
        save_enable_state(&script, Some(&id));
        assert_eq!(
            std::fs::read_to_string(home.join("WTF/Account/TESTACCT/Realm/Char/AddOns.txt"))
                .unwrap(),
            "Off: disabled\r\n"
        );
        assert_eq!(std::fs::read_to_string(&wide).unwrap(), "Off: disabled\r\n");
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    #[test]
    fn the_enable_file_reads_as_the_reference_tokenises_it() {
        assert_eq!(
            parse_enable_state("A: enabled\r\nB : DISABLED\nC:\nD: yes\n:x\n"),
            [
                ("A".to_string(), true),
                ("B".to_string(), false),
                ("D".to_string(), true),
            ]
        );
    }

    /// The writer emits the enable hash the reader built from the file, an entry per line as
    /// written: a row survives an uninstall, and a name keeps its spelling.
    #[test]
    fn the_logout_write_keeps_rows_it_did_not_put_there() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("logout-merge");
        write_addon(
            &home,
            "MyAddon",
            "## Interface: 30300\nmain.lua\n",
            &[("main.lua", "MyAddonRan = true")],
        );
        let id = ("Realm".to_string(), "Char".to_string());
        let p = crate::runtime::local_state::addons_state_path("Realm", "Char").unwrap();
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "Uninstalled: disabled\r\nmyaddon: enabled\r\n").unwrap();

        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        let _ = load_bare(&mut script, Some(&id), &[], true);
        script.eval::<()>("DisableAddOn('MyAddon')").unwrap();
        save_enable_state(&script, Some(&id));

        let after = std::fs::read_to_string(&p).unwrap();
        let rows = parse_enable_state(&after);
        assert_eq!(
            rows.iter()
                .find(|(n, _)| n.eq_ignore_ascii_case("Uninstalled"))
                .map(|(_, on)| *on),
            Some(false),
            "a row for an addon not installed this session must survive the write: {after}"
        );
        assert!(
            after.contains("myaddon:"),
            "the file's spelling is what the reference writes back: {after}"
        );
        assert_eq!(
            rows.iter()
                .find(|(n, _)| n.eq_ignore_ascii_case("MyAddon"))
                .map(|(_, on)| *on),
            Some(false),
            "the DisableAddOn must still be persisted: {after}"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// The addon load has no re-entrancy guard (the visiting byte, the record's `+0x2d`, lives in
    /// the load gate `0x5f7e90`) but stamps the loaded byte before the dependency loops
    /// (`mov byte [rec+0x18],1`), so the re-entered frame exits with 1. A cycle loads both with no
    /// reason token, `ADDON_LOADED` fires B then A, and `IsAddOnLoaded('Ping')` is 1 while Pong's
    /// files run.
    #[test]
    fn a_load_on_demand_dependency_cycle_loads_both_sides() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("lod-cycle");
        write_addon(
            &home,
            "Ping",
            "## Interface: 30300\n## LoadOnDemand: 1\n## Dependencies: Pong\nping.lua\n",
            &[(
                "ping.lua",
                "PingRan = true Order = (Order or '') .. 'Ping,'",
            )],
        );
        write_addon(
            &home,
            "Pong",
            "## Interface: 30300\n## LoadOnDemand: 1\n## Dependencies: Ping\npong.lua\n",
            &[(
                "pong.lua",
                "PongRan = true Order = (Order or '') .. 'Pong,' \
                 PingSeenLoaded = IsAddOnLoaded('Ping')",
            )],
        );
        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        script
            .eval::<()>(
                "AddonOrder = '' \
             CycleWatch = CreateFrame('Frame') \
             CycleWatch:RegisterEvent('ADDON_LOADED') \
             CycleWatch:SetScript('OnEvent', function(self, event, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9) \
                 AddonOrder = AddonOrder .. arg1 .. ',' end)",
            )
            .unwrap();
        let _ = load_bare(&mut script, None, &[], true);

        // Neither ran at startup: the walk skips LoadOnDemand.
        assert_eq!(
            script
                .eval::<bool>("return PingRan == nil and PongRan == nil")
                .ok(),
            Some(true)
        );

        assert_eq!(
            script
                .eval::<Vec<String>>(
                    "local loaded, reason = LoadAddOn('Ping') \
                     return { tostring(loaded), tostring(reason) }"
                )
                .ok(),
            Some(vec!["1".into(), "nil".into()]),
            "a cycle loads and answers (1, nil) — the reference has no cycle reason token"
        );

        assert_eq!(
            script.eval::<String>("return Order").ok().as_deref(),
            Some("Pong,Ping,"),
            "the dependency's files run first, and neither list runs twice"
        );
        // `ADDON_LOADED` fires B then A.
        assert_eq!(
            script.eval::<String>("return AddonOrder").ok().as_deref(),
            Some("Pong,Ping,")
        );
        assert_eq!(
            script.eval::<i64>("return PingSeenLoaded").ok(),
            Some(1),
            "inside a cycle an addon is flagged loaded before its own files run"
        );
        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }

    /// 12340 creates one empty private table per addon load (`0x5f8200`) and passes
    /// `(addonName, addonTable)` to every `.lua` file listed in the `.toc` or included from XML
    /// (`0x813ee0`, `0x818ed8`), on both the startup walk and `LoadAddOn`. Separate addons get
    /// distinct tables; inline `<Script>` bodies, `SavedVariables`, and non-addon manifests get
    /// zero varargs.
    #[test]
    fn addon_lua_files_receive_name_and_shared_private_table_on_startup_and_demand() {
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _c = crate::runtime::local_state::test_env::EnvGuard::unset("WOW_CAPTURE");
        let (home, _h) = hermetic_root("addon-varargs");

        write_addon(
            &home,
            "Alpha",
            "## Interface: 30300\n## SavedVariables: AlphaSaved\nfirst.lua\nwrap.xml\nsecond.lua\n",
            &[
                (
                    "first.lua",
                    "local name, ns = ... \
                     AlphaFirstName = name \
                     AlphaFirstCount = select('#', ...) \
                     ns.step = 1 \
                     AlphaTable = ns",
                ),
                (
                    "wrap.xml",
                    "<Ui>\
                       <Script file=\"via_script.lua\"/>\
                       <Include file=\"via_include.lua\"/>\
                       <Script>AlphaInlineCount = select('#', ...)</Script>\
                     </Ui>",
                ),
                (
                    "via_script.lua",
                    "local name, ns = ... \
                     AlphaScriptName = name \
                     AlphaScriptSawStep = ns.step \
                     ns.step = 2",
                ),
                (
                    "via_include.lua",
                    "local name, ns = ... \
                     AlphaIncludeName = name \
                     AlphaIncludeSawStep = ns.step \
                     ns.step = 3",
                ),
                (
                    "second.lua",
                    "local name, ns = ... \
                     AlphaSecondName = name \
                     AlphaSecondSawStep = ns.step \
                     AlphaSameTable = (ns == AlphaTable)",
                ),
            ],
        );
        write_addon(
            &home,
            "Beta",
            "## Interface: 30300\nbeta.lua\n",
            &[(
                "beta.lua",
                "local name, ns = ... \
                 BetaName = name \
                 BetaDistinctTable = (type(ns) == 'table' and ns ~= AlphaTable and ns.step == nil)",
            )],
        );
        write_addon(
            &home,
            "OnDemand",
            "## Interface: 30300\n## LoadOnDemand: 1\n## SavedVariables: DemandSaved\na.lua\nwrap.xml\n",
            &[
                (
                    "a.lua",
                    "local name, ns = ... \
                     DemandNameA = name \
                     ns.tag = 'from_a'",
                ),
                (
                    "wrap.xml",
                    "<Ui>\
                       <Script file=\"b.lua\"/>\
                       <Script>DemandInlineCount = select('#', ...)</Script>\
                     </Ui>",
                ),
                (
                    "b.lua",
                    "local name, ns = ... \
                     DemandNameB = name \
                     DemandTagB = ns.tag",
                ),
            ],
        );

        // SavedVariables files for both Alpha (startup) and OnDemand (LoadAddOn) must run with 0
        // varargs (`0x5f8220` pops the private table before `SavedVariables` load).
        let saved_dir = home.join("WTF/Account/TESTACCT/SavedVariables");
        std::fs::create_dir_all(&saved_dir).unwrap();
        std::fs::write(
            saved_dir.join("Alpha.lua"),
            "AlphaSaved = select('#', ...)\n",
        )
        .unwrap();
        std::fs::write(
            saved_dir.join("OnDemand.lua"),
            "DemandSaved = select('#', ...)\n",
        )
        .unwrap();

        let mut script = UiScript::new().unwrap();
        script.set_screen_size(1024.0, 768.0);
        let failures = load_bare(&mut script, None, &[], true);
        assert!(failures.is_empty(), "{failures:?}");

        // Startup walk: Alpha's `.lua`, `<Script file=>`, `<Include>` `.lua` share `(name, table)`.
        assert_eq!(
            script.eval::<String>("return AlphaFirstName").unwrap(),
            "Alpha"
        );
        assert_eq!(script.eval::<i64>("return AlphaFirstCount").unwrap(), 2);
        assert_eq!(
            script.eval::<String>("return AlphaScriptName").unwrap(),
            "Alpha"
        );
        assert_eq!(script.eval::<i64>("return AlphaScriptSawStep").unwrap(), 1);
        assert_eq!(
            script.eval::<String>("return AlphaIncludeName").unwrap(),
            "Alpha"
        );
        assert_eq!(script.eval::<i64>("return AlphaIncludeSawStep").unwrap(), 2);
        assert_eq!(
            script.eval::<String>("return AlphaSecondName").unwrap(),
            "Alpha"
        );
        assert_eq!(script.eval::<i64>("return AlphaSecondSawStep").unwrap(), 3);
        assert!(script.eval::<bool>("return AlphaSameTable").unwrap());
        assert_eq!(script.eval::<i64>("return AlphaInlineCount").unwrap(), 0);
        assert_eq!(script.eval::<i64>("return AlphaSaved").unwrap(), 0);

        // Separate addon gets its own fresh private table.
        assert_eq!(script.eval::<String>("return BetaName").unwrap(), "Beta");
        assert!(script.eval::<bool>("return BetaDistinctTable").unwrap());

        // Demand load via `LoadAddOn`: same contract.
        let (loaded, reason) = script
            .eval::<(Option<i64>, Option<String>)>("return LoadAddOn('OnDemand')")
            .unwrap();
        assert_eq!((loaded, reason), (Some(1), None));
        assert_eq!(
            script.eval::<String>("return DemandNameA").unwrap(),
            "OnDemand"
        );
        assert_eq!(
            script.eval::<String>("return DemandNameB").unwrap(),
            "OnDemand"
        );
        assert_eq!(
            script.eval::<String>("return DemandTagB").unwrap(),
            "from_a"
        );
        assert_eq!(script.eval::<i64>("return DemandInlineCount").unwrap(), 0);
        assert_eq!(script.eval::<i64>("return DemandSaved").unwrap(), 0);

        // Non-addon manifests (`Source::Builtin`, `FrameXML`, `GlueXML`) are not real addons.
        assert!(!Addon::layer().is_real_addon());
        assert!(!Addon::new(
            crate::ui_host::script::reference_ui::NAME.to_string(),
            Toc::default(),
            Source::Chain,
        )
        .is_real_addon());
        assert!(!Addon::new(
            crate::ui_host::script::reference_ui::GLUE_NAME.to_string(),
            Toc::default(),
            Source::Chain,
        )
        .is_real_addon());
        assert!(Addon::new(
            "Blizzard_AuctionUI".to_string(),
            Toc::default(),
            Source::Chain,
        )
        .is_real_addon());

        let _ = std::fs::remove_dir_all(home.parent().unwrap());
    }
}
