//! Weather sound: the `SMSG_WEATHER` id's `Weather.dbc` ambience kit (12340 stores it in slot 8
//! through `0x4c8610`, `-1` for none) is an input to the one zone-ambience channel, not a loop of
//! its own. The slot selector returns the weather kit while the inside flag is clear (written by
//! the area sound step through `0x4c8600`) and the lower slots' ambience while set, each swap a
//! 5.0 s crossfade: rain is replaced indoors, not ducked. The packet's `grade` drives rendering
//! only. The channel itself is `super::zone`'s.

use bevy::prelude::*;

use benilla_world::schedule::WorldStage;
use benilla_world::weather::WeatherMessage;

use super::zone_slots::ZoneSoundSlots;

/// Track the wire's weather sound kit into slot 8.
pub(super) fn track_weather_kit(
    mut slots: ResMut<ZoneSoundSlots>,
    mut msgs: MessageReader<WeatherMessage>,
) {
    for m in msgs.read() {
        // `0x526ad6`-`0x526ada`: a non-positive kit is `-1`, which the selector skips.
        let kit = if m.sound_id == 0 {
            -1
        } else {
            m.sound_id as i32
        };
        if slots.slots[crate::sound::zone_slots::SLOT_WEATHER].ambience
            [crate::sound::zone_slots::DAY]
            != kit
        {
            info!("weather sound kit {} (grade {:.2})", m.sound_id, m.grade);
            slots.set_weather_kit(kit);
        }
    }
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    // The weather's update runs in the world's (`0x78d170` at `0x7833f5`, inside `0x7831a0`),
    // after the zone sounds' idle reads the last one.
    app.add_systems(PostUpdate, track_weather_kit.in_set(WorldStage::Present));
}
