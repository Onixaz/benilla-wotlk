//! The scripted session (`WOW_TRAIN=<lua file>`): once in the world the file runs in the live UI
//! VM with five verbs added, so a Lua timeline plays the client the way a person at the keyboard
//! does. `scripts/pgo-train.sh auto` records the PGO profile from one, `scripts/pgo-train.lua`.
//!
//! | verb | does |
//! |---|---|
//! | `TrainKeyDown(key)`, `TrainKeyUp(key)` | a real key press or release ([`key_by_name`]'s names) |
//! | `TrainPos()` | our WoW `x, y, z` and facing, radians from +x toward +y; nil out of the world |
//! | `TrainLog(text)` | logs `train: text` |
//! | `TrainExit(ok)` | quits the client, with exit code 1 unless `ok` |
//!
//! The window stays above every other while the session runs, since a covered one is drawn about
//! once a second. Steering goes through keys because the movement functions are refused outside a binding body,
//! as the reference's hardware-event gate refuses insecure code.
//!
//! It is compiled into a dev build and into the PGO training build, never into a player build: the
//! training build is the player build with `--cfg pgo_train` in its rustflags, which cargo keeps
//! out of the hash a function's name carries, so the profile it records still names the player
//! build's functions. Nothing here may read a `dev` item of another crate, or only the training
//! build fails.

use std::sync::Mutex;

use bevy::input::keyboard::KeyboardInput;
use bevy::prelude::*;

/// Seconds in the world before the file runs: the first frames after the loading screen.
const SETTLE_SECS: f32 = 6.0;

/// What the verbs asked for since the last frame.
#[derive(Default)]
struct Asks {
    /// Key presses (`true`) and releases, in order.
    keys: Vec<(String, bool)>,
    /// `TrainExit`'s `ok`.
    exit: Option<bool>,
}

static ASKS: Mutex<Asks> = Mutex::new(Asks {
    keys: Vec::new(),
    exit: None,
});

/// Our WoW position and facing this frame, for `TrainPos`.
static POSE: Mutex<Option<[f32; 4]>> = Mutex::new(None);

fn asks<R>(f: impl FnOnce(&mut Asks) -> R) -> R {
    f(&mut ASKS.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Registered when `WOW_TRAIN` is set.
pub(crate) struct TrainPlugin;

impl Plugin for TrainPlugin {
    fn build(&self, app: &mut App) {
        let path = std::env::var("WOW_TRAIN").unwrap_or_default();
        let chunk = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            error!("train: FATAL — WOW_TRAIN={path}: {e}");
            std::process::exit(1);
        });
        app.insert_resource(Train {
            path,
            chunk,
            ..default()
        });
        train_systems(app);
    }
}

/// The session's per-frame systems, each in its slot; the slot census reads them through this,
/// with no file armed.
pub(crate) fn train_systems(app: &mut App) {
    // The file runs once, so in the game VM: the boot VM a world entry starts under has no
    // frames to run it in.
    app.add_systems(
        Update,
        (
            drive.run_if(crate::ui_host::script::ingame_ui_up),
            keep_on_top,
        )
            .in_set(crate::game_loop::Probe::Act),
    )
    .add_systems(
        PreUpdate,
        press_keys
            .after(bevy::input::InputSystems)
            // After the loading cover empties every button plane, so the press survives.
            .after(crate::ui_host::loading_screen::CoverInput),
    );
}

#[derive(Resource, Default)]
struct Train {
    path: String,
    chunk: String,
    /// The VM session the verbs are installed in; `0` matches none.
    installed_vm: u64,
    /// When we were first in the world, in real seconds.
    ready_at: Option<f32>,
    started: bool,
    exiting: bool,
}

/// Keeps the session's window above every other: macOS draws a fully covered window about once
/// a second, and a session played at that rate is no profile of play. Written only on change,
/// which re-applies the window's whole state through winit.
fn keep_on_top(mut windows: Query<&mut Window, With<bevy::window::PrimaryWindow>>) {
    let level = bevy::window::WindowLevel::AlwaysOnTop;
    if let Ok(mut window) = windows.single_mut() {
        if window.window_level != level {
            window.window_level = level;
        }
    }
}

