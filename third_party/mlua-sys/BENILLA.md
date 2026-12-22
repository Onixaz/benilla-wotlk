# benilla's `mlua-sys` fork — what differs from upstream

Upstream: [`mlua-rs/mlua`](https://github.com/mlua-rs/mlua), crate `mlua-sys`, MIT, version
`0.10.0`, the version mlua 0.11.6 resolves to. Wired in through `[patch.crates-io]` in the
workspace root.

## Why a fork exists

When a Rust function (every API binding) returns an error, mlua builds a traceback at the raise
with `luaL_traceback`, which for Lua 5.1 is the 5.3 compat port in `src/lua51/compat.rs`. That
port names each frame by first searching the globals, and every table in them, for the frame's
function (5.3's `pushglobalfuncname`), so every frame of every API error walks an interface's
whole globals table and each table in it. The fork drops the search and names a frame from its
call site. The lines keep the port's 5.3 form (`in global 'X'`).

## Patch — `src/lua51/compat.rs`

- `compat53_pushfuncname` names a frame by the call site's name (`global 'X'`, `local 'X'`, ...),
  `main chunk`, the function's `<file:line>`, or `?`, the port's own order without its first step.
- `compat53_pushglobalfuncname` and `compat53_findfield` go with the search, and the `CStr` import
  that only they used.

Nothing else differs from the package on crates.io but the added `LICENSE` (mlua's, which the
package leaves out) and this file. To check: `diff -ru` against the registry's `mlua-sys-0.10.0`.
