//! The glue state's own CVar verbs (table `0xac3e00`): `GetCVar` (`0x4ddd10`), `GetCVarBool`
//! (`0x4ddd90`), `GetCVarDefault` (`0x4dde10`) and `SetCVar` (`0x4dce70`), which are not the
//! in-game ones.

use crate::script::tick::fired;
use crate::script::UiScript;

fn glue_with(rows: &[(&str, &str)]) -> UiScript {
    let s = UiScript::new_glue().unwrap();
    s.register_cvars(rows.iter().copied());
    s
}

/// The first line of what `chunk` raised, past mlua's `runtime error: `, or `"<no raise>"`.
fn raised(s: &UiScript, chunk: &str) -> String {
    let e = s
        .eval::<String>(&format!(
            "local ok, e = pcall(function() {chunk} end) \
             if ok then return \"<no raise>\" end return tostring(e)"
        ))
        .unwrap();
    let line = e.lines().next().unwrap_or_default();
    line.strip_prefix("runtime error: ")
        .unwrap_or(line)
        .to_string()
}

/// `0x4ddd4e` and `0x4dde4e`: an unknown name raises `Couldn't find CVar named '%s'` with the
/// name's string form; `GetCVarBool` answers nil for it (`0x4dddce`), unraised.
#[test]
fn the_glue_getters_raise_on_an_unknown_name() {
    let s = glue_with(&[("movieSubtitle", "1")]);
    for verb in ["GetCVar", "GetCVarDefault"] {
        assert_eq!(
            raised(&s, &format!("{verb}(\"noSuchCVar\")")),
            "Couldn't find CVar named 'noSuchCVar'",
            "{verb}"
        );
        assert_eq!(
            raised(&s, &format!("{verb}(12)")),
            "Couldn't find CVar named '12'",
            "{verb} of a number"
        );
    }
    assert!(s
        .eval::<bool>("return GetCVarBool(\"noSuchCVar\") == nil")
        .unwrap());
    // A registered name in any case reads its row.
    assert_eq!(
        s.eval::<String>("return GetCVar(\"MOVIESUBTITLE\")")
            .unwrap(),
        "1"
    );
}

/// `0x4dceb4`: an unknown name raises before anything is written.
#[test]
fn the_glue_set_raises_on_an_unknown_name_and_writes_nothing() {
    let mut s = glue_with(&[("movieSubtitle", "1")]);
    assert_eq!(
        raised(&s, "SetCVar(\"noSuchCVar\", \"1\")"),
        "Couldn't find CVar named 'noSuchCVar'"
    );
    assert!(s.take_cvar_changes().is_empty());
}

/// `0x4ddd24`, `0x4ddda4`, `0x4dde24`, `0x4dce84`: a name `lua_isstring` refuses raises the verb's
/// own usage text.
#[test]
fn the_glue_verbs_raise_their_usage_on_a_name_that_is_no_string() {
    let s = glue_with(&[("movieSubtitle", "1")]);
    for (verb, usage) in [
        ("GetCVar", "Usage: GetCVar(\"cvar\")"),
        ("GetCVarBool", "Usage: GetCVarBool(\"cvar\")"),
        ("GetCVarDefault", "Usage: GetCVarDefault(\"cvar\")"),
        (
            "SetCVar",
            "Usage: SetCVar(\"cvar\", value [, \"scriptCvar\")",
        ),
    ] {
        for arg in ["", "nil", "true", "{}"] {
            assert_eq!(
                raised(&s, &format!("{verb}({arg})")),
                usage,
                "{verb}({arg})"
            );
        }
    }
}

/// `0x4dcecc`: flag bit2 refuses the write, `"%s" is read-only`.
#[test]
fn the_glue_set_refuses_a_read_only_cvar() {
    let mut s = glue_with(&[("realmName", "A")]);
    s.set_cvar_read_only("realmName", true);
    assert_eq!(
        raised(&s, "SetCVar(\"realmName\", \"B\")"),
        "\"realmName\" is read-only"
    );
    assert_eq!(s.cvar("realmName").as_deref(), Some("A"));
    assert!(s.take_cvar_changes().is_empty());
}

