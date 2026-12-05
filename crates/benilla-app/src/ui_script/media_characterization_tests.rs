//! Characterization of the sound, music and camera-view verbs (#1392 batch 3): each acts inside
//! the call that made it, as 12340's do, through whole frames with the stock UI. The engine's side
//! is read off the UI sound record ([`crate::sound::ui::played`]) and the CVar registry.

use benilla_protocol::field::FIELD_PLAYER_FIELD_COINAGE;
use benilla_protocol::SessionEvent;

use super::characterization_tests::{self_values, Rig, ME, OBJECT_TYPE_PLAYER};
use crate::sound::ui::played;

/// Run `chunk` with the `World` lent, as a click's script call, and answer what it returns.
fn call(rig: &mut Rig, chunk: &str) -> String {
    super::live::with_live_world(rig.app.world_mut(), |s| s.eval::<String>(chunk))
        .expect("a VM")
        .expect("the chunk runs")
}

/// The host registry's value of `name`.
fn host_cvar(rig: &Rig, name: &str) -> String {
    rig.app
        .world()
        .resource::<crate::cvars::Cvars>()
        .get(name)
        .unwrap_or_default()
        .to_string()
}

/// A logged-in rig holding `fields` on our player, with the UI's own sounds of the login taken, so
/// the record starts empty.
fn rig(fields: &[(u16, u32)]) -> Option<Rig> {
    let mut rig = Rig::login(&[OBJECT_TYPE_PLAYER])?;
    rig.send(SessionEvent::ClientControl {
        mover: ME,
        allow_move: true,
    });
    rig.packets(vec![self_values(fields)], 2);
    played::take();
    Some(rig)
}

/// `PlaySound` and `PlaySoundFile` play inside their call (`0x9858da`, `0x985921`, `0x9859ef`); a
/// number is a kit id, truncated toward zero (`0x9858d4`). `PlaySoundFile` answers 1 (`0x9859f4`).
#[test]
fn a_sound_verb_plays_inside_its_call() {
    let Some(mut rig) = rig(&[]) else { return };
    let answer = call(
        &mut rig,
        r#"PlaySound("igMainMenuOpen"); PlaySound(841.7)
           return tostring(PlaySoundFile("Sound\\Doodad\\BellTollHorde.wav"))"#,
    );
    assert_eq!(answer, "1");
    assert_eq!(
        played::take(),
        [
            r#"KitName("igMainMenuOpen")"#,
            "KitId(841)",
            r#"File("Sound\\Doodad\\BellTollHorde.wav")"#,
        ],
        "each plays before its call returns"
    );
    rig.run(1);
    assert_eq!(
        played::take(),
        Vec::<String>::new(),
        "the frame plays nothing more"
    );
}

