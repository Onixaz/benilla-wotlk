//! The UI session's lifecycle, all edges and nothing per-frame: `Startup` installs a boot VM
//! (strings and emote tokens), or the stock glue screens' VM; world entry
//! builds a fresh VM and loads the in-game UI and every addon onto it; leaving the world runs the
//! reference's shutdown tail and installs the glue-side VM again; `ReloadUI()` is the two edges
//! back to back without leaving the world.

use bevy::prelude::*;

use benilla_assets::LockRecover;
use benilla_ui::script::UiScript;

use super::manifest::silenced_ui_load;
use super::{PlayerUiHover, UiClock, UiKeyboardCapture};
use crate::ui_host::script::addons;

pub(crate) fn setup_script(world: &mut World) {
    let screen = boot_screen(world);
    install_glue_side_vm(world, screen);
}

/// The startup screen (`0x404234`): `"movie"` while the `movie` CVar is 1, which this clears, else
/// `"login"`. Deviation: an unattended run boots to `"login"` and leaves the CVar alone, since a
/// probe's fresh config would otherwise sit through the intro before its login.
fn boot_screen(world: &mut World) -> super::glue::GlueScreen {
    if crate::run_mode::unattended() {
        return super::glue::GlueScreen::Login;
    }
    let Some(mut cvars) = world.get_resource_mut::<crate::host::cvars::Cvars>() else {
        return super::glue::GlueScreen::Login;
    };
    if cvars.get("movie") != Some("1") {
        return super::glue::GlueScreen::Login;
    }
    cvars.set("movie", "0");
    super::glue::GlueScreen::Movie
}

