//! The engine verbs stock `ChatFrame.lua`'s slash handlers call that are not sends, channels or
//! window state: `DoEmote`, `RandomRoll`, `AssistByName`, `ConsoleExec`, `LoggingChat` and
//! `LoggingCombat`. Each acts on the host inside its call.

use mlua::{Lua, MultiValue, Value};

/// `DoEmote(token [, target])`: the `EmotesText.dbc` name token (`"WAVE"`, not `/wave`) and an
/// optional target string (the reference reads arg 2 with `lua_tostring`): a unit token, a player
/// name, or a `%` word for the selection. A non-string, non-number second argument reads as none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmoteRequest {
    pub token: String,
    pub target: Option<String>,
}

/// What `DoEmote`'s second argument names (`0x500a84`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EmoteTarget {
    /// No argument, an empty one or a `%` word: the selection.
    Selection,
    /// A token's guid, unstreamed included; 0 for a streamed object that is no player.
    Guid(u64),
    /// Neither a token nor one that names anybody: the resolver's name scan.
    Name(String),
}

/// The `none` token's guid (`0x60afc9`), which resolves and names no object.
const NONE_TOKEN_GUID: u64 = u64::MAX;

/// An argument as `lua_tolstring` reads it (`0x516646`): a string, or a number's text.
fn arg_text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.to_string_lossy()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

impl super::UiScript {
    /// The `DoEmote` calls a fixture recorded where no host state was lent, in call order.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_emote_requests(&mut self) -> Vec<EmoteRequest> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::Emote(e) => Some(e.clone()),
            _ => None,
        })
    }

    /// `DoEmote`'s second argument through the resolver (`0x520190`, typemask `0x10`, filter 0): the
    /// token half first, then the name scan. `non_player` is the type test: a streamed object that
    /// is no player sends guid 0, and an unstreamed guid passes, as filter 0 accepts it.
    pub fn emote_target(
        &self,
        arg: Option<&str>,
        non_player: impl FnOnce(u64) -> bool,
    ) -> EmoteTarget {
        let Some(arg) = arg.filter(|a| !a.is_empty() && !a.starts_with('%')) else {
            return EmoteTarget::Selection;
        };
        if arg.eq_ignore_ascii_case("none") {
            return EmoteTarget::Guid(NONE_TOKEN_GUID);
        }
        // A token naming nobody falls to the name scan, as one no compare matches does.
        let guid = self.model_ref().token_guid(arg);
        match guid.filter(|&g| g != super::focus::NOBODY) {
            Some(guid) if non_player(guid) => EmoteTarget::Guid(0),
            Some(guid) => EmoteTarget::Guid(guid),
            None => EmoteTarget::Name(arg.to_string()),
        }
    }

    /// The `RandomRoll` sends a fixture recorded where no view took them, in call order.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_roll_requests(&mut self) -> Vec<(u32, u32)> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::Send(super::VerbSend::RandomRoll { min, max }) => Some((*min, *max)),
            _ => None,
        })
    }

    /// The `ConsoleExec` lines that write no CVar, a fixture recorded where no host state was lent.
    #[cfg(any(test, feature = "fixtures"))]
    pub fn take_console_lines(&mut self) -> Vec<String> {
        self.take_calls_where(|c| match c {
            super::ScriptCall::Console(line) => Some(line.clone()),
            _ => None,
        })
    }

    /// `(chat, combat)`, as `LoggingChat` and `LoggingCombat` last set them.
    pub fn logging_flags(&self) -> (bool, bool) {
        let model = self.model_mut();
        (model.logging_chat, model.logging_combat)
    }

    /// Set both flags: a reload's carry.
    pub fn set_logging_flags(&mut self, chat: bool, combat: bool) {
        let mut model = self.model_mut();
        (model.logging_chat, model.logging_combat) = (chat, combat);
    }
}

