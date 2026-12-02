//! The UI-engine bridge: hosts [`benilla_ui::script::UiScript`] and feeds its
//! [`extract`](benilla_ui::script::UiScript::extract) output into the quad pass
//! ([`crate::ui_pass::UiQuads`]) every frame. The script side is WoW UI space (y-up, origin
//! bottom-left, a root 768 units tall, the UI scale being `UIParent`'s own); [`seam_scale`] carries
//! quads ×s out and the mouse ÷s in, and extraction flips to y-down window px.

use bevy::prelude::*;

use benilla_ui::script::{ActionSlot, ScriptValue, UiScript, UnitState};

use crate::net::NetHandlerApp;
use crate::ui_unit::UnitFeed;
use benilla_world::schedule::WorldStage;

/// The addon folder: discovery, manifests, the enable file and the load walk.
pub(crate) mod addons;
mod content;
pub(crate) mod extract;
/// The stock glue screens.
pub(crate) mod glue;
/// The glue manager's screen states over the native login, for the stock glue screens.
pub(crate) mod glue_mgr;
pub(crate) mod glue_scene;
mod input;
pub(crate) mod live;
pub(crate) mod raises;
pub(crate) mod safe_world;
pub(crate) use raises::{InTurn, VmTurn};
#[cfg(test)]
pub(crate) mod live_tests;
// The press-frame tests run the input pass as a system of their own.
#[cfg(test)]
pub(crate) use input::feed_ui_input;
#[cfg(test)]
mod characterization_tests;
#[cfg(test)]
mod demo_unit_tests;
#[cfg(test)]
mod feed_census_tests;
#[cfg(test)]
mod layer_tests;
mod load_log;
mod manifest;
#[cfg(test)]
mod raise_census_tests;
#[cfg(test)]
mod raise_step_census_tests;
/// The server alert's fetch and `LaunchURL`'s browser, for the stock glue screens.
pub(crate) mod server_alert;
#[cfg(test)]
mod stock_load_tests;

/// The stock FrameXML this client runs off the player's own patch chain; its header is the rule.
mod reference_ui;

/// What the host remembers per VM, so a seed or change-memo never outlives the VM it was for.
mod session;

/// The feed gate: a UI feed's input-side early-out, audited by `WOW_FEED_GATE_CHECK=1`.
pub(crate) mod gate;

pub(crate) use session::VmMemo;

// Not test-only: the addon harness loads the whole shipped interface under each addon.
pub(crate) use manifest::default_bindings;
pub(crate) use manifest::load_default_ui;
pub(crate) use manifest::load_ingame_ui;
#[cfg(test)]
pub(crate) use manifest::{load_stock_bindings, stock_bindings_file};

/// Whether the pointer is over any UI (the egui dev overlay or a player-UI frame), combined by
/// [`arbitrate_pointer_over_ui`]; gameplay reads it, so it is not the dev plugin's.
#[derive(Resource, Default)]
pub(crate) struct PointerOverUi(pub(crate) bool);

/// A synthetic pointer owns the mouse this frame (the drag probe's gesture), so
/// [`input::feed_ui_input`] skips its mouse half and never feeds the real cursor.
#[derive(Resource, Default)]
pub(crate) struct SyntheticPointer(pub(crate) bool);

/// A capture never reads the OS pointer: set for a whole `$WOW_CAPTURE`/`$WOW_CAPTURE_UI` run, so
/// its pixels never depend on where the real cursor rests.
#[derive(Resource, Default)]
pub(crate) struct CapturePointerPinned(pub(crate) bool);

/// The egui dev overlay's half of the pointer arbitration, written by `track_pointer_over_ui`;
/// defined here so a build without dev overlays still has the type.
#[derive(Resource, Default)]
pub(crate) struct EguiPointerOver(pub(crate) bool);

/// Whether the dev `I` inspector's world picking is armed; `player::control` and `target::click`
/// read it every frame, so it lives here, and the default (disarmed) is the player's.
#[derive(Resource, Default)]
pub(crate) struct InspectMode {
    pub(crate) enabled: bool,
}

/// One frame's UI-pass phase split in μs, as the `[ui-cost]` line prints it; owned by the
/// producer so it exists whether or not its reader, `hover_log`, is compiled in.
#[derive(Resource, Default, Clone)]
pub(crate) struct UiFrameCost {
    /// FontStrings the layout had the font engine shape this frame, and the first few by name.
    pub(crate) measured: usize,
    pub(crate) measured_texts: Vec<String>,
    pub(crate) tick: u128,
    pub(crate) resolve: u128,
    pub(crate) measure: u128,
    pub(crate) extract: u128,
    pub(crate) convert: u128,
    pub(crate) diff: u128,
    pub(crate) quads: usize,
    pub(crate) solves: u64,
    /// Full layout-graph derivations this frame, each about 30× a solve; expected zero.
    pub(crate) derives: u64,
    pub(crate) skipped: bool,
    /// Entries the splice re-converted this frame; 0 on a settled or full-conversion frame.
    pub(crate) spliced: usize,
    /// Entries the splice dropped (drawn last frame, not now); `[ui-cost] dropped=` prints it.
    pub(crate) dropped: usize,
}

/// Whether [`UiFrameCost`] is wanted this run: `WOW_UI_COST=1` or the hover recorder.
#[derive(Resource, Default)]
pub(crate) struct UiCostWanted(pub(crate) bool);

/// The mouse-enabled player-UI frame under the cursor; world pick and camera look yield to it.
#[derive(Resource, Default)]
pub(crate) struct PlayerUiHover(pub(crate) Option<u32>);

/// Who owns this frame's keys (the client's key-owner gate), written in [`UiPress`] and
/// read after it: a focused EditBox takes every key, a shown keyboard-enabled frame only the key it
/// ate. Neither releases a held key: only the window deactivate and the world-enter cascade clear
/// the direction bits, so W keeps running while you type.
#[derive(Resource, Default)]
pub(crate) struct UiKeyboardCapture {
    /// A focused EditBox eats every key.
    pub(crate) typing: bool,
    /// Keys a shown keyboard-enabled frame consumed this frame (the existence gate), per key so the
    /// map eating `M` suppresses no other binding; raw codes, as read.
    pub(crate) consumed: Vec<bevy::input::keyboard::KeyCode>,
    /// The arrows fall through: the focused box is in alt-arrow mode and ALT is up, so the
    /// reference declines them and the world frame runs their bindings.
    pub(crate) arrows_fall_through: bool,
}

