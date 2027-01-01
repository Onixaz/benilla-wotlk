//! 3.3.5a's `SetFormattedText` formatter (`0x818070`), which is the client's own and not
//! `string.format`. It takes `%N$` argument positions and reads the format and each `%s` argument
//! with `luaL_checklstring` (`0x84f9f0`) and each numeric one with `luaL_checknumber`
//! (`0x84fab0`), one at a time as the walk reaches them, so a missing or wrong argument raises
//! `luaL_argerror`'s text (`0x84f8b0`). It hands each conversion to MSVC's `_vsnprintf`
//! (`0x88bbd2`, through a printf wrapper, `0x76f070`) inside the binding's 4096-byte buffer.

use mlua::{Lua, MultiValue, Value};

/// The binding's stack buffer (`0x48d864`, `0x9779e5`: `0x1000`), its terminator included.
const BUFFER: usize = 0x1000;

/// The longest flags-width-precision run one conversion takes (`0x818175`).
const MAX_SPEC: usize = 0x7d;

/// `fmt, ...` formatted as `0x818070` does: `args` is the binding's stack from its second slot,
/// the format first. The text ends at the first NUL, as the C string the setter receives does.
pub(crate) fn format(lua: &Lua, args: &MultiValue) -> mlua::Result<String> {
    let mut stack = Stack {
        args,
        converted: Vec::new(),
    };
    // The format is the binding's second slot (`0x818094`).
    let fmt = stack.string(lua, 0)?;
    // Past the end the scan reads the string's terminator.
    let at = |i: usize| fmt.get(i).copied().unwrap_or(0);

    let mut out: Vec<u8> = Vec::new();
    // Bytes left in the buffer, the terminator's included.
    let mut room = BUFFER;
    let put = |out: &mut Vec<u8>, room: &mut usize, piece: &[u8]| {
        // The printf wrapper writes at most `size - 1` and answers what it wrote.
        let n = piece.len().min(*room - 1);
        out.extend_from_slice(&piece[..n]);
        *room -= n;
    };
    let mut p = 0;
    let mut arg = 0usize;
    while p < fmt.len() && room > 1 {
        let c = fmt[p];
        p += 1;
        if c != b'%' {
            put(&mut out, &mut room, &[c]);
            continue;
        }
        if at(p) == b'%' {
            put(&mut out, &mut room, b"%");
            p += 1;
            continue;
        }
        // `%N$` names argument N, one digit; the next unnamed one follows it.
        if at(p).is_ascii_digit() && at(p + 1) == b'$' {
            arg = usize::from(at(p) - b'0');
            p += 2;
        } else {
            arg += 1;
        }
        let start = p;
        while matches!(at(p), b'-' | b'+' | b' ' | b'#' | b'0') {
            p += 1;
        }
        while at(p).is_ascii_digit() {
            p += 1;
        }
        if at(p) == b'.' {
            p += 1;
        }
        if at(p) == b'-' {
            p += 1;
        }
        while at(p).is_ascii_digit() {
            p += 1;
        }
        if p - start > MAX_SPEC {
            return Err(raise(lua, "invalid format (width or precision too long)"));
        }
        let spec = Spec::parse(&fmt[start..p]);
        let conv = at(p);
        p += 1;
        match conv {
            // The low byte of `_ftol`'s integer, written raw: no width, no padding.
            b'c' => put(&mut out, &mut room, &[ftol(stack.number(lua, arg)?) as u8]),
            // `0x84f030` then swaps `.` and `,` between digits under a locale flag, which an
            // integer's text never holds.
            b'd' | b'i' => {
                let v = ftol(stack.number(lua, arg)?);
                let text = spec.integer(v < 0, u64::from(v.unsigned_abs()), 10, false, true);
                put(&mut out, &mut room, &text);
            }
            b'o' | b'u' | b'x' | b'X' => {
                let v = truncate(stack.number(lua, arg)?) as u32;
                let (base, upper) = match conv {
                    b'o' => (8, false),
                    b'u' => (10, false),
                    b'x' => (16, false),
                    _ => (16, true),
                };
                let text = spec.integer(false, u64::from(v), base, upper, false);
                put(&mut out, &mut room, &text);
            }
            // `F` is rewritten to `f` in the spec (`0x818290`).
            b'e' | b'E' | b'f' | b'F' | b'g' | b'G' => {
                let upper = matches!(conv, b'E' | b'G');
                let number = stack.number(lua, arg)?;
                let text = spec.float(conv.to_ascii_lowercase(), upper, number);
                put(&mut out, &mut room, &text);
            }
            b's' => {
                let s = stack.string(lua, arg)?;
                put(&mut out, &mut room, &spec.string(&s));
            }
            _ => return Err(raise(lua, "invalid option in `format'")),
        }
    }
    if let Some(nul) = out.iter().position(|&b| b == 0) {
        out.truncate(nul);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// The binding's stack from its second slot (`args[i]` is slot `i + 2`), with the numbers that
/// `lua_tolstring` has turned into strings in place (`0x856ea0` stores the string in the slot), so
/// that a later conversion of the same `%N$` slot reads the string.
struct Stack<'a> {
    args: &'a MultiValue,
    converted: Vec<(usize, mlua::String)>,
}

impl Stack<'_> {
    fn get(&self, i: usize) -> Option<Value> {
        match self.converted.iter().find(|(at, _)| *at == i) {
            Some((_, s)) => Some(Value::String(s.clone())),
            None => self.args.get(i).cloned(),
        }
    }

    /// `luaL_checknumber` (`0x84fab0`): a number, or a string that converts to one, else raise.
    fn number(&self, lua: &Lua, i: usize) -> mlua::Result<f64> {
        let Some(v) = self.get(i) else {
            return Err(arg_error(lua, i + 2, "number", "no value"));
        };
        match lua.coerce_number(v.clone())? {
            Some(n) => Ok(n),
            None => Err(arg_error(lua, i + 2, "number", type_name(&v))),
        }
    }

    /// `luaL_checklstring` (`0x84f9f0`): a string's bytes, or a number's text (left in the slot in
    /// its place), else raise.
    fn string(&mut self, lua: &Lua, i: usize) -> mlua::Result<Vec<u8>> {
        let s = match self.get(i) {
            None => return Err(arg_error(lua, i + 2, "string", "no value")),
            Some(Value::String(s)) => s,
            Some(v @ (Value::Integer(_) | Value::Number(_))) => {
                let Some(s) = lua.coerce_string(v)? else {
                    return Err(arg_error(lua, i + 2, "string", "number"));
                };
                self.converted.push((i, s.clone()));
                s
            }
            Some(v) => return Err(arg_error(lua, i + 2, "string", type_name(&v))),
        };
        Ok(s.as_bytes().to_vec())
    }
}

