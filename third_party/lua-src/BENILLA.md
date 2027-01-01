# benilla's `lua-src` fork: what differs from upstream, and how to check

Upstream: [`mlua-rs/lua-src-rs`](https://github.com/mlua-rs/lua-src-rs), MIT, version `550.0.0`,
the version mlua 0.11 resolves to. Wired in through `[patch.crates-io]` in the workspace root.

## The Lua sources are upstream's, but for the owner tag, the integer conversions and the reference's library code

`lua-5.1.5/` is upstream's tree but for the hunks below. The reference client, 3.3.5a, embeds stock Lua 5.1
(`$Lua: Lua 5.1.1` at `0xa470a0` in `Wow.exe`), and its own strings show the grammar and messages
are 5.1's:

| fact | in 3.3.5a's `.rdata` |
|---|---|
| `#` and `%` are operators | metamethod names `__len` `0xa48184`, `__mod` `0xa4819c` |
| `...` is an expression | `cannot use '...' outside a vararg function` `0xa488d8`; opcode name `VARARG` |
| no table-iterating generic-for | the opcode names at `0xa48318` run `TFORLOOP`, `FORPREP`: no 5.0 `TFORPREP` |
| `[[...]]` does not nest (`LUA_COMPAT_LSTR` 1) | `nesting of [[...]] is deprecated` `0xa48678` |
| errors quote `'x'` (`LUA_QL`) | `%s near '%s'` `0xa48630`, `attempt to %s %s '%s' (a %s value)` `0xa474c4` |

3.3.5a is 5.1.1 and this tree is 5.1.5; the difference is upstream's own bug fixes.

## Why a fork still exists

`src/lib.rs` differs from upstream by having Lua 5.2/5.3/5.4/5.5 stripped from the `Version` enum
(with their source trees deleted): benilla builds 5.1 and only 5.1, and a fork that still offered
the other four would answer a request for one with a missing directory at build time instead of a
compile error. A change the reference's VM makes to stock 5.1 lands here, as a listed hunk.

## The owner tag

`GetAddOnMemoryUsage` answers per addon because the reference's VM carries a taint pointer in every
object's header and walks the heap for it (`0x85b4e0`). The hunk carries that pointer as an owner
byte, and the running owner is the execution taint (`0xd4139c`) the protected-frame gate reads
(`crates/benilla-ui/src/script/taint.rs`); the taint the reference also keeps on every value slot is
not carried:

- `lobject.h`: a `lu_byte owner` in `CommonHeader`, which fits the header's padding, so no object
  grows. 255 owners; every addon past the 255th shares the last.
- `lua.h`, `lgc.h`, `lgc.c`: the running owner, `lua_setgcowner`, `lua_getgcowner`,
  `lua_getgcbaseowner`, `lua_setgcrunning` (the running owner alone), and `lua_gcupdatesizes`, the
  walk of `rootgc` and the string table.
- `lapi.c`: `lua_getobjowner`, the owner of a value's object.
- `lgc.c`, `lstring.c`, `lfunc.c`, `lstate.c`: a new object takes the running owner.
- `lvm.c`: entering a closure with an owner makes it the running one, as the reference's closure
  taint does (`0x857ca0`).
- `ldo.c`: a call from outside Lua starts from the owner the host set, and returning there, or
  unwinding there on an error, puts it back.

## The integer conversions

The reference's Lua is built for 32-bit x86 with MSVC, where a conversion to an integer is a 32-bit
one and int arithmetic wraps; a 64-bit build of stock 5.1 truncates into 64 bits instead, and gcc
may drop a test that relies on a wrap. Three hunks give the reference's answers on every build:

- `lapi.c`: `lua_tointeger`, behind `luaL_checkinteger`, `luaL_optinteger`, `luaL_checkint` and
  `luaL_optint`, rounds half to even into 32 bits and answers -2147483648 for NaN and anything past
  that range (`0x84e070`: a `fistp` into a dword under the default control word). It is the integer
  argument of `string.sub`, `rep`, `byte`, `char`, `find`, `match` and `gsub`, `table.insert`,
  `remove` and `concat`, `math.random` and `ldexp`, `select`, `unpack`, `tonumber`'s base, `error`'s
  level, `getfenv` and `setfenv`'s level, `collectgarbage`'s argument and the `ipairs` iterator's.
- `lstrlib.c`: `string.format`'s `%d` and `%i` truncate into 32 bits (`0x88b9c0`, -2147483648 past
  the range), and `%o`, `%u`, `%x` and `%X` print the low 32 bits of the truncation into 64 (0 past
  +-2^63), as the reference's 32-bit `long` does (`0x853c50`).
