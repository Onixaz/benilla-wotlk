# Operating systems

Where benilla differs on some systems only, or because it runs on more than one. On macOS it is
compared with the Mac build of 12340, and an address from that build says so.

| What | Where | 12340 | benilla |
|---|---|---|---|
| Recording a movie (`crates/benilla-ui/src/script/mac_client.rs`) | macOS | records the game to a file (Mac build: `0x511840`) | records none. The key shows the message for a Mac below the requirements, and the recorder's functions answer as on one (Mac build: `0x909f40`) |
| The length of a recording when none runs (`crates/benilla-ui/src/script/mac_client.rs`) | macOS | is counted from a start time that was never set (Mac build: `0x508c00`) | is zero |
| The music player keys (`crates/benilla-ui/src/script/mac_client.rs`) | macOS | play, pause, skip and set the volume (Mac build: `0x51c100`) | do nothing |
| The Mac Options button on the game menu (`crates/benilla-app/assets/ui/FrameXMLFixes.xml`) | macOS | is shown | is hidden, as there is no recorder and no music player remote to set up |
| The processor speed in a bug report (`crates/benilla-app/src/frames/lua_api/calls.rs`) | Macs with Apple silicon | is its timer's rate (`0x86ae70`), which these newer processors do not have | is read from macOS's power manager |
| A key held with Super or Command (`crates/benilla-app/src/runtime/bindings.rs`) | every system | runs the key's own binding, as it knows no such modifier | runs none, so Cmd+Tab or Cmd+Q does nothing in the game |
| `F13` to `F24` (`crates/benilla-app/src/runtime/bindings/chord.rs`) | Windows, Linux | the Windows key table stops at `F12` | can be bound |
| A key whose letter is past U+00FF (`crates/benilla-app/src/runtime/bindings/layout.rs`) | Windows, macOS | gets a wrong name or none (Mac build: `0x8a40f`, `0x8a4aa`) | is named by its letter |
| A key the system gives no letter for (`crates/benilla-app/src/runtime/bindings/layout.rs`) | macOS, Linux | is dropped (Mac build: `0x8a4aa`) | keeps its US name |
| Keys of a Greek, Russian, Hebrew, Arabic or Thai layout (`crates/benilla-app/src/runtime/bindings/layout.rs`) | macOS | are read as the wrong letters (Mac build: `0x8a40f`) | are named by the Latin layout macOS pairs with it |
| Editing keys in a text box (`crates/benilla-app/src/ui_host/textinput/keymap.rs`) | macOS | are the client's own | are those of the system's text fields |
| Full screen (`crates/benilla-app/src/runtime/video.rs`) | macOS, Wayland | sets the monitor to the chosen size and rate (`0x68e250`) | is a window with no border at the monitor's own, and the refresh rate cannot be picked |
| Sines, arctangents and square roots in movement (`crates/benilla-movement/src/x87.rs`) | processors that are not x86 | come from the x86 instructions | are rounded from a finer result, so the last bits can differ |
