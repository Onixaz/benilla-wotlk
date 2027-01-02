# Deviations

What 12340 does that benilla leaves out or does differently on purpose. Work not done yet is tracked
in issues, not here. The same fact stands in the code beside what it is about.

An address is where 12340 does it. A row without one says what the code's comment says of 12340, and
nobody has looked it up in the client for this page. Differences nobody can see or hear, such as
another random number generator, stay in the code alone.

| Page | What it lists |
|---|---|
| [Opcodes](deviations/opcodes.md) | the incoming opcodes benilla leaves undecoded |
| [Engine verbs](deviations/verbs.md) | the Lua functions and console commands it does not build |
| [DBC tables](deviations/dbc.md) | the tables it does not read |
| [Operating systems](deviations/os.md) | what differs on one system: the Mac build, keys, full screen |
| [Performance gates](deviations/performance.md) | the work it skips where 12340 does not |
| [Settings](deviations/settings.md) | defaults that differ, and benilla's own settings |
| [Interface](deviations/interface.md) | the stock interface, its Lua functions, text, nameplates and portraits |
| [Controls](deviations/controls.md) | the camera, targeting, movement and key bindings |
| [Graphics](deviations/graphics.md) | the world, weather, models and the screen |
| [Units and spell effects](deviations/units.md) | animation, effects and equipment |
| [Sound](deviations/sound.md) | what is heard, and when |
| [Network](deviations/network.md) | login, and what is sent and read |
| [Bugs in 12340](deviations/bugs.md) | the client's own bugs and unchecked values that it does not copy |

The rest are below.

## Model widgets

- **12340:** A `<Model>` widget draws its model in the UI pass at its pane's rect, with no cap on
  how many panes draw at once (`0x960240` queues `0x95fc30` for each).
- **benilla:** at most 32 panes draw at once (`UI_MODEL_FRAMES` in
  `crates/benilla-app/src/ui_host/portrait/mod.rs`); a pane past the pool draws nothing. Each pane's model
  frame camera is spawned up front on a render layer of its own, so the pool is fixed.

## Mouse look

- **12340:** A look turns by the Windows pointer: each move message reads how far the pointer is from
  the window's centre and puts it back (`0x86a627`-`0x86a661`), so the Windows pointer speed and
  acceleration scale the turn. The `mouseSpeed` slider sets that pointer speed for the whole system
  (`0x86a070`), and leaving the client restores the saved one (`0x869760`).
- **benilla:** on Windows and Linux takes the mouse's raw counts, which the pointer speed and
  acceleration do not touch, and `mouseSpeed` multiplies them inside the client. The turn is the
  same at the default Windows pointer speed with acceleration off and `mouseSpeed` at 1. The window
  library holds the pointer still during a look, so reading it needs a patched copy of the library
  for Windows alone, and a system-wide setting is not the client's to change. On macOS the turn
  follows the system pointer.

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

## File names

Benilla runs on several platforms, so a file name takes `/` and `\` alike wherever it is looked
up. 12340 takes both only where the name reaches the archives or Windows:

| Where the name goes | 12340 | benilla |
|---|---|---|
| The loose-file index (an open that allows the disk) | keys hold `\` from the folder walk, and the lookup keeps a `/` as it is (`0x430600` -> `0x425da0`, upper-casing a-z only, `0x88b68d`), so a `/` name misses the disk copy | takes `/` for `\` |
| The archives, after a miss | fall through with the disk bits cleared (`0x424a8f` -> `0x460ea0`; `0x45fa9b` skips the disk); the name hash folds `/` to `\` (`0x42c28b`-`0x42c28f`), so the archives' copy answers | the same |
| An absolute name (`\\…` or `X:…`) | skips the index; the install folder answers it with the whole name glued on, then with the part after the last `\`, then below `Data\` and the locale folder (`0x421d4d`-`0x421ee3`), then the archives (`0x4247c9`-`0x4247dc` -> `0x421cc0`, `0x421f10`). Only `\\` counts as a network name | `//`, `\/` and `/\` count as `\\` too, and the last part is the one after the last `\` or `/`. A name with one leading separator, such as `/home/…`, is no absolute name in either, and the index holds no key that starts with one, so the archives answer it |
| A `..` part in an absolute name | glued on unchecked (`0x421cc0` -> `0x433650` -> `GetFileAttributesExA`), so Windows folds `<install>\C:\..\..\x` to a file outside the install | finds nothing on disk, so no name from an addon leaves the install folder; the archives answer it. Only a part that is `..` as written: Windows reads `.` and `..` before it trims trailing dots and spaces and keeps three dots or more as a name, so `.. `, `...` and ` ..` are plain names, as in 12340. A security deviation, the same on every platform |
