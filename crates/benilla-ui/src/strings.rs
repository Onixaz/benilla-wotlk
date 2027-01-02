//! Fills the `%` holes of a `GlobalStrings.lua` or `GlueStrings.lua` template read at runtime, as
//! the client's formatter does: `%s`, `%d`, `%c`, `%f` and `%g` take the next argument left to
//! right, `%N$s` takes argument N without moving that cursor (`DUEL_WINNER_RETREAT` reorders its
//! two names), `%%` is `%`, and the width, `-`/`0` flags and precision are the template's. A hole
//! with no argument, or one this does not know, is copied through literally so a mis-modelled
//! template shows. Reals round as the MSVC CRT behind that formatter does: half up on the decimal
//! digits ([`crt_digits`]).

use std::fmt::Write as _;

/// One argument to [`fill`]; any variant renders in any hole, so the template's order decides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Arg<'a> {
    /// Text; also what `%c` takes, whose one 1.12 use is the `+`/`-` sign of `ITEM_MOD_*` and
    /// `ITEM_RESIST_*`.
    S(&'a str),
    D(i64),
    /// A real, for the rate lines (`DPS_TEMPLATE`, the `AMMO_*` damage templates).
    F(f64),
}

impl<'a> From<&'a str> for Arg<'a> {
    fn from(s: &'a str) -> Self {
        Arg::S(s)
    }
}

impl<'a> From<&'a String> for Arg<'a> {
    fn from(s: &'a String) -> Self {
        Arg::S(s.as_str())
    }
}

macro_rules! arg_from_int {
    ($($t:ty),*) => {$(
        impl From<$t> for Arg<'_> {
            fn from(n: $t) -> Self {
                Arg::D(i64::from(n))
            }
        }
    )*};
}
arg_from_int!(u8, u16, u32, i8, i16, i32);

impl From<f32> for Arg<'_> {
    fn from(x: f32) -> Self {
        Arg::F(f64::from(x))
    }
}

impl From<f64> for Arg<'_> {
    fn from(x: f64) -> Self {
        Arg::F(x)
    }
}

impl Arg<'_> {
    /// `%s` and `%c`.
    fn as_s(&self, out: &mut String) {
        match self {
            Arg::S(s) => out.push_str(s),
            Arg::D(n) => {
                let _ = write!(out, "{n}");
            }
            Arg::F(x) => {
                let _ = write!(out, "{x}");
            }
        }
    }

    fn as_d(&self, out: &mut String) {
        match self {
            Arg::D(n) => {
                let _ = write!(out, "{n}");
            }
            // A string in a `%d` hole is a caller bug; showing it beats showing nothing.
            Arg::S(s) => out.push_str(s),
            // C truncates toward zero here; so does `as`.
            Arg::F(x) => {
                let _ = write!(out, "{}", *x as i64);
            }
        }
    }

    /// `%f`/`%.Nf`, the precision defaulting to C's 6.
    fn as_f(&self, prec: Option<usize>, out: &mut String) {
        let p = prec.unwrap_or(6);
        match self {
            Arg::F(x) => crt_f(*x, p, out),
            Arg::D(n) => crt_f(*n as f64, p, out),
            Arg::S(s) => out.push_str(s),
        }
    }

    /// `%g`/`%.Ng` by C's rule, the precision P counting significant digits: with X the exponent
    /// of the value in `%e` at precision P−1, use `%f` at P−1−X when P > X ≥ −4, else `%e`, then
    /// drop trailing zeros. 1.12's five `%.3g` cast and cooldown templates need it: a 100-second
    /// cooldown is "1.67 min", where Rust's shortest round-trip `{}` prints 17 digits.
    fn as_g(&self, prec: Option<usize>, out: &mut String) {
        let Arg::F(x) = self else {
            return self.as_s(out);
        };
        let p = prec.unwrap_or(6).max(1);
        if *x == 0.0 {
            out.push('0');
            return;
        }
        if !x.is_finite() {
            let _ = write!(out, "{x}");
            return;
        }
        if x.is_sign_negative() {
            out.push('-');
        }
        // Round to P significant digits first, then read the exponent, so 9.999 at P=3 is "10",
        // not "10.0"; the style's digits are the rounded ones, never rounded twice.
        let (digits, decpt) = crt_digits(x.abs(), |_| p as i32);
        let exp = decpt - 1;
        if exp < -4 || exp >= p as i32 {
            // `%e`: C writes at least two exponent digits and always a sign; Rust writes neither.
            let mantissa = fixed(&digits, 1, p - 1);
            out.push_str(trim_zeros(&mantissa));
            let _ = write!(out, "e{}{:02}", if exp < 0 { '-' } else { '+' }, exp.abs());
        } else {
            let decimals = (p as i32 - 1 - exp).max(0) as usize;
            out.push_str(trim_zeros(&fixed(&digits, decpt, decimals)));
        }
    }
}