/// `luaL_typename`: Lua's name of the value's type.
pub(super) fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Nil => "nil",
        Value::Boolean(_) => "boolean",
        Value::LightUserData(_) | Value::UserData(_) | Value::Error(_) => "userdata",
        Value::Integer(_) | Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Table(_) => "table",
        Value::Function(_) => "function",
        Value::Thread(_) => "thread",
        other => other.type_name(),
    }
}

/// `luaL_argerror` (`0x84f8b0`) for stack slot `slot`: `bad argument #%d to '%s' (%s expected, got
/// %s)`, the binding's name from its call (`?` without one), and a method call's slots counted
/// from its first argument after the object. Lua 5.1's `getinfo "n"` names a function only from a
/// Lua caller's call instruction, so a call from C, or from one of Benilla's Lua stand-ins for the
/// reference's C code (a hook wrapper, `securecall`), has no name.
pub(super) fn arg_error(lua: &Lua, slot: usize, expected: &str, got: &str) -> mlua::Error {
    let (name, method) = if super::stdlib::runs_as_c(lua, 1) {
        (None, false)
    } else {
        lua.inspect_stack(0, |d| {
            let names = d.names();
            (
                names.name.map(|n| n.into_owned()),
                names.name_what == Some("method"),
            )
        })
        .unwrap_or((None, false))
    };
    // `luaL_argerror` (`0x84f8b0`, `0x84f90f`-`0x84f925`): a method counts from its object, and a
    // bad object is `bad self` (`0xa473d4`). The formatter reads slot 2 or later, so only
    // `time`'s slot 1 can reach it.
    let name = name.as_deref().unwrap_or("?");
    if method && slot == 1 {
        return raise(
            lua,
            &format!("calling '{name}' on bad self ({expected} expected, got {got})"),
        );
    }
    let narg = if method { slot - 1 } else { slot };
    raise(
        lua,
        &format!("bad argument #{narg} to '{name}' ({expected} expected, got {got})"),
    )
}

/// `luaL_error` (`0x84f280`): the message behind `luaL_where(L, 1)` (`0x84f210`), the calling
/// line as `short_src:line: ` when it has one. Level 1 is the binding's caller; a C caller has no
/// line, and neither has one of Benilla's Lua stand-ins for the reference's C code.
pub(super) fn raise(lua: &Lua, msg: &str) -> mlua::Error {
    if super::stdlib::runs_as_c(lua, 1) {
        return mlua::Error::runtime(msg.to_owned());
    }
    let at = lua
        .inspect_stack(1, |d| {
            let line = d.current_line().filter(|&l| l > 0)?;
            let src = d.source();
            Some(format!(
                "{}:{line}: ",
                src.short_src.as_deref().unwrap_or("")
            ))
        })
        .flatten()
        .unwrap_or_default();
    mlua::Error::runtime(format!("{at}{msg}"))
}

/// `%c`, `%d` and `%i`'s integer: `_ftol` (`0x88b9c0`, called at `0x8181da` and `0x8181fa`), which
/// runs `cvttsd2si` on every SSE2 machine: the value truncated toward zero, and the integer
/// indefinite `0x80000000` for NaN, an infinity or a value whose truncation is outside 32 bits.
fn ftol(n: f64) -> i32 {
    // -2^31 - 1 and 2^31, exact as doubles: the open range whose truncations fit.
    if n > -2_147_483_649.0 && n < 2_147_483_648.0 {
        n as i32
    } else {
        i32::MIN
    }
}

/// `%o`, `%u`, `%x` and `%X`'s integer: `fistp qword` under a chop control word (`0x818245`), its low
/// dword taken: a value past 64 bits, or NaN, is the integer indefinite, whose low dword is 0.
fn truncate(n: f64) -> i32 {
    // 2^63, exact as a double.
    const LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if (-LIMIT..LIMIT).contains(&n) {
        n as i64 as i32
    } else {
        0
    }
}

/// One conversion's flags, width and precision.
#[derive(Default)]
struct Spec {
    left: bool,
    plus: bool,
    space: bool,
    alt: bool,
    zero: bool,
    width: usize,
    precision: Option<usize>,
}

