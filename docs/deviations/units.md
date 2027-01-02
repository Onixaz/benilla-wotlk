# Units and spell effects

What units and their spells show.

## Animation

| What | 12340 | benilla |
|---|---|---|
| A swing that misses (`crates/benilla-app/src/units/creature_anim/driver.rs`) | slows the whole body | slows the swing alone |
| A rider's animation from a spell (`crates/benilla-app/src/units/creature_anim/driver/play.rs`) | also plays on the mount (`0x71e43e`) | the rider keeps its seat, and the mount plays nothing |
| An animation at speed zero (`crates/benilla-world/src/rig_anim/player.rs`) | falls back to its first frame (`0x82713f`, `0x82716c`) | holds its frame |
| A breath while the last one plays (`crates/benilla-app/src/units/creature_anim/breath.rs`) | takes its place | is left out |

## Effects and equipment

| What | 12340 | benilla |
|---|---|---|
| An object's hung models (`crates/benilla-app/src/units/entities/art_kit.rs`) | come off with any other on those points, and go on one by one | only the last set comes off, and the new set goes on together |
| An effect placed on the ground (`crates/benilla-app/src/units/entities/dest_fx.rs`) | is turned by the caster's facing (`0x6f8c31`) | is not turned |
| An effect placed above or below the ground (`crates/benilla-app/src/units/entities/dest_fx.rs`) | finds floors and buildings (`0x7fc3d8`, `0x7fc46c`) | finds the terrain alone |
| A glow with a pulse rate (`crates/benilla-app/src/spell/aura_visual.rs`) | takes it from its row | takes none, as the one row that has it holds a colour there |
| A Mirror Image before the server answers (`crates/benilla-app/src/units/entities/mirror_image.rs`) | shows nothing | shows its plain body |
| A quest mark over a flight master (`crates/benilla-app/src/units/quest_markers/mod.rs`) | the last to arrive wins | the quest mark wins |
| A quest mark over a body still loading (`crates/benilla-app/src/units/quest_markers/mod.rs`) | keeps the size it got, for good | waits for the body |
| A vehicle's shot (`crates/benilla-app/src/units/vehicle/shot.rs`) | tests for a wall from the middle of the vehicle's box | tests from half its height |
