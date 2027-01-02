# Graphics

How the world, its models and the screen look.

## World and water

| What | 12340 | benilla |
|---|---|---|
| Distant water (`crates/benilla-world/src/liquid/surface.rs`) | flickers, as the frames of its art differ in brightness | has the frames evened. Magma and slime keep their pulse |
| Water in a building (`crates/benilla-formats/src/models/wmo/group.rs`) | takes its texture from each pool's own grid | takes it from the place, so two pools meet without a seam |
| Specks in water and magma (`crates/benilla-world/src/liquid/drift.rs`) | drift by the frame, twice as fast at 60 frames a second as at 30 | drift by the time, at the speed of 60 |
| Specks on a wide window (`crates/benilla-world/src/liquid/drift.rs`) | stop at a 90 degree cone, short of the sides past 21:9 | reach the window's sides |
| Splashes at the water's edge (`crates/benilla-world/src/sky_order.rs`) | are pulled toward the eye, onto the dry bank | stay on the water |
| Effects meant for the ground (`crates/benilla-world/src/ground_fx.rs`) | lie over it only with the flag `0x4` (`0x821f03`, `0x7e3aa0`) | lie over it with or without the flag, as a slope cuts a flat one off in a straight edge |
| A building batch with no second texture set (`crates/benilla-formats/src/models/wmo/group.rs`) | reads a null entry in the old table (`0x87307d`) | is drawn plain |
| A held shadow map (`crates/benilla-world/src/ext_shadow.rs`) | waits until its ground changes, so a body that comes later throws none | is drawn again after a while |
| A hidden unit's round shadow (`crates/benilla-app/src/units/blob_shadow.rs`) | is not there, as the unit is not loaded | is left out |
| The edge of the loaded ground (`crates/benilla-world/src/terrain_stream/window.rs`) | runs along chunks | runs along whole tiles, one chunk further out before one goes |

## Weather

| What | 12340 | benilla |
|---|---|---|
| How thick rain and snow fall (`crates/benilla-world/src/weather/precip/mod.rs`) | half as thick at 30 frames a second as at 60 | as thick at any frame rate as 12340's at 30 |
| The size of a snowflake (`crates/benilla-world/src/weather/precip/mod.rs`) | a number of pixels, so it shrinks on a big screen | the size it has on a screen 800 pixels tall |
| Weather seen from indoors (`crates/benilla-world/src/weather/precip/mod.rs`) | falls on unseen | stands still |

## Models and effects

| What | 12340 | benilla |
|---|---|---|
| Cards that face away from the eye (`crates/benilla-assets/src/model.rs`) | are lit from behind, by the camera's turn | are lit on the face they show |
| Particles inside one cloud (`crates/benilla-world/src/particles/quads.rs`) | are sorted back to front | keep the order they were made in |
| Ribbons that take light (`crates/benilla-world/src/ribbons.rs`) | are lit when the material lacks the flag `0x1` (`0x980cd5`-`0x980d03`) | are never lit |
| Scrolling textures of one model (`crates/benilla-world/src/doodad_anim/mat_anim.rs`) | each copy has its own phase | all copies scroll together |
| A body on a slope (`crates/benilla-app/src/units/entities/conform.rs`) | shrinks while it tilts, as two matrices are blended | turns rigid |
| A fading model with glass in it (`crates/benilla-world/src/zfill.rs`) | has every see-through batch drawn to depth first | has that only while it fades |

## Screen

| What | 12340 | benilla |
|---|---|---|
| Gamma (`crates/benilla-app/src/ui_host/gamma.rs`) | has no limit (`0x54ea90`) | is held to a range four times the slider's, as the picture would go black |
| Screenshots (`crates/benilla-app/src/runtime/screenshot.rs`) | carry a hidden mark in a JPEG (`0x4a8633`) | carry none |
| A screen size and rate the monitor lacks (`crates/benilla-app/src/runtime/video.rs`) | falls back to the device's own | keeps the size, at its best rate |
| A window that does not fit (`crates/benilla-app/src/runtime/video.rs`) | is fitted beside the taskbar | is fitted to the whole monitor |