/// `0x4dcefb`: a value with no string form writes "0" (`0x9e14a0`); a number its Lua text.
#[test]
fn the_glue_set_writes_zero_for_a_value_with_no_string_form() {
    let mut s = glue_with(&[("movieSubtitle", "1")]);
    for value in ["nil", "true", "{}"] {
        s.set_cvar_host("movieSubtitle", "1");
        s.run(&format!("SetCVar(\"movieSubtitle\", {value})"))
            .unwrap();
        assert_eq!(s.cvar("movieSubtitle").as_deref(), Some("0"), "{value}");
        assert_eq!(
            s.take_cvar_changes(),
            vec![("movieSubtitle".to_string(), "0".to_string())]
        );
    }
    s.run("SetCVar(\"movieSubtitle\", 3)").unwrap();
    assert_eq!(s.cvar("movieSubtitle").as_deref(), Some("3"));
}

/// The glue's `SetCVar` never reads a third argument (`0x4dcf02`-`0x4dcf18`): no `CVAR_UPDATE`.
#[test]
fn the_glue_set_takes_no_cvar_update_token() {
    let s = glue_with(&[("movieSubtitle", "1")]);
    let _ = fired::take();
    s.run("SetCVar(\"movieSubtitle\", \"0\", \"MOVIE_SUBTITLE\")")
        .unwrap();
    assert!(!fired::names().iter().any(|e| e == "CVAR_UPDATE"));
    assert_eq!(s.cvar("movieSubtitle").as_deref(), Some("0"));
}

/// `0x4dddd4`: the engine's string truth (`0x8154e0` -> `0x815400`, default false), the in-game
/// verb's too.
#[test]
fn the_glue_bool_reads_the_engines_string_truth() {
    let s = glue_with(&[("movieSubtitle", "1")]);
    for (value, truth) in [
        ("1", true),
        ("2", true),
        ("0", false),
        ("", false),
        ("t", true),
        ("Yes", true),
        ("no", false),
        ("false", false),
        ("on", true),
        ("ON", true),
        ("off", false),
        ("enabled", true),
        ("disabled", false),
        ("abc", false),
        (" 1", false),
    ] {
        s.run(&format!("SetCVar(\"movieSubtitle\", {value:?})"))
            .unwrap();
        assert_eq!(
            s.eval::<bool>("return GetCVarBool(\"movieSubtitle\") == 1")
                .unwrap(),
            truth,
            "{value:?}"
        );
    }
}

/// `0x4dde6d`: `GetCVarDefault` reads the registered string (`+0x40`), `GetCVar` the value
/// (`+0x28`).
#[test]
fn the_glue_default_reads_the_registered_string() {
    let s = glue_with(&[("movieSubtitle", "1")]);
    s.run("SetCVar(\"movieSubtitle\", \"0\")").unwrap();
    assert_eq!(
        s.eval::<String>("return GetCVar(\"movieSubtitle\")")
            .unwrap(),
        "0"
    );
    assert_eq!(
        s.eval::<String>("return GetCVarDefault(\"movieSubtitle\")")
            .unwrap(),
        "1"
    );
}

/// The set (`0x4dcf0d` -> `0x7668c0`, second argument 1) runs the CVar's own callback, as the
/// in-game verb's does: `guildRecruitmentChannel`'s (`0x512750`) stores the mode with no host.
#[test]
fn the_glue_set_runs_the_cvars_callback() {
    let mut s = glue_with(&[("guildRecruitmentChannel", "1")]);
    s.set_guild_recruitment_mode(1);
    s.run("SetCVar(\"guildRecruitmentChannel\", \"0\")")
        .unwrap();
    assert_eq!(s.guild_recruitment_mode(), 0);
    assert_eq!(s.cvar("guildRecruitmentChannel").as_deref(), Some("0"));
}
