//! The Lua library's integer arguments, as 12340 casts them: the stock library's
//! `lua_tointeger` (`0x84e070`: half to even into 32 bits, -2147483648 for NaN and anything past
//! that range), `string.format`'s 32-bit `long` (`0x853c50`), and the client's own library
//! functions' casts (`bit`, `strsplit`, `strreplace`, `date`, `difftime`, `debuglocals`).

use super::common::script;

/// Each `(chunk, answer)`: the chunk returns its values, joined here with `,` after `tostring`.
fn check(cases: &[(&str, &str)]) {
    let s = script();
    s.run(
        "function JOIN(...) local t = {} for i = 1, select('#', ...) do \
         t[i] = tostring((select(i, ...))) end return table.concat(t, ',') end",
    )
    .unwrap();
    for (chunk, want) in cases {
        let got = s
            .eval::<String>(&format!("return JOIN((function() {chunk} end)())"))
            .unwrap_or_else(|e| panic!("{chunk}: {e}"));
        assert_eq!(&got, want, "{chunk}");
    }
}

/// The string library's integer arguments round half to even (`string.sub` `0x852450`, `rep`
/// `0x8527a0`, `byte` `0x852823`, `char` `0x852905`, `find` and `match` `0x853443`, `gsub`
/// `0x8539b6`), and past the 32-bit range they are -2147483648.
#[test]
fn the_string_library_reads_integers_through_12340s_tointeger() {
    check(&[
        ("return string.sub('abcdef', 1.5)", "bcdef"),
        ("return string.sub('abcdef', 2, 3.5)", "bcd"),
        ("return string.sub('abcdef', '1.5')", "bcdef"),
        // -2147483648 counts from the end, past the start: the whole string.
        ("return string.sub('abcdef', 2^32 + 1)", "abcdef"),
        // An end of -2147483648 is before the start: nothing.
        ("return string.sub('abcdef', 2, 2^32 + 3)", ""),
        ("return string.rep('ab', 1.5)", "abab"),
        ("return string.rep('ab', 2.5)", "abab"),
        ("return string.rep('ab', 2^32 + 2)", ""),
        ("return string.byte('abc', 1.5)", "98"),
        ("return string.byte('abc', 1, 1.5)", "97,98"),
        ("return string.char(65.5)", "B"),
        ("return string.char(66.5)", "B"),
        ("return (pcall(string.char, 2^32 + 65))", "false"),
        ("return string.find('abcabc', 'a', 1.5)", "4,4"),
        ("return string.match('a1a2', 'a%d', 1.5)", "a2"),
        ("return string.gsub('aaaa', 'a', 'b', 1.5)", "bbaa,2"),
        ("return string.gsub('aaaa', 'a', 'b', 2^32 + 1)", "aaaa,0"),
    ]);
}

/// The table library's positions round half to even (`table.insert` `0x851a2a`, `remove`
/// `0x851ab5`, `concat` `0x851c62`, `0x851c85`).
#[test]
fn the_table_library_reads_integers_through_12340s_tointeger() {
    check(&[
        (
            "local t = {'a', 'b'} table.insert(t, 1.5, 'x') return unpack(t)",
            "a,x,b",
        ),
        (
            "local t = {'a', 'b', 'c'} return table.remove(t, 1.5), #t",
            "b,2",
        ),
        ("return table.concat({'a', 'b', 'c'}, ',', 1.5)", "b,c"),
        ("return table.concat({'a', 'b', 'c'}, ',', 1, 1.5)", "a,b"),
        // A start of -2147483648 reads `t[-2147483648]`, which is no string.
        (
            "return (pcall(table.concat, {'a', 'b', 'c'}, ',', 2^32 + 1, 1))",
            "false",
        ),
    ]);
}