- `lbaselib.c`: `unpack` is 5.1.1's (`0x854860`): it counts `e - i + 1` in 32 bits that wrap, in
  unsigned arithmetic, returns nothing for a count of 0 or below, raises `stack overflow (table too
  big to unpack)` for a count the stack cannot hold, and tests `i > e` only after that, returning
  the top slots of its frame for a wrapped count that fits. Stock 5.1.5's overflow test is a
  signed one that gcc drops, so a start of -2147483648 ran off the stack. One answer stays
  Benilla's: the reference's stack check adds the count to the frame's slots in 32 bits
  (`0x84dac5`), so a count above 2147483647 less the number of arguments wraps and runs off its
  stack, where 5.1.5's check raises.

## The reference's library code

Where 5.1.5 changed a library function's answer, the reference keeps 5.1.1's, and it adds its own:

- `ltablib.c`: `table.remove` has no bounds test (`0x851a90`). Only an empty table returns nothing;
  a position outside `1..#t` still returns `t[pos]`, moves the slots from there up to `#t` down by
  one and clears `t[#t]`, where 5.1.5 returns nothing and leaves the table alone.
- `ltablib.c`: `table.removemulti(t [, pos [, count]])`, which stock Lua lacks, is the reference's
  (`0x851b20`): it takes `count` elements out from `pos` and returns them, and raises `parameters
  out of bounds` for a range outside `1..#t`. Two answers stay Benilla's: the reference adds
  `pos + count - 1` in 32 bits, so a count near 2^31 wraps past its test, and it ignores its
  stack check's answer (`0x851b89`), so a count the 2048-slot limit refuses writes past its stack
  there and raises here.
- `lbaselib.c`: `setfenv`'s level is optional, as `getfenv`'s is (`0x85436b`, one `luaL_optint(1, 1)`
  for both): `setfenv(nil, t)` sets the caller's environment, where stock 5.1 raises.
- `lbaselib.c`: `getfenv` answers the `__environment` field of the environment's metatable, when
  it has one, in place of the environment (`0x854413`).
- `luaconf.h`, `lapi.c`, `lua.h`, `lauxlib.c`, `lbaselib.c`: the reference's `lua_checkstack`
  (`0x84dab0`) refuses when a C function's slots and the ones asked for pass 2048 (`0x84dac7`),
  5.1.1's `LUAI_MAXCSTACK`, where 5.1.5 has 8000. `lua_checkstackref` tests that limit, and
  `luaL_checkstack` and `coroutine.resume`'s two checks use it, so `unpack`, `string.byte`,
  `string.find`'s captures and `coroutine.resume` refuse where the reference does (`resume` checks
  its results alone, `0x854c84`). `lua_checkstack` itself keeps 8000: mlua leaves a callback's
  arguments on the stack and asks one slot more than its results, so at 2048 it would refuse lists
  the reference returns. The host's list getters check the reference's limit themselves.

## The command that proves it

```sh
# 550.0.0 is the pinned version; adjust the path if cargo's registry hash differs.
diff -r --strip-trailing-cr third_party/lua-src/lua-5.1.5 \
  ~/.cargo/registry/src/*/lua-src-550.0.0/lua-5.1.5
```

That must print the owner tag's hunks, the integer conversions' hunks (`lapi.c`, `lstrlib.c`,
`lbaselib.c`'s `unpack`) and the reference's library code's (`ltablib.c`'s `table.remove` and
`table.removemulti`, `lbaselib.c`'s `getfunc` and
`getfenv`, and the stack limit's `luaconf.h`, `lapi.c`, `lua.h`, `lauxlib.c` and `lbaselib.c`
hunks), and nothing else.
