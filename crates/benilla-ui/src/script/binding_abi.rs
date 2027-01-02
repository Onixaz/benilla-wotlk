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
    #[inline]
    pub(crate) fn apply(self, n: f64) -> i32 {
        match self {
            Self::Ftol => ftol(n),
            Self::Chop => chop(n),
            Self::ToInteger => tointeger(n),
        }
    }
}

/// `_ftol2` on an SSE2 machine (`0x88b9c0` → `cvttsd2si`), see [`IntCast::Ftol`].
#[inline]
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
#[inline]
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
#[inline]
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

/// A number argument as a binding takes it: mlua's typed `f64` read, which reads a number on the
/// stack with `lua_tonumber` and nothing else, and a numeric string with `coerce_number`; only
/// what neither reads (nil, a boolean, a table, a non-numeric string, a missing argument) arrives
/// as the `Value`. Every helper below takes it or a `Value` ([`NumberArg`]), with the same answer.
///
/// Measured through Lua in the tests' build, on the real bindings (medians of 21 rounds): taking
/// the `Value` cost 3 to 27 ns a call more than the typed integer read it replaces, this form 0 to
/// 8 ns, against an A/A spread of at most 3 ns. On one empty binding the typed integer read
/// costs 1.5 ns, this form 2.3 ns, the `Value` 5.8 ns, 9.2 ns with its integer test and 12.4 ns
/// with the helper calls as compiled.
pub(crate) type NumArg = mlua::Either<f64, Value>;

/// An argument that the number helpers read: `lua_tonumber` of it, `None` for one that is no
/// number nor numeric string (an `is-number` that fails), as `coerce_number` answers.
pub(crate) trait NumberArg {
    fn lua_number(self, lua: &Lua) -> mlua::Result<Option<f64>>;
}

impl NumberArg for Value {
    /// `lua_tonumber` converts only two kinds: a number is itself, and a string is what
    /// `luaO_str2d` reads from it (12340's `0x856e50`: tag 3, else tag 4 through `0x84d480`, else
    /// no number). Only the string needs Lua, so only it goes to `coerce_number`, which pushes the
    /// value back onto the stack under the state's lock; every other kind is no number.
    ///
    /// A whole number arrives as `Value::Integer`: the 5.1 build reads a number off the stack as
    /// an `i64` only when the double converts to one and back bit for bit (so `-0.0`, NaN and
    /// anything past ±2^63 stay `Value::Number`). `i as f64` is the slow path's answer: it pushes
    /// the integer with `lua_pushinteger`, whose `(double)` cast rounds as `as f64` does, and
    /// reads that double back.
    #[inline]
    fn lua_number(self, lua: &Lua) -> mlua::Result<Option<f64>> {
        match self {
            Value::Integer(i) => Ok(Some(i as f64)),
            Value::Number(n) => Ok(Some(n)),
            Value::String(_) => lua.coerce_number(self),
            _ => Ok(None),
        }
    }
}

/// The same read without taking the value, for a binding that holds its arguments: only a string is
/// cloned, for `coerce_number`. Cloning and dropping every argument to read it by value cost
/// `AddMessage` about 20 ns a call.
impl NumberArg for &Value {
    #[inline]
    fn lua_number(self, lua: &Lua) -> mlua::Result<Option<f64>> {
        match self {
            Value::Integer(i) => Ok(Some(*i as f64)),
            Value::Number(n) => Ok(Some(*n)),
            Value::String(_) => lua.coerce_number(self.clone()),
            _ => Ok(None),
        }
    }
}

impl NumberArg for NumArg {
    /// The left arm is `lua_tonumber` of a number or `coerce_number` of a numeric string, the
    /// double the `Value` form reads; the right arm is what `coerce_number` refused.
    #[inline]
    fn lua_number(self, lua: &Lua) -> mlua::Result<Option<f64>> {
        match self {
            mlua::Either::Left(n) => Ok(Some(n)),
            mlua::Either::Right(v) => v.lua_number(lua),
        }
    }
}

/// Shape A's number: `is-number`, then `lua_tonumber`, raising the binding's `Usage:` on failure. A
/// missing argument fails like a wrong-typed one (the argument fetch returns NULL past `L->top`);
/// a numeric string passes. For a binding that works on the double before its cast (`n - 1.0`).
#[inline]
pub(crate) fn number_value(lua: &Lua, v: impl NumberArg, usage: &'static str) -> mlua::Result<f64> {
    match v.lua_number(lua)? {
        Some(n) => Ok(n),
        None => Err(mlua::Error::RuntimeError(usage.into())),
    }
}

/// `lua_tonumber` of an argument, `None` for one that is no number nor numeric string (an
/// `is-number` that fails).
#[inline]
pub(crate) fn number_of(lua: &Lua, v: impl NumberArg) -> mlua::Result<Option<f64>> {
    v.lua_number(lua)
}

