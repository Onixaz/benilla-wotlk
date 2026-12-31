//! The sound bindings: `PlaySound`, `PlaySoundFile`, `PlayMusic` and `StopMusic` each play inside
//! their call, through the host's applier ([`super::calls::make`]), as 12340's play the kit or the
//! file before they return (`0x9858da`, `0x9859ef`, `0x98598f`, `0x985a10`).
//!
//! `PlaySound` takes a kit id or a kit name: a number, a numeric string included, is the kit id
//! truncated toward zero (`0x9858c0`-`0x9858da`), anything else a string looked up by name
//! (`0x98591b`). It answers nothing; `PlaySoundFile` and `PlayMusic` answer 1 whatever the play
//! did (`0x9859f4`, `0x985994`).
//!
//! The music pair drives its own slot: the reference gives Lua a stream of its own beside the zone
//! track's, one of the client's two endlessly looping streams. `PlayMusic` plays on it
//! (`0x98598f` -> `0x4c9110`) and `StopMusic` fades it out (`0x985a10` -> `0x4c8680`), both
//! through one [`MusicRequest`] applier.

use mlua::{Lua, Value};

use super::calls::{self, ScriptCall};

/// One UI sound the host plays 2D, inside the call that made it.
#[derive(Clone, Debug, PartialEq)]
pub enum SoundRequest {
    /// A kit by name: `PlaySound("name")` (`0x4ccaa0`) and the cursor's grab, drop and coin kits
    /// through the by-name play (`0x520a2a`, `0x5193c6`, `0x5208c8` -> `0x4c74a0`).
    KitName(String),
    /// A kit by id: `PlaySound(id)` (`0x9858da`).
    KitId(i32),
    /// `PlaySoundFile("path")`: a file path, no kit.
    File(String),
    /// An item's pickup kit off its sound group, by item id: the cursor's item set (`0x520861`,
    /// `0x520d9b`).
    ItemPickup(u32),
    /// An item's put-down kit off its sound group, by item id (`0x4d0020` with 1): the cursor's
    /// clear (`0x5192f9`, `0x5193a7`) and the trade's remove click and add (`0x587a7e`, `0x58792a`).
    ItemPutDown(u32),
    /// A displayed line's sound, by its catalog key: the row's error speech (`0x52172d`) or its
    /// kit (`0x521765`), at the display call ahead of the line's event.
    Message(&'static str),
}

/// One `PlayMusic` or `StopMusic`, for the app's Lua music slot.
#[derive(Clone, Debug, PartialEq)]
pub enum MusicRequest {
    /// `PlayMusic("path")`: start the caller's looping stream.
    Play(String),
    /// `StopMusic()`: fade the caller's stream out and clear its flag (`0x4c8680`).
    Stop,
}

/// Play `sound` at this step, inside the call over the host's lent state; with nothing lent it is
/// a lost verb. A kit with no place in the world is dropped while the UI loads (`0x4c6c11`); a file
/// is not (`0x4c9110`). The caller holds no model borrow.
pub(crate) fn play(lua: &Lua, sound: SoundRequest) {
    let file = matches!(sound, SoundRequest::File(_));
    if !file && super::model_mut_of(lua).sound_suppression != 0 {
        return;
    }
    calls::make(lua, ScriptCall::Sound(sound));
}

impl super::UiScript {
    /// A test's engine device cache, read where no view is lent.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_sound_output_drivers(&mut self, drivers: Option<Vec<String>>) {
        self.model_mut().fixture_sound_drivers = drivers;
    }

    /// Play a kit by name from the app side, for the UI sounds the client plays from C++ (the
    /// target setter's `igCharacterSelect`, `0x524eef`) that no Lua handler or message row owns.
    pub fn play_sound_kit(&mut self, name: &str) {
        play(self.lua(), SoundRequest::KitName(name.to_string()));
    }

    /// The sounds made where no host was lent, as a fixture recorded them in call order.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_sounds(&mut self) -> Vec<SoundRequest> {
        self.take_calls_where(|c| match c {
            ScriptCall::Sound(s) => Some(s.clone()),
            _ => None,
        })
    }

    /// How many sound restarts were made where no host was lent, taken.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_sound_restarts(&mut self) -> usize {
        self.take_calls_where(|c| matches!(c, ScriptCall::RestartSound).then_some(()))
            .len()
    }

    /// The music verbs made where no host was lent, as a fixture recorded them in call order.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_music_calls(&mut self) -> Vec<MusicRequest> {
        self.take_calls_where(|c| match c {
            ScriptCall::Music(m) => Some(m.clone()),
            _ => None,
        })
    }
}

