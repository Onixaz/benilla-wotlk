//! The sandbox and the 1.12 stdlib layer on top of stock Lua 5.1.
//!
//! - [`sandbox`]: no filesystem, OS or native reach (`io`, `os`, `package`, `require`, `dofile`,
//!   `loadfile`, `load`, `module` and `debug` removed), the reference's `debugstack`, and a
//!   text-only `loadstring`.
//! - [`install`]: the 1.12 bare globals (string, table and math aliases, the `debug*` family, the
//!   error-handler pair), `time` and `date`, and a `string.format` that accepts positional `%N$`
//!   specs as the 1.12 client's does, rewriting them into a sequential format. Mixing positional
//!   and sequential specs raises, as in the reference, whose single argument cursor a positional
//!   spec desyncs.

use mlua::{Lua, Value, Variadic};

/// An mlua error's bare Lua message, what `error` raised and `loadstring` returns: without the
/// `syntax error: ` or `runtime error: ` word mlua's `Display` adds and the traceback mlua and our
/// `xpcall` handler append, none of which the reference's error handler (`0x819730`) ever gets.
pub fn lua_message(e: &mlua::Error) -> String {
    match e {
        mlua::Error::SyntaxError { message, .. } => message.clone(),
        mlua::Error::RuntimeError(m) => match m.split_once("\nstack traceback:") {
            Some((bare, _)) => bare.to_string(),
            None => m.clone(),
        },
        mlua::Error::CallbackError { cause, .. } => lua_message(cause),
        other => other.to_string(),
    }
}

/// Sandbox the VM: no filesystem, OS or native reach, the reference's `debugstack`, and text-only
/// chunk loading.
pub(super) fn sandbox(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();

    // Set to nil explicitly, whatever mlua's safe stdlib already leaves out. `newproxy` stays: it
    // is in 3.3.5a's `_G`, and `RestrictedFrames.lua:67` calls it at file scope.
    for name in [
        "io", "os", "package", "require", "dofile", "loadfile", "load", "module", "debug",
    ] {
        g.set(name, Value::Nil)?;
    }

    // debugstack([start [, count1 [, count2]]]): the reference's traceback, frames only, in Lua
    // 5.0's wording. There is no `stack traceback:` header and line 1 is the caller's frame:
    // `AceDB-2.0.lua:742` skips one line to read its caller's addon folder, and `AceLibrary.lua:70`
    // reads line 1 as a frame. `AceLibrary.lua:139` needs 5.0's ``in function `name'`` quoting,
    // not later Luas' `'name'`. `start` defaults to 1, the caller; `count1`/`count2` are 5.0's
    // `LEVELS1`/`LEVELS2`, which `FuBarPlugin-2.0.lua:752` relies on with `debugstack(6, 1, 0)`.
    // Each is read only while the first argument left is a number or a numeric string
    // (`lua_isnumber`, then `lua_remove`), as the low 32 bits of its truncation (`0x817967`,
    // `0x8179a4`, `0x8179e4`).
    g.set(
        "debugstack",
        lua.create_function(|lua, args: Variadic<Value>| {
            let mut numbers = args
                .iter()
                .map_while(|v| super::binding_abi::number_of(lua, v).ok().flatten())
                .take(3)
                .map(super::binding_abi::chop);
            let start = numbers.next().unwrap_or(1);
            let count1 = numbers.next().unwrap_or(12);
            let count2 = numbers.next().unwrap_or(10);
            Ok(traceback_frames(
                lua,
                start,
                count1,
                count2,
                FrameNames::Debugstack,
            ))
        })?,
    )?;

    // Text-only `loadstring`: a binary chunk is rejected. The BOM strip and `#`-line skip apply,
    // as in the reference they live inside `luaL_loadbuffer`/`luaX_setinput`.
    let loadstring = lua.create_function(
        |lua, (src, chunkname): (mlua::String, Option<mlua::String>)| {
            let raw = src.as_bytes();
            let bytes = crate::source::chunk(&raw).to_vec();
            // The chunk name is the caller's string verbatim, defaulting to the source itself
            // (`luaB_loadstring`), which `luaO_chunkid` renders as `[string "…"]`. It comes from
            // the raw bytes: `luaL_loadbuffer` strips a BOM only after `luaB_loadstring` took the
            // name.
            let name = match &chunkname {
                Some(n) => String::from_utf8_lossy(&n.as_bytes()).into_owned(),
                None => String::from_utf8_lossy(&raw).into_owned(),
            };
            let chunk = lua
                .load(bytes)
                .set_name(name)
                .set_mode(mlua::ChunkMode::Text);
            match chunk.into_function() {
                Ok(f) => Ok((Value::Function(f), Value::Nil)),
                // The failure leg returns nil and Lua's own message, unprefixed.
                Err(e) => Ok((
                    Value::Nil,
                    Value::String(lua.create_string(lua_message(&e))?),
                )),
            }
        },
    )?;
    g.set("loadstring", loadstring)?;

    // Captured before any interface file runs, so an addon's own `xpcall` never stands in. 5.1's
    // `xpcall` passes no arguments, so a call with some closes over them.
    let handler = lua.create_function(error_with_traceback)?;
    let pcall: mlua::Function = lua
        .load(
            "local xpcall, select, unpack, handler = xpcall, select, unpack, ...
             return function(f, ...)
                 local n = select('#', ...)
                 if n == 0 then return xpcall(f, handler) end
                 local args = { ... }
                 return xpcall(function() return f(unpack(args, 1, n)) end, handler)
             end",
        )
        .set_name(PCALL_CHUNK)
        .call(handler.clone())?;
    lua.set_named_registry_value(REG_HANDLER_PCALL, pcall)?;
    // The world frame's call of the stock unit lookup on its mouse focus (`0x4fa19b`-`0x4fa201`):
    // the global read raw, called under the error handler, its answer taken as a string
    // (`0x4fa1f5`) off a run that stayed secure (`0x4fa201`).
    let secure = lua.create_function(|_, ()| Ok(super::taint::running() == 0))?;
    let focus_unit: mlua::Function = lua
        .load(
            "local xpcall, rawget, type, tostring, G, handler, secure = xpcall, rawget, type, tostring, _G, ...
             local cf, cb, unit, clean
             local function thunk()
                 unit = rawget(G, 'SecureButton_GetModifiedUnit')(cf, cb)
                 clean = secure()
             end
             return function(frame, button)
                 local pf, pb = cf, cb
                 cf, cb, unit, clean = frame, button, nil, nil
                 local ok = xpcall(thunk, handler)
                 cf, cb = pf, pb
                 local t = type(unit)
                 if ok and clean and (t == 'string' or t == 'number') then return tostring(unit) end
             end",
        )
        .set_name(PCALL_CHUNK)
        .call((handler.clone(), secure))?;
    lua.set_named_registry_value(REG_FOCUS_UNIT, focus_unit)?;
    // The base `pcall`, captured with it, for the error handler's own call.
    let raw: mlua::Function = lua.globals().get("pcall")?;
    lua.set_named_registry_value(REG_RAW_PCALL, raw)?;
    // The `OnUpdate` sweep's whole fire in one call: `this` and `arg1` (elapsed, `0x490770`) set
    // and `this`/`event`/`arg1` restored, the handler run under the same message handler through a reused thunk, so a frame's update
    // allocates nothing. The thunk's upvalues are saved around the call, so a nested fire holds.
    let update: mlua::Function = lua
        .load(
            "local xpcall, handler = xpcall, ...
             local cf, cs, ce
             local function thunk() return cf(cs, ce) end
             return function(f, self, elapsed)
                 local pf, ps, pe = cf, cs, ce
                 cf, cs, ce = f, self, elapsed
                 local saved_this, saved_event, saved_arg1 = this, event, arg1
                 this, arg1 = self, elapsed
                 local ok, err = xpcall(thunk, handler)
                 this, event, arg1 = saved_this, saved_event, saved_arg1
                 cf, cs, ce = pf, ps, pe
                 return ok, err
             end",
        )
        .set_name(PCALL_CHUNK)
        .call(handler)?;
    lua.set_named_registry_value(REG_UPDATE_FIRE, update)?;

    Ok(())
}