/// The base library's integer arguments round half to even: `select` (`0x85493c`), `unpack`
/// (`0x854879`, `0x85489c`), `tonumber`'s base (`0x854110`), `error`'s level (`0x85421d`),
/// `getfenv` and `setfenv`'s level (`0x85436b`), `collectgarbage`'s argument (`0x8545e4`) and the
/// `ipairs` iterator's index (`0x85472b`).
#[test]
fn the_base_library_reads_integers_through_12340s_tointeger() {
    check(&[
        ("return select(1.5, 'a', 'b', 'c')", "b,c"),
        ("return select(-1.5, 'a', 'b', 'c')", "b,c"),
        ("return (pcall(select, 2^32 + 1, 'a'))", "false"),
        ("return unpack({'a', 'b', 'c'}, 1.5)", "b,c"),
        ("return unpack({'a', 'b', 'c'}, 1, 1.5)", "a,b"),
        ("return tonumber('z', 35.5)", "35"),
        ("return tonumber('10', 2.5)", "2"),
        // Level 2 is the caller of the function that raised, `pcall`, which has no position.
        (
            "return select(2, pcall(function() error('boom', 1.5) end))",
            "boom",
        ),
        (
            "local env = setmetatable({tag = 'outer'}, {__index = _G}) \
             local function inner() return getfenv(1.5).tag end \
             local function outer() local r = inner() return r end \
             setfenv(outer, env) return outer()",
            "outer",
        ),
        (
            "local env = setmetatable({}, {__index = _G}) \
             local function inner() setfenv(1.5, env) end \
             local function outer() inner() return getfenv(1) == env end \
             return outer()",
            "true",
        ),
        (
            "local was = collectgarbage('setpause', 150.7) \
             return collectgarbage('setpause', was)",
            "151",
        ),
        ("local f = ipairs({}) return f({'a', 'b', 'c'}, 1.5)", "3,c"),
    ]);
}

/// `unpack` counts `e - i + 1` in 32 bits that wrap (`0x8548a3`): a count of 0 or below returns
/// nothing, a count the stack cannot hold raises "stack overflow (table too big to unpack)"
/// (`0x8548bb`), and only then is `i > e` an empty range. A start past the 32-bit range, infinity
/// or NaN is -2147483648, whose count from there wraps below 0. 12340's stack check adds the count
/// to the frame's slots in 32 bits (`0x84dac5`), so a count above 2147483647 less the number of
/// arguments wraps, passes, and runs off its stack; Benilla raises there instead, as the row that
/// says so shows.
#[test]
fn unpack_takes_12340s_wrapped_count() {
    check(&[
        ("return unpack({'a', 'b', 'c'})", "a,b,c"),
        ("return unpack({'a', 'b', 'c'}, 2, 3)", "b,c"),
        ("return unpack({'a', 'b', 'c'}, 4)", ""),
        ("return unpack({'a', 'b', 'c'}, -1)", "nil,nil,a,b,c"),
        ("return unpack({'a', 'b', 'c'}, 2^31)", ""),
        ("return unpack({'a', 'b', 'c'}, 2^32 + 2)", ""),
        ("return unpack({'a', 'b', 'c'}, -2^31)", ""),
        ("return unpack({'a', 'b', 'c'}, -2^31 + 1)", ""),
        ("return unpack({'a', 'b', 'c'}, 1/0)", ""),
        ("return unpack({'a', 'b', 'c'}, -1/0)", ""),
        ("return unpack({'a', 'b', 'c'}, 0/0)", ""),
        // 2^32 elements wrap to 0, and 2^31 to -2147483648.
        ("return unpack({'a', 'b', 'c'}, -2^31, 2^31 - 1)", ""),
        ("return unpack({'a', 'b', 'c'}, 0, 2^31 - 1)", ""),
        // The loop stops at 2147483647.
        ("return unpack({}, 2^31 - 3, 2^31 - 1)", "nil,nil,nil"),
        ("return unpack({'a', 'b', 'c'}, 1, 0/0)", ""),
        (
            "return select(2, pcall(unpack, {}, 1, 1e6))",
            "stack overflow (table too big to unpack)",
        ),
        // Benilla's guard, not 12340's answer: 2147483647 elements plus 3 arguments wrap 12340's
        // stack check (`0x84dac5`), which passes, and its loop runs off the stack.
        (
            "return select(2, pcall(unpack, {}, 1, 2^31 - 1))",
            "stack overflow (table too big to unpack)",
        ),
        // From 5 to -2147483648 wraps to 2147483644 elements, before the test of i > e.
        (
            "return select(2, pcall(unpack, {'a', 'b', 'c'}, 5, 0/0))",
            "stack overflow (table too big to unpack)",
        ),
        // A wrapped count of 2 that fits the stack returns the top two slots: the last arguments.
        (
            "return select(2, pcall(unpack, {'a', 'b', 'c'}, 2^31 - 1, 2^32))",
            "2147483647,4294967296",
        ),
    ]);
}

/// The stock callers' int arithmetic on -2147483648 and 2147483647 wraps in 32 bits, as in 12340:
/// the `ipairs` iterator's next index (`0x85473c`) and `math.random`'s span `u - l + 1`
/// (`0x8516c5`).
#[test]
fn the_stock_library_wraps_12340s_int_arithmetic() {
    check(&[
        (
            "local f = ipairs({}) return f({[-2^31] = 'x'}, 2^31 - 1)",
            "-2147483648,x",
        ),
        // A span of 2^31 + 1 wraps to -2147483647, so every answer is -2^31 or below.
        (
            "for _ = 1, 50 do if math.random(2^32 + 1, 0) > -2^31 then return false end end \
             return true",
            "true",
        ),
    ]);
}