/// Register the sound and music globals.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    install_drivers(lua)?;
    lua.globals().set(
        "PlaySoundFile",
        // `lua_isstring`, so a number is a file name, else the usage literal; the file plays in the
        // call (`0x9859ef` -> `0x4c9110`) and the verb answers 1 whatever it did (`0x9859f4`).
        lua.create_function(|lua, args: mlua::MultiValue| {
            let path = super::binding_abi::string_arg(
                lua,
                args.front().cloned().unwrap_or(Value::Nil),
                "Usage: PlaySoundFile(\"soundfile\")",
            )?;
            play(lua, SoundRequest::File(path));
            Ok(1)
        })?,
    )?;
    lua.globals().set(
        "PlaySound",
        // `lua_isnumber` first: a number plays its kit id, truncated (`0x9858c0`-`0x9858da`); then
        // `lua_isstring`, a kit name (`0x9858e9`-`0x985921`), else the usage literal. No return
        // value on any path.
        lua.create_function(|lua, args: mlua::MultiValue| {
            let arg = args.front().cloned().unwrap_or(Value::Nil);
            if let Some(n) = lua.coerce_number(arg.clone()).ok().flatten() {
                play(lua, SoundRequest::KitId(super::binding_abi::ftol(n)));
                return Ok(());
            }
            let name = super::binding_abi::string_arg(lua, arg, "Usage: PlaySound(\"sound\")")?;
            play(lua, SoundRequest::KitName(name));
            Ok(())
        })?,
    )?;
    lua.globals().set(
        "PlayMusic",
        lua.create_function(|lua, args: mlua::MultiValue| {
            // `lua_isstring`, then `lua_tostring`, so a number becomes a file name and anything
            // else raises this literal; the path goes to the file layer verbatim, in the call
            // (`0x98598f`), and the verb answers 1 (`0x985994`).
            let path = super::binding_abi::string_arg(
                lua,
                args.front().cloned().unwrap_or(Value::Nil),
                "Usage: PlayMusic(\"music\")",
            )?;
            calls::make(lua, ScriptCall::Music(MusicRequest::Play(path)));
            Ok(1)
        })?,
    )?;
    lua.globals().set(
        "StopMusic",
        // Reads no argument, so an extra one is ignored; the stop runs in the call (`0x985a10`).
        lua.create_function(|lua, ()| {
            calls::make(lua, ScriptCall::Music(MusicRequest::Stop));
            Ok(())
        })?,
    )
}

/// The engine's cached output devices after its last init, read at the call (`0x879290`, `0x8792b0`):
/// `None` with no engine, or where no host is lent.
fn output_drivers(lua: &Lua) -> Option<Vec<String>> {
    match super::live::read_live(|l| l.sound_output_drivers()) {
        Some(drivers) => drivers,
        #[cfg(any(test, feature = "fixtures"))]
        None => super::model_mut_of(lua).fixture_sound_drivers.clone(),
        #[cfg(not(any(test, feature = "fixtures")))]
        None => {
            let _ = lua;
            None
        }
    }
}