/// `%f` by the CRT: the sign, then [`crt_digits`] rounded at `p` decimals.
fn crt_f(x: f64, p: usize, out: &mut String) {
    if !x.is_finite() {
        let _ = write!(out, "{x:.p$}");
        return;
    }
    if x.is_sign_negative() {
        out.push('-');
    }
    let (digits, decpt) = crt_digits(x.abs(), |decpt| decpt + p as i32);
    out.push_str(&fixed(&digits, decpt, p));
}

/// The CRT's decimal digits of a finite `a >= 0` and its point position `decpt` (the value is
/// `0.d1d2… × 10^decpt`): `_fltout2` takes 17 significant digits, then `_fptostr` keeps
/// `keep(decpt)` of them and rounds on the next digit, half up, a carry out of the first digit
/// moving the point. A negative count keeps nothing and rounds nothing. So 41.25 at one decimal is
/// 41.3, where Rust's `{:.1}` rounds the tie to even.
fn crt_digits(a: f64, keep: impl FnOnce(i32) -> i32) -> (Vec<u8>, i32) {
    let sci = format!("{a:.16e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let mant: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).collect();
    let mut decpt = exp.parse::<i32>().unwrap_or(0) + 1;
    let Ok(n) = usize::try_from(keep(decpt)) else {
        return (Vec::new(), decpt);
    };
    // A leading slot takes the carry.
    let mut buf = vec![b'0'];
    buf.extend((0..n).map(|i| mant.get(i).copied().unwrap_or(b'0')));
    if mant.get(n).is_some_and(|&d| d >= b'5') {
        let mut i = buf.len() - 1;
        while buf[i] == b'9' {
            buf[i] = b'0';
            i -= 1;
        }
        buf[i] += 1;
    }
    if buf[0] == b'1' {
        decpt += 1;
    } else {
        buf.remove(0);
    }
    (buf, decpt)
}

/// Lay rounded digits out as `int.frac` with `p` decimals, zero-padded both sides (`_cftof`).
fn fixed(digits: &[u8], decpt: i32, p: usize) -> String {
    let digit = |i: i32| -> char {
        usize::try_from(i)
            .ok()
            .and_then(|i| digits.get(i))
            .map_or('0', |&d| d as char)
    };
    let mut s: String = if decpt <= 0 {
        "0".into()
    } else {
        (0..decpt).map(digit).collect()
    };
    if p > 0 {
        s.push('.');
        s.extend((0..p as i32).map(|k| digit(decpt + k)));
    }
    s
}

/// `%g`'s last step: drop a fraction's trailing zeros, and the point if nothing is left.
fn trim_zeros(s: &str) -> &str {
    match s.contains('.') {
        true => s.trim_end_matches('0').trim_end_matches('.'),
        false => s,
    }
}

/// One parsed `%…` specifier.
struct Spec {
    /// The 1-based `N` of `%N$`.
    positional: Option<usize>,
    /// `.N`.
    precision: Option<usize>,
    /// The minimum width, padded with spaces, or zeros under `0` for a number (`TIME_TWELVEHOURAM`'s
    /// `%02d`).
    width: usize,
    /// `-`: pad on the right.
    left: bool,
    zero: bool,
    conv: char,
    /// Index just past the conversion letter.
    end: usize,
}

/// Scan `[N$][flags][width][.prec]conv` just after a `%`; `None` for a conversion this does not
/// know.
fn parse_spec(chars: &[char], after_percent: usize) -> Option<Spec> {
    let mut i = after_percent;
    let digits = |i: &mut usize| {
        let start = *i;
        while chars.get(*i).is_some_and(char::is_ascii_digit) {
            *i += 1;
        }
        chars[start..*i].iter().collect::<String>()
    };
    // Digits are a position only when a `$` follows; otherwise they are a width.
    let mut positional = None;
    let mut probe = i;
    let n = digits(&mut probe);
    if !n.is_empty() && chars.get(probe) == Some(&'$') {
        positional = n.parse::<usize>().ok();
        i = probe + 1;
    }
    let (mut left, mut zero) = (false, false);
    while let Some(c @ ('-' | '+' | ' ' | '#' | '0')) = chars.get(i) {
        left |= *c == '-';
        zero |= *c == '0';
        i += 1;
    }
    let width = digits(&mut i).parse::<usize>().unwrap_or(0);
    let precision = (chars.get(i) == Some(&'.')).then(|| {
        i += 1;
        digits(&mut i).parse::<usize>().unwrap_or(0)
    });
    let conv = *chars.get(i)?;
    matches!(conv, 's' | 'd' | 'c' | 'f' | 'g').then_some(Spec {
        positional,
        precision,
        width,
        left,
        zero,
        conv,
        end: i + 1,
    })
}

/// A string from the VM's globals, where the install's `GlobalStrings.lua` is loaded at boot, read raw as 12340's text read does (`0x81802d`), so no `__index` on `_G` runs; `None`, and so no line, when absent or empty.
pub fn global(lua: &mlua::Lua, key: &str) -> Option<String> {
    // One unbroken `globals().raw_get::<String>`, which `benilla-app/tests/reference_strings.rs` matches as a key lookup.
    let value = lua.globals().raw_get::<String>(key).ok();
    value.filter(|s| !s.is_empty())
}

/// The engine's string lookup with no ordinal and no gender (`0x819d40` with `-1`, `0`) over
/// `get`, a global read that answers any string, an empty one included: the token with the
/// running locale's plural suffix for -1 (`0x817d10`; `_P1` in enUS), then the bare token. The
/// first found wins, even when empty.
pub fn engine_lookup(token: &str, get: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let plural = crate::language::plural_index(-1);
    (1..=9)
        .contains(&plural)
        .then(|| get(&format!("{token}_P{plural}")))
        .flatten()
        .or_else(|| get(token))
}

/// The signed coin split (`0x7e7c70`, divisors 1, 100 and 10000 set at `0x7e7fa0`): gold, silver,
/// copper. A part is 0 while the amount is under its divisor, so a negative amount stays whole
/// in copper.
pub fn coin_parts(amount: i32) -> [i32; 3] {
    let (gold, rest) = if amount >= 10_000 {
        (amount / 10_000, amount % 10_000)
    } else {
        (0, amount)
    };
    let (silver, copper) = if rest >= 100 {
        (rest / 100, rest % 100)
    } else {
        (0, rest)
    };
    [gold, silver, copper]
}

/// The coin text (`0x7e7d80`) into a buffer of `size` bytes: the amount split signed
/// ([`coin_parts`]), then gold, silver and copper, each when nonzero, as `separator` when the
/// text so far is not empty, then its `GOLD_AMOUNT`, `SILVER_AMOUNT` or `COPPER_AMOUNT` template
/// (`0xaf491c`, `0xaf4918`, `0xaf4914`) printed with the part into 1024 bytes (`0x7e7de0`).
/// `template` is the engine's string lookup with no ordinal and no gender (`0x819d40` with -1,
/// 0). Each append stops one byte short of `size` (`0x76ef70`), cut here on a character boundary.
pub fn coin_text(
    amount: i32,
    separator: &str,
    size: usize,
    template: &dyn Fn(&str) -> String,
) -> String {
    let keys = ["GOLD_AMOUNT", "SILVER_AMOUNT", "COPPER_AMOUNT"];
    coin_join(amount, keys, separator, size, &|part, key| {
        fill(&template(key), &[Arg::D(part.into())])
    })
}

/// The coin texture text (`0x7e7e10`) into a buffer of `size` bytes, at `height`: as
/// [`coin_text`], with a space between the parts (`0x9e1050`) and the `GOLD_AMOUNT_TEXTURE`,
/// `SILVER_AMOUNT_TEXTURE` or `COPPER_AMOUNT_TEXTURE` template (`0xaf4928`, `0xaf4924`,
/// `0xaf4920`) printed with the part and the height twice. An amount of 0 is
/// `COPPER_AMOUNT_TEXTURE` printed with 0 straight into the buffer (`0x7e7e1e`-`0x7e7e42`).
/// `template` is the engine's string lookup with no ordinal and no gender (`0x819d40` with -1,
/// 0).
pub fn coin_texture_text(
    amount: i32,
    height: i32,
    size: usize,
    template: &dyn Fn(&str) -> String,
) -> String {
    let print = |part: i32, key: &str| {
        let h = Arg::D(height.into());
        fill(&template(key), &[Arg::D(part.into()), h, h])
    };
    if amount == 0 {
        let text = print(0, "COPPER_AMOUNT_TEXTURE");
        return clip_bytes(&text, size.saturating_sub(1)).to_owned();
    }
    let keys = [
        "GOLD_AMOUNT_TEXTURE",
        "SILVER_AMOUNT_TEXTURE",
        "COPPER_AMOUNT_TEXTURE",
    ];
    coin_join(amount, keys, " ", size, &print)
}

/// The coin symbol text (`0x7e7ee0`) into a buffer of `size` bytes: as [`coin_text`], each part
/// printed as `"%d%s"` (`0xa02d14`) with the `GOLD_AMOUNT_SYMBOL`, `SILVER_AMOUNT_SYMBOL` or
/// `COPPER_AMOUNT_SYMBOL` template's text (`0xaf4934`, `0xaf4930`, `0xaf492c`) after the number,
/// joined by `separator`. An amount of 0 is `0` and `COPPER_AMOUNT_SYMBOL`'s text printed straight
/// into the buffer (`0x7e7eee`-`0x7e7f0e`). `template` is the engine's string lookup with no
/// ordinal and no gender (`0x819d40` with -1, 0).
pub fn coin_symbol_text(
    amount: i32,
    separator: &str,
    size: usize,
    template: &dyn Fn(&str) -> String,
) -> String {
    let print = |part: i32, key: &str| format!("{part}{}", template(key));
    if amount == 0 {
        let text = print(0, "COPPER_AMOUNT_SYMBOL");
        return clip_bytes(&text, size.saturating_sub(1)).to_owned();
    }
    let keys = [
        "GOLD_AMOUNT_SYMBOL",
        "SILVER_AMOUNT_SYMBOL",
        "COPPER_AMOUNT_SYMBOL",
    ];
    coin_join(amount, keys, separator, size, &print)
}

/// The walk the three coin texts share (`0x7e7d80`, `0x7e7e10`, `0x7e7ee0`): the amount split
/// signed ([`coin_parts`]); gold, silver and copper, each when nonzero, as `separator` when the
/// text so far is not empty, then `print(part, key)` cut to 1023 bytes (its 1024-byte buffer).
/// Each append stops one byte short of `size` (`0x76ef70`), cut here on a character boundary.
fn coin_join(
    amount: i32,
    keys: [&str; 3],
    separator: &str,
    size: usize,
    print: &dyn Fn(i32, &str) -> String,
) -> String {
    let max = size.saturating_sub(1);
    let mut out = String::new();
    let append = |out: &mut String, piece: &str| {
        let room = max.saturating_sub(out.len());
        out.push_str(clip_bytes(piece, room));
    };
    for (part, key) in coin_parts(amount).into_iter().zip(keys) {
        if part == 0 {
            continue;
        }
        if !out.is_empty() {
            append(&mut out, separator);
        }
        let piece = print(part, key);
        append(&mut out, clip_bytes(&piece, 1023));
    }
    out
}

/// At most `max` bytes of `s`, cut on a character boundary.
pub(crate) fn clip_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// `GetText(token, nil, ordinal)`'s plural pick: the reference formats the key and then pcalls the
/// Lua `GetText`, where `GetPluralIndex` (`LocaleProperties.lua:56`) is singular for
/// `not ordinal or ordinal == 1`. So one or no ordinal takes the bare token, anything else the
/// `_P1` twin, falling back to the bare token. Zero is plural: the test is signed, only a negative
/// becomes nil, and the number `0` is truthy in Lua.
pub fn plural(
    token: &str,
    ordinal: Option<u32>,
    get: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    if ordinal.is_some_and(|n| n != 1) {
        if let Some(twin) = get(&format!("{token}_P1")).filter(|s| !s.is_empty()) {
            return Some(twin);
        }
    }
    get(token).filter(|s| !s.is_empty())
}

/// The client's duration string (`0x61a9e0`): days, hours, minutes or seconds by threshold, over
/// `<token>_DAYS` to `<token>_SEC`. `round_up` ceils every arm but seconds, and a count that rounds
/// up to the next unit reads as one of it: 60 minutes is one hour, 24 hours one day
/// (`0x61aaad`, `0x61ab14`). The text is the bare token, looked up with no ordinal (`0x61ab96`);
/// an absent or empty one is `None`.
pub fn duration(
    ms: u64,
    token: &str,
    round_up: bool,
    get: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    const MINUTE: u64 = 60_000;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    // Every arm but seconds is reached with `ms` at least a minute, so `ms - 1` holds.
    let count = |unit: u64| {
        if round_up {
            (ms - 1) / unit + 1
        } else {
            ms / unit
        }
    };
    let (suffix, n) = if ms >= DAY {
        ("DAYS", count(DAY))
    } else if ms >= HOUR {
        match count(HOUR) {
            24 => ("DAYS", 1),
            n => ("HOURS", n),
        }
    } else if ms >= MINUTE {
        match count(MINUTE) {
            60 => ("HOURS", 1),
            n => ("MIN", n),
        }
    } else {
        ("SEC", ms / 1000)
    };
    let template = get(&format!("{token}_{suffix}")).filter(|s| !s.is_empty())?;
    // The count is a `u32`, printed by `%d`.
    Some(fill(&template, &[Arg::D(i64::from(n as u32 as i32))]))
}

/// Append `piece` padded to the specifier's width: zeros go after a number's sign.
fn pad(out: &mut String, piece: &str, spec: &Spec) {
    let short = spec.width.saturating_sub(piece.chars().count());
    if short == 0 {
        out.push_str(piece);
    } else if spec.left {
        out.push_str(piece);
        out.extend(std::iter::repeat_n(' ', short));
    } else if spec.zero && matches!(spec.conv, 'd' | 'f' | 'g') {
        let (sign, digits) = match piece.strip_prefix('-') {
            Some(rest) => ("-", rest),
            None => ("", piece),
        };
        out.push_str(sign);
        out.extend(std::iter::repeat_n('0', short));
        out.push_str(digits);
    } else {
        out.extend(std::iter::repeat_n(' ', short));
        out.push_str(piece);
    }
}

/// Fill a reference template, by the rules in the module doc.
pub fn fill(template: &str, args: &[Arg<'_>]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    let mut next = 0usize; // the sequential cursor
    while i < chars.len() {
        if chars[i] != '%' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if chars.get(i + 1) == Some(&'%') {
            out.push('%');
            i += 2;
            continue;
        }
        let Some(spec) = parse_spec(&chars, i + 1) else {
            // Unknown: copy the `%` and rescan from the next char, so `50% off` survives.
            out.push('%');
            i += 1;
            continue;
        };
        // A positional does not move the sequential cursor.
        let idx = match spec.positional {
            Some(n) => n.checked_sub(1),
            None => Some(next),
        };
        match idx.and_then(|k| args.get(k)) {
            Some(a) => {
                let mut piece = String::new();
                match spec.conv {
                    's' | 'c' => a.as_s(&mut piece),
                    'd' => a.as_d(&mut piece),
                    'f' => a.as_f(spec.precision, &mut piece),
                    _ => a.as_g(spec.precision, &mut piece),
                }
                pad(&mut out, &piece, &spec);
                if spec.positional.is_none() {
                    next += 1;
                }
            }
            // Starved: copy the specifier through so a mis-modelled template shows.
            None => out.extend(&chars[i..spec.end]),
        }
        i = spec.end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn coin_words(key: &str) -> String {
        match key {
            "GOLD_AMOUNT" => "%d Gold",
            "SILVER_AMOUNT" => "%d Silver",
            "COPPER_AMOUNT" => "%d Copper",
            _ => "",
        }
        .into()
    }

    /// `0x7e7c70`: a part is 0 under its divisor, so a negative amount stays whole in copper.
    #[test]
    fn the_coin_split_is_signed() {
        assert_eq!(coin_parts(0), [0, 0, 0]);
        assert_eq!(coin_parts(99), [0, 0, 99]);
        assert_eq!(coin_parts(100), [0, 1, 0]);
        assert_eq!(coin_parts(9_999), [0, 99, 99]);
        assert_eq!(coin_parts(10_000), [1, 0, 0]);
        assert_eq!(coin_parts(1_020_304), [102, 3, 4]);
        assert_eq!(coin_parts(-1), [0, 0, -1]);
        assert_eq!(coin_parts(-10_000), [0, 0, -10_000]);
        assert_eq!(coin_parts(i32::MIN), [0, 0, i32::MIN]);
        assert_eq!(coin_parts(i32::MAX), [214_748, 36, 47]);
    }

    /// `0x7e7d80`: the paid parts, gold first, the separator only between texts.
    #[test]
    fn the_coin_text_joins_only_the_paid_denominations() {
        let text = |n| coin_text(n, ", ", 0x400, &coin_words);
        assert_eq!(text(0), "");
        assert_eq!(text(5), "5 Copper");
        assert_eq!(text(250), "2 Silver, 50 Copper");
        assert_eq!(text(10_200), "1 Gold, 2 Silver");
        assert_eq!(text(12_345), "1 Gold, 23 Silver, 45 Copper");
        assert_eq!(text(10_005), "1 Gold, 5 Copper");
        assert_eq!(text(-250), "-250 Copper");
        assert_eq!(text(i32::MIN), "-2147483648 Copper");
        assert_eq!(text(i32::MAX), "214748 Gold, 36 Silver, 47 Copper");
        assert_eq!(
            coin_text(10_203, "\n", 0x100, &coin_words),
            "1 Gold\n2 Silver\n3 Copper"
        );
    }

    /// `0x7e7dac`-`0x7e7dba`: the separator goes in only when the text so far is not empty, so a
    /// part whose template prints nothing leaves no separator behind it.
    #[test]
    fn the_coin_separator_follows_only_a_text() {
        let get = |key: &str| match key {
            "GOLD_AMOUNT" => String::new(),
            other => coin_words(other),
        };
        assert_eq!(coin_text(12_345, ", ", 0x400, &get), "23 Silver, 45 Copper");
        let get = |key: &str| match key {
            "SILVER_AMOUNT" => String::new(),
            other => coin_words(other),
        };
        assert_eq!(coin_text(12_345, ", ", 0x400, &get), "1 Gold, , 45 Copper");
    }

    /// `0x7e7de0`: each part is printed with the template as a format, not a first `%d` replaced.
    #[test]
    fn the_coin_templates_are_formats() {
        let get = |key: &str| match key {
            "GOLD_AMOUNT" => "%1$d g (100%%)".to_string(),
            "SILVER_AMOUNT" => "%03d s".to_string(),
            _ => "%d c %d".to_string(),
        };
        assert_eq!(
            coin_text(10_203, ", ", 0x400, &get),
            "1 g (100%), 002 s, 3 c %d"
        );
    }

    /// The buffers: a part prints into 1024 bytes (`0x7e7dda`), the whole into the caller's size
    /// (`0x76ef70` stops one byte short), here cut on a character boundary.
    #[test]
    fn the_coin_text_keeps_to_its_buffers() {
        let long = "x".repeat(2000);
        let get = |key: &str| match key {
            "GOLD_AMOUNT" => format!("{long}%d"),
            other => coin_words(other),
        };
        assert_eq!(coin_text(10_000, ", ", 0x1000, &get), "x".repeat(1023));
        assert_eq!(coin_text(10_001, ", ", 0x400, &get), "x".repeat(1023));
        assert_eq!(coin_text(10_203, "\n", 8, &coin_words), "1 Gold\n");
        let get = |_: &str| "%dé".to_string();
        assert_eq!(coin_text(1, ", ", 3, &get), "1");
        assert_eq!(coin_text(1, ", ", 4, &get), "1é");
    }

    fn coin_icons(key: &str) -> String {
        match key {
            "GOLD_AMOUNT_TEXTURE" => "%dG:%d:%d",
            "SILVER_AMOUNT_TEXTURE" => "%dS:%d:%d",
            "COPPER_AMOUNT_TEXTURE" => "%dC:%d:%d",
            "GOLD_AMOUNT_SYMBOL" => "g",
            "SILVER_AMOUNT_SYMBOL" => "s",
            "COPPER_AMOUNT_SYMBOL" => "c",
            _ => "",
        }
        .into()
    }

    /// `0x7e7e10`: the paid parts of the signed split, gold first, each printed with the part and
    /// the height twice, joined by a space (`0x9e1050`); 0 prints `COPPER_AMOUNT_TEXTURE` with 0.
    #[test]
    fn the_coin_texture_text_prints_the_signed_parts_at_the_height() {
        let text = |n, h| coin_texture_text(n, h, 0x400, &coin_icons);
        assert_eq!(text(0, 14), "0C:14:14");
        assert_eq!(text(5, 14), "5C:14:14");
        assert_eq!(text(10_203, 12), "1G:12:12 2S:12:12 3C:12:12");
        assert_eq!(text(10_005, 0), "1G:0:0 5C:0:0");
        assert_eq!(text(-12_345, 14), "-12345C:14:14");
        assert_eq!(text(i32::MIN, 0), "-2147483648C:0:0");
        assert_eq!(text(i32::MAX, 0), "214748G:0:0 36S:0:0 47C:0:0");
    }

    /// `0x7e7ee0`: the same walk, each part as `"%d%s"` with the symbol's text, joined by the
    /// caller's separator; 0 is `0` and the copper symbol.
    #[test]
    fn the_coin_symbol_text_prints_the_signed_parts_before_their_symbols() {
        let text = |n, sep| coin_symbol_text(n, sep, 0x400, &coin_icons);
        assert_eq!(text(0, " "), "0c");
        assert_eq!(text(12_345, " "), "1g 23s 45c");
        assert_eq!(text(10_200, ", "), "1g, 2s");
        assert_eq!(text(-12_345, " "), "-12345c");
        // The symbol is text after the number, not a format.
        let get = |_: &str| "%d%%".to_string();
        assert_eq!(coin_symbol_text(105, " ", 0x400, &get), "1%d%% 5%d%%");
    }

    /// `0x7e7e7b`, `0x7e7f3d`: the separator only after a text, as in the coin text.
    #[test]
    fn the_icon_coin_texts_put_a_separator_only_after_a_text() {
        let get = |key: &str| match key {
            "GOLD_AMOUNT_TEXTURE" => String::new(),
            other => coin_icons(other),
        };
        assert_eq!(coin_texture_text(12_345, 0, 0x400, &get), "23S:0:0 45C:0:0");
        let get = |key: &str| match key {
            "SILVER_AMOUNT_TEXTURE" => String::new(),
            other => coin_icons(other),
        };
        assert_eq!(coin_texture_text(12_345, 0, 0x400, &get), "1G:0:0  45C:0:0");
    }

    /// The buffers: a part prints into 1024 bytes (`0x7e7ea9`, `0x7e7f6a`), the whole into the
    /// caller's size (`0x76ef70`), and 0's text straight into the caller's size (`0x7e7e42`,
    /// `0x7e7f0e`), here cut on a character boundary.
    #[test]
    fn the_icon_coin_texts_keep_to_their_buffers() {
        let long = "x".repeat(4000);
        let get = |_: &str| format!("{long}%d");
        assert_eq!(coin_texture_text(10_000, 0, 0xbb8, &get), "x".repeat(1023));
        assert_eq!(coin_texture_text(0, 0, 0xbb8, &get), "x".repeat(2999));
        assert_eq!(coin_texture_text(0, 0, 0x80, &get), "x".repeat(127));
        assert_eq!(
            coin_texture_text(10_101, 0, 0xbb8, &get),
            format!("{0} {0} {1}", "x".repeat(1023), "x".repeat(951))
        );
        let get = |_: &str| long.clone();
        assert_eq!(
            coin_symbol_text(1, " ", 0xbb8, &get),
            format!("1{}", "x".repeat(1022))
        );
        assert_eq!(
            coin_symbol_text(0, " ", 0xbb8, &get),
            format!("0{}", "x".repeat(2998))
        );
        assert_eq!(coin_symbol_text(10_101, " ", 0x80, &coin_icons), "1g 1s 1c");
        assert_eq!(coin_symbol_text(10_101, " ", 6, &coin_icons), "1g 1s");
        let get = |_: &str| "é".to_string();
        assert_eq!(coin_symbol_text(1, " ", 3, &get), "1");
    }

    /// The engine's lookup with no ordinal (`0x819d40`, `-1`): the plural twin first, taken even
    /// when empty, then the bare token.
    #[test]
    fn the_engine_lookup_tries_the_plural_twin_first() {
        let map = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let get = map(&[("A", "a"), ("A_P1", "plural"), ("B", "b"), ("C_P1", "")]);
        assert_eq!(engine_lookup("A", &get).as_deref(), Some("plural"));
        assert_eq!(engine_lookup("B", &get).as_deref(), Some("b"));
        assert_eq!(engine_lookup("C", &get).as_deref(), Some(""));
        assert_eq!(engine_lookup("D", &get), None);
    }

    #[test]
    fn ordered_fills_stop_at_the_arguments_they_have() {
        assert_eq!(
            fill("%s: %d/%d", &[Arg::S("MC"), Arg::D(2), Arg::D(5)]),
            "MC: 2/5"
        );
        assert_eq!(fill("%s: %d/%d", &[Arg::S("MC"), Arg::D(2)]), "MC: 2/%d");
        assert_eq!(fill("100%% sure", &[]), "100% sure");
        assert_eq!(fill("no fills", &[Arg::D(7)]), "no fills");
    }

    /// A width pads with spaces, or zeros under `0`, on the left unless `-` (`TIME_TWELVEHOURAM`).
    #[test]
    fn widths_pad_as_the_crt_does() {
        assert_eq!(fill("%d:%02d AM", &[Arg::D(9), Arg::D(5)]), "9:05 AM");
        assert_eq!(fill("%02d", &[Arg::D(-5)]), "-5");
        assert_eq!(fill("%03d", &[Arg::D(-5)]), "-05");
        assert_eq!(fill("[%4s]", &[Arg::S("ab")]), "[  ab]");
        assert_eq!(fill("[%-4s]", &[Arg::S("ab")]), "[ab  ]");
        assert_eq!(fill("%02d", &[Arg::D(123)]), "123");
    }

    #[test]
    fn g_is_significant_digits_and_drops_trailing_zeros() {
        let g = |t: &str, v: f64| fill(t, &[Arg::F(v)]);
        assert_eq!(g("%.3g min cooldown", 100.0 / 60.0), "1.67 min cooldown");
        assert_eq!(g("%.3g sec cast", 1.5), "1.5 sec cast");
        assert_eq!(g("%.3g sec cast", 2.0), "2 sec cast");
        // The exponent is read after rounding.
        assert_eq!(g("%.3g", 9.999), "10");
        // A bare `%g` is C's default precision of six.
        assert_eq!(g("%g", 1.0 / 3.0), "0.333333");
        // Outside `P > X >= -4` the style is `%e`, with C's signed two-digit exponent.
        assert_eq!(g("%.3g", 0.000_012_345), "1.23e-05");
        assert_eq!(g("%.3g", 123_456.0), "1.23e+05");
    }

    #[test]
    fn f_takes_the_templates_precision() {
        assert_eq!(
            fill("(%.1f damage per second)", &[Arg::F(41.25)]),
            "(41.3 damage per second)"
        );
        assert_eq!(fill("%.2f", &[Arg::F(41.25)]), "41.25");
    }

    /// The CRT rounds a tie half up on its decimal digits (`_fptostr`'s `>= '5'`), where Rust
    /// rounds it to even; a value just short of the tie still rounds down.
    #[test]
    fn reals_round_ties_up_as_the_crt_does() {
        let f = |t: &str, v: f64| fill(t, &[Arg::F(v)]);
        assert_eq!(f("%.1f", 68.25), "68.3");
        assert_eq!(f("%.1f", 0.25), "0.3");
        assert_eq!(f("%.1f", 0.05), "0.1", "a carry past the point");
        assert_eq!(f("%.1f", 99.96), "100.0", "a carry out of the first digit");
        assert_eq!(f("%.1f", 0.004), "0.0");
        assert_eq!(
            f("%.1f", f64::from(0.35f32)),
            "0.3",
            "0.3499999940… is not a tie"
        );
        assert_eq!(f("%.1f", -2.25), "-2.3");
        assert_eq!(f("%.2f", 0.125), "0.13");
        // `%.3g` rounds at its third significant digit the same way: 67.5 s is 1.125 minutes.
        assert_eq!(f("%.3g min", 1.125), "1.13 min");
        assert_eq!(f("%.3g", 2.675), "2.67", "2.67499999… is not a tie");
    }

    #[test]
    fn plural_takes_the_twin_for_zero_and_the_bare_token_for_none() {
        let table = |key: &str| -> Option<String> {
            match key {
                "T" => Some("<one>".into()),
                "T_P1" => Some("<many>".into()),
                "ONLY" => Some("<only>".into()),
                _ => None,
            }
        };
        assert_eq!(plural("T", Some(1), &table).as_deref(), Some("<one>"));
        assert_eq!(plural("T", Some(2), &table).as_deref(), Some("<many>"));
        assert_eq!(
            plural("T", Some(0), &table).as_deref(),
            Some("<many>"),
            "zero is plural — the signed test, not `> 1`"
        );
        assert_eq!(
            plural("T", None, &table).as_deref(),
            Some("<one>"),
            "no ordinal at all takes GetText's short arm"
        );
        assert_eq!(plural("ONLY", Some(7), &table).as_deref(), Some("<only>"));
        assert_eq!(plural("ABSENT", Some(2), &table), None);
    }

    /// The duel pair, `GlobalStrings.lua:958-959`.
    #[test]
    fn positional_specifiers_reorder_rather_than_consume() {
        let (a, b) = (Arg::S("Alice"), Arg::S("Bob"));
        assert_eq!(
            fill("%1$s has defeated %2$s in a duel", &[a, b]),
            "Alice has defeated Bob in a duel"
        );
        assert_eq!(
            fill("%2$s has fled from %1$s in a duel", &[a, b]),
            "Bob has fled from Alice in a duel"
        );
        assert_eq!(fill("%1$s vs %1$s", &[a]), "Alice vs Alice");
    }

    #[test]
    fn each_hole_takes_its_own_argument() {
        assert_eq!(
            fill(
                "%s has promoted %s to %s.",
                &[Arg::S("A"), Arg::S("B"), Arg::S("Knight")]
            ),
            "A has promoted B to Knight."
        );
    }

    #[test]
    fn starved_and_unknown_specifiers_survive_visibly() {
        assert_eq!(fill("%1$s and %2$s", &[Arg::S("only")]), "only and %2$s");
        assert_eq!(fill("50% off", &[]), "50% off");
        assert_eq!(fill("%q", &[Arg::S("x")]), "%q");
    }

    #[test]
    fn arguments_render_for_whichever_hole_they_meet() {
        assert_eq!(fill("%s/%d", &[Arg::D(3), Arg::D(5)]), "3/5");
        assert_eq!(fill("%d", &[Arg::S("many")]), "many");
    }

    /// `ITEM_MOD_AGILITY`, `ITEM_RESIST_SINGLE` and `DPS_TEMPLATE`, `GlobalStrings.lua:2416`,
    /// `:2441` and `:942`.
    #[test]
    fn the_sign_and_rate_holes_the_item_builder_uses() {
        assert_eq!(
            fill("%c%d Agility", &[Arg::S("+"), Arg::D(9)]),
            "+9 Agility"
        );
        assert_eq!(
            fill(
                "%c%d %s Resistance",
                &[Arg::S("-"), Arg::D(10), Arg::S("Frost")]
            ),
            "-10 Frost Resistance"
        );
        assert_eq!(
            fill("(%.1f damage per second)", &[Arg::F(24.428_571)]),
            "(24.4 damage per second)"
        );
        assert_eq!(fill("%.3f", &[Arg::F(1.5)]), "1.500");
        assert_eq!(fill("%f", &[Arg::F(1.5)]), "1.500000", "C's default is 6");
        assert_eq!(fill("Adds %g damage", &[Arg::F(7.0)]), "Adds 7 damage");
        assert_eq!(fill("Adds %g damage", &[Arg::F(7.5)]), "Adds 7.5 damage");
    }

    #[test]
    fn widths_and_flags_do_not_derail_the_scan() {
        assert_eq!(fill("%5d|%-3s", &[Arg::D(7), Arg::S("x")]), "    7|x  ");
        assert_eq!(fill("%.1f and %.1f", &[Arg::F(1.0)]), "1.0 and %.1f");
        // `%1 ` never reaches a conversion letter, so the `%` stays literal.
        assert_eq!(fill("100%1 of it", &[Arg::D(3)]), "100%1 of it");
    }
}