/// A bare `lua_tonumber` of a present argument: a non-number is 0, as [`coerced_number`] reads it.
#[inline]
pub(crate) fn bare_number(lua: &Lua, v: impl NumberArg) -> f64 {
    v.lua_number(lua).ok().flatten().unwrap_or(0.0)
}

/// Shape A: [`number_value`], then the binding's cast.
#[inline]
pub(crate) fn int_arg(
    lua: &Lua,
    v: impl NumberArg,
    usage: &'static str,
    cast: IntCast,
) -> mlua::Result<i32> {
    number_value(lua, v, usage).map(|n| cast.apply(n))
}

/// [`int_arg`] for a binding that calls `_ftol2`.
#[inline]
pub(crate) fn ftol_arg(lua: &Lua, v: impl NumberArg, usage: &'static str) -> mlua::Result<i32> {
    number_value(lua, v, usage).map(ftol)
}

/// [`int_arg`] for a binding that casts inline (chop, qword, low dword).
#[inline]
pub(crate) fn chop_arg(lua: &Lua, v: impl NumberArg, usage: &'static str) -> mlua::Result<i32> {
    number_value(lua, v, usage).map(chop)
}

/// [`int_arg`] for a binding that reads `lua_tointeger` after its `is-number` test.
#[inline]
pub(crate) fn tointeger_arg(
    lua: &Lua,
    v: impl NumberArg,
    usage: &'static str,
) -> mlua::Result<i32> {
    number_value(lua, v, usage).map(tointeger)
}

/// Shape D: an `is-number`-gated flag whose failure keeps its zero instead of raising. The value
/// must be strictly `> 0.0`, so 0, a negative and NaN are false and `0.5` or `"1"` true;
/// `SetInventoryItem`'s `nameOnly` is one.
pub(crate) fn positive_number_flag(lua: &Lua, v: Value) -> mlua::Result<bool> {
    Ok(lua.coerce_number(v)?.is_some_and(|n| n > 0.0))
}

/// Shape C: a bare `lua_tonumber` with no `is-number` guard, so it cannot fail: anything but a
/// number or numeric string reads as 0.0. The reference uses it for coordinate tuples
/// (`SetTexCoord`, `SetPosition`; colours add a clamp, [`colour_channel`]) and shape A for scalar
/// setters (`SetAlpha`, `SetWidth`, `SetValue`, `SetID`); which applies is per binding.
pub(crate) fn coerced_number(lua: &Lua, v: Option<Value>) -> f64 {
    v.and_then(|v| lua.coerce_number(v).ok().flatten())
        .unwrap_or(0.0)
}

/// One colour channel as 12340's two colour reads take it, `0x61be50` (r, g, b; alpha 1) and
/// `0x960420` (r, g, b, then [`colour_alpha`]): `lua_tonumber`, so a numeric string counts and
/// anything else is 0, then clamped to 0..1 before the dword store. Both compares are unordered for
/// NaN, which therefore reads as 1; -0.0 passes both and stays. Every Lua colour setter reads its
/// channels through this one, whatever its gate.
#[inline]
pub(crate) fn colour_channel(lua: &Lua, v: impl NumberArg) -> f32 {
    clamp_channel(bare_number(lua, v))
}

/// [`colour_channel`]'s clamp of a number already read: below 0 is 0, below 1 is itself narrowed to
/// `f32`, and 1 or above or NaN is 1.
#[inline]
pub(crate) fn clamp_channel(x: f64) -> f32 {
    if x < 0.0 {
        0.0
    } else if x < 1.0 {
        x as f32
    } else {
        1.0
    }
}

/// `0x960420`'s fourth channel: `is-number` first (`0x9604c6`), so only a number or numeric string
/// is read, and clamped as the others; `None` leaves the caller's alpha, 1.0 staged by the read
/// itself, which only `SetVertexColor` overrides by keeping the current one (`0x48c218`).
#[inline]
pub(crate) fn colour_alpha(lua: &Lua, v: impl NumberArg) -> Option<f32> {
    number_of(lua, v).ok().flatten().map(clamp_channel)
}

/// `0x960420` whole: r, g and b [`colour_channel`], then the alpha [`colour_alpha`] or 1.0.
#[inline]
pub(crate) fn colour_rgba(lua: &Lua, r: &Value, g: &Value, b: &Value, a: &Value) -> [f32; 4] {
    [
        colour_channel(lua, r),
        colour_channel(lua, g),
        colour_channel(lua, b),
        colour_alpha(lua, a).unwrap_or(1.0),
    ]
}

