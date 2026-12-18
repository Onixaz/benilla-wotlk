//! The client-identity and script verbs: build, locale, realm, bind location and framerate, with
//! `RunScript` and `FrameXML_Debug`. The realm and bind location read slots the app pushes; the
//! framerate reads the world update's frame-time ring through the live view.

use mlua::{Lua, MultiValue, Value};

/// The 1.12.1 client's build identity, as the strings in its binary spell it.
pub(super) const VERSION: &str = "3.3.5";
pub(super) const BUILD: &str = "12340";
pub(super) const BUILD_DATE: &str = "Jun 24 2010";
/// `GetCodeInterfaceVersion()` (`0x5f4c10`), the TOC number the addon gate compares with.
pub(super) const INTERFACE_VERSION: f64 = 30300.0;

/// The world update's frame-time ring (`0x7831a0`): each frame's tick time in seconds, 30 slots,
/// `next` the slot the next frame writes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FrameTimes {
    pub times: [f32; 30],
    pub next: usize,
}

impl FrameTimes {
    /// Store one frame's tick time and step the index, wrapping at 30 (`0x7831bc`-`0x7831cf`).
    pub fn push(&mut self, seconds: f32) {
        self.times[self.next % 30] = seconds;
        self.next = (self.next + 1) % 30;
    }

    /// `0x77f440`: the 30 slots summed from `next`, times `0.033333335`; at least a millisecond
    /// gives its reciprocal, anything less 1000.
    pub fn framerate(&self) -> f64 {
        let mut total = 0.0_f64;
        for i in 0..30 {
            total += f64::from(self.times[(self.next + i) % 30]);
        }
        let average = total * f64::from(0.033_333_335_f32);
        if average >= f64::from(0.001_f32) {
            1.0 / average
        } else {
            1000.0
        }
    }
}

/// Which build of the 12340 client a VM answers as. The two differ in script: `IsMacClient`, the
/// `platform` a binding file's rows are kept for, and the Mac build's own verbs
/// ([`super::mac_client`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientOs {
    /// The Windows build, which benilla answers as on Windows and Linux.
    Pc,
    /// The Mac build.
    Mac,
}

impl ClientOs {
    /// The build this binary answers as: the Mac one on macOS, where the key engine names keys by
    /// the Mac key table.
    pub const NATIVE: ClientOs = if cfg!(target_os = "macos") {
        ClientOs::Mac
    } else {
        ClientOs::Pc
    };