/// A left press claimed for a payload drop: it settles as a [`crate::target::WorldDropClick`].
#[derive(Resource, Default)]
pub(crate) struct PlayerUiClickConsumed(pub(crate) bool);

/// Whether the cursor carries a payload, a `Send` mirror. A click on sky with one held never
/// deselects: the reference gates its nothing-leg `SetSelection(0,0)` on no payload.
#[derive(Resource, Default)]
pub(crate) struct CursorPayloadHeld(pub(crate) bool);

/// The host log's script-error tally: a distinct error is logged once, traceback and all, and its
/// repeats are counted, a line at each power of ten. 3.3.5a's ScriptErrorsFrame keys on message
/// and stack and counts a repeat in place (`Blizzard_DebugTools.lua:390`); a handler that raises
/// every frame keeps raising (the handler still sees each one), only the log stops repeating it.
#[derive(Default)]
pub(super) struct ScriptErrorTally(std::collections::HashMap<String, u64>);

impl ScriptErrorTally {
    /// Past this many distinct errors a new one is logged whole and not tallied, so a message
    /// that embeds a changing value cannot grow the map without bound.
    const DISTINCT_CAP: usize = 4096;

    pub(super) fn log(&mut self, channel: &str, err: String) {
        if let Some(line) = self.line(err) {
            warn!("{channel}: {line}");
        }
    }

    /// The log line for one more occurrence of `err`, or `None` for a repeat that stays quiet.
    fn line(&mut self, err: String) -> Option<String> {
        if let Some(n) = self.0.get_mut(&err) {
            *n += 1;
            let head = err.lines().next().unwrap_or_default();
            return (*n >= 10 && 10u64.pow(n.ilog10()) == *n)
                .then(|| format!("repeated {n} times: {head}"));
        }
        let line = format!("{err} (first occurrence; tallying)");
        if self.0.len() < Self::DISTINCT_CAP {
            self.0.insert(err, 1);
        }
        Some(line)
    }
}

#[cfg(test)]
mod script_error_tally_tests {
    use super::ScriptErrorTally;

    const ERR: &str = "ActionButton1:OnUpdate: attempt to index local 'self' (a nil value)\n\
                       stack traceback:\n\t[C]: in ?";

    #[test]
    fn a_repeat_is_logged_once_then_at_each_power_of_ten() {
        let mut t = ScriptErrorTally::default();
        let logged: Vec<(u64, String)> = (1..=1000)
            .filter_map(|i| t.line(ERR.to_string()).map(|l| (i, l)))
            .collect();
        let at: Vec<u64> = logged.iter().map(|(i, _)| *i).collect();
        assert_eq!(at, [1, 10, 100, 1000]);
        assert!(
            logged[0].1.contains("stack traceback"),
            "the first carries the traceback"
        );
        assert_eq!(
            logged[1].1,
            "repeated 10 times: ActionButton1:OnUpdate: attempt to index local 'self' (a nil value)",
            "a repeat line is one line"
        );
    }

    #[test]
    fn distinct_errors_each_get_their_first_line() {
        let mut t = ScriptErrorTally::default();
        assert!(t.line("a".into()).is_some());
        assert!(t.line("b".into()).is_some());
        assert!(t.line("a".into()).is_none());
    }

    #[test]
    fn past_the_cap_a_new_error_is_logged_every_time() {
        let mut t = ScriptErrorTally::default();
        for i in 0..ScriptErrorTally::DISTINCT_CAP {
            t.line(i.to_string());
        }
        assert!(t.line("late".into()).is_some());
        assert!(t.line("late".into()).is_some(), "untallied, never silenced");
    }
}

/// What [`extract::tick_script`] hands [`extract::paint_script`]; with `live` false (no VM or
/// window) the paint does nothing.
#[derive(Resource, Default)]
pub(crate) struct UiPassState {
    pub(crate) live: bool,
    /// The 768-virtual seam scale this frame was ticked under.
    pub(crate) seam: f32,
    pub(crate) dpi: f32,
    /// The meter's first three phases, so one `[ui-cost]` row still describes one frame.
    pub(crate) us_tick: u128,
    pub(crate) us_resolve: u128,
    pub(crate) us_measure: u128,
    /// The layout counters before the tick, so the row's `solves` and `derives` cover both halves.
    pub(crate) solves_before: u64,
    pub(crate) derives_before: u64,
    /// The model's mutation count after the tick half, for the `[ui-cost]` row's `ep=` split.
    pub(crate) epoch_tick: u64,
}

/// UI chrome under the pointer: [`PointerOverUi`] minus the nameplates, which take the mouse but
/// not the wheel. The reference has no such bit: a wheel notch walks the strata and falls through
/// any frame without `OnMouseWheel` to the world frame.
#[derive(Resource, Default)]
pub(crate) struct PointerOverUiPanel(pub(crate) bool);

/// The player-UI press pass, after [`WorldStage::Net`] and before [`UiFeed`]: the pointer and key
/// feed (hit-testing the rects the last tick resolved, the ones on screen), the binding dispatch
/// and the script calls they make, so a press is sent and its GCD published in its own frame. The
/// reference handles input (`0x480410`) ahead of the paint, whose layer update (`0x495810` →
/// `0x495320`) runs `OnUpdate` and the cooldown widgets.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UiPress;

/// [`PointerOverUi`]'s arbiter, in [`UiPress`] after the pointer feed.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PointerArbiter;

/// The player-UI feed phase, after [`UiPress`] and ungated (`UnitFeed` is the gated sub-phase):
/// every push this frame's tick must see, as in the reference's frame, where packet dispatch
/// precedes every script event signal and both precede `OnUpdate`. Every VM holder in `Update` is
/// in this set, in [`UiPress`], [`UiSignals`] or [`UiDrain`], as `game_plugins::schedule_tests` checks.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UiFeed;

/// The game UI's idle tail, after the whole [`UiFeed`] phase and before the tick: the watch timers and the frame's unique signals fire after every handler's events (`0x52b229`, `0x52b247`).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UiSignals;

/// The player-UI paint pass, after the camera so world-anchored widgets use this frame's view.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UiPaint;

/// The VM's tick (`OnUpdate`, the layout, the cooldown widgets' update), before
/// [`WorldStage::Input`]; what the press and the tick queued drains in [`UiDrain`].
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UiInput;

/// The drains of what the press and the tick queued, after [`UiInput`] and before
/// [`WorldStage::Input`]: a call's effect lands before the world update moves anyone, as the
/// reference runs input (`0x47f12d`) before the movement idle (`0x47f15b`, `0x6f1490`).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UiDrain;