/// Installs the verbs into each new in-game VM, runs the file once, and quits when it asks.
fn drive(world: &mut World) {
    if let Some(ok) = asks(|a| a.exit.take()) {
        quit(world, ok);
    }
    let Some(mut script) = world
        .get_non_send_resource::<benilla_ui::script::UiScript>()
        .map(benilla_ui::script::UiScript::share)
    else {
        return;
    };
    let in_world = world
        .query_filtered::<(), With<benilla_session::net::SelfPlayer>>()
        .iter(world)
        .next()
        .is_some();
    let pose = world
        .get_resource::<crate::player::Player>()
        .filter(|p| in_world && p.active)
        .map(|p| {
            let [x, y, z] = benilla_assets::coords::bevy_to_wow(p.pos);
            [x, y, z, p.facing().rem_euclid(std::f32::consts::TAU)]
        });
    *POSE.lock().unwrap_or_else(|e| e.into_inner()) = pose;
    if !in_world {
        return;
    }
    let now = world.resource::<Time<bevy::time::Real>>().elapsed_secs();
    let mut train = world.resource_mut::<Train>();
    if train.installed_vm != script.session() {
        train.installed_vm = script.session();
        install_verbs(&script);
    }
    if train.started || now < *train.ready_at.get_or_insert(now) + SETTLE_SECS {
        return;
    }
    train.started = true;
    let (path, chunk) = (train.path.clone(), std::mem::take(&mut train.chunk));
    info!("train: running {path}");
    let ran = crate::ui_host::script::safe_world::lend_to(world, &mut script, |s| s.run(&chunk));
    if let Err(e) = ran {
        error!(
            "train: FATAL — {path}: {}",
            benilla_ui::script::lua_message(&e)
        );
        quit(world, false);
    }
}

/// Quits as the game's own exit does, so a training build writes its counters, with a backstop on
/// its own thread: `AppExit` stops `Update`, and a teardown hang would leave the client up.
fn quit(world: &mut World, ok: bool) {
    let mut train = world.resource_mut::<Train>();
    if train.exiting {
        return;
    }
    train.exiting = true;
    info!("train: exiting, {}", if ok { "done" } else { "failed" });
    world.write_message(if ok {
        AppExit::Success
    } else {
        AppExit::from_code(1)
    });
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(10));
        std::process::exit(if ok { 0 } else { 1 });
    });
}

fn install_verbs(script: &benilla_ui::script::UiScript) {
    let lua = script.lua();
    let globals = lua.globals();
    let set = |name: &str, f: mlua::Result<mlua::Function>| {
        if let Err(e) = f.and_then(|f| globals.set(name, f)) {
            error!("train: installing {name}: {e}");
        }
    };
    for (name, down) in [("TrainKeyDown", true), ("TrainKeyUp", false)] {
        set(
            name,
            lua.create_function(move |_, key: String| {
                asks(|a| a.keys.push((key, down)));
                Ok(())
            }),
        );
    }
    set(
        "TrainPos",
        lua.create_function(|_, ()| {
            Ok(match *POSE.lock().unwrap_or_else(|e| e.into_inner()) {
                Some([x, y, z, facing]) => (Some(x), Some(y), Some(z), Some(facing)),
                None => (None, None, None, None),
            })
        }),
    );
    set(
        "TrainLog",
        lua.create_function(|_, text: String| {
            info!("train: {text}");
            Ok(())
        }),
    );
    set(
        "TrainExit",
        lua.create_function(|_, ok: Option<bool>| {
            asks(|a| {
                a.exit.get_or_insert(ok.unwrap_or(false));
            });
            Ok(())
        }),
    );
}

fn press_keys(mut keys: ResMut<ButtonInput<KeyCode>>, mut events: MessageWriter<KeyboardInput>) {
    press(
        asks(|a| std::mem::take(&mut a.keys)),
        &mut keys,
        &mut events,
    );
}