/// The registry slot of [`protected_call`]'s `xpcall` wrapper.
const REG_HANDLER_PCALL: &str = "benilla.handler_pcall";

/// The registry slot of the world frame's unit lookup on its mouse focus ([`focus_unit`]).
const REG_FOCUS_UNIT: &str = "benilla.focus_unit";

/// `lookup(frame, button) -> token or nil`: the stock `SecureButton_GetModifiedUnit` called for
/// the world frame's layer update (`0x4fa1e5`).
pub(super) fn focus_unit(lua: &Lua) -> mlua::Result<mlua::Function> {
    lua.named_registry_value(REG_FOCUS_UNIT)
}

/// The registry slot of the base `pcall`, which [`invoke_error_handler`] calls the handler through.
const REG_RAW_PCALL: &str = "benilla.raw_pcall";

/// The registry slot of the `OnUpdate` sweep's fire ([`update_fire`]).
const REG_UPDATE_FIRE: &str = "benilla.update_fire";

/// `fire(handler, self, elapsed) -> (ok, err)`: an `OnUpdate` call with `this` and `arg1` set and
/// restored.
pub(super) fn update_fire(lua: &Lua) -> mlua::Result<mlua::Function> {
    lua.named_registry_value(REG_UPDATE_FIRE)
}

/// The wrapper's chunk name; its frames, and the `xpcall` between them, end a handler's traceback.
const PCALL_CHUNK: &str = "=handler_pcall";

/// The wrappers' `xpcall` lines in [`PCALL_CHUNK`] (which all three share), as `(line the function
/// starts on, line it runs)`. At [`XPCALL_DIRECT`] the wrapper's `xpcall` calls the handler or
/// chunk itself: `handler_pcall` with no arguments (`RunScript`, secure chunks), so a
/// `(tail call)` above that `xpcall` is the chunk's own. At [`XPCALL_THUNK`] it calls a thunk that
/// tail-calls the handler (`handler_pcall` with arguments, `update_fire`), so the thunk is lost
/// and one `(tail call)` level stands above the `xpcall` in its place. `focus_unit`'s thunk calls
/// the lookup without a tail call and stays a frame, so the walk reaches it first.
const XPCALL_DIRECT: [(usize, usize); 1] = [(2, 4)];
const XPCALL_THUNK: [(usize, usize); 2] = [(2, 6), (4, 9)];

/// What the walk needs to know of a frame besides its text.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    C,
    TailCall,
    Lua,
    /// A frame of the wrappers ([`PCALL_CHUNK`]), and where in them it stands.
    Wrapper(WrapperAt),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WrapperAt {
    /// At its `xpcall` of the handler itself ([`XPCALL_DIRECT`]).
    Xpcall,
    /// At its `xpcall` of a thunk that tail-calls the handler ([`XPCALL_THUNK`]).
    XpcallOfThunk,
    /// Anywhere else: a thunk that stays a frame.
    Elsewhere,
}

/// A frame's text and kind, from one read of each field (`lua_getinfo` `S`, `l` and `n`).
fn described(d: &mlua::Debug, names_by: FrameNames) -> (String, FrameKind) {
    let src = d.source();
    let current_line = d.current_line();
    let text = traceback_frame(&src, &d.names(), current_line, names_by);
    (text, frame_kind(&src, current_line))
}

fn frame_kind(src: &mlua::DebugSource, current_line: Option<usize>) -> FrameKind {
    if src.source.as_deref() == Some(PCALL_CHUNK) {
        let at = (src.line_defined.unwrap_or(0), current_line.unwrap_or(0));
        return FrameKind::Wrapper(if XPCALL_DIRECT.contains(&at) {
            WrapperAt::Xpcall
        } else if XPCALL_THUNK.contains(&at) {
            WrapperAt::XpcallOfThunk
        } else {
            WrapperAt::Elsewhere
        });
    }
    match src.what {
        "C" => FrameKind::C,
        "tail" => FrameKind::TailCall,
        _ => FrameKind::Lua,
    }
}

/// The chunk name of the base library functions written in Lua, C functions in the reference.
const STDLIB_CHUNK: &str = "=[benilla wow stdlib]";

/// The chunks Benilla loads in Lua to stand in for the reference's C code: the script handlers'
/// protected call, the base library additions, `securecall` and the hook wrappers, autocomplete.
const HOST_CHUNKS: [&str; 5] = [
    PCALL_CHUNK,
    STDLIB_CHUNK,
    super::secure_call::SECURECALL_CHUNK,
    super::secure_call::HOOK_CHUNK,
    super::autocomplete::CHUNK,
];

/// Whether the function running at stack `level` is C to the reference: a C function, or one of
/// Benilla's own Lua stand-ins for its C code ([`HOST_CHUNKS`]). `false` past the stack's top.
pub(crate) fn runs_as_c(lua: &Lua, level: usize) -> bool {
    lua.inspect_stack(level, |d| {
        let src = d.source();
        src.what == "C" || src.source.is_some_and(|s| HOST_CHUNKS.contains(&&*s))
    })
    .unwrap_or(false)
}

/// Call a script handler protected, its error carrying a traceback as `Function::call`'s does.
/// mlua's own handler names each frame by searching `_G` for the function (5.3's
/// `pushglobalfuncname`), which stock 5.1 never does; under FrameXML's tens of thousands of
/// globals that search costs milliseconds per error.
pub(super) fn protected_call(
    lua: &Lua,
    f: &mlua::Function,
    args: mlua::MultiValue,
) -> mlua::Result<()> {
    let pcall = handler_pcall(lua)?;
    let call: mlua::MultiValue = std::iter::once(Value::Function(f.clone()))
        .chain(args)
        .collect();
    pcall_outcome(pcall.call(call)?)
}

/// [`protected_call`]'s `xpcall` wrapper, for a caller firing many handlers in one sweep.
pub(super) fn handler_pcall(lua: &Lua) -> mlua::Result<mlua::Function> {
    lua.named_registry_value(REG_HANDLER_PCALL)
}

/// The wrapper's `(ok, err)` as [`protected_call`]'s outcome.
pub(super) fn pcall_outcome((ok, err): (bool, Value)) -> mlua::Result<()> {
    if ok {
        return Ok(());
    }
    Err(match err {
        Value::Error(e) => *e,
        Value::String(s) => mlua::Error::RuntimeError(s.to_string_lossy()),
        other => mlua::Error::RuntimeError(
            other
                .to_string()
                .unwrap_or_else(|_| "<unprintable error>".into()),
        ),
    })
}