/// `ConsoleExec` (`0x608270`) is in the registrar both states call, so it installs apart from this
/// file's in-game verbs.
pub(super) fn install_console_exec(lua: &Lua) -> mlua::Result<()> {
    // `ConsoleExec("name value")`: a registered CVar with a value is written at once, as `SetCVar`
    // writes it; anything else, a bare CVar name included (the reference answers it with
    // `CVar "%s" is "%s"`), runs on the host's command registry inside the call.
    lua.globals().set(
        "ConsoleExec",
        lua.create_function(|lua, line: Option<String>| {
            let Some(line) = line.map(|l| l.trim().to_string()).filter(|l| !l.is_empty()) else {
                return Ok(());
            };
            let (name, value) = line
                .split_once(char::is_whitespace)
                .map_or((line.as_str(), ""), |(n, v)| (n, v.trim()));
            let is_cvar = crate::script::model_mut_of(lua)
                .cvars
                .contains_key(&name.to_ascii_lowercase());
            if is_cvar && !value.is_empty() {
                super::cvars::set_callback(lua, name, value);
                // The engine table's set, inside the call as the borrow ends (`0x7668c0`).
                super::cvars::write_cvar(
                    &mut crate::script::model_mut_of(lua),
                    name,
                    value.to_string(),
                );
            } else {
                // The UI reload's command checks its caller (`0x51d960`).
                if name.eq_ignore_ascii_case("reloadui")
                    && !super::taint::hardware_event_allows(lua)
                {
                    return Ok(());
                }
                // The console runs the line inside the call (`0x6082a9`).
                super::calls::make(lua, super::ScriptCall::Console(line));
            }
            Ok(())
        })?,
    )?;
    Ok(())
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    g.set(
        "DoEmote",
        lua.create_function(|lua, (token, target): (Value, Value)| {
            // A first argument that is no string raises (`0x500997` -> `0x500ac2`); a token no
            // emote row names returns (`0x500a3d`).
            let Some(token) = arg_text(&token) else {
                return Err(mlua::Error::runtime(
                    "Usage: DoEmote(\"emote\"[, \"target\"])",
                ));
            };
            if token.is_empty() {
                return Ok(());
            }
            let request = EmoteRequest {
                token: token.to_ascii_uppercase(),
                target: arg_text(&target).filter(|t| !t.is_empty()),
            };
            // The emote's gates and its send inside the call (`0x500ab4` -> `0x6dd9e0`).
            super::calls::make(lua, super::ScriptCall::Emote(request));
            Ok(())
        })?,
    )?;

    // SendSystemMessage(text) (`0x50d8a0`): one system line through the host's chat add inside
    // the call (`0x50d8f3`), its `CHAT_MSG_SYSTEM` raised before the verb returns.
    g.set(
        "SendSystemMessage",
        lua.create_function(|lua, text: Value| {
            let text =
                super::binding_abi::string_arg(lua, text, "Usage: SendSystemMessage(\"message\")")?;
            super::ui_errors::add_chat_text(lua, 0, &text);
            Ok(())
        })?,
    )?;

    // ConsoleAddMessage(text) (`0x512090`): prints a non-empty string to the console.
    g.set(
        "ConsoleAddMessage",
        lua.create_function(|lua, text: Value| {
            let text =
                super::binding_abi::string_arg(lua, text, "Usage: ConsoleAddMessage(string)")?;
            if !text.is_empty() {
                super::live::write_live(|l| l.console_print(text));
            }
            Ok(())
        })?,
    )?;

    // RandomRoll(min, max) (`0x516610`): both arguments read as integers; a roll of 0 to 0, a
    // negative low bound, a high bound under the low or over 1000000 sends nothing
    // (`0x516669`-`0x516687`); the rest send `CMSG_RANDOM_ROLL` inside the call (`0x5166bb`).
    g.set(
        "RandomRoll",
        lua.create_function(|lua, (min, max): (Value, Value)| {
            let (Some(min), Some(max)) = (arg_text(&min), arg_text(&max)) else {
                return Err(mlua::Error::runtime(
                    "Usage: RandomRoll(\"max\") or RandomRoll(\"min\", \"max\")",
                ));
            };
            let (min, max) = (
                super::cvars::sstr_to_int(&min),
                super::cvars::sstr_to_int(&max),
            );
            if (min == 0 && max == 0) || min < 0 || max < min || max > 1_000_000 {
                return Ok(());
            }
            super::live::send_in_call(
                lua,
                super::VerbSend::RandomRoll {
                    min: min as u32,
                    max: max as u32,
                },
            );
            Ok(())
        })?,
    )?;

    g.set(
        "AssistByName",
        lua.create_function(|lua, name: Option<String>| {
            let Some(name) = name.filter(|n| !n.trim().is_empty()) else {
                return Ok(());
            };
            super::calls::make(
                lua,
                super::ScriptCall::Select(super::SelectionRequest::AssistByName(name)),
            );
            Ok(())
        })?,
    )?;

    // `0x4fbc60`: any argument sets the flag (`0x815500`, default on, `0x4fbc7c`); a flag set on a
    // log not yet open opens it in the call (`0x4fbcb1`) and clears again when it cannot
    // (`0x4fbcba`); then the flag reads 1 or nil. With no host there is no file to open.
    for (name, chat) in [("LoggingChat", true), ("LoggingCombat", false)] {
        g.set(
            name,
            lua.create_function(move |lua, args: MultiValue| {
                if !args.is_empty() {
                    let mut on = super::binding_abi::bool_or_default(args.front(), true);
                    if on && super::write_live(|l| l.open_log(chat)).flatten() == Some(false) {
                        on = false;
                    }
                    let mut model = crate::script::model_mut_of(lua);
                    if chat {
                        model.logging_chat = on;
                    } else {
                        model.logging_combat = on;
                    }
                }
                let model = crate::script::model_mut_of(lua);
                let on = if chat {
                    model.logging_chat
                } else {
                    model.logging_combat
                };
                Ok(if on { Value::Number(1.0) } else { Value::Nil })
            })?,
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::{SelectionRequest, UiScript};

    /// `SendSystemMessage` adds its system line through the host's chat add inside the call
    /// (`0x50d8f3`): its `CHAT_MSG_SYSTEM` fires before the next statement runs.
    #[test]
    fn send_system_message_adds_its_line_inside_the_call() {
        let s = UiScript::new().unwrap();
        s.run(
            r#"
            Log = {}
            local f = CreateFrame("Frame")
            f:RegisterEvent("CHAT_MSG_SYSTEM")
            f:SetScript("OnEvent", function(_, e, a1) Log[#Log + 1] = e .. ":" .. a1 end)
            "#,
        )
        .unwrap();
        let mut view = crate::script::live::TestView::default();
        crate::script::live::lending(&mut view, || {
            s.run(r#"SendSystemMessage("hello") Log[#Log + 1] = "after""#)
                .unwrap();
        });
        assert_eq!(
            s.eval::<Vec<String>>("return Log").unwrap(),
            ["CHAT_MSG_SYSTEM:hello", "after"]
        );
        assert_eq!(view.chat_lines, [(0, "hello".into())]);
    }

    #[test]
    fn do_emote_queues_the_uppercased_token_and_a_non_empty_target() {
        let mut s = UiScript::new().unwrap();
        s.run("DoEmote('wave', 'Bob') DoEmote('DANCE', '') DoEmote('')")
            .unwrap();
        // No string to read is the usage error (`0x500ac2`).
        let e = s.run("DoEmote()").unwrap_err().to_string();
        assert!(e.contains("Usage: DoEmote(\"emote\"[, \"target\"])"), "{e}");
        assert_eq!(
            s.take_emote_requests(),
            vec![
                EmoteRequest {
                    token: "WAVE".into(),
                    target: Some("Bob".into())
                },
                EmoteRequest {
                    token: "DANCE".into(),
                    target: None
                },
            ]
        );
        assert!(s.take_emote_requests().is_empty(), "drained");
    }

    /// The second argument resolves as a unit token before any name: `player`, `party1` and `focus`
    /// name their guid, a creature target sends 0 through the type test, a plain name goes to the
    /// scan, and `%t` or nothing is the selection.
    #[test]
    fn do_emote_second_argument_follows_the_token_rule() {
        const ME: u64 = 1;
        const MATE: u64 = 2;
        const FOCUS: u64 = 3;
        const CREATURE: u64 = 0xF130_0000_0000_0004;
        const FAR_MATE: u64 = 5;

        let mut s = UiScript::new().unwrap();
        s.set_unit_guids(&crate::script::UnitGuids {
            player: ME,
            target: CREATURE,
            party: [MATE, FAR_MATE, 0, 0],
            ..Default::default()
        });
        s.set_focus_guid(FOCUS);
        s.run(
            "DoEmote('WAVE', 'player') DoEmote('WAVE', 'party1') DoEmote('WAVE', 'focus') \
             DoEmote('WAVE', 'party2') DoEmote('WAVE', 'target') DoEmote('WAVE', 'Bob') \
             DoEmote('WAVE', 'Peter') DoEmote('WAVE', 'party3') DoEmote('WAVE', 'none') \
             DoEmote('WAVE', '%t') DoEmote('WAVE', {})",
        )
        .unwrap();
        let streamed_creature = |guid| guid == CREATURE;
        let targets: Vec<_> = s
            .take_emote_requests()
            .into_iter()
            .map(|e| s.emote_target(e.target.as_deref(), streamed_creature))
            .collect();
        assert_eq!(
            targets,
            vec![
                EmoteTarget::Guid(ME),
                EmoteTarget::Guid(MATE),
                EmoteTarget::Guid(FOCUS),
                EmoteTarget::Guid(FAR_MATE),
                EmoteTarget::Guid(0),
                EmoteTarget::Name("Bob".into()),
                EmoteTarget::Name("Peter".into()),
                EmoteTarget::Name("party3".into()),
                EmoteTarget::Guid(u64::MAX),
                EmoteTarget::Selection,
                EmoteTarget::Selection,
            ]
        );
    }

    /// The bounds are read as integers and gated before the send (`0x516669`-`0x516687`): 0 to 0,
    /// a negative low bound, a high bound under the low one or over 1000000 send nothing, and an
    /// argument that is no string raises the usage (`0x5166d3`).
    #[test]
    fn random_roll_reads_gates_and_sends_its_bounds() {
        let mut s = UiScript::new().unwrap();
        s.run(
            "RandomRoll('1', '100') RandomRoll(5, 10) RandomRoll('x', 'y') RandomRoll(0, 0) \
             RandomRoll(7, 3) RandomRoll('-1', '5') RandomRoll(0, 1000001) RandomRoll(0, 1000000) \
             RandomRoll(3, 3)",
        )
        .unwrap();
        assert_eq!(
            s.take_roll_requests(),
            vec![(1, 100), (5, 10), (0, 1_000_000), (3, 3)]
        );
        let e = s.run("RandomRoll('1', nil)").unwrap_err().to_string();
        assert!(
            e.contains("Usage: RandomRoll(\"max\") or RandomRoll(\"min\", \"max\")"),
            "{e}"
        );
        assert!(s.take_roll_requests().is_empty());
    }

    /// With a host lent, the roll, the emote and the console line each reach it inside their call,
    /// in call order.
    #[test]
    fn the_roll_the_emote_and_the_console_line_reach_the_host_inside_their_calls() {
        let mut s = UiScript::new().unwrap();
        let calls = s.run_recording("RandomRoll(1, 100) DoEmote('wave') ConsoleExec('reloadui')");
        assert_eq!(
            calls,
            [
                crate::script::ScriptCall::Send(crate::script::VerbSend::RandomRoll {
                    min: 1,
                    max: 100
                }),
                crate::script::ScriptCall::Emote(EmoteRequest {
                    token: "WAVE".into(),
                    target: None
                }),
                crate::script::ScriptCall::Console("reloadui".into()),
            ]
        );
    }

    #[test]
    fn assist_by_name_queues_its_name() {
        let mut s = UiScript::new().unwrap();
        s.run("AssistByName('Alice') AssistByName('')").unwrap();
        assert_eq!(
            s.take_selection_requests(),
            vec![SelectionRequest::AssistByName("Alice".into())]
        );
    }

    #[test]
    fn console_exec_writes_a_registered_cvar_and_queues_anything_else() {
        let mut s = UiScript::new().unwrap();
        s.register_cvars([("uiScale", "1")]);
        s.run("ConsoleExec('uiscale 0.8') ConsoleExec('reloadui') ConsoleExec('  ') ConsoleExec('uiScale')")
            .unwrap();
        assert_eq!(
            s.eval::<String>("return GetCVar('uiScale')").unwrap(),
            "0.8",
            "the CVar store is the same one SetCVar writes, matched case-insensitively"
        );
        // A bare CVar name, whose value the reference prints, goes to the command lane.
        assert_eq!(
            s.take_console_lines(),
            vec!["reloadui".to_string(), "uiScale".to_string()]
        );
        assert_eq!(
            s.take_cvar_changes(),
            vec![("uiScale".to_string(), "0.8".to_string())],
            "a bare name writes nothing"
        );
    }

    #[test]
    fn the_logging_flags_read_as_one_or_nil_and_set_from_any_truthy_arg() {
        let mut s = UiScript::new().unwrap();
        assert!(s.eval::<bool>("return LoggingChat() == nil").unwrap());
        assert!(s.eval::<bool>("return LoggingCombat() == nil").unwrap());
        assert_eq!(
            s.eval::<i64>("return LoggingChat(true)").unwrap(),
            1,
            "the setter reads the flag back"
        );
        assert_eq!(s.eval::<i64>("return LoggingChat()").unwrap(), 1);
        assert_eq!(s.logging_flags(), (true, false));
        s.run("LoggingCombat(1) LoggingChat(false)").unwrap();
        assert_eq!(s.logging_flags(), (false, true));
        assert!(
            s.eval::<bool>("return LoggingCombat(nil) == nil").unwrap(),
            "an explicit nil is an argument, read as off"
        );
        assert!(s.eval::<bool>("return LoggingChat('on') == 1").unwrap());
        s.set_logging_flags(false, true);
        assert_eq!(s.logging_flags(), (false, true));
    }

    /// The setter opens the log inside the call (`0x4fbcb1`), and a log that cannot open clears
    /// the flag it set (`0x4fbcba`), so the verb reads nil.
    #[test]
    fn the_logging_setter_opens_its_log_in_the_call_and_clears_on_a_failed_open() {
        let mut s = UiScript::new().unwrap();
        let mut view = crate::script::live::TestView::default();
        let on = s.with_live(&mut view, |s| {
            s.eval::<i64>("return LoggingChat(1)").unwrap()
        });
        assert_eq!(on, 1);
        assert_eq!(view.logs_opened, (true, false), "opened in the call");
        view.log_open_fails = true;
        let off = s.with_live(&mut view, |s| {
            s.eval::<bool>("return LoggingCombat(1) == nil").unwrap()
        });
        assert!(off, "a failed open reads nil");
        assert_eq!(s.logging_flags(), (true, false));
    }
}
