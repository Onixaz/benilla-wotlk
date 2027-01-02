//! `table.removemulti(t [, pos [, count]])`, 12340's own table function (`0x851b20`): `count`
//! elements (1 by default) taken out from `pos` (`#t` by default) and returned.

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

/// The removed values come back in order (`0x851ba0`), the rest move down (`0x851bc5`) and the
/// freed slots are cleared (`0x851bf0`); `count` 0 returns nothing and leaves the table alone.
#[test]
fn removemulti_takes_12340s_elements_out() {
    check(&[
        (
            "local t = {'a', 'b', 'c', 'd', 'e'} \
             local x, y = table.removemulti(t, 2, 2) return x, y, #t, t[1], t[2], t[3], t[4]",
            "b,c,3,a,d,e,nil",
        ),
        // The defaults: the last element, one of it.
        ("local t = {'a', 'b', 'c'} local x = table.removemulti(t) return x, #t", "c,2"),
        ("local t = {'a', 'b', 'c'} local x = table.removemulti(t, 1) return x, t[1], t[2], t[3]", "a,b,c,nil"),
        // Everything from the start.
        (
            "local t = {'a', 'b', 'c'} local n = select('#', table.removemulti(t, 1, 3)) \
             return n, t[1], t[2], t[3]",
            "3,nil,nil,nil",
        ),
        (
            "local t = {'a', 'b', 'c'} local x, y = table.removemulti(t, 2, 2) return x, y, #t",
            "b,c,1",
        ),
        // The last two; only the first value is kept in front of another expression.
        ("local t = {'a', 'b', 'c'} return table.removemulti(t, 2, 2), #t", "b,1"),
        ("local t = {'a', 'b', 'c'} return select('#', table.removemulti(t, 2, 0)), #t", "0,3"),
        // An empty table returns nothing, whatever the arguments (`0x851b5d`).
        ("return select('#', table.removemulti({}, 7, -1))", "0"),
        // The position and count are 12340's integer reads: 1.5 is 2.
        ("local t = {'a', 'b', 'c'} return table.removemulti(t, 1.5)", "b"),
    ]);
}

/// A position below 1 or past `#t`, a negative count, or a last element past `#t` raise
/// "parameters out of bounds" (`0x851b63`-`0x851b81`, `0x851c13`).
#[test]
fn removemulti_raises_12340s_out_of_bounds() {
    for args in ["0", "4", "-1", "1, -1", "2, 3", "3, 2", "1, 2^31 - 1"] {
        check(&[(
            &format!(
                "local t = {{'a', 'b', 'c'}} local ok, e = pcall(table.removemulti, t, {args}) \
                 return ok, e, #t"
            ),
            "false,parameters out of bounds,3",
        )]);
    }
}