/// The `xpcall` message handler: the stack as stock 5.1's traceback walks it, from the frame that
/// raised (level 1, the handler being level 0), call-site names only, down to the handler. Calls
/// the registered `seterrorhandler` callback synchronously while the raising stack is still live
/// (`0x819730`), so `debugstack` and `debuglocals` inside it see the failing frame.
fn error_with_traceback(lua: &Lua, e: Value) -> mlua::Result<Value> {
    let frames = traceback_frames(lua, 1, 12, 10, FrameNames::Stock);
    let frames: Vec<&str> = frames.lines().collect();
    let traceback = format!("stack traceback:\n\t{}", frames.join("\n\t"));
    let bare = match &e {
        Value::Error(cause) => lua_message(cause),
        Value::String(s) => s.to_string_lossy(),
        // `0x819730` checks `lua_isstring` (true for strings and numbers) before substituting
        // `"UNKNOWN ERROR"`.
        Value::Integer(_) | Value::Number(_) => lua
            .coerce_string(e.clone())
            .ok()
            .flatten()
            .map(|s| s.to_string_lossy())
            .unwrap_or_else(|| "UNKNOWN ERROR".into()),
        _ => "UNKNOWN ERROR".into(),
    };
    invoke_error_handler(lua, &bare);
    Ok(match e {
        Value::Error(cause) => {
            // mlua's own field type: `CallbackError::cause` is an `Arc<Error>`.
            #[allow(clippy::arc_with_non_send_sync)]
            let cause = std::sync::Arc::new(*cause);
            Value::Error(Box::new(mlua::Error::CallbackError { traceback, cause }))
        }
        Value::String(s) => {
            Value::String(lua.create_string(format!("{}\n{traceback}", s.to_string_lossy()))?)
        }
        other => other,
    })
}

/// Invoke the `seterrorhandler` callback (`0x819730`) with `bare`, gating `debuglocals`
/// (`0x819a60`) around the call. A raising handler is handed its own bare error up to
/// [`super::ERROR_HANDLER_NESTING`] total nested calls (`0x850830`), without recording the
/// handler's own faults on the host channel.
pub(super) fn invoke_error_handler(lua: &Lua, bare: &str) {
    let Some(handler) = error_handler(lua) else {
        return;
    };
    let mut depth = lua
        .named_registry_value::<usize>(REG_ERROR_HANDLER_DEPTH)
        .unwrap_or(0);
    if depth >= super::ERROR_HANDLER_NESTING {
        return;
    }
    let initial_depth = depth;
    let Ok(pcall) = lua.named_registry_value::<mlua::Function>(REG_RAW_PCALL) else {
        return;
    };
    let Ok(mut arg) = lua.create_string(bare) else {
        return;
    };
    while depth < super::ERROR_HANDLER_NESTING {
        depth += 1;
        let _ = lua.set_named_registry_value(REG_ERROR_HANDLER_DEPTH, depth);
        // Through the base `pcall`, no message handler: a raising handler hands back its bare
        // error, where `Function::call`'s handler would walk the whole stack and search `_G` for
        // every frame's name, a cost that grows with each nesting.
        let next = match pcall.call::<(bool, Value)>((handler.clone(), arg)) {
            Ok((true, _)) => break,
            Ok((false, Value::String(s))) => s,
            // `0x819730` hands on a number as its string and anything else as `"UNKNOWN ERROR"`.
            Ok((false, v @ (Value::Integer(_) | Value::Number(_)))) => {
                match lua.coerce_string(v).ok().flatten() {
                    Some(s) => s,
                    None => break,
                }
            }
            Ok((false, Value::Error(e))) => match lua.create_string(lua_message(&e)) {
                Ok(s) => s,
                Err(_) => break,
            },
            Ok((false, _)) => match lua.create_string("UNKNOWN ERROR") {
                Ok(s) => s,
                Err(_) => break,
            },
            Err(_) => break,
        };
        arg = next;
    }
    let _ = lua.set_named_registry_value(REG_ERROR_HANDLER_DEPTH, initial_depth);
}

/// Install the stdlib layer: the bare globals, `time`/`date` and the positional `format`.
pub(super) fn install(lua: &Lua) -> mlua::Result<()> {
    install_error_handler(lua)?;
    install_debuglocals(lua)?;
    install_time(lua)?;
    install_profile(lua)?;
    install_extras(lua)?;
    lua.load(WOW_STDLIB)
        .set_name(STDLIB_CHUNK)
        .set_mode(mlua::ChunkMode::Text)
        .exec()?;
    install_format(lua)?;
    Ok(())
}

/// `debugprofilestart`/`debugprofilestop` (`0x817350`/`0x817370`), the two real `debug*` verbs (on
/// the OS cycle clock): start latches, stop answers the milliseconds since. Ours read the
/// `GetTime()` clock ([`super::clock::now`]), the monotonic session seconds the tick advances, as
/// benilla has no cycle counter; read in Rust, so an addon that replaces the `GetTime` global
/// cannot bend it.
fn install_profile(lua: &Lua) -> mlua::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    let start = std::sync::Arc::new(AtomicU64::new(0f64.to_bits()));
    let g = lua.globals();
    let latch = start.clone();
    g.set(
        "debugprofilestart",
        lua.create_function(move |lua, ()| {
            latch.store(super::clock::now(lua).to_bits(), Ordering::Relaxed);
            Ok(())
        })?,
    )?;
    g.set(
        "debugprofilestop",
        lua.create_function(move |lua, ()| {
            let since = f64::from_bits(start.load(Ordering::Relaxed));
            Ok((super::clock::now(lua) - since) * 1000.0)
        })?,
    )?;
    Ok(())
}

/// The handler `seterrorhandler` holds, `None` until one is given.
pub(super) fn error_handler(lua: &Lua) -> Option<mlua::Function> {
    lua.named_registry_value::<Option<mlua::Function>>(super::REG_ERRORHANDLER)
        .ok()
        .flatten()
}

/// `seterrorhandler(f)` / `geterrorhandler()`, engine globals in 1.12 over one registry reference.
/// It starts at -1, so `geterrorhandler()` answers nil until something is set; in the running
/// client FrameXML sets `_ERRORMESSAGE` first (`BasicControls.xml:16`), so every addon finds that.
/// `seterrorhandler` takes a function alone and raises its `Usage:` on anything else, nil included,
/// so the slot can never be cleared.
fn install_error_handler(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    g.set(
        "seterrorhandler",
        lua.create_function(|lua, f: Value| match f {
            Value::Function(f) => lua.set_named_registry_value(super::REG_ERRORHANDLER, f),
            _ => Err(mlua::Error::RuntimeError(
                "Usage: seterrorhandler(errfunc)".into(),
            )),
        })?,
    )?;
    g.set(
        "geterrorhandler",
        lua.create_function(|lua, ()| Ok(error_handler(lua)))?,
    )?;
    Ok(())
}

/// The registry depth counter the script error dispatch (`0x819730`) holds around its call of the
/// handler (`[0xd3f79c]`): non-zero while inside the handler, gating `debuglocals` (`0x819a60`)
/// and bounding re-entry at [`super::ERROR_HANDLER_NESTING`].
const REG_ERROR_HANDLER_DEPTH: &str = "benilla.error_handler_depth";

/// `debuglocals([level])` (`0x819a60`): nothing outside the handler dispatch. Inside it, one string
/// of the frame `level` up's locals, then its function's upvalues, packed by
/// [`pack_variable`] into at most 4 KiB; `""` when there is no such frame. A level below 1 is 1,
/// the caller.
fn install_debuglocals(lua: &Lua) -> mlua::Result<()> {
    lua.globals().set(
        "debuglocals",
        lua.create_function(|lua, level: Value| {
            if lua
                .named_registry_value::<usize>(REG_ERROR_HANDLER_DEPTH)
                .unwrap_or(0)
                == 0
            {
                return Ok(mlua::MultiValue::new());
            }
            // `lua_tonumber`, then the runtime's float-to-integer call (`0x819a8c`): a numeric
            // string counts, anything else is 0, and NaN or anything past the 32-bit range is
            // -2147483648, which is below 1 and so the caller.
            let level =
                super::binding_abi::ftol(super::binding_abi::bare_number(lua, level)).max(1);
            let named = frame_variables(lua, level)?;
            let mut buffer = Vec::new();
            for [name, value] in named.as_chunks::<2>().0 {
                if let Value::String(name) = name {
                    pack_variable(lua, &name.as_bytes(), value, 0, &mut buffer);
                }
            }
            Ok(mlua::MultiValue::from_vec(vec![Value::String(
                lua.create_string(buffer)?,
            )]))
        })?,
    )
}

