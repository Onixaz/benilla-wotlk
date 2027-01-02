# Operating systems

Where benilla differs on one operating system.

## The Mac build

On macOS benilla answers as the Mac build of 12340: `IsMacClient()` is 1, the `platform="mac"` rows
of a binding file register, and the Mac build's own 23 verbs and 12 CVars exist
(`crates/benilla-ui/src/script/mac_client.rs`, `REGISTERED_MAC` in
`crates/benilla-app/src/runtime/cvars/table.rs`). What those verbs drive is left out, and the UI layer
(`crates/benilla-app/assets/ui/FrameXMLFixes.xml`) hides `GameMenuButtonMacOptions` and restores
`GameMenuFrame`'s height and `GameMenuButtonUIOptions`'s anchor so the game menu is the same on
every platform. The addresses in this table are the Mac build's.

| Verbs | Mac 12340 | What benilla answers | Why |
|---|---|---|---|
| `MovieRecording_IsSupported`, `MovieRecording_IsCursorRecordingSupported` | `0x508af0`, `0x508ba0` | `false`, the Mac client's answer on a machine below the recorder's requirements (`0x909f40`) | no movie recording |
| `MovieRecording_Toggle` | `0x511840` | shows `MOVIE_RECORDING_WARNING_REQUIREMENTS`, as on such a machine | no movie recording |
| `MovieRecording_Cancel`, `MovieRecording_SearchUncompressedMovie`, `MovieRecording_QueueMovieToCompress`, `MovieRecording_DeleteMovie` | `0x5088e0`, `0x508a50`, `0x508a90`, `0x508ac0` | nothing | no movie recording |
| `MovieRecording_IsRecording`, `MovieRecording_IsCompressing`, `MovieRecording_GetProgress`, `MovieRecording_GetTime`, `MovieRecording_GetMovieFullPath`, `MovieRecording_MaxLength` | `0x508910`, `0x508940`, `0x5089a0`, `0x508c00`, `0x508bd0`, `0x508d00` | the idle recorder's values | no movie recording |
| `MovieRecording_IsCodecSupported` | `0x508b20` | `false` for every codec | no QuickTime |
| `MusicPlayer_PlayPause`, `MusicPlayer_VolumeUp`, `MusicPlayer_VolumeDown`, `MusicPlayer_BackTrack`, `MusicPlayer_NextTrack` | `0x51c100`, `0x51c150`, `0x51c1a0`, `0x51c1f0`, `0x51c240` | nothing | no music player remote |

**`ReportBug`'s machine lines.** The bug report's processor, memory and host lines are read with
the `sysinfo` crate, and on Apple silicon, which 3.3.5a predates, the processor speed comes from
macOS's IOKit power manager table instead, as `sysinfo` reports none there.

## Keys, mouse and screen

| What | Where | 12340 | benilla |
|---|---|---|---|
| A key held with Super or Command (`crates/benilla-app/src/runtime/bindings.rs`) | every system | runs the key's own binding, as it knows no such modifier | runs none, so Cmd+Tab or Cmd+Q does nothing in the game |
| `F13` to `F24` (`crates/benilla-app/src/runtime/bindings/chord.rs`) | Windows, Linux | the Windows key table stops at `F12` | can be bound |
| A key whose letter is past U+00FF (`crates/benilla-app/src/runtime/bindings/layout.rs`) | Windows, macOS | gets a wrong name or none (Mac build: `0x8a40f`, `0x8a4aa`) | is named by its letter |
| A key the system gives no letter for (`crates/benilla-app/src/runtime/bindings/layout.rs`) | macOS, Linux | is dropped (Mac build: `0x8a4aa`) | keeps its US name |
| Keys of a Greek, Russian, Hebrew, Arabic or Thai layout (`crates/benilla-app/src/runtime/bindings/layout.rs`) | macOS | are read as the wrong letters (Mac build: `0x8a40f`) | are named by the Latin layout macOS pairs with it |
| Editing keys in a text box (`crates/benilla-app/src/ui_host/textinput/keymap.rs`) | macOS | are the client's own | are those of the system's text fields |
| Full screen (`crates/benilla-app/src/runtime/video.rs`) | macOS, Wayland | sets the monitor to the chosen size and rate (`0x68e250`) | is a window with no border at the monitor's own, and the refresh rate cannot be picked |
| Sines, arctangents and square roots in movement (`crates/benilla-movement/src/x87.rs`) | processors that are not x86 | come from the x86 instructions | are rounded from a finer result, so the last bits can differ |