/// Install the VM the world holds outside the world: the stock glue screens', put up on `screen`,
/// else a boot VM.
///
/// The IO thread's roster policy follows the VM that is up: the screen asks for its roster only
/// when the stock glue VM was built and its character select screen loaded, so a run whose stock VM failed to build (logged as an error
/// by [`new_vm`]) falls back to the park's own enumeration instead of waiting on a screen that
/// never asks.
fn install_glue_side_vm(world: &mut World, screen: super::glue::GlueScreen) {
    let stock_up = install_glue_vm(world, screen);
    if !stock_up {
        error!("ui_script: the stock glue VM did not come up with its character select screen; the roster is fetched at the park");
    }
    if let Some(policy) = world.get_resource::<benilla_session::net::RosterPolicy>() {
        policy
            .0
            .store(stock_up, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Build and install a boot VM, the one the world holds outside an in-game UI session: the
/// strings the feeds resolve lines from and the emote tokens `/`-commands are built from
/// (`windows::chat::commands`), no frames and no font objects. Installed at `Startup` and at every
/// [`resume_glue`], unless the stock glue screens stand there instead ([`install_glue_vm`]).
pub(crate) fn install_boot_vm(world: &mut World) {
    if let Some(script) = strings_vm(world) {
        world.insert_non_send_resource(script);
    }
}

/// A boot VM's contents on a VM of their own: `GlobalStrings.lua` and the emote tokens, for a
/// reader that needs them where the world holds the glue VM. `None` (the world's VM removed) when
/// the VM cannot start.
pub(crate) fn strings_vm(world: &mut World) -> Option<UiScript> {
    let script = new_vm(world, UiScript::new)?;
    load_global_strings(world, &script);
    load_emote_tokens(world, &script);
    Some(script)
}

/// Build the glue VM, load the stock GlueXML onto it, install it and put `screen` up: the glue
/// builder then `SET_GLUE_SCREEN`. It holds what the glue state holds and nothing of the boot VM's:
/// no `GlobalStrings.lua`, no emote tokens.
fn install_glue_vm(world: &mut World, screen: super::glue::GlueScreen) -> bool {
    relocate_loose_blizzard_interface();
    let Some(mut script) = new_vm(world, UiScript::new_glue) else {
        return false;
    };
    script.set_glue_file_reader(Box::new(super::reference_ui::read));
    seat_raster_seam_for_load(world, &mut script);
    // The CVar table before the files load: the options panels read their CVars in `OnLoad`.
    crate::host::cvars::seed_vm(world, &script);
    // `GetSavedAccountName` (`0x4dd5d0`) reads the live CVar, which the remember-account
    // checkbox's `OnLoad` asks for while the files load.
    if let Some(saved) = world
        .get_resource::<crate::host::cvars::Cvars>()
        .and_then(|cvars| {
            cvars
                .get(crate::glue::login::CVAR_ACCOUNT_NAME)
                .map(str::to_string)
        })
    {
        script.set_glue_saved_account(&saved);
    }
    let start = std::time::Instant::now();
    let failures = super::live::lend_world(world, &mut script, super::glue::load_glue);
    super::glue::finish_glue_load_log(&mut script);
    start_server_alert(world, &script);
    super::glue_mgr::seat_glue_vm(world, &mut script);
    super::live::lend_world(world, &mut script, |script| {
        super::glue::set_glue_screen(script, screen);
    });
    info!(
        "ui_script: stock glue up in {:.0} ms on \"{}\" ({} load failure(s))",
        start.elapsed().as_secs_f32() * 1000.0,
        screen.key(),
        failures.len()
    );
    // Up means the screen that asks for the roster exists: the stock files loaded far enough to
    // define the character select frame and its `OnShow`, not merely that a VM started.
    let charselect = script
        .eval::<bool>(
            "return type(CharacterSelect) == 'table' and type(CharacterSelect_OnShow) == 'function'",
        )
        .unwrap_or(false);
    world.insert_non_send_resource(script);
    charselect
}

/// At every glue resume (`0x4da5f0` -> `0x5f4d90`, `0x5f4d00`), move any loose
/// `Interface\GlueXML`, `Interface\FrameXML`, and `Interface\AddOns\Blizzard*` (with a matching
/// `<name>.toc`) folders to `<path>.old`, replacing any existing `.old` folder
/// ([`crate::host::loose_files::blizzard_interface_folders`]). Only a drop-in does this, in the
/// install 12340 owns; a dev or player build leaves its `benilla-config/` alone, and its loose-file
/// index leaves those folders out instead.
fn relocate_loose_blizzard_interface() {
    let Some(install) = crate::host::local_state::drop_in_install() else {
        return;
    };
    relocate_loose_blizzard_interface_under(&install.join("Interface"));
}

fn relocate_loose_blizzard_interface_under(interface: &std::path::Path) {
    let folders = crate::host::loose_files::blizzard_interface_folders(interface);
    for dir in &folders {
        move_dir_to_old(dir);
    }
    // The loose-file index is dropped after a move that found a folder to move (`0x5f4e1f`,
    // `0x5f4e27`).
    if !folders.is_empty() {
        crate::host::loose_files::drop_index();
    }
}

/// Move `dir` to `<dir>.old`. The folder is first renamed aside, so a rename that fails (a file
/// held open) leaves the earlier `.old` in place rather than deleting it for nothing.
fn move_dir_to_old(dir: &std::path::Path) {
    let with_suffix = |suffix: &str| {
        let mut path = dir.as_os_str().to_owned();
        path.push(suffix);
        std::path::PathBuf::from(path)
    };
    let old = with_suffix(".old");
    let aside = with_suffix(".old-new");
    if aside.exists() {
        let _ = std::fs::remove_dir_all(&aside);
    }
    if let Err(e) = std::fs::rename(dir, &aside) {
        warn!("ui_script: moving {} aside: {e}", dir.display());
        return;
    }
    if old.exists() {
        if let Err(e) = std::fs::remove_dir_all(&old) {
            warn!("ui_script: removing {}: {e}", old.display());
        }
    }
    if let Err(e) = std::fs::rename(&aside, &old) {
        warn!(
            "ui_script: moving {} to {}: {e}",
            aside.display(),
            old.display()
        );
    }
}

/// Start the server alert's fetch, as the glue manager's init does after the GlueXML load and
/// before the first screen: the global `SERVER_ALERT_URL` as the glue files left it, so
/// `GlueLocalization` wins over `GlueStrings`, fetched once per process
/// ([`super::server_alert::begin_once`]).
fn start_server_alert(world: &mut World, script: &UiScript) {
    let url = script.global_text("SERVER_ALERT_URL");
    if let Some(fetch) = super::server_alert::begin_once(&url) {
        if let Some(mut mgr) = world.get_resource_mut::<super::glue_mgr::GlueMgr>() {
            mgr.set_alert_fetch(fetch);
        }
    }
}

/// A fresh VM from `make` on the process clock with the addon asset probes wired, or `None` (the
/// world's VM removed) when the VM cannot start.
fn new_vm<E: std::fmt::Display>(
    world: &mut World,
    make: fn() -> Result<UiScript, E>,
) -> Option<UiScript> {
    let mut script = match make() {
        Ok(s) => s,
        Err(e) => {
            error!("ui_script: VM init failed: {e}");
            world.remove_non_send_resource::<UiScript>();
            return None;
        }
    };
    seed_vm_clock(world, &mut script);
    seed_zone_texts(world, &mut script);
    script.set_live_clock(true);
    // Every call into this VM, 12340's one Lua state (`0x81acc9`), lends the `World`: a verb run with nothing lent is lost.
    script.report_lost_verbs(crate::ui_host::script_calls::lost_verb);
    seed_class_names(world, &mut script);
    seed_paperdoll_item_frame(world, &mut script);
    // The process's static tables: the rest states and the icon choosers' lists.
    crate::windows::unit::seed_exhaustion_for_vm(world, &mut script);
    crate::windows::macros::seat_icon_sources(world, &mut script);
    // The holiday and map tables the calendar reads, and the client's region.
    if let Some(catalog) = world.get_resource::<crate::windows::calendar::CalendarCatalog>() {
        script.set_calendar_catalog((*catalog.view).clone());
        script.set_calendar_region(catalog.region);
    }
    // The dungeon tables the instance, calendar and tooltip verbs read.
    if let Some(engine) = world.get_resource::<crate::windows::lfg::LfgEngine>() {
        script.seed_lfg_catalog(engine.0.catalog.clone());
    }
    install_addon_asset_resolvers(world, &mut script);
    crate::windows::movie::player::seat_movie_host(world, &mut script);
    info!("ui_script: new VM, session {}", script.session());
    Some(script)
}

/// Hand the new VM `PaperDollItemFrame.dbc`'s rows, which the inventory verbs resolve a slot name
/// through; without them `GetInventorySlotInfo` raises on every name.
fn seed_paperdoll_item_frame(world: &mut World, script: &mut UiScript) {
    let Some(assets) = world.get_resource::<benilla_assets::WorldAssets>() else {
        return;
    };
    let Some(rows) = super::reference_ui::paperdoll_rows(&assets.chain.lock_recover()) else {
        return;
    };
    script.set_paperdoll_item_frame(rows);
}

/// Hand the new VM `ChrClasses.dbc`'s names before its first file: `Constants.lua:87` calls
/// `FillLocalizedClassList` at load. Without the table the call fills nothing, as the reference's
/// walk over zero rows would.
fn seed_class_names(world: &World, script: &mut UiScript) {
    let Some(table) = world.get_resource::<crate::host::chr_classes::ChrClassTable>() else {
        return;
    };
    script.set_class_names(crate::host::chr_classes::ui_class_names(&table.0));
}

/// Hand the new VM the zone texts the client keeps across a UI rebuild: the getters read the
/// client's zone caches (`0x515570` reads `[0xbd0788]`, `0x5155a0` reads `[0xbd0780]`), which only
/// the zone feedback writes (`0x520552`, `0x520634`) and the game shutdown clears (`0x5292b6`,
/// `0x5292f6` in `0x529160`).
fn seed_zone_texts(world: &World, script: &mut UiScript) {
    if let Some(state) = world.get_resource::<crate::game_world::area::ZoneTextState>() {
        script.set_zone_texts(state.0.clone());
    }
}

/// Start the new VM's `GetTime()` where the process already is and re-anchor [`UiClock`] to it,
/// both off the `Time<Real>` it anchors on. The reference's `GetTime` is `GetTickCount` × 0.001, an
/// OS clock that never restarts; ours lives in the VM, rebuilt at every login and `ReloadUI`, and a
/// clock back at zero puts every converted cooldown start in the past, which stock
/// `CooldownFrame_SetTimer` hides (`Cooldown.lua:3`).
fn seed_vm_clock(world: &mut World, script: &mut UiScript) {
    let elapsed = world
        .get_resource::<Time<bevy::time::Real>>()
        .map_or(0.0, |t| t.elapsed_secs_f64());
    script.set_now(elapsed);
    if let Some(mut clock) = world.get_resource_mut::<UiClock>() {
        *clock = UiClock { ui_now: elapsed };
    }
}

/// Wire `Interface\AddOns\` art and fonts: the decoder's loose-file root and the VM's texture,
/// size and font probes, so the path forms of `SetTexture` and `SetFont` answer the reference's
/// 1|nil load verdict, and a region with no authored size on an axis takes it from its art as the
/// client's virtual size getters do. Each probe resolves [`addons::root`] through the store its
/// renderer reads, so the answer is what draws; they test existence, not decode.
fn install_addon_asset_resolvers(world: &mut World, script: &mut UiScript) {
    let root = addons::root();
    let Some(mut assets) = world.get_resource_mut::<benilla_assets::WorldAssets>() else {
        return;
    };
    assets.set_loose_addon_root(root.clone());
    let chain = assets.chain.clone();
    let size_chain = chain.clone();
    let size_root = root.clone();
    let font_chain = chain.clone();
    let font_root = root.clone();
    // Memoised for the VM, as the size and font probes are, since the walk stats the loose-file
    // root. Deviates: 12340 creates the texture by name (`0x4b9760`) on each new path, so a loose
    // file added or removed mid-session counts there and here only from the next UI load.
    let found: std::cell::RefCell<std::collections::HashMap<String, bool>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    script.set_texture_probe(Box::new(move |path| {
        if let Some(&cached) = found.borrow().get(path) {
            return cached;
        }
        let exists = benilla_assets::sprite_candidates(path).iter().any(|c| {
            chain.lock_recover().contains(c)
                || root
                    .as_deref()
                    .is_some_and(|r| benilla_assets::loose_addon_file(r, c).is_some())
        });
        found.borrow_mut().insert(path.to_string(), exists);
        exists
    }));
    // Keyed by the path exactly as the region carries it, so a hit allocates nothing (this is
    // asked per zero-size textured region per layout pass); misses are cached too.
    let sizes: std::cell::RefCell<std::collections::HashMap<String, Option<(u32, u32)>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    script.set_texture_size_probe(Box::new(move |path| {
        if let Some(cached) = sizes.borrow().get(path) {
            return *cached;
        }
        let measured = benilla_assets::sprite_dimensions(&size_chain, size_root.as_deref(), path);
        sizes.borrow_mut().insert(path.to_string(), measured);
        measured
    }));
    // Existence over the same two stores, in the same order, as `ui_host::text::engine`'s face
    // loader, memoised because a path's answer cannot change and an addon may call `SetFont` every
    // frame.
    let seen: std::cell::RefCell<std::collections::HashMap<String, bool>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    script.set_font_probe(Box::new(move |path| {
        if let Some(&cached) = seen.borrow().get(path) {
            return cached;
        }
        let found = font_chain.lock_recover().contains(path)
            || font_root.as_deref().is_some_and(|r| {
                benilla_assets::loose_addon_file(r, &benilla_assets::normalize_path(path)).is_some()
            });
        seen.borrow_mut().insert(path.to_string(), found);
        found
    }));
}

/// Whether this run wants the player UI: always outside a capture, never in one, whose shots are
/// the world render.
fn ui_wanted(world: &World) -> bool {
    !world.contains_resource::<crate::run_mode::CaptureMode>()
}

/// The world-entry UI load still owed: armed at `OnEnter(InWorld)`, run by
/// [`run_pending_entry_load`] once the loading cover is on screen. `OnEnter(InWorld)` runs on the
/// frame that first presents the cover, so a load there would freeze the character screen for its
/// whole duration. The wait is [`crate::glue::loading_screen::EntryCover`]'s, and the loading
/// screen does not clear while this exists, so the reveal never precedes the UI.
#[derive(Resource, Default)]
pub(crate) struct PendingEntryUiLoad;

/// The login the entry load owes: `CMSG_PLAYER_LOGIN` for this guid on the poll's next pass
/// (`0x4db95a`), a frame after the UI init (`0x4db8f5` -> `0x405540`).
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LoginOwed(pub(crate) u64);

/// The boot VM, parked between the world-entry edge and the deferred load, out of every feed's
/// reach: each feed takes the VM as an `Option` and returns on `None`.
pub(crate) struct ParkedBootVm(UiScript);

/// `OnEnter(InWorld)`: arm the deferred entry load and park the boot VM.
pub(crate) fn arm_entry_ui_load(world: &mut World) {
    world.insert_resource(PendingEntryUiLoad);
    if let Some(vm) = world.remove_non_send_resource::<UiScript>() {
        world.insert_non_send_resource(ParkedBootVm(vm));
    }
}

/// Retire the glue VM and build the one the entry load runs on: the reference re-makes its Lua
/// state inside the UI init, so no login shares a session id (and so a [`super::VmMemo`]) with the
/// character screen before it. The glue VM's CVars fold first, since the character screen can write
/// one (the AddOns panel's out-of-date toggle) and this is the last moment its table exists.
/// Everything else is re-seeded onto the new VM or is a [`super::VmMemo`], which is meant to reset
/// here. It starts bare: `FrameXML.toc` runs `GlobalStrings.lua` and `Fonts.xml` as its first rows,
/// and `ChatFrame.lua` the emote tokens.
fn mint_entry_vm(world: &mut World) {
    crate::host::cvars::fold_dying_vm_cvars(world);
    if let Some(mut script) = new_vm(world, UiScript::new) {
        crate::windows::spell_info::seed_spell_info_for_vm(world, &mut script);
        crate::windows::auction::seed_auction_categories_for_vm(world, &mut script);
        world.insert_non_send_resource(script);
    }
}

/// Put the parked boot VM back into the world, if one is parked.
fn unpark_boot_vm(world: &mut World) {
    if let Some(ParkedBootVm(vm)) = world.remove_non_send_resource::<ParkedBootVm>() {
        world.insert_non_send_resource(vm);
    }
}

/// Run condition for every in-world feed: the in-game UI is up on the VM in the world, since a feed
/// that fires or drains into a VM with no frames loses what it sends. The reference likewise
/// processes no world state before its UI is up: the login request waits for the UI
/// ([`LoginOwed`]), so every packet of the session lands in it.
///
/// A `/reload`'s load in flight ([`crate::game_loop::UiInitInFlight`]) holds them too: its VM
/// is out of the world until the load ends.
///
/// The entry load is armed at `OnEnter(InWorld)`, so the frame before that transition
/// (the character screen's) has neither the latch nor the state.
pub(crate) fn ingame_ui_up(
    pending: Option<Res<PendingEntryUiLoad>>,
    in_flight: Option<Res<crate::game_loop::UiInitInFlight>>,
    state: Option<Res<State<benilla_session::char_select::ClientState>>>,
) -> bool {
    pending.is_none()
        && in_flight.is_none()
        && state.is_some_and(|s| *s.get() == benilla_session::char_select::ClientState::InWorld)
}

/// [`ingame_ui_up`] read off the `World`, for a handler's step.
pub(crate) fn ingame_ui_up_in(world: &World) -> bool {
    world.get_resource::<PendingEntryUiLoad>().is_none()
        && world
            .get_resource::<crate::game_loop::UiInitInFlight>()
            .is_none()
        && world
            .get_resource::<State<benilla_session::char_select::ClientState>>()
            .is_some_and(|s| *s.get() == benilla_session::char_select::ClientState::InWorld)
}

/// In the glue idle (`0x4dab40`, its init call `0x4db8f5`), which IDLE (`0x47f15b`) walks after the
/// poll and behind the UI idle, so a pending reload ran earlier in the same walk: run the armed
/// entry load once the cover has presented (`0x4db864`), at once when there is no cover (a capture
/// booting straight `InWorld`), then owe the login to the next pass. It waits for
/// no server: the character's account-data slots load when their times arrive, after the login
/// (`0x6b9050`). Leaving the world first drops the latch unrun, and
/// [`end_ui_session`] then skips the shutdown writes, so a UI-less VM never overwrites the saved
/// files.
pub(crate) fn run_pending_entry_load(world: &mut World) {
    if let Some(load) = world.remove_non_send_resource::<EntryUiLoad>() {
        continue_entry_load(world, load);
        return;
    }
    if world.get_resource::<PendingEntryUiLoad>().is_none() {
        return;
    }
    let in_world = *world
        .resource::<State<benilla_session::char_select::ClientState>>()
        .get()
        == benilla_session::char_select::ClientState::InWorld;
    if !in_world {
        // Left the world before the load ran: nothing to build a UI for.
        world.remove_resource::<PendingEntryUiLoad>();
        unpark_boot_vm(world);
        return;
    }
    let covering = world
        .get_resource::<crate::glue::loading_screen::LoadingScreen>()
        .is_some_and(|s| s.covering());
    // `presented()` is also true with no cover up: nothing to protect, so load now.
    if !world
        .get_resource::<crate::glue::loading_screen::EntryCover>()
        .is_none_or(|c| c.presented())
    {
        return;
    }
    world.remove_resource::<PendingEntryUiLoad>();
    // The game init with the char-enum record (`0x4db8f5` -> `0x405540`): the character's
    // account-data scope opens (`0x4055cf`), then the UI init loads the addons onto it. Its slots
    // wait for the character's times, which only the login brings: their loads run then.
    let pick = world
        .get_resource::<benilla_session::char_select::Roster>()
        .and_then(|r| r.pending_row().map(|row| (row.guid, row.name.clone())));
    if let Some((guid, name)) = &pick {
        crate::host::account_data::open_character_scope(world, *guid, name);
    }
    // The game init registers the zone sounds' idle then the water sounds' at 0.0 (`0x4055e7` ->
    // `0x4c9bd7`, `0x4c9bdf` -> `0x4d2747`), before the UI init's UI idle; equal priorities run
    // last-registered first (`0x4804f0`), so the water sounds run ahead of the zone sounds.
    crate::game_loop::register_idle(world, crate::game_loop::IdleHandler::ZoneSounds);
    crate::game_loop::register_idle(world, crate::game_loop::IdleHandler::WaterSounds);
    initialize_game(world);
    let login = pick.map(|(guid, _)| guid);
    let started = std::time::Instant::now();
    match begin_ingame_ui_load(world) {
        Some(mut load) => {
            load.login = login;
            load.covering = covering;
            load.started = started;
            // Its slices run under the latch, as the wait before them did.
            world.insert_resource(PendingEntryUiLoad);
            continue_entry_load(world, load);
        }
        None => entry_load_done(world, login, covering, started, 0),
    }
}

/// The world-entry UI load in flight between frames: the VM out of every feed's reach, as
/// [`ParkedBootVm`] is, and how far the load has got. The latch ([`PendingEntryUiLoad`]) stands
/// between its slices, so the feeds wait and the loading screen holds.
pub(crate) struct EntryUiLoad {
    script: UiScript,
    load: super::manifest::UiLoad,
    identity: Option<(String, String)>,
    /// The login the load owes once it is done.
    login: Option<u64>,
    covering: bool,
    started: std::time::Instant,
    slices: u32,
}

/// How long one frame's slice of an in-game UI load (a world entry's or a `/reload`'s) runs before
/// the frame ends and the loading screen repaints. The reference repaints the screen from inside
/// its load, at most every 250 ms unless the bar has filled (`0x40a947`, `0xfa` against the last
/// paint's time), and runs nothing else meanwhile. Here the frame ends instead, since a paint needs
/// the frame's render: the paint runs between slices, with the VM out of the world, every feed
/// held and the timers and the poll standing ([`crate::game_loop::UiInitInFlight`]), so nothing
/// reaches the half-built UI and every packet meanwhile reaches the built one. A slice ends after
/// a file, never inside one. With none in the world the load runs whole in one call.
#[derive(Resource, Clone, Copy)]
pub(crate) struct EntryLoadSlice(pub(crate) std::time::Duration);

impl Default for EntryLoadSlice {
    fn default() -> Self {
        Self(std::time::Duration::from_millis(250))
    }
}

/// The share of the in-game UI load's files run, 0 to 1, for the loading screen's bar: the
/// reference's TOC loader reports each file (`0x814340` -> `0x40af90`). In the world only between
/// the load's slices, a world entry's or a `/reload`'s.
#[derive(Resource, Clone, Copy, Debug, PartialEq)]
pub(crate) struct UiLoadProgress(pub(crate) f32);

/// Between two slices of a UI load: its progress for the bar, and the loop held
/// ([`crate::game_loop::UiInitInFlight`]).
fn hold_ui_init(world: &mut World, load: &EntryUiLoad, reload: bool) {
    world.insert_resource(UiLoadProgress(load.load.progress()));
    world.insert_resource(crate::game_loop::UiInitInFlight { reload });
}

/// A UI load ended, finished or dropped: the loop runs again.
fn release_ui_init(world: &mut World) {
    world.remove_resource::<UiLoadProgress>();
    world.remove_resource::<crate::game_loop::UiInitInFlight>();
}

/// One frame's slice of the world-entry UI load, then the next frame's turn, or its end.
fn continue_entry_load(world: &mut World, mut load: EntryUiLoad) {
    // The session closed under the load (its close drops the latch) or the world was left: the
    // half-built UI is dropped, and the close already skipped the shutdown writes.
    let in_world = world
        .get_resource::<State<benilla_session::char_select::ClientState>>()
        .is_some_and(|s| *s.get() == benilla_session::char_select::ClientState::InWorld);
    if world.remove_resource::<PendingEntryUiLoad>().is_none() || !in_world {
        world.remove_resource::<PendingEntryUiLoad>();
        release_ui_init(world);
        info!("ui_script: the world was left during the in-game UI load — dropped");
        return;
    }
    let budget = world.get_resource::<EntryLoadSlice>().map(|s| s.0);
    if !advance_ingame_ui_load(world, &mut load, budget) {
        hold_ui_init(world, &load, false);
        world.insert_resource(PendingEntryUiLoad);
        world.insert_non_send_resource(load);
        return;
    }
    release_ui_init(world);
    let (login, covering, started, slices) = (load.login, load.covering, load.started, load.slices);
    finish_ingame_ui_load(world, load);
    entry_load_done(world, login, covering, started, slices);
}

/// The world-entry load's end: the idles it registers, then the login owed to the next pass.
fn entry_load_done(
    world: &mut World,
    login: Option<u64>,
    covering: bool,
    started: std::time::Instant,
    slices: u32,
) {
    // The movement init registers the movement idle at 2.0 (`0x405662` -> `0x4015d3`), then the
    // world entry the client idle after the UI init (`0x4055f6`, then `0x40566e`), so after a fresh
    // login the client idle runs ahead of the UI idle.
    crate::game_loop::register_idle(world, crate::game_loop::IdleHandler::Movement);
    crate::game_loop::register_idle(world, crate::game_loop::IdleHandler::Client);
    // The login on the next pass (`0x4db95a`): every packet of the session then lands in this UI.
    if let Some(guid) = login {
        world.insert_resource(LoginOwed(guid));
    }
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line("ui", "in-game UI up");
    }
    // Every entry logs the load's cost, whether the cover hid it, the frames it spread over, and
    // the session every `VmMemo` keys on.
    info!(
        "ui_script: in-game UI up in {:.0} ms over {slices} frame(s) (behind the cover: {}, vm session: {})",
        started.elapsed().as_secs_f32() * 1000.0,
        covering,
        world
            .get_non_send_resource::<UiScript>()
            .map_or(0, UiScript::session),
    );
}

/// The game init's UI half ahead of the UI init (`0x4055f6` -> `0x52b550`), at each world entry
/// and never on a `/reload`: the party's (`0x52b7d8`), the battlefield's (`0x54e720`) and the
/// dungeon finder's (`0x52b85a`) inits,
/// and the UI's control given back (`0x52b8a0`), so a session that ended without it carries no
/// loss into the next.
pub(crate) fn initialize_game(world: &mut World) {
    crate::windows::party::net::initialize_game(world);
    crate::windows::lfg::initialize_game(world);
    crate::windows::battlefield_score::initialize_game(world);
    if let Some(mut control) = world.get_resource_mut::<benilla_session::net::ControlFlag>() {
        control.0 = true;
    }
}

/// In the glue idle (`0x4dab40`), ahead of the entry load: send the login the last frame's load
/// owes (`0x4db909`-`0x4db95a`), still in the world it was loaded for; leaving the world drops it.
pub(crate) fn send_owed_login(world: &mut World) {
    let Some(LoginOwed(guid)) = world.remove_resource::<LoginOwed>() else {
        return;
    };
    let in_world = world
        .get_resource::<State<benilla_session::char_select::ClientState>>()
        .is_some_and(|s| *s.get() == benilla_session::char_select::ClientState::InWorld);
    if !in_world {
        return;
    }
    info!("ui_script: the in-game UI is up — logging in");
    if benilla_assets::trace::enabled() {
        benilla_assets::trace::line("ui", "login owed by the UI load");
    }
    if let Some(pick) = world.get_resource::<benilla_session::net::CharPick>() {
        let _ = pick.0.send(benilla_session::net::CharRequest::Enter(guid));
    }
}

/// Seat the VM's screen size, display modes and text measurer for the load, under the current
/// window: the load-edge half of [`super::extract::tick_script`]'s per-frame pair. A fresh VM
/// answers 1024×768 until then, and a value computed once at load keeps it: stock
/// `WorldMapFrame_OnLoad` sizes the full-screen `BlackoutWorld` from `GetScreenWidth()` and
/// `GetScreenHeight()` and never again (`WorldMapFrame.lua:19-28`). The font engine is built here
/// when the glue VM loads at `Startup`, before the first `Update` would build it: the stock
/// size-to-text `OnLoad`s read `GetTextWidth` (`CharacterCreate.xml:594`).
fn seat_raster_seam_for_load(world: &mut World, script: &mut UiScript) {
    crate::ui_host::text::ensure_atlas(world);
    let (w, h, physical) = {
        let mut q = world.query_filtered::<&Window, With<bevy::window::PrimaryWindow>>();
        q.single(world).map_or((0.0, 0.0, UVec2::ZERO), |win| {
            (win.width(), win.height(), win.physical_size())
        })
    };
    let s = super::seam_scale(h);
    if w > 0.0 && h > 0.0 {
        // The VM lives in 768-tall virtual space, so logical size over the seam scale is its
        // screen. No `UIParent_ManageFramePositions` here, unlike `tick_script`: nothing is laid
        // out yet.
        script.set_screen_size(w / s, h / s);
        let env = world
            .get_resource::<super::UiScaleSetting>()
            .and_then(|setting| setting.env);
        script.set_ui_scale_inputs(physical.x as f32, physical.y as f32, env);
    }
    crate::host::video::seed_display_modes_for_vm(world, script);
    let Some(atlas) = world.get_resource::<crate::ui_host::text::UiFontAtlas>() else {
        return;
    };
    super::extract::seat_text_measurer(script, atlas, s);
}

/// The in-game UI load whole, in one call, for tests: the game slices it
/// ([`run_pending_entry_load`], [`run_pending_reload`]).
#[cfg(test)]
pub(crate) fn load_ingame_ui_on_world_entry(world: &mut World) {
    if let Some(mut load) = begin_ingame_ui_load(world) {
        advance_ingame_ui_load(world, &mut load, None);
        finish_ingame_ui_load(world, load);
    }
}

/// Load the in-game UI for this session onto a VM built for it, at each world entry and
/// `/reload`, up to its first file: the VM minted and seeded, the load begun. `None` when no UI
/// loads. The reference builds the UI in the UI init (re-making the Lua state) and destroys it, so
/// every login runs every addon's file scope afresh. A capture booting straight into `InWorld`
/// still loads after [`benilla_assets::AssetSet::Open`], since the initial transition runs after
/// `PostStartup`.
fn begin_ingame_ui_load(world: &mut World) -> Option<EntryUiLoad> {
    // The parked VM goes back into the world, where the CVar fold reads it; a reload has none
    // parked and uses the live one.
    unpark_boot_vm(world);
    if !ui_wanted(world) {
        return None;
    }
    mint_entry_vm(world);
    // The game CVars' registration (`0x52ab2d` -> `0x51d9b0`), after the guild's game init: it runs
    // `guildShowOffline`'s callback with the CVar's value (`0x768038`, `0x768190` -> `0x512730`).
    crate::windows::guild::show_offline_from_cvar(world);
    // The minimap's game init tracks no town type (`0x583849`), ahead of the tracked-state load.
    crate::windows::quest::set_trivial_tracking(world, false);
    let Some(mut script) = world.remove_non_send_resource::<UiScript>() else {
        warn!("ui_script: entering the world with no VM — the in-game UI will not load");
        return None;
    };
    // The character whose AddOn enable state gates which addons run.
    let identity = world
        .get_resource::<benilla_session::char_select::Roster>()
        .and_then(crate::windows::macros::identity);
    // The realm's character list is the enable store's node set: the reference keeps one
    // `ADDONSTATELIST` node per character, and an addon this one never set resolves from the rest.
    let roster: Vec<String> = world
        .get_resource::<benilla_session::char_select::Roster>()
        .map(|r| r.chars.iter().map(|c| c.name.clone()).collect())
        .unwrap_or_default();
    // The addon array before any addon file runs: `SMSG_ADDON_INFO` lands during the handshake, so
    // the reference has it before the UI init's addon walk and `GetNumAddOns()` at file scope sees
    // it. A server that never answered leaves it empty for the session, as in the reference.
    let reply = world
        .get_resource::<benilla_session::net::AddonInfoReply>()
        .and_then(|r| r.0.clone());
    if let Some(reply) = &reply {
        script.note_addon_info_reply(&reply.hidden);
    }
    // The CVar table goes in before the UI loads: stock `UIOptionsFrame.xml`'s camera dropdowns
    // read `cameraSmoothStyle` and `cameraSmoothTrackingStyle` in their `OnLoad`, where a nil is a
    // concat error (`UIOptionsFrame.lua:379-384`, `:501-506`).
    crate::host::cvars::seed_vm(world, &script);
    // The realm before the load, since addons read `GetRealmName()` at file scope; the roster
    // carries the realm-list entry this session connected to.
    let realm = world
        .get_resource::<benilla_session::char_select::Roster>()
        .and_then(|r| r.realm.as_ref().map(|r| r.name.clone()))
        .unwrap_or_default();
    // Lent, as the `realmName` row's write reaches the engine table in the set (`0x7668c0`).
    super::live::lend_world(world, &mut script, |script| script.set_realm_name(&realm));
    // The expansion before the load too: `ReputationFrame_OnLoad` sets `MAX_PLAYER_LEVEL` from it.
    if let Some(expansion) = world.get_resource::<benilla_session::net::AccountExpansion>() {
        script.set_account_expansion(expansion.0);
    }
    // The game UI's init flags these read-only before the UI init loads anything, so an in-game
    // `SetCVar` of one raises, logout handlers included; the game shutdown clears them, and here
    // the flags die with this VM. The host's own realm writes are engine writes, which the flag
    // does not stop.
    for name in benilla_ui::script::IN_WORLD_READ_ONLY_CVARS {
        script.set_cvar_read_only(name, true);
    }
    // The player too, before the addon walk. The record first: the reference's
    // `UnitName`/`UnitRace`/`UnitClass`/`UnitClassBase`/`UnitSex`/`UnitFactionGroup` (`0x60d0a0`)
    // read only a copy of the char-enum row made at the Enter World commit and never cleared, and
    // each rebuilt VM is told once. The snapshot stands in for the descriptor until that streams in.
    let factions = world.get_resource::<crate::target::Factions>();
    if let Some(record) = world
        .get_resource::<benilla_session::char_select::Roster>()
        .and_then(|r| record_from_roster(r, factions))
    {
        script.set_player_record(record);
    }
    if let Some(seat) = world
        .get_resource::<benilla_session::char_select::Roster>()
        .and_then(seat_from_roster)
    {
        script.set_unit("player", Some(seat));
    }
    // The addon version gate, read from the persisted base the fold above just made current, so a
    // character-screen "Load out of date AddOns" click counts. A bare test world is check on.
    let version_check = world
        .get_resource::<crate::host::cvars::Cvars>()
        .is_none_or(crate::host::cvars::Cvars::addon_version_check);
    // Per-VM `Update` claims the load itself reads, seeded now: the binding table (stock
    // `ActionButton_OnLoad` paints the hotkeys) and the language table a
    // file-scope `SendChatMessage` names its tongue from.
    crate::host::bindings::seed_bindings_for_vm(world, &mut script);
    // The equipment manager's sets, which a reload keeps (`0x52b03e` shuts the UI down, not the game).
    crate::windows::action::equipment_sets::seed_equipment_sets_for_vm(world, &mut script);
    crate::windows::unit::seed_language_table(world, &mut script);
    // The world map's continent and zone lists: static DBC data in the reference, read at file
    // scope (Astrolabe builds its whole zone table from `GetMapContinents`/`GetMapZones` there).
    crate::windows::world_map::seed_world_map_catalog(world, &mut script);
    // Screen size and measurer before the first `<OnLoad>`: this VM is loaded before `tick_script`
    // seats either, and the load measures text (the stock tab template's `OnLoad` sizes from its
    // text width, `UIPanelTemplates.xml:370-373`), which answers 0 with no measurer.
    seat_raster_seam_for_load(world, &mut script);
    // `0x52a9e6`: arm the `PLAYER_LOGIN` one-shot before `FrameXML` and addons load, so
    // `IsLoggedIn()` (`0x60a450`) answers nil at file scope until world entry fires `PLAYER_LOGIN`.
    script.arm_player_login();
    let load = silenced_ui_load(&mut script, |script| {
        super::live::lend_world(world, script, |script| {
            super::manifest::UiLoad::begin(
                script,
                identity.as_ref(),
                &roster,
                version_check,
                reply.as_ref(),
                super::manifest::layer_enabled(),
            )
        })
    });
    Some(EntryUiLoad {
        script,
        load,
        identity,
        login: None,
        covering: false,
        started: std::time::Instant::now(),
        slices: 0,
    })
}

/// Run the load's files until it is done or `budget` has passed since this call: `true` once done.
fn advance_ingame_ui_load(
    world: &mut World,
    load: &mut EntryUiLoad,
    budget: Option<std::time::Duration>,
) -> bool {
    let start = std::time::Instant::now();
    load.slices += 1;
    let EntryUiLoad { script, load, .. } = load;
    // No sound during the load edge, as in the reference's UI init. Every call into Lua reads the
    // client through the lent `World`.
    silenced_ui_load(script, |script| {
        super::live::lend_world(world, script, |script| {
            while load.step(script) {
                if budget.is_some_and(|b| start.elapsed() >= b) {
                    return false;
                }
            }
            true
        })
    })
}

/// The in-game UI load after its last file: the load's tail, then the VM back in the world.
fn finish_ingame_ui_load(world: &mut World, load: EntryUiLoad) {
    let EntryUiLoad {
        mut script,
        load,
        identity,
        ..
    } = load;
    let _ = load.into_failures();
    silenced_ui_load(&mut script, |script| {
        super::live::lend_world(world, script, |script| {
            crate::windows::chat::commands::register_dev_commands(
                script,
                crate::run_mode::dev_affordances(),
            );
        });
        // The saved-variables chunk runs after the files set their defaults and before
        // `VARIABLES_LOADED`, the reference's addon-load order; reversed, the defaults always win.
        // The chat cache restores after `VARIABLES_LOADED` and before any chat is routed: its
        // `UPDATE_CHAT_WINDOWS` registers each chat frame for its `CHAT_MSG_*` events
        // (`ChatFrame.lua:1261-1273`).
        finish_ui_load_with(world, script, identity.as_ref(), |world, script| {
            crate::windows::chat::restore_chat_looks(world, script);
            // `UIParent` scales last, so the whole load read a bare root (`0x52a980` runs
            // `0x5240e0` at its end, the chat settings restored and the world not yet entered).
            // Read here: the load's own Lua can have set either row since it began.
            let ui_scale = super::current_ui_scale(world);
            super::live::lend_world(world, script, |script| script.set_ui_scale(ui_scale));
        });
    });
    // The load's record goes to `Logs\FrameXML.log`, after any `LoadAddOn` block the load ran;
    // nothing reaches chat.
    script.finish_ui_load_log();
    super::load_log::write(script.take_load_log_writes());
    // `DAMAGE_TEXT_FONT` binds at the end of the load, after every addon's `ADDON_LOADED` (where
    // MikScrollingBattleText and pfUI assign it). The reference reads it eagerly, once per world
    // entry, and never again: the reference has one writer, and a `/reloadui` does not re-run it,
    // where this edge re-reads it on every reload.
    world.insert_resource(crate::units::combat_text::read_damage_text_font(&script));
    // The load is over: disarm its instruction bound, so no handler is killed for being slow.
    script.clear_instruction_budget();
    // A model file the load named while it was loading may have landed between two slices, when
    // `land_files` handed its facts to the VM the world held then: this VM is owed them still.
    crate::ui_host::models::deliver_resident_files(world, &mut script);
    world.insert_non_send_resource(script);
    world.insert_resource(AddOnIdentity(identity));
    // FrameXML made the world frame, which registers its idle at -1000.0 (`0x4fae91`).
    crate::game_loop::register_idle(world, crate::game_loop::IdleHandler::WorldFrame);
    // The FrameXML init registers the UI idle (`0x52ae4f`), in front of every 0.0 handler.
    crate::game_loop::register_idle(world, crate::game_loop::IdleHandler::Ui);
    // Arm the world latch, as the UI init's call into the world-enter cascade does, only with an
    // active player (`0x52ae7b`-`0x52ae84`): a reload creates no entity to re-arm it, so without
    // this a second `/reload` would not fire `PLAYER_LEAVING_WORLD`. A fresh login has no player
    // yet, and [`arm_leaving_world_on_self_create`] arms it at the player's create, so the
    // character's slots that land before that create load outside the world.
    let has_player = world
        .query_filtered::<(), With<benilla_session::net::SelfPlayer>>()
        .iter(world)
        .next()
        .is_some();
    if has_player {
        if let Some(mut armed) = world.get_resource_mut::<LeavingWorldArmed>() {
            armed.arm();
        }
    }
}

/// The wire's gender byte (0 male, 1 female) on `UnitSex`'s 2/3 scale, as `windows::unit::snapshot`
/// maps the descriptor's; the record and the seat share it.
fn roster_sex(gender: u8) -> u8 {
    match gender {
        0 => 2,
        1 => 3,
        _ => 0,
    }
}

/// The local player record the UI loads under: our copy of the char-enum row the reference copies
/// at the Enter World commit (layout on [`benilla_ui::script::PlayerRecord`]). Race, class and
/// faction group (`0x60d0a0` → `0x6b1070`) go through the same lookups as [`seat_from_roster`];
/// the reference resolves them through `ChrRaces`/`ChrClasses`/`FactionTemplate`/`FactionGroup` at
/// call time, the same answer.
pub(crate) fn record_from_roster(
    roster: &benilla_session::char_select::Roster,
    factions: Option<&crate::target::Factions>,
) -> Option<benilla_ui::script::PlayerRecord> {
    let row = roster.pending_row()?;
    let race = crate::windows::unit::race_names_of(row.race, Some(row.gender));
    let class = crate::windows::unit::class_names_of(row.class, Some(row.gender));
    let faction_group = crate::windows::unit::race_faction_group_pair(row.race, factions);
    Some(benilla_ui::script::PlayerRecord {
        name: row.name.clone(),
        race: race.map(|(n, f)| (n.to_string(), f.to_string())),
        class: class.map(|(n, f)| (n.to_string(), f.to_string())),
        sex: roster_sex(row.gender),
        faction_group,
    })
}

/// The `"player"` snapshot the UI loads under, from the roster row of the pick in flight, until
/// the self descriptor streams in; `None` with no pick (a capture, a scenario, a test world).
/// [`record_from_roster`] answers name, race, class, sex and faction group; health and power stay
/// zero, the descriptor's to say.
pub(crate) fn seat_from_roster(
    roster: &benilla_session::char_select::Roster,
) -> Option<benilla_ui::script::UnitState> {
    let row = roster.pending_row()?;
    let race = crate::windows::unit::race_names_of(row.race, Some(row.gender));
    let class = crate::windows::unit::class_names_of(row.class, Some(row.gender));
    let sex = roster_sex(row.gender);
    Some(benilla_ui::script::UnitState {
        // Before the player object exists the reference answers `UnitExists("player")` nil: the
        // resolver reads the GUID from the object, and the fallback bails on the zero GUID to
        // `lua_pushnil`. `UnitLevel` answers the number 0; the two misses differ.
        exists: false,
        name: Some(row.name.clone()),
        race: race.map(|(n, _)| n.to_string()),
        race_file: race.map(|(_, f)| f.to_string()),
        class: class.map(|(n, _)| n.to_string()),
        class_file: class.map(|(_, f)| f.to_string()),
        sex,
        is_player: true,
        player_controlled: true,
        // AceDB-2.0 concatenates `UnitFactionGroup("player")` at file scope, where nil is an error.
        faction_group: crate::windows::unit::race_faction_group(row.race).map(str::to_string),
        ..Default::default()
    })
}

/// The character the loaded AddOn state belongs to, kept so the shutdown writes go back to its
/// files after the roster's pick is gone.
#[derive(Resource, Default)]
pub(crate) struct AddOnIdentity(pub(crate) Option<(String, String)>);

/// The world latch, as in the reference: set in the world-enter cascade and cleared by the game UI's world leave (`0x528c39`, `0x528c4b`), which ends with `PLAYER_LEAVING_WORLD` (`0x528edc`), so the first departure in a world leaves it and the rest are no-ops until the next entry. Ours is spent by [`run_leave_world_sweep`], from [`shutdown_ui_state`]'s roots and the worldport's load. A cross-map worldport spends it without leaving `InWorld`, so a quit on its loading screen fires nothing; a `/reload` fires, and its rebuild re-arms.
#[derive(Resource, Default)]
pub(crate) struct LeavingWorldArmed(bool);

/// The game UI's world leave ran past its latch: a cross-map worldport (the local player's destructor), a `/reload` or leaving the world; a same-map teleport destroys nothing and never leaves.
#[derive(Message)]
pub(crate) struct WorldLeaveSweepMessage;

/// The game UI's world leave (`0x528c30`), exclusive, its legs in its order with the `World` lent at each raise and `PLAYER_LEAVING_WORLD` its own last step (`0x528edc`): `true`, and [`WorldLeaveSweepMessage`] written, at most once per world; no latch is no world to leave.
pub(crate) fn run_leave_world_sweep(world: &mut World) -> bool {
    // The latch test and clear (`0x528c39`, `0x528c4b`).
    let swept = world
        .get_resource_mut::<LeavingWorldArmed>()
        .is_some_and(|mut l| l.spend());
    if !swept {
        return false;
    }
    // What a step before the leave queued fires ahead of it.
    super::live::fire_handler_events(world);
    // The mirror timers' stops first (`0x528cba` -> `0x513ea0`).
    crate::windows::mirror::cancel_mirror_timers(world);
    // The minimap's world leave, ahead of the chat's (`0x528cc4`).
    crate::windows::minimap::leave_world(world);
    // The chat add queues from here to the next entry (`0x528cc9`).
    if let Some(mut chat) = world.get_resource_mut::<crate::windows::chat::ChatLog>() {
        chat.leave_world();
    }
    // The modules' parts, inspect to the interaction close (`0x528cd3`-`0x528dce`).
    crate::net::clear_forced_reactions(world);
    crate::windows::battlefield::leave_world(world);
    super::live::fire_handler_events(world);
    // The focus outside the group cleared (`0x528e44`).
    crate::windows::focus::leave_world(world);
    super::live::fire_handler_events(world);
    // The lock clock's stop (`0x528ebb`).
    crate::windows::instance::leave_world(world);
    super::live::fire_handler_events(world);
    // The leave's own tail (`0x528edc`), past the trial streaming check alone.
    super::safe_world::raise(world, "PLAYER_LEAVING_WORLD", Vec::new());
    if let Some(mut sweeps) = world.get_resource_mut::<Messages<WorldLeaveSweepMessage>>() {
        sweeps.write(WorldLeaveSweepMessage);
    }
    true
}

impl LeavingWorldArmed {
    /// A world began. Idempotent, like the reference's latch write.
    pub(crate) fn arm(&mut self) {
        self.0 = true;
    }

    /// Take the one-shot: `true` at most once per world, the reference's clear folded in.
    fn spend(&mut self) -> bool {
        std::mem::take(&mut self.0)
    }

    /// Read without taking: the entered-world byte (`0xbd0792`, set at `0x528027`) a macro file's
    /// load tests.
    pub(crate) fn is_armed(&self) -> bool {
        self.0
    }
}

/// Arm the latch when the local player's entity appears: the reference's entry into the world-enter
/// cascade, which a fresh login and a worldport's new-world create both take.
pub(crate) fn arm_leaving_world_on_self_create(
    created: Query<(), Added<benilla_session::net::SelfPlayer>>,
    mut armed: ResMut<LeavingWorldArmed>,
) {
    if !created.is_empty() {
        armed.arm();
    }
}

/// The UI shutdown's tail after its world leave, in the reference's order: `PLAYER_LOGOUT` (`0x52902a`) → the two `SavedVariables.lua` files → the per-addon files → `AddOns.txt` → destroy the frame-script owner → nil all 216 C bindings out of `_G`.
///
/// `PLAYER_LOGOUT` fires before any write, an addon's last chance to change a saved global. One
/// function on every root because the steps are ordered against each other. No autosave, as the
/// reference has none.
pub(crate) fn shutdown_ui_state(script: &mut UiScript, identity: Option<&(String, String)>) {
    script.fire_event("PLAYER_LOGOUT", vec![]);
    // The tracked achievements save before the saved variables (`0x528f00` -> `0x5b1fa0`).
    script.save_tracked_achievements();
    crate::ui_host::saved::save(script, identity);
    addons::save_addon_variables(script, identity);
    addons::save_enable_state(script, identity);
}

/// The UI's end with the game (`0x529163`): the shutdown, then this session's Lua state dropped, so
/// no frame, global or addon upvalue reaches the next login. The glue's own follows
/// ([`resume_glue`]).
pub(crate) fn end_ui_session(world: &mut World) {
    // A world-entry load still in flight is dropped unfinished: its VM never saw the world. Nor
    // does the login it owes go.
    world.remove_non_send_resource::<EntryUiLoad>();
    world.remove_resource::<LoginOwed>();
    close_ui_session(world, ShutdownRoot::GameDestroy);
    world.remove_non_send_resource::<UiScript>();
}

/// The glue back up behind the game's destroy (`0x4066a0`), on `screen`: a Lua state of its own.
/// Ours is the stock glue's, or a fresh boot VM ([`install_glue_side_vm`]).
pub(crate) fn resume_glue(world: &mut World, screen: super::glue::GlueScreen) {
    install_glue_side_vm(world, screen);
}

/// Which of the UI shutdown's (`0x528f00`) two callers runs it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ShutdownRoot {
    /// `/reload` (`0x52b03e`): our player stays seated through the shutdown.
    Reload,
    /// The game's destroy (`0x406641` -> `0x529163` -> `0x528f00`), at a logout, a disconnect or a quit: the object manager goes ahead of the UI shutdown (`0x406601`).
    GameDestroy,
}

/// The UI shutdown's steps up to `PLAYER_LOGOUT` (`0x528f00`), on `root`.
fn shutdown_head(world: &mut World, root: ShutdownRoot) {
    // The target clear and the auto-repeat cancel (`0x528f3b`-`0x528f76`); the game's destroy has no object manager left (`0x406601`).
    crate::windows::focus::shutdown_clear_target(world, root == ShutdownRoot::Reload);
    // The focus clear (`0x528f89` -> `0x51ff20`), then the trade cancel (`0x528f91` -> `0x704040`).
    crate::ui_host::script::safe_world::lend(world, |script| script.set_focus_guid(0));
    if let Some(net) = world.get_resource::<benilla_session::net::NetCommands>() {
        let _ = net.0.send(benilla_session::net::ClientCommand::CancelTrade);
    }
    crate::windows::tradeskill::shutdown_close(world);
    // The active player's guid gates the rest (`0x528fb7`); after the game's destroy there is none (`0x4d37a9`).
    let active = root == ShutdownRoot::Reload
        && world
            .get_resource::<benilla_session::net::SelfGuid>()
            .is_some_and(|g| g.0.is_some());
    if !active {
        return;
    }
    // Its object gates the follow cancel and the regen (`0x528fd8`), not the leave.
    let seated = world
        .query_filtered::<(), With<benilla_session::net::SelfPlayer>>()
        .iter(world)
        .next()
        .is_some();
    if seated {
        crate::windows::follow::cancel_at_shutdown(world);
        // In combat, regen first (`0x528ff3` -> `0x529003`, `0x52900d`, `0x529015`).
        crate::windows::unit::regain_regen_in_combat(world);
    }
    run_leave_world_sweep(world);
}

/// The UI shutdown's steps past the VM's own: the frame's unique signals emptied (`0x52902f`), then the flagged tutorials saved (`0x530300`), ahead of the CVar files.
pub(super) fn shutdown_tail(world: &mut World) {
    if let Some(mut signals) = world.get_non_send_resource_mut::<super::live::UniqueSignals>() {
        signals.clear();
    }
    crate::windows::tutorial::save_flagged(world);
}

/// The UI shutdown (`0x528f00`), on `root`, up to the new VM: the shutdown tail, the folds and the host values reset.
fn close_ui_session(world: &mut World, root: ShutdownRoot) {
    // A VM still parked (the load never ran) goes back into the world first.
    unpark_boot_vm(world);
    // An entry load still armed means no in-game UI was built, and the tail would overwrite the
    // saved files with the boot VM's emptiness.
    // So does a `/reload` still loading: the UI it replaced saved at its start, and the half-built
    // one, out of the world, is dropped unsaved.
    let reload_in_flight = world.remove_non_send_resource::<ReloadUiLoad>().is_some();
    release_ui_init(world);
    let ui_never_loaded =
        world.remove_resource::<PendingEntryUiLoad>().is_some() || reload_in_flight;
    let identity = world
        .get_resource::<AddOnIdentity>()
        .and_then(|id| id.0.clone());
    if !ui_never_loaded {
        shutdown_head(world, root);
        super::live::with_live_world(world, |script| {
            shutdown_ui_state(script, identity.as_ref());
        });
        shutdown_tail(world);
    }
    // The UI shutdown unregisters the UI idle (`0x529112`), and the world frame's goes with the
    // frame (`0x4fa3b3`).
    crate::game_loop::unregister_idle(world, crate::game_loop::IdleHandler::Ui);
    crate::game_loop::unregister_idle(world, crate::game_loop::IdleHandler::WorldFrame);
    // After the shutdown events (a `PLAYER_LOGOUT` handler may `SetCVar`, which in the reference
    // lands in an engine-side store that survives) and before the VM is replaced.
    crate::host::cvars::fold_dying_vm_cvars(world);
    // The scoped CVar files, `Config.wtf`, the character's rows dropped, the uploads: a UI that
    // never loaded saves no slot, which would write its defaults over the files.
    if ui_never_loaded {
        crate::host::cvars::drop_character_cvars(world);
    } else {
        crate::host::account_data::save_ui(world);
    }
    world.insert_resource(AddOnIdentity(None));

    // Host values taken from the dying frame tree go with it (a `VmMemo` resets on its own): the
    // hovered frame, the keyboard capture, the cursor
    // payload and the minimap's hole. Not [`UiClock`]: `GetTime` is the reference's OS clock, and
    // [`seed_vm_clock`] re-anchors it for the next VM.
    if let Some(mut hover) = world.get_resource_mut::<PlayerUiHover>() {
        hover.0 = None;
    }
    if let Some(mut keys) = world.get_resource_mut::<UiKeyboardCapture>() {
        keys.typing = false;
        keys.arrows_fall_through = false;
    }
    if let Some(mut minimap) = world.get_resource_mut::<crate::windows::minimap::MinimapWidget>() {
        minimap.0 = None;
    }
    if let Some(mut waits) = world.get_resource_mut::<crate::units::names::NameWaits>() {
        waits.cancel(|w| {
            matches!(
                w,
                crate::units::names::NameWait::Achievement(_)
                    | crate::units::names::NameWait::QuestTooltip(_)
            )
        });
    }
}

/// A `ReloadUI()` waiting to run: set when [`crate::windows::logout`] drains
/// [`benilla_ui::script::SessionRequest::ReloadUi`], run by [`run_pending_reload`] in the next UI
/// idle (`0x52b03e`). A flag, as in the reference, so the VM that asked is never mid-call when
/// destroyed.
#[derive(Resource, Default)]
pub(crate) struct ReloadUiPending(pub(crate) bool);

/// The reload byte (`0xbd0790`): from `ReloadUI()` (`0x52b00c`) to the world entry it re-enters.
#[derive(Resource, Default)]
pub(crate) struct ReloadEntry(pub(crate) bool);

/// Run a pending `ReloadUI()`: the reference's teardown and rebuild, for us [`end_ui_session`] then
/// the in-game UI load without leaving the world, so a `DisableAddOn` staged in the dying VM
/// reaches `AddOns.txt` before the rebuild reads it. `PLAYER_ENTERING_WORLD` then refires from
/// [`crate::windows::unit`]'s feed on the new VM. In-world only, as the reference's gate is;
/// elsewhere the request is dropped.
///
/// The reference raises the plain loading screen over the current map first (`0x52b02a` ->
/// `0x40ab70`), and its UI init fills the bar file by file and blocks the loop until it returns,
/// when the screen drops (`0x52b04d` -> `0x409550`). Here the load runs in slices
/// ([`EntryLoadSlice`]), one a frame from the next on, by [`continue_reload_load`], with the loop
/// held between them ([`crate::game_loop::UiInitInFlight`]); with no slice in the world it runs
/// whole in this call.
pub(crate) fn run_pending_reload(world: &mut World) {
    // Only a call that reloads returns at once (`0x52b052`); one that does not runs on (`0x52b05d`).
    world
        .get_resource_or_init::<crate::game_loop::UiIdleReloaded>()
        .0 = false;
    if !std::mem::take(&mut world.resource_mut::<ReloadUiPending>().0) {
        return;
    }
    let in_world = *world
        .resource::<State<benilla_session::char_select::ClientState>>()
        .get()
        == benilla_session::char_select::ClientState::InWorld;
    if !in_world {
        info!("ui_script: ReloadUI outside the world — dropped");
        return;
    }
    info!("ui_script: ReloadUI — ending the UI session and building a new one");
    let kept = ReloadKept {
        // So does the calendar (the calendar's statics, `0xc207e8`-`0xc20f90`).
        calendar: world
            .get_non_send_resource_mut::<UiScript>()
            .map(|mut s| s.take_calendar()),
        // So do the logging flags (`0xb759d0`), cleared only at a logout (`0x5072b0`).
        logging: world
            .get_non_send_resource::<UiScript>()
            .map(|s| s.logging_flags()),
        // So do the currency categories' open flags, set only at a world entry (`0x52b887`).
        currency_folds: world
            .get_non_send_resource_mut::<UiScript>()
            .map(|mut s| s.take_currency_folds()),
    };
    // The reload byte, set ahead of the shutdown (`0x52b00c`, before `0x52b03e`).
    world.get_resource_or_init::<ReloadEntry>().0 = true;
    let started = std::time::Instant::now();
    let slice = world.get_resource::<EntryLoadSlice>().map(|s| s.0);
    // The screen over the current map, with no destination to wait for (`0x52b021`-`0x52b02a`).
    if slice.is_some() && ui_wanted(world) {
        let map = world
            .get_resource::<benilla_world::world_map::CurrentMap>()
            .map(|m| m.0);
        let now = world
            .get_resource::<Time<Real>>()
            .map_or(0.0, |t| t.elapsed_secs());
        if let Some(mut screen) =
            world.get_resource_mut::<crate::glue::loading_screen::LoadingScreen>()
        {
            screen.raise_for_reload(map, now);
        }
    }
    // A boot VM, never the glue's: the reload builds no glue, and the load replaces this VM at
    // once.
    close_ui_session(world, ShutdownRoot::Reload);
    install_boot_vm(world);
    match begin_ingame_ui_load(world) {
        // The files from the next frame on, once the screen has painted.
        Some(load) if slice.is_some() => {
            hold_ui_init(world, &load, true);
            world.insert_non_send_resource(ReloadUiLoad {
                load,
                kept,
                started,
            });
        }
        Some(mut load) => {
            advance_ingame_ui_load(world, &mut load, None);
            let slices = load.slices;
            finish_ingame_ui_load(world, load);
            reload_done(world, kept, started, slices);
        }
        None => reload_done(world, kept, started, 0),
    }
    // The reload's call ends here, returning 1 (`0x52b052`-`0x52b05c`).
    world
        .get_resource_or_init::<crate::game_loop::UiIdleReloaded>()
        .0 = true;
}

/// What a `/reload` carries from the dying VM to the one it builds.
struct ReloadKept {
    calendar: Option<Box<benilla_ui::script::CalendarModel>>,
    logging: Option<(bool, bool)>,
    currency_folds: Option<benilla_ui::script::CurrencyFolds>,
}

/// A `/reload`'s UI load in flight between frames, its VM out of the world as
/// [`EntryUiLoad`]'s is.
pub(crate) struct ReloadUiLoad {
    load: EntryUiLoad,
    kept: ReloadKept,
    started: std::time::Instant,
}

/// In the held idle slot ([`crate::game_loop::IdleStep::Held`]): the `/reload`'s next slice, and
/// on its last the load's tail and the reload's, after which the frame's idle walk runs.
pub(crate) fn continue_reload_load(world: &mut World) {
    let Some(mut reload) = world.remove_non_send_resource::<ReloadUiLoad>() else {
        // Nothing to continue: the hold must not outlive its load.
        release_ui_init(world);
        return;
    };
    let in_world = world
        .get_resource::<State<benilla_session::char_select::ClientState>>()
        .is_some_and(|s| *s.get() == benilla_session::char_select::ClientState::InWorld);
    if !in_world {
        release_ui_init(world);
        world.get_resource_or_init::<ReloadEntry>().0 = false;
        info!("ui_script: the world was left during the ReloadUI load — dropped");
        return;
    }
    let budget = world.get_resource::<EntryLoadSlice>().map(|s| s.0);
    if !advance_ingame_ui_load(world, &mut reload.load, budget) {
        hold_ui_init(world, &reload.load, true);
        world.insert_non_send_resource(reload);
        return;
    }
    release_ui_init(world);
    let ReloadUiLoad {
        load,
        kept,
        started,
    } = reload;
    let slices = load.slices;
    finish_ingame_ui_load(world, load);
    reload_done(world, kept, started, slices);
}

/// The reload's tail after its UI load: the carried state onto the new VM, then the world-enter
/// cascade the UI init ends with.
fn reload_done(world: &mut World, kept: ReloadKept, started: std::time::Instant, slices: u32) {
    let ReloadKept {
        calendar,
        logging,
        currency_folds,
    } = kept;
    if let (Some(calendar), Some(mut script)) =
        (calendar, world.get_non_send_resource_mut::<UiScript>())
    {
        script.restore_calendar(calendar);
    }
    if let (Some(folds), Some(mut script)) = (
        currency_folds,
        world.get_non_send_resource_mut::<UiScript>(),
    ) {
        script.restore_currency_folds(folds);
    }
    if let (Some((chat, combat)), Some(mut script)) =
        (logging, world.get_non_send_resource_mut::<UiScript>())
    {
        script.set_logging_flags(chat, combat);
    }
    // The UI init ends by re-entering the world-enter cascade, its sends included, but only with
    // the active player set: our own player's entity exists. Not the active-mover set, which only
    // the player's create runs.
    let seated = world
        .query_filtered::<(), With<benilla_session::net::SelfPlayer>>()
        .iter(world)
        .next()
        .is_some();
    if seated {
        crate::windows::unit::world_entry(world);
        crate::units::vehicle::reload_done(world);
    } else {
        // With no world entry to run, the UI init clears the byte at once (`0x52ae91`).
        world.get_resource_or_init::<ReloadEntry>().0 = false;
    }
    // The reload drops its screen here (`0x52b04d`); ours may stand a few frames more.
    if let Some(mut screen) = world.get_resource_mut::<crate::glue::loading_screen::LoadingScreen>()
    {
        screen.see_through();
    }
    info!(
        "ui_script: ReloadUI — in-game UI up in {:.0} ms over {slices} frame(s)",
        started.elapsed().as_secs_f32() * 1000.0
    );
}

/// `AppExit`, the quit roots, read as a message because a quit from in-world never leaves
/// `InWorld`. A quit on a worldport's loading screen finds the latch spent, so
/// `PLAYER_LEAVING_WORLD` does not fire; a quit from the character screen runs no tail at all.
pub(crate) fn shutdown_on_exit(world: &mut World) {
    let Ok(Some(identity)) = world.run_system_cached(exit_gate) else {
        return;
    };
    // The game's destroy: our player's destroy, then the UI shutdown (`0x406601`, `0x406641` -> `0x529163` -> `0x528f00`).
    crate::game_destroy::destroy_game_head(world);
    // The active guid goes with the object manager, ahead of the UI shutdown (`0x406601` -> `0x4d6777`).
    if let Some(mut guid) = world.get_resource_mut::<benilla_session::net::SelfGuid>() {
        guid.0 = None;
    }
    shutdown_head(world, ShutdownRoot::GameDestroy);
    super::safe_world::lend(world, |script| {
        shutdown_ui_state(script, identity.as_ref());
    });
    shutdown_tail(world);
    crate::game_world::area::shutdown_zone_state(world);
}

/// [`shutdown_on_exit`]'s gate: the identity, on a quit with an in-game UI to shut down.
fn exit_gate(
    id: Res<AddOnIdentity>,
    pending_entry: Option<Res<PendingEntryUiLoad>>,
    in_flight: Option<Res<crate::game_loop::UiInitInFlight>>,
    state: Option<Res<State<benilla_session::char_select::ClientState>>>,
    mut exits: MessageReader<AppExit>,
) -> Option<Option<(String, String)>> {
    exits.read().next()?;
    // Same guard as [`end_ui_session`]: a quit inside the entry-load window, or inside a
    // `/reload`'s load, has no UI to save.
    if pending_entry.is_some() || in_flight.is_some() {
        return None;
    }
    // The game's destroy skips its UI shutdown with no game up (`0x406516`-`0x40651c`), so a quit
    // from the login or character screen fires no event and saves nothing.
    if !state.is_some_and(|s| *s.get() == benilla_session::char_select::ClientState::InWorld) {
        return None;
    }
    Some(id.0.clone())
}

/// The load's ordered tail without the host seams, for tests; production runs
/// [`finish_ui_load_with`]. The reference's UI init loads every non-LoadOnDemand addon, each firing
/// `ADDON_LOADED`, reads the flat saved file, loads the account data (`VARIABLES_LOADED` once both
/// CVar slots are in; with no account data here, at once), and arms `PLAYER_LOGIN`.
/// The world-enter cascade fires `PLAYER_LOGIN` if armed, then `PLAYER_ENTERING_WORLD`.
///
/// On a `/reload`, the UI init enters the cascade itself. On a fresh login that call is skipped
/// (the active-player GUID still 0) and the cascade runs from the local player's own create. Here
/// both are [`crate::windows::unit`]'s world-entry edge, once the self descriptor lands; this test
/// seam runs the login leg too, as the tests have no such edge.
#[cfg(test)]
pub(crate) fn finish_ui_load(script: &mut UiScript) {
    finish_ui_load_with(&mut World::new(), script, None, |_, _| {});
    fire_armed_player_login(script);
}

/// `PLAYER_LOGIN` if the load armed it (`0x528193`), the one-shot `0x52818d` clears, with the
/// load's instruction bound its handlers have always run under.
pub(crate) fn fire_armed_player_login(script: &mut UiScript) {
    if script.take_player_login_armed() {
        script.set_instruction_budget(addons::LOAD_INSTRUCTION_BUDGET);
        script.fire_event("PLAYER_LOGIN", vec![]);
        script.clear_instruction_budget();
    }
}

/// [`finish_ui_load`] with its host seam, in the UI init's order after the addons: the saved
/// variables (`0x52add5`), the placed frames (`0x52ade2`), the account variables (`0x52ade7`,
/// [`crate::host::account_data::load_account_variables`]), whose join fires `VARIABLES_LOADED` once
/// both CVar slots are in, the bindings (`0x52adec`), the macros (`0x52adf6`), then `between`: the
/// chat windows' load (`0x52adfb`), whose `UPDATE_CHAT_WINDOWS` + `UPDATE_CHAT_COLOR` burst comes
/// before `PLAYER_LOGIN`, and the root's scale. On a fresh login the character's slots wait for the
/// server's times, which the login brings, so `VARIABLES_LOADED`, the character's macros, the
/// placed frames and the chat burst load at that packet's step instead, after the UI init has returned. The saved variables run with `world`
/// lent to the verbs; `between` gets it to lend itself.
pub(crate) fn finish_ui_load_with(
    world: &mut World,
    script: &mut UiScript,
    identity: Option<&(String, String)>,
    between: impl FnOnce(&mut World, &mut UiScript),
) {
    super::live::lend_world(world, script, |script| {
        // Still the load edge, so still bounded: re-armed so the saved variables get the full
        // allowance; the entry edge disarms it after.
        script.set_instruction_budget(addons::LOAD_INSTRUCTION_BUDGET);
        crate::ui_host::saved::load_saved_variables(script, identity);
    });
    // The placed frames (`0x52ade2`), the account variables, the bindings, then the macros
    // (`0x52adf6`): each slot now, or owed to the packet that frees it.
    crate::ui_host::layout::load_placed_frames(world, script);
    crate::host::account_data::load_account_variables(world, script);
    // The bindings' load (`0x52adec`): a set seated at the VM's birth signals its finish here.
    crate::host::bindings::signal_seeded_load(world, script);
    crate::windows::macros::load_macros(world, script);
    between(world, script);
    // `0x52a9e6`: the one-shot the world entry fires and clears.
    script.arm_player_login();
    // Each UI starts its countdowns zeroed (`0x52a9f6`-`0x52aa20`): release, reclaim, instance
    // boot, instance lock and summon.
    if let Some(mut globals) = world.get_resource_mut::<crate::player::death::DeathGlobals>() {
        globals.reset_at_ui_load();
    }
    if let Some(mut boot) = world.get_resource_mut::<crate::windows::dialog_verbs::InstanceBoot>() {
        boot.reset_at_ui_load();
    }
    if let Some(mut instance) = world.get_resource_mut::<crate::windows::instance::InstanceState>()
    {
        instance.reset_at_ui_load();
    }
    if let Some(mut summon) = world.get_resource_mut::<crate::windows::summon::SummonState>() {
        summon.reset_at_ui_load();
    }
}

/// Run `f` with the world's VM taken out of it, then put back: a host step that both reads the
/// `World` and calls into the VM, lending the `World` itself where Lua runs. `None` with no VM.
pub(crate) fn with_vm_out<R>(
    world: &mut World,
    f: impl FnOnce(&mut World, &mut UiScript) -> R,
) -> Option<R> {
    let mut script = world.remove_non_send_resource::<UiScript>()?;
    let out = f(world, &mut script);
    world.insert_non_send_resource(script);
    Some(out)
}

/// Run the patch chain's `Interface\FrameXML\GlobalStrings.lua`, the first file in the reference's
/// `FrameXML.toc` and the source of every localized string global. Failures are logged loudly:
/// without it every red error line is silently empty.
fn load_global_strings(world: &mut World, script: &UiScript) {
    let Some(assets) = world.get_resource::<benilla_assets::WorldAssets>() else {
        warn!("ui_script: no patch chain — GlobalStrings absent, error lines will be empty");
        return;
    };
    let bytes = {
        let mut chain = assets.chain.lock_recover();
        chain.read_file("Interface\\FrameXML\\GlobalStrings.lua")
    };
    let src = match bytes {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            error!("ui_script: GlobalStrings.lua read failed — error lines will be empty: {e:#}");
            return;
        }
    };
    if let Err(e) = script.run(&src) {
        error!("ui_script: GlobalStrings.lua failed to run: {e}");
        return;
    }
    // Sentinel: the cast-fail drain's own lookup, checked for presence only (any locale).
    let sentinel: Option<String> = script.lua().globals().get("SPELL_FAILED_NO_AMMO").ok();
    match sentinel {
        Some(s) if !s.is_empty() => info!("ui_script: GlobalStrings loaded"),
        other => {
            error!("ui_script: GlobalStrings sentinel missing ({other:?}) — error lines broken")
        }
    }
}

