//! `debugstack`'s numbers as 12340 reads them (`0x8178f0`): each only while the first argument left
//! is a number or a numeric string, as the low 32 bits of its truncation, and the walk's levels in
//! 32-bit arithmetic.

use super::common::script;

/// `debugstack(a)` and `debugstack(b)` from the same line of one function, so that their frames
/// match where their levels do.
fn pair(a: &str, b: &str) -> (String, String) {
    script()
        .eval::<(String, String)>(&format!(
            "function BenillaProbeStack() local a, b = debugstack({a}), debugstack({b}) return a, b end \
             local a, b = BenillaProbeStack() return a, b"
        ))
        .unwrap_or_else(|e| panic!("{a} / {b}: {e}"))
}

/// A numeric string is a number (`lua_isnumber`, `0x84df20`), and a number is read as the low 32
/// bits of its 64-bit truncation (`0x817967`), so 2^32 + 2 is level 2 and 2^32 level 0, the
/// function `debugstack` itself.
#[test]
fn debugstack_reads_12340s_chopped_levels() {
    let (a, b) = pair("'2'", "2");
    assert_eq!(a, b);
    assert!(!a.is_empty());
    let (a, b) = pair("2^32 + 2", "2");
    assert_eq!(a, b);
    let (a, b) = pair("2^32", "0");
    assert_eq!(a, b);
    assert!(a.starts_with("[C]:"), "{a:?}");
    // 2.9 is 2.
    let (a, b) = pair("2.9", "2");
    assert_eq!(a, b);
}

/// A negative level is a lost tail call's frame in `lua_getstack` (`0x84fea2`), so -1 prints
/// `(tail call): ?`, then level 0, `debugstack` itself, then the caller and on.
#[test]
fn debugstack_at_a_negative_level_takes_12340s_tail_call_frame() {
    let (a, b) = pair("-1", "1");
    let rest = a
        .strip_prefix("(tail call): ?\n")
        .unwrap_or_else(|| panic!("{a:?}"));
    let (c, rest) = rest.split_once('\n').unwrap();
    assert!(c.starts_with("[C]:"), "{a:?}");
    assert_eq!(rest, b);
}

/// `start + count1` wraps in 32 bits and is compared unsigned (`0x817a44`-`0x817a56`), and
/// `level + count2` wraps too (`0x817a68`): a count of 2^32 - 1 is -1, which elides at once.
#[test]
fn debugstack_counts_take_12340s_32_bit_arithmetic() {
    let (a, b) = pair("1, 2^32 - 1, 0", "1, -1, 0");
    assert_eq!(a, b);
    assert_eq!(a, "...\n");
    let (a, _) = pair("1, 0, 2^32 - 1", "1");
    assert_eq!(a, "...\n");
    let (a, b) = pair("1, 2^32 + 1, 0", "1, 1, 0");
    assert_eq!(a, b);
    // From -1 with no more levels the limit is 2^32 - 1 unsigned, above every level: nothing is
    // elided, where a signed limit of -1 would elide at once.
    let (a, b) = pair("-1, 0, 0", "-1");
    assert_eq!(a, b);
    assert!(a.starts_with("(tail call): ?\n"), "{a:?}");
}

/// The reads stop at the first argument that is no number (`0x81793e`): the counts after it keep
/// their defaults, so the frames are `debugstack(1)`'s. (What 12340 does with the arguments left
/// over, here a prefix of "x0", is not read here.)
#[test]
fn debugstack_stops_reading_at_12340s_first_non_number() {
    let (a, b) = pair("1, 'x', 0", "1");
    assert!(!b.is_empty());
    assert!(a.ends_with(&b), "{a:?} / {b:?}");
}

/// The frame's description names a call only for a `namewhat` starting with `f`, `g`, `l` or `m`
/// (`0x817b11`, table `0x817be4`): a call through an upvalue takes the `what` arm, `in function
/// <source:line>`, where a global, local or field call is named.
#[test]
fn debugstack_leaves_12340s_upvalue_calls_unnamed() {
    let s = script();
    let first = |chunk: &str| -> String {
        let trace = s
            .eval::<String>(chunk)
            .unwrap_or_else(|e| panic!("{chunk}: {e}"));
        trace.lines().next().unwrap_or_default().to_string()
    };
    let upvalue = first(
        "local function inner() return debugstack() end \
         local function outer() local r = inner() return r end \
         local r = outer() return r",
    );
    assert!(
        upvalue.contains(" in function <") && !upvalue.contains("inner"),
        "{upvalue:?}"
    );
    let local = first("local function inner() return debugstack() end local r = inner() return r");
    assert!(local.ends_with(" in function `inner'"), "{local:?}");
    let global = first(
        "function BenillaProbeGlobal() return debugstack() end \
         local function outer() local r = BenillaProbeGlobal() return r end \
         local r = outer() return r",
    );
    assert!(
        global.ends_with(" in function `BenillaProbeGlobal'"),
        "{global:?}"
    );
    let field = first(
        "local t = {} function t.probe() return debugstack() end local r = t.probe() return r",
    );
    assert!(field.ends_with(" in function `probe'"), "{field:?}");
    let method = first(
        "local t = {} function t:probe() return debugstack() end local r = t:probe() return r",
    );
    assert!(method.ends_with(" in function `probe'"), "{method:?}");
}