/// The frame's `GetTime`, which does not restart with the VM: the reference's `GetTime` is
/// `GetTickCount`, and stock `Cooldown.lua:3` gates on `start > 0`, so a reset would hide every
/// running cooldown's sweep.
#[derive(Resource, Default)]
pub(crate) struct UiClock {
    /// The VM clock after the frame's tick, in seconds since this process started.
    pub(crate) ui_now: f64,
}

/// The FrameXML digest this process loads, which the corpus harness stamps on each report.
pub(crate) fn framexml_digest() -> String {
    content::digest()
}

/// Run a Lua chunk and log a failure: the form for any run whose `Result` is not consumed.
pub(crate) fn run_or_warn(script: &benilla_ui::script::UiScript, chunk: &str) {
    if let Err(e) = script.run(chunk) {
        warn!("ui_script: chunk failed: {e}");
    }
}

/// `UIParent`'s scale, resolved from [`UiScaleSetting`] ([`resolve_ui_scale`]) and written to the
/// in-game VM's frame ([`UiScript::set_ui_scale`]). Tests pin the `Default` 1.0.
#[derive(Resource, PartialEq)]
pub(crate) struct UiScaleCvar(pub(crate) f32);

impl Default for UiScaleCvar {
    fn default() -> Self {
        Self(1.0)
    }
}

/// The two rows the UI parent's scale follows: `uiScale` (registered "1.0", callback `0x518b60`)
/// and `useUiScale` ("0", callback `0x5237e0`). `$WOW_UI_SCALE` sets the scale for the session.
#[derive(Resource, Clone, Copy, PartialEq, Debug)]
pub(crate) struct UiScaleSetting {
    pub(crate) ui_scale: f32,
    pub(crate) use_ui_scale: bool,
    /// `$WOW_UI_SCALE`, which outranks both rows.
    pub(crate) env: Option<f32>,
}

impl Default for UiScaleSetting {
    fn default() -> Self {
        Self {
            ui_scale: 1.0,
            use_ui_scale: false,
            env: std::env::var("WOW_UI_SCALE")
                .ok()
                .and_then(|v| v.parse::<f32>().ok())
                .map(|v| v.clamp(0.5, 1.5)),
        }
    }
}

