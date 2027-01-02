# Opcodes

Of the 610 incoming world opcodes 12340 registers a handler for (`reference/3.3.5a-opcodes.tsv`),
the ones benilla leaves undecoded on purpose. A test (`crates/benilla-protocol/tests/deviations.rs`)
holds this table to the decoder: an opcode with no parse arm must be listed under "Not decoded" or
be a known gap with an open issue, and a listed one must still have none.

The "AC sends" column says whether AzerothCore sends the opcode at all: "no" means it names it in
its opcode table and nowhere else, so no AzerothCore server ever sends it.

## Not decoded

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