/// The locals of the frame `level` above the caller, then its function's upvalues, as
/// name/value pairs (`lua_getstack`, `lua_getlocal`, `lua_getinfo("f")`, `lua_getupvalue`).
fn frame_variables(lua: &Lua, level: i32) -> mlua::Result<Vec<Value>> {
    use mlua::ffi;
    // SAFETY: the closure only reads the stack through the debug API and leaves the pairs it
    // pushes as the call's results; `exec_raw` restores the stack around it.
    let pairs: mlua::MultiValue = unsafe {
        lua.exec_raw((), |state| {
            // Level 0 is `exec_raw`'s own C frame and 1 this function's, so the caller is 2.
            // 12340 asks for `level` itself (`0x819abe`), so 2147483647 is no frame there, and
            // here the one more has no 32-bit level: no frame either. (A wrap to -2147483648 would
            // be taken as a lost tail call's frame.)
            let mut ar: ffi::lua_Debug = std::mem::zeroed();
            let Some(level) = level.checked_add(1) else {
                return;
            };
            if ffi::lua_getstack(state, level, &mut ar) == 0 {
                return;
            }
            let mut n = 1;
            while ffi::lua_checkstack(state, 2) != 0 {
                let name = ffi::lua_getlocal(state, &ar, n);
                if name.is_null() {
                    break;
                }
                ffi::lua_pushstring(state, name);
                ffi::lua_insert(state, -2);
                n += 1;
            }
            if ffi::lua_checkstack(state, 3) == 0 {
                return;
            }
            ffi::lua_getinfo(state, c"f".as_ptr(), &mut ar);
            let func = ffi::lua_gettop(state);
            let mut n = 1;
            while ffi::lua_checkstack(state, 2) != 0 {
                let name = ffi::lua_getupvalue(state, func, n);
                if name.is_null() {
                    break;
                }
                ffi::lua_pushstring(state, name);
                ffi::lua_insert(state, -2);
                n += 1;
            }
            ffi::lua_remove(state, func);
        })?
    };
    Ok(pairs.into_vec())
}

/// `debuglocals`' buffer size (`0x819a60`), the terminator included.
const LOCALS_BUFFER: usize = 4096;

/// The variable pack (`0x819300`): one `name = value` line per variable, appended to
/// `buffer` up to [`LOCALS_BUFFER`]. A table lists its entries one level deep, each indented one
/// space; a frame or region table is named by its object.
fn pack_variable(lua: &Lua, name: &[u8], value: &Value, depth: usize, buffer: &mut Vec<u8>) {
    let indent: &[u8] = if depth > 0 { b" " } else { b"" };
    let mut line = indent.to_vec();
    line.extend_from_slice(name);
    line.extend_from_slice(b" = ");
    match value {
        Value::Nil => line.extend_from_slice(b"nil"),
        Value::Boolean(b) => line.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::LightUserData(_) | Value::UserData(_) => line.extend_from_slice(b"<userdata>"),
        Value::Integer(_) | Value::Number(_) => {
            if let Ok(Some(s)) = lua.coerce_string(value.clone()) {
                line.extend_from_slice(&s.as_bytes());
            }
        }
        Value::String(s) => {
            line.push(b'"');
            line.extend_from_slice(c_str(&s.as_bytes()));
            line.push(b'"');
        }
        Value::Table(t) => {
            line.extend_from_slice(object_display_name(t).as_bytes());
            line.extend_from_slice(b" {");
            push_line(buffer, line);
            if depth == 0 {
                for (key, entry) in t.clone().pairs::<Value, Value>().flatten() {
                    // `lua_isnumber` keys print as `%d` of the runtime's float-to-integer call
                    // (`0x819519`: -2147483648 past the 32-bit range); any other `lua_tostring`,
                    // NULL as MSVC's.
                    let key_text = match &key {
                        Value::Integer(_) | Value::Number(_) | Value::String(_) => {
                            match super::binding_abi::number_of(lua, &key) {
                                Ok(Some(n)) => super::binding_abi::ftol(n).to_string().into_bytes(),
                                _ => match &key {
                                    Value::String(s) => c_str(&s.as_bytes()).to_vec(),
                                    _ => b"(null)".to_vec(),
                                },
                            }
                        }
                        _ => b"(null)".to_vec(),
                    };
                    pack_variable(lua, &key_text, &entry, 1, buffer);
                }
            }
            let mut close = indent.to_vec();
            close.push(b'}');
            push_line(buffer, close);
            return;
        }
        Value::Function(f) => {
            // `lua_getinfo(">nS")` on a value: no call record, so never a name.
            let info = f.info();
            let source = info.source.as_deref().unwrap_or("?").to_string();
            let defined = info.line_defined.map_or(-1, |l| l as i64);
            line.extend_from_slice(format!("<function> defined {source}:{defined}").as_bytes());
        }
        Value::Thread(_) => line.extend_from_slice(b"<thread>"),
        other => line.extend_from_slice(format!("<{}>", other.type_name()).as_bytes()),
    }
    push_line(buffer, line);
}

/// A table's display: its object's name, `<unnamed>` without one (`0x482aa0`), or `<table>` when
/// `[0]` holds no object.
fn object_display_name(t: &mlua::Table) -> String {
    if !matches!(t.raw_get::<Value>(0), Ok(Value::LightUserData(_))) {
        return "<table>".into();
    }
    t.get::<mlua::Function>("GetName")
        .and_then(|f| f.call::<Option<String>>(t.clone()))
        .ok()
        .flatten()
        .unwrap_or_else(|| "<unnamed>".into())
}

/// `%s` stops at a NUL.
fn c_str(bytes: &[u8]) -> &[u8] {
    bytes.split(|b| *b == 0).next().unwrap_or(&[])
}

/// The line and its `\n`, formatted into 1 KiB, then appended to the buffer, each truncating short
/// of its terminator.
fn push_line(buffer: &mut Vec<u8>, mut line: Vec<u8>) {
    line.push(b'\n');
    line.truncate(1023);
    let room = (LOCALS_BUFFER - 1).saturating_sub(buffer.len());
    buffer.extend_from_slice(&line[..line.len().min(room)]);
}

/// The stdlib layer in Lua, run once at construction.
const WOW_STDLIB: &str = r#"
-- ── the bare string family ─────────────────────────────────────────────────────────────────────
-- Every name here is present in the REAL 1.12 client's global table — the in-world `_G` captured
-- from the running reference client (19,572 entries), which is the
-- authority this file answers to.
--
-- `strlenutf8` is an engine function, installed in Rust; `strmatch`, `strrev` and `gmatch` are
-- the stock `Compat.lua`'s. `strcmputf8i` is not in 12340's table and stays out: a global the
-- client lacks sends a feature-detecting addon down a path we cannot honour.
strlen  = string.len
strsub  = string.sub
strupper = string.upper
strlower = string.lower
strrep  = string.rep
strfind = string.find
strbyte = string.byte
strchar = string.char
gsub    = string.gsub
tinsert = table.insert
tremove = table.remove
-- `getn`, `sort`, `foreach` and `foreachi` are bound by `lua51`, from `table`.