impl UiScaleSetting {
    /// The UI parent's scale on a window `width` × `height` px. With `useUiScale` on it is
    /// `uiScale`, floored at 0.64 (the UI scale set `0x513240`); off, `768 / height` above 768 px
    /// tall and 1.0 at or below, held to [0.9, 1.0] (the screen-size scale `0x51fb80`). Both cap it
    /// at `aspect × 0.75` on a window narrower than 4:3, so the UI's 1024-unit width still fits.
    pub(crate) fn resolve(&self, width: f32, height: f32) -> f32 {
        if let Some(env) = self.env {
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
        if self.use_ui_scale {
            narrow(self.ui_scale).max(0.64)
        } else {
            let scale = if height > 768.0 { 768.0 / height } else { 1.0 };
            narrow(scale).max(0.9).max(0.64)
        }
    }
}

/// Re-derive [`UiScaleCvar`] when either row or the window's size moves, as the reference's two
/// callbacks and its mode-set path (the screen-size scale on a new screen size) do.
pub(crate) fn resolve_ui_scale(
    setting: Res<UiScaleSetting>,
    windows: Query<Ref<Window>, With<bevy::window::PrimaryWindow>>,
    mut scale: ResMut<UiScaleCvar>,
) {
    let Ok(window) = windows.single() else {
        return;
    };
    if !setting.is_changed() && !window.is_changed() {
        return;
    }
    let res = &window.resolution;
    let want = setting.resolve(res.physical_width() as f32, res.physical_height() as f32);
    scale.set_if_neq(UiScaleCvar(want));
}

/// The seam scale `s`, window px per root unit (`windowH/768`), used at every crossing of the VM
/// boundary; identity for a degenerate window (h ≤ 0, before winit).
pub(crate) fn seam_scale(window_h: f32) -> f32 {
    if window_h > 0.0 {
        window_h / 768.0
    } else {
        1.0
    }
}

/// The Lua UI host (a `NonSend` resource: an mlua VM is `!Send`) and its per-frame passes.
pub(crate) struct UiScriptPlugin;

/// `uiScale`'s and `useUiScale`'s change callbacks, into the setting [`resolve_ui_scale`] reads.
pub(crate) fn on_cvar(ev: On<crate::cvars::CvarChanged>, mut setting: ResMut<UiScaleSetting>) {
    if ev.is("uiScale") {
        setting.ui_scale = ev.num();
    } else if ev.is("useUiScale") {
        setting.use_ui_scale = benilla_ui::script::sstr_to_int(&ev.new) != 0;
    }
}

/// `/console reloadUI`: the same deferred rebuild `ReloadUI()` and `/reload` queue.
fn console_reload_ui(world: &mut World, _args: &str) -> Vec<String> {
    if world.get_non_send_resource::<UiScript>().is_none() {
        return vec!["reloadUI: no interface to reload".to_string()];
    }
    crate::ui_logout::run_request(world, benilla_ui::script::SessionRequest::ReloadUi);
    Vec::new()
}

impl Plugin for UiScriptPlugin {
    fn build(&self, app: &mut App) {
        use crate::console::ConsoleCommandApp;
        app.add_observer(on_cvar);
        app.console_command("reloadUI", "Reload the interface.", console_reload_ui);
        // The quit root runs in `Last`: the close button's `AppExit` is written in `PostUpdate`.
        crate::shutdown::on_app_exit(app, shutdown_on_exit.into_configs());
        glue_mgr::register(app);
        app.init_resource::<UiScaleCvar>()
            .init_resource::<UiScaleSetting>()
            // Before anything reads the scale: at boot after the file's rows land, then each frame
            // first, so a resize or a row write reaches this frame's seam.
            .add_systems(Startup, resolve_ui_scale.after(crate::cvars::CvarLoad))
            .add_systems(PreUpdate, resolve_ui_scale)
            .init_resource::<glue_mgr::GlueMgr>()
            .init_resource::<UiFrameCost>()
            .init_resource::<crate::bindings::WheelNotches>()
            .init_resource::<UiCostWanted>()
            .init_resource::<PointerOverUi>()
            .init_resource::<SyntheticPointer>()
            .insert_resource(CapturePointerPinned(
                std::env::var_os("WOW_CAPTURE").is_some()
                    || std::env::var_os("WOW_CAPTURE_UI").is_some(),
            ))
            .init_resource::<EguiPointerOver>()
            .init_resource::<InspectMode>()
            .init_resource::<PlayerUiHover>()
            .init_resource::<UiKeyboardCapture>()
            .init_resource::<PlayerUiClickConsumed>()
            .init_resource::<CursorPayloadHeld>()
            .init_resource::<UiClock>()
            .init_resource::<AddOnIdentity>()
            // After `AssetSet::Open`: the VM's first load is the chain's `GlobalStrings.lua`.
            .add_systems(
                Startup,
                setup_script
                    .after(benilla_assets::AssetSet::Open)
                    .after(crate::cvars::CvarLoad)
                    .after(resolve_ui_scale),
            )
            // The in-game UI loads on world entry, as the reference's does, once the loading cover
            // has presented, so its ~0.5 s never stalls the cover's first frame.
            .add_systems(
                OnEnter(crate::char_select::ClientState::InWorld),
                lifecycle::arm_entry_ui_load,
            )
            // The shutdown tail: events, then writes, in the reference's order.
            .add_systems(
                OnExit(crate::char_select::ClientState::InWorld),
                end_ui_session,
            )
            // `init_` here and in `UiUnitPlugin`: either plugin may be built alone in a test.
            .init_resource::<LeavingWorldArmed>()
            .add_message::<WorldLeaveSweepMessage>()
            .add_systems(Update, lifecycle::arm_leaving_world_on_self_create)
            // A queued `ReloadUI()` runs in `PreUpdate`, a frame after its drain (the reference's
            // deferral) and before every `Update` seed or feed.
            .init_resource::<ReloadUiPending>()
            .init_resource::<ReloadEntry>()
            // Both are exclusive edges on the VM and must not interleave.
            // The login goes first: an entry load that ran last frame owes it on this one.
            .add_systems(
                PreUpdate,
                (
                    lifecycle::send_owed_login,
                    run_pending_reload,
                    lifecycle::run_pending_entry_load,
                )
                    .chain(),
            )
            // The UI phases in order after the net drain: the press, the feeds, the tick, its
            // drains, then the paint.
            .configure_sets(
                Update,
                (
                    UiPress.after(WorldStage::Net),
                    UiFeed,
                    UiSignals,
                    UiInput.before(WorldStage::Input),
                    UiDrain.before(WorldStage::Input),
                    UiPaint,
                )
                    .chain(),
            )
            // The raise steps between the phases.
            .add_plugins(raises::schedule)
            // The area resolves after the input's calls drain and before the paint (`0x47f15b`, `0x47f163`).
            .configure_sets(
                Update,
                benilla_world::terrain_stream::AreaAuthoritySet
                    .after(UiDrain)
                    .before(UiPaint),
            )
            // After the tick and its drains: 12340 runs that Lua in the layer update (`0x495823`)
            // and stores the frame time in the world update its render reaches (`0x49582c` ->
            // `0x4fb031` -> `0x4faadf` -> `0x7831bc`), so the frame's Lua reads the ring without it.
            .init_resource::<FrameTimeRing>()
            .add_systems(Update, record_frame_time.after(UiDrain).before(UiPaint))
            // The frame's unique signals, after every handler and feed (`0x614760`); a signal queued before the interface is up waits for it.
            .init_non_send_resource::<live::UniqueSignals>()
            .net_handler(
                benilla_protocol::SessionEventKind::Disconnected,
                live::clear_unique_signals,
            )
            .add_systems(
                Update,
                live::flush_unique_signals
                    .in_set(UiSignals)
                    .run_if(ingame_ui_up),
            )
            // The press hit-tests the rects the last tick resolved, the ones on screen, in-world
            // or on the stock glue screens.
            .init_resource::<UiPassState>()
            .init_resource::<PointerOverUiPanel>()
            .add_systems(
                Update,
                input::feed_ui_input
                    .in_set(UiPress)
                    // So a key a focused box consumed never also fires a binding.
                    .before(crate::bindings::BindingSet),
            )
            .add_systems(Update, extract::tick_script.in_set(UiInput))
            // After the plate driver seats this frame's nameplates, and before the append lane
            // fills the widget slot this pass parks.
            .add_systems(
                Update,
                extract::paint_script
                    .in_set(UiPaint)
                    .after(crate::vplates::VPlateSet)
                    .before(crate::ui_pass::UiQuadAppend),
            )
            // After the hover is known and before the world mouse latch reads `PointerOverUi`.
            .add_systems(
                Update,
                arbitrate_pointer_over_ui
                    .in_set(PointerArbiter)
                    .in_set(UiPress)
                    .after(input::feed_ui_input),
            );

        // A UI capture's synthetic unit snapshots, after the real feed so they win.
        app.add_systems(
            Update,
            demo_unit_feed
                .in_set(UiFeed)
                .after(UnitFeed)
                .run_if(capture_ui_active),
        );
    }
}

/// Whether a capture includes the player UI: world baselines stay UI-free unless
/// [`crate::run_mode::capture_ui_opted_in`], which the UI load and window size also read.
fn capture_ui_active(capture: Option<Res<crate::run_mode::CaptureMode>>) -> bool {
    capture.is_some() && crate::run_mode::capture_ui_opted_in()
}

/// `PointerOverUi = egui dev overlay ∨ player-UI hover`; the dev half is optional.
fn arbitrate_pointer_over_ui(
    egui: Option<Res<EguiPointerOver>>,
    hover: Res<PlayerUiHover>,
    plate_hover: Res<crate::vplates::PlateHover>,
    mut over: ResMut<PointerOverUi>,
    mut panel: ResMut<PointerOverUiPanel>,
) {
    // No cinematic term: the hit test finds the full-screen, mouse-enabled `CinematicFrame`.
    over.0 = egui.is_some_and(|e| e.0) || hover.0.is_some();
    // Chrome excludes the plates; the plate hover is last frame's, as the plate driver runs later.
    panel.0 = over.0 && plate_hover.0.is_none();
}

/// The session lifecycle: the VM's birth, identity, death and reload.
mod lifecycle;
pub(crate) use lifecycle::{
    destroy_game_head, end_ui_session, fire_armed_player_login, ingame_ui_up, ingame_ui_up_in,
    run_leave_world_sweep, run_pending_reload, setup_script, strings_vm, with_vm_out,
    AddOnIdentity, LeavingWorldArmed, LoginOwed, PendingEntryUiLoad, ReloadEntry, ReloadUiPending,
    WorldLeaveSweepMessage,
};
// Test-only: other modules' tests consume these, and a plain re-export would warn unused.
#[cfg(test)]
pub(crate) use lifecycle::load_ingame_ui_on_world_entry;
pub(crate) use lifecycle::shutdown_on_exit;
#[cfg(test)]
pub(crate) use lifecycle::{
    finish_ui_load, initialize_game, install_boot_vm, is_emote_token_line, seat_from_roster,
    shutdown_ui_state,
};

/// The world update's frame-time ring (`0x7831a0`), which `GetFramerate` reads at the call.
#[derive(Resource, Default)]
pub(crate) struct FrameTimeRing(pub(crate) benilla_ui::script::FrameTimes);

/// The world update's store of the frame's tick time into the ring (`0x7831ac`-`0x7831cf`).
fn record_frame_time(time: Res<Time<bevy::time::Real>>, mut ring: ResMut<FrameTimeRing>) {
    ring.0.push(time.delta_secs());
}

/// Synthetic player and target snapshots for a server-less UI capture, and its first events once.
fn demo_unit_feed(world: &mut World, mut fired: Local<VmMemo<bool>>) {
    // A fixture's own self player keeps its guid; else the stand-in's.
    let player = world
        .query_filtered::<&crate::net::Guid, With<crate::net::SelfPlayer>>()
        .iter(world)
        .next()
        .map_or(DEMO_PLAYER_GUID, |g| g.0);
    // The `ui-combopoints` capture's banked points, which `GetComboPoints` reads at the call.
    if std::env::var("WOW_CAPTURE").as_deref() == Ok("ui-combopoints") {
        if let Some(mut combo) = world.get_resource_mut::<crate::spell::ComboPoints>() {
            combo.player = crate::spell::combo::Banked {
                target: DEMO_TARGET_GUID,
                points: 4,
            };
        }
    }
    safe_world::lend(world, |script| demo_units(script, player, &mut fired));
}

/// The synthetic player's guid where the capture spawns no self player.
const DEMO_PLAYER_GUID: u64 = 0x51;
/// The synthetic target's guid: a creature high part; only its distinctness matters.
const DEMO_TARGET_GUID: u64 = 0xF130_0000_0000_0001;
/// The guid a tooltip fixture's hovered snapshot carries; only its distinctness matters.
pub(crate) const DEMO_MOUSEOVER_GUID: u64 = 0xF130_0000_0000_0002;

/// The resolver's stand-in tables for a capture's synthetic units: the World holds no selection
/// or hover, so the tokens name the snapshots' guids, as `addon_harness` does for its own.
fn demo_unit_guids(player: u64) -> benilla_ui::script::UnitGuids {
    benilla_ui::script::UnitGuids {
        player,
        target: DEMO_TARGET_GUID,
        mouseover: DEMO_MOUSEOVER_GUID,
        held: [
            (player, DEMO_TARGET_GUID),
            (DEMO_TARGET_GUID, 0),
            (DEMO_MOUSEOVER_GUID, 0),
        ]
        .into_iter()
        .collect(),
        ..Default::default()
    }
}

/// [`demo_unit_feed`]'s body on the VM, with the `World` lent.
fn demo_units(script: &mut UiScript, player: u64, fired: &mut VmMemo<bool>) {
    // Session-keyed: a fresh VM needs the one-shot events and bar seeds again.
    let fired = fired.get(script);
    // Each frame, ahead of any read: the synthetic snapshots below are what the tokens name.
    crate::dev::set_fixture_units(script, demo_unit_guids(player));
    // Debug (`WOW_CAPTURE_REHOVER=1`): re-fire the world hover every frame, a flapping raycast.
    if std::env::var("WOW_CAPTURE_REHOVER").as_deref() == Ok("1") {
        script.world_tooltip_unit("mouseover");
    }
    script.set_unit(
        "player",
        Some(UnitState {
            exists: true,
            name: Some("Benilla".into()),
            health: 72,
            max_health: 100,
            level: 12,
            power_type: 0, // mana
            power: 45,
            max_power: 80,
            dead: false,
            reaction: 0, // own avatar: no reaction to itself
            // Race/class so the ui-char capture's level line reads "Level 12 Night Elf Warrior".
            race: Some("Night Elf".into()),
            race_file: Some("NightElf".into()),
            class: Some("Warrior".into()),
            class_file: Some("WARRIOR".into()),
            sex: 2,
            is_player: true,
            player_controlled: true,
            guid: player,
            ..Default::default()
        }),
    );
    script.set_unit(
        "target",
        Some(UnitState {
            exists: true,
            name: Some("Young Wolf".into()),
            health: 30,
            max_health: 50,
            level: 3,
            // A powerless beast (maxPower 0): exercises the power-bar-hide path in the capture.
            power_type: 0,
            power: 0,
            max_power: 0,
            dead: false,
            reaction: 4, // neutral: yellow (UnitReactionColor[4])
            // A beast: no race/class tokens (UnitRace/UnitClass report the absent shape).
            race: None,
            race_file: None,
            class: None,
            class_file: None,
            sex: 0,
            // The tooltip's level line reads "Level 3 Beast".
            creature_type_name: Some("Beast".into()),
            // `GetComboPoints` reports only points banked on the current target's guid.
            guid: DEMO_TARGET_GUID,
            ..Default::default()
        }),
    );
    // The combo dots need a rogue and banked points, seeded only for `ui-combopoints`.
    if std::env::var("WOW_CAPTURE").as_deref() == Ok("ui-combopoints") {
        crate::dev::set_fixture_player(
            script,
            benilla_ui::script::PlayerReqState {
                level: 12,
                class_id: 4, // rogue
                ..Default::default()
            },
        );
        script.fire_event(
            "UNIT_COMBO_POINTS",
            vec![benilla_ui::script::ScriptValue::Str("player".into())],
        );
    }
    if !*fired {
        // Battle-stance page slots (actions 73..); slot 80 is a consumable stack of 5, since stock
        // `ActionButton_UpdateCount` shows only a consumable's count (`ActionButton.lua:287`).
        crate::dev::set_fixture_bonus_bar_offset(script, 1);
        // A macro on button 4; a capture has no character for `ui_macro::load_macros` to read.
        script.set_macros(benilla_ui::script::MacroState {
            account: vec![benilla_ui::script::MacroView {
                name: "spawn".into(),
                texture: Some("Interface\\Icons\\Ability_Racial_Cannibalize".into()),
                body: ".spawn 16032".into(),
            }],
            character: Vec::new(),
        });
        for (action, icon, kind, id, count) in [
            (
                73,
                "Interface\\Icons\\Ability_SteelMelee",
                0x00u8,
                100u32,
                0u32,
            ),
            (74, "Interface\\Icons\\Ability_Rogue_Ambush", 0x00, 101, 0),
            (
                75,
                "Interface\\Icons\\Ability_Warrior_BattleShout",
                0x00,
                102,
                0,
            ),
            (
                76,
                "Interface\\Icons\\Ability_Racial_Cannibalize",
                0x40,
                1,
                0,
            ),
            (80, "Interface\\Icons\\INV_Misc_Food_16", 0x80, 117, 5),
            (84, "Interface\\Icons\\Spell_Holy_SealOfMight", 0x00, 103, 0),
            // BottomLeft is actions 61..72, BottomRight 49..60; an empty multibar well hides.
            (
                61,
                "Interface\\Icons\\Spell_Nature_Regenerate",
                0x00,
                104,
                0,
            ),
            (62, "Interface\\Icons\\Spell_Shadow_Curse", 0x00, 105, 0),
            (
                72,
                "Interface\\Icons\\Spell_Frost_FrostBolt02",
                0x00,
                106,
                0,
            ),
            (49, "Interface\\Icons\\Spell_Fire_FlameBolt", 0x00, 107, 0),
            (60, "Interface\\Icons\\Spell_Holy_Heal", 0x00, 108, 0),
        ] {
            crate::dev::set_fixture_action(
                script,
                action,
                Some(ActionSlot {
                    texture: Some(icon.into()),
                    kind,
                    action: id,
                    count,
                    // The seed's only item slot is the food stack, which is consumable.
                    consumable: kind == 0x80,
                    stackable: false,
                    pet_spell: None,
                }),
            );
            // Server-less a slot has no usable state; a live bar's resting state is usable.
            crate::dev::set_fixture_action_state(
                script,
                action,
                Some(benilla_ui::script::ActionState {
                    usable: true,
                    ..Default::default()
                }),
            );
        }
        // The stance bar: battle active (bonus offset 1), defensive uncastable, berserker cooling.
        crate::dev::set_fixture_shapeshift_forms(
            script,
            vec![
                benilla_ui::script::ShapeshiftFormView {
                    spell_id: 2457,
                    texture: Some("Interface\\Icons\\Ability_Warrior_OffensiveStance".into()),
                    name: "Battle Stance".into(),
                    active: true,
                    castable: true,
                    cooldown: None,
                },
                benilla_ui::script::ShapeshiftFormView {
                    spell_id: 71,
                    texture: Some("Interface\\Icons\\Ability_Warrior_DefensiveStance".into()),
                    name: "Defensive Stance".into(),
                    active: false,
                    castable: false,
                    cooldown: None,
                },
                benilla_ui::script::ShapeshiftFormView {
                    spell_id: 2458,
                    texture: Some("Interface\\Icons\\Ability_Racial_Avatar".into()),
                    name: "Berserker Stance".into(),
                    active: false,
                    castable: true,
                    cooldown: Some((900, 1500, true)),
                },
            ],
        );
        script.fire_event("UPDATE_SHAPESHIFT_FORMS", vec![]);
        // 70% XP, set before `PLAYER_ENTERING_WORLD` so the bar's first update reads it.
        script.set_player_xp(4200, 6000);
        script.fire_event("PLAYER_ENTERING_WORLD", vec![]);
        // The bottom multibars ship off and a capture has no toggle byte, so raise them as the
        // Options rows do; `WOW_DEMO_BOTTOM_BARS=0` leaves them down for the stance shelf art,
        // which `ShapeshiftBar_UpdatePosition` hides under the bottom-left bar.
        if std::env::var("WOW_DEMO_BOTTOM_BARS").as_deref() != Ok("0") {
            let _ = script.run(
                "SHOW_MULTI_ACTIONBAR_1 = 1 SHOW_MULTI_ACTIONBAR_2 = 1 \
                 if MultiActionBar_Update then MultiActionBar_Update() end",
            );
        }
        script.fire_event("PLAYER_XP_UPDATE", vec![]);
        for token in ["player", "target"] {
            script.fire_event("UNIT_HEALTH", vec![ScriptValue::Str(token.into())]);
        }
        script.fire_event("PLAYER_TARGET_CHANGED", vec![]);
        *fired = true;
    }
}

/// A test font engine: every character `.0` wide, 12 tall per line, greedily wrapped.
#[cfg(test)]
pub(crate) struct FixedWidthFont(pub(crate) f32);

#[cfg(test)]
impl benilla_ui::script::TextMeasure for FixedWidthFont {
    fn measure(&mut self, req: &benilla_ui::script::MeasureRequest) -> (f32, f32, f32) {
        let natural = req.text.chars().count() as f32 * self.0;
        match req.wrap_width {
            Some(w) if w > 0.0 && natural > w => (w, 12.0 * (natural / w).ceil(), natural),
            _ => (natural, 12.0, natural),
        }
    }