    /// The `platform="…"` value whose binding rows this build keeps: the loader drops a row whose
    /// `platform` is anything else (`0x564470` compares with `"windows"`, the Mac build's
    /// `0x602e82` with `"mac"`).
    pub(crate) const fn binding_platform(self) -> &'static str {
        match self {
            ClientOs::Pc => "windows",
            ClientOs::Mac => "mac",
        }
    }

    /// `IsMacClient()`'s one value: nil on the PC build (`0x510b90`), the number 1 on the Mac
    /// build (its `0x506de0`, and `0x2c8f80` in the glue), which takes the stock UI's Mac arms.
    pub(crate) fn is_mac_client(self) -> Value {
        match self {
            ClientOs::Pc => Value::Nil,
            ClientOs::Mac => Value::Number(1.0),
        }
    }
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    let os = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data")
        .os;

    // `GetLocale()` (`0x4dbfd0`) returns the running locale's script name.
    g.set(
        "GetLocale",
        lua.create_function(|lua, ()| lua.create_string(crate::locale::script_name()))?,
    )?;
    g.set(
        "IsMacClient",
        lua.create_function(move |_, _: MultiValue| Ok(os.is_mac_client()))?,
    )?;
    if os == ClientOs::Mac {
        super::mac_client::install(lua)?;
    }
    // `GetExistingLocales()` (`0x511c80`): one string per installed locale, in the table's order.
    g.set(
        "GetExistingLocales",
        lua.create_function(|lua, _: MultiValue| {
            crate::locale::existing()
                .iter()
                .map(|name| lua.create_string(name).map(Value::String))
                .collect::<mlua::Result<MultiValue>>()
        })?,
    )?;
    // The other two platform answers, arguments ignored: `IsWindowsClient()` pushes the number 1
    // on the PC build and one nil on the Mac build (its `0x506dc0`); `IsLinuxClient()` one nil on
    // both.
    g.set(
        "IsWindowsClient",
        lua.create_function(move |_, _: MultiValue| {
            Ok(match os {
                ClientOs::Pc => Value::Number(1.0),
                ClientOs::Mac => Value::Nil,
            })
        })?,
    )?;
    g.set(
        "IsLinuxClient",
        lua.create_function(|_, _: MultiValue| Ok(Value::Nil))?,
    )?;

    // `GetDebugStats()` (`xor eax,eax; ret`): zero values, which `StatsFrame.lua:20` hands straight
    // to `SetText`.
    g.set(
        "GetDebugStats",
        lua.create_function(|_, _: MultiValue| Ok(MultiValue::new()))?,
    )?;

    // `OpeningCinematic()` (`0x5166f0`): sends an empty `CMSG_OPENING_CINEMATIC` (`0xf9`) inside
    // the call (`0x516727`) and returns nothing; the server may answer with
    // `SMSG_TRIGGER_CINEMATIC`. Arguments are ignored.
    g.set(
        "OpeningCinematic",
        lua.create_function(|lua, _: MultiValue| {
            super::live::send_in_call(lua, super::VerbSend::OpeningCinematic);
            Ok(())
        })?,
    )?;

    // `GameMovieFinished()` (`0x51d590`): the movie's stop inside the call, which sends
    // `CMSG_COMPLETE_MOVIE` while one is playing (`0x518870`); returns nothing. Arguments are
    // ignored.
    g.set(
        "GameMovieFinished",
        lua.create_function(|lua, _: MultiValue| {
            super::calls::make(lua, super::ScriptCall::GameMovieFinished);
            Ok(())
        })?,
    )?;

    // `UploadSettings()` (`0x511f90` -> `0x6b9c60`) and `DownloadSettings()` (`0x511fa0` ->
    // `0x6b9ca0`): flush pending account-data saves and upload or download every changed or
    // mismatched slot; zero results.
    g.set(
        "UploadSettings",
        lua.create_function(|lua, _: MultiValue| {
            super::calls::make(lua, super::ScriptCall::UploadSettings);
            Ok(())
        })?,
    )?;
    g.set(
        "DownloadSettings",
        lua.create_function(|lua, _: MultiValue| {
            super::calls::make(lua, super::ScriptCall::DownloadSettings);
            Ok(())
        })?,
    )?;

    // `ReportBug("description")` (`0x510930`, suggestion 0) and `ReportSuggestion("description")`
    // (`0x510980`, suggestion 1): `CMSG_BUG` (`0x6b22a0`), skipped on an empty description, sent
    // inside the call with the environment text built there.
    for (name, usage, suggestion) in [
        ("ReportBug", r#"Usage: ReportBug("description")"#, 0u32),
        (
            "ReportSuggestion",
            r#"Usage: ReportSuggestion("description")"#,
            1u32,
        ),
    ] {
        g.set(
            name,
            lua.create_function(move |lua, desc: Value| {
                let description = super::binding_abi::string_arg(lua, desc, usage)?;
                if !description.is_empty() {
                    let report = bug_report_ui(lua);
                    super::calls::make(
                        lua,
                        super::ScriptCall::ReportBug {
                            suggestion,
                            description,
                            report,
                        },
                    );
                }
                Ok(())
            })?,
        )?;
    }

    // Name declension (`0x511dd0`, `0x511e80`): outside ruRU the client has no declension sets
    // (`0x76dd40`, `0x76dd60`), so the count is 0 and `DeclineName` answers five nils. A ruRU
    // client declines by the Russian rule set behind them, which is unbuilt: it answers the same.
    g.set(
        "GetNumDeclensionSets",
        lua.create_function(|lua, args: MultiValue| {
            let name = args.front().cloned().unwrap_or(Value::Nil);
            super::binding_abi::string_arg(
                lua,
                name,
                r#"Usage: GetNumDeclensionSets("name", gender)"#,
            )?;
            Ok(0.0_f64)
        })?,
    )?;
    g.set(
        "DeclineName",
        lua.create_function(|lua, args: MultiValue| {
            let name = args.front().cloned().unwrap_or(Value::Nil);
            let set = args
                .get(2)
                .cloned()
                .and_then(|v| lua.coerce_number(v).ok().flatten());
            if super::binding_abi::string_arg(
                lua,
                name,
                r#"Usage: DeclineName("name", gender, declensionSet)"#,
            )
            .is_err()
                || set.is_none()
            {
                return Err(mlua::Error::runtime(
                    r#"Usage: DeclineName("name", gender, declensionSet)"#,
                ));
            }
            Ok(MultiValue::from_vec(vec![Value::Nil; 5]))
        })?,
    )?;

    // Three setters whose state has no reader here, so each takes its argument as the reference
    // does, never raising, and stores nothing; all return zero values.
    // - `SetEuropeanNumbers(flag)`: argument 1 read as a boolean defaulting to true, which turns on
    //   `FontString:SetText`'s digit-group pass. benilla's `SetText` has no such pass.
    // - `SetLayoutMode(mode)`: a number truncates into the UI root's `+0xcf8`, anything else stores
    //   1; read by the root's mouse handler for a frame-dragging mode benilla does not build.
    // - `SetConsoleKey(key)`: a one-character or named key becomes the console's toggle key, a
    //   non-string the default `0x30e`. benilla has no console screen.
    for name in ["SetEuropeanNumbers", "SetLayoutMode", "SetConsoleKey"] {
        g.set(
            name,
            lua.create_function(|_, _: MultiValue| Ok(MultiValue::new()))?,
        )?;
    }

    // `FrameXML_Debug([v])`: get-or-set of the XML loader's trace flag, which gates
    // `crate::loader::LoadReport::traces`. A Lua-truthy argument sets it, truncated toward zero, so
    // `FrameXML_Debug(0)` clears it; nil or false only reads. It returns the flag after the call.
    g.set(
        "FrameXML_Debug",
        lua.create_function(|lua, v: Value| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            let truthy = !matches!(v, Value::Nil | Value::Boolean(false));
            if truthy {
                // A value that will not coerce is 0, as `lua_tonumber` answers.
                let n = lua.coerce_number(v)?.unwrap_or(0.0);
                model.framexml_debug.set(n.trunc() as i32);
            }
            Ok(model.framexml_debug.get())
        })?,
    )?;

    // Version, build, date and the interface number: the in-game `GetBuildInfo` (`0x50f890`)
    // pushes three strings and a number, the glue one (`0x4dbe60`) five.
    g.set(
        "GetBuildInfo",
        lua.create_function(|lua, ()| {
            Ok(MultiValue::from_vec(vec![
                Value::String(lua.create_string(VERSION)?),
                Value::String(lua.create_string(BUILD)?),
                Value::String(lua.create_string(BUILD_DATE)?),
                Value::Number(INTERFACE_VERSION),
            ]))
        })?,
    )?;

    // `RunScript(text)` runs a chunk in the shared global state with full API access, no `setfenv`.
    // Its contract:
    // 1. The chunk name is the source itself: the one `lua_tostring` result is passed as both code
    //    and name to the script layer's execute, so an error renders `[string "…"]`, as
    //    `loadstring`'s default does.
    // 2. An argument that is neither a string nor a number, or is empty, is a silent no-op, never a
    //    raise; `lua_isstring` passes a number.
    // 3. An error never reaches the caller: the reference runs the chunk under `lua_pcall` with the
    //    registered error handler, and a compile failure goes to the same handler.
    // 4. It returns zero values on every path.
    g.set(
        "RunScript",
        lua.create_function(|lua, text: Value| {
            // `lua_isstring` and `lua_tostring` in one: strings and numbers coerce, anything else
            // is the silent return (2).
            let Some(s) = lua.coerce_string(text)? else {
                return Ok(());
            };
            let raw = s.as_bytes();
            if raw.is_empty() {
                return Ok(());
            }
            // The chunk name is the source bytes as given (1).
            let name = String::from_utf8_lossy(&raw).into_owned();
            // The chunk runs under the macro taint (`[0xac804c]`), the caller's put back after.
            let compiled = super::taint::as_macro(lua, || {
                lua.load(&*raw)
                    .set_name(name)
                    .set_mode(mlua::ChunkMode::Text)
                    .into_function()
            });
            match compiled {
                Ok(f) => {
                    let run = super::taint::as_macro(lua, || {
                        super::stdlib::protected_call(lua, &f, mlua::MultiValue::new())
                    });
                    if let Err(e) = run {
                        // `protected_call` already dispatched the error handler synchronously; keep
                        // the bare message on the host channel (this chunk is named by its source).
                        let bare = super::stdlib::lua_message(&e);
                        crate::script::model_mut_of(lua).record_host_error(bare);
                    }
                }
                Err(e) => {
                    // Both channels bare: this message names its chunk by its own source.
                    let bare = super::stdlib::lua_message(&e);
                    crate::script::model_mut_of(lua).record_script_error(bare.clone(), bare);
                }
            }
            Ok(())
        })?,
    )?;

    // `IsLoggedIn()` (`0x60a450`): nil while the `PLAYER_LOGIN` one-shot is armed, else 1.
    g.set(
        "IsLoggedIn",
        lua.create_function(|lua, ()| {
            let armed = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data")
                .player_login_armed;
            Ok(super::binding_abi::flag(!armed))
        })?,
    )?;

    // `GetRealmName()`: the realm as the realm list spells it; `""` until the app pushes one, the
    // glue screen's answer, never nil, as addons index saved variables with it at file scope.
    g.set(
        "GetRealmName",
        lua.create_function(|lua, ()| {
            let model = lua
                .app_data_ref::<crate::script::ModelCell>()
                .expect("model app_data");
            lua.create_string(&model.realm_name)
        })?,
    )?;

    // `GetAccountExpansionLevel()` and `GetExpansionLevel()`, one binding (`0x4ddc20`): the
    // session's expansion byte from `SMSG_AUTH_RESPONSE` (`0x4ddc29`), 0 before one.
    for name in ["GetAccountExpansionLevel", "GetExpansionLevel"] {
        g.set(
            name,
            lua.create_function(|lua, ()| {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                Ok(f64::from(model.account_expansion))
            })?,
        )?;
    }

    // `RequestTimePlayed()` (`0x515880`) sends `CMSG_PLAYED_TIME` in the call (`0x5158c1`) and
    // returns nothing; the answer's handler signals `TIME_PLAYED_MSG(total, level)`.
    g.set(
        "RequestTimePlayed",
        lua.create_function(|_, ()| {
            let _ = crate::script::write_live(|l| l.send_played_time());
            Ok(())
        })?,
    )?;

    // `GetBindLocation()` (`0x516b20`): the bind point's `AreaTable.dbc` name read at the call (`0x516b23`, `0x516b49`), else the `HOME_INN` text (`0x516b64`); the instance-boot dialog formats it (`StaticPopup.lua:1742`).
    g.set(
        "GetBindLocation",
        lua.create_function(|lua, ()| {
            let live = super::read_live(|l| l.bind_location()).flatten();
            #[cfg(any(test, feature = "fixtures"))]
            let live = live.or_else(|| {
                let model = lua
                    .app_data_ref::<crate::script::ModelCell>()
                    .expect("model app_data");
                Some(model.bind_location.clone()).filter(|n| !n.is_empty())
            });
            let name = live
                .or_else(|| crate::strings::global(lua, "HOME_INN"))
                .unwrap_or_default();
            lua.create_string(&name)
        })?,
    )?;

    // `GetFramerate()` (`0x510470`): the frame-time ring's rate at the call (`0x77f440`); with no
    // view, an empty ring's.
    g.set(
        "GetFramerate",
        lua.create_function(|_, _: MultiValue| {
            Ok(super::read_live(|l| l.frame_times())
                .flatten()
                .unwrap_or_default()
                .framerate())
        })?,
    )?;

    // SetUIVisibility([shown]) (`0x517c20`): the world-UI flag, true by default, which `TOGGLEUI`
    // and the full-screen panel's close set; a change re-runs the unit name pass (`0x517be0`).
    g.set(
        "SetUIVisibility",
        lua.create_function(|lua, args: MultiValue| {
            let shown = super::binding_abi::bool_or_default(args.front(), true);
            crate::script::model_mut_of(lua).world_ui_visible = shown;
            Ok(())
        })?,
    )?;
    Ok(())
}

