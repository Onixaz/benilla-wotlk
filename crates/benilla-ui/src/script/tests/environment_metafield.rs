//! `getfenv` answers an environment's `__environment` metafield in its place, as 12340's does
//! (`0x854413`: `luaL_getmetafield(env, "__environment")` before it returns).

use super::common::script;

/// A function whose environment has a metatable with `__environment` shows that field; one without
/// the field, or with a nil one, shows its environment; the field is read raw, not through
/// `__index`.
#[test]
fn getfenv_takes_12340s_environment_metafield() {
    let s = script();
    assert!(s
        .eval::<bool>(
            "local shown = {} local env = setmetatable({}, {__environment = shown}) \
             local function f() end setfenv(f, env) return getfenv(f) == shown"
        )
        .unwrap());
    assert!(s
        .eval::<bool>(
            "local env = setmetatable({}, {}) local function f() end setfenv(f, env) \
             return getfenv(f) == env"
        )
        .unwrap());
    assert!(s
        .eval::<bool>(
            "local mt = setmetatable({}, {__index = function() return 'x' end}) \
             local env = setmetatable({}, mt) local function f() end setfenv(f, env) \
             return getfenv(f) == env"
        )
        .unwrap());
    // A level reads the same way: level 1 is the caller.
    assert_eq!(
        s.eval::<String>(
            "local env = setmetatable({}, {__environment = 'hidden', __index = _G}) \
             local function f() return getfenv(1) end setfenv(f, env) return f()"
        )
        .unwrap(),
        "hidden"
    );
    // A C function answers the globals, through the same read: a globals metatable without the
    // field changes nothing.
    assert!(s.eval::<bool>("return getfenv(print) == _G").unwrap());
    // With the field on the globals' metatable, a C function's answer is the field too.
    assert_eq!(
        s.eval::<String>(
            "local G = getfenv(0) local old = getmetatable(G) \
             local mt = {__environment = 'globals'} \
             if old then for k, v in pairs(old) do mt[k] = v end mt.__environment = 'globals' end \
             setmetatable(G, mt) local r = getfenv(print) setmetatable(G, old) return r"
        )
        .unwrap(),
        "globals"
    );
}