    /// The caret leg's advance table, answered in the call as the app's engine does, so a box's
    /// `OnCursorChanged` precedes its `OnTextChanged` in one flush; rows break at newlines alone.
    fn editbox_advances(
        &mut self,
        req: &benilla_ui::script::EditBoxAdvanceRequest,
    ) -> Option<(Vec<f32>, Vec<usize>, f32)> {
        let cum = (0..=req.text.len()).map(|i| i as f32 * self.0).collect();
        if req.wrap_width.is_none() {
            return Some((cum, vec![0], 0.0));
        }
        let breaks = req.text.match_indices('\n').map(|(i, _)| i + 1);
        Some((cum, std::iter::once(0).chain(breaks).collect(), 12.0))
    }
}

#[cfg(test)]
pub(crate) mod test_ui;

/// The chat loader's two login events: `UPDATE_CHAT_WINDOWS` once, then `UPDATE_CHAT_COLOR` per
/// registry entry.
#[cfg(test)]
pub(crate) fn fire_chat_login(s: &mut benilla_ui::script::UiScript) {
    // `FCF_OnUpdate` reads `UIOptionsFrame:IsShown()` every frame; stand in a closed one.
    s.run("if not UIOptionsFrame then UIOptionsFrame = CreateFrame('Frame') UIOptionsFrame:Hide() end")
        .expect("the options stand-in");
    s.fire_event("UPDATE_CHAT_WINDOWS", vec![]);
    let renorm = |b: u8| f64::from(b as f32 * (1.0f32 / 255.0f32));
    for entry in s.chat_colors() {
        s.fire_event(
            "UPDATE_CHAT_COLOR",
            vec![
                benilla_ui::script::ScriptValue::Str(entry.name),
                benilla_ui::script::ScriptValue::Number(renorm(entry.rgb[0])),
                benilla_ui::script::ScriptValue::Number(renorm(entry.rgb[1])),
                benilla_ui::script::ScriptValue::Number(renorm(entry.rgb[2])),
            ],
        );
    }
}

/// The `benilla_formats::TokenContext::printf` seam: the client's formatted print over the template
/// filler.
pub(crate) fn token_printf(template: &str, args: &[benilla_formats::TokenNumber]) -> String {
    let args: Vec<_> = args
        .iter()
        .map(|n| match n {
            benilla_formats::TokenNumber::Int(v) => benilla_ui::strings::Arg::D(*v),
            benilla_formats::TokenNumber::Float(v) => benilla_ui::strings::Arg::F(*v),
        })
        .collect();
    benilla_ui::strings::fill(template, &args)
}

/// [`test_ui::load_ui`] for a test module outside `ui_script`, such as `ui_action::feed_tests`.
#[cfg(test)]
pub(crate) fn load_ui_for_test(script: &benilla_ui::script::UiScript, entry: &str) -> usize {
    test_ui::load_ui(script, entry)
}

#[cfg(test)]
mod cinematic_tests;

#[cfg(test)]
mod stock_click_tests;

#[cfg(test)]
mod cast_tests;

#[cfg(test)]
mod mirror_timer_tests;

#[cfg(test)]
mod combat_text_tests;

#[cfg(test)]
mod combat_log_tests;

#[cfg(test)]
mod combo_frame_tests;

#[cfg(test)]
mod rune_frame_tests;

#[cfg(test)]
mod unit_frame_tests;

#[cfg(test)]
mod unit_popup_tests;

#[cfg(test)]
mod chat_resize_tests;

#[cfg(test)]
mod dropdown_tests;

#[cfg(test)]
mod action_bar_tests;

#[cfg(test)]
mod action_bar_move_tests;

#[cfg(test)]
mod exp_bar_tests;

#[cfg(test)]
mod multibar_stance_tests;

#[cfg(test)]
mod pet_bar_tests;

#[cfg(test)]
mod pet_frame_tests;

#[cfg(test)]
mod pet_stable_tests;

#[cfg(test)]
mod tot_frame_tests;

#[cfg(test)]
mod micro_menu_tests;

#[cfg(test)]
mod perf_bar_tests;

#[cfg(test)]
mod panel_tests;

#[cfg(test)]
mod fade_tests;

#[cfg(test)]
mod merchant_tests;

#[cfg(test)]
mod money_frame_tests;

#[cfg(test)]
mod faux_scroll_tests;

/// The stock UIPanelTemplates and OptionsFrameTemplates kit, driven the way an addon drives it.
#[cfg(test)]
mod panel_template_tests;

/// The return-shape gate: `reference/3.3.5a-shapes.tsv` against what this client answers.
#[cfg(test)]
mod shape_gate;

/// The surface gate: the production load's globals and widget methods against the 1.12 tables.
#[cfg(test)]
mod surface_gate;

/// The event argument-shape gate: every fire site against `reference/3.3.5a-events.tsv`.
#[cfg(test)]
mod event_shape_gate;

/// The verb-fired event gate, against `reference/3.3.5a-verb-events.tsv`.
#[cfg(test)]
mod verb_event_gate;

/// The stock BasicControls.xml, which benilla never calls, entered from Lua as an addon does.
#[cfg(test)]
mod basic_controls_tests;

#[cfg(test)]
mod color_picker_tests;

/// `UIParent.xml`'s loose addon-facing helpers, such as `MouseIsOver`.
#[cfg(test)]
mod uiparent_tests;

#[cfg(test)]
mod trainer_tests;

#[cfg(test)]
mod bank_tests;

#[cfg(test)]
mod taxi_tests;

#[cfg(test)]
mod loot_tests;

#[cfg(test)]
mod group_loot_tests;

#[cfg(test)]
pub(crate) mod chat_tests;

/// The chat bubble's `UIMenu` kit driven as a menu: the rows' label and shortcut anchoring.
#[cfg(test)]
mod ui_menu_tests;

/// The chat tab's options menu end to end, over the whole dropdown and colour-picker stack.
#[cfg(test)]
mod chat_options_tests;

#[cfg(test)]
mod bag_tests;
#[cfg(test)]
mod resolve_bench;

#[cfg(test)]
mod tooltip_anchor_tests;

#[cfg(test)]
mod tooltip_compare_tests;

/// `GameTooltipTemplate` as an addon sees it, through `inherits=` and `CreateFrame`.
#[cfg(test)]
mod tooltip_template_tests;

#[cfg(test)]
mod escape_tests;

#[cfg(test)]
mod macro_tests;

#[cfg(test)]
mod keybindings_tests;

#[cfg(test)]
mod mac_client_tests;

#[cfg(test)]
mod delete_item_tests;
#[cfg(test)]
mod instance_tests;

#[cfg(test)]
mod static_popup_tests;

#[cfg(test)]
mod calendar_characterization_tests;
#[cfg(test)]
mod inspect_characterization_tests;
#[cfg(test)]
mod npc_characterization_tests;
#[cfg(test)]
mod social_characterization_tests;
#[cfg(test)]
mod summon_tests;
#[cfg(test)]
pub(crate) mod test_live;

#[cfg(test)]
mod death_tests;

#[cfg(test)]
mod duel_tests;

#[cfg(test)]
mod tracking_tests;

#[cfg(test)]
mod enchant_confirm_tests;

#[cfg(test)]
mod friends_tests;

#[cfg(test)]
mod follow_characterization_tests;
#[cfg(test)]
mod guild_characterization_tests;
/// The four guild windows, over a Lua stand-in for the guild engine API.
#[cfg(test)]
mod guild_tests;
#[cfg(test)]
mod lfg_characterization_tests;
#[cfg(test)]
mod player_characterization_tests;
#[cfg(test)]
mod session_characterization_tests;
#[cfg(test)]
mod unit_characterization_tests;
#[cfg(test)]
mod vehicle_characterization_tests;

/// The GM help window and its ticket toast, over a pushed `GMTicketCategory.dbc` catalog.
#[cfg(test)]
mod help_frame_tests;

/// The guild-charter registrar and petition sheet, over a Lua stand-in for the charter API.
#[cfg(test)]
mod petition_tests;

/// The social window's fourth tab: the raid pane and its grid, over a pushed raid roster.
#[cfg(test)]
mod raid_tests;

#[cfg(test)]
mod quest_share_tests;

#[cfg(test)]
mod quest_tests;

#[cfg(test)]
mod quest_timer_tests;

#[cfg(test)]
mod pvp_ui_tests;

/// The battle map: the stock `Blizzard_BattlefieldMinimap` addon, demand-loaded as SHIFT-M does.
#[cfg(test)]
mod battlefield_minimap_tests;

#[cfg(test)]
mod tutorial_tests;

#[cfg(test)]
mod durability_tests;
// `pub(crate)` for `harness`, `push` and `row`, which `perf::hud`'s test uses.
#[cfg(test)]
pub(crate) mod world_state_tests;

#[cfg(test)]
mod screenshot_tests;

#[cfg(test)]
mod questlog_tests;

#[cfg(test)]
mod character_tests;

#[cfg(test)]
mod skills_frame_tests;

#[cfg(test)]
mod reputation_frame_tests;

#[cfg(test)]
mod pet_paperdoll_tests;

#[cfg(test)]
mod possess_bar_tests;

#[cfg(test)]
mod inspect_tests;

#[cfg(test)]
mod dressup_tests;

#[cfg(test)]
mod minimap_tests;

#[cfg(test)]
mod spellbook_tests;

#[cfg(test)]
mod buff_tests;

#[cfg(test)]
mod target_aura_tests;

#[cfg(test)]
mod achievement_open_cost;
#[cfg(test)]
mod achievement_ui_tests;
#[cfg(test)]
mod alert_frame_tests;
#[cfg(test)]
mod auction_ui_tests;
#[cfg(test)]
mod aura_verb_tests;
#[cfg(test)]
mod bag_ui_tests;
#[cfg(test)]
mod bank_ui_tests;
#[cfg(test)]
mod calendar_ui_tests;
#[cfg(test)]
mod character_sheet_tests;
#[cfg(test)]
mod glyph_ui_tests;
#[cfg(test)]
mod gossip_ui_tests;
#[cfg(test)]
mod guild_bank_ui_tests;
#[cfg(test)]
mod lfd_ui_tests;
#[cfg(test)]
mod loot_ui_tests;
#[cfg(test)]
mod mail_frame_tests;
#[cfg(test)]
mod paperdoll_stats_tests;
#[cfg(test)]
mod socket_ui_tests;
#[cfg(test)]
mod talent_ui_tests;
#[cfg(test)]
mod tradeskill_ui_tests;

#[cfg(test)]
mod quest_ui_tests;
#[cfg(test)]
mod watch_frame_tests;

#[cfg(test)]
mod zone_text_tests;

#[cfg(test)]
mod errors_tests;

#[cfg(test)]
mod shipped_xml_tests;

#[cfg(test)]
mod stock_options_tests;

#[cfg(test)]
mod video_panel_tests;

#[cfg(test)]
mod bottom_hud_tests;

#[cfg(test)]
mod bagnon_render_tests;

/// A hunter's Quiver addon publishes its global functions, end to end.
#[cfg(test)]
mod quiver_tests;

/// Teardown at the character screen and a genuine second load at the next login.
#[cfg(test)]
mod world_entry_tests;

/// The guild tabard designer: the stock `TabardFrame.xml` off the chain.
/// The stock world map: its POI pool, unit blips, player arrow and full-screen quads.
#[cfg(test)]
mod world_map_tests;

#[cfg(test)]
mod seam_scale_tests {
    use super::seam_scale;

