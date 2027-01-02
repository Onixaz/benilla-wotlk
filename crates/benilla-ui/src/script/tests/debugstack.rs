//! `debugstack`'s numbers as 12340 reads them (`0x8178f0`): each only while the first argument left
//! is a number or a numeric string, as the low 32 bits of its truncation, and the walk's levels in
//! 32-bit arithmetic.

use super::common::script;
use crate::script::stdlib::{focus_unit, protected_call, update_fire};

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

/// Benilla runs script handlers, secure chunks, `OnUpdate` and the world frame's unit lookup
/// through its own `xpcall` wrappers, which 12340 has none of: 12340's `lua_pcall` calls the
/// handler (`0x81a176`), the chunk (`0x8192cd`) or the lookup (`0x4fa1e5`) straight from C. So
/// `debugstack` inside one the host fires ends at the handler's or chunk's own frame, with
/// neither the wrapper's `xpcall` nor the lost thunk's tail call. A handler called from C has no
/// name, and one that tail-calls on keeps that one tail call.
#[test]
fn debugstack_ends_at_the_handler_as_in_12340() {
    let mut s = script();
    s.set_screen_size(1024.0, 768.0);
    s.run_chunk_named(
        b"F = CreateFrame('Frame') F:RegisterEvent('SYNC_ERR_PROBE') \
          F:SetScript('OnEvent', function(self, event) EVENT_STACK = debugstack(1) end) \
          G = CreateFrame('Frame') G:RegisterEvent('SYNC_TAIL_PROBE') \
          G:SetScript('OnEvent', function(self, event) return TAIL_AGAIN(self, event) end) \
          function TAIL_AGAIN(self, event) AGAIN_STACK = debugstack(1) end \
          function UPDATE_PROBE(self, elapsed) UPDATE_STACK = debugstack(1) end \
          function SecureButton_GetModifiedUnit(frame, button) FOCUS_STACK = debugstack(1) end",
        "@Probe.lua",
    )
    .unwrap();
    s.fire_event("SYNC_ERR_PROBE", vec![]);
    s.fire_event("SYNC_TAIL_PROBE", vec![]);
    s.execute_secure("SECURE_STACK = debugstack(1)");
    // `OnUpdate`'s fire and the world frame's unit lookup, called as the host calls them.
    let probe: mlua::Function = s.lua.globals().get("UPDATE_PROBE").unwrap();
    let frame = s.lua.create_table().unwrap();
    let fire = update_fire(&s.lua).unwrap();
    let (ok, _): (bool, mlua::Value) = fire.call((probe, frame.clone(), 0.5)).unwrap();
    assert!(ok);
    let focus = focus_unit(&s.lua).unwrap();
    let _: Option<String> = focus.call((frame, "LeftButton")).unwrap();
    let stack = |global: &str| -> String { s.eval(&format!("return {global}")).unwrap() };
    let handler = "Probe.lua:1: in function <Probe.lua:1>\n";
    assert_eq!(stack("EVENT_STACK"), handler);
    assert_eq!(
        stack("AGAIN_STACK"),
        "Probe.lua:1: in function <Probe.lua:1>\n(tail call): ?\n"
    );
    assert_eq!(stack("UPDATE_STACK"), handler);
    assert_eq!(stack("FOCUS_STACK"), handler);
    assert_eq!(stack("SECURE_STACK"), "[string \"?\"]:1: in main chunk\n");
}

/// A slash command the host dispatches itself runs its handler through the same wrapper, which
/// `debugstack` leaves out. This is Benilla's own dispatch, with no 12340 counterpart: 12340
/// dispatches `SlashCmdList` in Lua, from the chat edit box, so its stack goes on into that code.
/// The bare script has no `ChatFrame.lua`, so the test declares `SlashCmdList` itself.
#[test]
fn debugstack_in_a_host_dispatched_slash_command_hides_the_wrapper() {
    let mut s = script();
    s.run_chunk_named(
        b"SlashCmdList = {} SLASH_STACKPROBE1 = '/stackprobe' \
          SlashCmdList['STACKPROBE'] = function(msg) SLASH_STACK = debugstack(1) end",
        "@Probe.lua",
    )
    .unwrap();
    assert!(s.run_slash_command("stackprobe", "x"));
    assert_eq!(
        s.eval::<String>("return SLASH_STACK").unwrap(),
        "Probe.lua:1: in function <Probe.lua:1>\n"
    );
}

/// A chunk run with no arguments (`RunScript`, a secure chunk) is called by the wrapper's
/// `xpcall` itself, with no thunk between: a tail call of the chunk's own (`return F()`) is a real
/// level, and 12340 prints it at the end as `(tail call): ?`.
#[test]
fn debugstack_keeps_a_chunks_own_tail_call_as_in_12340() {
    let s = script();
    s.execute_secure("function TAIL_PROBE() TAIL_STACK = debugstack(1) end return TAIL_PROBE()");
    assert_eq!(
        s.eval::<String>("return TAIL_STACK").unwrap(),
        "[string \"?\"]:1: in function <[string \"?\"]:1>\n(tail call): ?\n"
    );
}

/// A handler that is a C function is a real frame in 12340, printed `[C]: ?` (called from C, it
/// has no name), with the Lua it calls back above it. Under Benilla's wrappers the thunk that
/// calls it stays a frame, and the walk stops there with the C frame kept: on the script
/// handlers' path, `OnUpdate`'s and the world frame's unit lookup.
#[test]
fn debugstack_keeps_a_c_handlers_frame_as_in_12340() {
    let s = script();
    s.run_chunk_named(
        b"function C_PROBE() C_STACK = debugstack(1) end",
        "@CProbe.lua",
    )
    .unwrap();
    let pcall: mlua::Function = s.lua.globals().get("pcall").unwrap();
    let probe: mlua::Function = s.lua.globals().get("C_PROBE").unwrap();
    let expected = "CProbe.lua:1: in function <CProbe.lua:1>\n[C]: ?\n";
    let stack = || -> String { s.eval("local t = C_STACK C_STACK = nil return t").unwrap() };
    let args = mlua::MultiValue::from_iter([mlua::Value::Function(probe.clone())]);
    protected_call(&s.lua, &pcall, args).unwrap();
    assert_eq!(stack(), expected, "script handler");
    let fire = update_fire(&s.lua).unwrap();
    let (ok, _): (bool, mlua::Value) = fire.call((pcall.clone(), probe.clone(), 0.5)).unwrap();
    assert!(ok);
    assert_eq!(stack(), expected, "OnUpdate");
    s.lua
        .globals()
        .set("SecureButton_GetModifiedUnit", pcall)
        .unwrap();
    let focus = focus_unit(&s.lua).unwrap();
    let _: Option<String> = focus.call((probe, mlua::Value::Nil)).unwrap();
    assert_eq!(stack(), expected, "unit lookup");
}

/// `RunScript` called from Lua: Benilla's walk still stops at its wrapper, so the stack ends at
/// the chunk RunScript ran. This is Benilla's ending, not 12340's, which goes on to RunScript's C
/// frame and the chunk that called it.
#[test]
fn debugstack_under_runscript_ends_at_benillas_wrapper() {
    let s = script();
    s.run("RunScript('RUN_STACK = debugstack(1)')").unwrap();
    let stack: String = s.eval("return RUN_STACK").unwrap();
    assert_eq!(
        stack.lines().last().unwrap_or_default(),
        "[string \"RUN_STACK = debugstack(1)\"]:1: in main chunk"
    );
}
