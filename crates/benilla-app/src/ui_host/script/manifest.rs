//! The in-game interface: the core, the player's own stock FrameXML as their chain's
//! `FrameXML.toc` lists it ([`reference_ui::core`]) and then its `Bindings.xml`
//! ([`load_core_bindings`]), then benilla's layer, [`LAYER_MANIFEST`], every entry of which is
//! ours and loads after the whole core.

use bevy::prelude::*;

use benilla_ui::script::UiScript;

use super::addons::Addon;
use super::reference_ui;

/// benilla's own interface, one layer on the stock one, relative to `assets/ui`.
pub(super) const LAYER_MANIFEST: &str = "layer.toc";

/// Whether this run loads the layer: always in a player build; a dev build boots the stock UI
/// alone under `WOW_STOCK_UI=1`.
pub(crate) fn layer_enabled() -> bool {
    layer_enabled_by(
        crate::runtime::run_mode::dev_affordances(),
        std::env::var("WOW_STOCK_UI").ok().as_deref(),
    )
}

/// [`layer_enabled`] over its two facts: a dev build, and the switch's value.
pub(super) fn layer_enabled_by(dev_build: bool, stock_ui: Option<&str>) -> bool {
    !(dev_build && stock_ui == Some("1"))
}

/// Every entry in load order: the core's rows, none without an install, then the layer's.
#[cfg(test)]
pub(super) fn manifest_files() -> Vec<String> {
    let mut files = reference_ui::core()
        .map(|core| core.toc.files)
        .unwrap_or_default();
    files.extend(Addon::layer().toc.files);
    files
}

/// The entries that name a file we ship rather than one off the player's install: the layer's.
#[cfg(test)]
pub(super) fn shipped_manifest_files() -> Vec<String> {
    manifest_files()
        .into_iter()
        .filter(|f| !reference_ui::is_chain_entry(f))
        .collect()
}

/// Runs `UIParent_ManageFramePositions` after the interface has loaded.
fn bootstrap_positions(script: &UiScript) -> Vec<String> {
    if let Err(e) = script.run("UIParent_ManageFramePositions()") {
        error!("ui_script: managed-positions bootstrap: {e}");
        return vec![format!("managed-positions bootstrap: {e}")];
    }
    Vec::new()
}

/// What a screen-size change re-runs, from `extract::tick_script`'s resize arm: anchors follow the
/// screen, but not a size or seat computed from the old one. The managed pass re-wraps the open
/// bags, whose columns `updateContainerFrameAnchors` lays out by `GetScreenHeight()`.
/// Deviation: [`FULLSCREEN_QUADS_RESEAT`] re-sizes the full-screen quads, which the stock files
/// size only in their OnLoads, because a resize here keeps the loaded UI, where the reference
/// reloads it on a new aspect (`0x51fb80`), and the blackout would stop short of the new screen.
/// Host-side, not in the layer: it adapts the engine's resizable window, and changes nothing the
/// stock UI does at a fixed size.
pub(super) fn on_screen_resized(script: &UiScript) {
    let _ = script.run("if UIParent_ManageFramePositions then UIParent_ManageFramePositions() end");
    if let Err(e) = script.run(FULLSCREEN_QUADS_RESEAT) {
        error!("ui_script: full-screen quad re-seat: {e}");
    }
}

/// The sizing arithmetic of `WorldMapFrame_OnLoad` (`WorldMapFrame.lua:19-28`) and
/// `CinematicFrame_OnLoad` (`CinematicFrame.lua:6-21`), each existence-guarded: the glue screens
/// have neither. Both OnLoads ran at the bare root, `UIParent` still unscaled, and both frames sit
/// outside it, so the screen size here is the root's. Below 4:3 the bars go back to
/// `CinematicFrame.xml`'s declared 1024 x 128, where the stock OnLoad leaves them.
const FULLSCREEN_QUADS_RESEAT: &str = r#"
local rootScale = UIParent and UIParent:GetEffectiveScale() or 1
if BlackoutWorld then
    local width = GetScreenWidth() * rootScale
    local height = GetScreenHeight() * rootScale
    if ( width / height < 4 / 3 ) then
        width = width * 1.25
        height = height * 1.25
    end
    BlackoutWorld:SetWidth( width )
    BlackoutWorld:SetHeight( height )