/// The sound table's driver and voice verbs (table `0xb2d928`). The game system's output devices
/// are the engine's cache, read live ([`output_drivers`]).
///
/// Deviation: benilla has no voice chat, a maintainer's call, since no 3.3.5a server runs the
/// voice service. The input and chat systems list no device and the voice loopback never runs;
/// the server's voice flag reads off ([`install_voice`]), so the stock UI never shows them.
fn install_drivers(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    // `Sound_GameSystem_GetNumOutputDrivers` (`0x985c70`): the cached count, the host's devices
    // plus "System Default" (the engine's cached driver count, `0x985c76` -> `0x879290`); 0 with no engine.
    g.set(
        "Sound_GameSystem_GetNumOutputDrivers",
        lua.create_function(|lua, _: mlua::MultiValue| {
            Ok(output_drivers(lua).map_or(0.0, |d| (d.len() + 1) as f64))
        })?,
    )?;
    // `Sound_GameSystem_GetOutputDriverNameByIndex` (`0x985ca0`): a number or the usage error, its
    // `lua_tointeger` (`0x985cd5`), then `0x4c5af0`, which clamps a negative index to 0 (`0x4c5af6`),
    // and the sound interface's cached driver name (`0x8792b0`): 0 is `SYSTEM_DEFAULT`'s text, `i`
    // the host's device `i - 1`. Deviation: an index past the cache reads "" where the reference
    // reads past its array.
    g.set(
        "Sound_GameSystem_GetOutputDriverNameByIndex",
        lua.create_function(|lua, index: Value| {
            let index = super::binding_abi::tointeger_arg(
                lua,
                index,
                "Usage: Sound_GetOutputDriverNameByIndex(OutputDriverIndex)",
            )?
            .max(0);
            let name = match (output_drivers(lua), index) {
                (None, _) => Some(String::new()),
                (Some(_), 0) => None,
                (Some(d), i) => Some(
                    usize::try_from(i - 1)
                        .ok()
                        .and_then(|i| d.get(i))
                        .cloned()
                        .unwrap_or_default(),
                ),
            };
            let name = name.unwrap_or_else(|| super::get_text::global_text(lua, "SYSTEM_DEFAULT"));
            lua.create_string(name)
        })?,
    )?;
    // The voice systems' counts: no device.
    for name in [
        "Sound_GameSystem_GetNumInputDrivers",
        "Sound_ChatSystem_GetNumOutputDrivers",
        "Sound_ChatSystem_GetNumInputDrivers",
    ] {
        g.set(name, lua.create_function(|_, _: mlua::MultiValue| Ok(0.0))?)?;
    }
    // Their names by index: a number or the usage error, then "".
    for (name, usage) in [
        (
            "Sound_GameSystem_GetInputDriverNameByIndex",
            "Usage: Sound_GameSystem_GetInputDriverNameByIndex(InputDriverIndex)",
        ),
        (
            "Sound_ChatSystem_GetOutputDriverNameByIndex",
            "Usage: Sound_ChatSystem_GetOutputDriverNameByIndex(OutputDriverIndex)",
        ),
        (
            "Sound_ChatSystem_GetInputDriverNameByIndex",
            "Usage: Sound_ChatSystem_GetInputDriverNameByIndex(InputDriverIndex)",
        ),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, index: Value| {
                if lua.coerce_number(index)?.is_none() {
                    return Err(mlua::Error::runtime(usage));
                }
                lua.create_string("")
            })?,
        )?;
    }
    // `Sound_GameSystem_RestartSoundSystem` (`0x985d30`): the sound interface's shutdown then its
    // init, inside the call (`0x985d32`, `0x985d43`).
    g.set(
        "Sound_GameSystem_RestartSoundSystem",
        lua.create_function(|lua, _: mlua::MultiValue| {
            calls::make(lua, ScriptCall::RestartSound);
            Ok(())
        })?,
    )?;
    // The voice loopback (`0x985d50`-`0x985ef0`): with no voice chat nothing records or plays.
    for name in [
        "VoiceChat_StopCapture",
        "VoiceChat_StartCapture",
        "VoiceChat_StopRecordingLoopbackSound",
        "VoiceChat_PlayLoopbackSound",
        "VoiceChat_StopPlayingLoopbackSound",
        "VoiceChat_ActivatePrimaryCaptureCallback",
    ] {
        g.set(name, lua.create_function(|_, _: mlua::MultiValue| Ok(()))?)?;
    }
    g.set(
        "VoiceChat_RecordLoopbackSound",
        lua.create_function(|lua, seconds: Value| {
            if lua.coerce_number(seconds)?.is_none() {
                return Err(mlua::Error::runtime(
                    "Usage: VoiceChat_RecordLoopbackSound(MaxRecordTimeInSeconds)",
                ));
            }
            Ok(())
        })?,
    )?;
    for name in [
        "VoiceChat_IsRecordingLoopbackSound",
        "VoiceChat_IsPlayingLoopbackSound",
        "VoiceChat_GetCurrentMicrophoneSignalLevel",
    ] {
        g.set(name, lua.create_function(|_, _: mlua::MultiValue| Ok(0.0))?)?;
    }
    Ok(())
}