    #[test]
    fn seam_scale_is_the_768_root() {
        // Identity at the design height, proportional elsewhere.
        assert_eq!(seam_scale(768.0), 1.0);
        assert_eq!(seam_scale(1536.0), 2.0);
        // A degenerate (pre-winit) window is identity, never a division blow-up.
        assert_eq!(seam_scale(0.0), 1.0);
    }
}

#[cfg(test)]
mod pointer_arbiter_tests {
    use super::*;

    /// A world to run the arbiter in: its inputs and its two outputs, nothing else.
    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<PlayerUiHover>()
            .init_resource::<crate::vplates::PlateHover>()
            .init_resource::<PointerOverUi>()
            .init_resource::<PointerOverUiPanel>()
            .add_systems(Update, arbitrate_pointer_over_ui);
        app
    }

    #[test]
    fn a_hovered_plate_is_ui_but_not_chrome() {
        let mut app = app();
        let plate = app.world_mut().spawn_empty().id();
        app.world_mut().resource_mut::<PlayerUiHover>().0 = Some(7);
        app.world_mut()
            .resource_mut::<crate::vplates::PlateHover>()
            .0 = Some(plate);
        app.update();
        assert!(
            app.world().resource::<PointerOverUi>().0,
            "the plate takes the pointer"
        );
        assert!(
            !app.world().resource::<PointerOverUiPanel>().0,
            "…and the WHEEL looks straight through it"
        );
    }