impl Spec {
    fn parse(s: &[u8]) -> Spec {
        let mut spec = Spec::default();
        let mut i = 0;
        while let Some(&c) = s.get(i) {
            match c {
                b'-' => spec.left = true,
                b'+' => spec.plus = true,
                b' ' => spec.space = true,
                b'#' => spec.alt = true,
                b'0' => spec.zero = true,
                _ => break,
            }
            i += 1;
        }
        let digits = |i: &mut usize| {
            let mut n = 0usize;
            while let Some(d) = s.get(*i).filter(|c| c.is_ascii_digit()) {
                // No width outgrows the buffer, so a longer one pads the same.
                n = (n * 10 + usize::from(d - b'0')).min(BUFFER);
                *i += 1;
            }
            n
        };
        spec.width = digits(&mut i);
        if s.get(i) == Some(&b'.') {
            i += 1;
            // A `-` after the point is C's negative precision: none.
            let negative = s.get(i) == Some(&b'-');
            if negative {
                i += 1;
            }
            let p = digits(&mut i);
            spec.precision = (!negative).then_some(p);
        }
        spec
    }

    /// The sign column of a signed conversion.
    fn sign(&self, negative: bool) -> &'static [u8] {
        if negative {
            b"-"
        } else if self.plus {
            b"+"
        } else if self.space {
            b" "
        } else {
            b""
        }
    }

    /// `prefix` then `body`, padded to the width: spaces on the right under `-`, zeros between
    /// the two under `0` (MSVC zero-pads every conversion, `%s` included), else spaces first.
    fn pad(&self, prefix: &[u8], body: &[u8], zero: bool) -> Vec<u8> {
        let fill = self.width.saturating_sub(prefix.len() + body.len());
        let mut out = Vec::with_capacity(prefix.len() + body.len() + fill);
        if self.left {
            out.extend_from_slice(prefix);
            out.extend_from_slice(body);
            out.resize(out.len() + fill, b' ');
        } else if zero {
            out.extend_from_slice(prefix);
            out.resize(out.len() + fill, b'0');
            out.extend_from_slice(body);
        } else {
            out.resize(fill, b' ');
            out.extend_from_slice(prefix);
            out.extend_from_slice(body);
        }
        out
    }

    fn integer(&self, negative: bool, mag: u64, base: u32, upper: bool, signed: bool) -> Vec<u8> {
        let mut digits = match base {
            8 => format!("{mag:o}"),
            16 if upper => format!("{mag:X}"),
            16 => format!("{mag:x}"),
            _ => mag.to_string(),
        }
        .into_bytes();
        match self.precision {
            // An explicit zero precision prints no digit for zero.
            Some(0) if mag == 0 => digits.clear(),
            Some(p) if p > digits.len() => {
                let mut z = vec![b'0'; p - digits.len()];
                z.extend_from_slice(&digits);
                digits = z;
            }
            _ => {}
        }
        if base == 8 && self.alt && digits.first() != Some(&b'0') {
            digits.insert(0, b'0');
        }
        let prefix: &[u8] = match base {
            _ if signed => self.sign(negative),
            // `#` puts `0x` ahead of a nonzero value's digits and of any zero padding.
            16 if self.alt && mag != 0 && upper => b"0X",
            16 if self.alt && mag != 0 => b"0x",
            _ => b"",
        };
        // A precision turns the `0` flag off for integers.
        self.pad(prefix, &digits, self.zero && self.precision.is_none())
    }

    /// `e`, `f` or `g` (lowercase `conv`), its letters capitalised under `upper`.
    fn float(&self, conv: u8, upper: bool, v: f64) -> Vec<u8> {
        let negative = v.is_sign_negative();
        let prefix = self.sign(negative);
        let a = v.abs();
        if !a.is_finite() {
            // MSVC's spellings. Deviation: the reference also runs them through the precision
            // (`%f` prints `1.#INF00`); benilla prints them bare.
            let body: &[u8] = if a.is_infinite() {
                b"1.#INF"
            } else if negative {
                b"1.#IND"
            } else {
                b"1.#QNAN"
            };
            return self.pad(prefix, body, self.zero);
        }
        let precision = self.precision.unwrap_or(6);
        let d = Digits::of(a);
        let mut body = match conv {
            b'f' => d.fixed(precision, self.alt),
            b'e' => d.exponential(precision, self.alt),
            _ => {
                let p = precision.max(1);
                let x = d.exponent_at(p);
                let text = if x >= -4 && x < p as i32 {
                    d.fixed((p as i32 - 1 - x) as usize, self.alt)
                } else {
                    d.exponential(p - 1, self.alt)
                };
                if self.alt {
                    text
                } else {
                    trim_g(text)
                }
            }
        };
        if upper {
            body.make_ascii_uppercase();
        }
        self.pad(prefix, &body, self.zero)
    }

    fn string(&self, s: &[u8]) -> Vec<u8> {
        // `%s` stops at a NUL, as C reads the string.
        let s = s.split(|&b| b == 0).next().unwrap_or_default();
        let s = match self.precision {
            Some(p) if p < s.len() => &s[..p],
            _ => s,
        };
        self.pad(b"", s, self.zero)
    }
}

/// A non-negative finite value as the MSVC CRT converts it: 17 significant digits, which each
/// conversion then rounds half-up at its own place. A tie therefore rounds up (`%.1f` of 0.25 is
/// `0.3`), where a correctly rounded `printf` gives `0.2`.
struct Digits {
    /// ASCII digits; the value is `d[0].d[1..] * 10^exp`.
    digits: Vec<u8>,
    exp: i32,
}

impl Digits {
    fn of(a: f64) -> Digits {
        let s = format!("{a:.16e}");
        let (mantissa, exp) = s.split_once('e').expect("Rust's `e` form has an exponent");
        Digits {
            digits: mantissa.bytes().filter(u8::is_ascii_digit).collect(),
            exp: exp.parse().expect("an integer exponent"),
        }
    }

