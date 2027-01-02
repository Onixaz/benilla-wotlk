# Deviations

What 12340 does that benilla leaves out on purpose. Work not done yet is tracked in issues, not
here. Every other deviation is written where it lives, in the code beside the reference fact (a
CVar's `Deviates` row, a comment).

## Opcodes

Of the 610 incoming world opcodes 12340 registers a handler for (`reference/3.3.5a-opcodes.tsv`),
the ones benilla leaves undecoded on purpose. A test (`crates/benilla-protocol/tests/deviations.rs`)
holds this table to the decoder: an opcode with no parse arm must be listed under "Not decoded" or
be a known gap with an open issue, and a listed one must still have none.

The "AC sends" column says whether AzerothCore sends the opcode at all: "no" means it names it in
its opcode table and nowhere else, so no AzerothCore server ever sends it.

### Not decoded

| Opcode | Name | Why | AC sends |
|---|---|---|---|
| `0x39e` | `SMSG_VOICE_SESSION_ROSTER_UPDATE` | no voice chat | no |
| `0x39f` | `SMSG_VOICE_SESSION_LEAVE` | no voice chat | no |
| `0x3a2` | `SMSG_VOICE_SET_TALKER_MUTED` | no voice chat | no |
| `0x3b1` | `SMSG_VOICE_PARENTAL_CONTROLS` | no voice chat | no |
| `0x3da` | `SMSG_AVAILABLE_VOICE_CHANNEL` | no voice chat | no |
| `0x3e0` | `SMSG_COMSAT_RECONNECT_TRY` | no voice chat | no |
| `0x3e1` | `SMSG_COMSAT_DISCONNECT` | no voice chat | no |
| `0x3e2` | `SMSG_COMSAT_CONNECT_FAIL` | no voice chat | no |
| `0x3e3` | `SMSG_VOICE_CHAT_STATUS` | no voice chat | no |
| `0x3fc` | `SMSG_VOICESESSION_FULL` | no voice chat | no |
| `0x2f6` | `SMSG_MINIGAME_SETUP` | minigames not planned (#806) | no |
| `0x2f7` | `SMSG_MINIGAME_STATE` | minigames not planned (#806) | no |
| `0x3b6` | `SMSG_COMMENTATOR_STATE_CHANGED` | arena spectating not planned (#795) | no |
| `0x3b8` | `SMSG_COMMENTATOR_MAP_INFO` | arena spectating not planned (#795) | no |
| `0x3bb` | `SMSG_COMMENTATOR_PLAYER_INFO` | arena spectating not planned (#795) | no |
| `0x51c` | `SMSG_COMMENTATOR_SKIRMISH_QUEUE_RESULT1` | arena spectating not planned (#795) | no |
| `0x51d` | `SMSG_COMMENTATOR_SKIRMISH_QUEUE_RESULT2` | arena spectating not planned (#795) | no |
| `0x44a` | `SMSG_NOTIFY_DANCE` | dance studio not planned (#802) | no |
| `0x44c` | `SMSG_PLAY_DANCE` | dance studio not planned (#801) | no |
| `0x44f` | `SMSG_STOP_DANCE` | dance studio not planned (#800) | no |

## Engine verbs

Engine verbs that benilla does not build, because no 3.3.5a server can serve what they ask for or
the feature behind them is not planned. Some are called by the stock interface. Others only an
addon calls (#399).

- **Battle.net (Real ID).** 12340 talks to Battle.net over its own login, apart from the realm. A
  3.3.5a server has no Battle.net service, so 12340 itself answers as disconnected. benilla builds
  the verbs the stock interface reads unguarded with those answers: `BNConnected`,
  `BNFeaturesEnabled` and `BNFeaturesEnabledAndConnected` are false, and the friend, invite and
  block counts are 0 (`crates/benilla-ui/src/script/battle_net.rs`). The rest act on a Real ID
  friend, invite, conversation or block row, and with every count at 0 no such row exists.
- **The console screen.** benilla has no drop-down console: a console line comes in through
  `/console` and its output is a system line in chat. Of the console's own fourteen commands
  (`0x766240`-`0x766265`) only `repeat` is built (`crates/benilla-app/src/runtime/console.rs`); the
  thirteen that set the screen's look, size, font and history act on a screen benilla does not
  draw and are not registered.
- **Knowledge base.** The help frame downloads its articles over HTTP from a Blizzard web
  service, not from the realm: the setup request builds a `getKBSetup.xml` address for the locale
  (`0x550e10`). That service is gone and no 3.3.5a server stands in for it.
- **Voice chat.** Not planned: benilla has no voice chat (see the voice opcodes above). This covers the
  channel and party silence verbs: they send `CMSG_CHANNEL_SILENCE_ALL`, `CMSG_CHANNEL_UNSILENCE_ALL`
  and `CMSG_PARTY_SILENCE`, which are voice moderation.
- **Arena spectating, minigames and the dance studio.** Their packets are not decoded (see the
  opcodes above), so the `Commentator*`, minigame and `PlayDance` verbs have nothing to drive.

| Verb | 12340 | Why |
|---|---|---|
| `BNAcceptFriendInvite` | `0x5355c0` | no Battle.net |
| `BNCreateConversation` | `0x535ce0` | no Battle.net |
| `BNDeclineFriendInvite` | `0x535660` | no Battle.net |
| `BNGetBlockedInfo` | `0x53a540` | no Battle.net |
| `BNGetBlockedToonInfo` | `0x536970` | no Battle.net |
| `BNGetConversationInfo` | `0x536330` | no Battle.net |
| `BNGetConversationMemberInfo` | `0x53a150` | no Battle.net |
| `BNGetCustomMessageTable` | `0x535aa0` | no Battle.net |
| `BNGetFOFInfo` | `0x537240` | no Battle.net |
| `BNGetFriendInfo` | `0x539bf0` | no Battle.net |
| `BNGetFriendInfoByID` | `0x539cc0` | no Battle.net |
| `BNGetFriendInviteInfo` | `0x535180` | no Battle.net |
| `BNGetFriendToonInfo` | `0x539d70` | no Battle.net |
| `BNGetInfo` | `0x5343f0` | no Battle.net |
| `BNGetNumConversationMembers` | `0x536220` | no Battle.net |
| `BNGetNumFOF` | `0x5370d0` | no Battle.net |
| `BNGetNumFriendToons` | `0x5349f0` | no Battle.net |
| `BNGetSelectedBlock` | `0x536790` | no Battle.net |
| `BNGetSelectedFriend` | `0x537600` | no Battle.net |
| `BNGetSelectedToonBlock` | `0x536d40` | no Battle.net |
| `BNGetToonInfo` | `0x539f90` | no Battle.net |
| `BNInviteToConversation` | `0x535eb0` | no Battle.net |
| `BNIsBlocked` | `0x5364e0` | no Battle.net |
| `BNIsFriend` | `0x537950` | no Battle.net |
| `BNIsSelf` | `0x5378a0` | no Battle.net |
| `BNIsToonBlocked` | `0x536a90` | no Battle.net |
| `BNLeaveConversation` | `0x536030` | no Battle.net |
| `BNListConversation` | `0x53a300` | no Battle.net |
| `BNRemoveFriend` | `0x534ed0` | no Battle.net |
| `BNReportFriendInvite` | `0x535700` | no Battle.net |
| `BNReportPlayer` | `0x536e40` | no Battle.net |
| `BNRequestFOFInfo` | `0x53a660` | no Battle.net |
| `BNSendConversationMessage` | `0x536110` | no Battle.net |
| `BNSendFriendInvite` | `0x535380` | no Battle.net |
| `BNSendFriendInviteByID` | `0x535490` | no Battle.net |
| `BNSendWhisper` | `0x53a030` | no Battle.net |
| `BNSetAFK` | `0x5357a0` | no Battle.net |
| `BNSetBlocked` | `0x5365b0` | no Battle.net |
| `BNSetCustomMessage` | `0x535920` | no Battle.net |
| `BNSetDND` | `0x535860` | no Battle.net |
| `BNSetFocus` | `0x535c60` | no Battle.net |
| `BNSetFriendNote` | `0x534f80` | no Battle.net |
| `BNSetSelectedBlock` | `0x5366a0` | no Battle.net |
| `BNSetSelectedFriend` | `0x537510` | no Battle.net |
| `BNSetSelectedToonBlock` | `0x536c50` | no Battle.net |
| `BNSetToonBlocked` | `0x536b60` | no Battle.net |
| `KBArticle_BeginLoading` | `0x551d60` | no knowledge-base service |
| `KBArticle_GetData` | `0x551dd0` | no knowledge-base service |
| `KBArticle_IsLoaded` | `0x551da0` | no knowledge-base service |
| `KBQuery_BeginLoading` | `0x552580` | no knowledge-base service |
| `KBQuery_GetArticleHeaderCount` | `0x551bc0` | no knowledge-base service |
| `KBQuery_GetArticleHeaderData` | `0x551c00` | no knowledge-base service |
| `KBQuery_GetTotalArticleCount` | `0x551d10` | no knowledge-base service |
| `KBQuery_IsLoaded` | `0x551b90` | no knowledge-base service |
| `KBSetup_BeginLoading` | `0x551720` | no knowledge-base service |
| `KBSetup_GetArticleHeaderCount` | `0x5519f0` | no knowledge-base service |
| `KBSetup_GetArticleHeaderData` | `0x551a30` | no knowledge-base service |
| `KBSetup_GetCategoryCount` | `0x5518c0` | no knowledge-base service |
| `KBSetup_GetCategoryData` | `0x551900` | no knowledge-base service |
| `KBSetup_GetLanguageCount` | `0x551790` | no knowledge-base service |
| `KBSetup_GetLanguageData` | `0x5517d0` | no knowledge-base service |
| `KBSetup_GetSubCategoryCount` | `0x5523a0` | no knowledge-base service |
| `KBSetup_GetSubCategoryData` | `0x552440` | no knowledge-base service |
| `KBSetup_GetTotalArticleCount` | `0x551b40` | no knowledge-base service |
| `KBSetup_IsLoaded` | `0x551760` | no knowledge-base service |
| `KBSystem_GetServerNotice` | `0x551ff0` | no knowledge-base service |
| `KBSystem_GetServerStatus` | `0x551fd0` | no knowledge-base service |
| `ChannelSilenceAll` | `0x501250` | no voice chat |
| `ChannelSilenceVoice` | `0x501140` | no voice chat |
| `ChannelUnSilenceAll` | `0x501400` | no voice chat |
| `ChannelUnSilenceVoice` | `0x5012f0` | no voice chat |
| `ChannelVoiceOff` | `0x4fea90` | no voice chat |
| `ChannelVoiceOn` | `0x4fea70` | no voice chat |
| `DisplayChannelVoiceOff` | `0x4fead0` | no voice chat |
| `DisplayChannelVoiceOn` | `0x4feab0` | no voice chat |
| `IsVoiceChatAllowed` | `0x4fcc60` | no voice chat |
| `SetActiveVoiceChannelBySessionID` | `0x7db280` | no voice chat |
| `SilenceMember` | `0x52d9c0` | no voice chat |
| `UnSilenceMember` | `0x52daf0` | no voice chat |
| `VoiceGetCurrentCaptureDevice` | `0x7dafe0` | no voice chat |
| `VoiceGetCurrentOutputDevice` | `0x7daf90` | no voice chat |
| `VoicePushToTalkStart` | `0x511d20` | no voice chat |
| `VoicePushToTalkStop` | `0x511d20` | no voice chat |
| `CommentatorAddPlayer` | `0x56a640` | arena spectating not planned (#795) |
| `CommentatorEnterInstance` | `0x5696e0` | arena spectating not planned (#795) |
| `CommentatorExitInstance` | `0x5697b0` | arena spectating not planned (#795) |
| `CommentatorFollowPlayer` | `0x569b50` | arena spectating not planned (#795) |
| `CommentatorGetCamera` | `0x56a2a0` | arena spectating not planned (#795) |
| `CommentatorGetCurrentMapID` | `0x56a380` | arena spectating not planned (#795) |
| `CommentatorGetInstanceInfo` | `0x569520` | arena spectating not planned (#795) |
| `CommentatorGetMapInfo` | `0x5693e0` | arena spectating not planned (#795) |
| `CommentatorGetMode` | `0x569230` | arena spectating not planned (#795) |
| `CommentatorGetNumMaps` | `0x568730` | arena spectating not planned (#795) |
| `CommentatorGetNumPlayers` | `0x569820` | arena spectating not planned (#795) |
| `CommentatorGetPlayerInfo` | `0x569910` | arena spectating not planned (#795) |
| `CommentatorGetSkirmishMode` | `0x56af00` | arena spectating not planned (#795) |
| `CommentatorGetSkirmishQueueCount` | `0x56af60` | arena spectating not planned (#795) |
| `CommentatorGetSkirmishQueuePlayerInfo` | `0x56afc0` | arena spectating not planned (#795) |
| `CommentatorLookatPlayer` | `0x569cd0` | arena spectating not planned (#795) |
| `CommentatorRemovePlayer` | `0x56a860` | arena spectating not planned (#795) |
| `CommentatorRequestSkirmishMode` | `0x56ae50` | arena spectating not planned (#795) |
| `CommentatorRequestSkirmishQueueData` | `0x56ada0` | arena spectating not planned (#795) |
| `CommentatorSetBattlemaster` | `0x56aa10` | arena spectating not planned (#795) |
| `CommentatorSetCamera` | `0x56a0f0` | arena spectating not planned (#795) |
| `CommentatorSetCameraCollision` | `0x56ab70` | arena spectating not planned (#795) |
| `CommentatorSetMapAndInstanceIndex` | `0x569e50` | arena spectating not planned (#795) |
| `CommentatorSetMode` | `0x5690a0` | arena spectating not planned (#795) |
| `CommentatorSetMoveSpeed` | `0x56aaf0` | arena spectating not planned (#795) |
| `CommentatorSetPlayerIndex` | `0x569fa0` | arena spectating not planned (#795) |
| `CommentatorSetSkirmishMatchmakingMode` | `0x56ac90` | arena spectating not planned (#795) |
| `CommentatorSetTargetHeightOffset` | `0x56ac10` | arena spectating not planned (#795) |
| `CommentatorStartInstance` | `0x56a410` | arena spectating not planned (#795) |
| `CommentatorStartSkirmishMatch` | `0x56b0b0` | arena spectating not planned (#795) |
| `CommentatorToggleMode` | `0x569180` | arena spectating not planned (#795) |
| `CommentatorUpdateMapInfo` | `0x569340` | arena spectating not planned (#795) |
| `CommentatorUpdatePlayerInfo` | `0x5692a0` | arena spectating not planned (#795) |
| `CommentatorZoomIn` | `0x568770` | arena spectating not planned (#795) |
| `CommentatorZoomOut` | `0x568810` | arena spectating not planned (#795) |
| `GetMinigameState` | `0x5c55f0` | minigames not planned (#806) |
| `GetMinigameType` | `0x5c5500` | minigames not planned (#806) |
| `MakeMinigameMove` | `0x5c5550` | minigames not planned (#806) |
| `PlayDance` | `0x5761f0` | dance studio not planned (#801) |

## DBC tables

Of the 241 tables 12340 loads (`reference/3.3.5a-dbc.tsv`), the ones benilla does not read on
purpose because reading them would change nothing. Most are loaded at startup and never read
again, so leaving them out matches 12340. Unread tables that are open work are listed with their
issues in `NOT_READ` (`crates/benilla-formats/tests/dbc_coverage.rs`), not here.

| Table | Why |
|---|---|
| `AttackAnimKits` | 12340 loads it and never reads it |
| `AttackAnimTypes` | 12340 loads it and never reads it |
| `CreatureSpellData` | 12340 loads it and never reads it |
| `gtOCTRegenMP` | 12340 loads it as game table 8 and never evaluates that slot |
| `ItemCondExtCosts` | 12340 loads it and never reads it |
| `SheatheSoundLookups` | 12340 loads it and never reads it |
| `SoundEmitters` | 12340 loads it and never reads it |
| `SoundSamplePreferences` | 12340 loads it and never reads it |
| `SoundWaterType` | 12340 loads it and never reads it |
| `UISoundLookups` | 12340 loads it and never reads it |
| `VideoHardware` | the graphics defaults by video card (`0x76ba30`). Its newest cards are from about 2006 and cannot run benilla, so every card that can takes the fallback row, 693, whose values the CVar table already holds (`crates/benilla-app/src/runtime/cvars/table.rs`). 12340 also keeps the last run's row in the Windows registry and asks "Hardware changed. Reload default settings?" when it differs (`0x76b620`); here it never would, so benilla keeps no such record and never asks |
| `WorldChunkSounds` | the per-chunk zone sound override (`0x4cd870` builds it, `0x4c68e0` reads it on each location update) looks up a table that has no rows in 3.3.5a, so it never overrides anything |
| `WorldSafeLocs` | read only by the admin `worldport` console command (`0x407210`), not planned (#1119); the graveyard branch of `GetMapLandmarkInfo` (`0x545a30`) never runs, since the landmark builder (`0x546310`) never sets its flag |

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

## Performance gates

Gates 12340 does not have, kept because they cost less than what they skip. None hides anything
12340 would show on screen, but for a woken doodad's first particles and the shadow in the last row,
and none stops a rig 12340's culls set animating.

| Where | 12340 | benilla |
|---|---|---|
| Static doodads (`crates/benilla-scene/src/static_gx/cull.rs`) | tests each placement's sphere (`0x799980`) | bakes a 133 yd cell into one draw and tests the cell's box, so a kept cell draws the placements 12340 would have culled |
| A placed doodad out of its fade range (`crates/benilla-world/src/terrain_stream/spawn/dormancy.rs`) | keeps the model and leaves it off the animate list (the scene add returns at `0x791daf`, ahead of the set at `0x791e33`). Its sequence runs on, as its cursor is the scene's time less its start (`0x82f46a`-`0x82f4d8`), and its emitters step through the time away once it is listed again (`0x828ccc`-`0x828cfe`, `0x97acb0`) | takes its moving parts, bones, emitters and trails out of the world 12 yd past the range and makes them again 4 yd past it, so its sequence and particles start afresh, at the faint end of its fade. `WOW_DORMANT=0` turns this off |
| Terrain (`crates/benilla-scene/src/scene_draw/terrain.rs`) | draws each chunk of the render-chunk list by itself (`0x799e80`-`0x799ee2`) | draws a cell of 4 by 4 chunks as one mesh when the list names any of them |
| A kept model's batches (`crates/benilla-scene/src/scene_draw/views.rs`) | draws them all (`0x821c7f`) | drops the ones whose own box is off screen |
| A culled rig (`crates/benilla-app/src/units/creature_anim/lod.rs`) | unlinks the model at once (`0x823f10`) | stops posing it after half a second out of the list, so a camera swing costs no table moves |
| A hidden batch, or one of a unit or GameObject the culls left out (`crates/benilla-world/src/model_render/park.rs`) | leaves it in place (`0x793205` moves the model alone) | puts its mesh down after 30 frames undrawn, which takes it out of every per-mesh pass, and takes it up on the frame it is drawn again |
| A left-out doodad's batches (`crates/benilla-scene/src/model_visibility/mod.rs`) | not reached at all (`0x821a20` walks the linked models) | one walk in 32 tests each for range, fade and window, so the hidden ones put their meshes down |
| A culled body's shade (`crates/benilla-world/src/entity_shade.rs`) | samples it in every world object update (`0x7a06a0` at `0x7a1e44`) | keeps the sample running and writes the parts on the frame a cull keeps the body |
| A hidden body's room (`crates/benilla-world/src/interior.rs`) | links the body again on its every move, in view or not (`0x7804e9`, `0x7a1bde`) | tests one out of view only while a shadow map takes it, and then each half yard, so its shadow can change maps up to half a yard past a door, or a frame after it comes into a map's reach |

## Bugs in 12340

Where 12340's code does something other than what it is written to do, benilla does what the code
means and records the difference here.

### World map: an instance's entrance on its continent's zone grid

- **12340:** For an instance with no `WorldMapArea` row, the current-zone lookup (`0x547170`)
  carries the `Map.dbc` entrance to its continent and reads the `.zmp` cell under it, to open that
  zone. Before the read, its range test clamps each grid coordinate to [0, 1], stores it as a float
  and compares it back with the unrounded value (`0x547649`, `0x547661`). The client's x87 runs at
  double precision, so the test fails unless the coordinate is exactly a float. None of the 71
  entrances that land on a continent passes, so 12340 falls through to the zone walk, finds no zone
  for the instance's area and opens the continent: Outland in Hellfire Ramparts and the Underbog
  (`GetCurrentMapAreaID()` 467, `GetCurrentMapZone()` 0).
- **benilla:** runs the test in single precision, where it passes, and opens the zone the lookup is
  written to find: Hellfire Peninsula and Zangarmarsh. An instance whose `Map.dbc` entrance is zero
  (Tempest Keep) opens the cosmic map in both.
- **The Mac build:** opens the zone as benilla does: its copy of the lookup (`0x6286d0`, i386) works
  each coordinate out in SSE single precision (`0x628f38`–`0x628f65`) and compares the clamped value
  with it as floats (`0x629485` for x, `0x6295ff` for y), so the cell read at `0x62960e` is reached.

### Chat log: a channel notice's line

- **12340:** While `LoggingChat` is on, the chat add writes each channel notice
  (`CHAT_MSG_CHANNEL_NOTICE`, `CHAT_MSG_CHANNEL_NOTICE_USER`) to `WoWChatLog.txt` with the global
  string `CHAT_<TOKEN>_NOTICE` as the format. Earlier it prints the channel's `"%d. %s"` name into a
  stack buffer (`0x50a44e`); the log arm (`0x50aa65`–`0x50aaa9`) then passes that buffer's address,
  the sender and the target as the format's arguments. In enUS, `CHAT_YOU_JOINED_NOTICE` is `Joined
  Channel: |Hchannel:%d|h[%s]|h`, so the `%d` takes the buffer's address and the brackets the
  sender, which a notice leaves empty: 12340 logs `Joined Channel: |Hchannel:<address>|h[]|h`, with
  a stack address that changes from run to run.
- **benilla:** fills every `CHAT_<TOKEN>_NOTICE` in the log the way the chat window fills it for the
  same event (`ChatFrame.lua`: the channel number, arg8, for `%d` and the channel's display name,
  arg4, for `[%s]`, then the sender and target for a user notice), so the log reads `Joined Channel:
  |Hchannel:1|h[1. General - Stormwind City]|h`, the line the player saw.

### Chat: two channel lists at once

- **12340:** A `/chatlist` reply waits on its channel's record until every member's name is known
  (`0x5029c0`). One flag says that a list waits: a reply sets it (`0x505f15`), and any list that
  prints clears it (`0x502a27`), as does the next reply (`0x505e53`). The name answers print nothing
  while it is clear (`0x503f01`). So with the lists of two channels waiting, the second to be ready is
  never shown, and its members are added to that channel's next list.
- **benilla:** prints each list once its own names are known.

### Honor line: a victim with no side

- **12340:** The honor-gain line (`0x50b6d0`) names a ranked victim by the global string
  `PVP_RANK_<rank>_<side>`, printed into a stack buffer at `0x50b789`–`0x50b799`. The side comes
  from the victim's faction template group: 0 for the `0x4` bit, 1 for the `0x2` bit
  (`0x50b755`–`0x50b784`). When the template has neither bit, or no record (`0x50b76e`), the code
  jumps past the print (`0x50b787`) and still looks the buffer up as a global string name
  (`0x50b7b0`), so 12340 reads whatever the stack held.
- **benilla:** names such a victim with side 0. Every faction template a server sends for a player
  carries one of the two bits.

### Chat log: a language with no record

- **12340:** When a line's language is not the active player's default, the log arm prints its
  `[Language] ` header from the `Languages.dbc` record's name (`0x50abcb`–`0x50abeb`). It reads the
  name at `0x50abd6` without testing the record, and the lookup returns null for an id outside the
  table (`0x65c2ae`), so 12340 faults writing that log line.
- **benilla:** writes an empty name. Every language a server sends in chat has its record.

### Spells: a shapeshift form with no record

- **12340:** The stance and form check (`0x72bac0`) asks whether the caster's form is a true
  shapeshift (`0x721ca0`), which reads the form's `SpellShapeshiftForm.dbc` flags at `0x721cda` and
  `0x721ce5` without testing the record, so a form with no record faults. The check's own test for
  the missing record (`0x72bbad`) comes after that call.
- **benilla:** reads a missing record as no flags. Every form a server sends has its record.

### Vehicle: the ride loop after another passenger's anim

- **12340:** A seat's looping ride anim listens on the vehicle bone it plays on (`0x748fb5`). When
  another passenger's enter or exit anim on that bone ends, the end handler finds the listener still
  there and plays again, but the anim it hands on is the one that ended (`0x757396`-`0x7573c7`), so the
  vehicle repeats the enter or exit for as long as the first passenger stays.
- **benilla:** plays the seated passenger's ride loop again.

### Vehicle: a passenger that sits down

- **12340:** A seated passenger's stand state plays on its torso. At the end of SitGroundDown (96) the
  chooser asks which anim the torso holds (`0x71e233`, `0x8267e0`), is told 96, which the ended anim
  still names, and picks 96 again. On a seat with an upper anim the end plays that pick
  (`0x737d0c`-`0x737d16`), so the passenger sits down over and over.
- **benilla:** goes on to SitGround (97), as a unit out of a seat does.

### Vehicle: a passenger's loot kneel

- **12340:** A base re-pick of a unit that already kneels to loot offers no anim, to leave the kneel
  playing (`0x7242fb`, `0x7242fd`). For a seated passenger the re-pick turns no anim into anim 0
  (`0x73ac7e`-`0x73ac92`), and the Stand it plays clears the torso, so any re-pick while it loots ends
  its kneel.
- **benilla:** the kneel plays on, as on a unit out of a seat.

### Sound: a creature's body loop asked for again

- **12340:** A creature with a looping body sound (`CreatureSoundData.dbc` column 23) is asked for it
  whenever its display, mount, life or flags change (`0x7467f0`). While the loop already plays, the ask's
  first playing test (`0x746845`) jumps to the stop its refusals share (`0x7468da`), so the ask ends the
  loop; the second test, a few instructions later (`0x746863`), returns and leaves it (`0x7468f7`). Nothing
  asks again until the next change, so a creature with such a sound that mounts can fall silent.
- **benilla:** the loop plays on.

### Animation: a repeating Scale that overruns its end

- **12340:** When a looping animation group runs past its end within one tick, each animation takes its
  full effect back before the next pass starts. A Scale animation does it with its own step
  (`0x498150`), which divides each corner's distance from the origin by `1 - scale` instead of by the
  scale. So a repeating Scale of 2 draws upside down and oversized for that tick, and the shorter its
  duration, the more often.
- **benilla:** divides by the scale, so the tick shows the new pass alone.

### Animation: the Scale factor's warning

- **12340:** The XML loader's warning for a `scaleX` or `scaleY` under 0.001 passes the floor as a
  double to a `%d` (`0x49bd7f`, `0x49bde5`), so the log says "Value must be at least -755914244."
- **benilla:** prints 0.001.

### Animation: a flinch over a Knockdown

- **12340:** A creature's flinch is blended in over the bone's running anim (`0x736714`), which plays on
  under it. The play still reports that anim as cut (`0x832ab0` calls `0x8269c0` at `0x832d32`,
  whichever of the bone's two slots it fills), and the report drops the lock the anim held
  (`0x73bd3c`, `0x73bd4b`). On a model with no torso bone, where the flinch goes to the base
  (`0x7366b0`-`0x7366dd`), a Knockdown still playing refuses nothing more, and the next anim cuts it.
- **benilla:** the lock holds until the Knockdown ends or is cut.

### Animation: a death during a tier transition

- **12340:** While a takeoff, hover or landing transition plays, the base refuses every anim, a death
  too (`0x7386c7`), and the death's one play is lost. On a dead unit the base then refuses any anim but
  a dead one (`0x73864f`-`0x738661`), so the transition's own successor is refused as well and the unit
  dies with no death anim.
- **benilla:** plays the death at the transition's end.

### Profanity filter: a second match on a line

- **12340:** The masker leaves a word inside a colour run alone, so a link keeps its name, and ends
  that pattern's walk there (`0x509b23`-`0x509b2d`). It searches for each later match from the end of
  the one before (`0x509b7d`), which gives an offset from that point (`0x509b17`), but hands the
  colour test that offset with the start of the line (`0x509b1e`). So it asks about an earlier place
  than the match's own. A line that starts with a link and then has a word twice keeps the second
  one unmasked, as the place asked about is inside the link. A line with enough text ahead of a
  masked word and a link after it has the link's name masked, as the place is ahead of the link. The
  chat add's own copy of the walk does the same (`0x50a7ee`).
- **benilla:** asks about the match's own place, so every match outside a colour run is masked up to
  the first one inside.

### Duel countdown: a zero count

- **12340:** The countdown packet's handler (`0x5cfa50`) stores the count in whole seconds
  (`0x5cfa6f`) and calls the countdown's timer callback without testing it (`0x5cfa75`). The callback
  (`0x5cf870`) adds its line, takes one off the count (`0x5cf8cd`) and arms its next run a second on
  unless the count is now zero (`0x5cf8d4`). A packet under 1000 ms stores zero, so 12340 shows
  "Duel starting: 0", wraps the count below zero and shows a line every second (-1, -2, ...) until
  the duel completes or the world is left.
- **benilla:** shows no line and arms no timer for a zero count. A server sends 3000 ms.

### Duel countdown: a second packet while one runs

- **12340:** The handler (`0x5cfa50`) does not kill a countdown timer already armed, and the
  callback's arm only overwrites the stored handle (`0x5cf8e7`), so both timers stay queued and
  share the one count. The interleaved lines run it down twice as fast; the timer that takes it to
  zero stops (`0x5cf8d4`) and the other then shows 0 and counts on below zero as above. The duel's
  end kills only the timer whose handle is stored (`0x5cfae0`-`0x5cfaf4`).
- **benilla:** drops the running countdown when a new one arrives, so one timer counts the new
  packet's seconds down.

### `GetTradeSkillCooldown` across a clock tick

- **12340:** The cooldown history keeps a record whose time left, read against the OS clock
  (`0x807a7f`), is not negative (`0x807ae5`); the verb then reads the clock again (`0x5daa17`) and
  pushes the end less it as an unsigned count of milliseconds (`0x5daa24`-`0x5daa36`). When the
  clock ticks past the end between the two reads, the difference is -1 and the verb answers about
  4294967 seconds.
- **benilla:** answers nil for a cooldown already past its end at the call, and 0 at its end's
  millisecond.

### `EquipItemByName` with a slot name

- **12340:** The verb (`0x51cdb0`) takes its target slot as a number or as a slot name. A number is
  made 0-based (`0x51cf23`); a name's slot id is used as it is (`0x51cfb4`), so 12340 equips the
  item one slot past the one named: `HeadSlot` to the neck, `Trinket0Slot` to the second trinket,
  and `TabardSlot` (19) fails the range test (`0x51cfbf`) with "Invalid inventory dstSlot".
- **benilla:** makes a name 0-based as it does a number, so a name equips to the slot it names.

### Item tooltip: a token's bind line

- **12340:** The tooltip builder prints a token's (item class 10) bind line only when the requester
  guid it was handed equals the loot window's source (`0x627ef7`–`0x627f17`), so the loot window
  (`0x62e638`) shows it. A tooltip built from an id or a link hands it a zero requester (a chat link
  `0x62dbbc`, an unheld token `0x630750`), which equals the loot source only while no loot window is
  open, its guid then being 0. So 12340 shows "Binds when picked up" on a linked token, and drops it
  while any loot window is open.
- **benilla:** shows it on every tooltip built with a zero requester; a held token, whose requester
  is the player (`0x630789`), still shows none.

### Item tooltip: the charges of an item seen before you own it

- **12340:** A tooltip source that holds no item object passes the builder a cleared block, whose
  charges start at -1 (`0x50f5ef`, `0x50f611`), and the charges line prints the block's number without
  its sign (`0x62c2f6`, `0x62c333`). The loot window and a recipe's product put the template's number
  there first (`0x62e61d`, `0x62ec12`). A quest's items (`0x62e72f`), a loot roll (`0x630141`), an
  inspected unit's gear (`0x62e41f`), a dungeon reward (`0x630b35`, `0x630c22`) and a recipe's reagent
  (`0x62ed01`) do not, so an item with 5 charges reads "1 Charge" there and "5 Charges" in the bag.
- **benilla:** prints the template's number for all of them.

### GameObject tooltip: a drop item's late name

- **12340:** A GameObject's tooltip lists the quest drop items the object can hold. When such an
  item's record is not cached, the builder asks for it with the unit tooltip's callback (`0x626cb7`)
  where its other lookups leave the GameObject's (`0x61dce0`). The unit callback builds again only
  for the unit the tooltip shows (`0x61dde1`-`0x61ddf2`), and this one shows none, so the item's
  line stays missing until the object is hovered again.
- **benilla:** builds the tooltip again when the record lands, as for the object's other quest
  lines.

### Inventory verbs with a slot name

- **12340:** The inventory slot reader (`0x5e7c00`) behind `GetInventoryItemLink`,
  `GetInventoryItemID`, `GetInventoryItemTexture`, `GetInventoryItemQuality`,
  `GetInventoryItemCount`, `GetInventoryItemBroken`, `SocketInventoryItem`,
  `ShowInventorySellCursor`, `SetInventoryPortraitTexture` and the other verbs that take a slot
  makes a number 0-based (`0x5e7c2c`) but keeps a slot name's id (`0x5e7c9e`), so
  `GetInventoryItemLink("player", "HeadSlot")` reads the neck. `GetInventoryItemsForSlot` does the
  same in its own read (a number less one at `0x5e95e8`, a name's id kept at `0x5e967f`), listing
  what fits the slot after the one named.
- **benilla:** makes a name 0-based in both, as a number is, so a name reads the slot it names.

### `ListChannels`: the line's length check

- **12340:** `ListChannels` (`0x50dae0`) prints each joined channel as `[%d. %s] ` and packs it
  into a 3000-byte line, adding the line as `CHAT_MSG_CHANNEL_LIST` first when the entry would not
  fit. The fit test (`0x50db51`–`0x50db63`) takes the length of the string at the line's address
  plus the entry's length, where it means the line's length plus the entry's length. While the line
  is shorter than the entry, that reads past the line's end into stack bytes nothing wrote, so
  whether 12340 adds the line before that entry (an empty one, at the first) depends on what the
  stack held; once the line is longer, the test passes later than the 3000-byte limit means.
- **benilla:** compares the line's length plus the entry's length with 3000. Ten channels never
  reach it, so benilla lists them all on one line.

### Group chat: the battleground test with no map record

- **12340:** `SendChatMessage`'s `PARTY` check asks whether the current map is a battleground or
  an arena (`0x572f50`, `InstanceType` 3 or 4). When the map id is outside `Map.dbc`'s range
  (`0x572f5d`, `0x572f65` → `0x572f88`) or its row is missing (`0x572f74`), it still reads the
  instance type through the null record (`0x572f7c`), so 12340 faults. In the world the current
  map is always a `Map.dbc` row, so the fault is not reached.
- **benilla:** treats a map with no record as neither.

### Combat log: an entry queued behind a waiting one

- **12340:** A new combat log entry hides the spawn counter of a creature whose template has type
  flag `0x4000` (`0x74d210`, called at `0x74ff54` and `0x74ff5f`). When another entry is already
  waiting for a name, the queue returns before that step (`0x74ff39`–`0x74ff40`) and the send loop
  later sends the new entry as it is (`0x74fa1b`–`0x74fa25`), so that one `COMBAT_LOG_EVENT` shows
  the counter every other entry hides.
- **benilla:** hides it on every entry once its names are in.

### Combat log: a listener's `CombatLogClearEntries`

- **12340:** The send loop raises `COMBAT_LOG_EVENT_UNFILTERED` and `COMBAT_LOG_EVENT` for the
  entry at its cursor. A listener that calls `CombatLogClearEntries` recycles every entry
  (`0x751120`, `0x75113b` -> `0x750390`); each recycle moves the cursor on and the last sets it to
  null (`0x7503a8`). The loop then reads the cursor back and dereferences it (`0x74fa09` ->
  `0x74fa0f`), and passes it to the log file's pack while `LoggingCombat` is on (`0x74f9e3`), so
  12340 faults. Addons work around it by delaying the clear.
- **benilla:** ends the send loop when no entry is left; the next entry logs as the first.

### Combat log: recycling the waiting entry

- **12340:** When no entry is free, a new combat log entry recycles the oldest one once it is past
  `combatLogRetentionTime` (`0x750400`, `0x75043f` -> `0x750390`). If that entry is the one still
  waiting for a name, the recycle moves the send cursor to the next entry (`0x7503a0`–`0x7503b0`)
  and sends nothing. Only two places send after that: the queue, and only when no entry is waiting
  (`0x74ff39`–`0x74ff46`), and the waiting entry's own name callback (`0x74fe90`, `0x74ff01`). A
  next entry that already has its names has no callback and every new entry finds the cursor set,
  so `COMBAT_LOG_EVENT` and `COMBAT_LOG_EVENT_UNFILTERED` stop until a login or a
  `CombatLogClearEntries` nulls the cursor (`0x7503a8`). A name that never answers, such as a
  despawned pet's, is enough. Addons work around it by clearing the log.
- **benilla:** when the recycle moves the cursor onto an entry that has its names, sends from it at
  once and walks on to the next waiting entry, as the send loop does (`0x74fa09`–`0x74fa25`).

### `Minimap:PingLocation` on a minimap with no set size

- **12340:** `PingLocation` divides the Lua y by the frame's width slot and the Lua x by its height
  slot (`0x57ee5f`, `0x57ee71`) with no test. A minimap sized only by its anchors keeps 0 there, so
  the offsets are infinite or not a number, and that point is seated and sent in
  `MSG_MINIMAP_PING` (`0x57ef25`).
- **benilla:** divides by the frame's resolved span where the slot is 0, as `GetWidth` and
  `GetHeight` answer it (`0x49d436`), and pings the player's own point when that is 0 too.

### Minimap zoom: a zoom CVar past the six levels

- **12340:** The world entry copies the `minimapZoom` and `minimapInsideZoom` ints into the live
  indices as they are (`0x7f6957`–`0x7f696f`); both CVars register with no callback (`0x51dd07`,
  `0x51dd2c`), so nothing bounds them, where `SetZoom` clamps its index at 5 (`0x7f3afb`). The view
  radius (`0x7f3b90`) and the minimap's update (`0x7f5a95`, `0x7f5d86`) then index the six-entry
  zoom tables with it, so `minimapZoom 9` or `-1` reads the words around them: 9 outdoors takes the
  bits of the indoor table's 60.0 as a chunk count, 9 indoors a 0.25 yd radius, and `GetZoom`
  answers 9.
- **benilla:** clamps the CVar's int at the entry as `SetZoom` clamps a level, unsigned against 5,
  so 9 and -1 both land on 5.

### `CanShowResetInstances`: the last instance's terms read the current map

- **12340:** The predicate (`0x5194e0`) loads the current map's record (`[0xbd088c]`, `0x519514`)
  and returns nil while it is a dungeon or raid that resets (`0x519528`-`0x519540`). Its later
  terms are meant for the last instance left (`[0xbd0888]`): it checks that map has a row
  (`0x519548`-`0x519565`), then reads the type and reset time off the current map's record again
  (`0x519567`, `0x51957e`), which the first term has just ruled out, so the row never shows; with
  no current map row the read at `0x519567` goes through a null record.
- **benilla:** reads the last instance's record for those terms, so the SELF menu offers the reset
  after leaving a resettable instance, inside the 25 hours (`0x51959e`).

### Instance lines: a reason or flag with no text

- **12340:** `SMSG_INSTANCE_RESET_FAILED` (`0x50cda0`) prints a text for reasons 0-2 only; any other
  reason skips the print (`0x50ce2b`) and adds the uninitialized stack buffer as a system line
  (`0x50cea7`). `SMSG_INSTANCE_SAVE_CREATED` (`0x52bb10`) does the same for a flag past 1
  (`0x52bb61` -> `0x52bb8b`).
- **benilla:** adds no line for them.

### Mirror timers: a timer type with no bar

- **12340:** `SMSG_START_MIRROR_TIMER` past type 2 fires `MIRROR_TIMER_START` with the token
  `"UNKNOWN"` (`0x519c06` over `0x513e00`) and keeps no record (`0x519c2b`); the stock
  `MirrorTimer_Show` then indexes `MirrorTimerColors` with it and errors on the nil colour before
  its `Show()`, so no bar shows either way. The pause and stop arms fire the same way.
- **benilla:** drops the edge, firing nothing.

### Auto-repeat: a refused cast that is the running repeat ends twice

- **12340:** A local refusal (`0x808200`) of the running repeat's own cast cancels the repeat first
  (`0x8083c6` -> `0x807560`), which cancels every pending cast of that spell (`0x8075e2` ->
  `0x806440` -> `0x80646e`), the refused one among them: it ends, finishes and is released
  (`0x806358`, `0x806366` -> `0x8055a2`). The refusal then goes on with the released record
  (`0x808b4a`) and ends and finishes it again (`0x808b75`, `0x808b7f`), so one cast can signal
  `UNIT_SPELLCAST_FAILED_QUIET` and then `UNIT_SPELLCAST_FAILED`, and chain its next spell twice.
- **benilla:** leaves the refused cast out of the repeat's cancel, so it ends and finishes once.

### Targeting cursor: a stop whose caster is gone

- **12340:** The targeting stop (`0x809a60`) cancels the cursor's cast (`0x806200`), which looks
  the caster up (`0x80633b`) and, finding none, skips the cast's end (`0x806345` -> `0x80636e`).
  The stop clears the cursor's word only through that end (`0x7fee7c`-`0x7fee85`), so `[0xd3f4e4]`
  stays set: a pet cursor whose pet has gone stays up, and every later stop finds it again and skips
  again. It has two exits: a pick's send, finding the caster gone, clears the word
  (`0x80ad1f`-`0x80ad27`), and a new press re-arms it (`0x80d7f1`).
- **benilla:** clears the word at the stop all the same, firing no `UNIT_SPELLCAST_FAILED_QUIET`
  and no selection update; the repeat stop still runs (`0x806375`).

### Targeting cursor: a stop inside a stop's end

- **12340:** A targeting stop's cancel (`0x806200`) ends the cursor's cast (`0x806358` ->
  `0x7fecc0`), which signals `UNIT_SPELLCAST_FAILED_QUIET` (`0x7fee2c`) before it clears
  `[0xd3f4e4]` (`0x7fee85`). A listener's stop finds the same record there, `SpellStopTargeting`
  (`0x809e41`, `0x809e5b`) or `UseInventoryItem` with a cursor that takes no item (`0x5e8ab2` ->
  `0x5e8ac4` -> `0x809a60`), and cancels it again (`0x806200`), whose end signals again: a
  listener that stops on every `UNIT_SPELLCAST_FAILED_QUIET` recurses without bound.
- **benilla:** runs the nested stop of the record whose end is signalling without its signal: the
  word is cleared, the item release, the finish's chain and selection update and the repeat stop
  run as in 12340's nested stop (`0x806258`, `0x806366`, `0x806375`), and `SpellStopTargeting`
  still answers 1 (`0x809e7c`). A stop of a record a listener armed is signalled as any other.

### Screenshots: the outcome and a second capture in one second

- **12340:** The capture (`0x4a8570`) answers success when it read the frame's pixels
  (`0x4a86cd`-`0x4a86d3`, `0x4a8713`-`0x4a8719`), whatever the file write did, so the callback
  fires `SCREENSHOT_SUCCEEDED` for a write that failed (`0x512e34`). The file is named by the
  second (`0x4a85d7` -> `0x86d490`), so two captures in one second write the same file and the
  first is lost.
- **benilla:** fires `SCREENSHOT_FAILED` when the write fails, and names a second capture in the
  same second `_2`, a third `_3`.

### Falling path: where the drop starts

- **12340:** A path flagged `SPLINEFLAG_FALLING` (`0x200`), the server's corpse drop, takes its Z
  from a kept fall start less the fall from rest (`0x987d20`). The path install sets the flags
  (`0x98c77f`) and then calls the fall start (`0x98c872`), meant to set that start to the unit's
  Z, but the fall start returns at once on a falling path (`0x98838a` -> `0x9883dc`). The drop
  then starts from whatever start the unit last kept: its Z at creation (`0x98c5fa`), from its last
  movement status (`0x988990`) or a jump arc's take-off (`0x98ce89`). A unit that has since moved
  up or down snaps to that old height first, or lands on the spot.
- **benilla:** starts the drop from the unit's drawn Z when the path arrives (a created unit's
  from its path's first point), and sets the unit falling until it lands, as the fall start means
  to. The death clips still read the word 12340 has there, without FALLING: a corpse on such a
  path plays its impact at the end of its first clip, in the air, and no fall loop.

### Stopping transport: a turn back to the stop from the far leg

- **12340:** A transport with a stop (a non-zero `GAMEOBJECT_LEVEL`) whose GO state changes before
  95% of its leg keeps the leg and runs back along it (`0x710820`). The per-frame step ends such a
  turn once the car is back at rest (`0x7106f7`–`0x710722`) and puts it on the new state's leg
  (`0x70da40`). It tests for the stop only on the near leg under state 0 (`0x710702`–`0x710710`)
  and for path time 0 in every other case (`0x710718`). A car on the far leg (stop to end) turned
  back by state 0 comes to rest at the stop, which is never path time 0 (`0x7106bc` adds the stop),
  so its turn never ends: it keeps the far leg, the turn's start time and the path time it had
  covered. The next change back to the far state matches the kept leg and is dropped (`0x710846`),
  and the path time reads the stale clock forward (`0x71068d`): the car jumps as far along the far
  leg as all the time since the turn takes it, to the path's end once that is past the leg's
  length, with no ride.
- **benilla:** ends that turn at the stop as well (`LiftStops::settle`), so the car rests on the
  near leg and the next change runs the far leg from the stop.

### Mounted collision box: the radius compounds

- **12340:** The mounted box (`0x6d7720`) passes the setter (`0x6e9570`) a width of twice the
  current radius (`0x6d7882`–`0x6d7888`), not the display's `CollisionWidth` as the unmounted box
  does (`0x6d78c0`, `0x6d7a53`). The setter multiplies that width by the scale, so each call
  multiplies the radius by it again. It runs at the mount's model load (`0x73d8be`) and at every
  scale update while mounted (`0x72a5f1`). Seen in 12340 on a Human on the Brown Horse aura
  (458): radius 0.30555 at scale 1; 0.458325 at 1.5 (right); 0.91665 at 2, against 0.6111;
  still 0.91665 back at 1; and 0.687488 when mounting at 1.5, the scale applied twice. Only a
  dismount resets it.
- **benilla:** derives the radius afresh from the display's `CollisionWidth` and the scale at every
  box call, mounted or not, so the radius follows the scale both ways.

### `SelectAvailableQuest` and `SelectActiveQuest`: the row past the last

- **12340:** Both verbs take the 1-based row less one and refuse it only when it is above the
  greeting's row count (`0x58cc27`, `0x58cc2d`; `0x58ccb7`, `0x58ccbd`), where the title getters
  refuse it at the count (`0x58be6f`, `0x58be78`). Row count + 1 so passes: the verb reads the row
  after the last, which the greeting's clear left zeroed (`0x58b720`), sends
  `CMSG_QUESTGIVER_QUERY_QUEST` or `CMSG_QUESTGIVER_COMPLETE_QUEST` for quest 0 and sets the
  already-acted latch (`0x58cc99`, `0x58cd0d`), so the panel's real rows are refused until the next
  panel.
- **benilla:** refuses a row past the last as it refuses every other one out of range: nothing is
  sent and the latch stays clear.

### Nameplate cast bar: feeding a newly selected target

- **12340:** The target setter (`0x524bf0`) returns early when the new guid already matches the
  current target (`[0xbd07b0]`), then calls the nameplate cast feed (`0x524dc9` → `0x720e50`) on
  the newly selected unit before writing the new guid into `[0xbd07b0]` (`0x524f38`, after the
  clear at `0x524f2b`). Because `0x720e50` gates on `unit->guid == [0xbd07b0]` (`0x720e6d`–`0x720e82`),
  the call at `0x524dc9` can never succeed: targeting a unit that is already mid-cast leaves its
  nameplate cast bar hidden until the next cast write (delay, channel update, aura read, or plate
  re-bind).
- **benilla:** feeds the newly selected target's nameplate cast bar at the selection (`target_set_tail`),
  so targeting a unit mid-cast shows its cast bar at once.

### Occlusion volumes: bounds starting from the zero box

- **12340:** The volume-list build (`0x7cd850` calls `0x7ccd20` once, at `0x7cd87a`) min/maxes each
  static volume's vertices into the bounding box left in its table entry (`0x00af0048` onward, one
  box per 0x28-byte entry) rather than starting from a vertex. The boxes are zero in the image, so
  every box keeps the origin (`0x7ccd50`-`0x7ccdbc` only widens it with the vertices). The
  frustum box test at `0x7cd8d0` then treats the volume as reaching the origin, and a volume the
  view frustum misses can still be added when its box spans toward the origin.
- **benilla:** takes each volume's bounds from its vertices alone (`bounds_of`), so the box is the
  polygon's own and the frustum test culls it as written.

### Model batch transparency: a layer count above the material index

- **12340:** The scene animate's transparent pick reads a layered batch's base material at the
  batch's material index minus its layer count (`0x821f32`-`0x821f40`) with no check that the layer
  count is at most the index. A model whose layer count is larger gets a negative index and reads
  a blend mode from before the material array (`0x821f4c`). Shipped models keep the layer count at
  or below the index.
- **benilla:** a layer count above the index picks the batch's own material.

### Area query: a Map.dbc row that is absent or out of range

- **12340:** On a single-WMO map (`[0xcf08f4]` nonzero, `0x77fa06`), the position area query
  (`0x77fa00`) reads the current map's `Map.dbc` record for its area id: a map id outside the
  table's range clears the record pointer (`0x77fa1c`/`0x77fa24` -> `0x77fa33`), and an in-range
  slot holding no row loads a null pointer (`0x77fa2e`). Either way `0x77fa35` reads `[eax+0x18]`
  through it, a read of address `0x18`, where the code is written to fall to the zero test at
  `0x77fa38`/`0x77fa3a` and the terrain query at `0x77fa4a`. A loaded single-WMO map has its
  `Map.dbc` row, so the world does not reach the read.
- **benilla:** answers no map area id for a row absent or out of range and falls through
  (`0x77fa3a`).

### Zone step: a leaf whose parent zone has no AreaTable row

- **12340:** When the leaf's `AreaTable` row names a parent (`0x78f082` nonzero, `0x78f08a`), the
  zone step (`0x78f020`) fetches the parent's record through `0x65c290`, which returns null for
  an id outside the table's range (`0x65c2ae`) or with no row. `0x78f095` stores it and `0x78f097`
  reads `[ebx]` with no null test, so a leaf whose parent id names no row faults.
- **benilla:** takes the parent id as the zone id and treats a missing parent row as absent: its
  name is empty and a sound fallback naming it is 0.

### Water sounds: a liquid type with no LiquidType row

- **12340:** The water-sounds idle (`0x4d2390`) looks up each candidate's `LiquidType` record: an
  id outside the table's range clears the record pointer (`0x4d247b`/`0x4d2483` -> `0x4d2492`),
  and an in-range slot with no row loads null (`0x4d248d`). `0x4d2494` then tests its flags with
  `test BYTE PTR [esi+0x8],0x80`, a read of address `0x8` through null.
- **benilla:** drops the candidate when its liquid type has no record.

### Advanced sounds: the random offset leaves the slopes out

- **12340:** A sound whose `SoundEntriesAdvanced` row keeps hours moves them by a random offset
  drawn once (`0x4cb69e`). The window test adds it (`0x4c9cf0`), but the slopes read the row's
  hours without it (`0x4caa91`, `0x4caae3`). Moved early, the sound starts before its hour at the
  clamp's silence and is cut off at the window's end part way down; moved late, it starts part way
  up.
- **benilla:** moves the slopes with the window (`volume_at`).

### Spell effects: an advanced loop does not follow its unit

- **12340:** A spell effect attaches its kit's sound to its unit right after the play (`0x6f7fb6`),
  and the attach returns when the sound has no open channel (`0x4c5c91`). A loop with a
  `SoundEntriesAdvanced` row opens only at the next sound update, so it is never attached: it stays
  where it began while its unit walks away, where a plain loop goes along.
- **benilla:** moves the loop with its unit, a plain one's way.

### Spell effects: a repeating sound with no model never plays

- **12340:** An effect whose kit makes no model ends once its sound is not playing (`0x6fa367`,
  `0x6fa37c`). A sound whose `SoundEntriesAdvanced` row repeats on an interval opens only at a later
  sound update, so the effect ends first and takes the sound off the list unheard.
- **benilla:** keeps the sound until the unit's effects or the kit's are cleared, as a loop's is.

### Spell effects: a kit whose weapon effect sounds plays its sound twice

- **12340:** The effect that plays its kit's sound marks the kit's flags as sounded (`0x74485a`), and
  the later ones look at the mark (`0x6f986d`). The step that makes the weapon effects gets the flags
  by value (`0x745942` -> `0x73a6c0`), so its mark is lost: an effect made after it, or the unit's own
  play when there is none (`0x73b4c2`), sounds the kit again.
- **benilla:** sounds it once, from the weapon effect.

### Advanced sounds: a sound that leaves the list jumps to full volume

- **12340:** A channel's volume takes its hour's part from its listed sound (`0x4cb26f`) and 1.0 once
  the sound is off the list (`0x4cb277`). A sound taken off it while its channel rings or fades out
  part way up an hour slope jumps to full volume first.
- **benilla:** keeps the last volume to the channel's end.

### Object effects: a gone GameObject's loops sound on

- **12340:** A unit out of range or destroyed leaves its effect states at once (`0x735088`). A
  GameObject's disable (`0x7130a0`) leaves none, so its engine's loop sounds on where it stood until
  the object itself is freed (`0x745ffb`). The one loop its model's keys start has the same fault on
  a capture point and a destructible building: their disables (`0x70ca30`, `0x70b6e0`) do not stop it,
  as the animated types' does (`0x70c362`).
- **benilla:** ends them all with the object, as a unit's.

### Object effects: a gone unit's looping one-shot sounds on

- **12340:** The disable of a unit ends the sounds of its loop effects alone (`0x735088` ->
  `0x6f61d0`). A one-shot effect whose kit loops by its advanced row, as the wound kit 13813, sounds
  on where the unit stood until the unit itself is freed (`0x745ffb`).
- **benilla:** fades it out over the row's 3 s from the disable on.

### Sounds: a faded copy's end lets a kit double

- **12340:** A kit of flag `0x20` is refused while its number stands in a list (`0x4c6c63`). A stop
  takes the number out before the fade (`0x4c63de`), so the kit can play again at once, and the new
  copy puts it back. The end of the faded copy then takes it out again (`0x4c6325`), and a third copy
  sounds over the second.
- **benilla:** refuses the third while the second sounds.

### Terrain shadow query: a reduced bitmap's row stride

- **12340:** The shadow query (`0x7a06a0`) shifts the 0x3f-masked texel row and column right by the
  MHDR byte `0x30` shift (`0x7a07c5`, `0x7a07ce`) and steps rows by `8 >> shift` bytes
  (`0x7a07c7` `mov esi,0x8`, `0x7a07cc` `sar esi,cl`), so its byte index is
  `(8 >> shift) * (row >> shift) + ((col >> shift) >> 3)` (`0x7a07d0`-`0x7a07d8`). From shift 4
  the stride is zero, so every row reads bits `0..7` of the bitmap's first byte: texel `(3, 1)` at
  shift 4 reads bit 1. The bitmap's expansion (`0x7b7930`, called at `0x7b9995` with `64 >> shift`
  bits a row at `0x7b997f`-`0x7b9984`) packs the reduced map at `64 >> shift` bits a row, four bits
  a row at shift 4.
- **benilla:** indexes dense rows of `64 >> shift` bits, as `0x7b7930` packs them, and clamps a
  shift past 6 to one bit a row, so texel `(3, 1)` at shift 4 reads bit 13.

### A replaced cast's precast effects

- **12340:** The cast-state clear (`0x7fec00`) takes the cast whose precast kit leaves the unit's
  effect list (`0x7fec2f`). The start handler hands it the held cast over a hidden state
  (`0x805392`), but the new cast over a started one (`0x80545a`, `0x80545c`), so the new spell's kit
  is looked for, before it has played, and the held one's models and anims stay on. The held cast's
  own end does not take them either: its cast count and spell no longer match the state (`0x7fed8c`,
  `0x7fed96`).
- **benilla:** takes the held cast's precast kit off in both cases.

### `PickupPetAction` without control: a spell slot emptied with nothing picked up

- **12340:** The verb (`0x5d65c0`) clears the cursor (`0x5d6692`) and, holding nothing, hands the
  slot's action to the cursor setter (`0x5d66bf`), which refuses without player control
  (`0x520a80`: `[0xbcfb8c]` at `0x520a89`). The verb does not look at the refusal: for a spell
  slot it still empties the slot and sends it (`0x5d66c4`-`0x5d66d5` -> `0x5d64a0`), so a pickup
  while feared, charmed or possessed loses the ability from the pet bar, server-side, with nothing
  on the cursor.
- **benilla:** leaves the slot when the setter refuses: nothing is picked up and nothing is
  written. The clear and a held action's drop run as in 12340.

### World pick: a world frame collapsed or turned round

- **12340:** The pick's ray (`0x4f6450`) maps the point into the world frame's rect by dividing by
  its width and its height, untested (`0x4f646e`, `0x4f6485`), and refuses a result under 0 or over
  1 (`0x4f6490`, `0x4f649d`, `0x4f64ac`, `0x4f64b9`). With no width or no height, a point on the
  collapsed edge gives 0/0, which fails none of the four, so the ray is built from a value that is
  no number. With the right side left of the left one, or the top under the bottom, both
  differences are negative, so a point between the sides passes and picks through a mirrored view.
  Neither rect draws a world (`0x4f8f0d`, `0x4f8f1e`).
- **benilla:** casts no ray through a rect that draws no world.

### World ray: a doodad that was never drawn

- **12340:** The ray's test of a list of models (`0x81d040`) skips one whose last posed frame is
  still unset (`0x81d043`-`0x81d046`). So a doodad stops neither the camera, the pick nor the rain
  until the camera has looked at it once, and stops them from then on, on screen or not.
- **benilla:** a doodad stops a ray as soon as it is loaded.

### Water in a building: a slanted ray over its tiles

- **12340:** The ray's walk over a group's liquid tiles (`0x7c9230`, `0x7c9370`) lists, for each
  column, the tile in the row the ray enters it by. Where the row changed inside the column before,
  that column's tile in the new row is due too, but the walk lists the new column's in the old row
  (`0x7c92e8`, `0x7c9428`); only the last column is put right, after the loop (`0x7c933a`,
  `0x7c947b`). A slanted ray that meets the water in a tile left out passes through it.
- **benilla:** tests every tile the ray passes over.

### Chat bubble: a speaker behind the camera

- **12340:** The bubble's render (`0x56c340`) zeroes its point (`0x56c383`-`0x56c389`), has the
  speaker's place projected (`0x56c3be`) and seats the bubble unless the word of side flags is zero
  (`0x56c3c3`). It never sets that word, and the projection returns without writing it for a place
  behind the camera (`0x4f6db8`). What the stack held then decides: zero leaves the bubble where it
  was, anything else seats it on the world frame's bottom left corner (`0x56c4bb`).
- **benilla:** leaves the bubble where it was.

### World text: a world frame with no height

- **12340:** The world's lens takes its aspect as the world frame's width over its height, untested
  (`0x607d12`), so no height makes it infinite, and the projection built from it scales every place
  to the middle across (`0x6bf44f`-`0x6bf45c`). The world's floating numbers ask only whether the
  frame has a rect (`0x7e71c8`, `0x7e71cf`) and whether the place is off its left or right side
  (`0x7e7208`, `0x7e7210`), so with no world drawn (`0x4f8f1e`) each still shows, all of them in one
  column down the rect's middle.
- **benilla:** drops a number whose rect draws no world, as one off its sides.

### Scene cull: a moved building past the last bucket

- **12340:** Outdoors the render puts each moved building's exterior groups into the distance buckets
  from a list of their own (`0x792bd0`). A group at or past bucket 64 (`0x792d07`) leaves the whole
  loop (`0x792d0c`) where it means to skip that group, so every moved group after it on the list
  joins no bucket that frame and goes undrawn, however near.
- **benilla:** leaves out that one group and buckets the rest.

### Vehicle seats: a status relayed while a unit's move waits for its vehicle

- **12340:** While a unit off a path waits with its monster move for its vehicle's seat animation
  (`0x748073`), a movement status relayed for that unit is not taken. The status update returns at once
  (`0x6eb75f`-`0x6eb768`), before it writes the skew its callers pass it a slot for, and they queue
  the status for the receipt time plus that slot (`0x6ed9a8`, `0x6eda3d`-`0x6eda4f`; the same at
  `0x6ed95a`-`0x6ed97c` and `0x6edb11`-`0x6edb1c`). The slot still holds the pointer to the status,
  so the status waits for a stack address read as milliseconds. Until then nothing runs it but a
  flush of the queue, by the unit's next monster move, which first stands the unit where the status
  has it.
- **benilla:** drops the status, so the unit takes its seat, and later leaves it, from where it is.

### A relayed status naming a transport not held: a place on the old one read as the world's

- **12340:** A relayed status that names a transport with no object takes its unit off the one it
  has (`0x6ea378`) and fails there (`0x6ea415`). One the queue or a flush runs is then not written
  (`0x6ea9d0`), and nothing turns the unit's place back into the world: until its next status it
  stands at its old transport's local place as if that were a world one, near the map's origin. One
  due as it arrives has written its flags, place and facing before the change (`0x6eb8fa`,
  `0x6eb90b`, `0x6eb939`), so it stands at the new transport's local place read as the world's. A
  queued start or stop of a move, strafe, turn or ascent has changed the unit's flags before the
  refusal (`0x6efa73`), so it moves off from there.
- **benilla:** stands it where the old transport carried it, and writes no place or facing of the
  new one's; a refused start or stop does not move it. A unit whose first move is such a status, with
  no transport to leave, stands at the packet's own world place.

### A unit that changes transport on its path: the path's end and its final facing

- **12340:** A unit that boards, changes or leaves a transport with a path under way takes the path
  into the new frame (`0x98b96b` -> `0x98b770`). That carries the path's points, but not the end
  point kept beside them (`+0x1f8`), where the unit is put when the path runs out (`0x6eb10d`). It
  also puts the field of the final facing (`+0x10`) through the matrix as a point and then adds the
  turn to its first number as if it were an angle (`0x98b78d`, `0x98b7a4`), whatever the field
  holds: an angle, a point to look at or an object's guid. So the unit walks the right way and then
  jumps to the end's numbers read in the wrong frame, on a ship's deck far from the deck, and faces
  a wrong way.
- **benilla:** carries the end point with the path, turns an angle by the turn, carries a point
  through the matrix and leaves a guid alone.

### Scene cull: the invisible stalker in a building

- **12340:** The object prepare resets each model's draw byte every frame (`0x792ecc`), but the
  invisible stalker with no model hung on it leaves for the left-out list before that
  (`0x792e7d`). In a building the room walk still reads the byte (`0x7932c4`), finds the 2 it was
  made with (`0x7a0bfc`), draws the stalker once and sets the byte to 0 (`0x793362`). It then stays 0:
  the walk passes the stalker over, and the query that asks whether an object was drawn this frame
  (`0x77f0b0`), which the tab target, the nameplates and the chat bubbles ask, says yes for as long
  as it lives.
- **benilla:** neither draws it nor counts it as drawn, indoors as outdoors.

### Camera: a flying mount's height marker

- **12340:** Over a rider on a mount that may fly, the camera is raised by the height of the mount
  model's `$CFM` event (`0x600b42`, added at `0x604796`). The camera's update sets that height to
  zero every time (`0x600a29`) and reads it again only while the bit that says it was read is clear
  (`0x600b1f`), which it is after the camera's target is set anew (`0x606948`). So it holds for one
  update each time. The camera's height eases towards it for that long, and rises by about 0.01 yd
  for two frames, about twice a second while the unit moves.
- **benilla:** leaves the raise out, so the camera stays at the height it has in 12340 between those
  frames.

### Aura-state waiver: a creator chain that loops

- **12340:** The caster's aura-state waiver (`0x72aaf0`) walks `UNIT_FIELD_CREATEDBY` while the
  creator resolves to a known unit (`0x72ab10`-`0x72ab46`), with no check for a unit it already
  walked: a unit created by itself, or two units naming each other, loops for ever.
- **benilla:** ends the walk at the last unit before the first repeat and asks that unit's auras.

### Held weapons: a weapon field that changes on a model that hides weapons

- **12340:** A model whose `CreatureModelData.Flags` has `0x10` (a wolf, a bear, a gorilla) shows no
  weapon in its unit's hands: the two routines that hang one test the flag first (`0x72dbd2`,
  `0x72b802`). The handler for a creature's `UNIT_VIRTUAL_ITEM_SLOT_ID` changing (`0x725010`) hangs
  the new weapon itself (`0x725177`) with no such test. So a creature given another weapon while it
  stands in such a model shows it in its paw, until it sheathes or its model changes.
- **benilla:** keeps the weapon off there too.

### Quest markers: a unit back at its own size

- **12340:** The mark over a unit is scaled against the unit's scale, so that it keeps one size, and
  again at each step of a scale change (`0x724e06`, `0x724e4b`). The routine (`0x7444e0`) writes
  nothing when the scale it works out is 1 (`0x744580`), which is meant for a mark just hung. So for a
  unit that grew or shrank and comes back to scale 1, the mark keeps the step before the last.
- **benilla:** writes that last step too.

### Slider: a value set again

- **12340:** `Slider:SetValue` stores a value and runs `OnValueChanged` only where it moves from the
  held one by two `FLT_EPSILON` (`0x96c13c`–`0x96c151`). It rounds the value onto the slider's step
  first (`0x96bc10`) and compares that result as it is, before it is stored as a 32-bit float. On the
  step of 0.001 that nearly every slider has, the two differ by more than that at many values: 48
  rounds to 48.0000023 and is held as 48.0000038. So the same `SetValue(48)` runs `OnValueChanged`
  every time, and a handler that sets its own slider to a fixed value never ends.
- **benilla:** compares the value as it is stored, so a value set again runs nothing.
- **The Mac build:** does as benilla does: its copy of the setter (`0x81e140`, i386) works in SSE
  single precision, so the value it compares (`0x81e205`–`0x81e220`) is the one it stores.

### Light in a liquid: a `LightID` with no `LightParams` row

- **12340:** An eye in a liquid whose `LiquidType` row has a `LightID` takes its colours from that
  `LightParams` row. An id outside the table's range clears the record pointer (`0x7f330c`) and an
  in-range slot with no row loads null (`0x7f3307`). The colour fill (`0x7ecd80`) then reads the
  record's id through null (`0x7ebf50`). Every `LightID` in the shipped `LiquidType.dbc` has its row.
- **benilla:** lights the eye as for a liquid without a `LightID`, from the zone's underwater slot.

### Automatic walk: a turn that takes over from it

- **12340:** A Click to Move walk or a follow holds the forward bit `0x200000`, which only the walk's
  own stop lets go of (`0x71aee0`). Arming another mode clears the old one without that stop
  (`0x727422`-`0x727466`), and the modes that only turn, a tracking cast's (`0x806a55`) and the turn to
  an enemy in melee (`0x72b660`), have no walk to stop at their end (`0x72738b`). So a cast that
  tracks its target, started during a walk or a follow, leaves the character running on past it.
- **benilla:** lets go of forward as the turn takes over, so the character stops.

### Edit box: a negative letter cap

- **12340:** `SetMaxLetters` stores a negative number as it is (`0x976640`), and only 0 means no cap
  (`0x965b1a`). The trim compares the letter count with the cap signed (`0x965b4e`), so even an empty
  text is too long, and deletes from the end until it is not (`0x965ba3`-`0x965c0b`). An empty text
  still has 0 letters, so the loop never ends and the client hangs.
- **benilla:** keeps the number for `GetMaxLetters` and trims nothing, as with no cap.