/// The math library's integer arguments round half to even (`math.ldexp` `0x85152a`, `random`
/// `0x85169a`, `0x8516a7`, `0x8516fc`).
#[test]
fn the_math_library_reads_integers_through_12340s_tointeger() {
    check(&[
        ("return math.ldexp(1, 1.5)", "4"),
        ("return math.ldexp(1, 2.5)", "4"),
        ("return math.random(1.5, 1.5)", "2"),
        ("return math.random(0.6)", "1"),
        ("return (pcall(math.random, 2^32 + 1))", "false"),
    ]);
}

/// `string.format`'s `%d` and `%i` truncate into 32 bits (`0x853e6a`), and `%o`,
/// `%u`, `%x` and `%X` print the low 32 bits of the truncation into 64 (`0x853ed4`), through a
/// 32-bit `long`.
#[test]
fn string_format_takes_12340s_integer_casts() {
    check(&[
        ("return string.format('%d', 3.9)", "3"),
        ("return string.format('%d', -3.9)", "-3"),
        ("return string.format('%d', 2^31 - 1)", "2147483647"),
        ("return string.format('%d', 2^31)", "-2147483648"),
        ("return string.format('%d', -2^31 - 1)", "-2147483648"),
        ("return string.format('%i', 2^32 + 5)", "-2147483648"),
        ("return string.format('%d', 0/0)", "-2147483648"),
        ("return string.format('%5d', 1e10)", "-2147483648"),
        ("return format('%2$d %1$d', 1, 2^31)", "-2147483648 1"),
        ("return string.format('%x', -1)", "ffffffff"),
        ("return string.format('%X', 2^32 + 255)", "FF"),
        ("return string.format('%u', -1)", "4294967295"),
        ("return string.format('%o', -8)", "37777777770"),
        ("return string.format('%08x', 2^31)", "80000000"),
        ("return string.format('%x', 2^63)", "0"),
        ("return string.format('%x', -2^63)", "0"),
        ("return string.format('%x', 0/0)", "0"),
        ("return string.format('%x', 255.9)", "ff"),
        ("return string.format('%c', 321)", "A"),
    ]);
}

/// The `bit` library keeps the low 32 bits of the truncation into 64 (`_ftol2`, `0x88b9f6`), so
/// 2^63, +infinity and NaN are 0 (`bnot` `0x850cd0`, `band` `0x850d1d`, `bor`, `bxor`, the shifts'
/// counts and values, `arshift`, `mod` `0x850fa3`).
#[test]
fn the_bit_library_takes_12340s_chop() {
    check(&[
        ("return bit.band(2^32 + 5, 0xff)", "5"),
        ("return bit.band(2^63, 0xff)", "0"),
        ("return bit.band(1/0, 0xff)", "0"),
        ("return bit.bor(2^63)", "0"),
        ("return bit.bor(0, 2^64)", "0"),
        ("return bit.bxor(2^64, 1)", "1"),
        ("return bit.bnot(2^63)", "4294967295"),
        ("return bit.lshift(1, 2^63)", "1"),
        ("return bit.lshift(2^63, 1)", "0"),
        ("return bit.rshift(2^63, 0)", "0"),
        ("return bit.arshift(2^63, 0)", "0"),
        ("return bit.mod(2^63, 7)", "0"),
        // A divisor that truncates to 0 answers 1 / b.
        ("return bit.mod(5, 2^63) == 1 / 2^63", "true"),
    ]);
}

/// `strsplit`'s and `strreplace`'s counts are `luaL_optinteger`'s (`0x816a8d`, `0x816c87`): half
/// to even, and NaN or past the 32-bit range -2147483648, which splits or replaces nothing.
#[test]
fn strsplit_and_strreplace_take_12340s_tointeger_counts() {
    check(&[
        ("return strsplit(',', 'a,b,c', 1.5)", "a,b,c"),
        ("return select('#', strsplit(',', 'a,b,c', 1.5))", "2"),
        ("return (select(2, strsplit(',', 'a,b,c', 1.5)))", "b,c"),
        ("return select('#', strsplit(',', 'a,b,c', '2.5'))", "2"),
        ("return strsplit(',', 'a,b,c', 2^32 + 2)", "a,b,c"),
        ("return select('#', strsplit(',', 'a,b,c', 2^32 + 2))", "1"),
        ("return select('#', strsplit(',', 'a,b,c', 0/0))", "1"),
        ("return strreplace('aaa', 'a', 'b', 1.5)", "bba,2"),
        ("return strreplace('aaa', 'a', 'b', 2^32 + 1)", "aaa,0"),
        ("return strreplace('aaa', 'a', 'b', 0/0)", "aaa,0"),
        ("return strreplace('aaa', 'a', 'b', -1)", "aaa,0"),
    ]);
}

