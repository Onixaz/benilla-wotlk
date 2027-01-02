//! `GetText(token [, gender] [, ordinal])` (`0x81b720`): a global string by token, with the plural
//! and gender variants tried first (the engine's string lookup, `0x819d40`).

use mlua::{Lua, Value};

/// `GENDER_FEMALE`, the one gender with a suffix of its own.
const FEMALE: i64 = 3;

/// The plural index (`0x817d10`) of the running locale's rule, the -1 an absent ordinal passes
/// included.
fn plural_index(count: i64) -> i64 {
    crate::language::plural_index(count as i32) as i64
}

/// The global `name` when it is a string or a number (`lua_isstring`, `0x818010`).
fn string_global(lua: &Lua, name: &str) -> Option<mlua::String> {
    match lua.globals().raw_get::<Value>(name).ok()? {
        Value::String(s) => Some(s),
        Value::Integer(n) => lua.create_string(n.to_string()).ok(),
        Value::Number(n) => lua.create_string(n.to_string()).ok(),
        _ => None,
    }
}

/// The engine's string lookup: token, plural and gender suffixes, then token and plural, token and
/// gender, the bare token, and "" when none is a string.
pub(super) fn get_text(
    lua: &Lua,
    token: &str,
    ordinal: i64,
    gender: i64,
) -> mlua::Result<mlua::String> {
    let plural = match plural_index(ordinal) {
        p @ 1..=9 => format!("_P{p}"),
        _ => String::new(),
    };
    let gender = if gender == FEMALE { "_FEMALE" } else { "" };
    [
        format!("{token}{plural}{gender}"),
        format!("{token}{plural}"),
        format!("{token}{gender}"),
        token.to_string(),
    ]
    .iter()
    .find_map(|name| string_global(lua, name))
    .map_or_else(|| lua.create_string(""), Ok)
}

/// The string lookup with no ordinal and no gender (`-1`, `0`) for a binding holding `&Lua`.
pub(super) fn global_text(lua: &Lua, token: &str) -> String {
    get_text(lua, token, -1, 0)
        .map(|s| s.to_string_lossy())
        .unwrap_or_default()
}

/// The unit name's literal for a unit it cannot name when `UNKNOWNOBJECT` reads empty
/// (`0xa34c60`, pushed at `0x72a267`).
pub const UNKNOWN_BEING: &str = "Unknown Being";

/// The by-guid name's literal, spelt as 12340 spells it (`0xa37a18`, `0x74d90b`).
pub const UKNOWNOBJECT: &str = "UKNOWNOBJECT";

/// The text the unit name (`0x72a000`) gives a unit it cannot name: the string lookup of
/// `UNKNOWNOBJECT` (`0x72a256`), else, when that is empty, [`UNKNOWN_BEING`] (`0x72a267`).
pub(super) fn unknown_being(lua: &Lua) -> String {
    let text = global_text(lua, "UNKNOWNOBJECT");
    if text.is_empty() {
        UNKNOWN_BEING.to_owned()
    } else {
        text
    }
}

/// The text the by-guid name (`0x74d750`) gives an object it cannot name: the string lookup of
/// `UNKNOWNOBJECT` (`0x74d8f8`), else, when that is empty, [`UKNOWNOBJECT`] (`0x74d90b`).
pub(super) fn unknown_object(lua: &Lua) -> String {
    let text = global_text(lua, "UNKNOWNOBJECT");
    if text.is_empty() {
        UKNOWNOBJECT.to_owned()
    } else {
        text
    }
}

impl super::UiScript {
    /// The string lookup with no ordinal and no gender (`-1`, `0`), the lookup the engine makes for
    /// a line it prints itself: `token_P1` first, then the bare token, else "".
    pub fn engine_text(&self, token: &str) -> String {
        get_text(&self.lua, token, -1, 0)
            .map(|s| s.to_string_lossy())
            .unwrap_or_default()
    }

    /// The coin text (`0x7e7d80`) of `amount` into a buffer of `size` bytes, each template
    /// through the engine's string lookup; see [`crate::strings::coin_text`].
    pub fn coin_text(&self, amount: i32, separator: &str, size: usize) -> String {
        crate::strings::coin_text(amount, separator, size, &|key| global_text(&self.lua, key))
    }

    /// The unit name's text for a unit it cannot name (`0x72a24d`-`0x72a267`), see
    /// [`unknown_being`].
    pub fn unknown_being(&self) -> String {
        unknown_being(&self.lua)
    }

    /// The by-guid name's text for an object it cannot name (`0x74d8ef`-`0x74d90b`), see
    /// [`unknown_object`].
    pub fn unknown_object(&self) -> String {
        unknown_object(&self.lua)
    }
}

pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    lua.globals().set(
        "GetText",
        lua.create_function(|lua, (token, gender, ordinal): (Value, Value, Value)| {
            let token = match &token {
                Value::String(s) => s.to_str()?.to_string(),
                Value::Integer(n) => n.to_string(),
                Value::Number(n) => n.to_string(),
                _ => {
                    return Err(mlua::Error::runtime(
                        "Usage: GetText(\"token\" [,gender] [,ordinal])",
                    ))
                }
            };
            // Each `is-number`-gated, then `lua_tointeger` (`0x81b767`, `0x81b784`): half to
            // even, 0x80000000 past the i32 range; the default when the test fails.
            let int = |v: Value, default: i32| -> mlua::Result<i64> {
                Ok(i64::from(
                    super::binding_abi::number_of(lua, v)?
                        .map_or(default, super::binding_abi::tointeger),
                ))
            };
            let ordinal = int(ordinal, -1)?;
            let gender = int(gender, 0)?;
            get_text(lua, &token, ordinal, gender)
        })?,
    )
}

#[cfg(test)]
mod tests {
    use crate::script::UiScript;

    #[test]
    fn the_variants_are_tried_plural_and_gender_first() {
        let s = UiScript::new().expect("VM");
        s.run(
            "TOKEN = 'plain' TOKEN_FEMALE = 'female' TOKEN_P1 = 'plural' \
             ONLY = 'only' ONLY_FEMALE = 'only female' NUM = 5",
        )
        .unwrap();
        let got = |e: &str| s.eval::<String>(&format!("return {e}")).unwrap();
        assert_eq!(
            got("GetText('TOKEN')"),
            "plural",
            "no ordinal counts as plural"
        );
        assert_eq!(got("GetText('TOKEN', 2, 1)"), "plain");
        assert_eq!(got("GetText('TOKEN', 3, 1)"), "female");
        assert_eq!(got("GetText('ONLY')"), "only");
        assert_eq!(got("GetText('ONLY', 3)"), "only female");
        assert_eq!(got("GetText('NUM')"), "5");
        assert_eq!(got("GetText('MISSING')"), "");
        assert!(s.run("GetText()").is_err(), "a token is required");
    }

    /// The two name functions' texts for what they cannot name (`0x72a24d`-`0x72a267`,
    /// `0x74d8ef`-`0x74d90b`): the string lookup of `UNKNOWNOBJECT` (`0x819d40`: the plural twin
    /// first even when empty, a number as its text), else each one's own literal.
    #[test]
    fn the_unknown_name_texts_read_the_string_lookup_then_their_own_literal() {
        let texts = |src: &str| {
            let s = UiScript::new().expect("VM");
            s.run(&format!("UNKNOWNOBJECT = nil {src}")).unwrap();
            (s.unknown_being(), s.unknown_object())
        };
        let both = |t: &str| (t.to_string(), t.to_string());
        let literals = ("Unknown Being".to_string(), "UKNOWNOBJECT".to_string());
        assert_eq!(texts("UNKNOWNOBJECT = 'Unknown'"), both("Unknown"));
        assert_eq!(texts(""), literals, "nil");
        assert_eq!(texts("UNKNOWNOBJECT = ''"), literals, "empty");
        assert_eq!(texts("UNKNOWNOBJECT = {}"), literals, "not a string");
        assert_eq!(
            texts("UNKNOWNOBJECT = 5"),
            both("5"),
            "a number is a string"
        );
        assert_eq!(
            texts("UNKNOWNOBJECT = 'Unknown' UNKNOWNOBJECT_P1 = 'Someone'"),
            both("Someone"),
            "the plural twin first"
        );
        assert_eq!(
            texts("UNKNOWNOBJECT = 'Unknown' UNKNOWNOBJECT_P1 = ''"),
            literals,
            "an empty twin is found, so the bare token is not read"
        );
    }

    /// The gender and the ordinal are each `is-number`-gated `lua_tointeger` (`0x81b767`,
    /// `0x81b784`): half to even, so 2.6 is female and 3.5 is not, 1.5 counts as 2; past the i32
    /// range and NaN are 0x80000000, neither female nor one.
    #[test]
    fn the_gender_and_ordinal_round_half_to_even() {
        let s = UiScript::new().expect("VM");
        s.run("TOKEN = 'plain' TOKEN_FEMALE = 'female' TOKEN_P1 = 'plural'")
            .unwrap();
        let got = |e: &str| s.eval::<String>(&format!("return {e}")).unwrap();
        for (e, want) in [
            ("GetText('TOKEN', 2.6, 1)", "female"),
            ("GetText('TOKEN', 3.5, 1)", "plain"),
            ("GetText('TOKEN', 2.5, 1)", "plain"),
            ("GetText('TOKEN', '3', 1)", "female"),
            ("GetText('TOKEN', 2 ^ 32 + 3, 1)", "plain"),
            ("GetText('TOKEN', 0 / 0, 1)", "plain"),
            ("GetText('TOKEN', 2, 1.5)", "plural"),
            ("GetText('TOKEN', 2, 1.4)", "plain"),
            ("GetText('TOKEN', 2, 0.5)", "plural"),
            ("GetText('TOKEN', 2, 2 ^ 32 + 1)", "plural"),
            ("GetText('TOKEN', 2, 0 / 0)", "plural"),
            ("GetText('TOKEN', 2, '1')", "plain"),
            ("GetText('TOKEN', 2, 'x')", "plural"),
        ] {
            assert_eq!(got(e), want, "{e}");
        }
    }
}
