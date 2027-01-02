# Sound

What is heard, and when.

| What | 12340 | benilla |
|---|---|---|
| Loud sounds together (`crates/benilla-app/src/sound/limiter.rs`) | are summed and clip | are held down by a limiter, which `SoundOutputLimiter 0` turns off |
| A sound that loses its voice (`crates/benilla-app/src/sound/kit.rs`) | goes silent and comes back when it can be heard (512 channels, `0x87d9cb`) | stops. A loop may start again |
| Many copies of one sound (`crates/benilla-app/src/sound/kit.rs`) | have two groups, and move to the second after 400 ms (`0x87a68b`) | have one group for loops and one for the rest |
| The ear with no character (`crates/benilla-app/src/sound/mod.rs`) | stays where it was | is at the camera |
| Sound with the window in the back (`crates/benilla-app/src/sound/mod.rs`) | starts no new sound but music | starts them all, and mutes the output |
| A movie's sound (`crates/benilla-app/src/frames/movie.rs`) | is not under the master volume (`0x95e62c`) | is under it |
| Honor points lost (`crates/benilla-app/src/frames/honor.rs`) | plays a sound (`0x6da400`) | plays none |
| Ambience on a change of zone (`crates/benilla-app/src/sound/zone.rs`) | stops the old and starts the new in one call | starts the new when its file is read, a frame or more later |