    /// The first `keep` significant digits rounded half-up, and whether the carry added one in
    /// front (`9.96` kept to two is `100`). A `keep` of zero or less rounds every digit away.
    fn round(&self, keep: i32) -> (Vec<u8>, bool) {
        let Ok(k) = usize::try_from(keep) else {
            return (Vec::new(), false);
        };
        let mut out: Vec<u8> = self.digits.iter().copied().take(k).collect();
        out.resize(k, b'0');
        if self.digits.get(k).is_none_or(|&d| d < b'5') {
            return (out, false);
        }
        for d in out.iter_mut().rev() {
            if *d == b'9' {
                *d = b'0';
            } else {
                *d += 1;
                return (out, false);
            }
        }
        out.insert(0, b'1');
        (out, true)
    }

    /// The exponent `%e` prints at `keep` significant digits, after its rounding.
    fn exponent_at(&self, keep: usize) -> i32 {
        let keep = i32::try_from(keep).unwrap_or(i32::MAX);
        self.exp + i32::from(self.round(keep).1)
    }

    /// `%.Nf`; `#` keeps the point at zero precision.
    fn fixed(&self, precision: usize, alt: bool) -> Vec<u8> {
        let p = i32::try_from(precision).unwrap_or(i32::MAX);
        let (mut s, carried) = self.round(self.exp.saturating_add(1).saturating_add(p));
        // Digits ahead of the point.
        let mut point = self.exp + 1 + i32::from(carried);
        if point <= 0 {
            let lead = (1 - point) as usize;
            s.splice(0..0, std::iter::repeat_n(b'0', lead));
            point = 1;
        }
        let point = point as usize;
        s.resize(point + precision, b'0');
        if precision > 0 || alt {
            s.insert(point, b'.');
        }
        s
    }

    /// `%.Ne`, with MSVC's exponent of at least three digits.
    fn exponential(&self, precision: usize, alt: bool) -> Vec<u8> {
        let keep = i32::try_from(precision)
            .unwrap_or(i32::MAX)
            .saturating_add(1);
        let (mut s, carried) = self.round(keep);
        s.truncate(precision + 1);
        // Zero has no leading digit to find; it prints `0.000000e+000`.
        let exp = if self.digits.iter().all(|&d| d == b'0') {
            0
        } else {
            self.exp + i32::from(carried)
        };
        if precision > 0 || alt {
            s.insert(1, b'.');
        }
        let sign = if exp < 0 { '-' } else { '+' };
        s.extend_from_slice(format!("e{sign}{:03}", exp.unsigned_abs()).as_bytes());
        s
    }
}

/// `%g`'s trailing zeros removed from the fraction, and the point if nothing follows it.
fn trim_g(text: Vec<u8>) -> Vec<u8> {
    let e = text.iter().position(|&b| b == b'e').unwrap_or(text.len());
    let (head, tail) = text.split_at(e);
    if !head.contains(&b'.') {
        return text;
    }
    let mut end = head.len();
    while head[end - 1] == b'0' {
        end -= 1;
    }
    if head[end - 1] == b'.' {
        end -= 1;
    }
    let mut out = head[..end].to_vec();
    out.extend_from_slice(tail);
    out
}

#[cfg(test)]
mod tests {

    use crate::script::UiScript;

    fn wotlk() -> UiScript {
        let s = UiScript::new().unwrap();
        s.eval::<()>(
            r#"local f = CreateFrame("Frame", "Holder")
               Label = f:CreateFontString("Label", "ARTWORK") Label:SetFont('Fonts/FRIZQT__.TTF', 12)
               Btn = CreateFrame("Button", "Btn", f)
               Check = CreateFrame("CheckButton", "Check", f)"#,
        )
        .unwrap();
        s
    }

    /// `Label:SetFormattedText(<args>)`, read back.
    fn formatted(s: &UiScript, args: &str) -> Option<String> {
        s.eval(&format!(
            "Label:SetFormattedText({args}) return Label:GetText()"
        ))
        .unwrap()
    }