/// The packer both colour reads end in (`0x48bd20`): a clamped channel times 255 plus 0.5, chopped,
/// in the x87's extended precision, which `f64` matches exactly for an `f32` operand; 0..1 lands on
/// 0.5..255.5, so the chop is always a byte.
#[inline]
pub(crate) fn colour_byte(c: f32) -> u8 {
    (f64::from(c) * 255.0 + 0.5) as u8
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

/// A Lua number as f32, 0 for anything else: offset and value arguments (colours take
/// [`colour_channel`]).
pub(crate) fn as_f32(v: &Value) -> f32 {
    match v {
        Value::Number(n) => *n as f32,
        Value::Integer(i) => *i as f32,
        _ => 0.0,
    }
}

/// Argument `i` of a variadic call, nil past the end.
pub(crate) fn nth_arg(args: &mlua::MultiValue, i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Nil)
}

/// `lua_isstring`: a string, or a number, which `lua_tostring` would print.
pub(crate) fn is_string(v: &Value) -> bool {
    matches!(v, Value::String(_) | Value::Integer(_) | Value::Number(_))
}

/// `(u32)lua_tonumber(L, n) - 1`: the 0-based row of a 1-based Lua index; 0 and a negative wrap past
/// every list.
pub(crate) fn zero_based(index: i32) -> u32 {
    (index as u32).wrapping_sub(1)
}

/// A number return.
pub(crate) fn num(v: impl Into<f64>) -> Value {
    Value::Number(v.into())
}

/// A string return.
pub(crate) fn string(lua: &Lua, s: &str) -> mlua::Result<Value> {
    Ok(Value::String(lua.create_string(s)?))
}

/// A string return, nil when absent.
pub(crate) fn opt_string(lua: &Lua, s: Option<&str>) -> mlua::Result<Value> {
    s.map_or(Ok(Value::Nil), |s| string(lua, s))
}