end
if UpperBlackBar and LowerBlackBar then
    local width = GetScreenWidth() * rootScale
    local height = GetScreenHeight() * rootScale
    local barWidth, blackBarHeight = 1024, 128
    if ( width / height > 4 / 3 ) then
        local desiredHeight = width / 2
        if ( desiredHeight > height ) then
            desiredHeight = height
        end
        barWidth = width
        blackBarHeight = ( height - desiredHeight ) / 2
    end
    UpperBlackBar:SetHeight( blackBarHeight )
    UpperBlackBar:SetWidth( barWidth )
    LowerBlackBar:SetHeight( blackBarHeight )
    LowerBlackBar:SetWidth( barWidth )
end
"#;

/// Runs a UI load in the counted sound-suppression scope, as the game UI's init (called at login
/// and `/reloadui`) runs its own: it enters the scope, leaves it, and the sound play drops every
/// call in between. `PLAYER_LOGIN` fires inside it only on `/reloadui`; a fresh login fires it from
/// the player's create, a cascade with its own scope. The stock `TargetFrame_OnHide` at load is one
/// sound it swallows.
pub(crate) fn silenced_ui_load<S: std::borrow::Borrow<UiScript>, R>(
    script: &mut S,
    body: impl FnOnce(&mut S) -> R,
) -> R {
    script.borrow().push_sound_suppression();
    let out = body(script);
    script.borrow().pop_sound_suppression();
    out
}

/// Loads the core, then the layer unless [`layer_enabled`] says no, then the load-time repairs:
/// [`UiLoad`] without the addons, for the tests and [`crate::dev::addon_harness`]. Returns every
/// failure; a loader error is tagged `"<Addon>/<file>: <error>"`.
pub(crate) fn load_default_ui(script: &UiScript) -> Vec<String> {
    // The client's CVar table first: the stock `UIOptionsFrame.xml` reads CVars in its OnLoads,
    // and a bare `UiScript::new()` has only `benilla-ui`'s own. A re-register only refreshes
    // defaults.
    script.register_cvars(crate::runtime::cvars::registered_pairs());
    let mut failures = silenced_ui_load(&mut &*script, |script| {
        let mut failures = load_core(script);
        if layer_enabled() {
            failures.extend(load_layer(script));
        }
        failures.extend(bootstrap_positions(script));
        failures
    });
    // A raise one call below the loader's own dispatch (an OnLoad that shows a frame whose OnShow
    // raises) lands in the VM's error list, not the loader's report; it is a load failure too.
    failures.extend(
        script
            .errors()
            .into_iter()
            .map(|e| format!("a handler raised during the load walk: {e}")),
    );
    failures
}

/// The core: every row of the chain's `FrameXML.toc`, in its order, each file in document order,
/// then the chain's `Bindings.xml`. A chain without the toc builds no stock interface: the runner
/// reports `"Couldn't open %s"` at severity 2 and returns 0, which the UI init never reads, going
/// on to `Bindings.xml` and the addons. benilla goes on the same way and reports it as a load
/// failure, an `ERROR` line and a row in `/errors`.
///
/// Deviation: no `FrameXML.toc` signature check, where the UI init loads on a failed one and then
/// quits, because the check verifies Blizzard's signature with a key carried in the client binary,
/// which benilla does not ship, and a modified interface file is loaded rather than refused.
pub(crate) fn load_core(script: &UiScript) -> Vec<String> {
    match CoreLoad::begin(script) {
        Err(failures) => failures,
        Ok(mut core) => {
            let mut failures = Vec::new();
            while let Some(file) = core.step(script) {
                failures.extend(file);
            }
            failures.extend(core.finish(script));
            failures
        }
    }
}

/// [`load_core`] a file at a time: the chain's `FrameXML.toc`, its files in order into the `.toc`'s
/// record, then `Bindings.xml`.
struct CoreLoad {
    core: Addon,
    next: usize,
    toc: benilla_ui::status::Status,
}

impl CoreLoad {
    /// The core's load begun; `Err` with its failures when the chain has no `FrameXML.toc`, which
    /// loads only the bindings.
    fn begin(script: &UiScript) -> Result<Self, Vec<String>> {
        let Some(core) = reference_ui::core() else {
            let e = format!(
                "{}: not found — the stock interface is not built",
                reference_ui::TOC
            );
            error!("ui_script: {e}");
            script.report_load_failure(&e);
            // Into the UI load's own record, before any banner.
            let mut log = benilla_ui::status::Status::default();
            log.report(
                benilla_ui::status::FAILURE,
                benilla_ui::status::missing(reference_ui::TOC, false),
            );
            script.report_load_status(log);
            let mut failures = vec![e];
            failures.extend(load_core_bindings(script));
            return Err(failures);
        };
        // Stock `PaperDollItemSlotButton_OnLoad` reads the slot table, which a world's VM has from
        // birth.
        reference_ui::seat_paperdoll_rows(script);
        // Stock `Constants.lua` fills the class name tables at load.
        reference_ui::seat_class_names(script);
        Ok(Self {
            core,
            next: 0,
            toc: benilla_ui::status::Status::default(),
        })
    }