    /// `WorldFrame_OnUpdate`'s framerate line.
    #[test]
    fn the_framerate_line_prints_one_decimal() {
        let s = wotlk();
        assert_eq!(formatted(&s, r#""%.1f", 59.94"#).as_deref(), Some("59.9"));
        assert_eq!(formatted(&s, r#""%.1f", 60"#).as_deref(), Some("60.0"));
    }

    #[test]
    fn conversions_print_as_the_msvc_crt_does() {
        let s = wotlk();
        let rows = [
            (r#""%d", 3.9"#, "3"),
            (r#""%d", -3.9"#, "-3"),
            (
                r#""%i/%04d/%-4d/%+d/% d", 1, -7, 7, 5, 5"#,
                "1/-007/7   /+5/ 5",
            ),
            (r#""%.3d/%5.3d", 7, 7"#, "007/  007"),
            (
                r#""%x %X %#x %#X %o %#o %u", 255, 255, 255, 255, 8, 8, -1"#,
                "ff FF 0xff 0XFF 10 010 4294967295",
            ),
            (
                r#""%5.2f/%-7.1f/%07.2f/%+.0f/%#.0f", 3.14159, 2.25, -1.5, 2, 2"#,
                " 3.14/2.3    /-001.50/+2/2.",
            ),
            (r#""%F", 1.5"#, "1.500000"),
            (
                r#""%e/%.2E/%e", 12345.678, 0.000123, 0"#,
                "1.234568e+004/1.23E-004/0.000000e+000",
            ),
            (
                r#""%g/%g/%g/%g/%G/%g", 0.0001, 0.00001, 100000, 1000000, 1e-10, 0"#,
                "0.0001/1e-005/100000/1e+006/1E-010/0",
            ),
            (r#""%g/%#g/%.3g", 2.5, 2.5, 99.96"#, "2.5/2.50000/100"),
            (
                r#""%s/%.2s/%5s/%-5s/%05s", "abc", "abc", "ab", "ab", "ab""#,
                "abc/ab/   ab/ab   /000ab",
            ),
            (r#""%s %s", 12, 1.5"#, "12 1.5"),
            (r#""%c%c", 72, 105"#, "Hi"),
            (r#""100%%""#, "100%"),
            (r#""%5.1f%%", 12.34"#, " 12.3%"),
        ];
        for (args, want) in rows {
            assert_eq!(formatted(&s, args).as_deref(), Some(want), "{args}");
        }
    }

    /// The printed text goes through the language pass, as the binding sets it with the process
    /// flag (`0x48d862`).
    #[test]
    fn the_printed_text_runs_the_language_pass() {
        let s = wotlk();
        assert_eq!(
            formatted(&s, r#""%d |4ours:ours; |2 %s", 3, "Le bois""#).as_deref(),
            Some("3 ours du bois")
        );
        assert_eq!(
            formatted(&s, r#""%.1f|2.5", 1"#).as_deref(),
            Some("1.0de .5")
        );
    }

    /// Ties round up: the CRT rounds 17 digits half-up at the requested place.
    #[test]
    fn a_tie_rounds_up() {
        let s = wotlk();
        assert_eq!(
            formatted(
                &s,
                r#""%.1f %.1f %.0f %.0f %.2f", 0.25, 60.25, 0.5, 2.5, 0.125"#
            )
            .as_deref(),
            Some("0.3 60.3 1 3 0.13")
        );
        assert_eq!(
            formatted(&s, r#""%.1f %.0f", 9.96, 0.04"#).as_deref(),
            Some("10.0 0")
        );
    }

    /// The error a chunk named `@Caller.lua` raises, its traceback left out.
    fn raised(s: &UiScript, chunk: &str) -> String {
        let err = s
            .run_chunk_named(chunk.as_bytes(), "@Caller.lua")
            .unwrap_err();
        crate::script::lua_message(&err)
    }

    /// `luaL_checknumber` (`0x84fab0`) reads every numeric conversion's argument.
    #[test]
    fn a_numeric_conversion_of_a_non_number_raises() {
        let s = wotlk();
        for conv in [
            "c", "d", "i", "o", "u", "x", "X", "e", "E", "f", "F", "g", "G",
        ] {
            for (arg, got) in [
                ("'abc'", "string"),
                ("true", "boolean"),
                ("{}", "table"),
                ("nil", "nil"),
            ] {
                assert_eq!(
                    raised(&s, &format!("Label:SetFormattedText('%{conv}', {arg})")),
                    format!(
                        "Caller.lua:1: bad argument #2 to 'SetFormattedText' \
                         (number expected, got {got})"
                    ),
                    "%{conv} of {arg}"
                );
            }
        }
        assert_eq!(
            raised(&s, "Label:SetFormattedText('%d')"),
            "Caller.lua:1: bad argument #2 to 'SetFormattedText' (number expected, got no value)"
        );
    }

    /// A string that converts to a number is one, as `lua_tonumber` reads it.
    #[test]
    fn a_numeric_string_is_a_number() {
        let s = wotlk();
        assert_eq!(
            formatted(&s, r#""%d|%x|%.1f|%c", "12", "0x10", " 1e1 ", "65""#).as_deref(),
            Some("12|10|10.0|A")
        );
    }

    /// `luaL_checklstring` (`0x84f9f0`, called at `0x818304`) reads each `%s` argument: a number
    /// prints as its text, anything else raises.
    #[test]
    fn a_string_conversion_of_a_non_string_raises() {
        let s = wotlk();
        for (arg, got) in [
            ("nil", "nil"),
            ("false", "boolean"),
            ("{}", "table"),
            ("print", "function"),
            ("coroutine.create(function() end)", "thread"),
        ] {
            assert_eq!(
                raised(&s, &format!("Label:SetFormattedText('%s', {arg})")),
                format!(
                    "Caller.lua:1: bad argument #2 to 'SetFormattedText' \
                     (string expected, got {got})"
                ),
                "%s of {arg}"
            );
        }
        assert_eq!(
            raised(&s, "Label:SetFormattedText('%s')"),
            "Caller.lua:1: bad argument #2 to 'SetFormattedText' (string expected, got no value)"
        );
        assert_eq!(
            formatted(&s, r#""%s %s", 12, 1.5"#).as_deref(),
            Some("12 1.5")
        );
    }

    /// The format is read the same way first (`0x818094`): a number is its text.
    #[test]
    fn a_format_that_is_not_a_string_raises() {
        let s = wotlk();
        for (arg, got) in [("nil", "nil"), ("true", "boolean"), ("{}", "table")] {
            assert_eq!(
                raised(&s, &format!("Label:SetFormattedText({arg})")),
                format!(
                    "Caller.lua:1: bad argument #1 to 'SetFormattedText' \
                     (string expected, got {got})"
                ),
                "{arg}"
            );
        }
        assert_eq!(
            raised(&s, "Label:SetFormattedText()"),
            "Caller.lua:1: bad argument #1 to 'SetFormattedText' (string expected, got no value)"
        );
        assert_eq!(formatted(&s, "5").as_deref(), Some("5"));
    }

    /// `luaL_argerror` (`0x84f8b0`) counts the stack slot, one fewer for a method call
    /// (`0x84f911`), names the binding as it was called (`?` from C), and `luaL_error` puts the
    /// calling line ahead (`0x84f210`), none from C.
    #[test]
    fn the_bad_argument_is_counted_and_named_as_it_was_called() {
        let s = wotlk();
        assert_eq!(
            raised(&s, "Label:SetFormattedText('%2$d', 1, 'x')"),
            "Caller.lua:1: bad argument #3 to 'SetFormattedText' (number expected, got string)"
        );
        assert_eq!(
            raised(&s, "Label.SetFormattedText(Label, '%d', 'x')"),
            "Caller.lua:1: bad argument #3 to 'SetFormattedText' (number expected, got string)"
        );
        assert_eq!(
            raised(&s, "local f = Label.SetFormattedText\nf(Label, '%d', 'x')"),
            "Caller.lua:2: bad argument #3 to 'f' (number expected, got string)"
        );
        // The calling line is the binding's caller's, not a line further out.
        assert_eq!(
            raised(
                &s,
                "-- one\nlocal function g()\n  Label:SetFormattedText('%d', 'x')\nend\ng()"
            ),
            "Caller.lua:3: bad argument #2 to 'SetFormattedText' (number expected, got string)"
        );
        // From C (`pcall`), rethrown as it was raised.
        assert_eq!(
            raised(
                &s,
                "local _, e = pcall(Label.SetFormattedText, Label, '%d', 'x')\nerror(e, 0)"
            ),
            "bad argument #3 to '?' (number expected, got string)"
        );
        // The format's own raises take the calling line too.
        assert_eq!(
            raised(&s, "Label:SetFormattedText('%q', 1)"),
            "Caller.lua:1: invalid option in `format'"
        );
    }

    /// A hooked binding is called by the hook wrapper, a C closure in the reference (`0x817050`,
    /// pushed at `0x817266`), and `securecall`'s call is C too (`0x816f30`): neither caller has a
    /// line or names the binding, though Benilla writes both in Lua.
    #[test]
    fn a_call_from_a_hook_or_securecall_has_no_line_and_no_name() {
        let s = wotlk();
        for obj in ["Label", "Btn"] {
            s.eval::<()>(&format!(
                "hooksecurefunc({obj}, 'SetFormattedText', function() end)"
            ))
            .unwrap();
            assert_eq!(
                raised(&s, &format!("{obj}:SetFormattedText('%d', 'x')")),
                "bad argument #3 to '?' (number expected, got string)",
                "{obj}"
            );
            assert_eq!(
                raised(&s, &format!("{obj}:SetFormattedText('%q', 1)")),
                "invalid option in `format'",
                "{obj}"
            );
            // `securecall` hands the error to the error handler; the chunk rethrows it.
            assert_eq!(
                raised(
                    &s,
                    &format!(
                        "local got\nseterrorhandler(function(m) got = m end)\n\
                         securecall({obj}.SetFormattedText, {obj}, '%s', nil)\nerror(got, 0)"
                    )
                ),
                "bad argument #3 to '?' (string expected, got nil)",
                "{obj}"
            );
        }
    }

    /// `Probe`, a button under the pointer whose `OnEnter` is set by `setup`, entered with the
    /// error handler keeping the message; that message, rethrown as it was raised.
    fn entered(setup: &str) -> String {
        let mut s = wotlk();
        s.set_screen_size(800.0, 600.0);
        s.run(&format!(
            r#"seterrorhandler(function(m) Got = m end)
               local b = CreateFrame("Button", "Probe")
               b:SetPoint("BOTTOMLEFT", 100, 100); b:SetWidth(100); b:SetHeight(20)
               {setup}"#
        ))
        .unwrap();
        s.resolve();
        s.mouse_move(150.0, 110.0);
        raised(&s, "assert(Got ~= nil, 'no error') error(Got, 0)")
    }

    /// A binding set as a script is run by the handler call, C in the reference (`lua_pcall` at
    /// `0x81a176`), though Benilla writes it in Lua: no line, no name, and the format's slot is
    /// counted as it is, `OnEnter`'s motion flag.
    #[test]
    fn a_binding_set_as_a_script_has_no_line_and_no_name() {
        assert_eq!(
            entered(r#"b:SetScript("OnEnter", b.SetFormattedText)"#),
            "bad argument #2 to '?' (string expected, got boolean)"
        );
    }

    /// A binding given as a script's hook is run by the hook wrapper, the C closure `0x817050`
    /// that `HookScript` pushes too (`0x49ef21`), though Benilla writes it in Lua.
    #[test]
    fn a_binding_given_as_a_script_hook_has_no_line_and_no_name() {
        assert_eq!(
            entered(
                r#"b:SetScript("OnEnter", function() end)
                   b:HookScript("OnEnter", b.SetFormattedText)"#
            ),
            "bad argument #2 to '?' (string expected, got boolean)"
        );
    }

    /// Each argument is read when the walk reaches its conversion: those after the last one read
    /// are never checked, nor any past the full buffer, and a raise leaves the old text.
    #[test]
    fn only_the_arguments_the_walk_reaches_are_checked() {
        let s = wotlk();
        assert_eq!(formatted(&s, r#""%d", 1, "x", {}"#).as_deref(), Some("1"));
        assert_eq!(formatted(&s, r#""%2$d", {}, 7"#).as_deref(), Some("7"));
        let len: usize = s
            .eval(
                r#"Label:SetFormattedText(string.rep("x", 5000) .. "%d", "abc")
                   return string.len(Label:GetText())"#,
            )
            .unwrap();
        assert_eq!(len, 4095);
        let kept: Option<String> = s
            .eval(
                r#"Label:SetText("old")
                   pcall(Label.SetFormattedText, Label, "%d %d", 1, "x")
                   return Label:GetText()"#,
            )
            .unwrap();
        assert_eq!(kept.as_deref(), Some("old"));
    }

    /// `lua_tolstring` leaves a number's text in its slot (`0x856ea0`), so a later conversion of
    /// that slot reads the text, rounded to 14 digits.
    #[test]
    fn a_number_read_as_text_stays_text_in_its_slot() {
        let s = wotlk();
        assert_eq!(
            formatted(&s, r#""%1$.17g %1$s", 0.1 + 0.2"#).as_deref(),
            Some("0.30000000000000004 0.3")
        );
        assert_eq!(
            formatted(&s, r#""%1$s %1$.17g", 0.1 + 0.2"#).as_deref(),
            Some("0.3 0.29999999999999999")
        );
    }

    /// The button's `SetFormattedText` (`0x9779b0`) reads its arguments through the same code.
    #[test]
    fn a_button_raises_on_a_bad_argument() {
        let s = wotlk();
        for obj in ["Btn", "Check"] {
            assert_eq!(
                raised(&s, &format!("{obj}:SetFormattedText('%d %s', 1)")),
                "Caller.lua:1: bad argument #3 to 'SetFormattedText' (string expected, got no value)",
                "{obj}"
            );
        }
    }

    #[test]
    fn a_position_names_its_argument_and_the_next_follows_it() {
        let s = wotlk();
        assert_eq!(
            formatted(&s, r#""%2$s %1$s", "a", "b""#).as_deref(),
            Some("b a")
        );
        assert_eq!(
            formatted(&s, r#""%2$s %s", "a", "b", "c""#).as_deref(),
            Some("b c")
        );
    }

    /// `%d` and `%i` take `_ftol` (`0x88b9c0`): NaN and the infinities are the integer indefinite.
    #[test]
    fn a_signed_conversion_prints_nan_and_infinities_as_the_lowest_integer() {
        let s = wotlk();
        assert_eq!(
            formatted(&s, r#""%d %d %i", 0/0, math.huge, -math.huge"#).as_deref(),
            Some("-2147483648 -2147483648 -2147483648")
        );
    }

    /// A truncation outside 32 bits is the integer indefinite too, never its low dword.
    #[test]
    fn a_signed_conversion_prints_a_number_past_32_bits_as_the_lowest_integer() {
        let s = wotlk();
        assert_eq!(
            formatted(&s, r#""%d %i %d %d", 5e9, 4294967296, -5e9, 1e300"#).as_deref(),
            Some("-2147483648 -2147483648 -2147483648 -2147483648")
        );
    }

    /// Fractions truncate toward zero first, so the last ones inside the range still fit.
    #[test]
    fn a_signed_conversion_keeps_the_ends_of_the_32_bit_range() {
        let s = wotlk();
        assert_eq!(
            formatted(
                &s,
                r#""%d %d %d %i", 2147483647.9, 2147483648, -2147483648.9, -2147483649"#
            )
            .as_deref(),
            Some("2147483647 -2147483648 -2147483648 -2147483648")
        );
    }

    /// `%c` writes the low byte of the same integer: 0 out of range, which ends the text.
    #[test]
    fn a_character_past_32_bits_ends_the_text() {
        let s = wotlk();
        // 2^32 + 65: its low dword's byte would be `A`.
        assert_eq!(formatted(&s, r#""a%cb", 4294967361"#).as_deref(), Some("a"));
        assert_eq!(formatted(&s, r#""a%cb", 0/0"#).as_deref(), Some("a"));
    }

    /// `%o %u %x %X` keep the chop store's low dword (`0x818259`), unlike `%d`.
    #[test]
    fn an_unsigned_conversion_keeps_the_low_dword() {
        let s = wotlk();
        assert_eq!(
            formatted(&s, r#""%u %x %u %d", 5e9, 0/0, math.huge, 5e9"#).as_deref(),
            Some("705032704 0 0 -2147483648")
        );
    }

    /// -0.0 made at run time, so that no constant folds it into a plain 0.
    const NEGATIVE_ZERO: &str = "-1/math.huge";

    #[test]
    fn the_negative_zero_is_negative() {
        let s = wotlk();
        let negative: bool = s
            .eval(&format!("return 1/({NEGATIVE_ZERO}) == -math.huge"))
            .unwrap();
        assert!(negative);
    }

    /// Each edge of `_ftol`'s range: the last values inside keep their truncation; the first ones
    /// outside, NaN and the infinities are `0x80000000`; ±0.5 and -0.0 truncate to a plain 0.
    #[test]
    fn a_signed_conversion_pins_each_edge_of_the_range() {
        let s = wotlk();
        for (value, want) in [
            ("2147483647", "2147483647"),
            ("2147483648", "-2147483648"),
            ("-2147483648", "-2147483648"),
            ("-2147483649", "-2147483648"),
            ("0.5", "0"),
            ("-0.5", "0"),
            (NEGATIVE_ZERO, "0"),
            ("0/0", "-2147483648"),
            ("math.huge", "-2147483648"),
            ("-math.huge", "-2147483648"),
        ] {
            assert_eq!(
                formatted(&s, &format!(r#""%d", {value}"#)).as_deref(),
                Some(want),
                "%d of {value}"
            );
        }
        // The sign printed is the integer's, so -0.0 takes a plus.
        assert_eq!(
            formatted(&s, &format!(r#""%+d", {NEGATIVE_ZERO}"#)).as_deref(),
            Some("+0")
        );
    }

    /// `%c` at the same edges: `0x80000000`'s low byte is 0, which ends the text, as is a
    /// fraction's 0; 2^31 + 65 and -2^31 - 191 would leave an `A` in the low dword.
    #[test]
    fn a_character_pins_each_edge_of_the_range() {
        let s = wotlk();
        for value in [
            "2147483648",
            "2147483713",
            "-2147483648",
            "-2147483649",
            "-2147483839",
            "0.5",
            "-0.5",
            NEGATIVE_ZERO,
            "0/0",
            "math.huge",
            "-math.huge",
        ] {
            assert_eq!(
                formatted(&s, &format!(r#""a%cb", {value}"#)).as_deref(),
                Some("a"),
                "%c of {value}"
            );
        }
        // 2147483647 still fits: its low byte, 0xFF, is written and the text goes on.
        let text = formatted(&s, r#""a%cb", 2147483647"#).unwrap();
        assert!(
            text.len() > 2 && text.starts_with('a') && text.ends_with('b'),
            "{text:?}"
        );
    }

    /// `%u` and `%x` at the same edges keep the chop store's low dword: -2^31 - 1 is 0x7fffffff
    /// and NaN and the infinities are 0, where `_ftol` would give 0x80000000.
    #[test]
    fn an_unsigned_conversion_pins_each_edge_of_the_low_dword() {
        let s = wotlk();
        for (value, want) in [
            ("2147483647", "2147483647 7fffffff"),
            ("2147483648", "2147483648 80000000"),
            ("-2147483648", "2147483648 80000000"),
            ("-2147483649", "2147483647 7fffffff"),
            ("0.5", "0 0"),
            ("-0.5", "0 0"),
            (NEGATIVE_ZERO, "0 0"),
            ("0/0", "0 0"),
            ("math.huge", "0 0"),
            ("-math.huge", "0 0"),
        ] {
            assert_eq!(
                formatted(&s, &format!(r#""%u %x", {value}, {value}"#)).as_deref(),
                Some(want),
                "%u %x of {value}"
            );
        }
    }

    /// The button's `SetFormattedText` (`0x9779b0`) formats through the same code.
    #[test]
    fn a_button_prints_a_number_past_32_bits_as_the_lowest_integer() {
        let s = wotlk();
        let text: Option<String> = s
            .eval(r#"Btn:SetFormattedText("%d %i", 5e9, 0/0) return Btn:GetText()"#)
            .unwrap();
        assert_eq!(text.as_deref(), Some("-2147483648 -2147483648"));
    }

    #[test]
    fn a_nul_ends_the_text() {
        let s = wotlk();
        assert_eq!(formatted(&s, r#""a%cb", 0"#).as_deref(), Some("a"));
    }

    /// An unknown conversion and a spec past 125 bytes raise through `luaL_error` (`0x818329`,
    /// `0x818175`), with the calling line ahead, before their argument is read.
    #[test]
    fn an_unknown_conversion_or_a_long_spec_raises() {
        let s = wotlk();
        let long = format!("'%{}d', 'x'", "1".repeat(126));
        for (args, msg) in [
            ("'%q', 'x'", "invalid option in `format'"),
            ("'50%'", "invalid option in `format'"),
            (
                &long as &str,
                "invalid format (width or precision too long)",
            ),
        ] {
            assert_eq!(
                raised(&s, &format!("Label:SetFormattedText({args})")),
                format!("Caller.lua:1: {msg}"),
                "{args}"
            );
        }
        // 125 is the longest spec taken.
        let long = formatted(&s, &format!(r#""%{}d", 1"#, "0".repeat(124) + "8"));
        assert_eq!(long.map(|t| t.len()), Some(8));
    }

    /// The font check (`0x48d838`) comes before the formatter: a fontless string raises it,
    /// whatever its arguments.
    #[test]
    fn a_fontless_string_raises_font_not_set_before_a_bad_argument() {
        let s = wotlk();
        s.eval::<()>(r#"NoFont = Holder:CreateFontString("NoFont", "ARTWORK")"#)
            .unwrap();
        for args in ["'%d', 'x'", "nil", "'%q'"] {
            let err = raised(&s, &format!("NoFont:SetFormattedText({args})"));
            assert!(
                err.ends_with("NoFont:SetFormattedText(): Font not set"),
                "{args}: {err}"
            );
        }
    }

    /// The 4096-byte buffer holds 4095 bytes and the terminator.
    #[test]
    fn the_text_stops_at_the_buffer() {
        let s = wotlk();
        let len: usize = s
            .eval(
                r#"Label:SetFormattedText(string.rep("x", 5000) .. "%s", "tail")
                   return string.len(Label:GetText())"#,
            )
            .unwrap();
        assert_eq!(len, 4095);
        let len: usize = s
            .eval(
                r#"Label:SetFormattedText("%s%s", string.rep("y", 4090), string.rep("z", 100))
                   return string.len(Label:GetText())"#,
            )
            .unwrap();
        assert_eq!(len, 4095);
    }

    #[test]
    fn a_button_takes_the_text_into_its_label() {
        let s = wotlk();
        assert_eq!(
            s.eval::<Option<String>>(r#"Btn:SetFormattedText("%d/%d", 3, 5) return Btn:GetText()"#)
                .unwrap()
                .as_deref(),
            Some("3/5")
        );
        assert_eq!(
            s.eval::<Option<String>>(
                r#"Check:SetFormattedText("%s", "on") return Check:GetText()"#
            )
            .unwrap()
            .as_deref(),
            Some("on")
        );
        // An empty text creates no label (`0x96f860`).
        assert!(s
            .eval::<bool>(
                r#"local b = CreateFrame("Button", "Bare", Holder)
                   b:SetFormattedText("")
                   return b:GetFontString() == nil"#
            )
            .unwrap());
    }

    #[test]
    fn set_formatted_text_is_a_fontstring_and_button_method() {
        let s = wotlk();
        for obj in ["Label", "Btn", "Check", "Btn:GetFontString() or Label"] {
            assert!(
                s.eval::<bool>(&format!(
                    "return type(({obj}).SetFormattedText) == 'function'"
                ))
                .unwrap(),
                "{obj}"
            );
        }
        // Not EditBox's: its registrar table (`0xb2d210`) has no such row.
        assert!(s
            .eval::<bool>("return CreateFrame('EditBox', 'Box').SetFormattedText == nil")
            .unwrap());
    }
}