/// `date`'s and `difftime`'s times take the runtime's float-to-integer call into 32 bits
/// (`0x817498`; `0x8178b8`, `0x8178c7`); a time before 1970 is refused by the runtime's time
/// conversions (`date` answers nil, `0x8174cf`) and by its `difftime` (0, `0x88e87c`).
#[test]
fn date_and_difftime_take_12340s_ftol_times() {
    check(&[
        ("return date('!%Y', 0)", "1970"),
        ("return date('!%Y-%m-%d', 86400.9)", "1970-01-02"),
        ("return date('!%Y', 2^31 - 1)", "2038"),
        ("return date('!%Y', -1)", "nil"),
        ("return date('!%Y', 2^31)", "nil"),
        ("return date('!%Y', 0/0)", "nil"),
        ("return date('*t', -86400)", "nil"),
        ("return difftime(10.9, 0.5)", "10"),
        ("return difftime(5, -1)", "0"),
        ("return difftime(-1)", "0"),
        ("return difftime(2^31, 0)", "0"),
        ("return difftime(0/0)", "0"),
        ("return difftime(2^31 - 1)", "2147483647"),
    ]);
}

/// `difftime` reads its second time before its first (`0x8178b3`, then `0x8178c2`), so when both
/// are bad the error is argument 2's; a bad first time alone is still argument 1's.
#[test]
fn difftime_reads_12340s_second_time_first() {
    let s = script();
    let error = |chunk: &str| {
        s.eval::<String>(&format!(
            "return tostring(select(2, pcall(difftime, {chunk})))"
        ))
        .unwrap_or_else(|e| panic!("{chunk}: {e}"))
    };
    // The argument the error names: mlua's message, "bad argument #N...".
    let names = |chunk: &str, n: &str| {
        let e = error(chunk);
        assert!(e.contains(&format!("bad argument #{n}")), "{chunk}: {e}");
    };
    names("'x', 'y'", "2");
    names("'x', {}", "2");
    names("'x'", "1");
    names("'x', 5", "1");
    names("nil, 5", "1");
}

/// `debuglocals`' level is the runtime's float-to-integer call (`0x819a8c`), so 2^31 + 0.5 is
/// -2147483648 and so the caller; a table's number key prints through the same call
/// (`0x819519`), and a numeric string key is read as Lua reads numbers.
#[test]
fn debuglocals_takes_12340s_ftol_level_and_keys() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        r#"seterrorhandler(function(msg)
            local keyed = { [2^31] = 1, ["0x10"] = 2 }
            SEEN = debuglocals(2^31 + 0.5)
        end)
        local f = CreateFrame("Frame")
        f:RegisterEvent("LOCALS_CAST_PROBE")
        f:SetScript("OnEvent", function() error("cast boom") end)"#,
    )
    .unwrap();
    s.fire_event("LOCALS_CAST_PROBE", vec![]);
    s.dispatch_script_errors_to_handler();
    let seen = s.eval::<String>("return SEEN").unwrap();
    assert!(
        seen.starts_with("msg = \""),
        "level 2^31 + 0.5 is the caller: {seen:?}"
    );
    assert!(seen.contains("\n -2147483648 = 1\n"), "{seen:?}");
    assert!(seen.contains("\n 16 = 2\n"), "{seen:?}");
}

/// `debuglocals(2^31 - 1)` asks for frame 2147483647 (`0x819abe`), which no stack has, so it
/// answers the empty string (`0x819b8b`).
#[test]
fn debuglocals_at_12340s_last_level_finds_no_frame() {
    let mut s = crate::script::UiScript::new().unwrap();
    s.set_screen_size(1024.0, 768.0);
    s.run(
        r#"seterrorhandler(function(msg) SEEN = debuglocals(2^31 - 1) end)
        local f = CreateFrame("Frame")
        f:RegisterEvent("LOCALS_LAST_PROBE")
        f:SetScript("OnEvent", function() error("last boom") end)"#,
    )
    .unwrap();
    s.fire_event("LOCALS_LAST_PROBE", vec![]);
    s.dispatch_script_errors_to_handler();
    assert_eq!(s.eval::<String>("return SEEN").unwrap(), "");
}