/// The script-name argument as the verbs' `lua_isstring` takes it: a string, or a number in its
/// string form; `None` for anything else.
pub(crate) fn text_of(lua: &Lua, v: Option<&Value>) -> mlua::Result<Option<String>> {
    match v {
        Some(v @ (Value::String(_) | Value::Integer(_) | Value::Number(_))) => {
            Ok(lua.coerce_string(v.clone())?.map(|s| s.to_string_lossy()))
        }
        _ => Ok(None),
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

    /// The typed bindings' two reads with the `Value::Integer` arm answer as the slow path does, for
    /// every value a Lua argument can be: the integers the stack hands over, the doubles that stay
    /// `Value::Number`, numeric and other strings, and the non-numbers.
    #[test]
    fn number_of_and_bare_number_match_the_slow_path() {
        let lua = lua();
        let f: mlua::Function = lua
            .load("return function(...) return ... end")
            .eval()
            .unwrap();
        let mut values: Vec<Value> = [
            0.0,
            1.0,
            -1.0,
            3.0,
            -0.0,
            0.5,
            2_147_483_648.0,
            4_294_967_297.0,
            9_007_199_254_740_993.0,
            9_223_372_036_854_775_808.0,
            -9_223_372_036_854_775_808.0,
            1e300,
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ]
        .into_iter()
        .map(|d| -> Value { f.call(d).unwrap() })
        .collect();
        values.extend([i64::MAX, i64::MIN, 1 << 53].map(Value::Integer));
        for t in ["1", "1.5", " 2 ", "0x10", "1e3", "x", ""] {
            values.push(Value::String(lua.create_string(t).unwrap()));
        }
        values.extend([Value::Nil, Value::Boolean(true), Value::Boolean(false)]);
        values.push(Value::Table(lua.create_table().unwrap()));
        // The same argument read both ways off the stack, as a binding takes it: [`NumArg`] and
        // `Value`; a third, absent one compares the missing argument. It also tells which arm the
        // typed read took: every number and numeric string the left, all else the right.
        let both: mlua::Function = lua
            .create_function(
                |lua, (a, v, gone_a, gone_v): (NumArg, Value, NumArg, Value)| {
                    let left = matches!(a, mlua::Either::Left(_));
                    let typed = (number_of(lua, a.clone())?, bare_number(lua, a));
                    let untyped = (number_of(lua, v.clone())?, bare_number(lua, v));
                    let gone = (number_of(lua, gone_a)?, number_of(lua, gone_v)?);
                    Ok((
                        typed.0.map(f64::to_bits) == untyped.0.map(f64::to_bits)
                            && typed.1.to_bits() == untyped.1.to_bits(),
                        gone == (None, None),
                        left,
                    ))
                },
            )
            .unwrap();
        for v in values {
            let slow = lua.coerce_number(v.clone()).unwrap().map(f64::to_bits);
            let fast = number_of(&lua, v.clone()).unwrap().map(f64::to_bits);
            assert_eq!(fast, slow, "number_of {v:?}");
            assert_eq!(
                bare_number(&lua, v.clone()).to_bits(),
                coerced_number(&lua, Some(v.clone())).to_bits(),
                "bare_number {v:?}"
            );
            let (same, gone, left) = both
                .call::<(bool, bool, bool)>((v.clone(), v.clone()))
                .unwrap();
            assert!(same, "NumArg against Value {v:?}");
            assert!(gone, "a missing argument");
            assert_eq!(left, slow.is_some(), "the arm NumArg took for {v:?}");
        }
    }

    /// The `Value` read, by value and by reference, answers numbers and non-strings without Lua and
    /// gives only a string to `coerce_number`. For every kind of value it answers as
    /// `coerce_number` (one push and `lua_tonumber`) and as Lua's own `tonumber` do: numbers as
    /// themselves, strings as `luaO_str2d` reads them, and nil, booleans, tables, functions,
    /// threads and userdata as no number.
    #[test]
    fn the_value_read_answers_as_lua_tonumber_for_every_kind() {
        let lua = lua();
        let f: mlua::Function = lua
            .load("return function(...) return ... end")
            .eval()
            .unwrap();
        let tonumber: mlua::Function = lua
            .load("return function(v) return tonumber(v) end")
            .eval()
            .unwrap();
        let mut values: Vec<Value> = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.5,
            -2.5,
            2_147_483_648.0,
            4_294_967_297.0,
            9_007_199_254_740_993.0,
            9_223_372_036_854_775_808.0,
            -9_223_372_036_854_775_808.0,
            1e300,
            f64::MIN_POSITIVE / 2.0,
            f64::NAN,
            -f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ]
        .into_iter()
        .map(|d| -> Value { f.call(d).unwrap() })
        .collect();
        values.extend([i64::MAX, i64::MIN, (1 << 53) + 1, -7].map(Value::Integer));
        values.extend([f64::NAN, -0.0, 3.0].map(Value::Number));
        for t in [
            "1", "1.5", "-2.5", " 2 ", "\t5\n", "+3", ".5", "5.", "-0", "1e3", "1E-2", "1e400",
            "0x10", "0X1f", "-0x10", " 0x10 ", "0x", "0x1p4", "0xg", "1 x", "x", "", "   ", "inf",
            "nan", "1\u{0}9",
        ] {
            values.push(Value::String(lua.create_string(t).unwrap()));
        }
        values.extend([Value::Nil, Value::Boolean(true), Value::Boolean(false)]);
        let null = std::ptr::null_mut();
        values.push(Value::LightUserData(mlua::LightUserData(null)));
        values.push(Value::Table(lua.create_table().unwrap()));
        values.push(Value::Error(Box::new(mlua::Error::runtime("1"))));
        let made: mlua::MultiValue = lua
            .load("return print, function() end, coroutine.create(function() end), newproxy()")
            .eval()
            .unwrap();
        let kinds: Vec<&str> = made.iter().map(Value::type_name).collect();
        assert_eq!(kinds, ["function", "function", "thread", "userdata"]);
        values.extend(made);
        values.push(Value::UserData(lua.create_any_userdata(1_u8).unwrap()));

        for v in values {
            let slow = lua.coerce_number(v.clone()).unwrap().map(f64::to_bits);
            let lua_own = tonumber
                .call::<Option<f64>>(v.clone())
                .unwrap()
                .map(f64::to_bits);
            let fast = v.clone().lua_number(&lua).unwrap().map(f64::to_bits);
            let by_ref = (&v).lua_number(&lua).unwrap().map(f64::to_bits);
            assert_eq!(by_ref, fast, "by reference {v:?}");
            assert_eq!(fast, slow, "coerce_number {v:?}");
            assert_eq!(fast, lua_own, "tonumber {v:?}");
            if !matches!(v, Value::Integer(_) | Value::Number(_) | Value::String(_)) {
                assert_eq!(fast, None, "{v:?}");
            }
        }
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
        sweep(NAMES, 401);
    }

    /// The bindings that took a typed integer argument (an mlua conversion error past its type's
    /// range, and on a negative for an unsigned one) and now read it as 12340's do, called as
    /// [`every_cast_binding_takes_numbers_past_every_range`] calls its own.
    #[test]
    fn every_typed_binding_takes_numbers_past_every_range() {
        const NAMES: &str = "
        ActionHasRange AddChatWindowChannel AddChatWindowMessages BuyMerchantItem BuybackItem
        CancelPendingEquip CastPetAction CastShapeshiftForm ClickStablePet EquipPendingItem
        GetActionCooldown GetActionCount GetActionTexture GetBagName GetBinding GetBuybackItemInfo
        GetChatWindowChannels GetChatWindowInfo GetChatWindowMessages GetContainerItemCooldown
        GetContainerItemDurability GetContainerItemGems GetContainerItemID GetContainerItemInfo
        GetContainerItemLink GetInventoryAlertStatus GetItemQualityColor GetMacroIconInfo
        GetMerchantItemInfo GetMerchantItemLink GetPartyMember GetPetActionCooldown
        GetPetActionInfo GetPetitionNameInfo GetQuestIndexForTimer GetQuestItemLink
        GetQuestLogItemLink GetShapeshiftFormCooldown GetShapeshiftFormInfo GetStablePetFoodTypes
        GetStablePetInfo HasAction IsActionInRange IsAttackAction IsAutoRepeatAction
        IsConsumableAction IsCurrentAction IsEquippedAction IsUsableAction LoadBindings
        PickupAction PickupContainerItem PickupPetAction PickupStablePet PlaceAction
        RemoveChatWindowChannel RemoveChatWindowMessages SaveBindings SetAction SetAuctionItem
        SetBagItem SetBuybackItem SetChatWindowAlpha SetChatWindowColor SetChatWindowDocked
        SetChatWindowLocked SetChatWindowName SetChatWindowShown SetChatWindowSize SetFrameLevel
        SetHistoryLines SetID SetMaxLines SetMerchantItem SetPetAction SetQuestItem SetQuestLogItem
        SetShapeshift SetSpell SetTradePlayerItem SetTradeTargetItem ShowBuybackSellCursor
        ShowContainerSellCursor ShowMerchantSellCursor SplitContainerItem UnstablePet
        UseContainerItem GetContainerNumSlots SelectActiveQuest SelectAvailableQuest
        ";
        sweep(NAMES, 83);
    }

    /// Each cast form of the bindings that took a typed integer argument, read off what they answer:
    /// `_ftol2` truncates and is `0x8000_0000` past the i32 range; the inline cast keeps the low
    /// dword; a failed `is-number` raises the binding's own usage text (or answers nil where the
    /// binding does), never a conversion error; a numeric string passes.
    #[test]
    fn the_typed_bindings_read_their_numbers_as_12340_does() {
        let s = crate::script::UiScript::new().unwrap();
        let err = |chunk: &str| format!("{}", s.run(chunk).unwrap_err());
        // `_ftol2` slots: a negative or a numeric string is a slot, not an error.
        s.run(
            "assert(HasAction(-1) == nil and HasAction('1') == nil and HasAction(2 ^ 40) == nil)",
        )
        .unwrap();
        assert!(err("HasAction({})").contains("Usage: HasAction(slot)"));
        assert!(err("IsAutoRepeatAction()").contains("Usage: IsAutorepeatAction(slot)"));
        // A failed `is-number` answers nil here (`0x5a9e04`, `0x5a9d3c`).
        s.run("assert(select('#', IsActionInRange({})) == 1 and ActionHasRange('x') == nil)")
            .unwrap();
        // The inline cast keeps the low dword: 2^32 + 4 is quality 4; `_ftol2` would give
        // 0x80000000, past the palette, which answers Common's white.
        s.run(
            "local a = { GetItemQualityColor(2 ^ 32 + 4) }
             local b = { GetItemQualityColor(4) }
             local w = { GetItemQualityColor(1) }
             assert(a[4] == b[4] and a[4] ~= w[4], tostring(a[4]))
             assert(select(4, GetItemQualityColor(-1)) == w[4])
             assert(select(4, GetItemQualityColor(4.9)) == b[4])",
        )
        .unwrap();
        assert!(err("GetItemQualityColor('x')").contains("Usage: GetItemQualityColor(index)"));
        // The buyback row's usage names a slot (`0x5850a1`), the merchant row's an index.
        assert!(err("GetBuybackItemInfo('x')").contains("Usage: GetBuybackItemInfo(slot)"));
        // The stance index is compared with 0.0 before its cast: 0 raises, NaN passes.
        assert!(err("GetShapeshiftFormInfo(0)").contains("Usage: GetShapeshiftFormInfo(index)"));
        s.run("GetShapeshiftFormInfo(0 / 0) CastShapeshiftForm(-1)")
            .unwrap();
        // Frame methods: `_ftol2` into the record, its usage text naming the frame.
        s.run(
            "BX_F = CreateFrame('Frame', 'BX_TypedFrame')
             BX_F:SetID(3.9) assert(BX_F:GetID() == 3)
             BX_F:SetID(2 ^ 31) assert(BX_F:GetID() == -2147483648)
             BX_F:SetFrameLevel('7.5') assert(BX_F:GetFrameLevel() == 7)",
        )
        .unwrap();
        assert!(err("BX_F:SetID({})").contains("Usage: BX_TypedFrame:SetID(ID)"));
        assert!(err("BX_F:SetFrameLevel(-1)")
            .contains("BX_TypedFrame:SetFrameLevel(): Passed negative frame level: -1"));
        assert!(
            err("BX_F:SetFrameLevel(2 ^ 31)").contains("Passed negative frame level: -2147483648")
        );
        s.run("BX_E = CreateFrame('EditBox', 'BX_TypedEdit') BX_E:SetHistoryLines(2.5)")
            .unwrap();
        assert_eq!(s.eval::<i64>("return BX_E:GetHistoryLines()").unwrap(), 2);
        assert!(err("BX_E:SetHistoryLines(0.5)")
            .contains("Usage: BX_TypedEdit:SetHistoryLines(numLines)"));
        // The binding sets: a bare `lua_tonumber` (a non-number is set 0), then the range test.
        assert!(err("SaveBindings(3)").contains("Usage: SaveBindings(1||2)"));
        assert!(err("SaveBindings('x')").contains("Usage: SaveBindings(1||2)"));
        assert!(err("LoadBindings(3.5)").contains("Usage: LoadBindings(0||1||2)"));
        s.run("LoadBindings('x')").unwrap();
    }

    /// The typed bindings whose cast reaches state, read back: the chat window index's inline cast
    /// and its font size's `_ftol2`, the tooltip spell slot taken 1 off before its `_ftol2`, the
    /// bag and slot's `_ftol2`, and the new container count's.
    #[test]
    fn the_typed_bindings_store_what_12340_stores() {
        use crate::script::container::{ContainerSlot, ContainerState};
        let mut s = crate::script::UiScript::new().unwrap();
        let err =
            |s: &crate::script::UiScript, chunk: &str| format!("{}", s.run(chunk).unwrap_err());
        let size = |s: &crate::script::UiScript, id: i64| {
            s.eval::<i64>(&format!("return (select(2, GetChatWindowInfo({id})))"))
                .unwrap()
        };
        // The window index keeps the qword's low dword (`0x4fc416`): 2^32 + 1 is window 1, 1.7 is
        // window 1, -0.5 is 0, no window.
        s.run("SetChatWindowSize(1, 12) SetChatWindowSize(2^32 + 1, 17)")
            .unwrap();
        assert_eq!(size(&s, 1), 17);
        s.run("SetChatWindowSize(1.7, 15) SetChatWindowSize(-0.5, 20)")
            .unwrap();
        assert_eq!(size(&s, 1), 15);
        assert_eq!(
            s.arity("GetChatWindowInfo(2^32 + 11)").unwrap(),
            0,
            "low dword 11, past the ten"
        );
        // The size is `_ftol2`, dropped when not above 0 (`0x4fc432`): 13.9 is 13; 0.5, -0.5,
        // NaN and 2^31 (0x80000000) leave it; a numeric string passes.
        s.run("SetChatWindowSize(1, 13.9)").unwrap();
        assert_eq!(size(&s, 1), 13);
        for bad in ["0.5", "-0.5", "0/0", "2^31", "2^32 + 14"] {
            s.run(&format!("SetChatWindowSize(1, {bad})")).unwrap();
            assert_eq!(size(&s, 1), 13, "SetChatWindowSize(1, {bad})");
        }
        s.run("SetChatWindowSize('1', '16')").unwrap();
        assert_eq!(size(&s, 1), 16);
        assert!(
            err(&s, "SetChatWindowSize(1, 'x')").contains("Usage: SetChatWindowSize(index, size)")
        );
        assert!(
            err(&s, "SetChatWindowSize({}, 12)").contains("Usage: SetChatWindowSize(index, size)")
        );

        // The tooltip spell slot is `_ftol2(n - 1)` in [0, 0x400) (`0x625a3f`): 0.5 and 1024.5
        // are slots 0 and 1023; 0, NaN, 2^31 + 2 and 1025 raise.
        s.run("BX_T = CreateFrame('GameTooltip', 'BX_TypedTip')")
            .unwrap();
        for ok in ["0.5", "1", "1.7", "1024.5", "'3'"] {
            s.run(&format!("BX_T:SetSpell({ok}, 'spell')"))
                .unwrap_or_else(|e| panic!("SetSpell({ok}): {e}"));
        }
        for bad in ["0", "-0.5", "0/0", "2^31 + 2", "1025", "'x'"] {
            assert!(
                err(&s, &format!("BX_T:SetSpell({bad}, 'spell')"))
                    .contains("Invalid spell slot in BX_TypedTip:SetSpell"),
                "SetSpell({bad})"
            );
        }
        assert!(
            err(&s, "BX_T:SetSpell(1, {})").contains("Invalid spell slot in BX_TypedTip:SetSpell")
        );

        // Bag and slot are `_ftol2` (`0x5d73ca`, `0x5d73e2`): 1.7 is slot 1, a numeric string
        // passes, and 2^32 + 1 is 0x80000000, no slot, where a low dword would be slot 1.
        let mut bag = ContainerState {
            num_slots: 4,
            ..Default::default()
        };
        bag.slots.insert(
            1,
            ContainerSlot {
                item_id: 117,
                count: 1,
                ..Default::default()
            },
        );
        s.set_container(0, Some(bag));
        for (args, id) in [
            ("0, 1", Some(117)),
            ("'0', '1'", Some(117)),
            ("-0.5, 1.7", Some(117)),
            ("0, 2^32 + 1", None),
            ("2^32, 1", None),
            ("0, 0/0", None),
        ] {
            assert_eq!(
                s.eval::<Option<i64>>(&format!("return GetContainerItemID({args})"))
                    .unwrap(),
                id,
                "GetContainerItemID({args})"
            );
        }
        assert!(err(&s, "GetContainerItemID(0, 'x')")
            .contains("Usage: GetContainerItemID(index, slot)"));
        // `GetContainerNumSlots` is `_ftol2` too (`0x5d74fa`), after its own `is-number`.
        for (arg, n) in [
            ("0", 4),
            ("'0'", 4),
            ("0.9", 4),
            ("-0.5", 4),
            ("2^32", 0),
            ("0/0", 0),
        ] {
            assert_eq!(
                s.eval::<i64>(&format!("return GetContainerNumSlots({arg})"))
                    .unwrap(),
                n,
                "GetContainerNumSlots({arg})"
            );
        }
        assert!(err(&s, "GetContainerNumSlots('x')").contains("Usage: GetContainerNumSlots(index)"));
        // The quest selects: `is-number` or the usage error (`0x58d58f`, `0x58d51f`), then the
        // inline cast's low dword: 2^32 + 1 is row 1 and NaN row 0, where `_ftol2` would give
        // 0x80000000 for both.
        let mut view = crate::script::live::TestView::default();
        s.with_live(&mut view, |s| {
            s.run("SelectActiveQuest('1') SelectAvailableQuest(2^32 + 1) SelectActiveQuest(0/0)")
                .unwrap()
        });
        let select = |active, index| -> Result<crate::script::QuestAction, _> {
            Err(crate::script::QuestSelect { active, index })
        };
        assert_eq!(
            view.quest_calls,
            vec![select(true, 1), select(false, 1), select(true, 0)]
        );
        assert!(err(&s, "SelectActiveQuest('x')").contains("Usage: SelectActiveQuest(index)"));
        assert!(err(&s, "SelectAvailableQuest()").contains("Usage: SelectAvailableQuest(index)"));
    }

    /// The bindings that rounded, saturated or tested in another order than 12340's read, called
    /// as [`every_cast_binding_takes_numbers_past_every_range`] calls its own.
    #[test]
    fn every_rounding_binding_takes_numbers_past_every_range() {
        const NAMES: &str = "
        AddMessage CallCompanion ClickLandmark GetAuctionSort GetCombatRating GetCombatRatingBonus
        GetCompanionCooldown GetCompanionInfo GetGuildRosterLastOnline GetMapLandmarkInfo
        GetMapOverlayInfo GetMapZones GetMaxCombatRatingBonus GetPossessInfo GetText
        GetThreatStatusColor PickupCompanion SetInboxItem SetMerchantCostItem SetMultiCastSpell
        SetMultisampleFormat SetPossession SetScreenResolution SetSpellByID SetTotem StartMovie
        UnitPowerType UpdateColorByID
        ";
        sweep(NAMES, 28);
    }

    /// The rounding, unsigned and order reads, each class with 1.7, 2.5, -1, -0.5, 2^32 + 1 and NaN
    /// where the answer tells them apart: `lua_tointeger` rounds half to even and is 0x80000000
    /// past the i32 range; the inline chop truncates and keeps the qword's low dword; each index is
    /// 1 off and tested unsigned where 12340 tests it so.
    #[test]
    fn the_rounding_bindings_read_their_numbers_as_12340_does() {
        let mut s = crate::script::UiScript::new().unwrap();
        let ok = |s: &crate::script::UiScript, chunk: &str| {
            s.run(chunk).unwrap_or_else(|e| panic!("{chunk}: {e}"));
        };
        let err =
            |s: &crate::script::UiScript, chunk: &str| format!("{}", s.run(chunk).unwrap_err());

        // The rating index chops, 1 off, below 25 unsigned (`0x60ddfc`, `0x60debc`, `0x60830b`).
        for i in ["1", "1.7", "2.5", "25.7", "2 ^ 32 + 1", "'3'"] {
            ok(
                &s,
                &format!("GetCombatRating({i}) GetCombatRatingBonus({i})"),
            );
        }
        // 12340's texts (`0xa1f780` with 25; a non-number the usage, `0xa22ff4`, `0xa23018`).
        for i in ["0.5", "-1", "-0.5", "0 / 0", "26", "2 ^ 31", "'x'"] {
            for verb in ["GetCombatRating", "GetCombatRatingBonus"] {
                let want = if i == "'x'" {
                    format!("Usage: {verb}(ratingIndex)")
                } else {
                    "ratingIndex is in the range 1 .. 25".to_string()
                };
                let got = err(&s, &format!("{verb}({i})"));
                assert!(got.contains(&want), "{verb}({i}): {got}");
            }
        }
        // 0-based 14..=16 answer the constant, every other -1: 14.6 is index 13, 17.5 index 16.
        let cap = |s: &crate::script::UiScript, i: &str| {
            s.eval::<f64>(&format!("return GetMaxCombatRatingBonus({i})"))
                .unwrap()
        };
        assert_eq!(cap(&s, "14.6"), -1.0);
        assert_eq!(cap(&s, "17.5"), cap(&s, "15"));
        assert_eq!(cap(&s, "2 ^ 32 + 15"), cap(&s, "15"));
        assert_ne!(cap(&s, "15"), -1.0);

        // The auction criterion is `lua_tointeger` (`0x59ad7e`): 1.5 and 2.5 are criterion 2,
        // 1.4 criterion 1, 2^32 + 1 is 0x80000000 and none.
        let sort = |s: &crate::script::UiScript, i: &str| {
            s.eval::<Option<String>>(&format!("return (GetAuctionSort('list', {i}))"))
                .unwrap()
        };
        let (first, second) = (sort(&s, "1"), sort(&s, "2"));
        assert_ne!(first, second);
        for (i, want) in [
            ("1.5", &second),
            ("2.5", &second),
            ("1.4", &first),
            ("'2'", &second),
            ("2 ^ 32 + 1", &None),
            ("0.5", &None),
            ("-0.5", &None),
            ("0 / 0", &None),
        ] {
            assert_eq!(&sort(&s, i), want, "GetAuctionSort('list', {i})");
        }
        assert!(err(&s, "GetAuctionSort('list', 'x')").contains("Usage: GetAuctionSort"));

        // The totem slot is `lua_tointeger` 1 off (`0x5ab8f6`) and spell 0 clears it; usage only
        // when neither argument passes `is-number`, a numeric string included (`0x5ab8b0`).
        let cleared = |s: &mut crate::script::UiScript, args: &str| {
            s.run(&format!("SetMultiCastSpell({args})"))
                .unwrap_or_else(|e| panic!("SetMultiCastSpell({args}): {e}"));
            s.take_script_calls()
                .into_iter()
                .filter_map(|c| match c {
                    crate::script::ScriptCall::ActionWord { slot, word: 0 } => Some(slot),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let slot_134 = cleared(&mut s, "134, 0");
        assert_eq!(slot_134.len(), 1);
        assert_eq!(cleared(&mut s, "133.5, 0"), slot_134, "half to even");
        assert_eq!(cleared(&mut s, "134.5, 0"), slot_134, "half to even");
        assert_eq!(cleared(&mut s, "'134', '0'"), slot_134, "numeric strings");
        assert_ne!(cleared(&mut s, "133.4, 0"), slot_134);
        assert!(cleared(&mut s, "2 ^ 32 + 134, 0").is_empty(), "0x80000000");
        assert!(cleared(&mut s, "0 / 0, 0").is_empty());
        assert!(err(&s, "SetMultiCastSpell('x', {})").contains("Usage: SetMultiCastSpell"));

        // The tooltip spell id is `lua_tointeger` and a negative raises (`0x625bd5`): 2^32 + 5 and
        // NaN are 0x80000000; -0.5 rounds to 0.
        ok(&s, "BX_T = CreateFrame('GameTooltip', 'BX_RoundTip')");
        for id in ["2 ^ 32 + 5", "0 / 0", "-1.5", "2 ^ 31"] {
            assert!(
                err(&s, &format!("BX_T:SetSpellByID({id})"))
                    .contains("Invalid spell ID in BX_RoundTip:SetSpellByID"),
                "SetSpellByID({id})"
            );
        }
        for id in ["-0.5", "0", "1.5", "'7'"] {
            ok(&s, &format!("BX_T:SetSpellByID({id})"));
        }
        // The inbox tooltip's usage names its frame (`0x62fa38`).
        assert!(err(&s, "BX_T:SetInboxItem('x', 1)")
            .contains("Usage: BX_RoundTip:SetInboxItem(messageIndex, attachmentIndex)"));
    }

    /// Calls each named global, and each frame method of that name, with numbers past every cast's
    /// range in every argument position; a Rust panic fails the test, a raised Lua error does not.
    fn sweep(names: &str, min_reached: i64) {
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
        for name in names.split_whitespace() {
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
        assert!(
            reached >= min_reached,
            "only {reached} of the bindings were found"
        );
    }
}
