//! The argument and error ABI every registered Lua C-binding of the 1.12 client opens with.
//!
//! The reference's helpers: `is-number` accepts tag 3 or a string that coerces to a number;
//! `is-number-or-string` accepts tag 3 or 4; `tonumber`'s double reaches the binding's integer
//! through one of three casts, chosen per binding ([`IntCast`]): two truncate toward zero (-2.9 is
//! -2) and differ outside the i32 range, the third rounds half to even.
//!
//! A bad argument raises: the reference's error call is `luaL_error`, which never returns (it ends
//! in `longjmp` or `exit(1)`), so the `xor eax,eax; ret` after it is unreachable and the caller's
//! statement is abandoned. An empty answer is settled per binding:
//!
//! 1. push nil, one value (`UnitAffectingCombat` on a unit out of combat, or a token naming none);
//! 2. zero values, distinct from nil to anything counting the returns (`arg.n`), reached only by a
//!    `xor eax,eax; ret` that skips the raise (`GetDefaultLanguage`'s failure edges);
//! 3. raise.

use mlua::{Lua, Value};

/// How a binding turns its Lua number into an integer. 12340 compiles three forms and picks one per
/// binding (sometimes per argument), so each caller names the one its binding uses:
///
/// - [`IntCast::Ftol`]: a call to `_ftol2` (`0x88b9c0`). The CRT's SSE2 probe (`0x414e28`) sets
///   `[0xdd0344]` on every machine that runs the client, so it is `cvttsd2si`: truncation to an
///   i32, and `0x8000_0000` for NaN, an infinity and anything outside the i32 range. An inline
///   chop stored to a dword (`fistp dword`, `0x5a6038`) answers the same and is this one too.
/// - [`IntCast::Chop`]: the inline form, the x87 control word set to chop, a `fistp` to a qword
///   and its low dword: truncation wrapping mod 2^32, and 0 (the low dword of the integer
///   indefinite) for NaN, an infinity and anything outside ±2^63.
/// - [`IntCast::ToInteger`]: `lua_tointeger` (`0x84e070`, also behind `luaL_checkinteger`
///   `0x84fb60`): a `fistp` to a dword under the default control word, so it rounds half to even
///   (2.5 is 2, 3.5 is 4), and `0x8000_0000` outside the i32 range or for NaN.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IntCast {
    Ftol,
    Chop,
    ToInteger,
}

impl IntCast {
    pub(crate) fn apply(self, n: f64) -> i32 {
        match self {
            Self::Ftol => ftol(n),
            Self::Chop => chop(n),
            Self::ToInteger => tointeger(n),
        }
    }
}

/// `_ftol2` on an SSE2 machine (`0x88b9c0` → `cvttsd2si`), see [`IntCast::Ftol`].
pub(crate) fn ftol(n: f64) -> i32 {
    // The open range whose truncations fit, tested on the double itself so that no `trunc` call
    // is made (the baseline x86-64 target has no SSE4.1 rounding); NaN is in no range.
    if n > -2_147_483_649.0 && n < 2_147_483_648.0 {
        n as i32
    } else {
        i32::MIN
    }
}

/// The inline chop-to-qword cast and its low dword, see [`IntCast::Chop`].
pub(crate) fn chop(n: f64) -> i32 {
    // Past 2^52 every double is whole, so the double's range is its truncation's: [-2^63, 2^63).
    const TWO_63: f64 = 9_223_372_036_854_775_808.0;
    if (-TWO_63..TWO_63).contains(&n) {
        n as i64 as i32
    } else {
        0
    }
}

/// `lua_tointeger`'s round-half-to-even `fistp dword`, see [`IntCast::ToInteger`].
pub(crate) fn tointeger(n: f64) -> i32 {
    // Half to even without a rounding call: below 2^52, adding and taking away 2^52 rounds the
    // magnitude to a whole number under the default rounding, ties to even; above it the double is
    // whole already.
    const TWO_52: f64 = 4_503_599_627_370_496.0;
    let r = if n.abs() < TWO_52 {
        ((n.abs() + TWO_52) - TWO_52).copysign(n)
    } else {
        n
    };
    if (-2_147_483_648.0..=2_147_483_647.0).contains(&r) {
        r as i32
    } else {
        i32::MIN
    }
}

/// Shape A's number: `is-number`, then `lua_tonumber`, raising the binding's `Usage:` on failure. A
/// missing argument fails like a wrong-typed one (the argument fetch returns NULL past `L->top`);
/// a numeric string passes. For a binding that works on the double before its cast (`n - 1.0`).
///
/// A whole number arrives as `Value::Integer`: the 5.1 build reads a number off the stack as an
/// `i64` only when the double converts to one and back bit for bit (so `-0.0`, NaN and anything
/// past ±2^63 stay `Value::Number`). It is answered here, as `i as f64`, because `coerce_number`
/// handles only `Value::Number` without pushing the value back onto the stack (~19 ns an
/// argument). The answer is the same: the slow path pushes it with `lua_pushinteger`, whose
/// `(double)` cast rounds as `as f64` does, and reads that double back.
pub(crate) fn number_value(lua: &Lua, v: Value, usage: &'static str) -> mlua::Result<f64> {
    if let Value::Integer(i) = v {
        return Ok(i as f64);
    }
    match lua.coerce_number(v)? {
        Some(n) => Ok(n),
        None => Err(mlua::Error::RuntimeError(usage.into())),
    }
}

