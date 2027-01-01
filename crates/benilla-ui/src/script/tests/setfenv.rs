//! `setfenv`'s level is optional in 12340, as `getfenv`'s is: both read it through one
//! `luaL_optint(1, 1)` (`0x85436b`, in the function both call, `0x854340`).

use super::common::script;

/// In `setfenv(nil, t)` a nil level is 1, the caller, so the function that calls it runs on in `t`,
/// where stock 5.1 raises "number expected, got nil". A level that is neither a number nor nil
/// still raises.
#[test]
fn setfenv_takes_12340s_optional_level() {
    let s = script();
    assert_eq!(
        s.eval::<String>(
            "local env = setmetatable({NAME = 'new'}, {__index = _G}) \
             local function f() setfenv(nil, env) return NAME end \
             NAME = 'old' local r = f() NAME = nil return r"
        )
        .unwrap(),
        "new"
    );
    // getfenv's nil level is the same caller.
    assert!(s
        .eval::<bool>(
            "local env = setmetatable({}, {__index = _G}) \
             local function f() setfenv(nil, env) return getfenv(nil) == env end return f()"
        )
        .unwrap());
    // The message follows the calling line's position, as `luaL_error` puts it.
    let e = s
        .eval::<String>("return select(2, pcall(function() setfenv('x', {}) end))")
        .unwrap();
    assert!(
        e.ends_with("bad argument #1 to 'setfenv' (number expected, got string)"),
        "{e}"
    );
}