impl super::UiScript {
    /// `SetUIVisibility`'s flag: whether the world should draw the names and plates over units.
    pub fn world_ui_visible(&self) -> bool {
        self.model_ref().world_ui_visible
    }

    /// The `OpeningCinematic()` sends a fixture recorded where no view took them.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_opening_cinematic_asks(&mut self) -> u32 {
        self.take_calls_where(|c| {
            matches!(
                c,
                super::ScriptCall::Send(super::VerbSend::OpeningCinematic)
            )
            .then_some(())
        })
        .len() as u32
    }

    /// The `GameMovieFinished()` calls made with no host state lent to stop the movie.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_game_movie_finished_calls(&mut self) -> u32 {
        self.take_calls_where(|c| matches!(c, super::ScriptCall::GameMovieFinished).then_some(()))
            .len() as u32
    }

    /// A test's or a capture fixture's bind point name, read where no view is lent.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn set_bind_location(&mut self, area_name: &str) {
        self.model_mut().bind_location = area_name.to_string();
    }

    /// Seed the local player record ([`super::PlayerRecord`]) from the char-enum row at Enter
    /// World, before any addon file runs, as `UnitName("player")` at file scope is common. A record
    /// with no name is refused: nothing empties the reference's record once it holds a character,
    /// so the last one stands.
    pub fn set_player_record(&mut self, record: super::PlayerRecord) {
        if record.name.is_empty() {
            return;
        }
        let mut model = self.model_mut();
        if model.player_record != record {
            model.player_record = record;
        }
    }

    /// Push the realm name, set at world entry from the realm the session connected to; the empty
    /// string means no realm yet, not a clear.
    pub fn set_realm_name(&mut self, realm: &str) {
        {
            let mut model = self.model_mut();
            if model.realm_name != realm {
                model.realm_name = realm.to_string();
            }
            // The persisted `realmName` CVar is the same fact, set here so it cannot drift from
            // `GetRealmName()`; the engine write queues the change, so it is saved.
            super::cvars::set_from_engine(&mut model, "realmName", realm.to_string());
        }
    }
}