-- ── the bare math aliases (the same 1.12 global family; the reference FrameXML uses them
-- unqualified — WorldMapFrame's overlay pool calls ceil/mod, CooldownFrame floor, …). `mod` is
-- fmod under a 5.0-era name (stock 5.1 dropped math.mod).
ceil  = math.ceil
floor = math.floor
abs   = math.abs
max   = math.max
min   = math.min
sqrt  = math.sqrt
mod   = math.mod        -- rebound to `math.fmod` by `lua51`, as the client's compat chunk does
random = math.random
-- `randomseed` is an ENGINE global in 1.12 exactly like `random` beside it (the captured `_G` types
-- both `function engine`), and it is the half that was missing: `IgniteStatus` calls it at file
-- scope in its OnLoad and dies on `attempt to call global 'randomseed'`. Seeding a PRNG is the one
-- thing an addon does that has no FrameXML counterpart to copy, so the bare name is all it has.
randomseed = math.randomseed
-- `PI` is an ENGINE global in 1.12, not a FrameXML one: the reference reads it bare (UIParent.lua's
-- `elapsedTime * 2 * PI * ROTATIONS_PER_SECOND`, TabardFrame.lua l.61-68) and no shipped FrameXML
-- file ever assigns it (grepped over the whole 1.12 extraction) — so the client supplies it, here,
-- beside the rest of the bare math family.
PI = math.pi
-- The 1.12 bare trig globals are DEGREE-based (the reference CombatText's fountain scroll calls
-- cos/sin with degree arguments); rad/deg ride along as the same family.
function sin(d) return math.sin(math.rad(d)) end
function cos(d) return math.cos(math.rad(d)) end
rad = math.rad
deg = math.deg
-- The rest of the bare math family, each verified present in the real 1.12 client's global
-- table (the captured `_G`).
-- `tan` and the inverses follow sin/cos into DEGREES — same family, same convention; that is
-- consistent-with the verified sin/cos finding rather than separately byte-verified, and it is
-- the convention every addon rotation helper assumes (`atan2` returning degrees is why
-- `atan2(dy, dx)` feeds a texture rotation directly).
function tan(d) return math.tan(math.rad(d)) end
function asin(x) return math.deg(math.asin(x)) end
function acos(x) return math.deg(math.acos(x)) end
function atan(x) return math.deg(math.atan(x)) end
function atan2(y, x) return math.deg(math.atan2(y, x)) end
exp = math.exp
log = math.log
log10 = math.log10
frexp = math.frexp
ldexp = math.ldexp

-- ── the debug* family: six verified STUBS and two real ones ────────────────────────────────────
--
-- All eight, read at the bytes:
-- `debuginfo`, `debugload`, `debugprint`, `debugdump`, `debugbreak` and `debugtimestamp` are
-- **byte-identical `xor eax,eax; ret` stubs** — three bytes, no `call`, no memory write. They
-- cannot print, log, write or set a global, and they return ZERO Lua values. So these are not
-- no-ops we invented under a real name (an "absent capability"); they are the
-- reference's own no-ops, transcribed.
--
-- That is what lets `BasicControls.xml` stop guarding its `debuginfo()` call and transcribe
-- `_ERRORMESSAGE` verbatim, which it now does.
--
-- `debugprofilestart`/`debugprofilestop` are the two that are REAL; they are Rust
-- (`install_profile`).
do
    local function noop() end
    debuginfo = noop
    debugload = noop
    debugprint = noop
    debugdump = noop
    debugbreak = noop
    debugtimestamp = noop
end

-- ── _G accessors (getglobal/setglobal: _G[name] get/set) ───────────────────────────────
function getglobal(name) return _G[name] end
function setglobal(name, value) _G[name] = value end

-- ── NOT here: wipe / strsplit / strjoin / strconcat / strtrim ─────────────────────────────────
-- The client's own bindings, which `lua51.rs` installs after this layer.
"#;

/// `string.format` / `format` (`0x853c50`) with Blizzard's `%N$` positional specifiers, installed
/// as a C function so errors blame the caller as `'format'` with a single `[C]: in function
/// 'format'` frame on the stack rather than an extra Lua wrapper + `error()` frame.
fn install_format(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    let string_tbl: mlua::Table = g.get("string")?;
    let raw_format: mlua::Function = string_tbl.get("format")?;
    let format_fn = lua.create_function(move |lua, args: Variadic<Value>| {
        let where_prefix = || {
            lua.inspect_stack(1, |debug| {
                if let Some(line) = debug.current_line() {
                    let src = debug.source();
                    let short = src.short_src.as_deref().unwrap_or("");
                    format!("{short}:{line}: ")
                } else {
                    String::new()
                }
            })
            .unwrap_or_default()
        };
        let fmt_bytes = match args.first() {
            None => {
                return Err(mlua::Error::runtime(format!(
                    "{}bad argument #1 to 'format' (string expected, got no value)",
                    where_prefix()
                )));
            }
            Some(Value::String(s)) => s.as_bytes().to_vec(),
            Some(v @ (Value::Integer(_) | Value::Number(_))) => lua
                .coerce_string(v.clone())?
                .map(|s| s.as_bytes().to_vec())
                .unwrap_or_default(),
            Some(other) => {
                return Err(mlua::Error::runtime(format!(
                    "{}bad argument #1 to 'format' (string expected, got {})",
                    where_prefix(),
                    other.type_name()
                )));
            }
        };
        let call_raw = |call_args: mlua::MultiValue| -> mlua::Result<mlua::String> {
            raw_format.call::<mlua::String>(call_args).map_err(|e| {
                let msg = lua_message(&e).replace(" to '?'", " to 'format'");
                let prefix = where_prefix();
                if !prefix.is_empty() && !msg.starts_with(&prefix) {
                    mlua::Error::runtime(format!("{prefix}{msg}"))
                } else {
                    mlua::Error::runtime(msg)
                }
            })
        };
        if !has_positional_spec(&fmt_bytes) {
            return call_raw(args.into_iter().collect());
        }
        let (rebuilt, order) = rewrite_positional_format(&fmt_bytes)
            .map_err(|msg| mlua::Error::runtime(format!("{}{msg}", where_prefix())))?;
        let mut out = Vec::with_capacity(1 + order.len());
        out.push(Value::String(lua.create_string(&rebuilt)?));
        let mut seq = 0usize;
        for slot in order {
            let idx = match slot {
                Some(n) => n,
                None => {
                    seq += 1;
                    seq
                }
            };
            // `args[0]` is the format string, so argument #1 is `args[1]`.
            out.push(args.get(idx).cloned().unwrap_or(Value::Nil));
        }
        call_raw(mlua::MultiValue::from_vec(out))
    })?;
    string_tbl.set("format", format_fn.clone())?;
    g.set("format", format_fn)?;
    Ok(())
}

/// Fast scan for `%<digits>$` in a format string (skipping `%%`).
fn has_positional_spec(fmt: &[u8]) -> bool {
    let mut i = 0;
    while i < fmt.len() {
        if fmt[i] != b'%' {
            i += 1;
            continue;
        }
        i += 1;
        if i >= fmt.len() {
            break;
        }
        if fmt[i] == b'%' {
            i += 1;
            continue;
        }
        let start = i;
        while i < fmt.len() && fmt[i].is_ascii_digit() {
            i += 1;
        }
        if i > start && i < fmt.len() && fmt[i] == b'$' {
            return true;
        }
    }
    false
}

/// Rewrite `%N$` positional specifiers into sequential `%...` specifiers plus the 1-based source
/// argument index for each conversion (`None` = sequential).
fn rewrite_positional_format(fmt: &[u8]) -> Result<(Vec<u8>, Vec<Option<usize>>), &'static str> {
    const CONV: &[u8] = b"diouxXeEfgGqscp";
    let mut out = Vec::with_capacity(fmt.len());
    let mut order = Vec::new();
    let mut seen_pos = false;
    let mut seen_seq = false;
    let mut i = 0;
    while i < fmt.len() {
        if fmt[i] != b'%' {
            out.push(fmt[i]);
            i += 1;
        } else if i + 1 < fmt.len() && fmt[i + 1] == b'%' {
            out.extend_from_slice(b"%%");
            i += 2;
        } else {
            let mut j = i + 1;
            let digit_start = j;
            while j < fmt.len() && fmt[j].is_ascii_digit() {
                j += 1;
            }
            if j > digit_start && j < fmt.len() && fmt[j] == b'$' {
                seen_pos = true;
                let n = std::str::from_utf8(&fmt[digit_start..j])
                    .ok()
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                order.push(Some(n));
                j += 1;
            } else {
                seen_seq = true;
                order.push(None);
                j = i + 1;
            }
            let Some(rel) = fmt[j..].iter().position(|b| CONV.contains(b)) else {
                return Err("invalid conversion in format string");
            };
            let ce = j + rel;
            out.push(b'%');
            out.extend_from_slice(&fmt[j..=ce]);
            i = ce + 1;
        }
    }
    if seen_pos && seen_seq {
        return Err("cannot mix positional and sequential arguments in format string");
    }
    Ok((out, order))
}