    /// Run the next file: its failures, `None` once every file ran.
    fn step(&mut self, script: &UiScript) -> Option<Vec<String>> {
        let file = self.core.toc.files.get(self.next..=self.next)?;
        self.next += 1;
        Some(self.core.load_files_into(script, file, &mut self.toc))
    }

    /// The `.toc`'s record under its banner, then the core's `Bindings.xml`.
    fn finish(self, script: &UiScript) -> Vec<String> {
        let mut log = benilla_ui::status::Status::default();
        let banner = benilla_ui::status::toc_banner(reference_ui::TOC);
        self.toc
            .close_into(&mut log, script.framexml_debug(), banner);
        script.report_load_status(log);
        load_core_bindings(script)
    }
}

/// The stock key-binding commands, the UI init's next step after the toc walk: the chain's
/// `Interface\FrameXML\Bindings.xml`, when the chain has it, through the same loader an addon's
/// files go through. Every command benilla has is a row of this file, its body the file's own Lua.
pub(super) fn load_core_bindings(script: &UiScript) -> Vec<String> {
    let Some(bytes) = reference_ui::read(reference_ui::BINDINGS) else {
        warn!(
            "ui_script: {} is not in the patch chain — no key binding has a command",
            reference_ui::BINDINGS
        );
        return Vec::new();
    };
    let text = benilla_ui::source::decode(&bytes);
    // The same file's `<ModifiedClick>` rows (`SELFCAST` and kin), at their defaults.
    if let Ok(clicks) = benilla_ui::bindings_xml::parse_modified_clicks(&text) {
        script.register_modified_clicks(&clicks);
    }
    match benilla_ui::bindings_xml::parse(&text) {
        Ok(bindings) => {
            script.register_bindings(&bindings);
            info!(
                "bindings: {} commands registered from {}",
                bindings.len(),
                reference_ui::BINDINGS
            );
            Vec::new()
        }
        // `"Couldn't parse XML in %s"` at severity 2.
        Err(e) => {
            let e = format!("{}: {e}", reference_ui::BINDINGS);
            error!("ui_script: {e}");
            script.report_load_failure(&e);
            vec![e]
        }
    }
}

/// The defaults, set 0: `WTF\DefaultBindings.wtf`, which the reference reads line by line, a loose
/// copy in the install before the chain's (`0x5643c9`, [`reference_ui::read_loose_first`]); empty
/// when neither has it.
pub(crate) fn default_bindings() -> Vec<benilla_ui::script::keybind::KeyBinding> {
    match reference_ui::read_loose_first(reference_ui::DEFAULT_BINDINGS) {
        Some(bytes) => {
            benilla_ui::script::keybind::parse_bindings_wtf(&String::from_utf8_lossy(&bytes))
        }
        None => {
            warn!(
                "ui_script: {} is neither loose nor in the patch chain — every command ships \
                 unbound",
                reference_ui::DEFAULT_BINDINGS
            );
            Vec::new()
        }
    }
}

/// The chain's `Bindings.xml` text, for the tests that hold benilla against it.
#[cfg(test)]
pub(crate) fn stock_bindings_file() -> Option<String> {
    reference_ui::read(reference_ui::BINDINGS)
        .map(|bytes| benilla_ui::source::decode(&bytes).into_owned())
}

/// The stock bindings on a VM a test built by hand: the defaults loaded live, as a first login's
/// account set is, and the core's commands.
#[cfg(test)]
pub(crate) fn load_stock_bindings(script: &mut UiScript) {
    script.set_default_bindings(default_bindings());
    script.load_binding_set(1);
    assert!(
        load_core_bindings(script).is_empty(),
        "the stock Bindings.xml loads"
    );
}

/// Every [`LAYER_MANIFEST`] entry, in order, after the whole core: the layer loads as more of the
/// stock load, with no `ADDON_LOADED` and no registry row, as FrameXML does.
fn load_layer(script: &UiScript) -> Vec<String> {
    let layer = Addon::layer();
    layer.load_files(script, &layer.toc.files)
}

