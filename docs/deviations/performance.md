# Performance gates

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

## Other savings

These can show, though rarely: each row says what is given up.

| What | 12340 | benilla |
|---|---|---|
| An item or name the server denied (`crates/benilla-app/src/items/mod.rs`) | asks again at each read, as it keeps no entry (`0x67cbd0`) | a reader that polls keeps the denial, or it would ask on every round trip |
| The macro icon lists (`crates/benilla-app/src/frames/macros/mod.rs`) | builds them at each start of the interface (`0x565840`) and frees them at its end (`0x566530`) | builds them at the first ask, about 0.6 s, and keeps them |
| The player's own fading body (`crates/benilla-world/src/model_fade.rs`) | draws it down to the last step of its fade (`0x606f90`) | hides it below 5%, as each faded part covers the screen when the camera is inside it |
| A building's rooms (`crates/benilla-scene/src/portal_walk/mod.rs`) | walks them all each frame | keeps the last walk while neither the building nor the viewer moved |
| A body on a slope (`crates/benilla-app/src/units/entities/conform.rs`) | works out the slope for every unit each frame | does it only while the model tilts |
| A missile's height over the ground (`crates/benilla-app/src/units/entities/missile/shape.rs`) | casts rays through the world (`0x6fffc0`) | reads the terrain's height once |
| Rain and snow (`crates/benilla-world/src/weather/precip/mod.rs`) | have no limit on drops | stop at a limit above the most ever measured |
| Sounds that cannot be heard (`crates/benilla-app/src/sound/advanced.rs`) | are played silent | are not opened |
| Terrain that is left behind (`crates/benilla-world/src/terrain_stream.rs`) | is released as it leaves the window | is kept one chunk longer, as reading it again costs more here |