/// The rest of 12340's base-library extras table (`0xa443a8`) that FrameXML and addons call:
/// `strlenutf8` (`0x817c70`, stock `AutoComplete.lua` measures the typed text with it),
/// `strreplace` (`0x816c40`), `scrub` (`0x817bf0`), `difftime` (`0x8178a0`) and the no-op
/// `debughook`.
fn install_extras(lua: &Lua) -> mlua::Result<()> {
    use mlua::{MultiValue, Value};
    let g = lua.globals();
    // The UTF-8 characters of a string or number: every byte but a continuation byte.
    g.set(
        "strlenutf8",
        lua.create_function(|_, s: Value| {
            let bytes = match &s {
                Value::String(s) => s.as_bytes().to_vec(),
                Value::Integer(_) | Value::Number(_) => s.to_string()?.into_bytes(),
                _ => return Err(mlua::Error::runtime("Usage: strlenutf8(string)")),
            };
            Ok(bytes.iter().filter(|&&b| b & 0xc0 != 0x80).count() as i64)
        })?,
    )?;
    // strreplace(string, search, replace[, limit]): the text with up to `limit` plain matches
    // replaced (every one at 0, none below it) and the count, the result capped at the reference's
    // 4096-byte buffer. `limit` is `luaL_optinteger`'s (`0x816c87`): half to even, and NaN or
    // anything past the 32-bit range is -2147483648, no match replaced. Deviation: an empty search
    // answers the string unchanged, where the reference never leaves its loop.
    g.set(
        "strreplace",
        lua.create_function(
            |lua,
             (string, search, replace, limit): (
                mlua::String,
                mlua::String,
                mlua::String,
                Option<f64>,
            )| {
                const BUFFER: usize = 4096;
                let (src, find, with) = (string.as_bytes(), search.as_bytes(), replace.as_bytes());
                let limit = i64::from(limit.map_or(0, super::binding_abi::tointeger));
                let (mut out, mut count, mut at) = (Vec::new(), 0i64, 0usize);
                if !find.is_empty() {
                    while limit == 0 || count < limit {
                        let Some(hit) = src[at..].windows(find.len()).position(|w| w == &find[..])
                        else {
                            break;
                        };
                        out.extend_from_slice(&src[at..at + hit]);
                        out.extend_from_slice(&with[..]);
                        count += 1;
                        at += hit + find.len();
                    }
                }
                if count == 0 {
                    return Ok((string.clone(), 0));
                }
                out.extend_from_slice(&src[at..]);
                out.truncate(BUFFER);
                Ok((lua.create_string(&out)?, count))
            },
        )?,
    )?;
    // scrub(...): every argument that is not a boolean, number or string becomes nil.
    g.set(
        "scrub",
        lua.create_function(|_, args: MultiValue| {
            Ok(MultiValue::from_vec(
                args.into_iter()
                    .map(|v| match v {
                        Value::Boolean(_) | Value::Integer(_) | Value::Number(_) => v,
                        Value::String(_) => v,
                        _ => Value::Nil,
                    })
                    .collect(),
            ))
        })?,
    )?;
    // difftime(t2[, t1]): both through the runtime's float-to-integer call into 32-bit times
    // (`0x8178b8`, `0x8178c7`), so NaN and anything past the 32-bit range are -2147483648; the
    // runtime's `difftime` (`0x88e87c`) answers 0 when either time is negative, else the 32-bit
    // difference. `t1` is read first (`0x8178b3`, then `0x8178c2`), so when both are bad the
    // error names argument 2: `t2` comes in untyped, and is read after `t1`'s typed read.
    g.set(
        "difftime",
        lua.create_function(|lua, (t2, t1): (Value, Option<f64>)| {
            use mlua::FromLua;
            let t2 = f64::from_lua_arg(t2, 1, None, lua)?;
            let (t2, t1) = (
                super::binding_abi::ftol(t2),
                super::binding_abi::ftol(t1.unwrap_or(0.0)),
            );
            Ok(if t2 < 0 || t1 < 0 {
                0.0
            } else {
                f64::from(t2 - t1)
            })
        })?,
    )?;
    g.set("debughook", lua.create_function(|_, _: MultiValue| Ok(()))?)?;
    Ok(())
}

/// `time(t)`'s fields, in 12340's order (`0x8176aa`-`0x817843`): `sec`, `min` and `hour` (0, 0 and
/// 12 when not a number), `day`, `month` and `year` (required), each through `lua_isnumber` and
/// `lua_tointeger`, then `isdst`, which a UTC time has no use for. `None` where the runtime's
/// 32-bit `mktime` (`0x88e157`) fails.
fn time_of_table(lua: &Lua, t: &mlua::Table) -> mlua::Result<Option<i32>> {
    let field = |key: &str, default: Option<i32>| -> mlua::Result<i32> {
        let v: Value = t.get(key)?;
        match super::binding_abi::number_of(lua, &v)? {
            Some(n) => Ok(super::binding_abi::tointeger(n)),
            None => default.ok_or_else(|| {
                super::formatted_text::raise(lua, &format!("field '{key}' missing in date table"))
            }),
        }
    };
    let sec = field("sec", Some(0))?;
    let min = field("min", Some(0))?;
    let hour = field("hour", Some(12))?;
    let day = field("day", None)?;
    let month = field("month", None)?.wrapping_sub(1);
    let year = field("year", None)?.wrapping_sub(1900);
    let _isdst: Value = t.get("isdst")?;
    Ok(mktime32(sec, min, hour, day, month, year))
}

/// The runtime's 32-bit `mktime` (`0x88e157`) on a UTC zone: years 1969 to 2039 (`tm_year` 69 to
/// 139), before and after the month is brought into 0..11 (`0x88e190`, `0x88e1c3`); the days to
/// the month (`0xab7970`) and the leap day of a year divisible by 4; then the day, hours, minutes
/// and seconds added and multiplied in, any 32-bit overflow failing. A time before 1970 fails in
/// the runtime's `localtime` (`0x88df06`). A zone without summer time has no shift for `isdst`.
fn mktime32(sec: i32, min: i32, hour: i32, day: i32, mut month: i32, mut year: i32) -> Option<i32> {
    const DAYS: [i32; 12] = [-1, 30, 58, 89, 119, 150, 180, 211, 242, 272, 303, 333];
    const YEARS: std::ops::RangeInclusive<i32> = 69..=139;
    if !YEARS.contains(&year) {
        return None;
    }
    if !(0..=11).contains(&month) {
        year += month / 12;
        month %= 12;
        if month < 0 {
            month += 12;
            year -= 1;
        }
        if !YEARS.contains(&year) {
            return None;
        }
    }
    let mut to_month = DAYS[month as usize];
    if year % 4 == 0 && month > 1 {
        to_month += 1;
    }
    let days = year * 365 + ((year - 1) >> 2) - 25567 + to_month;
    let t = days.checked_add(day)?.checked_mul(24)?.checked_add(hour)?;
    let t = t
        .checked_mul(60)?
        .checked_add(min)?
        .checked_mul(60)?
        .checked_add(sec)?;
    (t >= 0).then_some(t)
}