/// Run the emote token table from the patch chain's `ChatFrame.lua` (`EMOTE87_TOKEN = "SIT"`),
/// which maps each `GlobalStrings.lua` alias (`EMOTE87_CMD1 = "/sit"`) to its `EmotesText` name.
/// Only whole lines matching [`is_emote_token_line`] run, none of the file's code.
fn load_emote_tokens(world: &mut World, script: &UiScript) {
    let Some(assets) = world.get_resource::<benilla_assets::WorldAssets>() else {
        return; // already warned by `load_global_strings`
    };
    let bytes = {
        let mut chain = assets.chain.lock_recover();
        chain.read_file("Interface\\FrameXML\\ChatFrame.lua")
    };
    let src = match bytes {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            error!("ui_script: ChatFrame.lua read failed — emote commands will be dead: {e:#}");
            return;
        }
    };
    let table: Vec<&str> = src
        .lines()
        .map(str::trim)
        .filter(|l| is_emote_token_line(l))
        .collect();
    let count = table.len();
    if let Err(e) = script.run(&table.join("\n")) {
        error!("ui_script: emote token table failed to run: {e}");
        return;
    }
    // Sentinel: `EMOTE87` is `/sit`.
    let sentinel: Option<String> = script.lua().globals().get("EMOTE87_TOKEN").ok();
    match sentinel.as_deref() {
        Some("SIT") => info!("ui_script: {count} emote tokens loaded"),
        other => error!(
            "ui_script: emote token sentinel is {other:?}, not \"SIT\" ({count} lines) — \
             emote slash commands are broken"
        ),
    }
}

