//! World entry and exit through [`crate::frames::lifecycle::load_ingame_ui_on_world_entry`] and
//! [`crate::game_destroy::destroy_game`]: each login runs addon file scope in a fresh VM, and each exit root
//! writes what the session owes. Each test writes its probe addon into a hermetic `BENILLA_HOME`.

use bevy::prelude::*;

use crate::runtime::local_state::test_env::{EnvGuard, ENV_LOCK};
use benilla_session::char_select::Roster;

/// The corpus idiom: the character's name read once at file scope. `SwitchProbeLoads` counts
/// file-scope runs within one VM, so a fresh VM reads 1 and a load stacked on the same state 2.
const PROBE_LUA: &str = "\
local currentPlayer = UnitName(\"player\")
SwitchProbeFileScope = currentPlayer
SwitchProbeLoads = (SwitchProbeLoads or 0) + 1
SwitchProbeDB = { who = currentPlayer }
";

/// Declares `SwitchProbeDB` saved per character, so the shutdown writes a real file.
const PROBE_TOC: &str = "\
## Interface: 30300
## SavedVariablesPerCharacter: SwitchProbeDB
SwitchProbe.lua
";

/// A roster with a pending pick named `name`, the state
/// [`crate::frames::lifecycle::seat_from_roster`] reads.
fn roster_named(name: &str, guid: u64) -> Roster {
    let row = benilla_protocol::Character {
        guid,
        name: name.into(),
        race: 1,  // Human → Alliance
        class: 1, // Warrior
        gender: 0,
        level: 60,
        skin: 0,
        face: 0,
        hair_style: 0,
        hair_color: 0,
        facial_hair: 0,
        zone: 0,
        map: 0,
        position: benilla_protocol::wire::Vector3d {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        },
        flags: 0,
        customize_flags: 0,
        first_login: 0,
        equipment: [benilla_protocol::CharEnumItem::default(); 19],
        bags: [benilla_protocol::CharEnumItem::default(); 4],
        pet_display_id: 0,
        pet_level: 0,
        pet_family: 0,
    };
    Roster::with_pending_pick(vec![row], guid)
}

/// A hermetic state folder holding the probe addon, and the guards that point the client at it;
/// every guard must outlive the world.
fn hermetic_probe(tag: &str) -> (std::path::PathBuf, EnvGuard, EnvGuard) {
    hermetic_addon(tag, "SwitchProbe", PROBE_TOC, PROBE_LUA)
}