/// `time([t])` and `date([format [, when]])`: engine globals, Lua 5.1's `os.time`/`os.date`
/// hoisted. `time()` is wall-clock epoch seconds, as addons persist it across sessions, and
/// `time(t)` the epoch seconds of a date table.
///
/// Deviation: `date` formats UTC and `time(t)` reads UTC where the reference uses local time,
/// because the tree has no timezone database.
fn install_time(lua: &Lua) -> mlua::Result<()> {
    let g = lua.globals();
    // time([t]): now without a table, else the table's time, as 5.1's `os.time` reads it
    // (`0x817650`). Deviation: the table is UTC, as `date` is.
    g.set(
        "time",
        lua.create_function(|lua, t: Value| {
            // An integer answer, nil where mktime fails: pushed as lua_pushinteger/lua_pushnil,
            // without building a Value.
            if matches!(t, Value::Nil) {
                return Ok(Some(crate::civil::unix_seconds()));
            }
            // `luaL_checktype(L, 1, LUA_TTABLE)` (`0x81767e`): luaL's "table expected" error.
            let Value::Table(t) = t else {
                use super::formatted_text::{arg_error, type_name};
                return Err(arg_error(lua, 1, "table", type_name(&t)));
            };
            Ok(time_of_table(lua, &t)?.map(i64::from))
        })?,
    )?;
    g.set(
        "date",
        lua.create_function(|lua, (fmt, when): (Option<String>, Option<f64>)| {
            // Bare `date()` is `%c`, as in Lua.
            let fmt = fmt.unwrap_or_else(|| "%c".to_string());
            // `when` takes the runtime's float-to-integer call (`0x817498`) into a 32-bit time, so
            // NaN and anything past the 32-bit range are -2147483648. The runtime's time conversions
            // (`0x88e133`, `0x88dee2` for `!`) refuse a time before 1970, and `date` answers nil
            // (`0x8174cf`), whatever the format.
            let secs = match when {
                Some(n) => match super::binding_abi::ftol(n) {
                    t if t < 0 => return Ok(mlua::Value::Nil),
                    t => i64::from(t),
                },
                None => crate::civil::unix_seconds(),
            };
            // A leading `!` selects UTC, which every time here already is, so it is only consumed.
            let body = fmt.strip_prefix('!').unwrap_or(&fmt);
            // `*t` answers a table, as in Lua: an addon that loops until its `wday` matches
            // (`Accountant_WeekStart`) spins forever on anything else.
            if body == "*t" {
                let c = crate::civil::from_unix(secs);
                let t = lua.create_table()?;
                t.set("year", c.year)?;
                t.set("month", c.month)?;
                t.set("day", c.day)?;
                t.set("hour", c.hour)?;
                t.set("min", c.min)?;
                t.set("sec", c.sec)?;
                // Lua counts weekdays 1..7 from Sunday; ours is the 0-based index into `DAYS`.
                t.set("wday", c.weekday + 1)?;
                // Already 1-based, as in Lua.
                t.set("yday", c.yearday)?;
                // UTC has no daylight saving.
                t.set("isdst", false)?;
                return Ok(mlua::Value::Table(t));
            }
            Ok(mlua::Value::String(
                lua.create_string(format_epoch(secs, body))?,
            ))
        })?,
    )?;
    Ok(())
}

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The `strftime` subset addons use; an unknown specifier is emitted verbatim.
fn format_epoch(secs: i64, fmt: &str) -> String {
    let crate::civil::Civil {
        year,
        month,
        day,
        hour,
        min,
        sec,
        weekday: wday,
        yearday: yday,
    } = crate::civil::from_unix(secs);
    let mut out = String::with_capacity(fmt.len() + 16);
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let Some(spec) = chars.next() else {
            out.push('%');
            break;
        };
        let hour12 = match hour % 12 {
            0 => 12,
            h => h,
        };
        match spec {
            'a' => out.push_str(&DAYS[wday as usize][..3]),
            'A' => out.push_str(DAYS[wday as usize]),
            'b' | 'h' => out.push_str(&MONTHS[(month - 1) as usize][..3]),
            'B' => out.push_str(MONTHS[(month - 1) as usize]),
            'c' => out.push_str(&format!(
                "{} {} {:2} {:02}:{:02}:{:02} {}",
                &DAYS[wday as usize][..3],
                &MONTHS[(month - 1) as usize][..3],
                day,
                hour,
                min,
                sec,
                year
            )),
            'd' => out.push_str(&format!("{day:02}")),
            'H' => out.push_str(&format!("{hour:02}")),
            'I' => out.push_str(&format!("{hour12:02}")),
            'j' => out.push_str(&format!("{yday:03}")),
            'm' => out.push_str(&format!("{month:02}")),
            'M' => out.push_str(&format!("{min:02}")),
            'p' => out.push_str(if hour < 12 { "AM" } else { "PM" }),
            'S' => out.push_str(&format!("{sec:02}")),
            'w' => out.push_str(&format!("{wday}")),
            'x' => out.push_str(&format!("{month:02}/{day:02}/{:02}", year.rem_euclid(100))),
            'X' => out.push_str(&format!("{hour:02}:{min:02}:{sec:02}")),
            'y' => out.push_str(&format!("{:02}", year.rem_euclid(100))),
            'Y' => out.push_str(&format!("{year}")),
            '%' => out.push('%'),
            other => {
                out.push('%');
                out.push(other);
            }
        }
    }
    out
}
/// `luaO_chunkid`, for `debugstack`'s `short_src`. An `@` name longer than [`CHUNKID_KEEP`] keeps
/// only its tail behind `"..."`, so a long addon path loses the `\AddOns\` that corpus libraries
/// search for.
fn chunk_id(source: &str) -> String {
    if let Some(rest) = source.strip_prefix('=') {
        // A `=name` chunk is taken verbatim, clipped to the buffer from the front.
        return rest.chars().take(LUA_IDSIZE - 1).collect();
    }
    if let Some(rest) = source.strip_prefix('@') {
        let n = rest.chars().count();
        if n <= CHUNKID_KEEP {
            return rest.to_string();
        }
        let tail: String = rest.chars().skip(n - CHUNKID_KEEP).collect();
        return format!("...{tail}");
    }
    // A string chunk: `[string "<first line, clipped>"]`.
    let first = source.split('\n').next().unwrap_or_default();
    let budget = LUA_IDSIZE - STRING_CHUNK_OVERHEAD;
    if first.chars().count() > budget || first.len() < source.len() {
        let clipped: String = first.chars().take(budget).collect();
        format!("[string \"{clipped}...\"]")
    } else {
        format!("[string \"{first}\"]")
    }
}

/// `LUA_IDSIZE`: the `short_src` buffer, 60 bytes with the terminator.
const LUA_IDSIZE: usize = 60;

/// Characters an `@` name keeps, tail-first, behind `"..."`.
const CHUNKID_KEEP: usize = 52;

/// What `[string "…"]` costs the budget in the third `luaO_chunkid` arm.
const STRING_CHUNK_OVERHEAD: usize = 17;

