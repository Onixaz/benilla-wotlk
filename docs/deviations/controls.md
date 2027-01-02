# Controls

The camera, targeting, movement and key bindings.

## Camera

| What | 12340 | benilla |
|---|---|---|
| `ResetView` (`crates/benilla-app/src/player/camera_view.rs`) | changes no view's CVar (`0x6048a0`), so it is undone at the next start | writes the defaults to the CVars |
| The terrain tilt's ninety CVars (`crates/benilla-app/src/player/camera_dynamics.rs`) | `cameraTerrainTilt*`, by style and state | a table in the code, with the same defaults |
| The drunk sway and the camera's collision (`crates/benilla-app/src/player/camera_dynamics.rs`) | the collision sees the swayed eye | the sway is added after it |
| The wheel under the loading screen (`crates/benilla-app/src/ui_host/loading_screen/input.rs`) | zooms the hidden camera | does nothing |
| A vehicle's camera (`crates/benilla-app/src/units/vehicle/camera.rs`) | starts with the boarding move | starts as control changes, a moment before |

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

## Targeting and the cursor

| What | 12340 | benilla |
|---|---|---|
| TAB (`crates/benilla-app/src/target/scan.rs`) | takes units within 30 degrees of the character's facing up to 41 yd, and others up to 10 yd, the ones ahead first and then the nearest (`0x524fc0`, `0x524440`, `0x5131d0`). All must be in view (`0x524597`) | scores the units on the screen by how near the middle and the character they are, attackers first, and passes over the ones just tabbed |
| A left click on the ground with a spell held (`crates/benilla-ui/src/script/cursor.rs`) | keeps a spell, action, macro or pet action on the cursor | clears it |
| An attack order with no target named (`crates/benilla-app/src/spell/net.rs`) | takes the nearest enemy | takes the packet's target, and never one the player did not name |
| Walking to an enemy to hit it (`crates/benilla-app/src/player/approach.rs`) | goes astray on a moving deck | rides the deck |
| An action that waits for the character to stop (`crates/benilla-app/src/target/click.rs`) | waits for the next stop on the ground, so it can act long after | acts on the first frame the character stands still |

## Movement

| What | 12340 | benilla |
|---|---|---|
| A frame whose search for ground fails (`crates/benilla-app/src/net/motion/body.rs`) | moves the body with no collision (`0x75d3c0`) | holds the body where it was |
| Moves the server makes for our own character (`crates/benilla-app/src/player/wire_in.rs`) | wait in the queue other units' moves use | act as they arrive |
| The wait for the ground after an arrival (`crates/benilla-app/src/player/state.rs`) | does not exist | holds the character, its knockbacks and its time until the ground is there |
| The turn a unit in a talk makes on a deck (`crates/benilla-app/src/net/motion/facing.rs`) | reads a world bearing as the deck's (`0x7567ec`) | takes the deck's own turn off it |

## Key bindings

| What | 12340 | benilla |
|---|---|---|
| When they load (`crates/benilla-app/src/runtime/bindings.rs`) | after the addons (`0x52adec`), so `GetBindingKey` answers nil while one loads | before them when they are ready, as on a reload |
| A key held through a reload (`crates/benilla-app/src/runtime/bindings.rs`) | runs on | stops, until it is pressed again |