/// The UI's part of `CMSG_BUG`'s environment text (`0x6b22a0`), read at the call: the realm, the
/// active player's `Character:` line off its descriptor, the zone caches, the held target's name
/// and the player's auras in slot order, each named off `Spell.dbc` or `UNKNOWN`.
fn bug_report_ui(lua: &Lua) -> super::BugReportUi {
    let model = lua
        .app_data_ref::<crate::script::ModelCell>()
        .expect("model app_data");
    let character = model.unit("player").filter(|u| u.has_object).map(|u| {
        // The sex names table (`0xad6628`) by `UNIT_FIELD_BYTES_0` byte 2, here on `UnitSex`'s scale.
        let sex = match u.sex {
            2 => "Male",
            3 => "Female",
            _ => "NOSEX",
        };
        format!(
            "{} (level {} {} {} {})",
            u.name.as_deref().unwrap_or_default(),
            u.level,
            u.race.as_deref().unwrap_or("Unknown"),
            sex,
            u.class.as_deref().unwrap_or("Unknown"),
        )
    });
    let target = model
        .unit("target")
        .filter(|u| u.has_object)
        .map(|u| u.name.clone().unwrap_or_default());
    let auras = if character.is_some() {
        super::aura::held_auras(&model, model.player_guid())
    } else {
        Vec::new()
    };
    super::BugReportUi {
        realm: model.realm_name.clone(),
        character,
        zone: model.zone.zone.clone(),
        subzone: model.zone.subzone.clone(),
        target,
        auras,
    }
}