/// Whether a line is one of `ChatFrame.lua`'s `EMOTE<digits>_TOKEN = "<NAME>";` assignments, with
/// `NAME` in `[A-Z0-9_]`; that whole-line shape makes running it the same as reading data.
pub(crate) fn is_emote_token_line(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("EMOTE") else {
        return false;
    };
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let Some(rest) = rest[digits..].strip_prefix("_TOKEN = \"") else {
        return false;
    };
    let Some(name) = rest.strip_suffix("\";") else {
        return false;
    };
    digits > 0
        && !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_edge_parks_the_boot_vm_and_the_session_end_returns_it() {
        let mut world = World::new();
        let boot = UiScript::new().unwrap();
        let session = boot.session();
        world.insert_non_send_resource(boot);
        arm_entry_ui_load(&mut world);
        assert!(
            world.get_non_send_resource::<UiScript>().is_none(),
            "no VM in the deferral window"
        );
        assert!(world.get_resource::<PendingEntryUiLoad>().is_some());
        assert!(world.get_non_send_resource::<ParkedBootVm>().is_some());
        // Left the world before the load ran: the VM comes back, untouched.
        unpark_boot_vm(&mut world);
        let vm = world
            .get_non_send_resource::<UiScript>()
            .expect("the parked VM is back");
        assert_eq!(vm.session(), session, "the same VM, no session moved");
        assert!(world.get_non_send_resource::<ParkedBootVm>().is_none());
    }

    /// The game's destroy leaves the world past the latch (`0x6e50da` -> `0x528c30`): its auction part (`0x528d55`) raises ahead of `PLAYER_LEAVING_WORLD` (`0x528edc`) and `PLAYER_LOGOUT` (`0x52902a`), and its talent part unbuilds the tabs (`0x528d4b`); a spent latch runs none.
    #[test]
    fn the_ui_shutdown_runs_the_world_leave_past_the_latch() {
        use benilla_ui::script::{TalentPages, TalentSide, TalentTabView};
        let close = |armed: bool| {
            let mut world = World::new();
            world.insert_resource(State::new(
                benilla_session::char_select::ClientState::InWorld,
            ));
            world.init_resource::<Messages<WorldLeaveSweepMessage>>();
            world.init_resource::<LeavingWorldArmed>();
            if armed {
                world.resource_mut::<LeavingWorldArmed>().arm();
            }
            world.init_resource::<super::super::live::UiEvents>();
            let mut house = crate::windows::auction::AuctionOpen::default();
            house.auctioneer = Some(9);
            world.insert_resource(house);
            let pages = |n: usize| TalentPages {
                tabs: vec![TalentTabView::default(); n],
                talents: vec![vec![]; n],
            };
            let mut talents = benilla_ui::script::TalentInfo::default();
            talents.enter_world(|| Some(pages(1)));
            world.insert_resource(crate::windows::talent::TalentState(talents));
            world.spawn((
                benilla_session::net::SelfPlayer,
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::default()),
            ));
            let script = UiScript::new().unwrap();
            script
                .run(
                    "SEEN = {} local f = CreateFrame('Frame')                      f:RegisterEvent('AUCTION_HOUSE_CLOSED')                      f:RegisterEvent('PLAYER_LEAVING_WORLD') f:RegisterEvent('PLAYER_LOGOUT')                      f:SetScript('OnEvent', function(_, e) SEEN[#SEEN + 1] = e end)",
                )
                .unwrap();
            world.insert_non_send_resource(script);
            crate::game_destroy::destroy_game_head(&mut world);
            close_ui_session(&mut world, ShutdownRoot::GameDestroy);
            let seen = world
                .non_send_resource::<UiScript>()
                .eval::<String>("return table.concat(SEEN, ' ')")
                .unwrap();
            // The next entry builds again only on unbuilt tabs.
            let state = &mut world
                .resource_mut::<crate::windows::talent::TalentState>()
                .0;
            state.enter_world(|| Some(pages(2)));
            let tabs = state.pages(TalentSide::Player).tabs.len();
            (seen, tabs)
        };
        assert_eq!(
            close(true),
            (
                "AUCTION_HOUSE_CLOSED PLAYER_LEAVING_WORLD PLAYER_LOGOUT".to_string(),
                2
            ),
            "the world leave's parts run ahead of its event"
        );
        assert_eq!(
            close(false),
            ("PLAYER_LOGOUT".to_string(), 1),
            "a spent latch leaves nothing"
        );
    }

    /// Every root runs the world leave in 12340's order: the mirror stops (`0x528cba`), the pet's part (`0x528d14`), the lock stop (`0x528ebb`), then `PLAYER_LEAVING_WORLD` (`0x528edc`). The game's destroy (a logout or a quit) destroys our player ahead of the UI shutdown (`0x406601` -> `0x6e5090`): regen, the leave, a silent follow idle; then the shutdown's focus clear (`0x528f89`), trade skill close (`0x528f96`) and `PLAYER_LOGOUT` (`0x52902a`), its player legs skipped with no active player (`0x528fb7`). A `/reload` keeps our player: the focus clear, the trade skill close, `AUTOFOLLOW_END` (`0x528fdf`), regen (`0x52900d`), the leave (`0x52901a`), then `PLAYER_LOGOUT`.
    #[test]
    fn every_root_leaves_the_world_in_the_reference_order() {
        use crate::windows::pet::possess::PossessSpell;
        let spy = concat!(
            "SEEN = {} local f = CreateFrame('Frame') for _, e in ipairs({'MIRROR_TIMER_STOP', ",
            "'UPDATE_BONUS_ACTIONBAR', 'INSTANCE_LOCK_STOP', 'PLAYER_LEAVING_WORLD', ",
            "'PLAYER_LOGOUT', 'TRADE_SKILL_CLOSE', 'AUTOFOLLOW_END', 'PLAYER_REGEN_ENABLED', ",
            "'PLAYER_FOCUS_CHANGED'}) do f:RegisterEvent(e) end ",
            "f:SetScript('OnEvent', function(_, e, a) SEEN[#SEEN + 1] = a and (e .. ':' .. a) or e end)",
        );
        // In combat, following, with a focus: every leg of every root has something to do.
        let world_at = || {
            let mut world = World::new();
            world.insert_resource(State::new(
                benilla_session::char_select::ClientState::InWorld,
            ));
            world.init_resource::<Messages<WorldLeaveSweepMessage>>();
            world.init_resource::<Messages<AppExit>>();
            world.init_resource::<AddOnIdentity>();
            world.init_resource::<LeavingWorldArmed>();
            world.resource_mut::<LeavingWorldArmed>().arm();
            world.init_resource::<super::super::live::UiEvents>();
            world.init_resource::<crate::windows::instance::InstanceState>();
            world.init_resource::<crate::windows::tradeskill::TradeSkillOpen>();
            world.insert_resource(PossessSpell(42, false));
            world.insert_resource(benilla_session::net::SelfGuid(Some(7)));
            world.insert_resource(crate::units::vehicle::MoverGlobal(7));
            let mut reputations = benilla_session::net::Reputations::default();
            reputations.1.push((54, 4));
            world.insert_resource(reputations);
            let mut follow = crate::player::FollowState::default();
            follow.start(42, 0);
            world.insert_resource(follow);
            world.spawn((
                benilla_session::net::SelfPlayer,
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::from_pairs(&[(
                    benilla_protocol::field::FIELD_UNIT_FLAGS,
                    crate::player::UNIT_FLAG_IN_COMBAT,
                )])),
            ));
            let mut script = UiScript::new().unwrap();
            script.run(spy).unwrap();
            script.set_focus_guid(9);
            script.run("SEEN = {}").unwrap();
            world.insert_non_send_resource(script);
            world
        };
        let seen = |world: &World| {
            world
                .non_send_resource::<UiScript>()
                .eval::<String>("return table.concat(SEEN, ' ')")
                .unwrap()
        };
        // The leave clears a focus outside the group (`0x528e44` -> `0x528e5a`), between the pet's
        // part and the lock stop; the shutdown's own clear then finds it gone (`0x51ff20` dedups).
        let leave = concat!(
            "MIRROR_TIMER_STOP:EXHAUSTION MIRROR_TIMER_STOP:BREATH MIRROR_TIMER_STOP:FEIGNDEATH ",
            "UPDATE_BONUS_ACTIONBAR PLAYER_FOCUS_CHANGED INSTANCE_LOCK_STOP PLAYER_LEAVING_WORLD",
        );
        let leave_unfocused = concat!(
            "MIRROR_TIMER_STOP:EXHAUSTION MIRROR_TIMER_STOP:BREATH MIRROR_TIMER_STOP:FEIGNDEATH ",
            "UPDATE_BONUS_ACTIONBAR INSTANCE_LOCK_STOP PLAYER_LEAVING_WORLD",
        );

        // The worldport's destroy: regen, the leave and its event, no shutdown.
        let mut world = world_at();
        crate::windows::unit::destroy_active_player(&mut world);
        assert_eq!(seen(&world), format!("PLAYER_REGEN_ENABLED {leave}"));
        // The reputation's part of the leave (`0x528d1e` -> `0x5d24c0`).
        let forced = |world: &World| {
            let reputations = world.resource::<benilla_session::net::Reputations>();
            reputations.forced_reaction(54)
        };
        assert_eq!(forced(&world), None, "the forced reactions clear");
        assert!(!run_leave_world_sweep(&mut world), "once per world");

        // The quit and the logout: the player's destroy, then the shutdown with no player.
        let game_destroy = format!("PLAYER_REGEN_ENABLED {leave} TRADE_SKILL_CLOSE PLAYER_LOGOUT");
        let mut world = world_at();
        world.write_message(AppExit::Success);
        shutdown_on_exit(&mut world);
        assert_eq!(seen(&world), game_destroy, "the quit");
        let mut world = world_at();
        crate::game_destroy::destroy_game_head(&mut world);
        close_ui_session(&mut world, ShutdownRoot::GameDestroy);
        assert_eq!(seen(&world), game_destroy, "the logout");
        assert!(
            world
                .resource::<crate::player::FollowState>()
                .guid
                .is_none(),
            "the follow idled silently"
        );

        // The `/reload`: the shutdown with our player seated.
        let mut world = world_at();
        close_ui_session(&mut world, ShutdownRoot::Reload);
        assert_eq!(
            seen(&world),
            format!(
                "PLAYER_FOCUS_CHANGED TRADE_SKILL_CLOSE AUTOFOLLOW_END PLAYER_REGEN_ENABLED \
                 {leave_unfocused} PLAYER_LOGOUT"
            )
        );
        assert_eq!(forced(&world), None, "at a `/reload` too");

        // The leave's gate passes the active player by guid (`0x52d321`-`0x52d333`), so a focus on
        // us is kept (`0x528e4e`); its summon is read off our object (`0x52d33b`-`0x52d353`), gone
        // by now, so a focus on our pet clears.
        let worldport = |focus: u64| {
            let mut world = world_at();
            world.init_resource::<crate::windows::party::GroupState>();
            let me = world
                .query_filtered::<Entity, With<benilla_session::net::SelfPlayer>>()
                .single(&world)
                .unwrap();
            world
                .entity_mut(me)
                .insert(benilla_session::net::ObjectStore(
                    benilla_protocol::ObjectFields::from_pairs(&[
                        (
                            benilla_protocol::field::FIELD_UNIT_FLAGS,
                            crate::player::UNIT_FLAG_IN_COMBAT,
                        ),
                        (benilla_protocol::field::FIELD_UNIT_SUMMON, 0x55),
                    ]),
                ));
            world.insert_resource(benilla_session::net::GuidIndex([(7, me)].into()));
            world
                .non_send_resource_mut::<UiScript>()
                .set_focus_guid(focus);
            world
                .non_send_resource::<UiScript>()
                .run("SEEN = {}")
                .unwrap();
            crate::windows::unit::destroy_active_player(&mut world);
            let focus = world.non_send_resource::<UiScript>().focus_guid();
            (seen(&world), focus)
        };
        let kept = format!("PLAYER_REGEN_ENABLED {leave_unfocused}");
        assert_eq!(worldport(7), (kept, 7), "a focus on us is kept");
        let cleared = (format!("PLAYER_REGEN_ENABLED {leave}"), 0);
        assert_eq!(worldport(0x55), cleared, "a focus on our pet clears");
        assert_eq!(worldport(9), cleared, "a stranger's focus clears");

        // After the focus leg the leave zeroes the last-friend, last-enemy and last-target
        // memories whatever they name (`0x528e62`-`0x528e80`), a focus kept or not.
        let mut world = world_at();
        world.insert_resource(crate::target::LastFriend(Some(0x21)));
        world.insert_resource(crate::target::LastEnemy(Some(0x22)));
        world.insert_resource(crate::target::Selection {
            last: Some(0x23),
            ..Default::default()
        });
        world.non_send_resource_mut::<UiScript>().set_focus_guid(0);
        crate::windows::unit::destroy_active_player(&mut world);
        assert_eq!(world.resource::<crate::target::LastFriend>().0, None);
        assert_eq!(world.resource::<crate::target::LastEnemy>().0, None);
        assert_eq!(world.resource::<crate::target::Selection>().last, None);
    }

    /// The game's destroy stops a held targeting cursor ahead of our player's destroy (`0x406510`: `0x4065fc` -> `0x809a60`, then `0x406601`): the cancel's `UNIT_SPELLCAST_FAILED_QUIET` to "player" (`0x806358`), the finish's selection update (`0x806366`), the repeat stop (`0x806375`), then `PLAYER_LEAVING_WORLD`; the shutdown's close finds no repeat left (`0x5da5a3`). A logout's `SelfGuid` is gone by then, our object held; an idle cursor fires nothing.
    #[test]
    fn the_game_destroy_stops_the_targeting_cursor_ahead_of_the_player() {
        let spy = concat!(
            "SEEN = {} local f = CreateFrame('Frame') for _, e in ipairs({'UNIT_SPELLCAST_FAILED_QUIET', ",
            "'ACTIONBAR_UPDATE_STATE', 'CURRENT_SPELL_CAST_CHANGED', 'UPDATE_TRADESKILL_RECAST', ",
            "'PLAYER_LEAVING_WORLD', 'TRADE_SKILL_CLOSE', 'PLAYER_LOGOUT'}) do f:RegisterEvent(e) end ",
            "f:SetScript('OnEvent', function(_, e, unit, _, _, count) ",
            "SEEN[#SEEN + 1] = unit and (e .. ':' .. unit .. ':' .. count) or e end)",
        );
        let close = |held: bool, repeat: bool, self_guid: Option<u64>| {
            let mut world = World::new();
            world.insert_resource(State::new(
                benilla_session::char_select::ClientState::InWorld,
            ));
            world.init_resource::<Messages<WorldLeaveSweepMessage>>();
            world.init_resource::<AddOnIdentity>();
            world.init_resource::<LeavingWorldArmed>();
            world.resource_mut::<LeavingWorldArmed>().arm();
            world.init_resource::<super::super::live::UiEvents>();
            world.init_resource::<crate::windows::instance::InstanceState>();
            world.init_resource::<crate::windows::tradeskill::TradeSkillOpen>();
            if repeat {
                world
                    .resource_mut::<crate::windows::tradeskill::TradeSkillOpen>()
                    .list
                    .set_recast(3275, 2);
            }
            world.insert_resource(benilla_session::net::SelfGuid(self_guid));
            world.init_resource::<crate::spell::SpellTargeting>();
            if held {
                let mut targeting = world.resource_mut::<crate::spell::SpellTargeting>();
                targeting.enter(2050, crate::spell::CastCommit::Spell, 0x0002);
                targeting.count_at_commit(3);
            }
            world.spawn((
                benilla_session::net::SelfPlayer,
                benilla_session::net::Guid(7),
                benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::default()),
            ));
            let script = UiScript::new().unwrap();
            script.run(spy).unwrap();
            world.insert_non_send_resource(script);
            crate::game_destroy::destroy_game_head(&mut world);
            close_ui_session(&mut world, ShutdownRoot::GameDestroy);
            let seen = world
                .non_send_resource::<UiScript>()
                .eval::<String>("return table.concat(SEEN, ' ')")
                .unwrap();
            let active = world.resource::<crate::spell::SpellTargeting>().active();
            (seen, active)
        };
        let stop = "UNIT_SPELLCAST_FAILED_QUIET:player:3 ACTIONBAR_UPDATE_STATE CURRENT_SPELL_CAST_CHANGED";
        assert_eq!(
            close(true, true, Some(7)),
            (
                format!(
                    "{stop} UPDATE_TRADESKILL_RECAST PLAYER_LEAVING_WORLD TRADE_SKILL_CLOSE PLAYER_LOGOUT"
                ),
                false
            ),
            "the held cursor's cancel runs ahead of the player's destroy and stops the repeat once"
        );
        assert_eq!(
            close(true, false, None),
            (
                format!("{stop} PLAYER_LEAVING_WORLD TRADE_SKILL_CLOSE PLAYER_LOGOUT"),
                false
            ),
            "a logout's stop finds our player by its object"
        );
        assert_eq!(
            close(false, true, Some(7)),
            (
                "PLAYER_LEAVING_WORLD UPDATE_TRADESKILL_RECAST TRADE_SKILL_CLOSE PLAYER_LOGOUT"
                    .to_string(),
                false
            ),
            "an idle cursor fires nothing, and the close stops the repeat"
        );
    }

    /// The shutdown's player guard (`0x528fb7`): a `/reload` with no active player skips the follow cancel, the regen and the leave, an armed latch kept; with a guid but no object it still leaves (`0x528fd8`); the game's destroy finds no player in the shutdown at all.
    #[test]
    fn a_shutdown_with_no_player_fires_logout_without_leaving_world() {
        let spy = concat!(
            "SEEN = {} local f = CreateFrame('Frame') for _, e in ipairs({'PLAYER_LEAVING_WORLD', ",
            "'PLAYER_LOGOUT', 'AUTOFOLLOW_END'}) do f:RegisterEvent(e) end ",
            "f:SetScript('OnEvent', function(_, e) SEEN[#SEEN + 1] = e end)",
        );
        let close = |root: ShutdownRoot, guid: Option<u64>| {
            let mut world = World::new();
            world.insert_resource(State::new(
                benilla_session::char_select::ClientState::InWorld,
            ));
            world.init_resource::<Messages<WorldLeaveSweepMessage>>();
            world.init_resource::<AddOnIdentity>();
            world.init_resource::<LeavingWorldArmed>();
            world.resource_mut::<LeavingWorldArmed>().arm();
            world.init_resource::<super::super::live::UiEvents>();
            world.insert_resource(benilla_session::net::SelfGuid(guid));
            let mut follow = crate::player::FollowState::default();
            follow.start(42, 0);
            world.insert_resource(follow);
            let script = UiScript::new().unwrap();
            script.run(spy).unwrap();
            world.insert_non_send_resource(script);
            if root == ShutdownRoot::GameDestroy {
                crate::game_destroy::destroy_game_head(&mut world);
            }
            close_ui_session(&mut world, root);
            let seen = world
                .non_send_resource::<UiScript>()
                .eval::<String>("return table.concat(SEEN, ' ')")
                .unwrap();
            (seen, world.resource::<LeavingWorldArmed>().is_armed())
        };
        assert_eq!(
            close(ShutdownRoot::Reload, None),
            ("PLAYER_LOGOUT".to_string(), true),
            "no active player: no leave"
        );
        assert_eq!(
            close(ShutdownRoot::Reload, Some(7)),
            ("PLAYER_LEAVING_WORLD PLAYER_LOGOUT".to_string(), false),
            "a guid with no object: the leave, no follow cancel"
        );
        assert_eq!(
            close(ShutdownRoot::GameDestroy, Some(7)),
            ("PLAYER_LOGOUT".to_string(), true),
            "the game's destroy leaves no active player to the shutdown"
        );
    }

    /// A `ReloadUI()` runs the leave-world sweep (past the armed latch) and then re-enters the
    /// world (`0x52ae84` -> `0x528010`), whose parts re-send the time query (`0x5281db`), only with
    /// the active player set.
    #[test]
    fn a_reload_sweeps_and_reenters_the_world_enter_cascade_once_the_player_exists() {
        let reload = |seated: bool| {
            let mut world = World::new();
            let (tx, rx) = crossbeam_channel::unbounded();
            world.insert_resource(benilla_session::net::NetCommands(tx));
            world.insert_resource(State::new(
                benilla_session::char_select::ClientState::InWorld,
            ));
            world.insert_resource(crate::run_mode::CaptureMode);
            world.init_resource::<Messages<WorldLeaveSweepMessage>>();
            world.init_resource::<LeavingWorldArmed>();
            world.resource_mut::<LeavingWorldArmed>().arm();
            if seated {
                world.spawn(benilla_session::net::SelfPlayer);
                world.insert_resource(benilla_session::net::SelfGuid(Some(7)));
            }
            world.insert_resource(ReloadUiPending(true));
            run_pending_reload(&mut world);
            assert!(!world.resource::<ReloadUiPending>().0, "the reload ran");
            let sweeps = world
                .resource_mut::<Messages<WorldLeaveSweepMessage>>()
                .drain()
                .count();
            let cascades = rx
                .try_iter()
                .filter(|c| matches!(c, benilla_session::net::ClientCommand::QueryTime))
                .count();
            (sweeps, cascades)
        };
        assert_eq!(reload(true), (1, 1), "in the world");
        assert_eq!(
            reload(false).1,
            0,
            "no cascade before our own player's create"
        );
    }

    /// A `ReloadUI` hands the closed currency categories to the VM it builds.
    #[test]
    fn a_reload_keeps_the_closed_currency_categories() {
        use benilla_ui::script::CurrencyTypeView;
        use benilla_ui::script::{CurrencyCatalogView, CurrencyCategoryView, CurrencyHoldings};
        /// The tables and our currencies a trigger's build reads.
        struct Held(CurrencyCatalogView);
        impl benilla_ui::script::LiveState for Held {
            fn unit_flags(&self, _: u64) -> Option<u32> {
                None
            }
            fn unit_health(&self, _: u64) -> Option<u32> {
                None
            }
            fn active_player(&self) -> Option<u64> {
                None
            }
            fn has_control(&self) -> bool {
                true
            }
            fn far_sight(&self) -> bool {
                false
            }
            fn currency_catalog(&self) -> Option<&CurrencyCatalogView> {
                Some(&self.0)
            }
            fn currency_holdings(&self) -> Option<CurrencyHoldings> {
                Some(CurrencyHoldings {
                    known: 1,
                    ..Default::default()
                })
            }
        }
        let mut held = Held(CurrencyCatalogView {
            types: vec![CurrencyTypeView {
                item_id: 29434,
                category_id: 2,
                bit_index: 1,
            }],
            categories: vec![CurrencyCategoryView {
                id: 2,
                flags: 0,
                name: "Dungeon".into(),
            }],
        });
        let expanded = |world: &mut World| {
            world
                .non_send_resource::<UiScript>()
                .eval::<bool>("return select(3, GetCurrencyListInfo(1))")
                .unwrap()
        };
        let mut world = World::new();
        world.insert_resource(State::new(
            benilla_session::char_select::ClientState::InWorld,
        ));
        world.insert_resource(crate::run_mode::CaptureMode);
        world.init_resource::<Messages<WorldLeaveSweepMessage>>();
        world.init_resource::<LeavingWorldArmed>();
        world.insert_non_send_resource(UiScript::new().unwrap());
        // The world entry's build (`0x528299`), then the fold, which rebuilds in its call.
        world
            .non_send_resource_mut::<UiScript>()
            .with_live(&mut held, |s| {
                s.rebuild_currency_list();
                s.run("ExpandCurrencyList(1, 0)")
            })
            .unwrap();
        assert!(!expanded(&mut world), "folded");
        let before = world.non_send_resource::<UiScript>().session();
        world.insert_resource(ReloadUiPending(true));
        run_pending_reload(&mut world);
        assert_ne!(
            world.non_send_resource::<UiScript>().session(),
            before,
            "a new VM"
        );
        assert!(
            !expanded(&mut world),
            "the list and its fold outlive the reload, as the list lives outside the Lua state"
        );
    }

    /// The IO thread's roster policy follows the VM that came up: the screen asks only when the
    /// stock glue VM stands, so a boot VM leaves the park to fetch the roster.
    #[test]
    fn the_roster_policy_follows_the_vm_that_stands() {
        use std::sync::atomic::Ordering;
        let mut world = World::new();
        let policy = benilla_session::net::RosterPolicy(Default::default());
        world.insert_resource(policy.clone());
        world.insert_resource(State::new(benilla_session::char_select::ClientState::Login));
        setup_script(&mut world);
        // The stock policy needs the stock files to have loaded: no install, no screen.
        let up = benilla_formats::wow_data().is_some();
        assert_eq!(policy.0.load(Ordering::SeqCst), up);
    }

    /// The glue load measures inside its `OnLoad`s, as `GetStringWidth` does: the stock
    /// size-to-text buttons come out their label's width plus 50 (`CharacterCreate.xml:594`,
    /// `:677`), not 50.
    #[test]
    fn the_glue_load_sizes_its_buttons_to_their_text() {
        let _ = benilla_formats::wow_data_or_skip!();
        let Some(atlas) = crate::ui_host::text::UiFontAtlas::for_test(1.0) else {
            return;
        };
        let mut world = World::new();
        world.insert_resource(State::new(benilla_session::char_select::ClientState::Login));
        world.insert_resource(atlas);
        world.spawn((Window::default(), bevy::window::PrimaryWindow));
        setup_script(&mut world);
        let script = world.non_send_resource::<UiScript>();
        for button in ["CharCreateRandomizeButton", "CharacterCreateRandomName"] {
            let (w, text_w) = script
                .eval::<(f32, f32)>(&format!(
                    "return {button}:GetWidth(), {button}:GetTextWidth()"
                ))
                .unwrap();
            assert!(text_w > 30.0, "{button}'s label measured at load: {text_w}");
            assert!(
                (w - (text_w + 50.0)).abs() < 1e-3,
                "{button} is its label plus 50: {w} against {text_w}"
            );
        }
    }

    /// Under the stock glue screens the world holds the glue VM where it holds a boot VM, at
    /// startup on the login screen and back from the world on the screen the exit enters; a
    /// `ReloadUI()` never builds the glue.
    #[test]
    fn the_stock_glue_stands_where_the_boot_vm_does() {
        use benilla_session::char_select::ClientState;
        use benilla_ui::script::VmKind;
        let shown = |world: &World, frame: &str| {
            benilla_formats::wow_data().is_none()
                || world
                    .non_send_resource::<UiScript>()
                    .eval::<bool>(&format!("return {frame}:IsShown() == 1"))
                    .unwrap()
        };
        let mut world = World::new();
        world.insert_resource(State::new(ClientState::Login));
        setup_script(&mut world);
        assert_eq!(
            world.non_send_resource::<UiScript>().vm_kind(),
            VmKind::Glue
        );
        assert!(shown(&world, "AccountLogin"), "the boot screen is login");

        world.insert_resource(State::new(ClientState::InWorld));
        world.init_resource::<PendingEntryUiLoad>();
        crate::game_destroy::destroy_game(&mut world, crate::game_destroy::GameEnd::Logout);
        assert_eq!(
            world.non_send_resource::<UiScript>().vm_kind(),
            VmKind::Glue
        );
        assert!(
            shown(&world, "CharacterSelect"),
            "a logout puts the character screen up"
        );

        world.insert_resource(State::new(ClientState::InWorld));
        world.insert_resource(crate::run_mode::CaptureMode);
        world.insert_resource(ReloadUiPending(true));
        run_pending_reload(&mut world);
        assert_eq!(
            world.non_send_resource::<UiScript>().vm_kind(),
            VmKind::InGame,
            "the reload's VM is a boot VM, never the glue's"
        );
    }

    /// The reference re-makes its Lua state inside the UI init.
    #[test]
    fn the_world_entry_builds_its_own_vm_rather_than_adopting_the_glue_phases() {
        let mut world = World::new();
        let glue = UiScript::new().unwrap();
        let glue_session = glue.session();
        world.insert_non_send_resource(glue);

        mint_entry_vm(&mut world);

        let entry = world
            .get_non_send_resource::<UiScript>()
            .expect("the entry load has a VM to run on");
        assert_ne!(
            entry.session(),
            glue_session,
            "the entry VM is a new session — every VmMemo resets here, so a one-shot spent \
             against the frameless glue VM is spent again against the one that has an interface"
        );
    }

    #[test]
    fn auction_categories_are_available_to_addon_files_before_update() {
        let data = benilla_formats::wow_data_or_skip!();
        let mut chain = benilla_formats::open_chain(&data).unwrap();
        let mut world = World::new();
        world.insert_resource(crate::windows::items::ItemClasses(
            benilla_formats::load_item_classes(&mut chain).unwrap(),
        ));
        world.insert_resource(crate::windows::items::ItemSubClasses(
            benilla_formats::load_item_sub_classes(&mut chain).unwrap(),
        ));
        let _files = super::super::reference_ui::fixture::lay(&[
            (super::super::reference_ui::TOC, Some(b"BagProbe.lua\n")),
            (
                r"Interface\FrameXML\BagProbe.lua",
                Some(br#"
                    assert(select('#', GetAuctionItemClasses()) == 12)
                    local search = string.format('t:%s|%s', select(12, GetAuctionItemClasses()), 'quest')
                    assert(type(search) == 'string')
                    BagProbeLoaded = true
                "#),
            ),
        ]);
        for _ in 0..2 {
            mint_entry_vm(&mut world);
            let s = world.non_send_resource::<UiScript>();
            let failures = super::super::manifest::load_core(s);
            assert!(
                s.eval::<bool>("return BagProbeLoaded == true").unwrap(),
                "{failures:?}"
            );
        }
    }

    /// `GetPlayerFacing` reads what the camera follows at the call (`0x60a490`), at file scope of
    /// each entry load too, never a dying VM's value.
    #[test]
    fn player_facing_reads_the_player_at_file_scope_on_entry_and_reload() {
        let _files = super::super::reference_ui::fixture::lay(&[
            (super::super::reference_ui::TOC, Some(b"FacingProbe.lua\n")),
            (
                r"Interface\FrameXML\FacingProbe.lua",
                Some(b"FacingAtLoad = GetPlayerFacing(); RotationAtLoad = -GetPlayerFacing()"),
            ),
        ]);
        let mut world = World::new();
        world.init_resource::<crate::player::Player>();
        for facing in [1.25, -0.5] {
            let mut player = world.resource_mut::<crate::player::Player>();
            let old = player.facing();
            player.turn_aim(facing - old);
            mint_entry_vm(&mut world);
            let failures = super::super::safe_world::lend(&mut world, |s| {
                super::super::manifest::load_core(s)
            })
            .unwrap();
            let script = world.remove_non_send_resource::<UiScript>().unwrap();
            let heading = facing.rem_euclid(std::f32::consts::TAU);
            assert_eq!(
                script.eval::<f32>("return FacingAtLoad").unwrap(),
                heading,
                "{failures:?}"
            );
            assert_eq!(
                script.eval::<f32>("return RotationAtLoad").unwrap(),
                -heading
            );
            drop(script);
        }
    }

    #[test]
    fn spell_info_is_available_to_files_on_each_new_entry_vm_before_update() {
        use benilla_formats::{SpellCatalog, SpellDisplay};

        let _files = super::super::reference_ui::fixture::lay(&[
            (
                super::super::reference_ui::TOC,
                Some(b"SpellInfoProbe.lua\n"),
            ),
            (
                r"Interface\FrameXML\SpellInfoProbe.lua",
                Some(
                    br#"
                    local effects = {}
                    for _, id in ipairs({51306, 32606, 2366}) do
                        local name = GetSpellInfo(id)
                        assert(name == "Spell " .. id)
                        effects[GetSpellInfo(id)] = {token = "eng", noclog = true}
                    end
                    assert(effects["Spell 51306"].noclog)
                    assert(select('#', GetSpellInfo(999999)) == 0)
                    SpellInfoProbeLoaded = true
                    "#,
                ),
            ),
        ]);
        let mut world = World::new();
        let mut spells = crate::windows::action::Spells::empty_for_tests();
        spells.catalog = SpellCatalog::from_displays(
            [51306, 32606, 2366]
                .into_iter()
                .map(|id| {
                    (
                        id,
                        SpellDisplay {
                            id,
                            name: format!("Spell {id}"),
                            ..Default::default()
                        },
                    )
                })
                .collect(),
        );
        world.insert_resource(spells);
        let mut previous = None;
        for _ in 0..2 {
            mint_entry_vm(&mut world);
            let script = world.non_send_resource::<UiScript>();
            assert_ne!(previous, Some(script.session()));
            previous = Some(script.session());
            let failures = super::super::manifest::load_core(script);
            assert!(
                script
                    .eval::<bool>("return SpellInfoProbeLoaded == true")
                    .unwrap(),
                "{failures:?}"
            );
        }
    }

    /// A one-shot fired at the frameless glue VM reaches nobody (the reference's drops an event
    /// with no listener), so the entry VM must be told again.
    #[test]
    fn a_one_shot_spent_against_the_character_screens_vm_is_spent_again_after_the_entry() {
        let mut world = World::new();
        world.insert_non_send_resource(UiScript::new().expect("a glue VM"));
        let mut told: super::super::VmMemo<bool> = Default::default();

        assert!(
            told.claim(world.non_send_resource::<UiScript>()),
            "the window: a feed fires its login one-shot at the frameless character-screen VM"
        );
        assert!(
            !told.claim(world.non_send_resource::<UiScript>()),
            "and the memo has it as told — which is correct for THAT VM"
        );

        mint_entry_vm(&mut world);

        assert!(
            told.claim(world.non_send_resource::<UiScript>()),
            "the VM the in-game UI loads onto has never been told, so the feed tells it again — \
             no run condition, no ordering edge, and nothing the feed had to know about"
        );
    }

    /// The reference's `GetTime` is `GetTickCount` × 0.001 and never restarts; stock
    /// `CooldownFrame_SetTimer` hides a cooldown whose start is not above 0.
    #[test]
    fn a_rebuilt_vm_inherits_the_running_gettime_clock() {
        use std::time::{Duration, Instant};

        let mut world = World::new();
        world.init_resource::<UiClock>();
        // The process has been up 90 s, on `Time<Real>` and on the dying VM alike.
        let startup = Instant::now() - Duration::from_secs(90);
        let mut time = Time::<bevy::time::Real>::new(startup);
        // `Time<Real>` measures `elapsed` from its first update, not from `startup`.
        time.update_with_instant(startup);
        time.update_with_instant(startup + Duration::from_secs(90));
        world.insert_resource(time);
        let mut dying = UiScript::new().unwrap();
        dying.set_now(90.0);
        world.insert_non_send_resource(dying);
        // No in-game UI was loaded, so the shutdown tail and its file writes are skipped.
        world.init_resource::<PendingEntryUiLoad>();

        crate::game_destroy::destroy_game(&mut world, crate::game_destroy::GameEnd::Logout);

        let vm = world
            .get_non_send_resource::<UiScript>()
            .expect("the session end installs a fresh boot VM");
        assert_eq!(
            vm.now(),
            90.0,
            "the new VM's GetTime clock restarted at {} instead of the process's 90 s",
            vm.now()
        );
        // The conversion pair moved too: a 10-minute cooldown armed 30 s before the rebuild keeps
        // its real start.
        let clock = world.resource::<UiClock>();
        let armed = crate::spell::cooldowns::CooldownInfo {
            start: startup + Duration::from_secs(60),
            remaining_ms: 570_000,
            duration_ms: 600_000,
            enabled: true,
        };
        let triple = armed
            .ui_triple(
                world
                    .resource::<Time<bevy::time::Real>>()
                    .last_update()
                    .expect("updated"),
                clock.ui_now,
            )
            .expect("a running cooldown pushes a triple");
        assert_eq!(
            triple,
            (60_000, 600_000, true),
            "a cooldown armed before the rebuild derived start {} ms; stock Cooldown.lua hides \
             anything but `start > 0`",
            triple.0
        );
    }

    #[test]
    fn glue_resume_moves_loose_blizzard_interface_folders_to_dot_old() {
        let tmp = std::env::temp_dir().join(format!("benilla-old-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let iface = tmp.join("Interface");
        let addons = iface.join("AddOns");
        std::fs::create_dir_all(iface.join("GlueXML")).unwrap();
        std::fs::write(iface.join("GlueXML/glue.lua"), "new").unwrap();
        std::fs::create_dir_all(iface.join("GlueXML.old")).unwrap();
        std::fs::write(iface.join("GlueXML.old/stale.lua"), "stale").unwrap();
        std::fs::create_dir_all(iface.join("FrameXML")).unwrap();
        std::fs::create_dir_all(addons.join("Blizzard_Test")).unwrap();
        std::fs::write(addons.join("Blizzard_Test/Blizzard_Test.toc"), "").unwrap();
        std::fs::create_dir_all(addons.join("Blizzard_NoToc")).unwrap();
        std::fs::create_dir_all(addons.join("ThirdParty")).unwrap();
        std::fs::write(addons.join("ThirdParty/ThirdParty.toc"), "").unwrap();

        super::relocate_loose_blizzard_interface_under(&iface);

        assert!(!iface.join("GlueXML").exists());
        assert_eq!(
            std::fs::read_to_string(iface.join("GlueXML.old/glue.lua")).unwrap(),
            "new"
        );
        assert!(!iface.join("GlueXML.old/stale.lua").exists());
        assert!(!iface.join("FrameXML").exists());
        assert!(iface.join("FrameXML.old").is_dir());
        assert!(!addons.join("Blizzard_Test").exists());
        assert!(addons.join("Blizzard_Test.old/Blizzard_Test.toc").is_file());
        assert!(addons.join("Blizzard_NoToc").is_dir());
        assert!(addons.join("ThirdParty/ThirdParty.toc").is_file());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The loose-file index is dropped after a move that moved a folder, and kept after one that
    /// found none (`0x5f4e1f`, `0x5f4e27`).
    #[test]
    fn a_move_that_moved_a_folder_drops_the_loose_file_index() {
        let tmp = std::env::temp_dir().join(format!("benilla-old-index-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let iface = tmp.join("Interface");
        std::fs::create_dir_all(tmp.join("Data")).unwrap();
        std::fs::create_dir_all(iface.join("AddOns/Mine")).unwrap();
        let _g = crate::host::loose_files::lay(crate::host::loose_files::install_roots(
            &tmp,
            &tmp.join("Data"),
            None,
            true,
        ));
        let _ = crate::host::loose_files::read("x");
        super::relocate_loose_blizzard_interface_under(&iface);
        assert!(crate::host::loose_files::is_built(), "nothing moved");
        std::fs::create_dir_all(iface.join("FrameXML")).unwrap();
        super::relocate_loose_blizzard_interface_under(&iface);
        assert!(!crate::host::loose_files::is_built(), "FrameXML moved");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Only a drop-in moves the loose folders: a dev or player build's `benilla-config/Interface`
    /// keeps whatever a developer extracted there.
    #[test]
    fn only_a_drop_in_moves_loose_blizzard_interface_folders() {
        use crate::host::local_state::test_env::{EnvGuard, ENV_LOCK};
        let _l = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tmp = std::env::temp_dir().join(format!("benilla-old-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let home = tmp.join("benilla-config");
        let install = tmp.join("install");
        std::fs::create_dir_all(home.join("Interface/FrameXML")).unwrap();
        std::fs::create_dir_all(install.join("Interface/FrameXML")).unwrap();
        let _c = EnvGuard::unset("WOW_CAPTURE");
        let _h = EnvGuard::set("BENILLA_HOME", home.to_str().unwrap());

        let _d = EnvGuard::unset("BENILLA_TEST_DROP_IN");
        super::relocate_loose_blizzard_interface();
        assert!(home.join("Interface/FrameXML").is_dir());
        assert!(!home.join("Interface/FrameXML.old").exists());

        let _d = EnvGuard::set("BENILLA_TEST_DROP_IN", install.to_str().unwrap());
        super::relocate_loose_blizzard_interface();
        assert!(install.join("Interface/FrameXML.old").is_dir());
        assert!(!install.join("Interface/FrameXML").exists());
        assert!(home.join("Interface/FrameXML").is_dir());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