/// The in-game UI load run whole, with the layer decided by the caller.
#[cfg(test)]
pub(super) fn load_ingame_ui_with(
    script: &mut UiScript,
    identity: Option<&(String, String)>,
    roster: &[String],
    version_check: bool,
    layer: bool,
) -> Vec<String> {
    let mut load = UiLoad::begin(script, identity, roster, version_check, None, layer);
    while load.step(script) {}
    load.into_failures()
}

/// The in-game UI, the core, then the layer unless [`layer_enabled`] says no, then every
/// third-party addon, on entering the world. The reference loads both in the game UI's init,
/// reached only from world entry: `FrameXML.toc`, its addons.
///
/// `identity`, `(realm, character)`, names the character's AddOn enable-state file, as the
/// reference keys `AddOns.txt` per character; `roster`, the realm's characters, decides an addon
/// this one has no row for. `version_check` is the persisted `checkAddonVersion`, since this VM
/// has no CVar table yet at load.
///
/// A machine that runs one file a [`UiLoad::step`], so a world entry or a `/reload` can spread it
/// over frames and report its progress, as the reference's TOC loader reports each file to the
/// loading screen (`0x814340` -> `0x40af90`).
pub(crate) struct UiLoad {
    stage: LoadStage,
    failures: Vec<String>,
    layer: Option<Addon>,
    walk: Option<super::addons::AddonWalk>,
    /// Core and layer files run so far.
    files_run: usize,
    /// The files the load expects to run, for [`UiLoad::progress`].
    files_planned: usize,
}

/// Where a [`UiLoad`] has got to.
enum LoadStage {
    Core(Option<CoreLoad>),
    Layer(usize),
    Positions,
    Addons,
    Done,
}

impl UiLoad {
    /// Begin the load: the core's paperdoll rows are seated and the addons discovered, and no file
    /// has run.
    pub(crate) fn begin(
        script: &mut UiScript,
        identity: Option<&(String, String)>,
        roster: &[String],
        version_check: bool,
        reply: Option<&benilla_protocol::messages::AddonReply>,
        layer: bool,
    ) -> Self {
        // Bounded, addons included: a chunk that never returns fails as a load error instead of
        // freezing the loading screen. The caller disarms the budget once the edge is done.
        script.set_instruction_budget(super::addons::LOAD_INSTRUCTION_BUDGET);
        let (core, failures) = match CoreLoad::begin(script) {
            Ok(core) => (Some(core), Vec::new()),
            Err(failures) => (None, failures),
        };
        let layer = layer.then(Addon::layer);
        let walk = super::addons::AddonWalk::plan(identity, roster, version_check, reply);
        let files_planned = core.as_ref().map_or(0, |c| c.core.toc.files.len())
            + layer.as_ref().map_or(0, |l| l.toc.files.len())
            + walk.planned_files();
        Self {
            stage: LoadStage::Core(core),
            failures,
            layer,
            walk: Some(walk),
            files_run: 0,
            files_planned,
        }
    }

    /// Run the load up to and through its next file: `false` once it is done.
    pub(crate) fn step(&mut self, script: &mut UiScript) -> bool {
        match &mut self.stage {
            LoadStage::Core(Some(core)) => match core.step(script) {
                Some(failures) => {
                    self.failures.extend(failures);
                    self.files_run += 1;
                }
                None => {
                    if let LoadStage::Core(Some(core)) =
                        std::mem::replace(&mut self.stage, LoadStage::Layer(0))
                    {
                        self.failures.extend(core.finish(script));
                    }
                }
            },
            LoadStage::Core(None) => self.stage = LoadStage::Layer(0),
            LoadStage::Layer(i) => match &self.layer {
                Some(layer) if *i < layer.toc.files.len() => {
                    let file = &layer.toc.files[*i..=*i];
                    *i += 1;
                    self.failures.extend(layer.load_files(script, file));
                    self.files_run += 1;
                }
                _ => self.stage = LoadStage::Positions,
            },
            LoadStage::Positions => {
                self.failures.extend(bootstrap_positions(script));
                if let Some(walk) = self.walk.as_mut() {
                    walk.register(script);
                }
                self.stage = LoadStage::Addons;
            }
            // Each addon's `ADDON_LOADED` fires as that addon finishes, as the reference does.
            LoadStage::Addons => {
                if !self.walk.as_mut().is_some_and(|w| w.step(script)) {
                    self.stage = LoadStage::Done;
                }
            }
            LoadStage::Done => return false,
        }
        true
    }

