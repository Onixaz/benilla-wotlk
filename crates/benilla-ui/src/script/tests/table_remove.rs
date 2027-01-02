//! `table.remove` as 12340's Lua 5.1.1 has it (`0x851a90`): only an empty table returns nothing,
//! and a position outside the array still shifts and clears it.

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

/// A position inside the array removes that element, as in every Lua 5.1; an empty table, whatever
/// the position, returns nothing (`0x851abd`).
#[test]
fn table_remove_inside_the_array_and_on_an_empty_table() {
    check(&[
        (
            "local t = {'a', 'b', 'c'} local v = table.remove(t) return v, #t",
            "c,2",
        ),
        (
            "local t = {'a', 'b', 'c'} local v = table.remove(t, 1) return v, t[1], t[2], t[3]",
            "a,b,c,nil",
        ),
        ("return select('#', table.remove({}))", "0"),
        ("return select('#', table.remove({}, 0))", "0"),
        ("return select('#', table.remove({}, 5))", "0"),
    ]);
}

/// 12340 has no bounds test (`0x851ad0`-`0x851b0c`): a position outside 1..#t returns `t[pos]`,
/// moves every slot from `pos + 1` up to `#t` down by one and clears `t[#t]`, so a position past
/// the end drops the last element and 0 moves the array down to start at `t[0]`.
#[test]
fn table_remove_outside_the_array_takes_12340s_shift() {
    check(&[
        // Past the end: t[5] is returned (nil), and t[3] is cleared.
        (
            "local t = {'a', 'b', 'c'} local n = select('#', table.remove(t, 5)) \
             return n, t[1], t[2], t[3], #t",
            "1,a,b,nil,2",
        ),
        // 0: t[0] (nil) is returned, then t[0..2] = t[1..3] and t[3] is cleared.
        (
            "local t = {'a', 'b', 'c'} local v = table.remove(t, 0) return v, t[0], t[1], t[2], t[3]",
            "nil,a,b,c,nil",
        ),
        // A value kept at t[0] is what comes back.
        (
            "local t = {'a', 'b', [0] = 'z'} local v = table.remove(t, 0) return v, t[0], t[1], t[2]",
            "z,a,b,nil",
        ),
        // -1: t[-1] = t[0], t[0] = t[1], and so on.
        (
            "local t = {'a', 'b'} local v = table.remove(t, -1) return v, t[-1], t[0], t[1], t[2]",
            "nil,nil,a,b,nil",
        ),
        // `tremove` is the same function.
        ("local t = {'a', 'b'} tremove(t, 9) return t[1], t[2]", "a,nil"),
    ]);
}
