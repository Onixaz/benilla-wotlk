//! Characterization of the sound, music and camera-view verbs (#1392 batch 3): when each call's
//! request reaches the engine, against the call that made it, through whole frames with the stock
//! UI. The engine's side is read off the UI sound record ([`crate::sound::ui::played`]) and the
//! CVar registry.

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

/// `PlaySound` and `PlaySoundFile` queue their play inside the call, and the frame's UI drain plays
/// it after the tick; a number names its kit by its decimal spelling. `PlaySoundFile` answers 1.
#[test]
fn a_sound_verb_queues_in_its_call_and_plays_at_the_frames_drain() {
    let Some(mut rig) = rig(&[]) else { return };
    let answer = call(
        &mut rig,
        r#"PlaySound("igMainMenuOpen"); PlaySound(841)
           return tostring(PlaySoundFile("Sound\\Doodad\\BellTollHorde.wav"))"#,
    );
    assert_eq!(answer, "1");
    assert_eq!(
        played::take(),
        Vec::<String>::new(),
        "nothing plays in the call"
    );
    rig.run(1);
    assert_eq!(
        played::take(),
        [
            r#"KitName("igMainMenuOpen")"#,
            r#"KitName("841")"#,
            r#"File("Sound\\Doodad\\BellTollHorde.wav")"#,
        ]
    );
}

/// `PlayMusic` and `StopMusic` answer nothing and queue in call order; the render's Lua music
/// slot takes them.
#[test]
fn the_music_verbs_queue_in_call_order_and_play_at_the_render() {
    let Some(mut rig) = rig(&[]) else { return };
    let answer = call(
        &mut rig,
        r#"local a = table.getn({PlayMusic("Sound\\Music\\x.mp3")})
           local b = table.getn({StopMusic()})
           return a .. "/" .. b"#,
    );
    assert_eq!(answer, "0/0");
    assert_eq!(
        played::take(),
        Vec::<String>::new(),
        "nothing plays in the call"
    );
    rig.run(1);
    assert_eq!(
        played::take(),
        [r#"Music(Play("Sound\\Music\\x.mp3"))"#, "Music(Stop)"]
    );
}

/// `Sound_GameSystem_RestartSoundSystem` queues; the frame's drain restarts the engine. The
/// driver count the panel reads is the engine's cache, fed into the VM.
#[test]
fn the_sound_restart_queues_and_the_drain_restarts() {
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
    assert_eq!(
        played::take(),
        Vec::<String>::new(),
        "no restart in the call"
    );
    rig.run(1);
    assert_eq!(played::take(), ["Restart"]);
}

/// A pickup and its drop in one call change nothing a frame's watch sees: no gesture sound plays.
/// One per frame plays its gain, then its loss, each at that frame's drain.
#[test]
fn a_cursor_gesture_plays_at_the_frames_watch() {
    let Some(mut rig) = rig(&[(FIELD_PLAYER_FIELD_COINAGE, 500)]) else {
        return;
    };
    let held = call(
        &mut rig,
        "PickupPlayerMoney(100) local h = CursorHasMoney() DropCursorMoney() return tostring(h)",
    );
    assert_eq!(held, "1", "the coins went up");
    rig.run(1);
    assert_eq!(
        played::take(),
        Vec::<String>::new(),
        "the watch saw no change"
    );
    call(&mut rig, "PickupPlayerMoney(100) return ''");
    assert_eq!(played::take(), Vec::<String>::new(), "nothing in the call");
    rig.run(1);
    assert_eq!(played::take(), ["Kit(895)"]);
    call(&mut rig, "DropCursorMoney() return ''");
    rig.run(1);
    assert_eq!(played::take(), ["Kit(895)"]);
}

/// `SetView` and `SaveView` queue; the world update's drain moves the camera and writes the view
/// CVars, after the call.
#[test]
fn a_view_verb_queues_and_the_world_update_applies_it() {
    let Some(mut rig) = rig(&[]) else { return };
    let before = host_cvar(&rig, "cameraView");
    call(&mut rig, "SetView(4) SaveView(3) return ''");
    assert_eq!(host_cvar(&rig, "cameraView"), before, "not in the call");
    assert_eq!(host_cvar(&rig, "cameraDistanceC"), "5.55");
    rig.run(1);
    assert_eq!(host_cvar(&rig, "cameraView"), "4");
    assert_eq!(host_cvar(&rig, "cameraDistanceC"), "13.880000");
}