/// Shape A: [`number_value`], then the binding's cast.
pub(crate) fn int_arg(
    lua: &Lua,
    v: Value,
    usage: &'static str,
    cast: IntCast,
) -> mlua::Result<i32> {
    number_value(lua, v, usage).map(|n| cast.apply(n))
}

/// [`int_arg`] for a binding that calls `_ftol2`.
pub(crate) fn ftol_arg(lua: &Lua, v: Value, usage: &'static str) -> mlua::Result<i32> {
    int_arg(lua, v, usage, IntCast::Ftol)
}

/// [`int_arg`] for a binding that casts inline (chop, qword, low dword).
pub(crate) fn chop_arg(lua: &Lua, v: Value, usage: &'static str) -> mlua::Result<i32> {
    int_arg(lua, v, usage, IntCast::Chop)
}

/// [`int_arg`] for a binding that reads `lua_tointeger` after its `is-number` test.
pub(crate) fn tointeger_arg(lua: &Lua, v: Value, usage: &'static str) -> mlua::Result<i32> {
    int_arg(lua, v, usage, IntCast::ToInteger)
}

/// Shape D: an `is-number`-gated flag whose failure keeps its zero instead of raising. The value
/// must be strictly `> 0.0`, so 0, a negative and NaN are false and `0.5` or `"1"` true;
/// `SetInventoryItem`'s `nameOnly` is one.
pub(crate) fn positive_number_flag(lua: &Lua, v: Value) -> mlua::Result<bool> {
    Ok(lua.coerce_number(v)?.is_some_and(|n| n > 0.0))
}

/// Shape C: a bare `lua_tonumber` with no `is-number` guard, so it cannot fail: anything but a
/// number or numeric string reads as 0.0. The reference uses it for colour and coordinate tuples
/// (`Set*Color`, `SetTexCoord`, `SetPosition`) and shape A for scalar setters (`SetAlpha`,
/// `SetWidth`, `SetValue`, `SetID`); which applies is per binding.
pub(crate) fn coerced_number(lua: &Lua, v: Option<Value>) -> f64 {
    v.and_then(|v| lua.coerce_number(v).ok().flatten())
        .unwrap_or(0.0)
}

/// `is-number-or-string` then the string fetch, raising the binding's `Usage:` on failure: a number
/// is stringified (`UnitAffectingCombat(5)` passes here, then the unit resolver raises
/// `Unknown unit name` for `"5"`), and nil, a boolean, a table or a function raises.
pub(crate) fn string_arg(lua: &Lua, v: Value, usage: &'static str) -> mlua::Result<String> {
    match lua.coerce_string(v)? {
        // Lossy: a Lua string is bytes, so invalid UTF-8 costs a glyph, never the call.
        Some(s) => Ok(s.to_string_lossy()),
        None => Err(mlua::Error::RuntimeError(usage.into())),
    }
}

/// [`string_arg`]'s shape-C partner, for a binding that does not test the parse: a string or a
/// number is coerced (`CreateFrame("Frame", 5)` names the frame `"5"`), anything else is absent.
/// `CreateFrame`'s `name` and `inherits` and `CreateFontString`/`CreateTexture`'s `name` and
/// `layer` take this; `Model:SetModel`, which tests it, takes [`string_arg`]. A caller that must
/// refuse a number (the fourth argument of `CreateTexture`/`CreateFontString`) checks the tag.
pub(crate) fn optional_string(lua: &Lua, v: &Value) -> Option<String> {
    match v {
        // Lossy: invalid UTF-8 must not read as an absent argument.
        Value::String(_) | Value::Number(_) | Value::Integer(_) => lua
            .coerce_string(v.clone())
            .ok()
            .flatten()
            .map(|s| s.to_string_lossy()),
        _ => None,
    }
}

/// A free-text argument for the text sinks (`SetText`, `SetFormattedText`, `EditBox:Insert`):
/// `Option<String>`'s conversion, except that a string that is not valid UTF-8 becomes lossy text
/// instead of raising, as the reference takes bytes.
pub(crate) fn text_arg(lua: &Lua, v: Option<Value>) -> mlua::Result<Option<String>> {
    match v {
        None | Some(Value::Nil) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.to_string_lossy())),
        Some(other) => mlua::FromLua::from_lua(other, lua).map(Some),
    }
}

/// Lua's number-to-string as the 1.12 client compiles it: MSVC's `sprintf("%.14g")`
/// (`luaV_tostring`). `EditBox:SetNumber` formats through it too, being byte-identical to
/// `SetText`. The exponent has at least three digits: `1e20` prints `1e+020`.
///
/// Deviation: the result is correctly rounded, where the reference rounds to 17 digits half-up and
/// then again to 14, differing in the last digit on about 0.05% of doubles, because no consumer
/// reads that digit.
pub(crate) fn lua_number_text(v: f64) -> String {
    if v.is_nan() {
        // MSVC's own spellings, which are not "NaN".
        return if v.is_sign_negative() {
            "-1.#IND".into()
        } else {
            "1.#QNAN".into()
        };
    }
    if v.is_infinite() {
        return if v < 0.0 {
            "-1.#INF".into()
        } else {
            "1.#INF".into()
        };
    }
    if v == 0.0 {
        // `%g` prints negative zero without the sign.
        return "0".into();
    }
    const SIG: i32 = 14;
    let exp = v.abs().log10().floor() as i32;
    // Re-derive the exponent from the rounded form: 9.9999e2 rounds to 1e3 and changes style.
    let exp = {
        let probe = format!("{:.*e}", (SIG - 1) as usize, v);
        probe
            .rsplit('e')
            .next()
            .and_then(|e| e.parse::<i32>().ok())
            .unwrap_or(exp)
    };
    // C's `%g` style rule verbatim: exponential when `exp < -4 || exp >= P`, else fixed.
    if !(-4..SIG).contains(&exp) {
        let mantissa = format!("{:.*e}", (SIG - 1) as usize, v);
        let (m, _) = mantissa.split_once('e').unwrap_or((mantissa.as_str(), "0"));
        let m = trim_g(m);
        let sign = if exp < 0 { '-' } else { '+' };
        // At least three exponent digits, more when needed.
        format!("{m}e{sign}{:03}", exp.abs())
    } else {
        let decimals = (SIG - 1 - exp).max(0) as usize;
        trim_g(&format!("{v:.decimals$}")).to_string()
    }
}

