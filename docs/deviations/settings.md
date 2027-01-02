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

## First-run view distance

- **12340:** The first run sets `farclip` from the `VideoHardware` row and the processor's speed
  (`0x76b404`): on row 693, 777 above 1.5 GHz and 450 below (`0x76ba67`-`0x76ba96`). It takes the
  speed from the end of the processor's name (`0x86b600`), as in "3.60GHz". For a name without one
  it asks Windows, with room for four processors in the answer (`0x86b710`), and if that fails it
  takes the rate of its own timer (`0x86ae70`), which is far lower. So a new processor can count as
  a slow one: the reference install's `Logs/gx.log` has `cpuIdx: 0` for a Ryzen 5 5600X, which
  means 450.
- **benilla:** starts every machine at 777, the value for a fast processor, and does not measure the
  speed. Only the default differs: a `farclip` the player sets is saved and kept in both.