    /// The share of the load's files run, 0 to 1; 1 once it is done.
    pub(crate) fn progress(&self) -> f32 {
        if matches!(self.stage, LoadStage::Done) {
            return 1.0;
        }
        let run = self.files_run + self.walk.as_ref().map_or(0, |w| w.files_run());
        if self.files_planned == 0 {
            return 0.0;
        }
        (run as f32 / self.files_planned as f32).min(1.0)
    }

    /// Every load error, tagged by file or addon, in load order.
    pub(crate) fn into_failures(mut self) -> Vec<String> {
        if let Some(walk) = self.walk.take() {
            self.failures.extend(walk.into_failures());
        }
        self.failures
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_host::script::reference_ui::fixture;
    use benilla_ui::script::ClientOs;

    /// A chain whose `FrameXML.toc` lists `rows`, each a `.lua` that appends its own letter to
    /// `LOAD_LOG`, and one `.xml` whose `<Script file=>` does the same.
    fn lay_letters(toc: &str) -> fixture::Guard {
        const B: &[u8] = b"LOAD_LOG = (LOAD_LOG or '') .. 'b'";
        const A: &[u8] = b"LOAD_LOG = (LOAD_LOG or '') .. 'a'";
        const X: &[u8] = br#"<Ui><Script file="x.lua"/></Ui>"#;
        const XL: &[u8] = b"LOAD_LOG = (LOAD_LOG or '') .. 'x'";
        fixture::lay(&[
            (reference_ui::TOC, Some(toc.as_bytes())),
            (r"Interface\FrameXML\b.lua", Some(B)),
            (r"Interface\FrameXML\a.lua", Some(A)),
            (r"Interface\FrameXML\x.xml", Some(X)),
            (r"Interface\FrameXML\x.lua", Some(XL)),
        ])
    }

    /// The core's load list is the chain's `FrameXML.toc`: every file line, in its order, under the
    /// toc's own directory; directives, comments and blank lines load nothing.
    #[test]
    fn the_cores_load_list_is_the_chain_tocs_rows_in_order() {
        let _chain =
            lay_letters("## Interface: 30300\r\n# a comment\r\nb.lua\r\n\r\nx.xml\r\na.lua\r\n");
        let core = reference_ui::core().expect("the laid toc");
        assert_eq!(
            core.toc.files,
            [
                r"Interface\FrameXML\b.lua",
                r"Interface\FrameXML\x.xml",
                r"Interface\FrameXML\a.lua"
            ]
        );
    }

    /// The load follows the toc: the same files under a reordered toc load in the new order, each
    /// `.xml` running its own `<Script file=>` in place.
    #[test]
    fn a_reordered_toc_reorders_the_load() {
        for (toc, want) in [
            ("b.lua\nx.xml\na.lua\n", "bxa"),
            ("a.lua\nb.lua\nx.xml\n", "abx"),
        ] {
            let _chain = lay_letters(toc);
            let s = UiScript::new().unwrap();
            let failures = load_core(&s);
            assert!(failures.is_empty(), "{toc:?}: {failures:#?}");
            assert_eq!(
                s.eval::<String>("return LOAD_LOG").unwrap(),
                want,
                "{toc:?}"
            );
        }
    }

    /// A chain without `FrameXML.toc` builds no stock interface and says so, once, as a load
    /// failure: the reference's runner reports `"Couldn't open %s"` at severity 2.
    #[test]
    fn a_chain_without_the_toc_builds_no_core_and_says_so() {
        let _chain = fixture::lay(&[(reference_ui::TOC, None)]);
        assert!(reference_ui::core().is_none());
        let s = UiScript::new().unwrap();
        let failures = load_core(&s);
        assert_eq!(failures.len(), 1, "{failures:#?}");
        assert!(
            failures[0].contains(reference_ui::TOC) && failures[0].contains("not found"),
            "{failures:?}"
        );
        assert!(
            s.diagnostics().iter().any(|d| {
                d.kind == benilla_ui::script::diagnostics::DiagnosticKind::Load
                    && d.message.contains(reference_ui::TOC)
            }),
            "the player's /errors carries it"
        );
    }

    /// The core never reads our tree: a toc row that names one of the layer's files loads the
    /// chain's file of that name or reports it missing, never ours.
    #[test]
    fn the_core_never_loads_a_file_of_ours() {
        let ours = Addon::layer().toc.files;
        let row = ours
            .iter()
            .find(|f| f.as_str() == "ScrollTemplates.xml")
            .expect("the layer ships ScrollTemplates.xml");
        let toc = format!("{row}\n");
        let _chain = fixture::lay(&[
            (reference_ui::TOC, Some(toc.as_bytes())),
            (&format!(r"Interface\FrameXML\{row}"), None),
        ]);
        let s = UiScript::new().unwrap();
        let failures = load_core(&s);
        assert!(
            failures.len() == 1 && failures[0].contains("not found"),
            "{failures:#?}"
        );
        assert!(
            !s.eval::<bool>("return BenillaScrollBar_Step ~= nil")
                .unwrap(),
            "the core loaded the layer's own ScrollTemplates.xml"
        );
    }

    /// Against the player's own install: the core's load list is their `FrameXML.toc`'s file
    /// lines, read here byte by byte, in order, and every one resolves off their chain.
    #[test]
    fn the_cores_load_list_is_the_players_own_toc() {
        let _data = benilla_formats::wow_data_or_skip!();
        let bytes = reference_ui::read(reference_ui::TOC).expect("the player's FrameXML.toc");
        let text = String::from_utf8_lossy(&bytes);
        let want: Vec<String> = text
            .trim_start_matches('\u{feff}')
            .split("\r\n")
            .flat_map(|l| l.split('\n'))
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| format!(r"Interface\FrameXML\{l}"))
            .collect();
        let core = reference_ui::core().expect("the player's FrameXML.toc");
        assert_eq!(core.toc.files, want);
        assert!(want.len() >= 90, "only {} rows parsed", want.len());
        for row in &core.toc.files {
            assert!(
                reference_ui::read(row).is_some(),
                "FrameXML.toc lists {row}, which the chain does not hold"
            );
        }
    }