    /// The camera reads the raw flag (the reference's mouse dispatch gives a mouse-down to exactly
    /// one frame, the plate); the wheel reads chrome, walking past a frame that only takes the
    /// mouse.
    #[test]
    fn the_camera_yields_to_a_plate_and_the_wheel_does_not() {
        let mut app = app();
        let plate = app.world_mut().spawn_empty().id();
        app.world_mut().resource_mut::<PlayerUiHover>().0 = Some(7);
        app.world_mut()
            .resource_mut::<crate::vplates::PlateHover>()
            .0 = Some(plate);
        app.update();
        // `latch_world_mouse` reads this one: the press is not the world's, so no look starts.
        assert!(
            app.world().resource::<PointerOverUi>().0,
            "the camera must yield the press to the plate"
        );
        // …and `bindings`' wheel branch reads this one.
        assert!(
            !app.world().resource::<PointerOverUiPanel>().0,
            "the wheel must still reach the world over a plate"
        );
    }

    #[test]
    fn a_hovered_panel_is_both() {
        let mut app = app();
        app.world_mut().resource_mut::<PlayerUiHover>().0 = Some(7);
        app.update();
        assert!(app.world().resource::<PointerOverUi>().0);
        assert!(app.world().resource::<PointerOverUiPanel>().0);
    }

    #[test]
    fn no_hover_is_neither() {
        let mut app = app();
        app.update();
        assert!(!app.world().resource::<PointerOverUi>().0);
        assert!(!app.world().resource::<PointerOverUiPanel>().0);
    }
}