/// Strip `%g`'s trailing zeros, and the decimal point if nothing follows it.
fn trim_g(s: &str) -> &str {
    if !s.contains('.') {
        return s;
    }
    s.trim_end_matches('0').trim_end_matches('.')
}

/// The reference's boolean argument coercion, which is not Lua truthiness:
///
/// - absent (`None`, `LUA_TNONE`) takes `default`, but nil is false; a binding whose default is
///   true takes a `MultiValue`, since mlua turns a missing argument into nil
/// - a boolean is itself; a number goes through [`ftol`] (`0x81553f`) and its i32 is tested
///   against 0 (`neg; sbb; neg`), so only one strictly between -1 and 1 is false: NaN, an
///   infinity and anything outside the i32 range give `0x8000_0000`, which is true
/// - a string goes by its first byte, through the remap table: `'0' 'F' 'N' 'f' 'n'` false,
///   `'1'..='9' 'T' 'Y' 't' 'y'` true; any other is compared whole, case-insensitively:
///   `"off"`/`"disabled"` false, `"on"`/`"enabled"` true, anything else `default`
/// - lightuserdata, a table, function, userdata or thread takes `default`
///
/// So `"0"` is false and `"0.5"` goes by its first byte: the Interface panel passes its options
/// the strings `"0"` and `"1"`.
pub(crate) fn bool_or_default(v: Option<&Value>, default: bool) -> bool {
    let Some(v) = v else {
        return default; // LUA_TNONE
    };
    match v {
        Value::Nil => false,
        Value::Boolean(b) => *b,
        Value::LightUserData(_) => default,
        // `lua_tonumber`, then `_ftol2`'s i32 against 0 (`0x815537`..`0x81554b`). mlua hands a
        // whole number as an integer, which goes through the same cast.
        Value::Integer(i) => ftol(*i as f64) != 0,
        Value::Number(n) => ftol(*n) != 0,
        Value::String(s) => str_bool_or_default(&s.as_bytes(), default),
        _ => default,
    }
}

/// [`bool_or_default`]'s string arm, which the XML load also applies to an attribute with a false
/// default (`0x485f40`'s attribute read): the first byte through the remap table, else the whole
/// string.
pub(crate) fn str_bool_or_default(bytes: &[u8], default: bool) -> bool {
    match bytes.first() {
        Some(b'0' | b'F' | b'N' | b'f' | b'n') => false,
        Some(b'1'..=b'9' | b'T' | b'Y' | b't' | b'y') => true,
        // The keyword arm, also reached by every byte the remap table cannot index (and by an
        // empty string).
        _ => {
            if bytes.eq_ignore_ascii_case(b"off") || bytes.eq_ignore_ascii_case(b"disabled") {
                false
            } else if bytes.eq_ignore_ascii_case(b"on") || bytes.eq_ignore_ascii_case(b"enabled") {
                true
            } else {
                default
            }
        }
    }
}