/// How a frame with a name is described. `Debugstack` is 12340's: its description switch names a
/// frame only for a `namewhat` starting with `f`, `g`, `l` or `m` (`0x817b11`, table `0x817be4`:
/// field, for iterator, global, local, method), so an upvalue's call takes the arms below.
/// `Stock` is stock 5.1's traceback, which names every frame with a `namewhat`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameNames {
    Debugstack,
    Stock,
}

/// One `debugstack` frame, `short_src ":" [currentline ":"] DESC`, the caller pushing its `\n`.
/// DESC is `` in function `%s' `` for a named frame (``), else by `what`: `" in main
/// chunk"` (``), `" ?"` for C or a tail call (``), or `" in function <%s:%d>"` (``).
fn traceback_frame(
    src: &mlua::DebugSource,
    names: &mlua::DebugNames,
    current_line: Option<usize>,
    names_by: FrameNames,
) -> String {
    let short = src
        .source
        .as_deref()
        .map(chunk_id)
        .or_else(|| src.short_src.as_deref().map(str::to_owned))
        .unwrap_or_else(|| "?".to_string());
    // Room for `short` twice, as the `<%s:%d>` arm prints it again.
    let mut line = String::with_capacity(2 * short.len() + 32);
    line.push_str(&short);
    line.push(':');
    if let Some(n) = current_line {
        line.push_str(&n.to_string());
        line.push(':');
    }
    // A tail call has nothing to name it from and takes the `" ?"` arm, known by its `what` or as
    // the `(tail call)` pseudo-frame.
    let tail_call = src.what == "t" || short == "(tail call)";
    let named = match names_by {
        FrameNames::Stock => true,
        FrameNames::Debugstack => names
            .name_what
            .is_some_and(|w| matches!(w.as_bytes().first(), Some(b'f' | b'g' | b'l' | b'm'))),
    };
    match names.name.as_deref() {
        Some(name) if !name.is_empty() && !tail_call && named => {
            line.push_str(" in function `");
            line.push_str(name);
            line.push('\'');
        }
        _ if src.what == "main" => line.push_str(" in main chunk"),
        _ if src.what == "C" || tail_call => line.push_str(" ?"),
        _ => {
            line.push_str(" in function <");
            line.push_str(&short);
            line.push(':');
            line.push_str(&src.line_defined.unwrap_or(0).to_string());
            line.push('>');
        }
    }
    line
}

/// `debugstack`'s walk: Lua 5.0's `db_errorfb` without its header, each frame followed by `"\n"`
/// rather than preceded by `"\n\t"`, so line 1 is a frame. Frames print while the level is
/// `<= start + count1` (`jbe`); then a failed `getstack(level + count2)` probe prints that level as
/// an ordinary frame, else `"...\n"` and the last `count2` follow. So `count1 = 1` gives two frames
/// on a two-deep stack, not one. The levels are 12340's 32-bit ints (`0x817a44`-`0x817a68`): the
/// sums wrap, the limit is compared unsigned, and a negative level is a lost tail call's frame, as
/// `lua_getstack` answers one (`0x84fea2`).
fn traceback_frames(
    lua: &Lua,
    start: i32,
    count1: i32,
    count2: i32,
    names_by: FrameNames,
) -> String {
    // mlua hands `lua_getstack` its level `as c_int`, the low 32 bits: the same int.
    let at = |level: i32| level as u32 as usize;
    let exists = |level: i32| lua.inspect_stack(at(level), |_| ()).is_some();
    let limit = (start as u32).wrapping_add(count1 as u32);
    let mut lines: Vec<String> = Vec::new();
    // The last two lines' level and kind, newest first: `Some(None)` for `...`, `None` for no line.
    // The wrapper looks back at most two lines and then the walk ends, so two slots are enough.
    let mut shown: [Option<Option<(i32, FrameKind)>>; 2] = [None, None];
    let mut level = start;
    let mut first_part = true;
    while exists(level) {
        level = level.wrapping_add(1);
        if level as u32 > limit && first_part {
            first_part = false;
            if !exists(level.wrapping_add(count2)) {
                level = level.wrapping_sub(1); // nothing to elide: print this level after all
            } else {
                lines.push("...".to_string());
                shown = [Some(None), shown[0]];
                while exists(level.wrapping_add(count2)) {
                    level = level.wrapping_add(1);
                }
            }
            continue;
        }
        let here = level.wrapping_sub(1);
        if let Some((f, kind)) = lua.inspect_stack(at(here), |d| described(d, names_by)) {
            // Stop at `protected_call`'s, `update_fire`'s and `focus_unit`'s Lua `xpcall`
            // wrappers, which 12340 has none of: it calls a handler or chunk straight from C. So
            // neither host tracebacks nor `debugstack` show the wrapper. Where it stands at its
            // `xpcall`, the level right above it, that `xpcall`'s C frame, goes too, and on a
            // thunk's path the `(tail call)` level right above that, the lost thunk. A thunk that
            // stays a frame (one that called a C handler, or `focus_unit`'s) is reached first,
            // and every level above it is real.
            if let FrameKind::Wrapper(site) = kind {
                let mut pop_if = |lv: i32, k: FrameKind| {
                    let is = shown[0] == Some(Some((lv, k)));
                    if is {
                        lines.pop();
                        shown = [shown[1], None];
                    }
                    is
                };
                if site != WrapperAt::Elsewhere
                    && pop_if(here.wrapping_sub(1), FrameKind::C)
                    && site == WrapperAt::XpcallOfThunk
                {
                    pop_if(here.wrapping_sub(2), FrameKind::TailCall);
                }
                break;
            }
            lines.push(f);
            shown = [Some(Some((here, kind))), shown[0]];
        }
    }
    if lines.is_empty() {
        String::new()
    } else {
        let mut out = lines.join("\n");
        out.push('\n');
        out
    }
}

#[cfg(test)]
mod date_table_tests {
    use crate::script::UiScript;

    /// `Accountant.lua:364-375` steps back a day until `date("*t", ct).wday` matches, which a
    /// string return never does.
    #[test]
    fn date_star_t_answers_a_table_that_walks_with_its_argument() {
        let s = UiScript::new().unwrap();
        // A Wednesday at 00:00 UTC: wday 4, counting from Sunday = 1.
        let t: i64 = 1_786_492_800;
        assert_eq!(
            s.eval::<(i64, i64, i64, i64, bool)>(&format!(
                "local d = date(\"*t\", {t}) return d.year, d.month, d.day, d.wday, d.isdst"
            ))
            .unwrap(),
            (2026, 8, 12, 4, false)
        );
        assert_eq!(
            s.eval::<(i64, i64, i64, i64)>(&format!(
                "local d = date(\"*t\", {t} + 3661) return d.hour, d.min, d.sec, d.yday"
            ))
            .unwrap(),
            (1, 1, 1, 224)
        );

        // Accountant's loop: one step back from Wednesday reaches Tuesday.
        assert_eq!(
            s.eval::<i64>(&format!(
                "local ct = {t} local n = 0 \
                 while date(\"*t\", ct).wday ~= 3 and n < 100 do ct = ct - 86400 n = n + 1 end \
                 return n"
            ))
            .unwrap(),
            1,
            "Wednesday(4) back to Tuesday(3) is exactly one step; a constant wday would spin"
        );

        // `!` is consumed, in the table form and the string form.
        assert_eq!(
            s.eval::<i64>(&format!("return date(\"!*t\", {t}).wday"))
                .unwrap(),
            4
        );
        assert!(
            !s.eval::<String>(&format!("return date(\"!%A\", {t})"))
                .unwrap()
                .contains('!'),
            "the UTC flag is consumed, not printed"
        );
        assert_eq!(
            s.eval::<String>(&format!("return date(\"%A\", {t})"))
                .unwrap(),
            "Wednesday"
        );
    }
}
