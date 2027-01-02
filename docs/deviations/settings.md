# Settings

Settings whose default or effect differs, and the ones 12340 does not have. Each default in the
first table is a `Deviates` row in the CVar table, with its full reason, and a test fails when one
drifts.

## Defaults that differ

| What | 12340 | benilla |
|---|---|---|
| `realmList` (`crates/benilla-session/src/realmlist.rs`) | `us.logon.worldofwarcraft.com:3724` | this computer, as that host is gone |
| `gxResolution` (`crates/benilla-app/src/runtime/cvars/table.rs`) | `1024x768` | empty, which keeps the desktop's own size until the player picks one |
| `gxFixLag` (`crates/benilla-app/src/runtime/cvars/table.rs`) | `1` | `0`, as `1` costs frame time |
| `weatherDensity` (`crates/benilla-app/src/runtime/cvars/table.rs`) | `2` | `3`, as the rain and snow were matched to an install that runs `3` |
| `gxApi` (`crates/benilla-app/src/runtime/cvars/table.rs`) | `direct3d` | empty, then the graphics system in use. It picks nothing |
| `gxColorBits`, `gxDepthBits` (`crates/benilla-app/src/runtime/cvars/table.rs`) | `16` | `32`, which is what benilla draws in. They pick nothing |

## Settings only benilla has

| What | 12340 | benilla |
|---|---|---|
| `SoundOutputLimiter` (`crates/benilla-app/src/sound/limiter.rs`) | not there | the limiter on the [sound](sound.md) page, on by default |
| `renderScale` (`crates/benilla-app/src/runtime/cvars/table.rs`) | not there | draws the world at a part of the window's size and leaves the interface sharp. `1` by default, which changes nothing |
| `fpsJournal` (`crates/benilla-app/src/runtime/cvars/table.rs`) | not there | writes frame times to a file. Off by default |

## When a change applies

| What | 12340 | benilla |
|---|---|---|
| Texture filtering (`crates/benilla-assets/src/tex_filter.rs`) | once the textures are loaded again (`0x78df00`) | at once |
| The terrain settings of the Effects page (`crates/benilla-world/src/terrain_stream.rs`) | at the next map load | at once |

## The first start

| What | 12340 | benilla |
|---|---|---|
| The agreement screens (`crates/benilla-app/src/glue/glue_mgr.rs`) | are shown until accepted | are skipped. The CVars that record an acceptance are left alone |
| The view distance, `farclip` (`crates/benilla-app/src/runtime/cvars/table.rs`) | is 777 on a processor it reads as faster than 1.5 GHz and 450 on any other (`0x76ba67`-`0x76ba96`). It misreads many newer ones as slow | is 777 on all, and the speed is not measured. A distance the player sets is kept in both |