    /// Order shows: the frames registered for one event run in registration order (the event signal
    /// walks its tail-appended list), so the toc's row order is their handlers' order.
    /// `ExhaustionTick` (`MainMenuBar.lua:13`) and `PlayerFrame` (`PlayerFrame.lua:17`) both take
    /// `PLAYER_UPDATE_RESTING`, and the toc lists `MainMenuBar.xml` above `PlayerFrame.xml`.
    #[test]
    fn two_stock_frames_on_one_event_run_in_the_tocs_order() {
        let _data = benilla_formats::wow_data_or_skip!();
        let _l = crate::runtime::local_state::test_env::ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let toc = reference_ui::read(reference_ui::TOC).expect("the player's FrameXML.toc");
        let toc = String::from_utf8_lossy(&toc);
        let at = |leaf: &str| {
            toc.lines()
                .position(|l| l.trim() == leaf)
                .unwrap_or_else(|| panic!("FrameXML.toc lists {leaf}"))
        };
        assert!(
            at("MainMenuBar.xml") < at("PlayerFrame.xml"),
            "the stock toc's order"
        );
        let (mut s, failures) =
            super::super::layer_tests::production_load_with("event-order", false, "", |_| {});
        assert!(failures.is_empty(), "load failures: {failures:#?}");
        s.run(
            r#"EVENT_ORDER = {}
            for _, name in ipairs({ "PlayerFrame", "ExhaustionTick" }) do
                local who = name
                getglobal(who):SetScript("OnEvent", function() table.insert(EVENT_ORDER, who) end)
            end"#,
        )
        .unwrap();
        s.fire_event("PLAYER_UPDATE_RESTING", vec![]);
        let order: Vec<String> = s.eval("return EVENT_ORDER").unwrap();
        assert_eq!(order, ["ExhaustionTick", "PlayerFrame"]);
    }

    /// A shipped `.xml` the layer does not list never loads, with no error to say so.
    #[test]
    fn the_manifest_lists_every_shipped_file_and_nothing_else() {
        let mut listed = shipped_manifest_files();
        let mut shipped: Vec<String> = super::super::content::shipped_files()
            .filter(|f| f.ends_with(".xml"))
            .map(str::to_owned)
            .collect();
        listed.sort();
        shipped.sort();
        assert_eq!(listed, shipped);
    }

    /// [`reference_ui::is_chain_entry`] reads a path separator as a chain entry, so a shipped file
    /// in a subdirectory would be looked for on the player's install instead.
    #[test]
    fn every_file_we_ship_is_a_bare_name_so_a_path_can_only_mean_the_chain() {
        for name in super::super::content::shipped_files() {
            assert!(
                !reference_ui::is_chain_entry(name),
                "assets/ui is flat, but ships {name}: a separator makes it a file off the install"
            );
        }
    }