/// Presses and releases the named keys as the OS would deliver them, before the frame's readers:
/// through `ButtonInput` for the held-state readers and a raw [`KeyboardInput`] message for the
/// binding dispatch's press and release edges. A key already in the asked state is left alone.
pub(crate) fn press(
    asked: Vec<(String, bool)>,
    keys: &mut ButtonInput<KeyCode>,
    events: &mut MessageWriter<KeyboardInput>,
) {
    for (name, down) in asked {
        let Some(key) = key_by_name(&name) else {
            warn!("synthetic key: no key named {name:?}");
            continue;
        };
        if keys.pressed(key) == down {
            continue;
        }
        let state = if down {
            keys.press(key);
            bevy::input::ButtonState::Pressed
        } else {
            keys.release(key);
            bevy::input::ButtonState::Released
        };
        events.write(KeyboardInput {
            key_code: key,
            logical_key: bevy::input::keyboard::Key::Unidentified(
                bevy::input::keyboard::NativeKey::Unidentified,
            ),
            state,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        });
    }
}

/// The key names a synthetic press takes: the verbs here, `WOW_PROBE_KEY` and a stretch's.
pub(crate) fn key_by_name(name: &str) -> Option<KeyCode> {
    Some(match name {
        "Space" => KeyCode::Space,
        // A movie frame's skip key, beside SPACE and ENTER.
        "Escape" => KeyCode::Escape,
        "W" => KeyCode::KeyW,
        "A" => KeyCode::KeyA,
        "S" => KeyCode::KeyS,
        "D" => KeyCode::KeyD,
        "Q" => KeyCode::KeyQ,
        "E" => KeyCode::KeyE,
        "X" => KeyCode::KeyX,
        "Z" => KeyCode::KeyZ,
        "Tab" => KeyCode::Tab,
        // TOGGLEAUTORUN's 1.12 default; with `WOW_PROBE_LOOK` it scripts a drive.
        "NumLock" => KeyCode::NumLock,
        // The nameplate toggles: `V`, `Shift`+`V`, `Ctrl`+`V`.
        "V" => KeyCode::KeyV,
        // The window toggles a session opens (TOGGLEBACKPACK, TOGGLEWORLDMAP,
        // TOGGLECHARACTER0) and the first action buttons, by their defaults.
        "B" => KeyCode::KeyB,
        "M" => KeyCode::KeyM,
        "C" => KeyCode::KeyC,
        "1" => KeyCode::Digit1,
        "2" => KeyCode::Digit2,
        "3" => KeyCode::Digit3,
        "4" => KeyCode::Digit4,
        // Free-fly is the dev chord (`Ctrl`+`Shift`) + `F` (`player/mod.rs`); a held `Ctrl` is its ×5
        // speed boost (`camera.rs`).
        "F" => KeyCode::KeyF,
        // TOGGLERUN's default.
        "NumpadDivide" => KeyCode::NumpadDivide,
        "Ctrl" => KeyCode::ControlLeft,
        "Shift" => KeyCode::ShiftLeft,
        // The cost pill's toggle, dev chord + `P` (`perf::hud::toggle_hud`); it starts hidden.
        "P" => KeyCode::KeyP,
        // Text editing: `EditBox` has no Lua deletion API, so caret and deletion need real keys,
        // alone or under a held `Ctrl`.
        "K" => KeyCode::KeyK,
        "N" => KeyCode::KeyN,
        "U" => KeyCode::KeyU,
        "Backspace" => KeyCode::Backspace,
        "Delete" => KeyCode::Delete,
        "Left" => KeyCode::ArrowLeft,
        "Right" => KeyCode::ArrowRight,
        "Home" => KeyCode::Home,
        "End" => KeyCode::End,
        // Enter at character select enters the world (`char_select::input`): `/logout` then
        // `Enter` is a relog in one process, since `WOW_CHAR` applies once (`run_mode`).
        "Enter" => KeyCode::Enter,
        // The SCREENSHOT binding's key; a Lua `TakeScreenshot()` skips the binding. On macOS it
        // arrives as F13 (`bindings::chord`'s fold) under the same token.
        "PrintScreen" => KeyCode::PrintScreen,
        _ => return None,
    })
}
