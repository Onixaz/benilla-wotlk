# DBC tables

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