/// The in-game voice verbs (the chat frame's and the voice client's tables), which the glue does
/// not have.
///
/// Deviation: benilla has no voice chat (see [`install_drivers`]), so these answer as the reference
/// does on a server that offers none, whatever `SMSG_FEATURE_SYSTEM_STATUS` says: the Voice page
/// is never added (`AudioOptionsVoicePanel_OnEvent`) and the voice CVars save without effect.
pub(super) fn install_voice(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    // `IsVoiceChatAllowedByServer` (`0x4fccb0`, the server's flag `[0xbcf004]`),
    // `IsVoiceChatEnabled` (`0x4fcbf0`, that flag and a voice session) and
    // `VoiceIsDisabledByClient` (`0x7dc910`): nil, voice off.
    for name in [
        "IsVoiceChatAllowedByServer",
        "IsVoiceChatEnabled",
        "VoiceIsDisabledByClient",
    ] {
        g.set(
            name,
            lua.create_function(|_, _: mlua::MultiValue| Ok(Value::Nil))?,
        )?;
    }
    // The device verbs (`0x7dab80`, `0x7dac40`, `0x7dacf0`, `0x7dae40`) return nothing while no
    // voice session `[0xd37d24]` exists.
    for name in [
        "VoiceEnumerateOutputDevices",
        "VoiceEnumerateCaptureDevices",
        "VoiceSelectOutputDevice",
        "VoiceSelectCaptureDevice",
    ] {
        g.set(
            name,
            lua.create_function(|_, _: mlua::MultiValue| Ok(mlua::MultiValue::new()))?,
        )?;
    }
    // `GetNumVoiceSessions` (`0x7db030`) counts the live voice sessions: none.
    g.set(
        "GetNumVoiceSessions",
        lua.create_function(|_, _: mlua::MultiValue| Ok(0))?,
    )?;
    // `GetVoiceSessionInfo(id)` (`0x7db0b0`): one nil, for a non-number and for an id no session
    // holds.
    g.set(
        "GetVoiceSessionInfo",
        lua.create_function(|_, _: mlua::MultiValue| Ok(Value::Nil))?,
    )?;
    // `GetNumVoiceSessionMembersBySessionID(id)` (`0x7db370`) and
    // `GetVoiceSessionMemberInfoBySessionID(id, member)` (`0x7deef0`): zero values for an id no
    // session holds.
    for name in [
        "GetNumVoiceSessionMembersBySessionID",
        "GetVoiceSessionMemberInfoBySessionID",
    ] {
        g.set(
            name,
            lua.create_function(|_, _: mlua::MultiValue| Ok(mlua::MultiValue::new()))?,
        )?;
    }
    // `GetActiveVoiceChannel` (`0x4fbd40`) and `GetVoiceCurrentSessionID` (`0x7db1f0`): nil while
    // no channel carries voice and no session is current.
    for name in ["GetActiveVoiceChannel", "GetVoiceCurrentSessionID"] {
        g.set(
            name,
            lua.create_function(|_, _: mlua::MultiValue| Ok(Value::Nil))?,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{MusicRequest, SoundRequest};
    use crate::script::UiScript;

    /// The UI load drops a kit by name and by id alike, and plays a file (`0x4c6c11`, `0x4c9110`);
    /// scopes nest.
    #[test]
    fn the_ui_load_drops_a_kit_by_name_and_by_id() {
        let mut s = UiScript::new().unwrap();
        let calls = r#"PlaySound(1234) PlaySound("igMainMenuOpen") PlaySoundFile("a.wav")"#;
        let file = SoundRequest::File("a.wav".into());
        s.push_sound_suppression();
        s.push_sound_suppression();
        s.run(calls).unwrap();
        assert_eq!(s.take_sounds(), std::slice::from_ref(&file));
        s.pop_sound_suppression();
        s.run(calls).unwrap();
        assert_eq!(s.take_sounds(), std::slice::from_ref(&file), "still inside");
        s.pop_sound_suppression();
        s.run(calls).unwrap();
        assert_eq!(s.take_sounds().len(), 3, "the outermost exit plays again");
    }

    /// `PlaySound` answers nothing: a number, or a numeric string, plays its kit id truncated
    /// (`0x9858c0`-`0x9858da`), a string its kit by name (`0x98591b`). `PlaySoundFile` answers 1
    /// (`0x9859f4`). Where no host is lent each waits in call order.
    #[test]
    fn playsound_plays_a_kit_id_or_a_name_and_answers_nothing() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.arity("PlaySound(1234)").unwrap(), 0);
        assert_eq!(s.arity(r#"PlaySound("GAMEOBJECT_DOOROPEN")"#).unwrap(), 0);
        // Further arguments are never read.
        s.run(r#"PlaySound(841.9, "SFX", true) PlaySound("12")"#)
            .unwrap();
        assert_eq!(
            s.eval::<(i64, bool)>(
                r#"local n = table.getn({PlaySoundFile("Sound\\Doodad\\BellTollHorde.wav")})
                   return n, PlaySoundFile(12) == 1"#
            )
            .unwrap(),
            (1, true)
        );

        assert_eq!(
            s.take_sounds(),
            vec![
                SoundRequest::KitId(1234),
                SoundRequest::KitName("GAMEOBJECT_DOOROPEN".into()),
                SoundRequest::KitId(841),
                SoundRequest::KitId(12),
                SoundRequest::File("Sound\\Doodad\\BellTollHorde.wav".into()),
                SoundRequest::File("12".into()),
            ]
        );
        assert!(s.take_sounds().is_empty());

        for (call, usage) in [
            ("PlaySound()", r#"Usage: PlaySound("sound")"#),
            ("PlaySound({})", r#"Usage: PlaySound("sound")"#),
            ("PlaySound(true)", r#"Usage: PlaySound("sound")"#),
            ("PlaySoundFile()", r#"Usage: PlaySoundFile("soundfile")"#),
            ("PlaySoundFile(nil)", r#"Usage: PlaySoundFile("soundfile")"#),
        ] {
            let e = s.run(call).expect_err(call).to_string();
            assert!(e.contains(usage), "{call}: {e}");
        }
        assert!(s.take_sounds().is_empty(), "a raise plays nothing");
    }

    /// With the host lent each play is applied inside its call, in order.
    #[test]
    fn a_sound_verb_plays_inside_its_call() {
        let mut s = UiScript::new().unwrap();
        crate::script::tick::fired::take();
        crate::script::calls::in_call::run(
            &mut s,
            None,
            r#"PlaySound("igMainMenuOpen") PlaySound(841) PlayMusic("x.mp3") StopMusic()
               Sound_GameSystem_RestartSoundSystem()"#,
        );
        assert_eq!(
            crate::script::tick::fired::names(),
            [
                r#"APPLIED Sound(KitName("igMainMenuOpen"))"#,
                "APPLIED Sound(KitId(841))",
                r#"APPLIED Music(Play("x.mp3"))"#,
                "APPLIED Music(Stop)",
                "APPLIED RestartSound",
            ]
        );
        assert!(s.take_sounds().is_empty() && s.take_music_calls().is_empty());
    }

    /// `PlayMusic` answers 1 (`0x985994`), `StopMusic` nothing (`0x985a15`); where no host is
    /// lent they wait in call order.
    #[test]
    fn the_music_pair_waits_in_call_order_and_playmusic_answers_one() {
        let mut s = UiScript::new().unwrap();
        // Counted with `table.getn`: Lua 5.0 has no `select`.
        let (played, stopped): (usize, usize) = s
            .eval(
                r#"return table.getn({PlayMusic("Sound\\Music\\x.mp3")}),
                          table.getn({StopMusic()})"#,
            )
            .unwrap();
        assert_eq!((played, stopped), (1, 0));
        assert_eq!(s.eval::<i64>(r#"return PlayMusic("y.mp3")"#).unwrap(), 1);
        s.run("StopMusic()").unwrap();
        assert_eq!(
            s.take_music_calls(),
            vec![
                MusicRequest::Play("Sound\\Music\\x.mp3".into()),
                MusicRequest::Stop,
                MusicRequest::Play("y.mp3".into()),
                MusicRequest::Stop,
            ]
        );
        assert!(s.take_music_calls().is_empty());
        assert!(s.take_sounds().is_empty());
    }

    #[test]
    fn playmusic_takes_a_string_or_a_number_and_stopmusic_takes_anything() {
        let mut s = UiScript::new().unwrap();
        assert!(s.run("PlayMusic()").is_err());
        assert!(s.run("PlayMusic(nil)").is_err());
        assert!(s.run("PlayMusic(true)").is_err());
        assert!(s.run("PlayMusic({})").is_err());
        assert!(s.take_music_calls().is_empty(), "a raise plays nothing");

        // The reference asks the file layer for `"42"` and plays nothing.
        s.run("PlayMusic(42)").unwrap();
        s.run("StopMusic(1, 2)").unwrap();
        assert_eq!(
            s.take_music_calls(),
            vec![MusicRequest::Play("42".into()), MusicRequest::Stop]
        );
    }

    /// The stock device dropdown's reads: "System Default" at 0, then the engine's cache read at
    /// the call; nothing with no engine.
    #[test]
    fn the_output_drivers_are_system_default_then_the_engines_devices() {
        use crate::script::live::{lending, TestView};
        let s = UiScript::new().unwrap();
        s.run("SYSTEM_DEFAULT = 'System Default'").unwrap();
        let mut none = TestView::default();
        lending(&mut none, || {
            assert_eq!(
                s.eval::<f64>("return Sound_GameSystem_GetNumOutputDrivers()")
                    .unwrap(),
                0.0
            );
            assert_eq!(
                s.eval::<String>("return Sound_GameSystem_GetOutputDriverNameByIndex(0)")
                    .unwrap(),
                ""
            );
        });
        let mut engine = TestView {
            sound_drivers: Some(vec!["Speakers".into(), "Headphones".into()]),
            ..Default::default()
        };
        lending(&mut engine, || {
            assert_eq!(
                s.eval::<f64>("return Sound_GameSystem_GetNumOutputDrivers()")
                    .unwrap(),
                3.0
            );
            for (index, name) in [
                ("0", "System Default"),
                ("1", "Speakers"),
                ("'2'", "Headphones"),
                // `lua_tointeger` (`0x985cd5`) rounds half to even: 1.5 is 2, 2.5 is 2 and 2.9
                // is 3, past the cache.
                ("1.5", "Headphones"),
                ("2.5", "Headphones"),
                ("2.9", ""),
                ("3", ""),
                // Outside 32 bits it is -2147483648, and `0x4c5af0` clamps every negative index
                // to 0 (`0x4c5af6`): "System Default".
                ("0/0", "System Default"),
                ("1/0", "System Default"),
                ("-1/0", "System Default"),
                ("2147483648", "System Default"),
                ("-2147483648", "System Default"),
                ("-1", "System Default"),
                ("-1.5", "System Default"),
            ] {
                assert_eq!(
                    s.eval::<String>(&format!(
                        "return Sound_GameSystem_GetOutputDriverNameByIndex({index})"
                    ))
                    .unwrap(),
                    name,
                    "{index}"
                );
            }
        });
        let e = s
            .run("Sound_GameSystem_GetOutputDriverNameByIndex()")
            .unwrap_err()
            .to_string();
        assert!(e.contains("Usage: Sound_GetOutputDriverNameByIndex(OutputDriverIndex)"));
    }

    /// The restart answers nothing; where no host is lent it waits as one call.
    #[test]
    fn the_restart_answers_nothing() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.arity("Sound_GameSystem_RestartSoundSystem()").unwrap(), 0);
        assert_eq!(
            s.take_script_calls(),
            [crate::script::ScriptCall::RestartSound]
        );
    }

    /// With no voice session the stock voice menu lists no rows and no channel carries voice.
    #[test]
    fn no_voice_session_lists_nothing() {
        let s = UiScript::new().unwrap();
        assert_eq!(s.eval::<i64>("return GetNumVoiceSessions()").unwrap(), 0);
        for call in ["GetVoiceSessionInfo(1)", "GetVoiceSessionInfo()"] {
            assert_eq!(s.arity(call).unwrap(), 1, "{call}: one nil (`0x7db0b0`)");
            assert!(s
                .eval::<Option<String>>(&format!("return {call}"))
                .unwrap()
                .is_none());
        }
        for call in [
            "GetNumVoiceSessionMembersBySessionID(1)",
            "GetNumVoiceSessionMembersBySessionID(nil)",
            "GetVoiceSessionMemberInfoBySessionID(1, 1)",
        ] {
            assert_eq!(s.arity(call).unwrap(), 0, "{call}: zero values");
        }
        // The stock pull-out roster's read (`ChannelFrame.lua:1020`).
        assert_eq!(
            s.eval::<i64>("return GetNumVoiceSessionMembersBySessionID(nil) or 0")
                .unwrap(),
            0
        );
        for verb in ["GetActiveVoiceChannel", "GetVoiceCurrentSessionID"] {
            assert_eq!(s.arity(&format!("{verb}()")).unwrap(), 1, "{verb}");
            assert!(s
                .eval::<Option<i64>>(&format!("return {verb}()"))
                .unwrap()
                .is_none());
        }
    }
}