#[cfg(test)]
mod tests {
    use super::ClientOs;
    use crate::script::UiScript;

    /// Three strings and the interface number, as the in-game registrar pushes (`0x50f890`); this
    /// VM is the in-game one, not the glue (`0x4dbe60`, five).
    #[test]
    fn get_build_info_answers_as_the_12340_client() {
        let s = UiScript::new().unwrap();
        assert_eq!(
            s.eval::<Vec<String>>("local v, b, d = GetBuildInfo() return { v, b, d }")
                .unwrap(),
            vec!["3.3.5", "12340", "Jun 24 2010"]
        );
        assert_eq!(
            s.eval::<f64>("return select(4, GetBuildInfo())").unwrap(),
            30300.0
        );
        assert_eq!(s.arity("GetBuildInfo()").unwrap(), 4);
    }

    /// One binding (`0x4ddc20`): 0 until `SMSG_AUTH_RESPONSE` lands, then the account's byte.
    #[test]
    fn both_expansion_verbs_answer_the_auth_byte() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(
            s.eval::<f64>("return GetAccountExpansionLevel()").unwrap(),
            0.0
        );
        s.set_account_expansion(2);
        assert_eq!(
            s.eval::<f64>("return GetAccountExpansionLevel()").unwrap(),
            2.0
        );
        assert_eq!(s.eval::<f64>("return GetExpansionLevel()").unwrap(), 2.0);
    }

    /// No active player pushes nothing (`0x614162`); a player's bit 25 is a boolean.
    #[test]
    fn is_xp_user_disabled_needs_a_player_and_answers_a_boolean() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.arity("IsXPUserDisabled()").unwrap(), 0);
        s.set_unit(
            "player",
            Some(crate::script::UnitState {
                exists: true,
                ..Default::default()
            }),
        );
        assert!(!s.eval::<bool>("return IsXPUserDisabled()").unwrap());
        s.set_xp_user_disabled(true);
        assert!(s.eval::<bool>("return IsXPUserDisabled()").unwrap());
    }

    /// Never nil: addons index with it at file scope, and a nil index errors far from the cause.
    #[test]
    fn get_realm_name_is_empty_before_it_is_known_and_the_host_pushes_it() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.eval::<String>("return GetRealmName()").unwrap(), "");
        assert!(
            s.eval::<bool>("local t = {} t[GetRealmName()] = 1 return t[''] == 1")
                .unwrap(),
            "the empty string is a usable table key; nil is not, and that is the whole point"
        );
        s.set_realm_name("Whitemane");
        assert_eq!(
            s.eval::<String>("return GetRealmName()").unwrap(),
            "Whitemane"
        );
    }

    /// `0x77f440`: an empty ring answers 1000, a full one the reciprocal of its mean.
    #[test]
    fn get_framerate_answers_the_frame_time_ring() {
        let s = UiScript::new().unwrap();
        assert_eq!(s.eval::<f64>("return GetFramerate()").unwrap(), 1000.0);
        let mut ring = super::FrameTimes::default();
        assert_eq!(ring.framerate(), 1000.0, "an empty ring");
        for _ in 0..29 {
            ring.push(0.02);
        }
        assert!((ring.framerate() - 51.72).abs() < 0.01, "29 of 30 slots");
        ring.push(0.02);
        assert!(
            (ring.framerate() - 50.0).abs() < 1e-3,
            "{}",
            ring.framerate()
        );
        assert_eq!(ring.next, 0, "the index wraps at 30");
        ring.times = [0.0005; 30];
        assert_eq!(ring.framerate(), 1000.0, "under a millisecond reads 1000");
    }

    /// A failure is recorded, not raised: the reference runs the chunk under
    /// `lua_pcall(L, 0, 0, -2)` with the registry's error handler.
    #[test]
    fn run_script_evaluates_in_the_shared_state_and_reports_without_raising() {
        let mut s = UiScript::new().unwrap();
        s.run(r#"RunScript("RunScriptProbe = 41 + 1")"#).unwrap();
        assert_eq!(s.eval::<i64>("return RunScriptProbe").unwrap(), 42);
        s.run(r#"RunScript("this is not lua")"#)
            .expect("a malformed script is caught inside RunScript, not raised at its caller");
        let errs = s.take_errors();
        assert!(
            errs.iter()
                .any(|e| e.starts_with("[string \"this is not lua\"]:1:")),
            "it must not vanish either — the handler channel gets it: {errs:?}"
        );
    }

    /// The reference's arities: `GetLocale` one string, `IsMacClient` one nil.
    #[test]
    fn the_client_identity_pair_answers_its_reference_arity() {
        let s = UiScript::new_on(ClientOs::Pc).unwrap();
        assert_eq!(
            s.arity("GetLocale()").unwrap(),
            1,
            "GetLocale pushes exactly one value"
        );
        assert_eq!(s.eval::<String>("return GetLocale()").unwrap(), "enUS");
        assert_eq!(
            s.arity("IsMacClient()").unwrap(),
            1,
            "IsMacClient pushes one value, and it is nil"
        );
        assert!(
            s.eval::<bool>("return IsMacClient() == nil").unwrap(),
            "nil is the PC arm"
        );
    }

    /// `IsWindowsClient` pushes 1 and `IsLinuxClient` nil, one value each; `GetDebugStats` pushes
    /// none.
    #[test]
    fn the_platform_queries_and_debug_stats_answer_the_pc_build() {
        let s = UiScript::new_on(ClientOs::Pc).unwrap();
        assert_eq!(s.arity("IsWindowsClient()").unwrap(), 1);
        assert_eq!(s.eval::<f64>("return IsWindowsClient(0)").unwrap(), 1.0);
        assert_eq!(s.arity("IsLinuxClient()").unwrap(), 1);
        assert!(s.eval::<bool>("return IsLinuxClient() == nil").unwrap());
        assert_eq!(s.arity("GetDebugStats()").unwrap(), 0);
    }

    /// The Mac build's three answers, in game and in the glue: `IsMacClient` the number 1, the
    /// other two one nil each.
    #[test]
    fn the_platform_queries_answer_the_mac_build() {
        for s in [
            UiScript::new_on(ClientOs::Mac).unwrap(),
            UiScript::new_glue_on(ClientOs::Mac).unwrap(),
        ] {
            for verb in ["IsMacClient", "IsWindowsClient", "IsLinuxClient"] {
                assert_eq!(s.arity(&format!("{verb}(0)")).unwrap(), 1, "{verb}");
            }
            assert!(s
                .eval::<bool>("return type(IsMacClient()) == 'number' and IsMacClient() == 1")
                .unwrap());
            assert!(s
                .eval::<bool>("return IsWindowsClient() == nil and IsLinuxClient() == nil")
                .unwrap());
        }
        let glue = UiScript::new_glue_on(ClientOs::Pc).unwrap();
        assert!(glue
            .eval::<bool>("return IsMacClient() == nil and IsWindowsClient() == 1")
            .unwrap());
    }

    /// The build this binary answers as follows the OS it was built for.
    #[test]
    fn the_native_build_is_the_mac_one_on_macos_alone() {
        assert_eq!(ClientOs::NATIVE == ClientOs::Mac, cfg!(target_os = "macos"));
    }

    /// Each `OpeningCinematic()` queues one send and returns nothing.
    #[test]
    fn opening_cinematic_queues_one_send_per_call() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.arity("OpeningCinematic()").unwrap(), 0);
        s.run("OpeningCinematic(1)").unwrap();
        assert_eq!(s.take_opening_cinematic_asks(), 2);
        assert_eq!(
            s.take_opening_cinematic_asks(),
            0,
            "the drain empties the queue"
        );
    }

    #[test]
    fn game_movie_finished_queues_one_stop_per_call() {
        let mut s = UiScript::new().unwrap();
        assert_eq!(s.arity("GameMovieFinished()").unwrap(), 0);
        assert_eq!(s.take_game_movie_finished_calls(), 1);
        assert_eq!(s.take_game_movie_finished_calls(), 0);
    }

    /// The three setters never raise, whatever they are handed, and return zero values.
    #[test]
    fn the_stateless_setters_take_any_argument() {
        let s = UiScript::new().unwrap();
        for name in ["SetEuropeanNumbers", "SetLayoutMode", "SetConsoleKey"] {
            for arg in ["", "nil", "1", "\"x\"", "{}", "\"ESCAPE\""] {
                assert_eq!(
                    s.arity(&format!("{name}({arg})")).unwrap(),
                    0,
                    "{name}({arg})"
                );
            }
        }
    }
}
