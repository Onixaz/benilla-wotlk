//! `time(t)`: the epoch seconds of a date table, as 12340's `time` (`0x817650`, Lua 5.1's
//! `os.time`) reads it into the runtime's 32-bit `mktime` (`0x88e157`). Benilla's times are UTC,
//! as its `date` is.

use super::common::script;

/// Each `(chunk, answer)`: the chunk's one value after `tostring`.
fn check(cases: &[(&str, &str)]) {
    let s = script();
    for (chunk, want) in cases {
        let got = s
            .eval::<String>(&format!("return tostring((function() {chunk} end)())"))
            .unwrap_or_else(|e| panic!("{chunk}: {e}"));
        assert_eq!(&got, want, "{chunk}");
    }
}

/// The fields (`0x8176aa`-`0x8177ee`): `sec` and `min` 0 and `hour` 12 when not numbers, numeric
/// strings read as numbers, each through the integer read (half to even, -2147483648 past the
/// 32-bit range); the month is brought into the year (`0x88e1a8`), and a day, hour, minute or
/// second past its range runs on into the next.
#[test]
fn time_reads_12340s_date_table() {
    check(&[
        (
            "return time({year = 2000, month = 1, day = 1, hour = 0})",
            "946684800",
        ),
        (
            "return time({year = 2000, month = 1, day = 1})",
            "946728000",
        ),
        (
            "return time({year = 1970, month = 1, day = 1, hour = 0})",
            "0",
        ),
        (
            "return time({year = '2000', month = '1', day = '1', hour = '0', min = 'x'})",
            "946684800",
        ),
        // 1.5 and 2.5 both round to 2.
        (
            "return time({year = 2000, month = 1, day = 1.5, hour = 0})",
            "946771200",
        ),
        (
            "return time({year = 2000, month = 1, day = 2.5, hour = 0})",
            "946771200",
        ),
        (
            "return time({year = 1999, month = 13, day = 1, hour = 0})",
            "946684800",
        ),
        (
            "return time({year = 2001, month = -11, day = 1, hour = 0})",
            "946684800",
        ),
        (
            "return time({year = 2000, month = 1, day = 1, hour = 0, sec = -1})",
            "946684799",
        ),
        (
            "return time({year = 1999, month = 12, day = 32, hour = 0})",
            "946684800",
        ),
        // The leap day of 2000, and 1 March after it.
        (
            "return time({year = 2000, month = 3, day = 1, hour = 0})",
            "951868800",
        ),
        (
            "return time({year = 2000, month = 2, day = 29, hour = 0})",
            "951782400",
        ),
        // A table from `date('*t')` comes back to its time.
        ("return time(date('*t', 1234567890))", "1234567890"),
        // `isdst` moves nothing in a zone without summer time.
        (
            "return time({year = 2000, month = 1, day = 1, hour = 0, isdst = true})",
            "946684800",
        ),
        // __index is asked, as `lua_getfield` asks it.
        (
            "return time(setmetatable({}, {__index = function(_, k) \
             return ({year = 2000, month = 1, day = 1, hour = 0})[k] end}))",
            "946684800",
        ),
    ]);
}

/// The runtime's `mktime` answers -1, and `time` nil (`0x81786d`), for a year before 1969 or past
/// 2039 (`0x88e190`), any 32-bit overflow on the way (`0x88e200`-`0x88e2ef`), and a time before
/// 1970, which its `localtime` refuses (`0x88df06`).
#[test]
fn time_answers_nil_where_12340s_mktime_fails() {
    check(&[
        (
            "return time({year = 1969, month = 12, day = 31, hour = 23, min = 59, sec = 59})",
            "nil",
        ),
        // 1969 is in range, and 24:00 on its last day is the epoch itself.
        (
            "return time({year = 1969, month = 12, day = 31, hour = 24})",
            "0",
        ),
        (
            "return time({year = 1968, month = 12, day = 31, hour = 0})",
            "nil",
        ),
        (
            "return time({year = 2040, month = 1, day = 1, hour = 0})",
            "nil",
        ),
        (
            "return time({year = 2038, month = 1, day = 19, hour = 3, min = 14, sec = 7})",
            "2147483647",
        ),
        (
            "return time({year = 2038, month = 1, day = 19, hour = 3, min = 14, sec = 8})",
            "nil",
        ),
        // The month brings 2039 out of range.
        (
            "return time({year = 2039, month = 13, day = 1, hour = 0})",
            "nil",
        ),
        ("return time({year = 2000, month = 1, day = 0/0})", "nil"),
        (
            "return time({year = 2000, month = 1, day = 1, sec = 2^31})",
            "nil",
        ),
        // An overflow fails even where the 32-bit product would wrap to a time after 1970.
        (
            "return time({year = 2000, month = 1, day = 50000, hour = 0})",
            "nil",
        ),
        // The year is tested before the day is added: 1968 fails even where the days reach 1970,
        // and so does a month that brings the year back to 1968.
        (
            "return time({year = 1968, month = 1, day = 800, hour = 0})",
            "nil",
        ),
        (
            "return time({year = 1970, month = -23, day = 800, hour = 0})",
            "nil",
        ),
    ]);
}

/// `day`, `month` and `year` are required, in that order (`0x81776b`, `0x8177b6`, `0x817804`),
/// with `luaL_error`'s position; a first argument that is neither nil nor a table raises; no
/// argument, or nil, is now.
#[test]
fn time_raises_12340s_missing_fields() {
    let s = script();
    let error = |chunk: &str| {
        let err = s
            .run_chunk_named(chunk.as_bytes(), "@Caller.lua")
            .unwrap_err();
        crate::script::lua_message(&err)
    };
    for (chunk, field) in [
        ("time({})", "day"),
        ("time({day = 1, year = 2000})", "month"),
        ("time({day = 1, month = 1})", "year"),
        ("time({day = 'x', month = 1, year = 2000})", "day"),
    ] {
        assert_eq!(
            error(chunk),
            format!("Caller.lua:1: field '{field}' missing in date table"),
            "{chunk}"
        );
    }
    // luaL_checktype's error (`0x84f960`, `0x84f8b0`), at the calling line.
    for (arg, got) in [("5", "number"), ("false", "boolean"), ("'x'", "string")] {
        assert_eq!(
            error(&format!("time({arg})")),
            format!("Caller.lua:1: bad argument #1 to 'time' (table expected, got {got})")
        );
    }
    // Called as a method, its object is `bad self` (`0x84f90f`-`0x84f925`, `0xa473d4`).
    assert_eq!(
        error("string.time = time; ('x'):time()"),
        "Caller.lua:1: calling 'time' on bad self (table expected, got string)"
    );
    assert!(s
        .eval::<bool>("return time() > 1700000000 and time(nil) >= time() - 1")
        .unwrap());
}