/// The 1.12 predicate return: `1` for true, nil for false, never a Lua boolean. The widget and
/// `Unit*` predicates push the number 1 or nil; outside the base library (`rawequal`, `pcall`,
/// `xpcall`), the one binding that calls `lua_pushboolean` is `IsPetAttackActive`. Direct
/// comparisons see it: stock `UIOptionsFrame.xml:310` saves `tostring(this:GetChecked())` and
/// `BuffFrame.lua:71` compares it with `"1"`. The false leg is per binding: `IsEnabled` and numeric
/// getters such as `UnitLevel` answer 0 and do not use this.
pub(crate) fn flag(b: bool) -> Value {
    if b {
        Value::Integer(1)
    } else {
        Value::Nil
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lua() -> Lua {
        Lua::new()
    }

    #[test]
    fn bool_or_default_is_not_lua_truthiness() {
        let lua = lua();
        let st = |t: &str| Value::String(lua.create_string(t).unwrap());

        // Absent takes the default; an explicit nil is false.
        assert!(bool_or_default(None, true));
        assert!(!bool_or_default(None, false));
        assert!(!bool_or_default(Some(&Value::Nil), true));

        assert!(bool_or_default(Some(&Value::Boolean(true)), false));
        assert!(!bool_or_default(Some(&Value::Boolean(false)), true));

        // Numbers truncate toward zero: `0.5` is off.
        assert!(!bool_or_default(Some(&Value::Number(0.5)), true));
        assert!(!bool_or_default(Some(&Value::Number(-0.5)), true));
        assert!(!bool_or_default(Some(&Value::Number(-0.999)), true));
        assert!(bool_or_default(Some(&Value::Number(1.5)), false));
        assert!(bool_or_default(Some(&Value::Number(-1.5)), false));
        assert!(!bool_or_default(Some(&Value::Integer(0)), true));
        assert!(bool_or_default(Some(&Value::Integer(7)), false));

        // `"0"` is false, where Lua truthiness says true.
        assert!(!bool_or_default(Some(&st("0")), true));
        assert!(bool_or_default(Some(&st("1")), false));
        // First byte only: `"0.5"` is false because it starts with `'0'`.
        assert!(!bool_or_default(Some(&st("0.5")), true));
        assert!(bool_or_default(Some(&st("9lives")), false));

        for t in ["false", "F", "no", "NIL", "nope"] {
            assert!(
                !bool_or_default(Some(&st(t)), true),
                "{t} starts F/N → false"
            );
        }
        for t in ["true", "T", "yes", "Yup"] {
            assert!(
                bool_or_default(Some(&st(t)), false),
                "{t} starts T/Y → true"
            );
        }

        // The keyword arm, whole-string and case-insensitive.
        assert!(!bool_or_default(Some(&st("off")), true));
        assert!(!bool_or_default(Some(&st("OFF")), true));
        assert!(!bool_or_default(Some(&st("Disabled")), true));
        assert!(bool_or_default(Some(&st("on")), false));
        assert!(bool_or_default(Some(&st("ENABLED")), false));

        // Unrecognised strings, and every byte the remap table cannot index, take the default.
        for t in ["", "-1", "?", "maybe", "@"] {
            assert!(bool_or_default(Some(&st(t)), true), "{t:?} → default true");
            assert!(
                !bool_or_default(Some(&st(t)), false),
                "{t:?} → default false"
            );
        }

        // A table takes the default, like an absent argument.
        let tbl = Value::Table(lua.create_table().unwrap());
        assert!(bool_or_default(Some(&tbl), true));
        assert!(!bool_or_default(Some(&tbl), false));
    }

    /// The number arm is `_ftol2`'s i32 against 0 (`0x81553f`): `0x8000_0000` for NaN, an infinity
    /// and anything outside the i32 range is true, where the low dword of a 64-bit truncation is 0
    /// for every multiple of 2^32 (and for NaN and anything past ±2^63).
    #[test]
    fn bool_or_default_numbers_are_ftol_against_zero() {
        const TWO_31: f64 = 2_147_483_648.0;
        const TWO_32: f64 = 4_294_967_296.0;
        const TWO_63: f64 = 9_223_372_036_854_775_808.0;
        let n = |v: f64| bool_or_default(Some(&Value::Number(v)), false);
        let i = |v: i64| bool_or_default(Some(&Value::Integer(v)), false);
        for v in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            TWO_32,
            -TWO_32,
            3.0 * TWO_32,
            TWO_63,
            -TWO_63,
            1e300,
            -1e300,
            TWO_31,
            -TWO_31 - 1.0,
            TWO_32 + 0.5,
        ] {
            assert!(n(v), "{v} is true");
        }
        for v in [0.0, -0.0, 0.999_999, -0.999_999, f64::MIN_POSITIVE] {
            assert!(!n(v), "{v} is false");
        }
        // Whole numbers arrive as integers: every nonzero one is true.
        for v in [
            1i64 << 32,
            -(1i64 << 32),
            5 << 32,
            i64::MIN,
            i64::MAX,
            1,
            -1,
        ] {
            assert!(i(v), "{v} is true");
        }
        assert!(!i(0));
        // The default is not consulted for a number.
        assert!(!bool_or_default(Some(&Value::Number(0.5)), true));
        assert!(bool_or_default(Some(&Value::Number(f64::NAN)), false));
    }

    const NAN: f64 = f64::NAN;
    const INF: f64 = f64::INFINITY;

    /// `_ftol2` on SSE2 (`0x88b9c0` → `cvttsd2si`): truncation, and `0x8000_0000` for whatever
    /// the i32 cannot hold.
    #[test]
    fn ftol_truncates_into_an_i32_or_answers_the_indefinite() {
        for (n, want) in [
            (2.9, 2),
            (-2.9, -2),
            (-0.5, 0),
            (2.5, 2),
            (2_147_483_647.9, i32::MAX),
            (-2_147_483_648.9, i32::MIN),
            (2_147_483_648.0, i32::MIN),
            (4_294_967_297.0, i32::MIN),
            (-4_294_967_297.0, i32::MIN),
            (1e300, i32::MIN),
            (NAN, i32::MIN),
            (INF, i32::MIN),
            (-INF, i32::MIN),
        ] {
            assert_eq!(ftol(n), want, "{n}");
        }
    }

    /// The inline chop to a qword (`fldcw` chop, `fistp qword`), low dword: wraps mod 2^32
    /// inside ±2^63, 0 (the indefinite's low dword) outside it.
    #[test]
    fn chop_keeps_the_low_dword_of_the_qword_truncation() {
        for (n, want) in [
            (2.9, 2),
            (-2.9, -2),
            (-0.5, 0),
            (2.5, 2),
            (2_147_483_648.0, i32::MIN),
            (4_294_967_297.0, 1),
            (-4_294_967_297.0, -1),
            (5e9, 705_032_704),
            (9_223_372_036_854_774_784.0, -1024),
            (9_223_372_036_854_775_808.0, 0),
            (-9_223_372_036_854_775_808.0, 0),
            (1e300, 0),
            (NAN, 0),
            (INF, 0),
            (-INF, 0),
        ] {
            assert_eq!(chop(n), want, "{n}");
        }
        // Just inside -2^63 the low dword of the exact qword: 0x8000_0000_0000_0400.
        assert_eq!(chop(-9_223_372_036_854_774_784.0), 1024);
    }

    /// `lua_tointeger` (`0x84e070`: `fistp dword` under the default control word): half to
    /// even, and `0x8000_0000` past the i32 range or for NaN.
    #[test]
    fn tointeger_rounds_half_to_even() {
        for (n, want) in [
            (2.5, 2),
            (3.5, 4),
            (2.6, 3),
            (-2.5, -2),
            (-3.5, -4),
            (-0.5, 0),
            (0.49999999999999994, 0),
            (2_147_483_647.4, i32::MAX),
            (2_147_483_647.5, i32::MIN),
            (-2_147_483_648.5, i32::MIN),
            (-2_147_483_648.4, i32::MIN),
            (4_294_967_297.0, i32::MIN),
            (NAN, i32::MIN),
            (INF, i32::MIN),
            (-INF, i32::MIN),
        ] {
            assert_eq!(tointeger(n), want, "{n}");
        }
    }

    #[test]
    fn the_arg_helpers_take_their_cast() {
        let lua = lua();
        let n = |v: f64| Value::Number(v);
        assert_eq!(ftol_arg(&lua, n(4_294_967_297.0), "u").unwrap(), i32::MIN);
        assert_eq!(chop_arg(&lua, n(4_294_967_297.0), "u").unwrap(), 1);
        assert_eq!(tointeger_arg(&lua, n(2.5), "u").unwrap(), 2);
        assert_eq!(tointeger_arg(&lua, n(3.5), "u").unwrap(), 4);
        assert_eq!(ftol_arg(&lua, n(3.5), "u").unwrap(), 3);
        assert_eq!(
            int_arg(&lua, n(-2.9), "u", IntCast::Chop).unwrap(),
            -2,
            "truncation, not floor"
        );
        assert_eq!(number_value(&lua, n(0.5), "u").unwrap(), 0.5);
    }

    /// The `Value::Integer` arm answers as `coerce_number`'s stack round trip does, for every
    /// integer the stack can hand over and for any other `i64`, and leaves strings and the
    /// doubles that stay `Value::Number` to the slow path.
    #[test]
    fn number_value_integer_arm_matches_the_slow_path() {
        let lua = lua();
        let slow = |v: Value| lua.coerce_number(v).unwrap().unwrap().to_bits();
        let two_53 = 9_007_199_254_740_992_i64;
        for i in [
            0,
            1,
            -1,
            40,
            i64::from(i32::MAX),
            i64::from(i32::MIN),
            1 << 32,
            two_53,
            two_53 + 1,
            -two_53 - 1,
            i64::MAX,
            i64::MIN,
        ] {
            let got = number_value(&lua, Value::Integer(i), "u").unwrap();
            assert_eq!(got.to_bits(), slow(Value::Integer(i)), "{i}");
        }

        // What the stack hands over for each double, and that the answer is the double itself.
        let f: mlua::Function = lua
            .load("return function(...) return ... end")
            .eval()
            .unwrap();
        for d in [
            1.0,
            -7.0,
            -0.0,
            0.5,
            9_007_199_254_740_992.0,
            9_223_372_036_854_775_808.0,
            -9_223_372_036_854_775_808.0,
            1e300,
            f64::NAN,
            f64::INFINITY,
        ] {
            let v: Value = f.call(d).unwrap();
            let whole_in_range = matches!(v, Value::Integer(_));
            assert_eq!(
                whole_in_range,
                d.fract() == 0.0
                    && !(d == 0.0 && d.is_sign_negative())
                    && (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&d),
                "{d}: {v:?}"
            );
            let got = number_value(&lua, v, "u").unwrap();
            assert_eq!(got.to_bits(), d.to_bits(), "{d}");
        }

        // A numeric string is no Integer and still coerces.
        let s = lua.create_string("1").unwrap();
        assert_eq!(number_value(&lua, Value::String(s), "u").unwrap(), 1.0);
        assert!(number_value(&lua, Value::Boolean(true), "u").is_err());
    }

    #[test]
    fn the_arg_helpers_accept_a_numeric_string_and_raise_on_everything_else() {
        let lua = lua();
        let s = lua.create_string("7.5").unwrap();
        assert_eq!(tointeger_arg(&lua, Value::String(s), "u").unwrap(), 8);
        let s = lua.create_string(" 7 ").unwrap();
        assert_eq!(chop_arg(&lua, Value::String(s), "u").unwrap(), 7);
        // Missing and wrong-typed arguments take the same raise.
        for v in [Value::Nil, Value::Boolean(true)] {
            let err = ftol_arg(&lua, v, "Usage: Thing(n)").unwrap_err();
            assert!(format!("{err}").contains("Usage: Thing(n)"));
        }
    }

    #[test]
    fn string_arg_accepts_a_number_and_raises_on_nil() {
        let lua = lua();
        assert_eq!(string_arg(&lua, Value::Integer(5), "u").unwrap(), "5");
        let err = string_arg(&lua, Value::Nil, "Usage: Thing(\"s\")").unwrap_err();
        assert!(format!("{err}").contains("Usage: Thing(\"s\")"));
    }

    /// Every binding this file's casts reach, globals and frame methods, called with numbers
    /// past every cast's range. `_ftol2` and `lua_tointeger` answer -2147483648 there and the
    /// inline cast wraps, so 32-bit arithmetic on the result must wrap as 12340's does, never
    /// panic. Raised Lua errors are fine. A Rust panic is caught by Lua's own `pcall` as an error
    /// value (mlua's default `catch_rust_panics`), so every failed call's value is handed to a Rust
    /// function, `BX_CHECK`: reading a caught panic resumes it, and it reaches `catch_unwind` here.
    #[test]
    fn every_cast_binding_takes_numbers_past_every_range() {
        const NAMES: &str = "
        AbandonSkill AcceptBattlefieldPort AddSkillUp ArenaTeamDisband ArenaTeamInviteByName
        ArenaTeamLeave ArenaTeamRoster ArenaTeamSetLeaderByName ArenaTeamUninviteByName
        AutoLootMailItem AutoStoreGuildBankItem BankButtonIDToInvSlotID
        BattlefieldMgrEntryInviteResponse BattlefieldMgrExitRequest
        BattlefieldMgrQueueInviteResponse BattlefieldMgrQueueRequest BuyPetition BuySkillTier
        BuyTrainerService CalendarContextEventCanComplain CalendarContextEventCanEdit
        CalendarContextEventComplain CalendarContextEventCopy
        CalendarContextEventGetCalendarType CalendarContextEventPaste CalendarContextEventRemove
        CalendarContextEventSignUp CalendarContextInviteAvailable CalendarContextInviteDecline
        CalendarContextInviteIsPending CalendarContextInviteModeratorStatus
        CalendarContextInviteRemove CalendarContextInviteStatus CalendarContextInviteTentative
        CalendarContextInviteType CalendarContextSelectEvent CalendarEventCanModerate
        CalendarEventClearModerator CalendarEventGetInvite CalendarEventGetInviteResponseTime
        CalendarEventGetStatusOptions CalendarEventRemoveInvite CalendarEventSetDate
        CalendarEventSetLockoutDate CalendarEventSetLockoutTime CalendarEventSetModerator
        CalendarEventSetStatus CalendarEventSetTextureID CalendarEventSetTime
        CalendarGetAbsMonth CalendarGetDayEvent CalendarGetDayEventSequenceInfo
        CalendarGetFirstPendingInvite CalendarGetHolidayInfo CalendarGetNumDayEvents
        CalendarGetRaidInfo CalendarMassInviteArenaTeam CalendarMassInviteGuild
        CalendarOpenEvent CalendarSetAbsMonth CalendarSetMonth CallCompanion
        CanComplainInboxItem CanEditGuildTabInfo CanEjectPassengerFromSeat
        CanMapChangeDifficulty CancelItemTempEnchantment CastSpell CastSpellByID
        ChangePlayerDifficulty ChangeRealm ClickSendMailItemButton ClickSocketButton
        ClickTargetTradeButton ClickTradeButton CollapseChannelHeader CollapseFactionHeader
        CollapseQuestHeader CollapseSkillHeader CollapseTradeSkillSubClass
        CollapseTrainerSkillLine ComplainInboxItem ConfirmLootSlot ContainerIDToInventoryID
        ContainerRefundItemPurchase CustomizeExistingCharacter CycleCharCustomization
        CycleVariation DeclineCharacter DeleteCharacter DeleteInboxItem DepositGuildBankMoney
        DestroyTotem DisableSpellAutocast DoTradeSkill EjectPassengerFromSeat
        EnableSpellAutocast EquipCursorItem EquipItemByName EquipmentManagerIgnoreSlotForSave
        EquipmentManagerIsSlotIgnoredForSave EquipmentManagerUnignoreSlotForSave
        ExpandChannelHeader ExpandCurrencyList ExpandFactionHeader ExpandQuestHeader
        ExpandSkillHeader ExpandTradeSkillSubClass ExpandTrainerSkillLine FactionToggleAtWar
        FindSpellBookSlotByID FlagTutorial GMReportLag GMSurveyAnswer GMSurveyAnswerSubmit
        GMSurveyNumAnswers GMSurveyQuestion GetActionAutocast GetActionInfo GetActionText
        GetActiveLevel GetActiveTitle GetArenaTeam GetArenaTeamGdfInfo GetArenaTeamRosterInfo
        GetArenaTeamRosterSelection GetAvailableLevel GetAvailableQuestInfo GetAvailableTitle
        GetBackpackCurrencyInfo GetBarberShopStyleInfo GetBattlefieldEstimatedWaitTime
        GetBattlefieldFlagPosition GetBattlefieldInstanceInfo GetBattlefieldPortExpiration
        GetBattlefieldPosition GetBattlefieldScore GetBattlefieldStatData GetBattlefieldStatInfo
        GetBattlefieldStatus GetBattlefieldTeamInfo GetBattlefieldTimeWaited
        GetBattlefieldVehicleInfo GetBattlegroundInfo GetBuybackItemLink GetChannelDisplayInfo
        GetChannelRosterInfo GetCharacterInfo GetCoinIcon GetCoinText GetCoinTextureString
        GetCompanionCooldown GetCompanionInfo GetContainerFreeSlots GetContainerItemPurchaseInfo
        GetContainerItemPurchaseItem GetContainerItemQuestInfo GetContainerNumFreeSlots
        GetCurrencyListInfo GetEquipmentSetInfo GetExistingSocketInfo GetExistingSocketLink
        GetFactionForRace GetFactionInfo GetFactionInfoByID GetGlyphLink GetGlyphSocketInfo
        GetGuildBankItemInfo GetGuildBankItemLink GetGuildBankMoneyTransaction
        GetGuildBankTabInfo GetGuildBankTabPermissions GetGuildBankText GetGuildBankTransaction
        GetGuildEventInfo GetGuildRosterInfo GetGuildRosterLastOnline GetIgnoreName
        GetInboxHeaderInfo GetInboxInvoiceInfo GetInboxItem GetInboxItemLink GetInboxText
        GetInspectArenaTeamData GetInstanceLockTimeRemainingEncounter GetInventoryItemDurability
        GetInventoryItemGems GetItemCooldown GetItemCount GetItemFamily GetItemGem GetItemIcon
        GetItemSpell GetItemUniqueness GetLFDLockInfo GetLFGCompletionRewardItem
        GetLFGDungeonInfo GetLFGDungeonRewardInfo GetLFGDungeonRewardLink GetLFGDungeonRewards
        GetLFGProposalEncounter GetLFGProposalMember GetLFGRandomDungeonInfo
        GetLFGRoleUpdateMember GetLFGRoleUpdateSlot GetLanguageByIndex GetLootRollItemLink
        GetLootRollTimeLeft GetLootSlotInfo GetLootSlotLink GetMacroItemIconInfo
        GetMasterLootCandidate GetMerchantItemCostInfo GetMerchantItemCostItem
        GetMerchantItemMaxStack GetMessageInfo GetMultiCastTotemSpells GetMuteName
        GetNewSocketInfo GetNewSocketLink GetNextCompleatedTutorial GetNumArenaTeamMembers
        GetNumChannelMembers GetNumGuildBankTransactions GetNumQuestItemDrops
        GetNumQuestLeaderBoards GetNumRealms GetPVPRankInfo
        GetPackageInfo GetPetActionSlotUsable GetPetitionItemInfo GetPrevCompleatedTutorial
        GetQuestIndexForWatch GetQuestLink GetQuestLogItemDrop GetQuestLogLeaderBoard
        GetQuestLogRewardFactionInfo GetQuestLogSpecialItemCooldown GetQuestLogSpecialItemInfo
        GetQuestLogTitle GetQuestPOILeaderBoard GetQuestSortIndex GetQuestWatchIndex
        GetQuestWorldMapAreaID GetRaidRosterInfo GetRealmInfo GetRuneCooldown GetRuneCount
        GetRuneType GetSavedInstanceInfo GetSelectBackgroundModel GetSendMailItem
        GetSendMailItemLink GetSkillLineInfo GetSocketTypes GetSpellAutocast GetSpellCooldown
        GetSpellInfo GetSpellLink GetSpellName GetSpellTabInfo GetSpellTexture GetStationeryInfo
        GetTotemInfo GetTotemTimeLeft GetTradePlayerItemInfo GetTradePlayerItemLink
        GetTradeSkillCooldown GetTradeSkillDescription GetTradeSkillIcon GetTradeSkillInfo
        GetTradeSkillInvSlotFilter GetTradeSkillItemLink GetTradeSkillNumMade
        GetTradeSkillNumReagents GetTradeSkillReagentInfo GetTradeSkillReagentItemLink
        GetTradeSkillRecipeLink GetTradeSkillSubClassFilter GetTradeSkillTools
        GetTradeTargetItemInfo GetTradeTargetItemLink GetTrainerServiceAbilityReq
        GetTrainerServiceCost GetTrainerServiceDescription GetTrainerServiceIcon
        GetTrainerServiceInfo GetTrainerServiceLevelReq GetTrainerServiceNumAbilityReq
        GetTrainerServiceSkillLine GetTrainerServiceSkillReq GetTrainerServiceStepIncrease
        GetTrainerServiceStepReq GetTrainerSkillLineFilter GetVehicleUIIndicator
        GetVehicleUIIndicatorSeat GetWhoInfo GetWorldPVPQueueStatus GiveMasterLoot
        GlyphMatchesSocket GuildControlGetRankName GuildControlSetRank GuildControlSetRankFlag
        GuildRosterSetOfficerNote GuildRosterSetPublicNote InboxItemCanDelete
        IsActiveQuestTrivial IsArenaTeamCaptain IsAvailableQuestTrivial IsConsumableItem
        IsCurrentItem IsCurrentSpell IsEquippableItem IsEquippedItem IsFactionInactive
        IsHarmfulItem IsHelpfulItem IsInvalidLocale IsInvalidTournamentRealmCategory
        IsItemInRange IsLFGDungeonJoinable IsPassiveSpell IsPetAttackAction
        IsQuestLogSpecialItemInRange IsQuestWatched IsRaceClassRestricted IsRaceClassValid
        IsSelectedSpell IsSpellKnown IsStackableAction IsTournamentRealmCategory
        IsTrainerServiceSkillStep IsTutorialFlagged IsUnitOnQuest IsUsableItem ItemHasRange
        JoinBattlefield KeyRingButtonIDToInvSlotID LootSlot LootSlotIsCoin LootSlotIsItem
        PickupCompanion PickupEquipmentSet PickupGuildBankItem PickupGuildBankMoney PickupItem
        PickupPlayerMoney PickupSpell PickupTradeMoney PlaceGlyphInSocket PlaySound
        QueryGuildBankLog QueryGuildBankTab QueryGuildBankText QuestPOIGetIconInfo
        QuestPOIGetQuestIDByIndex QuestPOIGetQuestIDByVisibleIndex RemoveGlyphFromSocket
        RemoveSkillUp RenameCharacter RequestBattlegroundInstanceInfo RespondMailLockSendItem
        ReturnInboxItem SaveEquipmentSet SearchLFGGetEncounterResults SearchLFGGetPartyResults
        SearchLFGGetResults SearchLFGJoin SelectCharacter SelectGossipActiveQuest
        SelectGossipAvailableQuest SelectGossipOption SelectPackage SelectQuestLogEntry
        SelectStationery SelectTradeSkill SelectTrainerService SetActiveVoiceChannel
        SetArenaTeamRosterSelection SetBackpackToken SetBagPortraitTexture SetCreature
        SetCurrencyBackpack SetCurrencyToken SetCurrencyUnused SetCurrentGuildBankTab
        SetDungeonDifficulty SetDungeonMapLevel SetFactionActive SetFactionInactive SetGlyph
        SetGuildBankTabInfo SetGuildBankTabPermissions SetGuildBankTabWithdraw SetGuildBankText
        SetGuildBankWithdrawLimit SetGuildRosterSelection SetInboxItem SetLFGCompletionReward
        SetLFGDungeon SetLFGDungeonEnabled SetLFGDungeonReward SetLFGHeaderCollapsed SetLootItem
        SetLootThreshold SetMapByID SetMapZoom SetNextBarberShopStyle SetPVP SetPreferredInfo
        SetQuestLogSpecialItem SetRaidDifficulty SetRaidRosterSelection SetRaidSubgroup
        SetRealmSplitState SetSavedInstanceExtend SetSelectedBattlefield SetSelectedClass
        SetSelectedDisplayChannel SetSelectedFaction SetSelectedFriend SetSelectedIgnore
        SetSelectedMute SetSelectedRace SetSelectedSex SetSelectedSkill SetSendMailItem
        SetSendMailMoney SetTerrainMip SetTotem SetTradeMoney SetTradeSkillItemLevelFilter
        SetTrainerServiceTypeFilter SetTrainerSkillLineFilter SetWatchedFactionIndex
        ShiftQuestWatches SocketContainerItem Sound_GameSystem_GetOutputDriverNameByIndex
        SpellTargetItem SplitGuildBankItem SwapRaidSubgroup TakeInboxItem TakeInboxMoney
        TakeInboxTextItem TakeTaxiNode TargetTotem TaxiNodeCost TaxiNodeGetType TaxiNodeName
        TaxiNodePosition TaxiNodeSetCurrent TogglePetAutocast ToggleSpellAutocast
        TriggerTutorial TurnInArenaPetition UnitResistance UnitStat UseAction UseItemByName
        UseQuestLogSpecialItem
        ";
        const SETUP: &str = r#"
            BX_FRAMES = {}
            for _, t in ipairs({ "GameTooltip", "ScrollingMessageFrame", "MessageFrame", "Frame",
                "Button", "CheckButton", "Slider", "StatusBar", "EditBox", "Model", "PlayerModel",
                "DressUpModel", "TabardModel", "Minimap", "Cooldown", "ColorSelect", "SimpleHTML",
                "ScrollFrame", "MovieFrame" }) do
                local ok, f = pcall(CreateFrame, t, "BX_" .. t, UIParent)
                if ok and f then BX_FRAMES[#BX_FRAMES + 1] = f end
            end
            BX_XS = { 0 / 0, 1 / 0, -1 / 0, 1e300, -1e300, -2 ^ 31, 2 ^ 31, 2 ^ 32 + 1,
                -(2 ^ 32 + 1), 2 ^ 63, -2 ^ 63 }
            function BX_CALL(f, self)
                local function call(...)
                    local ok, e
                    if self then ok, e = pcall(f, self, ...) else ok, e = pcall(f, ...) end
                    if not ok then BX_CHECK(e) end
                end
                for _, x in ipairs(BX_XS) do
                    call(x)
                    call(x, x, x, x, x)
                    call(1, x, x, x, x)
                    call(1, 1, x, x, x)
                    call(1, 1, 1, x, x)
                    call(1, 1, 1, 1, x)
                end
            end
        "#;
        let s = crate::script::UiScript::new().unwrap();
        // Taking the value as a `Value` resumes a caught panic (mlua's `WrappedFailure::Panic`).
        let check = s.lua().create_function(|_, _: Value| Ok(())).unwrap();
        s.lua().globals().set("BX_CHECK", check).unwrap();
        s.run(SETUP).unwrap();
        let mut panicked = Vec::new();
        let mut reached = 0;
        for name in NAMES.split_whitespace() {
            let chunk = format!(
                "local n, hit = {name:?}, 0
                 if type(_G[n]) == 'function' then BX_CALL(_G[n]) hit = 1 end
                 for _, f in ipairs(BX_FRAMES) do
                     if type(f[n]) == 'function' then BX_CALL(f[n], f) hit = 1 end
                 end
                 return hit"
            );
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.eval::<i64>(&chunk))) {
                Ok(Ok(hit)) => reached += hit,
                Ok(Err(e)) => panic!("{name}: {e}"),
                Err(_) => panicked.push(name),
            }
        }
        assert!(
            panicked.is_empty(),
            "panicked on extreme numbers: {panicked:?}"
        );
        assert!(reached > 400, "only {reached} of the bindings were found");
    }
}