/// `PlayMusic` answers 1 (`0x985994`) and `StopMusic` nothing (`0x985a15`); each acts on the Lua
/// stream inside its call (`0x98598f`, `0x985a10`), in call order.
#[test]
fn the_music_verbs_act_inside_their_call() {
    let Some(mut rig) = rig(&[]) else { return };
    let answer = call(
        &mut rig,
        r#"local a = table.getn({PlayMusic("Sound\\Music\\x.mp3")})
           local b = table.getn({StopMusic()})
           return a .. "/" .. b"#,
    );
    assert_eq!(answer, "1/0");
    assert_eq!(
        played::take(),
        [r#"Music(Play("Sound\\Music\\x.mp3"))"#, "Music(Stop)"]
    );
    rig.run(1);
    assert_eq!(played::take(), Vec::<String>::new());
}

/// `Sound_GameSystem_RestartSoundSystem` shuts the engine down and inits it inside the call
/// (`0x985d32`, `0x985d43`). The driver count the panel reads is the engine's cache, read live.
#[test]
fn the_sound_restart_runs_inside_its_call() {
    let Some(mut rig) = rig(&[]) else { return };
    let count = call(
        &mut rig,
        "Sound_GameSystem_RestartSoundSystem() return tostring(Sound_GameSystem_GetNumOutputDrivers())",
    );
    let engine = rig
        .app
        .world()
        .get_non_send_resource::<crate::sound::SoundOutput>()
        .is_some_and(|o| o.mixer.is_some());
    let devices = rig
        .app
        .world()
        .resource::<crate::sound::engine::OutputDrivers>()
        .0
        .len();
    let want = if engine { devices + 1 } else { 0 };
    assert_eq!(count, want.to_string(), "the engine's cache");
    assert_eq!(played::take(), ["Restart"], "the restart ran in the call");
    rig.run(1);
    assert_eq!(played::take(), Vec::<String>::new());
}

/// The cursor's setters and clear play their kits inside the call: the money pickup's coin
/// (`0x5208c8`) and the clear's (`0x519332`), so a pickup and its drop in one call play both.
#[test]
fn a_cursor_gesture_plays_inside_its_call() {
    let Some(mut rig) = rig(&[(FIELD_PLAYER_FIELD_COINAGE, 500)]) else {
        return;
    };
    let held = call(
        &mut rig,
        "PickupPlayerMoney(100) local h = CursorHasMoney() DropCursorMoney() return tostring(h)",
    );
    assert_eq!(held, "1", "the coins went up");
    let coin = r#"KitName("LOOTWINDOWCOINSOUND")"#;
    assert_eq!(played::take(), [coin, coin]);
    rig.run(1);
    assert_eq!(
        played::take(),
        Vec::<String>::new(),
        "the frame plays nothing more"
    );
}

/// `SetView` and `SaveView` move the camera and write the view CVars inside their call
/// (`0x603a05`).
#[test]
fn a_view_verb_applies_inside_its_call() {
    let Some(mut rig) = rig(&[]) else { return };
    call(&mut rig, "SetView(4) SaveView(3) return ''");
    assert_eq!(host_cvar(&rig, "cameraView"), "4");
    assert_eq!(host_cvar(&rig, "cameraDistanceC"), "13.880000");
}

/// Pin: a `SetCVar` reaches the engine's table at the frame's CVar sync, after its call returns.
#[test]
fn a_setcvar_reaches_the_engine_table() {
    let Some(mut rig) = rig(&[]) else { return };
    call(&mut rig, r#"SetCVar("Sound_EnableSoftwareHRTF", "1") return ''"#);
    assert_eq!(host_cvar(&rig, "Sound_EnableSoftwareHRTF"), "0");
    rig.run(1);
    assert_eq!(host_cvar(&rig, "Sound_EnableSoftwareHRTF"), "1");
}

/// Pin: the sound restart in the same call as its panel's `SetCVar` reads the engine's table
/// before that write reaches it.
#[test]
fn the_sound_restart_reads_the_same_calls_setcvar() {
    let Some(mut rig) = rig(&[]) else { return };
    call(
        &mut rig,
        r#"SetCVar("Sound_EnableSoftwareHRTF", "1") Sound_GameSystem_RestartSoundSystem() return ''"#,
    );
    let hrtf = rig
        .app
        .world()
        .get_non_send_resource::<crate::sound::SoundOutput>()
        .map(|o| o.engine.hrtf);
    assert_eq!(hrtf, Some(false), "the restart read the old row");
}

/// Pin: a view verb's `cameraView` write is not what `GetCVar` answers in the same call.
#[test]
fn a_view_verb_is_what_getcvar_answers_in_its_call() {
    let Some(mut rig) = rig(&[]) else { return };
    let before = call(&mut rig, r#"return GetCVar("cameraView")"#);
    let inside = call(&mut rig, r#"SetView(4) return GetCVar("cameraView")"#);
    assert_eq!(inside, before);
    assert_eq!(host_cvar(&rig, "cameraView"), "4");
    rig.run(1);
    assert_eq!(call(&mut rig, r#"return GetCVar("cameraView")"#), "4");
}

/// Pin: `RestartGx` commits a latched row at the frame's end, after its call.
#[test]
fn restart_gx_commits_the_latched_rows() {
    let Some(mut rig) = rig(&[]) else { return };
    let seen = call(
        &mut rig,
        r#"SetCVar("gxTripleBuffer", "1") local a = GetCVar("gxTripleBuffer")
           RestartGx() return a .. "/" .. GetCVar("gxTripleBuffer")"#,
    );
    assert_eq!(seen, "0/0");
    assert_eq!(host_cvar(&rig, "gxTripleBuffer"), "0");
    rig.run(1);
    assert_eq!(host_cvar(&rig, "gxTripleBuffer"), "1");
}

/// Pin: an addon's `RegisterCVar` reaches the engine's table at the frame's CVar sync.
#[test]
fn register_cvar_reaches_the_engine_table() {
    let Some(mut rig) = rig(&[]) else { return };
    call(&mut rig, r#"RegisterCVar("pinAddonRow", "7") return ''"#);
    let row = |rig: &Rig| {
        rig.app
            .world()
            .resource::<crate::cvars::Cvars>()
            .get("pinAddonRow")
            .map(str::to_string)
    };
    assert_eq!(row(&rig), None);
    rig.run(1);
    assert_eq!(row(&rig).as_deref(), Some("7"));
}
