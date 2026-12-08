# benilla's `mlua-sys` fork: what differs from upstream, and how to check

Upstream: [`mlua-rs/mlua`](https://github.com/mlua-rs/mlua), crate `mlua-sys`, MIT, version
`0.10.0`, the version mlua 0.11.6 resolves to. Wired in through `[patch.crates-io]` in the
workspace root. `LICENSE` is the repository's, which the published crate does not carry.

## Why a fork exists

mlua attaches a traceback to every error a Rust function raises into Lua, and to every Lua error
that reaches a Rust call. On Lua 5.1 that traceback is this crate's port of 5.3's
`luaL_traceback` (`src/lua51/compat.rs`), which names each frame's function by scanning the
globals, and every table one level into them, for the function's value: once per stack level.

Under the stock interface the globals are tens of thousands of entries, so one error costs
milliseconds whether or not anything reads the traceback. Measured in a live session at Dalaran
on an M1, dev build, 20 calls each:

| | upstream | this fork |
|---|---|---|
| `pcall(format, nil)` (an engine function's error, caught) | 12.114 ms | 0.004 ms |
| the same through `xpcall` | 14.647 ms | 0.004 ms |
| an error raised in Lua, caught | 0.001 ms | 0.001 ms |

An addon that tries an API under `pcall` paid it per call, and the stock chat handler's
`format` error on a channel notice paid it inside a zone-change frame.

## Patch — `src/lua51/compat.rs`

`compat53_pushglobalfuncname` no longer scans. It takes the name the call site gives the frame
(`lua_getinfo`'s `name`) and answers with it when the global of that name, read raw, is the
frame's function; `compat53_findfield`, the scan, is gone with its one caller, and the `CStr`
import with it.

What changes in a traceback's text, and nothing else does:

- a function called by its own global name reads as before: `in function 'LoadAddOn'`;
- a function reached another way is named as stock 5.1 names it, by its call site: `in field
  'format'`, `in local 'g'`, `in upvalue 'f'`, where upstream wrote `in function
  'string.format'` or `in function 'T.f'` for a value it found in the globals;
- a frame with no call-site name (a function handed to `pcall`, or called from Rust) is
  `function <file:line>` or `?`, where upstream named it if a global held it.

No reference behaviour rides on this text: the tracebacks 3.3.5a shows are `debugstack`'s, which
benilla builds itself (`crates/benilla-ui/src/script/stdlib.rs`). mlua's traceback reaches the
host log and the addon harness alone.

## How to check

```sh
# adjust the path if cargo's registry hash differs
diff -ru ~/.cargo/registry/src/*/mlua-sys-0.10.0 third_party/mlua-sys
```

That prints the hunks above in `src/lua51/compat.rs` and, as files on one side only, this file
and `LICENSE` here and cargo's own `.cargo-ok`, `.cargo_vcs_info.json`, `Cargo.lock` and
`Cargo.toml.orig` there. `script::tests::stdlib::a_traceback_names_a_frame_by_its_call_site`
(`cargo test -p benilla-ui`) fails against the published crate.
