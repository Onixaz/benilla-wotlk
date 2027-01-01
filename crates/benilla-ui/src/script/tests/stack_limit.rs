//! The Lua stack's limit for a C function: 12340's `lua_checkstack` (`0x84dab0`) refuses when the
//! function's slots and the ones asked for pass 2048 (Lua 5.1.1's `LUAI_MAXCSTACK`), and each
//! caller answers that in its own way.

use super::common::script;

/// The error a chunk named `@Caller.lua` raises.
fn error(s: &crate::script::UiScript, chunk: &str) -> String {
    let err = s
        .run_chunk_named(chunk.as_bytes(), "@Caller.lua")
        .unwrap_err();
    crate::script::lua_message(&err)
}

/// The library's callers refuse at 2048 slots, their arguments counted: `unpack`'s table and 2047
/// values fit, 2048 do not (`0x8548bb`); `string.byte`'s three arguments and 2045 values fit
/// (`luaL_checkstack`, `0x84f2cc`).
#[test]
fn library_calls_stop_at_12340s_stack_limit() {
    let s = script();
    s.run("U = {} for i = 1, 2047 do U[i] = i end S = string.rep('x', 2048)")
        .unwrap();
    assert_eq!(
        s.eval::<i64>("return select('#', unpack(U))").unwrap(),
        2047
    );
    // With its range given, the two bounds are slots too.
    assert_eq!(
        error(&s, "unpack(U, 1, 2046)"),
        "Caller.lua:1: stack overflow (table too big to unpack)"
    );
    assert_eq!(
        s.eval::<i64>("return select('#', unpack(U, 1, 2045))")
            .unwrap(),
        2045
    );
    assert_eq!(
        error(&s, "local t = {} for i = 1, 2048 do t[i] = i end unpack(t)"),
        "Caller.lua:1: stack overflow (table too big to unpack)"
    );
    assert_eq!(
        s.eval::<i64>("return select('#', string.byte(S, 1, 2045))")
            .unwrap(),
        2045
    );
    assert_eq!(
        error(&s, "string.byte(S, 1, 2046)"),
        "Caller.lua:1: stack overflow (string slice too long)"
    );
    // `coroutine.resume` (`0x854c05`): the coroutine's function and 2047 arguments fit. Defined
    // under the caller's name, so that the error's position is `Caller.lua:1` at any level.
    s.run_chunk_named(
        b"function Resume(n) \
            local co = coroutine.create(function(...) return select('#', ...) end) \
            local function call(k, ...) \
              if k == 0 then return coroutine.resume(co, ...) end \
              return call(k - 1, k, ...) \
            end \
            return call(n) \
          end",
        "@Caller.lua",
    )
    .unwrap();
    assert_eq!(
        s.eval::<(bool, i64)>("return Resume(2047)").unwrap(),
        (true, 2047)
    );
    assert_eq!(
        error(&s, "Resume(2048)"),
        "Caller.lua:1: too many arguments to resume"
    );
}

/// `coroutine.resume` checks the coroutine's results alone (`0x854c84`, `lua_checkstack(L, nres)`):
/// over its own slot for the coroutine 2047 results fit and 2048 raise; `coroutine.wrap` keeps no
/// slot, so 2048 fit and 2049 raise.
#[test]
fn coroutine_results_stop_at_12340s_stack_limit() {
    let s = script();
    s.run_chunk_named(
        b"local function gen(k, ...) \
            if k == 0 then return ... end \
            return gen(k - 1, k, ...) \
          end \
          local function count(ok, ...) return ok, select('#', ...) end \
          function Results(n) \
            return count(coroutine.resume(coroutine.create(function() return gen(n) end))) \
          end \
          function Wrapped(n) \
            return select('#', coroutine.wrap(function() return gen(n) end)()) \
          end",
        "@Caller.lua",
    )
    .unwrap();
    assert_eq!(
        s.eval::<(bool, i64)>("return Results(2047)").unwrap(),
        (true, 2047)
    );
    assert_eq!(
        error(&s, "Results(2048)"),
        "Caller.lua:1: too many results to resume"
    );
    assert_eq!(s.eval::<i64>("return Wrapped(2048)").unwrap(), 2048);
    assert_eq!(
        error(&s, "Wrapped(2049)"),
        "Caller.lua:1: too many results to resume"
    );
}