    /// A patched chain's `Bindings.xml`, rows reordered, a body edited, the loader's skips and an
    /// empty row, which it keeps.
    const PATCHED_BINDINGS: &[u8] = br#"<Bindings>
    <Binding name="TOGGLEBACKPACK" header="INTERFACE">Probe("bag")</Binding>
    <Binding name="JUMP" header="MOVEMENT">Probe("edited jump")</Binding>
    <Binding name="TOGGLESTATS" hidden="true" debug="true">Probe("debug")</Binding>
    <Binding name="EMPTYROW"></Binding>
    <Bindings><Binding name="NESTEDROW">Probe("nested")</Binding></Bindings>
    <Binding name="ITUNES_PLAYPAUSE" header="ITUNES_REMOTE" platform="mac">Probe("mac")</Binding>
</Bindings>"#;

    /// A loose `WTF\DefaultBindings.wtf` in the install is the default key set, ahead of the
    /// chain's (`0x5643c9`, flag 1); without one the chain's answers. The test in 12340: an extra
    /// `bind CTRL-SHIFT-F12 TOGGLEWORLDMAP` in the loose file reached `GetBindingKey`.
    #[test]
    fn a_loose_default_bindings_file_is_the_default_set() {
        let _chain = fixture::lay(&[(
            reference_ui::DEFAULT_BINDINGS,
            Some(b"bind M TOGGLEWORLDMAP\r\n"),
        )]);
        assert_eq!(
            default_bindings(),
            vec![("M".to_string(), "TOGGLEWORLDMAP".to_string())]
        );
        let tmp = std::env::temp_dir().join(format!("benilla-defaults-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("Data")).unwrap();
        std::fs::create_dir_all(tmp.join("WTF")).unwrap();
        std::fs::write(
            tmp.join("WTF/DefaultBindings.wtf"),
            b"bind M TOGGLEWORLDMAP\r\nbind CTRL-SHIFT-F12 TOGGLEWORLDMAP\r\n",
        )
        .unwrap();
        let _g = crate::runtime::loose_files::lay(crate::runtime::loose_files::install_roots(
            &tmp,
            &tmp.join("Data"),
            None,
            false,
        ));
        let keys: Vec<String> = default_bindings()
            .into_iter()
            .filter(|(_, command)| command == "TOGGLEWORLDMAP")
            .map(|(key, _)| key)
            .collect();
        assert_eq!(keys, ["M", "CTRL-SHIFT-F12"]);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The core's commands are the chain's `Bindings.xml`, loaded after the toc's files (which see
    /// none) as the UI init does: its order, its headers and its bodies are what registers and
    /// runs, the defaults are the chain's `DefaultBindings.wtf`, a debug and a nested row are no
    /// commands, and an empty row is one that runs nothing. The Mac row is a command on the Mac
    /// build alone, each build keeping the rows of its own `platform` (`0x564470`, `0x602e82`).
    #[test]
    fn the_cores_commands_are_the_chain_bindings_xml() {
        const TOC_LUA: &[u8] =
            b"TOC_SAW = GetNumBindings() function Probe(n) PROBED = (PROBED or '') .. n end";
        let _chain = fixture::lay(&[
            (reference_ui::TOC, Some(b"a.lua\r\n")),
            (r"Interface\FrameXML\a.lua", Some(TOC_LUA)),
            (reference_ui::BINDINGS, Some(PATCHED_BINDINGS)),
            (
                reference_ui::DEFAULT_BINDINGS,
                Some(b"bind J JUMP\r\nbind B TOGGLEBACKPACK\r\nbind CTRL-Y TOGGLESTATS\r\n"),
            ),
        ]);
        let row = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        for os in [ClientOs::Pc, ClientOs::Mac] {
            let mac = os == ClientOs::Mac;
            let mut s = UiScript::new_on(os).unwrap();
            s.set_default_bindings(default_bindings());
            s.load_binding_set(1);
            let failures = load_core(&s);
            assert!(failures.is_empty(), "{os:?}: {failures:#?}");
            assert_eq!(s.eval::<i64>("return TOC_SAW").unwrap(), 0);
            let rows: Vec<Vec<String>> = s
                .eval(
                    "local out = {} \
                     for i = 1, GetNumBindings() do out[i] = { GetBinding(i) } end \
                     return out",
                )
                .unwrap();
            let mut want = vec![
                row(&["HEADER_INTERFACE"]),
                row(&["TOGGLEBACKPACK", "B"]),
                row(&["HEADER_MOVEMENT"]),
                row(&["JUMP", "J"]),
                row(&["EMPTYROW"]),
            ];
            if mac {
                want.extend([row(&["HEADER_ITUNES_REMOTE"]), row(&["ITUNES_PLAYPAUSE"])]);
            }
            assert_eq!(rows, want, "{os:?}");
            assert!(s.execute_binding("JUMP", true).unwrap());
            assert_eq!(s.eval::<String>("return PROBED").unwrap(), "edited jump");
            assert_eq!(
                s.execute_binding("ITUNES_PLAYPAUSE", true).unwrap(),
                mac,
                "{os:?}: the Mac row is a command on the Mac build alone"
            );
            assert!(
                s.execute_binding("EMPTYROW", true).unwrap(),
                "{os:?}: the empty row is a command"
            );
            for skipped in ["TOGGLESTATS", "NESTEDROW"] {
                assert!(
                    !s.execute_binding(skipped, true).unwrap(),
                    "{os:?}: {skipped} is no command"
                );
            }
            assert_eq!(
                s.eval::<String>(r#"return GetBindingAction("CTRL-Y")"#)
                    .unwrap(),
                "TOGGLESTATS",
                "a default key on a command the file never declared is still the key table's"
            );
        }
    }

    /// A chain without `Bindings.xml` loads no command and fails nothing.
    #[test]
    fn a_chain_without_bindings_xml_declares_no_command() {
        let _chain = fixture::lay(&[
            (reference_ui::TOC, Some(b"")),
            (reference_ui::BINDINGS, None),
        ]);
        let s = UiScript::new().unwrap();
        assert!(load_core(&s).is_empty());
        assert_eq!(s.eval::<i64>("return GetNumBindings()").unwrap(), 0);
    }

    /// The install's own file read as the loader reads it: 219 commands once the nine debug rows
    /// are skipped, the Mac rows among them for the Mac build alone; the six `MOVEVIEW*` rows sit
    /// in an XML comment.
    #[test]
    fn the_installs_bindings_xml_reads_as_the_loader_reads_it() {
        benilla_formats::wow_data_or_skip!();
        let binds = benilla_ui::bindings_xml::parse(&stock_bindings_file().unwrap()).unwrap();
        // 12340's 273 rows less its 11 `debug` ones, which the loader skips.
        assert_eq!(binds.len(), 262);
        assert_eq!(binds.iter().filter(|b| b.run_on_up).count(), 101);
        assert_eq!(binds.iter().filter(|b| b.header.is_some()).count(), 19);
        assert_eq!(binds.iter().filter(|b| b.hidden).count(), 2);
        assert_eq!(binds.iter().filter(|b| b.platform.is_some()).count(), 9);
        let names: Vec<&str> = binds.iter().map(|b| b.name.as_str()).collect();
        for gone in ["TOGGLESTATS", "RESETPERFORMANCEVALUES", "MOVEVIEWIN"] {
            assert!(!names.contains(&gone), "{gone}");
        }
        for kept in [
            "MOVEANDSTEER",
            "PITCHUP",
            "TURNORACTION",
            "TOGGLEUI",
            "RAIDTARGETNONE",
        ] {
            assert!(names.contains(&kept), "{kept}");
        }
        assert_eq!(binds[0].header.as_deref(), Some("MOVEMENT"));

        // Registered on each build: the PC one keeps every row but the nine Mac ones, so its list
        // walks 251 visible commands and 17 headers; the Mac one keeps them too, and their two
        // headers, `ITUNES_REMOTE` and `MOVIE_RECORDING`.
        for (os, rows) in [(ClientOs::Pc, 268), (ClientOs::Mac, 279)] {
            let mut s = UiScript::new_on(os).unwrap();
            load_stock_bindings(&mut s);
            assert_eq!(
                s.eval::<i64>("return GetNumBindings()").unwrap(),
                rows,
                "{os:?}"
            );
            let has_itunes: bool = s
                .eval(
                    "for i = 1, GetNumBindings() do \
                     if GetBinding(i) == 'ITUNES_PLAYPAUSE' then return true end end \
                     return false",
                )
                .unwrap();
            assert_eq!(has_itunes, os == ClientOs::Mac, "{os:?}");
        }
    }
}