/// [`hermetic_probe`] for any one-file addon.
fn hermetic_addon(
    tag: &str,
    name: &str,
    toc: &str,
    lua: &str,
) -> (std::path::PathBuf, EnvGuard, EnvGuard) {
    // The pid keeps concurrent test binaries out of each other's tree.
    let tmp =
        std::env::temp_dir().join(format!("benilla-world-entry-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let home = tmp.join("benilla-config");
    let dir = home.join("Interface/AddOns").join(name);
    std::fs::create_dir_all(&dir).expect("probe addon dir");
    std::fs::write(dir.join(format!("{name}.toc")), toc).expect("probe toc");
    std::fs::write(dir.join(format!("{name}.lua")), lua).expect("probe lua");
    let capture = EnvGuard::unset("WOW_CAPTURE");
    let benilla_home = EnvGuard::set("BENILLA_HOME", home.to_str().expect("utf-8 temp path"));
    (tmp, capture, benilla_home)
}

/// The world after `Startup` ([`crate::frames::lifecycle::setup_script`]): the stock glue VM, or a
/// boot VM with no install.
fn booted_world() -> World {
    let mut world = World::new();
    world.init_resource::<crate::runtime::cvars::Cvars>();
    world.init_resource::<crate::runtime::account_data::AccountData>();
    world.init_resource::<crate::ui_host::layout::LayoutFile>();
    world.init_resource::<crate::frames::lifecycle::AddOnIdentity>();
    world.init_resource::<crate::frames::minimap::MinimapZoom>();
    world.init_resource::<crate::frames::lifecycle::ReloadUiPending>();
    crate::frames::lifecycle::setup_script(&mut world);
    world
}

/// Queue and run a `ReloadUI()` as the app does; [`crate::frames::lifecycle::run_pending_reload`]
/// checks the client state, so the caller gives it.
fn reload(world: &mut World, state: benilla_session::char_select::ClientState) {
    world.insert_resource(State::new(state));
    world
        .resource_mut::<crate::frames::lifecycle::ReloadUiPending>()
        .0 = true;
    crate::frames::lifecycle::run_pending_reload(world);
}

/// The test account the harness logs in on.
const ACCOUNT: &str = crate::runtime::local_state::TEST_ACCOUNT;

/// One login as the app drives it: the roster carries the pick, the account data opens and hears
/// the server's times (sync off), and the world-entry edge runs, whose UI init restores the placed
/// frames.
fn log_in_as(world: &mut World, name: &str, guid: u64) {
    world.insert_resource(roster_named(name, guid));
    {
        let mut data = world.resource_mut::<crate::runtime::account_data::AccountData>();
        data.initialize(true, crate::runtime::local_state::account_dir(ACCOUNT));
        data.initialize(
            false,
            crate::runtime::local_state::character_dir(ACCOUNT, "Realm", name),
        );
        let times = benilla_protocol::messages::AccountDataTimes {
            server_time: 1,
            flag: 1,
            mask: 0xff,
            times: [Some(0); 8],
        };
        data.on_times(&times, &|_: &crate::runtime::account_data::SlotDef| false);
    }
    crate::frames::lifecycle::load_ingame_ui_on_world_entry(world);
}

/// One logout as its handler drives it: the game's destroy, the glue back up behind it.
fn log_out(world: &mut World) {
    crate::game_destroy::destroy_game(world, crate::game_destroy::GameEnd::Logout);
}

/// What the probe addon captured at file scope this session.
fn probe_saw(world: &World) -> Option<String> {
    world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .and_then(|s| s.eval::<Option<String>>("SwitchProbeFileScope").ok())
        .flatten()
}

/// Is the named frame present in the live VM?
fn frame_exists(world: &World, name: &str) -> bool {
    world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .and_then(|s| s.eval::<bool>(&format!("return {name} ~= nil")).ok())
        .unwrap_or(false)
}

/// How many times the probe's file scope ran in the live VM.
fn probe_loads(world: &World) -> u32 {
    world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .and_then(|s| s.eval::<Option<u32>>("SwitchProbeLoads").ok())
        .flatten()
        .unwrap_or(0)
}

/// The second login's addon file scope runs in a fresh VM.
#[test]
fn the_second_login_runs_addon_file_scope_under_the_second_character() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("switch");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    assert_eq!(
        probe_saw(&world).as_deref(),
        Some("Onehunter"),
        "the first login's addon file scope reads the first character"
    );

    log_out(&mut world);
    log_in_as(&mut world, "Onewarrior", 2);

    assert_eq!(
        probe_saw(&world).as_deref(),
        Some("Onewarrior"),
        "the second login's addon file scope must read the SECOND character — this is the \
         \"always Onewarrior\" bug, from the other side"
    );
    assert_eq!(
        probe_loads(&world),
        1,
        "the second session is a FRESH VM, not the first one loaded twice — a second load stacked \
         onto the live state would count 2 and would have two of every frame"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Saved variables are written under the identity of the character logged in.
#[test]
fn the_addon_identity_follows_the_character() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("identity");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    let first = world
        .resource::<crate::frames::lifecycle::AddOnIdentity>()
        .0
        .clone();
    log_out(&mut world);
    log_in_as(&mut world, "Onewarrior", 2);
    let second = world
        .resource::<crate::frames::lifecycle::AddOnIdentity>()
        .0
        .clone();

    assert_ne!(
        first, second,
        "the enable-state / saved-variables identity is re-resolved per login"
    );
    assert_eq!(
        second.as_ref().map(|(_, c)| c.as_str()),
        Some("Onewarrior"),
        "and it names the character actually logged in"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A quit after a logout runs no UI shutdown and writes nothing: the game's destroy skips it with no
/// game up (`0x406516`-`0x40651c`).
#[test]
fn quitting_from_the_character_screen_does_not_blank_the_session_it_wrote() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("quit");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    log_out(&mut world);

    let saved = crate::runtime::local_state::addon_saved_character_dir("Realm", "Onehunter")
        .expect("a hermetic home resolves the per-character saved dir")
        .join("SwitchProbe.lua");
    let after_logout = std::fs::read_to_string(&saved).expect("the logout wrote the addon's file");
    assert!(
        after_logout.contains("Onehunter"),
        "…and wrote the character it belonged to: {after_logout}"
    );

    // Quit from the character screen, against the VM the logout left.
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::CharSelect,
    ));
    world.init_resource::<crate::frames::lifecycle::LeavingWorldArmed>();
    world.init_resource::<Messages<crate::frames::lifecycle::WorldLeaveSweepMessage>>();
    world.init_resource::<Messages<AppExit>>();
    world
        .non_send_resource::<benilla_ui::script::UiScript>()
        .run(
            "SeenLogout = 0 local f = CreateFrame('Frame') f:RegisterEvent('PLAYER_LOGOUT') \
             f:SetScript('OnEvent', function() SeenLogout = SeenLogout + 1 end)",
        )
        .expect("the probe frame registers");
    world.write_message(AppExit::Success);
    crate::frames::lifecycle::shutdown_on_exit(&mut world);
    assert_eq!(
        world
            .non_send_resource::<benilla_ui::script::UiScript>()
            .eval::<i64>("return SeenLogout")
            .unwrap(),
        0,
        "no game UI up: no PLAYER_LOGOUT"
    );

    assert_eq!(
        std::fs::read_to_string(&saved).ok().as_deref(),
        Some(after_logout.as_str()),
        "the quit pass wrote nothing — the session's file is byte-identical"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The tracked achievements save only in the in-game UI's shutdown (`0x528f00` -> `0x529071`): a
/// quit from the character screen leaves the VM's `trackedAchievements` alone, a quit in the world
/// writes the held list.
#[test]
fn only_a_quit_from_the_world_saves_the_tracked_achievements() {
    use benilla_session::char_select::ClientState;
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("tracked");
    let mut world = World::new();
    world.init_resource::<crate::frames::lifecycle::AddOnIdentity>();
    world.init_resource::<crate::frames::lifecycle::LeavingWorldArmed>();
    world.init_resource::<Messages<crate::frames::lifecycle::WorldLeaveSweepMessage>>();
    world.init_resource::<Messages<AppExit>>();
    let mut book = crate::frames::achievement::PlayerAchievements::default();
    book.0.add_tracked(6);
    world.insert_resource(book);
    let script = benilla_ui::script::UiScript::new().expect("a VM");
    script.register_cvars([("trackedAchievements", "kept")]);
    world.insert_non_send_resource(script);
    let saved = benilla_ui::script::encode_tracked(&[6]);
    for (state, want) in [
        (ClientState::CharSelect, "kept"),
        (ClientState::InWorld, saved.as_str()),
    ] {
        world.insert_resource(State::new(state));
        world.write_message(AppExit::Success);
        crate::frames::lifecycle::shutdown_on_exit(&mut world);
        assert_eq!(
            world
                .non_send_resource::<benilla_ui::script::UiScript>()
                .cvar("trackedAchievements")
                .as_deref(),
            Some(want),
            "{state:?}"
        );
    }

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The latch that makes a `/logout` fire `PLAYER_LEAVING_WORLD`, armed by the entry load as the reference's world-enter cascade arms it, and spent by the game destroy's destroy of our player (`0x406601` -> `0x6e50da`).
#[test]
fn the_login_arms_the_world_latch_and_the_logout_spends_it() {
    use bevy::ecs::system::RunSystemOnce;
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("latch");
    let mut world = booted_world();
    // `booted_world` is not the whole `UiScriptPlugin`, so the latch is declared here.
    world.init_resource::<crate::frames::lifecycle::LeavingWorldArmed>();

    assert!(
        !world
            .resource::<crate::frames::lifecycle::LeavingWorldArmed>()
            .is_armed(),
        "the character screen is not a world — nothing has armed the latch yet"
    );

    log_in_as(&mut world, "Onehunter", 1);
    assert!(
        !world
            .resource::<crate::frames::lifecycle::LeavingWorldArmed>()
            .is_armed(),
        "a fresh login's UI init has no active player, so it skips the world-enter (`0x52ae82`)"
    );

    world.spawn((
        benilla_session::net::SelfPlayer,
        benilla_session::net::ObjectStore(benilla_protocol::ObjectFields::default()),
    ));
    world
        .run_system_once(crate::frames::lifecycle::arm_leaving_world_on_self_create)
        .expect("the create's arm ran");
    assert!(
        world
            .resource::<crate::frames::lifecycle::LeavingWorldArmed>()
            .is_armed(),
        "the player's create arms the latch, or no logout ever fires PLAYER_LEAVING_WORLD"
    );
    log_out(&mut world);
    assert!(
        !world
            .resource::<crate::frames::lifecycle::LeavingWorldArmed>()
            .is_armed(),
        "the shutdown tail must SPEND it — an unspent latch lets the following quit fire again"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The game UI's init flags `realmList`, `realmName` and `scriptMemory` read-only for the world
/// session and the game shutdown clears them: an in-game `SetCVar` of one raises, through a reload
/// too, and the character screen's does not.
#[test]
fn the_realm_cvars_are_read_only_to_lua_only_in_the_world() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("readonly");
    let mut world = booted_world();
    world.init_resource::<crate::frames::lifecycle::LeavingWorldArmed>();
    // The client lends the `World` into every call, so the write reaches the host inside it.
    let set = |world: &mut World, chunk: &str| {
        super::safe_world::lend(world, |s| {
            // A bare test world has no registry to seed the VM from.
            s.register_cvars(crate::runtime::cvars::registered_pairs());
            s.run(chunk).map_err(|e| e.to_string())
        })
        .expect("the VM")
    };

    assert_eq!(
        set(&mut world, "SetCVar(\"realmList\", \"glue.example.org\")"),
        Ok(()),
        "the character screen's VM may write it"
    );

    log_in_as(&mut world, "Onehunter", 1);
    for name in ["realmList", "realmName"] {
        let err = set(&mut world, &format!("SetCVar({name:?}, \"x\")")).expect_err(name);
        assert!(err.contains(&format!("\"{name}\" is read-only")), "{err}");
    }
    assert_eq!(set(&mut world, "SetCVar(\"MusicVolume\", 0.5)"), Ok(()));

    reload(
        &mut world,
        benilla_session::char_select::ClientState::InWorld,
    );
    assert!(
        set(&mut world, "SetCVar(\"realmList\", \"x\")").is_err(),
        "a reload keeps the flag, as the reference's rows keep theirs"
    );

    log_out(&mut world);
    assert_eq!(set(&mut world, "SetCVar(\"realmList\", \"x\")"), Ok(()));

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The character screen is native: the old session's frame tree must not survive behind it.
#[test]
fn logging_out_leaves_no_in_game_frames_behind() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("teardown");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    assert!(
        probe_saw(&world).is_some(),
        "the session under test actually loaded"
    );

    log_out(&mut world);

    assert_eq!(
        probe_saw(&world),
        None,
        "the session's Lua state is gone at the character screen"
    );
    assert!(
        !frame_exists(&world, "PlayerFrame"),
        "and so is the in-game frame tree — a leftover tree once drew 193 quads' worth \
         behind the glue screen's opaque node"
    );
    assert!(
        world
            .get_non_send_resource::<benilla_ui::script::UiScript>()
            .is_some(),
        "a boot VM stays, for the feeds that resolve lines outside the world"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

// ───────────────────────────────── ReloadUI ─────────────────────────────────

/// `ReloadUI()` is the reference's teardown and rebuild pair: the logout and login edges, run
/// without leaving the world.
#[test]
fn reload_ui_is_a_fresh_login_in_place() {
    benilla_formats::wow_data_or_skip!();
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("reload");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    let first_session = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("in-world VM")
        .session();

    reload(
        &mut world,
        benilla_session::char_select::ClientState::InWorld,
    );

    assert_eq!(
        probe_saw(&world).as_deref(),
        Some("Onehunter"),
        "the reloaded session ran the addon's file scope again, under the same character"
    );
    assert_eq!(
        probe_loads(&world),
        1,
        "…in a FRESH VM — a reload stacked onto the live state would count 2"
    );
    assert_ne!(
        world
            .get_non_send_resource::<benilla_ui::script::UiScript>()
            .expect("in-world VM")
            .session(),
        first_session,
        "the VM identity changed, so every VmMemo about the old session expires"
    );
    assert!(
        frame_exists(&world, "PlayerFrame"),
        "and the in-game UI is back up"
    );
    assert!(
        !world
            .resource::<crate::frames::lifecycle::ReloadUiPending>()
            .0,
        "the request was consumed"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// `DisableAddOn` only marks the live registry; the reload's shutdown tail writes `AddOns.txt`
/// (the reference's last write before the state dies) and the rebuild reads it back.
#[test]
fn a_disable_staged_in_the_session_applies_at_the_reload() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("disable");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    assert!(
        probe_saw(&world).is_some(),
        "the probe loaded to begin with"
    );
    world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("in-world VM")
        .run("DisableAddOn('SwitchProbe')")
        .expect("DisableAddOn");
    assert!(
        probe_saw(&world).is_some(),
        "disabling alone changes nothing in the live session — there is no unload"
    );

    reload(
        &mut world,
        benilla_session::char_select::ClientState::InWorld,
    );

    assert_eq!(
        probe_saw(&world),
        None,
        "after the reload the disabled addon's file scope never ran"
    );
    let enable_file = super::addons::enable_state_path(Some(&("Realm".into(), "Onehunter".into())))
        .expect("hermetic enable path");
    let text = std::fs::read_to_string(&enable_file).expect("the teardown wrote AddOns.txt");
    assert!(
        text.contains("SwitchProbe: disabled"),
        "…because the choice reached disk on the way down: {text}"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The teardown writes saved variables after `PLAYER_LOGOUT`, and the rebuild restores them after
/// file scope, so the saved value wins (the reference's addon-load order).
#[test]
fn saved_variables_round_trip_through_a_reload() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("saved");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("in-world VM")
        .run("SwitchProbeDB.mark = 41")
        .expect("mutate the saved table");

    reload(
        &mut world,
        benilla_session::char_select::ClientState::InWorld,
    );

    let mark = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("in-world VM")
        .eval::<Option<u32>>("return SwitchProbeDB and SwitchProbeDB.mark")
        .expect("read back")
        .unwrap_or(0);
    assert_eq!(
        mark, 41,
        "the reload wrote the table down and the rebuild restored it OVER the file-scope default"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Dropped, not deferred: the reference's gate refuses a reload at the glue.
#[test]
fn reload_outside_the_world_is_dropped() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("glue-reload");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    log_out(&mut world);

    reload(
        &mut world,
        benilla_session::char_select::ClientState::CharSelect,
    );

    assert_eq!(
        probe_saw(&world),
        None,
        "no addon loaded — the request was dropped, not run against the glue"
    );
    assert!(
        !frame_exists(&world, "PlayerFrame"),
        "and no in-game UI appeared behind the character screen"
    );
    assert!(
        !world
            .resource::<crate::frames::lifecycle::ReloadUiPending>()
            .0,
        "the stale request is consumed, so it cannot fire on the NEXT login's first frame"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A file-scope raise drops only its addon, and the error reaches the stock `ScriptErrors` dialog.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn an_addon_error_while_entering_world_reports_on_screen_and_the_sibling_loads() {
    benilla_formats::wow_data_or_skip!();
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("addon-error");
    // A second addon, first alphabetically, that dies at file scope.
    let dir = tmp.join("benilla-config/AddOns/AaBroken");
    std::fs::create_dir_all(&dir).expect("broken addon dir");
    std::fs::write(dir.join("AaBroken.toc"), "## Interface: 30300\nboom.lua\n").expect("toc");
    std::fs::write(dir.join("boom.lua"), "error('file-scope boom')\n").expect("lua");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    assert_eq!(
        probe_saw(&world).as_deref(),
        Some("Onehunter"),
        "the addon AFTER the broken one still loads — a neighbour's error drops only itself"
    );

    // The app's per-frame drain runs the dispatch; the test runs the same call.
    let mut script = world
        .remove_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("VM");
    script.dispatch_script_errors_to_handler();
    assert!(
        script
            .eval::<bool>("return ScriptErrors:IsVisible()")
            .expect("ScriptErrors exists — BasicControls loaded"),
        "the ScriptErrors dialog is on screen — `seterrorhandler(_ERRORMESSAGE)` is installed \
         and the engine dispatched the caught error to it"
    );
    let shown: String = script
        .eval::<Option<String>>("return ScriptErrors_Message:GetText()")
        .expect("eval")
        .unwrap_or_default();
    assert!(
        shown.contains("file-scope boom"),
        "the dialog names the actual error, got: {shown:?}"
    );
    drop(script);
    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The load's instruction budget fails the looping addon; the test finishing is the claim.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn a_looping_addon_cannot_freeze_world_entry() {
    benilla_formats::wow_data_or_skip!();
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("addon-loop");
    let dir = tmp.join("benilla-config/AddOns/AaSpin");
    std::fs::create_dir_all(&dir).expect("spin addon dir");
    std::fs::write(dir.join("AaSpin.toc"), "## Interface: 30300\nspin.lua\n").expect("toc");
    std::fs::write(dir.join("spin.lua"), "while true do end\n").expect("lua");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);

    assert_eq!(
        probe_saw(&world).as_deref(),
        Some("Onehunter"),
        "the addon after the spinner still loads — the budget failed one addon, not the entry"
    );
    // The budget raise reaches the handler queue, so the dialog names the loop.
    let mut script = world
        .remove_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("VM");
    script.dispatch_script_errors_to_handler();
    let shown: String = script
        .eval::<Option<String>>("return ScriptErrors_Message:GetText()")
        .expect("eval")
        .unwrap_or_default();
    assert!(
        shown.contains("instruction budget exhausted"),
        "the dialog names the runaway loop with the budget's distinctive message, got: {shown:?}"
    );

    drop(script);
    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

// ─────────────────── The deferred entry load ───────────────────

/// With the loading cover up, the armed load waits [`crate::game_start::run_pending_start`]'s
/// covered frames, so its burst runs behind a presented cover.
#[test]
fn the_entry_load_waits_for_the_cover_to_present() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("defer");
    let mut world = booted_world();
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    world.insert_resource(crate::ui_host::loading_screen::LoadingScreen::test_covering());
    world.insert_resource(crate::ui_host::loading_screen::EntryCover::default());
    world.insert_resource(roster_named("Onehunter", 1));
    world.insert_resource(super::PendingEntryUiLoad);

    // Covered frames 1 and 2: the cover has not presented yet.
    for frame in 1..=2 {
        world
            .resource_mut::<crate::ui_host::loading_screen::EntryCover>()
            .tick(true);
        crate::game_start::run_pending_start(&mut world);
        assert_eq!(
            probe_saw(&world),
            None,
            "covered frame {frame}: the burst must wait for the cover to reach the glass"
        );
    }
    // Covered frame 3: two cover renders have committed, so the load runs.
    world
        .resource_mut::<crate::ui_host::loading_screen::EntryCover>()
        .tick(true);
    crate::game_start::run_pending_start(&mut world);
    assert_eq!(
        probe_saw(&world).as_deref(),
        Some("Onehunter"),
        "the third covered frame pays the load, behind a presented cover"
    );
    assert!(
        world.get_resource::<super::PendingEntryUiLoad>().is_none(),
        "the latch is consumed — the loading screen's clear condition reads its absence"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// With no cover (a capture booting straight `InWorld`, or the screen's assets missing) the armed
/// load runs on the first frame, where counting covered frames would never load the UI.
#[test]
fn no_cover_means_the_entry_load_runs_at_once() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("nocover");
    let mut world = booted_world();
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    world.insert_resource(crate::ui_host::loading_screen::LoadingScreen::default());
    world.insert_resource(roster_named("Onehunter", 1));
    world.insert_resource(super::PendingEntryUiLoad);

    crate::game_start::run_pending_start(&mut world);
    assert_eq!(
        probe_saw(&world).as_deref(),
        Some("Onehunter"),
        "uncovered: the load runs immediately"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The entry load is the game init with the char-enum record (`0x4db8f5`): it opens the
/// character's account-data scope and loads the UI, and only the next pass sends the login
/// (`0x4db95a`), so every packet of the session lands in a loaded UI. Leaving the world first drops
/// the owed login.
#[test]
fn the_entry_load_owes_the_login_to_the_next_pass() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("login");
    for stay in [true, false] {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut world = booted_world();
        world.insert_resource(State::new(
            benilla_session::char_select::ClientState::InWorld,
        ));
        world.insert_resource(crate::ui_host::loading_screen::LoadingScreen::default());
        world.insert_resource(roster_named("Onehunter", 7));
        world.insert_resource(benilla_session::net::CharPick(tx.into()));
        world.init_resource::<crate::runtime::account_data::AccountData>();
        world.init_resource::<crate::runtime::account_data::ActiveCharacter>();
        world.insert_resource(super::PendingEntryUiLoad);

        // The load's own pass sends nothing.
        crate::game_start::send_owed_login(&mut world);
        crate::game_start::run_pending_start(&mut world);
        assert_eq!(
            probe_saw(&world).as_deref(),
            Some("Onehunter"),
            "the load ran"
        );
        assert!(rx.try_recv().is_err(), "no login on the load's own pass");
        assert_eq!(
            world
                .resource::<crate::runtime::account_data::ActiveCharacter>()
                .0,
            7,
            "the character's scope opened ahead of the UI"
        );
        if !stay {
            world.insert_resource(State::new(
                benilla_session::char_select::ClientState::CharSelect,
            ));
        }
        // The next pass.
        crate::game_start::send_owed_login(&mut world);
        let sent: Vec<_> = rx
            .try_iter()
            .map(|r: benilla_session::net::CharRequest| match r {
                benilla_session::net::CharRequest::Enter(g) => g,
                _ => 0,
            })
            .collect();
        assert_eq!(sent, if stay { vec![7] } else { vec![] }, "stay: {stay}");
        assert!(world.get_resource::<super::LoginOwed>().is_none());
        drop(world);
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

/// An exit inside the deferral window drops the armed load and writes nothing: a shutdown tail
/// against the boot VM would compose every saved file from nothing.
#[test]
fn leaving_inside_the_deferral_window_drops_the_load_and_writes_nothing() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("dropped");
    let mut world = booted_world();
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    world.insert_resource(crate::ui_host::loading_screen::LoadingScreen::test_covering());
    world.insert_resource(roster_named("Onehunter", 1));
    world.insert_resource(crate::ui_host::loading_screen::EntryCover::default());
    world.insert_resource(super::PendingEntryUiLoad);

    world
        .resource_mut::<crate::ui_host::loading_screen::EntryCover>()
        .tick(true);
    crate::game_start::run_pending_start(&mut world); // covered frame 1: still pending
    log_out(&mut world);

    assert_eq!(probe_saw(&world), None, "no UI ever loaded");
    assert!(
        world.get_resource::<super::PendingEntryUiLoad>().is_none(),
        "the latch died with the session — it must not fire on the glue"
    );
    let flat = crate::runtime::local_state::saved_variables_path()
        .expect("hermetic home resolves the flat saved path");
    assert!(
        !flat.exists(),
        "the shutdown tail was skipped — a UI-less VM must not write saved variables"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

// ───────────── `PLAYER_LOGIN` waits for the player ─────────────

/// The load arms `PLAYER_LOGIN` and fires nothing; the first world entry fires it once, ahead of
/// `PLAYER_ENTERING_WORLD` (`0x528193`, `0x5281a6`), and a later entry, the worldport's shape, only
/// the second.
#[test]
fn player_login_fires_once_at_the_first_world_entry_ahead_of_entering_world() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("login_edge");

    let mut app = App::new();
    app.add_plugins(crate::frames::unit::UiUnitPlugin);
    app.init_resource::<crate::frames::lifecycle::AddOnIdentity>();
    app.init_resource::<crate::frames::minimap::MinimapZoom>();
    app.init_resource::<crate::frames::lifecycle::ReloadUiPending>();
    app.init_resource::<crate::target::Selection>();
    app.init_resource::<crate::units::names::NameCache>();
    let (tx, _rx) = crossbeam_channel::unbounded();
    app.insert_resource(benilla_session::net::NetCommands(tx));
    app.init_resource::<benilla_session::net::Reputations>();
    app.init_resource::<crate::frames::party::GroupState>();
    app.init_resource::<crate::frames::chat::ChatLog>();
    app.init_resource::<crate::frames::guild::GuildState>();
    app.init_resource::<crate::frames::guild::GuildCache>();
    app.add_message::<crate::units::creature_anim::SwingImpact>();
    app.add_message::<crate::units::creature_anim::UnansweredHit>();
    app.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    crate::frames::lifecycle::setup_script(app.world_mut());
    crate::frames::lifecycle::install_boot_vm(app.world_mut());
    {
        let mut script = app
            .world_mut()
            .non_send_resource_mut::<benilla_ui::script::UiScript>();
        script
            .run(
                "EntrySeen = {} \
                 local f = CreateFrame(\"Frame\") \
                 f:RegisterEvent(\"PLAYER_LOGIN\") \
                 f:RegisterEvent(\"PLAYER_ENTERING_WORLD\") \
                 f:SetScript(\"OnEvent\", function(self, event) \
                     table.insert(EntrySeen, event) end)",
            )
            .expect("probe frame");
        script.arm_player_login();
        assert!(script
            .eval::<Option<i64>>("return IsLoggedIn()")
            .unwrap()
            .is_none());
    }
    let seen = |app: &App| -> Vec<String> {
        app.world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .eval::<Vec<String>>("return EntrySeen")
            .expect("probe global")
    };
    app.update();
    assert!(seen(&app).is_empty(), "no player yet, nothing fires");

    let spawn = |app: &mut App| {
        app.world_mut()
            .spawn((
                benilla_session::net::SelfPlayer,
                benilla_session::net::Guid(1),
                benilla_session::net::ObjectStore(
                    benilla_protocol::messages::ObjectFields::from_pairs(&[])
                        .into_created(benilla_protocol::messages::ObjectType::Player),
                ),
            ))
            .id()
    };
    let me = spawn(&mut app);
    app.update();
    assert!(
        seen(&app).is_empty(),
        "the entry runs at the create's step, not by frame"
    );
    crate::frames::unit::world_entry(app.world_mut());
    assert_eq!(seen(&app), ["PLAYER_LOGIN", "PLAYER_ENTERING_WORLD"]);
    assert_eq!(
        app.world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .eval::<i64>("return IsLoggedIn()")
            .unwrap(),
        1
    );

    // The worldport: the player leaves and returns with nothing re-armed.
    app.world_mut().despawn(me);
    app.update();
    spawn(&mut app);
    crate::frames::unit::world_entry(app.world_mut());
    assert_eq!(
        seen(&app),
        [
            "PLAYER_LOGIN",
            "PLAYER_ENTERING_WORLD",
            "PLAYER_ENTERING_WORLD"
        ]
    );
    let _ = std::fs::remove_dir_all(tmp);
}

// ───────────── The login one-shots wait for the in-game UI ─────────────

/// Our create runs the UI's world entry only with the in-game UI up (`0x6e8186`), so
/// `PLAYER_ENTERING_WORLD` never reaches a VM with no frames; the UI init's end runs it instead
/// (`0x52ae84`).
#[test]
fn the_login_one_shots_wait_for_the_in_game_ui() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("oneshot");

    let mut app = App::new();
    app.add_plugins(crate::frames::unit::UiUnitPlugin);
    app.init_resource::<crate::frames::lifecycle::AddOnIdentity>();
    app.init_resource::<crate::frames::minimap::MinimapZoom>();
    app.init_resource::<crate::frames::lifecycle::ReloadUiPending>();
    app.init_resource::<crate::target::Selection>();
    app.init_resource::<crate::units::names::NameCache>();
    let (tx, _rx) = crossbeam_channel::unbounded();
    app.insert_resource(benilla_session::net::NetCommands(tx));
    app.init_resource::<benilla_session::net::Reputations>();
    app.init_resource::<crate::frames::party::GroupState>();
    app.init_resource::<crate::frames::chat::ChatLog>();
    app.init_resource::<crate::frames::guild::GuildState>();
    app.init_resource::<crate::frames::guild::GuildCache>();
    app.add_message::<crate::units::creature_anim::SwingImpact>();
    app.add_message::<crate::units::creature_anim::UnansweredHit>();
    crate::frames::lifecycle::setup_script(app.world_mut());
    crate::frames::lifecycle::install_boot_vm(app.world_mut());

    // A frame registered as FrameXML registers, in the VM that exists before the entry load.
    app.world()
        .non_send_resource::<benilla_ui::script::UiScript>()
        .run(
            "EnteringWorldSeen = 0 \
             local f = CreateFrame(\"Frame\") \
             f:RegisterEvent(\"PLAYER_ENTERING_WORLD\") \
             f:SetScript(\"OnEvent\", function() \
                 EnteringWorldSeen = EnteringWorldSeen + 1 end)",
        )
        .expect("probe frame");

    let me = app
        .world_mut()
        .spawn((
            benilla_session::net::Guid(1),
            benilla_session::net::ObjectStore(
                benilla_protocol::messages::ObjectFields::from_pairs(&[])
                    .into_created(benilla_protocol::messages::ObjectType::Player),
            ),
        ))
        .id();
    app.world_mut()
        .get_resource_or_init::<benilla_session::net::GuidIndex>()
        .0
        .insert(1, me);
    let seen = |app: &App| -> i64 {
        app.world()
            .non_send_resource::<benilla_ui::script::UiScript>()
            .eval::<i64>("return EnteringWorldSeen")
            .expect("probe global")
    };

    // The create while the entry load is owed: no entry.
    app.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    app.insert_resource(super::PendingEntryUiLoad);
    crate::net::enter_world_at_create(app.world_mut(), 1);
    app.update();
    assert_eq!(seen(&app), 0, "no PLAYER_ENTERING_WORLD on a UI-less VM");

    // With the UI up the create's step runs it, once.
    app.world_mut()
        .remove_resource::<super::PendingEntryUiLoad>();
    crate::net::enter_world_at_create(app.world_mut(), 1);
    assert_eq!(
        seen(&app),
        1,
        "with the UI up the create runs the entry in its step"
    );
    app.update();
    assert_eq!(seen(&app), 1, "and no frame fires it again");

    drop(app);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// An addon that fails to load without raising (a `.toc` naming a file the package lacks) reaches
/// no Lua error handler, so the `/errors` log (which collects off the handler) does not hold it:
/// the engine's record keeps it, and `Logs\FrameXML.log` names it as the reference's does.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn an_addon_that_fails_to_load_without_raising_is_readable_in_the_error_log() {
    benilla_formats::wow_data_or_skip!();
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("addon-missing-file");
    // First alphabetically, so the probe behind it shows this class drops only itself.
    let dir = tmp.join("benilla-config/AddOns/AaMissing");
    std::fs::create_dir_all(&dir).expect("addon dir");
    std::fs::write(
        dir.join("AaMissing.toc"),
        "## Interface: 30300\nBossnames\\BossNames.xml\nDatabase\\hash.lua\n",
    )
    .expect("toc");
    // …and no such file is written.
    let mut world = booted_world();
    world.init_resource::<crate::frames::chat::ChatLog>();

    log_in_as(&mut world, "Onehunter", 1);

    assert_eq!(
        probe_saw(&world).as_deref(),
        Some("Onehunter"),
        "the addon after the broken one still loads"
    );

    let script = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("VM");

    // 1. Retained, tagged as a load failure.
    let rows = script.diagnostics();
    let row = rows
        .iter()
        .find(|d| d.message.contains("AaMissing"))
        .unwrap_or_else(|| panic!("the missing file is in the log; got {rows:#?}"));
    assert_eq!(
        row.kind,
        benilla_ui::script::diagnostics::DiagnosticKind::Load
    );
    assert!(
        row.message.contains("not found"),
        "the row says what went wrong, verbatim as the terminal line: {:?}",
        row.message
    );

    // 2. Not in the `/errors` log: it never reached the error handler.
    script
        .eval::<()>("BenillaScriptLog_Update() return nil")
        .expect("the window repaints without raising");
    assert!(
        !script
            .eval::<bool>(
                "for _, row in ipairs(BenillaScriptLog.rows) do \
                    if strfind(row.message, 'AaMissing', 1, 1) then return true end \
                 end \
                 return false"
            )
            .expect("eval"),
        "a failure no handler saw is not in the handler-fed log"
    );

    // 3. No dialog, since nothing raised: the reference answers an absent or unparseable file
    // with a log line alone.
    assert!(
        !script
            .eval::<bool>("return ScriptErrors:IsVisible()")
            .expect("ScriptErrors exists"),
        "a non-raising load failure must not pop the red dialog — that would put non-errors \
         through `_ERRORMESSAGE` and through every addon handler that replaces it"
    );

    // 4. Nothing in chat, and the reference's lines in `benilla-config/Logs/FrameXML.log`, each
    // stamped `M/D HH:MM:SS.mmm` and ended `\r\n`: the add-on's banner, its toc's, then each miss
    // by its arm. The clean core and probe add nothing.
    let lines = world
        .resource::<crate::frames::chat::ChatLog>()
        .pending_lines();
    assert!(
        !lines.iter().any(|l| l.contains("AaMissing")),
        "no chat line names the failure: {lines:?}"
    );
    let log = std::fs::read_to_string(tmp.join("benilla-config/Logs/FrameXML.log"))
        .expect("the load wrote FrameXML.log");
    let texts: Vec<&str> = log
        .split_terminator("\r\n")
        .map(|l| l.split_once("  ").expect("a stamp, then two spaces").1)
        .collect();
    assert_eq!(
        texts,
        [
            "Loading add-on AaMissing",
            "** Loading table of contents Interface\\AddOns\\AaMissing\\AaMissing.toc",
            "Couldn't open Interface\\AddOns\\AaMissing\\Bossnames\\BossNames.xml",
            "Error loading Interface\\AddOns\\AaMissing\\Database\\hash.lua",
        ],
        "{log}"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// An error raised every frame is one log row with a count, not a flood of rows.
#[test]
fn a_repeating_error_is_one_row_with_a_count_not_a_flood() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("addon-repeat");
    let mut world = booted_world();
    log_in_as(&mut world, "Onehunter", 1);

    let mut script = world
        .remove_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("VM");
    let before = script.diagnostics().len();
    // The same failure through the engine's catch path: a slash command whose body raises.
    script
        .run("SlashCmdList = SlashCmdList or {} SLASH_ERRBOOM1 = '/errboom' SlashCmdList['ERRBOOM'] = function() error('every frame') end")
        .expect("register");
    for _ in 0..500 {
        script.run_slash_command("errboom", "");
    }

    let rows = script.diagnostics();
    assert_eq!(
        rows.len(),
        before + 1,
        "500 identical raises are ONE new row: {rows:#?}"
    );
    let row = rows.last().expect("a row");
    assert_eq!(row.count, 500, "the count is where the 500 went");
    assert_eq!(
        row.kind,
        benilla_ui::script::diagnostics::DiagnosticKind::Error,
        "code ran and raised — the addon is loaded, unlike a Load row"
    );

    drop(script);
    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

// ── The layout cache is written by the shutdown tail ───────────────────────────────
// A `/reload` never leaves `InWorld`, so only a saver in the shutdown tail sees every root.

/// A window the player has placed, made as a drag makes one: `SetUserPlaced` refuses a frame that
/// is neither movable nor resizable. Parentless, so it anchors to the screen root (the file's `-`
/// target). Both flags: the cache applies position only to a movable frame, size to a resizable.
fn place_a_window(world: &mut World) {
    world
        .get_non_send_resource_mut::<benilla_ui::script::UiScript>()
        .expect("a VM to place a window in")
        .run(
            "local f = CreateFrame(\"Frame\", \"LayoutProbe\") \
             f:SetWidth(413) f:SetHeight(147) \
             f:SetPoint(\"BOTTOMLEFT\", 61, 29) \
             f:SetMovable(true) f:SetResizable(true) f:SetUserPlaced(true)",
        )
        .expect("place the probe window");
}

/// The `layout-local.txt` the shutdown left for this character.
fn layout_cache(character: &str) -> Option<String> {
    let dir = crate::runtime::local_state::character_dir(ACCOUNT, "Realm", character)?;
    std::fs::read_to_string(dir.join("layout-local.txt")).ok()
}

/// What a saved window's row has to say for the player to get it back.
fn assert_probe_row(text: &str) {
    for want in [
        "Frame: LayoutProbe",
        "Anchor: BOTTOMLEFT",
        "X: 61",
        "Y: 29",
        "W: 413",
        "H: 147",
    ] {
        assert!(
            text.contains(want),
            "the saved row is missing `{want}`:\n{text}"
        );
    }
}

#[test]
fn a_placed_window_is_written_at_logout() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("layout-logout");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    place_a_window(&mut world);
    assert!(
        layout_cache("Onehunter").is_none_or(|t| !t.contains("LayoutProbe")),
        "nothing is written while the session is running"
    );

    log_out(&mut world);
    assert_probe_row(&layout_cache("Onehunter").expect("the logout wrote the layout cache"));

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The reload root never leaves `InWorld`, so a saver in the game's destroy alone would miss it.
#[test]
fn a_placed_window_is_written_at_reload() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("layout-reload");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    place_a_window(&mut world);
    reload(
        &mut world,
        benilla_session::char_select::ClientState::InWorld,
    );

    assert_probe_row(&layout_cache("Onehunter").expect(
        "the reload wrote the layout cache — it runs the shutdown tail without a state edge",
    ));

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The cache is per character, written for the one the UI loaded under.
#[test]
fn each_character_gets_its_own_layout_cache() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("layout-two-chars");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    place_a_window(&mut world);
    log_out(&mut world);

    log_in_as(&mut world, "Onewarrior", 2);
    log_out(&mut world);

    assert_probe_row(&layout_cache("Onehunter").expect("the first character's file"));
    let second = layout_cache("Onewarrior").expect("the second character's file");
    assert!(
        !second.contains("LayoutProbe"),
        "a character who placed nothing must not inherit another's window:\n{second}"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// An addon authoring the probe window at file scope, the fresh tree a relog meets: not
/// user-placed, with the `movable`/`resizable` pair the placed frames' load reads off the live frame.
const AUTHORED_LUA: &str = "\
local f = CreateFrame(\"Frame\", \"LayoutProbe\")
f:SetWidth(100) f:SetHeight(100)
f:SetPoint(\"BOTTOMLEFT\", 0, 0)
f:SetMovable(true) f:SetResizable(true)
";

const AUTHORED_TOC: &str = "\
## Interface: 30300
LayoutAuthor.lua
";

/// The probe window's live geometry, as the player sees it.
fn window_geometry(world: &World) -> (f32, f32, String, f32, f32) {
    world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("a VM")
        .eval::<(f32, f32, String, f32, f32)>(
            "local p, _, _, x, y = LayoutProbe:GetPoint(1) \
             return LayoutProbe:GetWidth(), LayoutProbe:GetHeight(), p, x, y",
        )
        .expect("read the probe window back")
}

/// Place a window and `/reload`: the rebuilt tree authors it afresh, and the UI init's placed-frames
/// load (`0x52ade2`) seats the saved geometry back before the reload returns.
#[test]
fn a_placed_window_comes_back_after_a_reload() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_addon(
        "layout-roundtrip",
        "LayoutAuthor",
        AUTHORED_TOC,
        AUTHORED_LUA,
    );
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    let authored = window_geometry(&world);
    // The drag's end state on the authored window: moved, sized, user-placed.
    world
        .non_send_resource_mut::<benilla_ui::script::UiScript>()
        .run(
            "LayoutProbe:SetWidth(413) LayoutProbe:SetHeight(147) LayoutProbe:ClearAllPoints() \
             LayoutProbe:SetPoint(\"BOTTOMLEFT\", 61, 29) LayoutProbe:SetUserPlaced(true)",
        )
        .expect("place the authored window");
    let placed = window_geometry(&world);
    assert_ne!(
        authored, placed,
        "the placed window differs from the authored one — otherwise this proves nothing"
    );

    reload(
        &mut world,
        benilla_session::char_select::ClientState::InWorld,
    );
    assert_eq!(
        window_geometry(&world),
        placed,
        "the window the player placed is back where they left it"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// With no addons every warning is a gap of ours, so the allowlist names each one, never a count:
/// a new gap fails here, and closing one deletes its line.
#[test]
#[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
fn a_clean_world_entry_raises_only_the_warnings_we_have_named() {
    benilla_formats::wow_data_or_skip!();
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (_tmp, _c, _h) = hermetic_probe("clean-entry-warnings");
    let mut world = booted_world();
    world.init_resource::<crate::frames::chat::ChatLog>();
    log_in_as(&mut world, "Onehunter", 1);
    let script = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("VM");

    // Deviation: the `OnInputLanguageChanged` script slot (`ChatFrame.xml:121`, the IME language
    // indicator) is refused, because benilla has no IME to fire it.
    const KNOWN: [&str; 1] = ["OnInputLanguageChanged"];

    let unexpected: Vec<String> = script
        .diagnostics()
        .into_iter()
        .filter(|d| d.kind == benilla_ui::script::diagnostics::DiagnosticKind::Warning)
        .map(|d| d.message)
        .filter(|m| !KNOWN.iter().any(|k| m.contains(k)))
        .collect();
    assert!(
        unexpected.is_empty(),
        "a stock world entry warned about something new — fix it or name it here: {unexpected:#?}"
    );
}

// ─────────────────── The predicate every in-world feed runs on ───────────────────

/// The UI is up only in `InWorld` with no [`crate::ui_host::script::PendingEntryUiLoad`]: the latch
/// is armed at `OnEnter(InWorld)`, a frame after `apply_net_updates` drains `Connected` and the
/// login burst, so for that one frame the wire is in-world while the VM is still the boot one.
#[test]
fn the_ui_is_not_up_in_the_frame_between_the_wire_and_the_state() {
    let mut world = World::new();

    // The drain's frame: no load owed, and the state still says glue until next frame's transition.
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::CharSelect,
    ));
    assert!(
        !run_ingame_ui_up(&mut world),
        "the wire is in-world a frame before the state is — the boot VM must stay out of reach"
    );

    // The transition ran: `OnEnter` parked the VM and armed the latch.
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    world.insert_resource(super::PendingEntryUiLoad);
    assert!(
        !run_ingame_ui_up(&mut world),
        "the deferral window — a parked VM, and nothing to receive an event"
    );

    // The deferred load ran: the frame tree exists.
    world.remove_resource::<super::PendingEntryUiLoad>();
    assert!(
        run_ingame_ui_up(&mut world),
        "in the world with the in-game UI up — the first frame a feed may push"
    );

    // Leaving drops it again, before the glue's fresh boot VM can be fed anything.
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::CharSelect,
    ));
    assert!(!run_ingame_ui_up(&mut world), "the world is gone with it");
}

fn run_ingame_ui_up(world: &mut World) -> bool {
    use bevy::ecs::system::RunSystemOnce;
    world
        .run_system_once(crate::ui_host::script::ingame_ui_up)
        .expect("the condition runs")
}

/// `GetMapContinents`/`GetMapZones` are static DBC data, and Astrolabe (under Questie and
/// Cartographer) builds its continent and zone table from them at file scope; empty, every icon it
/// places indexes a nil zone. The catalog is planted: this checks the order, not the build.
#[test]
fn an_addon_reads_the_map_catalog_at_file_scope() {
    const MAP_PROBE_TOC: &str = "\
## Interface: 30300
MapProbe.lua
";
    // Astrolabe's two calls, in its idiom: a table constructor around a multi-return.
    const MAP_PROBE_LUA: &str = "\
MapProbeContinents = table.getn({ GetMapContinents() })
MapProbeZones = table.getn({ GetMapZones(1) })
";
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_addon("mapcatalog", "MapProbe", MAP_PROBE_TOC, MAP_PROBE_LUA);
    let mut world = booted_world();
    world.insert_resource(crate::frames::world_map::WorldMapCatalogRes(
        benilla_ui::script::WorldMapCatalog {
            continents: vec![benilla_ui::script::WorldMapContinentView {
                name: "Kalimdor".into(),
                zones: vec![
                    benilla_ui::script::WorldMapZoneView {
                        name: "Durotar".into(),
                        ..Default::default()
                    },
                    benilla_ui::script::WorldMapZoneView {
                        name: "Mulgore".into(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        },
    ));

    log_in_as(&mut world, "Onewarrior", 1);

    let read = |expr: &str| {
        world
            .get_non_send_resource::<benilla_ui::script::UiScript>()
            .and_then(|s| s.eval::<Option<u32>>(expr).ok())
            .flatten()
    };
    assert_eq!(
        read("MapProbeContinents"),
        Some(1),
        "an addon's file scope must see the continent list — it is DBC data the reference has held \
         since load, not a feed that arrives later"
    );
    assert_eq!(
        read("MapProbeZones"),
        Some(2),
        "…and the zone list with it: this is the one Astrolabe builds its whole table from"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Stock `ActionButton_OnLoad` paints its hotkey from `GetBindingKey` at load, so the key table,
/// the install's defaults, is seeded before any file runs; an addon's rebind takes at file scope.
#[test]
fn an_addon_reads_the_keybinding_table_at_file_scope() {
    const TOC: &str = "\
## Interface: 30300
BindProbe.lua
";
    const LUA: &str = "\
BindProbeKey = GetBindingKey(\"TOGGLEWORLDMAP\")
BindProbeSet = SetBinding(\"J\", \"TOGGLEWORLDMAP\")
";
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_addon("bindprobe", "BindProbe", TOC, LUA);
    let mut world = booted_world();

    log_in_as(&mut world, "Onewarrior", 1);

    let script = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("VM");
    // The defaults are the install's `WTF\DefaultBindings.wtf`: none without one.
    assert_eq!(
        script
            .eval::<Option<String>>("BindProbeKey")
            .ok()
            .flatten()
            .as_deref(),
        benilla_formats::wow_data().map(|_| "M"),
        "an addon's file scope must read the stock binding — `M` is TOGGLEWORLDMAP's own default"
    );
    assert_eq!(
        script.eval::<Option<u32>>("BindProbeSet").ok().flatten(),
        Some(1),
        "…and a rebind of a stock command must take, not answer the empty table's silent nil"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// With an empty channel catalog, `JoinChannelByName("General")` would join a custom channel of
/// that name on the server. Seeded with no zone, the call matches the built-in row and does
/// nothing, the reference's answer while there is no zone text.
#[test]
fn an_addon_that_joins_general_at_file_scope_puts_nothing_on_the_wire() {
    const TOC: &str = "\
## Interface: 30300
JoinProbe.lua
";
    const LUA: &str = "JoinChannelByName(\"General\")\n";
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_addon("joinprobe", "JoinProbe", TOC, LUA);
    let mut world = booted_world();
    world.insert_resource(crate::frames::chat::ChannelState {
        channels: benilla_formats::ChatChannelsCatalog::from_rows(vec![
            // Row 1 as `ChatChannels.dbc` has it: auto-joined, its `%s` the zone's name.
            benilla_formats::ChatChannelRow {
                id: 1,
                flags: benilla_formats::chat_channel_flags::INITIAL
                    | benilla_formats::chat_channel_flags::ZONE_DEP,
                pattern: "General - %s".into(),
                shortcut: "General".into(),
            },
        ]),
        ..Default::default()
    });

    log_in_as(&mut world, "Onewarrior", 1);

    let queued = world
        .get_non_send_resource_mut::<benilla_ui::script::UiScript>()
        .expect("VM")
        .take_channel_commands();
    assert!(
        queued.is_empty(),
        "a built-in shortcut with no zone text yet is a no-op, not a custom channel on the \
         server — queued {queued:?}"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A join from an addon's `ADDON_LOADED` handler claims its record and sends CMSG_JOIN_CHANNEL in the
/// call (`0x507c47`, `0x507cc1`) although the load holds the VM outside the `World`, and answers the
/// join's values only once it went on (`0x507cea`).
#[test]
fn an_addon_loaded_join_claims_and_sends_during_the_load() {
    const TOC: &str = "## Interface: 30300
LoadJoin.lua
";
    const LUA: &str = "local f = CreateFrame(\"Frame\")
f:RegisterEvent(\"ADDON_LOADED\")
f:SetScript(\"OnEvent\", function(_, _, name)
  if name == \"LoadJoin\" then
    LoadJoinCount = select(\"#\", JoinTemporaryChannel(\"LoadProbe\"))
    LoadJoinNumber = (GetChannelName(\"LoadProbe\"))
  end
end)
";
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_addon("loadjoin", "LoadJoin", TOC, LUA);
    let mut world = booted_world();
    world.init_resource::<crate::frames::chat::ChannelState>();
    let (tx, rx) = crossbeam_channel::unbounded();
    world.insert_resource(benilla_session::net::NetCommands(tx));

    log_in_as(&mut world, "Onewarrior", 1);

    let script = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("VM");
    assert_ne!(
        script.eval::<Option<i64>>("LoadJoinCount").ok().flatten(),
        None,
        "the handler ran during the load"
    );
    assert_ne!(
        script.eval::<Option<i64>>("LoadJoinNumber").ok().flatten(),
        Some(0),
        "the join claimed its record inside the call"
    );
    assert!(
        rx.try_iter().any(|c| matches!(
            c,
            benilla_session::net::ClientCommand::JoinChannel { ref name, .. } if name == "LoadProbe"
        )),
        "the join went out inside the call"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The entry load seats the real screen size: a fresh VM's is 1024×768 until `tick_script` runs,
/// and stock `WorldMapFrame_OnLoad` sizes `BlackoutWorld` from it once (`WorldMapFrame.lua:19-28`).
#[test]
fn an_addon_reads_the_real_screen_size_at_file_scope() {
    const TOC: &str = "\
## Interface: 30300
ScreenProbe.lua
";
    const LUA: &str = "\
ScreenProbeWidth = GetScreenWidth()
ScreenProbeHeight = GetScreenHeight()
";
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_addon("screenprobe", "ScreenProbe", TOC, LUA);
    let mut world = booted_world();
    // 2560×1440 at UI scale 1: 1440/768 = 1.875, so the VM's screen is 1365.33 × 768 units. The
    // width is the discriminator: the height is 768 under any window.
    world.spawn((
        Window {
            resolution: bevy::window::WindowResolution::new(2560, 1440),
            ..Default::default()
        },
        bevy::window::PrimaryWindow,
    ));

    log_in_as(&mut world, "Onewarrior", 1);

    let script = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .expect("VM");
    let read = |expr: &str| script.eval::<Option<f32>>(expr).ok().flatten();
    let width = read("ScreenProbeWidth").expect("the probe ran at file scope");
    assert!(
        (width - 2560.0 * 768.0 / 1440.0).abs() < 0.01,
        "an addon's file scope must read the REAL screen width in UI units — got {width}, and \
         1024 is the fresh model's default, i.e. the bug"
    );
    assert_eq!(
        read("ScreenProbeHeight"),
        Some(768.0),
        "…and the height is the 768-tall virtual base"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// [`crate::frames::lifecycle::seat_from_roster`]'s `"player"` push is replaced when the descriptor
/// streams in, but `UnitName("player")` reads only the record seeded beside it, which neither a
/// nameless snapshot nor a despawn clears, as the reference never clears.
#[test]
fn the_entry_load_seeds_a_record_the_feed_cannot_take_away() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _capture, _home) = hermetic_probe("nameseed");
    let mut world = booted_world();
    log_in_as(&mut world, "Nelprifour", 0x2A);

    assert_eq!(
        probe_saw(&world).as_deref(),
        Some("Nelprifour"),
        "addon file scope reads the live character, as it always has"
    );

    let mut script = world
        .get_non_send_resource_mut::<benilla_ui::script::UiScript>()
        .expect("a VM");
    // The feed's push when the name cache misses our own guid: a nameless snapshot.
    script.set_unit(
        "player",
        Some(benilla_ui::script::UnitState {
            exists: true,
            has_object: true,
            name: None,
            ..Default::default()
        }),
    );
    assert_eq!(
        script
            .eval::<Option<String>>(r#"return UnitName("player")"#)
            .unwrap()
            .as_deref(),
        Some("Nelprifour"),
        "the record answers, so a nameless snapshot is invisible to the verb"
    );
    assert_eq!(
        script
            .eval::<Option<String>>(r#"local _, t = UnitClass("player"); return t"#)
            .unwrap()
            .as_deref(),
        Some("WARRIOR"),
        "…and the same for the other fields the reference reads off that record"
    );
    assert_eq!(
        script
            .eval::<Option<String>>(r#"return (UnitFactionGroup("player"))"#)
            .unwrap()
            .as_deref(),
        Some("Alliance"),
        "UnitFactionGroup(\"player\") (0x60d0a0) reads the record too"
    );

    // A logout despawn removes the token altogether.
    script.set_unit("player", None);
    assert_eq!(
        script
            .eval::<Option<String>>(r#"return UnitName("player")"#)
            .unwrap()
            .as_deref(),
        Some("Nelprifour")
    );
    assert_eq!(
        script
            .eval::<Option<String>>(r#"return (UnitFactionGroup("player"))"#)
            .unwrap()
            .as_deref(),
        Some("Alliance")
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

// ─────────────────── The production load is silent (the UI-load sound bracket) ───────────────────

/// Every kit name the live VM has queued since the last drain.
fn taken_kit_names(world: &mut World) -> Vec<String> {
    world
        .get_non_send_resource_mut::<benilla_ui::script::UiScript>()
        .expect("in-world VM")
        .take_sounds()
        .into_iter()
        .filter_map(|r| match r {
            benilla_ui::script::SoundRequest::KitName(n) => Some(n),
            _ => None,
        })
        .collect()
}

/// The reference's UI init, which login and `/reloadui` both call, wraps the TOC walk, the addons
/// and the saved variables in the counted sound suppression; the login cascade, which a fresh login
/// runs later from the player's create, brackets itself. Stock `TargetFrame_OnHide` plays at load.
#[test]
fn a_login_and_a_reload_load_without_the_lost_target_sound() {
    let _data = benilla_formats::wow_data_or_skip!();
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("load-silent");
    let mut world = booted_world();

    log_in_as(&mut world, "Onehunter", 1);
    assert!(
        frame_exists(&world, "TargetFrame"),
        "the stock target frame loaded"
    );
    let at_login = taken_kit_names(&mut world);
    assert!(
        !at_login
            .iter()
            .any(|n| n == "INTERFACESOUND_LOSTTARGETUNIT"),
        "the login load must be silent — the lost-target click was queued: {at_login:?}"
    );

    reload(
        &mut world,
        benilla_session::char_select::ClientState::InWorld,
    );
    let at_reload = taken_kit_names(&mut world);
    assert!(
        !at_reload
            .iter()
            .any(|n| n == "INTERFACESOUND_LOSTTARGETUNIT"),
        "the /reload load must be silent — the lost-target click was queued: {at_reload:?}"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// With a slice budget the entry load spreads over frames, as the reference repaints its loading
/// screen from inside its load (`0x40a920`): between slices the VM is out of every feed's reach,
/// the latch stands (so the feeds wait and the screen holds), and the load's progress rises. The
/// login is owed only once the last file has run.
#[test]
fn a_sliced_entry_load_spreads_over_frames_under_its_latch() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("slices");
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut world = booted_world();
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    world.insert_resource(crate::ui_host::loading_screen::LoadingScreen::default());
    world.insert_resource(roster_named("Onehunter", 7));
    world.insert_resource(benilla_session::net::CharPick(tx.into()));
    world.init_resource::<crate::runtime::account_data::ActiveCharacter>();
    world.insert_resource(super::PendingEntryUiLoad);
    // A zero budget: one step a frame.
    world.insert_resource(crate::frames::lifecycle::EntryLoadSlice(
        std::time::Duration::ZERO,
    ));

    let mut progress = Vec::new();
    loop {
        crate::game_start::run_pending_start(&mut world);
        if world.get_resource::<super::PendingEntryUiLoad>().is_none() {
            break;
        }
        assert!(
            world
                .get_non_send_resource::<benilla_ui::script::UiScript>()
                .is_none(),
            "between slices the VM is parked, out of every feed's reach"
        );
        assert!(
            world.get_resource::<super::LoginOwed>().is_none(),
            "no login while the load runs"
        );
        assert_eq!(
            world.get_resource::<crate::game_loop::UiInitInFlight>(),
            Some(&crate::game_loop::UiInitInFlight { reload: false }),
            "the timers and the poll stand between slices; the idle walk runs on"
        );
        progress.push(world.resource::<super::UiLoadProgress>().0);
        assert!(progress.len() < 100_000, "the load ends");
    }
    assert!(
        progress.len() > 2,
        "the load spread over frames: {progress:?}"
    );
    assert!(
        progress.windows(2).all(|w| w[0] <= w[1])
            && progress.iter().all(|p| (0.0..=1.0).contains(p)),
        "the progress only rises, within 0..1: {progress:?}"
    );
    assert_eq!(
        probe_saw(&world).as_deref(),
        Some("Onehunter"),
        "the addon's file ran on the VM that came back"
    );
    assert!(
        world.get_resource::<super::UiLoadProgress>().is_none(),
        "the progress goes with the load"
    );
    assert!(
        world
            .get_resource::<crate::game_loop::UiInitInFlight>()
            .is_none(),
        "the loop runs again"
    );
    assert_eq!(
        world.get_resource::<super::LoginOwed>(),
        Some(&super::LoginOwed(7))
    );
    crate::game_start::send_owed_login(&mut world);
    assert!(rx.try_recv().is_ok(), "the login goes on the next pass");

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The game UI's init runs ahead of its load and the objects' inits behind it (`0x52baa3`,
/// `0x40562b`-`0x40563a`): while the files load, the last character's combo points are gone, the
/// area triggers' timer is not armed, and `GetSpellInfo` still answers its spell modifiers, which
/// the cast time takes with no player (`0x7ff1ee`).
#[test]
fn the_objects_inits_wait_for_the_ui_load() {
    use crate::game_world::area_trigger::area_trigger_timer_due;
    use crate::spell::combo::{Banked, ComboPoints};
    use crate::spell::mods::{SpellModifiers, OP_CAST_TIME};
    use benilla_formats::{SpellCastTime, SpellCastTimeCatalog, SpellCatalog, SpellDisplay};

    const SPELL: u32 = 900_301;
    const CAST_MS: &str = "return (select(7, GetSpellInfo(900301)))";
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_addon(
        "objects-init",
        "CastProbe",
        "## Interface: 30300\nCastProbe.lua\n",
        "CastProbeAtLoad = select(7, GetSpellInfo(900301))\n",
    );
    let mut world = booted_world();
    let mut spells = crate::frames::action::Spells::empty_for_tests();
    let display = SpellDisplay {
        id: SPELL,
        name: "Probe".into(),
        casting_time_index: 5,
        spell_family: 3,
        spell_family_flags: 1,
        ..Default::default()
    };
    spells.catalog = SpellCatalog::from_displays([(SPELL, display)].into_iter().collect());
    let row = SpellCastTime {
        base_ms: 2000,
        per_level_ms: 0,
        minimum_ms: 0,
    };
    spells.cast_times = SpellCastTimeCatalog::from_rows([(5, row)]);
    world.insert_resource(spells);
    // What the last character left.
    let mut mods = SpellModifiers::default();
    mods.set_class_family(3);
    mods.set(true, 0, OP_CAST_TIME, -500);
    world.insert_resource(mods);
    let banked = Banked {
        target: 9,
        points: 5,
    };
    world.insert_resource(ComboPoints {
        player: banked,
        pet: banked,
    });
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    world.insert_resource(crate::ui_host::loading_screen::LoadingScreen::default());
    world.insert_resource(roster_named("Onehunter", 7));
    world.init_resource::<crate::runtime::account_data::ActiveCharacter>();
    world.insert_resource(super::PendingEntryUiLoad);
    world.insert_resource(crate::frames::lifecycle::EntryLoadSlice(
        std::time::Duration::ZERO,
    ));

    let mut slices = 0;
    loop {
        crate::game_start::run_pending_start(&mut world);
        if world.get_resource::<super::PendingEntryUiLoad>().is_none() {
            break;
        }
        slices += 1;
        assert!(slices < 100_000, "the load ends");
        let combo = world.resource::<ComboPoints>();
        assert_eq!([combo.player, combo.pet], [Banked::default(); 2]);
        assert_eq!(world.resource::<SpellModifiers>().class_family(), 3);
        assert_eq!(area_trigger_timer_due(&world), None);
    }
    assert!(slices > 0, "the load spread over frames");
    assert_eq!(world.resource::<SpellModifiers>().class_family(), 0);
    assert!(area_trigger_timer_due(&world).is_some());
    let read = |world: &mut World, lua: &str| {
        crate::ui_host::script::live::with_live_world(world, |s| s.eval::<Option<f64>>(lua).ok())
            .flatten()
            .flatten()
    };
    assert_eq!(read(&mut world, "return CastProbeAtLoad"), Some(1500.0));
    assert_eq!(read(&mut world, CAST_MS), Some(2000.0), "the start is done");

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The world left while the entry load is between slices: the half-built UI is dropped unfinished
/// and no login is owed.
#[test]
fn leaving_the_world_mid_load_drops_the_load() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("slices-left");
    let mut world = booted_world();
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    world.insert_resource(crate::ui_host::loading_screen::LoadingScreen::default());
    world.insert_resource(roster_named("Onehunter", 7));
    world.init_resource::<crate::runtime::account_data::ActiveCharacter>();
    world.insert_resource(super::PendingEntryUiLoad);
    world.insert_resource(crate::frames::lifecycle::EntryLoadSlice(
        std::time::Duration::ZERO,
    ));

    crate::game_start::run_pending_start(&mut world);
    assert!(
        world.get_resource::<super::UiLoadProgress>().is_some(),
        "the load is between slices"
    );
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::CharSelect,
    ));
    crate::game_start::run_pending_start(&mut world);
    assert!(world.get_resource::<super::PendingEntryUiLoad>().is_none());
    assert!(world.get_resource::<super::UiLoadProgress>().is_none());
    assert!(world
        .get_resource::<crate::game_loop::UiInitInFlight>()
        .is_none());
    assert!(world.get_resource::<super::LoginOwed>().is_none());
    assert_eq!(
        probe_saw(&world),
        None,
        "the half-built UI never reached the world"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// With a slice budget a `ReloadUI()` raises the loading screen and loads over frames, as the
/// reference's reload raises its screen (`0x52b02a`) and blocks its loop inside the UI init: the
/// call that reloads runs no file, and each later slice runs with the loop held for a reload
/// (timers, poll and idle walk) and the new VM out of the world. The last slice brings the UI
/// back, the carried state with it, and the loop runs again.
#[test]
fn a_sliced_reload_raises_the_screen_and_holds_the_loop_until_its_ui_is_up() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("reload-slices");
    let mut world = booted_world();
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    log_in_as(&mut world, "Onehunter", 1);
    let first_session = world
        .non_send_resource::<benilla_ui::script::UiScript>()
        .session();
    world
        .non_send_resource_mut::<benilla_ui::script::UiScript>()
        .set_logging_flags(true, false);
    world.insert_resource(crate::ui_host::loading_screen::LoadingScreen::default());
    world.insert_resource(benilla_world::world_map::CurrentMap(530));
    world.insert_resource(crate::frames::lifecycle::EntryLoadSlice(
        std::time::Duration::ZERO,
    ));

    reload(
        &mut world,
        benilla_session::char_select::ClientState::InWorld,
    );
    let screen = world.resource::<crate::ui_host::loading_screen::LoadingScreen>();
    assert!(screen.covering(), "the screen is up over the reload");
    assert_eq!(screen.map(), Some(530), "over the current map");
    assert_eq!(
        world.get_resource::<super::UiLoadProgress>(),
        Some(&super::UiLoadProgress(0.0)),
        "the reload's own call runs no file"
    );
    assert!(world.resource::<crate::game_loop::UiIdleReloaded>().0);

    let mut slices = 0;
    while world
        .get_resource::<crate::game_loop::UiInitInFlight>()
        .is_some()
    {
        assert_eq!(
            world.get_resource::<crate::game_loop::UiInitInFlight>(),
            Some(&crate::game_loop::UiInitInFlight { reload: true }),
            "a reload holds the idle walk too"
        );
        assert!(
            world
                .get_non_send_resource::<benilla_ui::script::UiScript>()
                .is_none(),
            "between slices the new VM is out of the world"
        );
        assert!(
            !crate::ui_host::script::ingame_ui_up_in(&world),
            "the feeds wait"
        );
        crate::frames::lifecycle::continue_reload_load(&mut world);
        slices += 1;
        assert!(slices < 100_000, "the load ends");
    }
    assert!(slices > 2, "the load spread over frames: {slices}");
    assert!(world.get_resource::<super::UiLoadProgress>().is_none());
    assert!(
        crate::ui_host::script::ingame_ui_up_in(&world),
        "the UI is up"
    );
    let script = world.non_send_resource::<benilla_ui::script::UiScript>();
    assert_ne!(script.session(), first_session, "a fresh VM");
    assert_eq!(
        script.logging_flags(),
        (true, false),
        "the carried state reached the new VM"
    );
    assert_eq!(probe_loads(&world), 1, "the addon ran once, on the new VM");

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A quit or a session end while a `/reload` is between slices: the half-built UI is dropped
/// unsaved (the UI it replaced saved at the reload's start), and the loop is released.
#[test]
fn a_session_ending_mid_reload_drops_the_load_and_releases_the_loop() {
    let _l = ENV_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let (tmp, _c, _h) = hermetic_probe("reload-left");
    let mut world = booted_world();
    world.insert_resource(State::new(
        benilla_session::char_select::ClientState::InWorld,
    ));
    log_in_as(&mut world, "Onehunter", 1);
    world.insert_resource(crate::frames::lifecycle::EntryLoadSlice(
        std::time::Duration::ZERO,
    ));
    reload(
        &mut world,
        benilla_session::char_select::ClientState::InWorld,
    );
    crate::frames::lifecycle::continue_reload_load(&mut world);
    assert!(world
        .get_resource::<crate::game_loop::UiInitInFlight>()
        .is_some());

    log_out(&mut world);
    assert!(world
        .get_resource::<crate::game_loop::UiInitInFlight>()
        .is_none());
    assert!(world.get_resource::<super::UiLoadProgress>().is_none());
    assert_eq!(
        probe_saw(&world),
        None,
        "the half-built UI never reached the world"
    );

    drop(world);
    let _ = std::fs::remove_dir_all(&tmp);
}