/// Each list getter checks its count with its arguments below (`0x4a2566`, `0x4a1f75`,
/// `0x49e2ca`, `0x4a7b60`, `0x4a7a11`, `0x81bed6`): 2047 items fit under the object, 2048 raise
/// its own `Stack overflow`, at the calling line, naming the object or `<unnamed>`.
#[test]
fn list_getters_raise_12340s_stack_overflow() {
    let s = script();
    s.run(
        r#"
        Big = CreateFrame("Frame", "BigFrame")
        for i = 1, 2047 do CreateFrame("Frame", nil, Big) end
        Tex = CreateFrame("Frame")
        for i = 1, 2047 do Tex:CreateTexture() end
        Anim = CreateFrame("Frame", "AnimFrame")
        for i = 1, 2047 do Anim:CreateAnimationGroup() end
        Group = CreateFrame("Frame"):CreateAnimationGroup("BigGroup")
        for i = 1, 2047 do Group:CreateAnimation("Alpha") end
        Path = CreateFrame("Frame"):CreateAnimationGroup():CreateAnimation("Path")
        for i = 1, 2047 do Path:CreateControlPoint() end
        for i = 1, 2047 do CreateFrame("Frame"):RegisterEvent("TRAINER_CLOSED") end
        "#,
    )
    .unwrap();
    for call in [
        "Big:GetChildren()",
        "Tex:GetRegions()",
        "Anim:GetAnimationGroups()",
        "Group:GetAnimations()",
        "Path:GetControlPoints()",
        "GetFramesRegisteredForEvent('TRAINER_CLOSED')",
    ] {
        let n = s
            .eval::<i64>(&format!("return select('#', {call})"))
            .unwrap();
        assert_eq!(n, 2047, "{call}");
    }
    s.run(
        r#"
        CreateFrame("Frame", nil, Big)
        Tex:CreateTexture()
        Anim:CreateAnimationGroup()
        Group:CreateAnimation("Alpha")
        Path:CreateControlPoint()
        CreateFrame("Frame"):RegisterEvent("TRAINER_CLOSED")
        "#,
    )
    .unwrap();
    for (call, want) in [
        (
            "Big:GetChildren()",
            "BigFrame:GetChildren(): Stack overflow",
        ),
        ("Tex:GetRegions()", "<unnamed>:GetRegions(): Stack overflow"),
        (
            "Anim:GetAnimationGroups()",
            "AnimFrame:GetAnimationGroups(): Stack overflow",
        ),
        (
            "Group:GetAnimations()",
            "BigGroup:GetAnimations(): Stack overflow",
        ),
        (
            "Path:GetControlPoints()",
            "<unnamed>:GetControlPoints(): Stack overflow",
        ),
        (
            "GetFramesRegisteredForEvent('TRAINER_CLOSED')",
            "GetFramesRegisteredForEvent(TRAINER_CLOSED): Stack overflow",
        ),
    ] {
        assert_eq!(error(&s, call), format!("Caller.lua:1: {want}"), "{call}");
    }
    // A second argument is a slot too: 2047 children and two arguments pass 2048.
    s.run("Small = CreateFrame('Frame') for i = 1, 2047 do CreateFrame('Frame', nil, Small) end")
        .unwrap();
    assert_eq!(
        s.eval::<i64>("return select('#', Small:GetChildren())")
            .unwrap(),
        2047
    );
    assert_eq!(
        error(&s, "Small:GetChildren(1)"),
        "Caller.lua:1: <unnamed>:GetChildren(): Stack overflow"
    );
}

/// `strsplit` checks `k + 1` slots over its `k` pieces (`0x816ab9`, `0x816b05`), so 1024 pieces
/// fit and the 1025th raises; `strjoin` checks 2 x pieces over its arguments (`0x816bc5`), so 682
/// pieces fit and 683 raise, unless its separator is empty.
#[test]
fn strsplit_and_strjoin_stop_at_12340s_checks() {
    let s = script();
    s.run("T682, T683 = {}, {} for i = 1, 683 do T683[i] = 'x' end for i = 1, 682 do T682[i] = 'x' end")
        .unwrap();
    assert_eq!(
        s.eval::<i64>("return select('#', strsplit(',', string.rep(',', 1023)))")
            .unwrap(),
        1024
    );
    assert_eq!(
        error(&s, "strsplit(',', string.rep(',', 1024))"),
        "Caller.lua:1: strsplit(): Stack overflow"
    );
    assert_eq!(
        s.eval::<i64>("return select('#', strsplit(',', string.rep(',', 5000), 1024))")
            .unwrap(),
        1024
    );
    assert_eq!(
        s.eval::<i64>("return #strjoin(',', unpack(T682))").unwrap(),
        682 * 2 - 1
    );
    assert_eq!(
        error(&s, "strjoin(',', unpack(T683))"),
        "Caller.lua:1: strjoin(): Stack overflow"
    );
    assert_eq!(
        s.eval::<i64>("return #strjoin('', unpack(T683))").unwrap(),
        683
    );
}
