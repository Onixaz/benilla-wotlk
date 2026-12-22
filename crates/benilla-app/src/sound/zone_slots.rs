//! The eleven zone sound slots: per-slot music, intro, ambience and reverb ids written by the
//! setters (`0x4c86b0`, `0x4c86d0`, `0x4c8c90`, `0x4c8cf0`, `0x4c8d80`, `0x4c8600`, `0x4c8610`,
//! `0x4c8630`, `0x4c8fa0`) and selected by `0x4c86f0`, `0x4c88b0` and `0x4c8590`. Rows of
//! `WorldStateZoneSounds.dbc` drive slot 1 and slot 6 through `0x4cbe70`.
//!
//! One slot is 0x24 bytes: music kit ids at +0x0, silence minimum at +0x8, silence maximum at
//! +0x10, ambience kit ids at +0x18, reverb id at +0x20. Each day/night pair is `[day, night]`;
//! `-1` is unset, and a slot's music and ambience hold SoundEntries kit ids, its reverb a
//! `SoundProviderPreferences` id.

use std::collections::HashMap;

use bevy::prelude::*;

use benilla_formats::{
    AreaEntry, AreaSoundCatalog, WmoArea, WorldStateZoneSoundRow, WorldStateZoneSoundsCatalog,
};

use crate::world_state::WorldStates;

/// The slot array length: the selectors walk `i = 10` down to `0` (`0x4c85a0`, `0x4c8785`,
/// `0x4c8953` load `10`).
pub(crate) const SLOT_COUNT: usize = 11;
/// Slot 0: the area's own sound (`0x78e9a0`/`0x78eeb0`).
pub(crate) const SLOT_AREA: usize = 0;
/// Slot 1: the world-state override's music, ambience and reverb (`0x4cbe70`).
pub(crate) const SLOT_WORLD_STATE: usize = 1;
/// Slot 3: `SMSG_PLAY_MUSIC`'s pushed kit (`0x4c92b0`/`0x4c92f0`, cleared by `0x4c90c0` and
/// `0x4c93b0`).
pub(crate) const SLOT_AI_MUSIC: usize = 3;
/// Slot 5: the area's intro music (`0x78e9a0`/`0x78eeb0` pass 5).
pub(crate) const SLOT_AREA_INTRO: usize = 5;
/// Slot 6: the world-state override's intro music (`0x4cbe70` passes 6).
pub(crate) const SLOT_WORLD_STATE_INTRO: usize = 6;
/// Slot 8: the weather ambience (`0x4c8610`).
pub(crate) const SLOT_WEATHER: usize = 8;
/// Slot 9: the underwater ambience and reverb (`0x4c8630`, `0x4c86d0`).
pub(crate) const SLOT_UNDERWATER: usize = 9;
/// Slot 10: the screen effect's ambience and music (`0x4c8fa0`).
pub(crate) const SLOT_SCREEN_EFFECT: usize = 10;

/// The day index of each day/night pair.
pub(crate) const DAY: usize = 0;
/// The night index of each day/night pair; the time of day starts here.
pub(crate) const NIGHT: usize = 1;

/// The underwater ambience kit `0x4c8630` writes into slot 9.
pub(crate) const UNDERWATER_BED: i32 = 4209;

/// One slot (`0x24` bytes in the reference, laid out above).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ZoneSoundSlot {
    /// `SoundEntries` kit ids, `-1` unset.
    pub(crate) music: [i32; 2],
    /// Silence/interlude lengths; ZoneMusic rows carry ms, intro rows minutes.
    pub(crate) silence_min: [i32; 2],
    pub(crate) silence_max: [i32; 2],
    /// `SoundEntries` kit ids, `-1` unset.
    pub(crate) ambience: [i32; 2],
    /// `SoundProviderPreferences` id, `-1` unset.
    pub(crate) reverb: i32,
}

impl Default for ZoneSoundSlot {
    fn default() -> Self {
        Self {
            music: [-1, -1],
            silence_min: [0, 0],
            silence_max: [0, 0],
            ambience: [-1, -1],
            reverb: -1,
        }
    }
}

/// The clock and enables the music setter's selector tail (`0x4c8d80`) reads.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MusicContext {
    /// The client clock, in seconds.
    pub(crate) now: f64,
    /// `Sound_EnableAllSound` and `Sound_EnableMusic` on, no movie playing.
    pub(crate) music_on: bool,
    /// `Sound_ZoneMusicNoDelay`.
    pub(crate) no_delay: bool,
}

/// What `0x4c88b0` returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DesiredMusic {
    /// Kit 0, type left at the caller's default (13): no slot carries music.
    None,
    /// Kit 0, type 14: music off, all sound off or a movie playing.
    Off,
    /// Kit `-1111`, type 12: a slot 0/1/2 track waits out its silence interval.
    Delay,
    /// The selected slot's kit.
    Kit {
        kit: u32,
        kind: usize,
        silence_min: u32,
        silence_max: u32,
    },
}

impl DesiredMusic {
    /// The integer the music selector (`0x4c88b0`) returns (kit id, 0 or `-1111`).
    pub(crate) fn kit_id(self) -> i32 {
        match self {
            Self::Off | Self::None => 0,
            Self::Delay => -1111,
            Self::Kit { kit, .. } => kit as i32,
        }
    }

    /// The slot type the reference writes to `*type` (13 is the caller's initial value).
    pub(crate) fn kind(self) -> usize {
        match self {
            Self::Kit { kind, .. } => kind,
            Self::Delay => 12,
            Self::Off => 14,
            Self::None => 13,
        }
    }
}

/// What `0x4c86f0` returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DesiredAmbience {
    /// `SoundEntries` kit id, 0 for silence.
    pub(crate) kit: i32,
    /// The slot picked; `Some(14)` when the selector is off and `None` when no slot carries one.
    pub(crate) kind: Option<usize>,
}

/// The eleven slots and the runtime music globals (`0xb4aab0` and neighbours) the selectors read.
#[derive(Resource, Clone, Debug, PartialEq)]
pub(crate) struct ZoneSoundSlots {
    pub(crate) slots: [ZoneSoundSlot; SLOT_COUNT],
    /// `0xb4aa94`, written by `0x4c8600`; hides slots 8 (weather) in the ambience and reverb
    /// selectors.
    pub(crate) player_inside: bool,
    /// `0xac3878`, written each idle by `0x4c9910` before selecting: `DAY` or `NIGHT`.
    pub(crate) time_of_day: usize,
    /// The music pair's playing SoundEntries kit (`0x4c6410`), `None` when its sound is not
    /// playing.
    pub(crate) music_playing: Option<u32>,
    /// The music pair's current slot type (`0x4c5ce0`): the current sound's stored type, kept
    /// after it stops.
    pub(crate) music_current_kind: usize,
    /// `0xb4aaa0`, in seconds; 0 is elapsed (the silence-delay test `0x4c87d0`).
    pub(crate) next_music_time: f64,
    /// `0xb4acd0`, keyed by SoundEntries kit id; missing reads 0.
    pub(crate) intro_next_valid: HashMap<u32, f64>,
    /// The intro cooldown array length (`SoundEntries` max id + 1, `0x4c9330`).
    pub(crate) intro_table_len: u32,
    /// `0xb4aa98`: the last underwater flag `0x4c8630` stored.
    pub(crate) camera_underwater: bool,
}

impl Default for ZoneSoundSlots {
    fn default() -> Self {
        Self {
            slots: [ZoneSoundSlot::default(); SLOT_COUNT],
            player_inside: false,
            time_of_day: NIGHT,
            music_playing: None,
            music_current_kind: 13,
            next_music_time: 0.0,
            intro_next_valid: HashMap::new(),
            intro_table_len: u32::MAX,
            camera_underwater: false,
        }
    }
}

/// The clock and music enables a setter's `0x4c8d80` tail reads, from whatever the caller has.
pub(crate) fn music_context(
    now: f64,
    config: Option<&crate::sound::SoundConfig>,
    movie: Option<&crate::ui_movie::MoviePlaying>,
) -> MusicContext {
    MusicContext {
        now,
        music_on: config.is_none_or(|c| c.music_on(movie.is_some_and(|m| m.is_playing()))),
        no_delay: config.is_some_and(|c| c.zone_music_no_delay),
    }
}

/// `0x4cc1b0`: the `WorldStateZoneSounds.dbc` rows in file order, copied into the override list.
#[derive(Resource, Default, Debug, Clone, PartialEq, Eq)]
pub(crate) struct ZoneSoundOverrides(pub(crate) Vec<WorldStateZoneSoundRow>);

impl ZoneSoundOverrides {
    /// `0x4cc1b0`: copy each row's eight fields in file order.
    pub(crate) fn from_catalog(cat: &WorldStateZoneSoundsCatalog) -> Self {
        Self(cat.rows().to_vec())
    }
}

/// The four ids `0x4cbe70` matches a row against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WorldStateSoundIds {
    /// Zone row id (argument 0 of `0x4cbe70`).
    pub(crate) zone: i32,
    /// Leaf area row id, 0 when the leaf is its own zone (argument 1).
    pub(crate) area: i32,
    /// Whole-WMO `WMOAreaTable` row id (argument 2).
    pub(crate) wmo_area: i32,
    /// Claimed group's `WMOAreaTable` row id (argument 3).
    pub(crate) wmo_group_area: i32,
}

impl ZoneSoundSlots {
    /// `0x4c86b0`: write a slot's `SoundProviderPreferences` id; the reverb apply
    /// (`0x4d2050`) is the reverb system's read of [`Self::desired_reverb`].
    pub(crate) fn set_reverb(&mut self, kind: usize, reverb: i32) {
        self.slots[kind].reverb = reverb;
    }

    /// `0x4c86d0`: write slot 9's `SoundProviderPreferences` id.
    pub(crate) fn set_underwater_reverb(&mut self, reverb: i32) {
        self.slots[SLOT_UNDERWATER].reverb = reverb;
    }

    /// `0x4c8600`: store the inside flag the ambience and reverb selectors read.
    pub(crate) fn set_player_inside(&mut self, inside: bool) {
        self.player_inside = inside;
    }

    /// `0x4c8610`: write the weather ambience kit into slot 8 (both phases).
    pub(crate) fn set_weather_kit(&mut self, kit: i32) {
        self.slots[SLOT_WEATHER].ambience = [kit, kit];
    }

    /// `0x4c8630`: store the underwater flag, write slot 9's underwater bed and report whether it
    /// changed: the flag `0x4c865c` stores at `0xb4aa9c` is the one the ambience transition reads.
    pub(crate) fn set_underwater_status(&mut self, underwater: bool) -> bool {
        let changed = underwater != self.camera_underwater;
        self.camera_underwater = underwater;
        let kit = if underwater { UNDERWATER_BED } else { -1 };
        self.slots[SLOT_UNDERWATER].ambience = [kit, kit];
        changed
    }

    /// `0x4c8c90`: resolve a `SoundAmbience` row into the slot's two kit ids; a missing row
    /// writes `-1`.
    pub(crate) fn set_ambience_id(
        &mut self,
        areas: Option<&AreaSoundCatalog>,
        kind: usize,
        id: i32,
    ) {
        let slot = &mut self.slots[kind];
        match u32::try_from(id)
            .ok()
            .and_then(|id| areas.and_then(|a| a.ambience_row(id)))
        {
            Some(row) => {
                slot.ambience = [row.kits[0] as i32, row.kits[1] as i32];
            }
            None => slot.ambience = [-1, -1],
        }
    }

    /// `0x4c8cf0`: resolve a `ZoneIntroMusicTable` row into the slot's music and minimum delay;
    /// a missing row clears the music and silence fields. A found row leaves `silence_max`.
    pub(crate) fn set_intro_music_id(
        &mut self,
        areas: Option<&AreaSoundCatalog>,
        kind: usize,
        id: i32,
    ) {
        let slot = &mut self.slots[kind];
        match u32::try_from(id)
            .ok()
            .and_then(|id| areas.and_then(|a| a.intro(id)))
        {
            Some(row) => {
                let kit = row.sound_id as i32;
                slot.music = [kit, kit];
                let delay = row.min_delay_minutes as i32;
                slot.silence_min = [delay, delay];
            }
            None => {
                slot.music = [-1, -1];
                slot.silence_min = [0, 0];
                slot.silence_max = [0, 0];
            }
        }
    }

    /// `0x4c8d80`: resolve a `ZoneMusic` row into the slot's music and silence intervals; a missing
    /// row clears the music and intervals and, for a positive id, clears the music delay. A found
    /// row resets the delay when the desired kit moved off the playing one.
    pub(crate) fn set_music_id(
        &mut self,
        areas: Option<&AreaSoundCatalog>,
        kind: usize,
        id: i32,
        cx: MusicContext,
    ) {
        let row = u32::try_from(id)
            .ok()
            .and_then(|id| areas.and_then(|a| a.zone_music(id)));
        let Some(row) = row else {
            let slot = &mut self.slots[kind];
            slot.music = [-1, -1];
            slot.silence_min = [0, 0];
            slot.silence_max = [0, 0];
            if id > 0 {
                self.next_music_time = 0.0;
            }
            return;
        };
        {
            let slot = &mut self.slots[kind];
            slot.music = [row.sounds[0] as i32, row.sounds[1] as i32];
            slot.silence_min = [row.silence_min[0] as i32, row.silence_min[1] as i32];
            slot.silence_max = [row.silence_max[0] as i32, row.silence_max[1] as i32];
        }
        let desired = self.desired_music_kit(cx.music_on, cx.now, cx.no_delay);
        let playing = self.playing_kit();
        if desired.kit_id() != playing && (kind > 2 || desired.kit_id() != -1111) {
            self.next_music_time = 0.0;
        }
    }

    /// `0x4c8fa0`: write the screen effect's ambience and music ids into slot 10.
    pub(crate) fn set_override_zone_sounds(
        &mut self,
        areas: Option<&AreaSoundCatalog>,
        ambience_id: i32,
        music_id: i32,
        cx: MusicContext,
    ) {
        self.set_ambience_id(areas, SLOT_SCREEN_EFFECT, ambience_id);
        self.set_music_id(areas, SLOT_SCREEN_EFFECT, music_id, cx);
    }

    /// `0x4c92b0`: `SMSG_PLAY_MUSIC`'s play writes the pushed kit into slot 3 (both phases),
    /// clearing its intervals, ambience and reverb.
    pub(crate) fn play_ai_music(&mut self, kit: i32) {
        let slot = &mut self.slots[SLOT_AI_MUSIC];
        slot.music = [kit, kit];
        slot.silence_min = [0, 0];
        slot.silence_max = [0, 0];
        slot.ambience = [-1, -1];
        slot.reverb = -1;
    }

    /// `0x4c92f0`: clear slot 3's music, intervals, ambience and reverb.
    pub(crate) fn stop_ai_music(&mut self) {
        let slot = &mut self.slots[SLOT_AI_MUSIC];
        slot.music = [-1, -1];
        slot.silence_min = [0, 0];
        slot.silence_max = [0, 0];
        slot.ambience = [-1, -1];
        slot.reverb = -1;
    }

    /// `0x4c90c0` (slot 3's finished callback) and `0x4c93b0`: clear slot 3's music, intervals,
    /// ambience and reverb.
    pub(crate) fn clear_ai_music(&mut self) {
        self.stop_ai_music();
    }

    /// The playing kit (`0x4c6410`), 0 when no sound plays.
    fn playing_kit(&self) -> i32 {
        self.music_playing.unwrap_or(0) as i32
    }

    /// `0x4c87d0`: slots 0, 1 and 2 answer to the silence delay; every other slot is always
    /// elapsed.
    fn zone_music_delay_elapsed(&self, kind: usize, now: f64, no_delay: bool) -> bool {
        if !matches!(kind, 0..=2) {
            return true;
        }
        no_delay || now >= self.next_music_time
    }

    /// `0x4c8830`: an intro slot (5, 6, 7) plays only when the kit is not the playing one, the
    /// pair is not already on an intro, the kit is in range and its delay has run out.
    fn intro_music_ok_to_play(&self, kit: u32, kind: usize, now: f64) -> bool {
        if kit as i32 == self.playing_kit() || !matches!(kind, 5..=7) {
            return true;
        }
        if matches!(self.music_current_kind, 5..=7) {
            return false;
        }
        if kit >= self.intro_table_len {
            return false;
        }
        let next = self.intro_next_valid.get(&kit).copied().unwrap_or(0.0);
        now >= next
    }

    /// `0x4c88b0`: walk slots 10 down to 0 for the day's music. While a music slot plays an intro
    /// (5, 6, 7) the playing kit holds; slots 0-2 wait out the silence delay (`-1111`); intro slots
    /// test their cooldown.
    pub(crate) fn desired_music_kit(
        &self,
        music_on: bool,
        now: f64,
        no_delay: bool,
    ) -> DesiredMusic {
        if !music_on {
            return DesiredMusic::Off;
        }
        let tod = self.time_of_day;
        for i in (0..SLOT_COUNT).rev() {
            if matches!(i, 5..=7)
                && self.music_playing.is_some()
                && matches!(self.music_current_kind, 5..=7)
            {
                // `0x4c89aa` tests `i == 8` here, unreachable for i in {5, 6, 7}.
                if i == 8 && self.player_inside {
                    continue;
                }
                return DesiredMusic::Kit {
                    kit: self.music_playing.unwrap_or(0),
                    kind: self.music_current_kind,
                    silence_min: 0,
                    silence_max: 0,
                };
            }
            let slot = &self.slots[i];
            let kit = slot.music[tod];
            if kit < 0 {
                continue;
            }
            if !self.zone_music_delay_elapsed(i, now, no_delay) {
                return DesiredMusic::Delay;
            }
            if !self.intro_music_ok_to_play(kit as u32, i, now) {
                continue;
            }
            return DesiredMusic::Kit {
                kit: kit as u32,
                kind: i,
                silence_min: slot.silence_min[tod].max(0) as u32,
                silence_max: slot.silence_max[tod].max(0) as u32,
            };
        }
        DesiredMusic::None
    }

    /// `0x4c86f0`: walk slots 10 down to 0 for the day's ambience; slot 8 is skipped while
    /// inside; an unset (`-1`) slot is skipped, kit 0 is silence.
    pub(crate) fn desired_ambience_kit(&self, enabled: bool) -> DesiredAmbience {
        if !enabled {
            return DesiredAmbience {
                kit: 0,
                kind: Some(14),
            };
        }
        let tod = self.time_of_day;
        for i in (0..SLOT_COUNT).rev() {
            let kit = self.slots[i].ambience[tod];
            if kit < 0 || (i == 8 && self.player_inside) {
                continue;
            }
            return DesiredAmbience { kit, kind: Some(i) };
        }
        DesiredAmbience { kit: 0, kind: None }
    }

    /// `0x4c8590`: walk slots 10 down to 0 for the highest set reverb; slot 9 counts only
    /// underwater and slot 8 only outdoors; 0 when none is set.
    pub(crate) fn desired_reverb(&self, underwater: bool) -> i32 {
        for i in (0..SLOT_COUNT).rev() {
            let reverb = self.slots[i].reverb;
            if reverb < 0 {
                continue;
            }
            if i == SLOT_UNDERWATER && !underwater {
                continue;
            }
            if i == SLOT_WEATHER && self.player_inside {
                continue;
            }
            return reverb;
        }
        0
    }

    /// `0x4c9330`: set the intro cooldown array's length to `len` (`SoundEntries` max id + 1) and
    /// zero every per-kit entry (`0xb4acd8` at `0x4c9396`); the game init (`0x4055ec` from
    /// `0x405540`) calls it at every world entry, so cooldowns never survive a relog.
    pub(crate) fn init_zone_intros(&mut self, len: u32) {
        self.intro_table_len = len;
        self.intro_next_valid.clear();
    }

    /// `0x4c8ab0`: a music track ended. If the selector still picks the ended kit, the next start
    /// waits the track's silence interval (in ms); otherwise it is due at once. An intro
    /// (`0x4c9080`) records its cooldown in minutes; slot 3 clears (`0x4c90c0`); other slots write
    /// no timer. `0x4c9b19` jumps through the callback table at `0x4c9bb0` (kinds above 7 and
    /// kind 4 get no callback, freed at `0x4c9b95`): kinds 0-2 run `0x4c8ab0`, kind 3 `0x4c90c0`
    /// and kinds 5-7 `0x4c9080`. `rnd` is drawn only in the `silence_max > silence_min` arm
    /// (`0x4c8c14`/`0x4c8c26`/`0x4c8c47`), as 12340 draws there alone.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn music_finished(
        &mut self,
        kind: usize,
        ended_kit: u32,
        silence_min: u32,
        silence_max: u32,
        music_on: bool,
        now: f64,
        no_delay: bool,
        mut rnd: impl FnMut() -> u32,
    ) {
        match kind {
            0..=2 => {
                let desired = self.desired_music_kit(music_on, now, no_delay);
                if desired.kit_id() == ended_kit as i32 {
                    let ms = if silence_max > silence_min {
                        let r = rnd();
                        silence_min
                            + ((u64::from(silence_max - silence_min) * u64::from(r)) >> 32) as u32
                    } else {
                        silence_max
                    };
                    self.next_music_time = now + f64::from(ms) / 1000.0;
                } else {
                    self.next_music_time = 0.0;
                }
            }
            3 => self.clear_ai_music(),
            5..=7 if ended_kit < self.intro_table_len => {
                self.intro_next_valid
                    .insert(ended_kit, now + 60.0 * f64::from(silence_min));
            }
            _ => {}
        }
    }

    /// `0x4cbe70`: walk the `WorldStateZoneSounds` overrides for this sound step's ids. Indoors a
    /// row whose WMO area id matches the root's or the group's and whose world state holds its
    /// value writes slots 1 and 6 (a group match returns at once); outdoors only when a WMO area
    /// id is set, ranked group 0, area 2, zone 3, the first row of the best rank winning (rank 0
    /// returns at once); without WMO ids a row matching the zone or area id writes (an area match
    /// returns at once). No match clears slots 1 and 6 to `-1`.
    pub(crate) fn update_for_world_state(
        &mut self,
        overrides: &[WorldStateZoneSoundRow],
        world_states: Option<&WorldStates>,
        areas: Option<&AreaSoundCatalog>,
        ids: WorldStateSoundIds,
        inside: bool,
        cx: MusicContext,
    ) -> bool {
        let matches_state = |entry: &WorldStateZoneSoundRow| {
            world_states.map_or(0, |w| w.get(entry.world_state_id as u32))
                == entry.world_state_value
        };
        let mut found = false;
        if inside {
            for entry in overrides {
                let wmo_match = (ids.wmo_area > 0 && ids.wmo_area == entry.wmo_area_id)
                    || (ids.wmo_group_area > 0 && ids.wmo_group_area == entry.wmo_area_id);
                if wmo_match && matches_state(entry) {
                    self.apply_override(areas, entry, cx);
                    found = true;
                    if ids.wmo_group_area == entry.wmo_area_id {
                        return true;
                    }
                }
            }
            if found {
                return true;
            }
        } else if ids.wmo_area > 0 || ids.wmo_group_area > 0 {
            let mut best = 4;
            for entry in overrides {
                let mut rank = 4;
                if ids.zone > 0 && ids.zone == entry.area_id {
                    rank = 3;
                }
                if ids.area > 0 && ids.area == entry.area_id {
                    rank = 2;
                }
                if ids.wmo_group_area > 0 && ids.wmo_group_area == entry.wmo_area_id {
                    rank = 0;
                }
                if rank < best && matches_state(entry) {
                    self.apply_override(areas, entry, cx);
                    found = true;
                    best = rank;
                    if rank == 0 {
                        return true;
                    }
                }
            }
            if found {
                return true;
            }
        } else {
            for entry in overrides {
                let area_match = (ids.area > 0 && ids.area == entry.area_id)
                    || (ids.zone > 0 && ids.zone == entry.area_id);
                if area_match && matches_state(entry) {
                    self.apply_override(areas, entry, cx);
                    found = true;
                    if ids.area == entry.area_id {
                        return true;
                    }
                }
            }
            if found {
                return true;
            }
        }
        self.set_reverb(SLOT_WORLD_STATE, -1);
        self.set_ambience_id(areas, SLOT_WORLD_STATE, -1);
        self.set_intro_music_id(areas, SLOT_WORLD_STATE_INTRO, -1);
        self.set_music_id(areas, SLOT_WORLD_STATE, -1, cx);
        false
    }

    /// The override's four slot writes, in `0x4cbe70`/`0x4cbfdb`/`0x4cc0ce` order.
    fn apply_override(
        &mut self,
        areas: Option<&AreaSoundCatalog>,
        entry: &WorldStateZoneSoundRow,
        cx: MusicContext,
    ) {
        self.set_reverb(SLOT_WORLD_STATE, entry.sound_provider_preferences_id);
        self.set_ambience_id(areas, SLOT_WORLD_STATE, entry.sound_ambience_id);
        self.set_intro_music_id(areas, SLOT_WORLD_STATE_INTRO, entry.zone_intro_music_id);
        self.set_music_id(areas, SLOT_WORLD_STATE, entry.zone_music_id, cx);
    }
}

/// Resolve the effective sound field of one area sound step (`0x78e9a0`'s inside and outdoor
/// arms, `0x78eeb0`'s fallback): the group row's nonzero value, else the whole-WMO row's; inside
/// that is all, outdoors then the leaf area row's nonzero value, else the zone's.
pub(crate) fn zone_sound_field(
    inside: bool,
    group: Option<&WmoArea>,
    root: Option<&WmoArea>,
    pick_wmo: fn(&WmoArea) -> u32,
    pick_area: fn(&AreaEntry) -> u32,
    area: Option<&AreaEntry>,
    zone: Option<&AreaEntry>,
) -> i32 {
    let group_value = group.map_or(0, pick_wmo) as i32;
    if group_value != 0 {
        return group_value;
    }
    let root_value = root.map_or(0, pick_wmo) as i32;
    if root_value != 0 {
        return root_value;
    }
    if inside {
        return 0;
    }
    let area_value = area.map_or(0, pick_area) as i32;
    if area_value != 0 {
        return area_value;
    }
    zone.map_or(0, pick_area) as i32
}

/// `0x78e9a0` after its field selection: apply the world-state override, then write slot 0's
/// reverb, slot 9's underwater reverb, slot 0's ambience, slot 5's intro, slot 0's music and the
/// inside flag, in that order.
#[allow(clippy::too_many_arguments)]
pub(crate) fn area_list_update_sounds(
    slots: &mut ZoneSoundSlots,
    areas: Option<&AreaSoundCatalog>,
    overrides: &[WorldStateZoneSoundRow],
    world_states: Option<&WorldStates>,
    zone: Option<&AreaEntry>,
    area: Option<&AreaEntry>,
    root: Option<&WmoArea>,
    group: Option<&WmoArea>,
    inside: bool,
    cx: MusicContext,
) {
    let field = |pick_wmo: fn(&WmoArea) -> u32, pick_area: fn(&AreaEntry) -> u32| {
        zone_sound_field(inside, group, root, pick_wmo, pick_area, area, zone)
    };
    let intro_sound = field(|r| r.intro_sound, |r| r.intro_sound);
    let zone_music = field(|r| r.zone_music, |r| r.zone_music);
    let ambience = field(|r| r.ambience, |r| r.ambience);
    let reverb = field(|r| r.sound_provider[0], |r| r.sound_provider);
    let underwater = field(|r| r.sound_provider[1], |r| r.sound_provider_underwater);
    let ids = WorldStateSoundIds {
        zone: zone.map_or(0, |r| r.id as i32),
        area: area.map_or(0, |r| r.id as i32),
        wmo_area: root.map_or(0, |r| r.id as i32),
        wmo_group_area: group.map_or(0, |r| r.id as i32),
    };
    slots.update_for_world_state(overrides, world_states, areas, ids, inside, cx);
    slots.set_reverb(SLOT_AREA, reverb);
    slots.set_underwater_reverb(underwater);
    slots.set_ambience_id(areas, SLOT_AREA, ambience);
    slots.set_intro_music_id(areas, SLOT_AREA_INTRO, intro_sound);
    slots.set_music_id(areas, SLOT_AREA, zone_music, cx);
    slots.set_player_inside(inside);
}

/// `0x78eeb0` after its field selection: apply the world-state override with no WMO ids or inside
/// flag, then write slot 0's reverb, slot 9's underwater reverb, slot 0's ambience, slot 5's
/// intro, slot 0's music and the forced outdoors flag.
#[allow(clippy::too_many_arguments)]
pub(crate) fn area_list_update_reverb_for_location(
    slots: &mut ZoneSoundSlots,
    areas: Option<&AreaSoundCatalog>,
    overrides: &[WorldStateZoneSoundRow],
    world_states: Option<&WorldStates>,
    zone: Option<&AreaEntry>,
    area: Option<&AreaEntry>,
    cx: MusicContext,
) {
    let intro_sound = zone_sound_field(
        false,
        None,
        None,
        |r| r.intro_sound,
        |r| r.intro_sound,
        area,
        zone,
    );
    let zone_music = zone_sound_field(
        false,
        None,
        None,
        |r| r.zone_music,
        |r| r.zone_music,
        area,
        zone,
    );
    let ambience = zone_sound_field(
        false,
        None,
        None,
        |r| r.ambience,
        |r| r.ambience,
        area,
        zone,
    );
    let reverb = zone_sound_field(
        false,
        None,
        None,
        |r| r.sound_provider[0],
        |r| r.sound_provider,
        area,
        zone,
    );
    let underwater = zone_sound_field(
        false,
        None,
        None,
        |r| r.sound_provider[1],
        |r| r.sound_provider_underwater,
        area,
        zone,
    );
    let ids = WorldStateSoundIds {
        zone: zone.map_or(0, |r| r.id as i32),
        area: area.map_or(0, |r| r.id as i32),
        wmo_area: 0,
        wmo_group_area: 0,
    };
    slots.update_for_world_state(overrides, world_states, areas, ids, false, cx);
    slots.set_reverb(SLOT_AREA, reverb);
    slots.set_underwater_reverb(underwater);
    slots.set_ambience_id(areas, SLOT_AREA, ambience);
    slots.set_intro_music_id(areas, SLOT_AREA_INTRO, intro_sound);
    slots.set_music_id(areas, SLOT_AREA, zone_music, cx);
    slots.set_player_inside(false);
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_formats::{
        AreaEntry, SoundAmbienceEntry, WorldStateZoneSoundsCatalog, ZoneIntroEntry, ZoneMusicEntry,
    };

    fn area(
        id: u32,
        ambience: u32,
        zone_music: u32,
        intro_sound: u32,
        dry: u32,
        wet: u32,
    ) -> AreaEntry {
        AreaEntry {
            id,
            parent: 0,
            ambience,
            zone_music,
            intro_sound,
            sound_provider: dry,
            sound_provider_underwater: wet,
            name: String::new(),
        }
    }

    fn music(id: u32, sounds: [u32; 2], min: [u32; 2], max: [u32; 2]) -> ZoneMusicEntry {
        ZoneMusicEntry {
            id,
            set_name: format!("m{id}"),
            silence_min: min,
            silence_max: max,
            sounds,
        }
    }

    fn wmo(id: u32, dry: u32, wet: u32, ambience: u32, zone_music: u32, intro: u32) -> WmoArea {
        WmoArea {
            id,
            sound_provider: [dry, wet],
            ambience,
            zone_music,
            intro_sound: intro,
            flags: 0,
            area_table_id: 0,
            name: String::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn row(
        world_state_id: i32,
        world_state_value: i32,
        area_id: i32,
        wmo_area_id: i32,
        intro: i32,
        music: i32,
        ambience: i32,
        provider: i32,
    ) -> WorldStateZoneSoundRow {
        WorldStateZoneSoundRow {
            world_state_id,
            world_state_value,
            area_id,
            wmo_area_id,
            zone_intro_music_id: intro,
            zone_music_id: music,
            sound_ambience_id: ambience,
            sound_provider_preferences_id: provider,
        }
    }

    /// Test catalog: area 100 (ambience 11, music 21, intro 31, dry 41, wet 42), area 200
    /// (ambience 12, music 22), area 300 (ambience 13, music 23, dry 51).
    fn catalog() -> AreaSoundCatalog {
        AreaSoundCatalog::from_rows(
            vec![
                area(100, 11, 21, 31, 41, 42),
                area(200, 12, 22, 0, 0, 0),
                area(300, 13, 23, 0, 51, 0),
            ],
            vec![
                music(21, [210, 211], [1000, 2000], [3000, 4000]),
                music(22, [220, 221], [0, 0], [0, 0]),
                music(23, [230, 231], [0, 0], [0, 0]),
            ],
            vec![ZoneIntroEntry {
                id: 31,
                sound_id: 310,
                priority: 0,
                min_delay_minutes: 5,
            }],
            vec![
                SoundAmbienceEntry {
                    id: 11,
                    kits: [110, 111],
                },
                SoundAmbienceEntry {
                    id: 12,
                    kits: [120, 121],
                },
                SoundAmbienceEntry {
                    id: 13,
                    kits: [130, 131],
                },
            ],
        )
    }

    fn cx(now: f64) -> MusicContext {
        MusicContext {
            now,
            music_on: true,
            no_delay: false,
        }
    }

    fn states(pairs: &[(u32, u32)]) -> WorldStates {
        let mut w = WorldStates::default();
        w.write(pairs);
        w
    }

    #[test]
    fn setters_resolve_rows_and_missing_ids() {
        let cat = catalog();
        let mut slots = ZoneSoundSlots::default();
        assert_eq!(slots.slots[0], ZoneSoundSlot::default());
        assert_eq!(slots.time_of_day, NIGHT, "the static starts at night");

        // 0x4c86b0 / 0x4c86d0.
        slots.set_reverb(SLOT_AREA, 75);
        slots.set_underwater_reverb(11);
        assert_eq!(slots.slots[SLOT_AREA].reverb, 75);
        assert_eq!(slots.slots[SLOT_UNDERWATER].reverb, 11);

        // 0x4c8c90.
        slots.set_ambience_id(Some(&cat), SLOT_AREA, 11);
        assert_eq!(slots.slots[SLOT_AREA].ambience, [110, 111]);
        slots.set_ambience_id(Some(&cat), SLOT_AREA, 999);
        assert_eq!(slots.slots[SLOT_AREA].ambience, [-1, -1]);
        slots.set_ambience_id(Some(&cat), SLOT_AREA, -1);
        assert_eq!(slots.slots[SLOT_AREA].ambience, [-1, -1]);

        // 0x4c8cf0: a found row writes music and minimum delay, leaving silence_max untouched.
        slots.slots[SLOT_AREA_INTRO].silence_max = [7, 8];
        slots.set_intro_music_id(Some(&cat), SLOT_AREA_INTRO, 31);
        assert_eq!(slots.slots[SLOT_AREA_INTRO].music, [310, 310]);
        assert_eq!(slots.slots[SLOT_AREA_INTRO].silence_min, [5, 5]);
        assert_eq!(slots.slots[SLOT_AREA_INTRO].silence_max, [7, 8]);
        slots.set_intro_music_id(Some(&cat), SLOT_AREA_INTRO, 999);
        assert_eq!(slots.slots[SLOT_AREA_INTRO].music, [-1, -1]);
        assert_eq!(slots.slots[SLOT_AREA_INTRO].silence_min, [0, 0]);
        assert_eq!(slots.slots[SLOT_AREA_INTRO].silence_max, [0, 0]);

        // 0x4c8d80.
        slots.set_music_id(Some(&cat), SLOT_AREA, 21, cx(0.0));
        assert_eq!(slots.slots[SLOT_AREA].music, [210, 211]);
        assert_eq!(slots.slots[SLOT_AREA].silence_min, [1000, 2000]);
        assert_eq!(slots.slots[SLOT_AREA].silence_max, [3000, 4000]);
        slots.next_music_time = 50.0;
        slots.set_music_id(Some(&cat), SLOT_AREA, 999, cx(0.0));
        assert_eq!(slots.slots[SLOT_AREA].music, [-1, -1]);
        assert_eq!(slots.slots[SLOT_AREA].silence_min, [0, 0]);
        assert_eq!(slots.slots[SLOT_AREA].silence_max, [0, 0]);
        assert_eq!(
            slots.next_music_time, 0.0,
            "a positive missing id clears the music delay"
        );
        slots.next_music_time = 50.0;
        slots.set_music_id(Some(&cat), SLOT_AREA, -1, cx(0.0));
        assert_eq!(slots.next_music_time, 50.0, "id -1 leaves the delay alone");
    }

    #[test]
    fn init_zone_intros_zeroes_every_per_kit_cooldown() {
        // `0x4c9330` (`0x4055ec` from `0x405540`): the world entry sizes the cooldown array to
        // `SoundEntries` max id + 1 and zeroes every entry (`0xb4acd8` at `0x4c9396`).
        let mut slots = ZoneSoundSlots {
            intro_next_valid: std::collections::HashMap::from([(310, 400.0), (311, 900.0)]),
            intro_table_len: 1000,
            ..Default::default()
        };
        assert!(!slots.intro_music_ok_to_play(310, 5, 399.0));
        slots.init_zone_intros(12942);
        assert_eq!(slots.intro_table_len, 12942);
        assert!(slots.intro_next_valid.is_empty());
        assert!(
            slots.intro_music_ok_to_play(310, 5, 0.0),
            "a zeroed cooldown lets the intro play at once"
        );
        slots.init_zone_intros(310);
        assert!(
            !slots.intro_music_ok_to_play(310, 5, 500.0),
            "a kit at or above the array length never plays (`0x4c8891`)"
        );
    }

    #[test]
    fn music_selector_order_phase_delay_and_intro() {
        let cat = catalog();
        let mut slots = ZoneSoundSlots::default();
        assert_eq!(
            slots.desired_music_kit(true, 0.0, false),
            DesiredMusic::None
        );
        slots.set_music_id(Some(&cat), SLOT_AREA, 21, cx(0.0));
        assert_eq!(
            slots.desired_music_kit(false, 0.0, false),
            DesiredMusic::Off
        );
        let kit = |s: &ZoneSoundSlots, now, no_delay| s.desired_music_kit(true, now, no_delay);
        // Night is index 1.
        assert_eq!(
            kit(&slots, 0.0, false),
            DesiredMusic::Kit {
                kit: 211,
                kind: 0,
                silence_min: 2000,
                silence_max: 4000
            }
        );
        slots.time_of_day = DAY;
        assert_eq!(
            kit(&slots, 0.0, false),
            DesiredMusic::Kit {
                kit: 210,
                kind: 0,
                silence_min: 1000,
                silence_max: 3000
            }
        );
        // Slot 0 waits out the silence delay; another slot writes no delay.
        slots.next_music_time = 100.0;
        assert_eq!(kit(&slots, 10.0, false), DesiredMusic::Delay);
        assert_eq!(kit(&slots, 10.0, true).kind(), 0, "no delay CVar");
        assert_eq!(kit(&slots, 100.0, false).kind(), 0);
        slots.next_music_time = 100.0;
        slots.set_music_id(Some(&cat), SLOT_WORLD_STATE, 22, cx(10.0));
        assert_eq!(
            kit(&slots, 10.0, false),
            DesiredMusic::Delay,
            "slots 0-2 share one silence timer"
        );
        slots.next_music_time = 0.0;
        assert_eq!(
            kit(&slots, 10.0, false),
            DesiredMusic::Kit {
                kit: 220,
                kind: 1,
                silence_min: 0,
                silence_max: 0
            },
            "slot 1 outranks slot 0"
        );
        slots.next_music_time = 100.0;
        slots.set_music_id(Some(&cat), SLOT_SCREEN_EFFECT, 22, cx(10.0));
        assert_eq!(kit(&slots, 10.0, false).kind(), 10, "slot 10 has no delay");
        slots.set_music_id(Some(&cat), SLOT_SCREEN_EFFECT, -1, cx(10.0));
        slots.set_music_id(Some(&cat), SLOT_WORLD_STATE, -1, cx(10.0));

        // Intro slot 5 outranks slot 0 until its cooldown runs out; the playing intro holds.
        slots.next_music_time = 0.0;
        slots.set_intro_music_id(Some(&cat), SLOT_AREA_INTRO, 31);
        assert_eq!(
            kit(&slots, 100.0, false),
            DesiredMusic::Kit {
                kit: 310,
                kind: 5,
                silence_min: 5,
                silence_max: 0
            }
        );
        slots.music_playing = Some(310);
        slots.music_current_kind = 5;
        assert_eq!(
            kit(&slots, 100.0, false),
            DesiredMusic::Kit {
                kit: 310,
                kind: 5,
                silence_min: 0,
                silence_max: 0
            },
            "while an intro plays, the playing kit holds"
        );
        slots.music_playing = None;
        slots.music_finished(5, 310, 5, 0, true, 100.0, false, || 0);
        assert_eq!(
            slots.intro_next_valid.get(&310).copied(),
            Some(400.0),
            "the intro cooldown is now + 60 s per minute"
        );
        slots.music_current_kind = 13;
        assert_eq!(
            kit(&slots, 101.0, false).kind(),
            0,
            "a finished intro blocks its slot; the zone track follows"
        );
        assert_eq!(kit(&slots, 400.0, false).kind(), 5, "cooldown over");
        slots.intro_table_len = 310;
        assert_eq!(
            kit(&slots, 400.0, false).kind(),
            0,
            "an intro kit out of the table's range never plays"
        );
    }

    #[test]
    fn ambience_selector_order_inside_weather_and_phase() {
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_AREA].ambience = [4000, 4100];
        assert_eq!(
            slots.desired_ambience_kit(true),
            DesiredAmbience {
                kit: 4100,
                kind: Some(0)
            },
            "slot 0 at night"
        );
        slots.time_of_day = DAY;
        assert_eq!(slots.desired_ambience_kit(true).kit, 4000);
        slots.slots[SLOT_AREA].ambience = [-1, -1];
        assert_eq!(slots.desired_ambience_kit(true).kit, 0, "no slot");
        slots.set_weather_kit(4200);
        assert_eq!(
            slots.desired_ambience_kit(true),
            DesiredAmbience {
                kit: 4200,
                kind: Some(8)
            }
        );
        slots.set_player_inside(true);
        assert_eq!(slots.desired_ambience_kit(true).kit, 0, "slot 8 hidden");
        // Slot 1 (the world-state override) sits above slot 0 and below weather (8) and
        // underwater (9).
        slots.slots[SLOT_AREA].ambience = [4300, 4310];
        slots.slots[SLOT_WORLD_STATE].ambience = [4000, 4100];
        slots.set_player_inside(false);
        assert_eq!(
            slots.desired_ambience_kit(true),
            DesiredAmbience {
                kit: 4200,
                kind: Some(8)
            },
            "slot 8 outranks slot 1"
        );
        slots.set_player_inside(true);
        assert_eq!(
            slots.desired_ambience_kit(true),
            DesiredAmbience {
                kit: 4000,
                kind: Some(1)
            },
            "slot 1 outranks slot 0 and weather is hidden indoors"
        );
        slots.set_underwater_status(true);
        assert_eq!(
            slots.desired_ambience_kit(true),
            DesiredAmbience {
                kit: UNDERWATER_BED,
                kind: Some(9)
            },
            "slot 9 outranks slot 1"
        );
        slots.slots[SLOT_WORLD_STATE].ambience = [-1, -1];
        slots.slots[SLOT_SCREEN_EFFECT].ambience = [0, 0];
        assert_eq!(
            slots.desired_ambience_kit(true),
            DesiredAmbience {
                kit: 0,
                kind: Some(10)
            },
            "slot 10 kit 0 is silence"
        );
        assert_eq!(
            slots.desired_ambience_kit(false),
            DesiredAmbience {
                kit: 0,
                kind: Some(14)
            }
        );
    }

    #[test]
    fn world_state_override_indoor_root_and_group_matches() {
        let cat = catalog();
        let base = ZoneSoundSlots::default();
        let overrides = vec![
            row(10, 1, 0, 500, 31, 21, 11, 84),
            row(11, 1, 0, 501, 0, 22, 12, 85),
            row(10, 1, 0, 500, 0, 23, 13, 86),
        ];
        let ws = states(&[(10, 1), (11, 1)]);

        // Indoors a group match writes and returns at once, even with a later matching row.
        let mut s = base.clone();
        let applied = s.update_for_world_state(
            &overrides,
            Some(&ws),
            Some(&cat),
            WorldStateSoundIds {
                zone: 0,
                area: 0,
                wmo_area: 0,
                wmo_group_area: 500,
            },
            true,
            cx(0.0),
        );
        assert!(applied);
        assert_eq!(s.slots[SLOT_WORLD_STATE].music, [210, 211]);
        assert_eq!(s.slots[SLOT_WORLD_STATE].ambience, [110, 111]);
        assert_eq!(s.slots[SLOT_WORLD_STATE].reverb, 84);
        assert_eq!(s.slots[SLOT_WORLD_STATE_INTRO].music, [310, 310]);
        assert_eq!(s.slots[SLOT_WORLD_STATE_INTRO].silence_min, [5, 5]);

        // A root match alone applies every matching row in order: the last wins.
        let mut s = base.clone();
        let applied = s.update_for_world_state(
            &overrides,
            Some(&ws),
            Some(&cat),
            WorldStateSoundIds {
                zone: 0,
                area: 0,
                wmo_area: 500,
                wmo_group_area: 0,
            },
            true,
            cx(0.0),
        );
        assert!(applied);
        assert_eq!(s.slots[SLOT_WORLD_STATE].music, [230, 231]);
        assert_eq!(s.slots[SLOT_WORLD_STATE].ambience, [130, 131]);
        assert_eq!(s.slots[SLOT_WORLD_STATE].reverb, 86);
        assert_eq!(
            s.slots[SLOT_WORLD_STATE_INTRO].music,
            [-1, -1],
            "the last row's zero intro clears the slot"
        );

        // A row whose world state does not hold its value is skipped; no match clears.
        let ws_other = states(&[(10, 0), (11, 0)]);
        let mut s = base.clone();
        s.slots[SLOT_WORLD_STATE].reverb = 99;
        let applied = s.update_for_world_state(
            &overrides,
            Some(&ws_other),
            Some(&cat),
            WorldStateSoundIds {
                zone: 0,
                area: 0,
                wmo_area: 500,
                wmo_group_area: 500,
            },
            true,
            cx(0.0),
        );
        assert!(!applied);
        assert_eq!(s.slots[SLOT_WORLD_STATE].reverb, -1);
        assert_eq!(s.slots[SLOT_WORLD_STATE].music, [-1, -1]);
        assert_eq!(s.slots[SLOT_WORLD_STATE].ambience, [-1, -1]);
        assert_eq!(s.slots[SLOT_WORLD_STATE_INTRO].music, [-1, -1]);

        // A missing world state reads 0, so a row of value 0 matches.
        let zero = vec![row(12, 0, 0, 500, 0, 22, 12, 86)];
        let mut s = base.clone();
        assert!(s.update_for_world_state(
            &zero,
            Some(&states(&[])),
            Some(&cat),
            WorldStateSoundIds {
                zone: 0,
                area: 0,
                wmo_area: 500,
                wmo_group_area: 0,
            },
            true,
            cx(0.0),
        ));
        assert_eq!(s.slots[SLOT_WORLD_STATE].reverb, 86);

        // Indoors with no WMO ids matches nothing.
        let mut s = base.clone();
        assert!(!s.update_for_world_state(
            &overrides,
            Some(&ws),
            Some(&cat),
            WorldStateSoundIds::default(),
            true,
            cx(0.0),
        ));
    }

    #[test]
    fn world_state_override_outdoor_ranks_and_early_returns() {
        let cat = catalog();
        let base = ZoneSoundSlots::default();
        let zone_row = row(10, 1, 200, 0, 0, 21, 11, 81);
        let area_row = row(10, 1, 100, 0, 0, 22, 12, 82);
        let group_row = row(10, 1, 0, 500, 0, 23, 13, 83);
        let ws = states(&[(10, 1)]);
        let ids = |zone, area, wmo_area, group| WorldStateSoundIds {
            zone,
            area,
            wmo_area,
            wmo_group_area: group,
        };

        // Group 0 beats area 2 and zone 3, and returns at once: a later area row never lands.
        let mut s = base.clone();
        assert!(s.update_for_world_state(
            &[zone_row, area_row, group_row, area_row],
            Some(&ws),
            Some(&cat),
            ids(200, 100, 50, 500),
            false,
            cx(0.0),
        ));
        assert_eq!(s.slots[SLOT_WORLD_STATE].music, [230, 231]);
        assert_eq!(s.slots[SLOT_WORLD_STATE].reverb, 83);

        // Area 2 beats zone 3.
        let mut s = base.clone();
        assert!(s.update_for_world_state(
            &[zone_row, area_row],
            Some(&ws),
            Some(&cat),
            ids(200, 100, 50, 0),
            false,
            cx(0.0),
        ));
        assert_eq!(s.slots[SLOT_WORLD_STATE].music, [220, 221]);
        assert_eq!(s.slots[SLOT_WORLD_STATE].reverb, 82);

        // The first row of an equal rank wins (`rank < best`).
        let zone_row_b = row(10, 1, 200, 0, 0, 23, 13, 84);
        let mut s = base.clone();
        assert!(s.update_for_world_state(
            &[zone_row, zone_row_b],
            Some(&ws),
            Some(&cat),
            ids(200, 0, 50, 0),
            false,
            cx(0.0),
        ));
        assert_eq!(s.slots[SLOT_WORLD_STATE].reverb, 81);

        // Ranking applies only while a WMO id is set: without them the unranked branch matches
        // the zone or the leaf area and returns at once on an area match.
        let mut s = base.clone();
        assert!(s.update_for_world_state(
            &[zone_row, area_row],
            Some(&ws),
            Some(&cat),
            ids(200, 100, 0, 0),
            false,
            cx(0.0),
        ));
        assert_eq!(s.slots[SLOT_WORLD_STATE].reverb, 82);
        // An area row ends the unranked walk at once: a later matching zone row never lands.
        let mut s = base.clone();
        assert!(s.update_for_world_state(
            &[area_row, zone_row],
            Some(&ws),
            Some(&cat),
            ids(200, 100, 0, 0),
            false,
            cx(0.0),
        ));
        assert_eq!(
            s.slots[SLOT_WORLD_STATE].reverb, 82,
            "the area row's early return keeps the later zone row out"
        );
        assert_eq!(s.slots[SLOT_WORLD_STATE].music, [220, 221]);
        let mut s = base.clone();
        assert!(s.update_for_world_state(
            &[zone_row],
            Some(&ws),
            Some(&cat),
            ids(200, 0, 0, 0),
            false,
            cx(0.0),
        ));
        assert_eq!(s.slots[SLOT_WORLD_STATE].reverb, 81);

        // No match clears.
        let mut s = base.clone();
        s.slots[SLOT_WORLD_STATE].reverb = 5;
        assert!(!s.update_for_world_state(
            &[zone_row],
            Some(&ws),
            Some(&cat),
            ids(300, 300, 50, 0),
            false,
            cx(0.0),
        ));
        assert_eq!(s.slots[SLOT_WORLD_STATE].reverb, -1);
    }

    #[test]
    fn area_update_sound_fields_follow_inside_and_outdoor_fallbacks() {
        let cat = catalog();
        let root = wmo(600, 71, 72, 13, 23, 0);
        let group = wmo(601, 0, 0, 0, 0, 0);
        let leaf = area(100, 11, 21, 31, 41, 42);
        let zone = area(200, 12, 22, 0, 0, 0);
        // No overrides: slot 0 fields come from the fallback chain.
        let mut slots = ZoneSoundSlots::default();
        area_list_update_sounds(
            &mut slots,
            Some(&cat),
            &[],
            Some(&states(&[])),
            Some(&zone),
            Some(&leaf),
            Some(&root),
            Some(&group),
            false,
            cx(0.0),
        );
        assert!(!slots.player_inside);
        assert_eq!(slots.slots[SLOT_AREA].reverb, 71, "group zero -> root");
        assert_eq!(slots.slots[SLOT_UNDERWATER].reverb, 72);
        assert_eq!(slots.slots[SLOT_AREA].ambience, [130, 131]);
        assert_eq!(slots.slots[SLOT_AREA].music, [230, 231]);
        assert_eq!(
            slots.slots[SLOT_AREA_INTRO].music,
            [310, 310],
            "a zero WMO intro falls to the leaf area's"
        );

        // Group nonzero beats the root.
        let group_full = wmo(601, 61, 62, 11, 21, 0);
        let mut slots = ZoneSoundSlots::default();
        area_list_update_sounds(
            &mut slots,
            Some(&cat),
            &[],
            None,
            Some(&zone),
            Some(&leaf),
            Some(&root),
            Some(&group_full),
            true,
            cx(0.0),
        );
        assert!(slots.player_inside);
        assert_eq!(slots.slots[SLOT_AREA].reverb, 61);
        assert_eq!(slots.slots[SLOT_AREA].ambience, [110, 111]);
        assert_eq!(slots.slots[SLOT_AREA].music, [210, 211]);

        // Inside with zero WMO rows is silence, not the area.
        let mut slots = ZoneSoundSlots::default();
        area_list_update_sounds(
            &mut slots,
            Some(&cat),
            &[],
            None,
            Some(&zone),
            Some(&leaf),
            Some(&group),
            Some(&group),
            true,
            cx(0.0),
        );
        assert_eq!(slots.slots[SLOT_AREA].reverb, 0);
        assert_eq!(slots.slots[SLOT_UNDERWATER].reverb, 0);
        assert_eq!(slots.slots[SLOT_AREA].ambience, [-1, -1]);
        assert_eq!(slots.slots[SLOT_AREA].music, [-1, -1]);
        assert_eq!(slots.slots[SLOT_AREA_INTRO].music, [-1, -1]);

        // Outdoors with no WMO rows falls to the leaf area, then the zone.
        let mut slots = ZoneSoundSlots::default();
        area_list_update_reverb_for_location(
            &mut slots,
            Some(&cat),
            &[],
            None,
            Some(&zone),
            Some(&leaf),
            cx(0.0),
        );
        assert!(!slots.player_inside);
        assert_eq!(slots.slots[SLOT_AREA].reverb, 41);
        assert_eq!(slots.slots[SLOT_UNDERWATER].reverb, 42);
        assert_eq!(slots.slots[SLOT_AREA].ambience, [110, 111]);
        assert_eq!(slots.slots[SLOT_AREA].music, [210, 211]);
        assert_eq!(slots.slots[SLOT_AREA_INTRO].music, [310, 310]);

        // The no-WMO step also runs the world-state override with (zone, area, 0, 0).
        let area_override = [row(20, 2, 100, 0, 0, 22, 12, 90)];
        let ws = states(&[(20, 2)]);
        let mut slots = ZoneSoundSlots::default();
        area_list_update_reverb_for_location(
            &mut slots,
            Some(&cat),
            &area_override,
            Some(&ws),
            Some(&zone),
            Some(&leaf),
            cx(0.0),
        );
        assert_eq!(slots.slots[SLOT_WORLD_STATE].music, [220, 221]);
        assert_eq!(slots.slots[SLOT_WORLD_STATE].reverb, 90);
        assert_eq!(slots.slots[SLOT_WORLD_STATE].ambience, [120, 121]);
    }

    #[test]
    fn set_music_id_resets_the_delay_by_the_0x4c8d80_tail() {
        let cat = catalog();
        let mut slots = ZoneSoundSlots {
            next_music_time: 5.0,
            music_playing: Some(210),
            time_of_day: DAY,
            ..Default::default()
        };
        slots.slots[SLOT_AREA].music = [210, 210];
        slots.set_music_id(Some(&cat), SLOT_AREA, 21, cx(10.0));
        assert_eq!(
            slots.next_music_time, 5.0,
            "desired == playing keeps the delay value"
        );
        slots.music_playing = Some(999);
        slots.set_music_id(Some(&cat), SLOT_AREA, 22, cx(10.0));
        assert_eq!(
            slots.next_music_time, 0.0,
            "a different desired kit clears the elapsed delay"
        );
        // Slot 0 with a delayed pick (-1111) keeps the delay.
        slots.slots[SLOT_AREA].music = [210, 210];
        slots.next_music_time = 100.0;
        slots.music_playing = Some(999);
        slots.set_music_id(Some(&cat), SLOT_AREA, 21, cx(10.0));
        assert_eq!(
            slots.next_music_time, 100.0,
            "a found row with desired -1111 and type <= 2 leaves the delay"
        );
        // Slot 10 outranks the delayed slot 0, so desired is not -1111 and resets.
        slots.set_music_id(Some(&cat), SLOT_SCREEN_EFFECT, 22, cx(10.0));
        assert_eq!(slots.next_music_time, 0.0);
        // A positive missing id clears the delay; -1 does not.
        slots.next_music_time = 100.0;
        slots.set_music_id(Some(&cat), SLOT_SCREEN_EFFECT, 999, cx(10.0));
        assert_eq!(slots.next_music_time, 0.0);
        slots.next_music_time = 100.0;
        slots.set_music_id(Some(&cat), SLOT_SCREEN_EFFECT, -1, cx(10.0));
        assert_eq!(slots.next_music_time, 100.0);
    }

    #[test]
    fn music_finished_callbacks_set_delay_cooldown_and_slot_3() {
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_AREA].music = [210, 211];
        slots.music_playing = None;
        // The music finished callback (`0x4c8ab0`): same desired kit -> silence interval in ms.
        slots.music_finished(0, 211, 1000, 3000, true, 10.0, false, || 0);
        assert_eq!(slots.next_music_time, 11.0, "rnd 0 adds min");
        slots.next_music_time = 0.0;
        slots.music_finished(0, 211, 1000, 3000, true, 10.0, false, || 0x8000_0000);
        assert!((slots.next_music_time - 12.0).abs() < 1e-9);
        slots.next_music_time = 0.0;
        slots.music_finished(0, 211, 1000, 1000, true, 10.0, false, || 7);
        assert!((slots.next_music_time - 11.0).abs() < 1e-9, "max == min");
        // A different desired kit clears the delay.
        slots.next_music_time = 50.0;
        slots.music_finished(0, 210, 1000, 3000, true, 10.0, false, || 0);
        assert_eq!(slots.next_music_time, 0.0);
        // The intro finished callback (`0x4c9080`) stamps the cooldown by kit id.
        slots.music_finished(5, 310, 5, 0, true, 10.0, false, || 0);
        assert_eq!(slots.intro_next_valid.get(&310), Some(&310.0));
        // Slot 3's fields clear (`0x4c90c0` / `0x4c93b0`).
        slots.slots[SLOT_AI_MUSIC] = ZoneSoundSlot {
            music: [1, 2],
            silence_min: [3, 4],
            silence_max: [5, 6],
            ambience: [7, 8],
            reverb: 9,
        };
        slots.music_finished(3, 0, 0, 0, true, 0.0, false, || 0);
        assert_eq!(slots.slots[SLOT_AI_MUSIC], ZoneSoundSlot::default());
        // Other slots (10) write nothing.
        slots.next_music_time = 42.0;
        slots.music_finished(10, 220, 1, 2, true, 10.0, false, || 0);
        assert_eq!(slots.next_music_time, 42.0);
    }

    #[test]
    fn server_push_writes_slot_3_and_finish_or_stop_clears_it() {
        let cat = catalog();
        let mut slots = ZoneSoundSlots::default();
        slots.set_music_id(Some(&cat), SLOT_AREA, 21, cx(0.0));
        slots.play_ai_music(8440);
        assert_eq!(slots.slots[SLOT_AI_MUSIC].music, [8440, 8440]);
        assert_eq!(slots.slots[SLOT_AI_MUSIC].silence_min, [0, 0]);
        assert_eq!(slots.slots[SLOT_AI_MUSIC].silence_max, [0, 0]);
        assert_eq!(slots.slots[SLOT_AI_MUSIC].ambience, [-1, -1]);
        assert_eq!(slots.slots[SLOT_AI_MUSIC].reverb, -1);
        assert_eq!(
            slots.desired_music_kit(true, 0.0, false),
            DesiredMusic::Kit {
                kit: 8440,
                kind: 3,
                silence_min: 0,
                silence_max: 0
            },
            "slot 3 outranks the zone slots"
        );
        slots.music_playing = Some(8440);
        slots.music_current_kind = 3;
        assert_eq!(
            slots.desired_music_kit(true, 0.0, false).kind(),
            3,
            "a repeated push keeps the playing kit"
        );
        slots.music_playing = None;
        slots.music_finished(3, 8440, 0, 0, true, 0.0, false, || 0);
        assert_eq!(
            slots.slots[SLOT_AI_MUSIC],
            ZoneSoundSlot::default(),
            "0x4c90c0 clears slot 3"
        );
        slots.music_current_kind = 13;
        assert_eq!(
            slots.desired_music_kit(true, 0.0, false).kind(),
            0,
            "the zone track follows"
        );
        slots.play_ai_music(8440);
        slots.stop_ai_music();
        assert_eq!(slots.slots[SLOT_AI_MUSIC], ZoneSoundSlot::default());
    }

    #[test]
    fn the_override_list_copies_catalog_rows_in_file_order() {
        let rows = vec![
            row(1, 2, 3, 4, 5, 6, 7, 8),
            row(9, 10, 11, 12, 13, 14, 15, 16),
        ];
        let cat = WorldStateZoneSoundsCatalog::from_rows(rows.clone());
        let list = ZoneSoundOverrides::from_catalog(&cat);
        assert_eq!(list.0, rows, "0x4cc1b0 keeps file order");
    }
}

/// The world-state override as the area sound steps run it (`0x78e9a0`, `0x78eeb0` -> `0x4cbe70`),
/// on rows shaped like `WorldStateZoneSounds.dbc`'s: a zone, a leaf under it, a WMO root and group.
#[cfg(test)]
mod override_through_the_area_steps {
    use super::*;
    use benilla_formats::{SoundAmbienceEntry, ZoneIntroEntry, ZoneMusicEntry};

    const ZONE: u32 = 1000;
    const LEAF: u32 = 1001;
    const ROOT: u32 = 2000;
    const GROUP: u32 = 2001;
    const STATE: i32 = 77;

    fn area(id: u32, parent: u32, intro: u32) -> AreaEntry {
        AreaEntry {
            id,
            parent,
            ambience: 20,
            zone_music: 10,
            intro_sound: intro,
            sound_provider: 7,
            sound_provider_underwater: 8,
            name: String::new(),
        }
    }

    fn wmo_row(id: u32) -> WmoArea {
        WmoArea {
            id,
            sound_provider: [0, 0],
            ambience: 0,
            zone_music: 0,
            intro_sound: 0,
            flags: 0,
            area_table_id: 0,
            name: String::new(),
        }
    }

    /// ZoneMusic `n` plays kits `[n * 10, n * 10 + 1]`; intro 30 is kit 300, intro 31 kit 310;
    /// ambience 20 is kits `[200, 201]`, 21 `[210, 211]`.
    fn catalog() -> AreaSoundCatalog {
        let music = |id: u32| ZoneMusicEntry {
            id,
            set_name: String::new(),
            silence_min: [0, 0],
            silence_max: [0, 0],
            sounds: [id * 10, id * 10 + 1],
        };
        let intro = |id: u32| ZoneIntroEntry {
            id,
            sound_id: id * 10,
            priority: 0,
            min_delay_minutes: 1,
        };
        let ambience = |id: u32| SoundAmbienceEntry {
            id,
            kits: [id * 10, id * 10 + 1],
        };
        AreaSoundCatalog::from_rows(
            vec![area(ZONE, 0, 0), area(LEAF, ZONE, 0)],
            vec![music(10), music(11), music(12), music(13)],
            vec![intro(30), intro(31)],
            vec![ambience(20), ambience(21)],
        )
    }

    /// A row on `STATE == value` keyed on an area or a WMO area, picking ZoneMusic `music`.
    fn row(value: i32, area_id: u32, wmo_area_id: u32, music: i32) -> WorldStateZoneSoundRow {
        WorldStateZoneSoundRow {
            world_state_id: STATE,
            world_state_value: value,
            area_id: area_id as i32,
            wmo_area_id: wmo_area_id as i32,
            zone_intro_music_id: 0,
            zone_music_id: music,
            sound_ambience_id: 0,
            sound_provider_preferences_id: 0,
        }
    }

    fn holding(value: u32) -> WorldStates {
        let mut w = WorldStates::default();
        w.write(&[(STATE as u32, value)]);
        w
    }

    fn cx() -> MusicContext {
        MusicContext {
            now: 0.0,
            music_on: true,
            no_delay: false,
        }
    }

    /// The WMO step (`0x78e9a0`) at the leaf, with the given WMO rows and inside flag.
    fn wmo_step(
        slots: &mut ZoneSoundSlots,
        rows: &[WorldStateZoneSoundRow],
        ws: &WorldStates,
        root: Option<&WmoArea>,
        group: Option<&WmoArea>,
        inside: bool,
    ) {
        let cat = catalog();
        area_list_update_sounds(
            slots,
            Some(&cat),
            rows,
            Some(ws),
            cat.area(ZONE),
            cat.area(LEAF),
            root,
            group,
            inside,
            cx(),
        );
    }

    /// The ZoneMusic id slot 1 carries, from its day kit; `-1` unset.
    fn slot1_music(slots: &ZoneSoundSlots) -> i32 {
        let kit = slots.slots[SLOT_WORLD_STATE].music[DAY];
        if kit < 0 {
            -1
        } else {
            kit / 10
        }
    }

    /// `0x4cbf39`: indoors a row matching the group's WMO area returns at once, so a later root
    /// row never lands; root rows alone run on, the last match winning (`0x4cbf43` -> `0x4cbf56`).
    #[test]
    fn indoors_a_group_row_ends_the_walk_and_root_rows_run_on() {
        let (root, group) = (wmo_row(ROOT), wmo_row(GROUP));
        let ws = holding(1);
        let mut slots = ZoneSoundSlots::default();
        let rows = [row(1, 0, GROUP, 11), row(1, 0, ROOT, 12)];
        wmo_step(&mut slots, &rows, &ws, Some(&root), Some(&group), true);
        assert_eq!(slot1_music(&slots), 11, "the group row ends the walk");
        let mut slots = ZoneSoundSlots::default();
        let rows = [row(1, 0, ROOT, 11), row(1, 0, ROOT, 12)];
        wmo_step(&mut slots, &rows, &ws, Some(&root), Some(&group), true);
        assert_eq!(slot1_music(&slots), 12, "root matches run on to the last");
    }

    /// `0x4cbea0`-`0x4cbec3`: indoors only the WMO area ids match; rows keyed on the leaf or the
    /// zone never do, and the walk ends in the clear (`0x4cc143`).
    #[test]
    fn indoors_rows_keyed_on_the_area_or_zone_never_match() {
        let (root, group) = (wmo_row(ROOT), wmo_row(GROUP));
        let ws = holding(1);
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_WORLD_STATE].music = [990, 991];
        let rows = [row(1, LEAF, 0, 11), row(1, ZONE, 0, 12)];
        wmo_step(&mut slots, &rows, &ws, Some(&root), Some(&group), true);
        assert_eq!(slot1_music(&slots), -1);
    }

    /// `0x4cc068`-`0x4cc09e`: outdoors under a WMO group, the leaf ranks 2 and the zone 3, and a
    /// row lands only on a strictly better rank, so the first of the best rank wins.
    #[test]
    fn outdoors_under_a_wmo_the_first_row_of_the_best_rank_wins() {
        let group = wmo_row(GROUP);
        let ws = holding(1);
        let mut slots = ZoneSoundSlots::default();
        let rows = [
            row(1, ZONE, 0, 11),
            row(1, LEAF, 0, 12),
            row(1, LEAF, 0, 13),
            row(1, ZONE, 0, 11),
        ];
        wmo_step(&mut slots, &rows, &ws, None, Some(&group), false);
        assert_eq!(slot1_music(&slots), 12);
        let mut slots = ZoneSoundSlots::default();
        let rows = [row(1, LEAF, 0, 12), row(1, 0, GROUP, 13)];
        wmo_step(&mut slots, &rows, &ws, None, Some(&group), false);
        assert_eq!(slot1_music(&slots), 13, "the group's rank 0 beats the leaf");
    }

    /// `0x4cbf67`/`0x4cc090`: the root's WMO area alone takes the ranked walk, but only the
    /// group's id ranks a WMO row, so a root row never lands and the first zone row holds.
    #[test]
    fn outdoors_a_root_wmo_area_ranks_but_its_rows_never_land() {
        let root = wmo_row(ROOT);
        let ws = holding(1);
        let mut slots = ZoneSoundSlots::default();
        slots.slots[SLOT_WORLD_STATE].music = [990, 991];
        wmo_step(
            &mut slots,
            &[row(1, 0, ROOT, 11)],
            &ws,
            Some(&root),
            None,
            false,
        );
        assert_eq!(slot1_music(&slots), -1, "a root row has rank 4");
        let mut slots = ZoneSoundSlots::default();
        let rows = [row(1, ZONE, 0, 11), row(1, ZONE, 0, 12)];
        wmo_step(&mut slots, &rows, &ws, Some(&root), None, false);
        assert_eq!(slot1_music(&slots), 11, "an equal rank does not overwrite");
    }

    /// `0x4cc09e`-`0x4cc0bd`: a better rank is taken only by a row whose world state holds.
    #[test]
    fn outdoors_a_rank_is_taken_only_by_a_row_whose_state_holds() {
        let group = wmo_row(GROUP);
        let ws = holding(1);
        let mut slots = ZoneSoundSlots::default();
        let rows = [row(2, LEAF, 0, 12), row(1, ZONE, 0, 11)];
        wmo_step(&mut slots, &rows, &ws, None, Some(&group), false);
        assert_eq!(slot1_music(&slots), 11);
    }

    /// `0x78efd1` passes no WMO ids, so `0x4cbf7b` walks unranked: a leaf row returns at once
    /// (`0x4cc027`), zone rows run on to the last match.
    #[test]
    fn without_a_wmo_a_leaf_row_ends_the_walk_and_zone_rows_run_on() {
        let cat = catalog();
        let ws = holding(1);
        let step = |slots: &mut ZoneSoundSlots, rows: &[WorldStateZoneSoundRow]| {
            area_list_update_reverb_for_location(
                slots,
                Some(&cat),
                rows,
                Some(&ws),
                cat.area(ZONE),
                cat.area(LEAF),
                cx(),
            );
        };
        let mut slots = ZoneSoundSlots::default();
        step(&mut slots, &[row(1, LEAF, 0, 12), row(1, ZONE, 0, 11)]);
        assert_eq!(slot1_music(&slots), 12, "the leaf row ends the walk");
        let mut slots = ZoneSoundSlots::default();
        step(&mut slots, &[row(1, ZONE, 0, 11), row(1, ZONE, 0, 13)]);
        assert_eq!(slot1_music(&slots), 13, "zone rows run on");
    }

    /// `0x4cc001`: the override's intro goes to slot 6, which the music selector (`0x4c88b0`)
    /// ranks above the area's intro that the step then writes to slot 5.
    #[test]
    fn the_override_intro_takes_slot_6_above_the_area_intro() {
        let cat = AreaSoundCatalog::from_rows(
            vec![area(ZONE, 0, 30)],
            vec![],
            vec![
                ZoneIntroEntry {
                    id: 30,
                    sound_id: 300,
                    priority: 0,
                    min_delay_minutes: 1,
                },
                ZoneIntroEntry {
                    id: 31,
                    sound_id: 310,
                    priority: 0,
                    min_delay_minutes: 1,
                },
            ],
            vec![],
        );
        let mut r = row(1, ZONE, 0, 0);
        r.zone_intro_music_id = 31;
        let mut slots = ZoneSoundSlots::default();
        area_list_update_reverb_for_location(
            &mut slots,
            Some(&cat),
            &[r],
            Some(&holding(1)),
            cat.area(ZONE),
            None,
            cx(),
        );
        assert_eq!(slots.slots[SLOT_AREA_INTRO].music, [300, 300]);
        assert_eq!(slots.slots[SLOT_WORLD_STATE_INTRO].music, [310, 310]);
        assert_eq!(slots.desired_music_kit(true, 0.0, false).kit_id(), 310);
    }

    /// `0x4cc143`-`0x4cc162`: a step whose rows no longer hold clears slot 1's reverb, ambience
    /// and music and slot 6's intro, so each selector falls back to the area's slot 0.
    #[test]
    fn a_step_without_a_match_clears_the_override_and_the_selectors_fall_to_the_area() {
        let mut r = row(1, ZONE, 0, 11);
        r.sound_ambience_id = 21;
        r.sound_provider_preferences_id = 84;
        r.zone_intro_music_id = 31;
        let rows = [r];
        let mut slots = ZoneSoundSlots::default();
        wmo_step(&mut slots, &rows, &holding(1), None, None, false);
        assert_eq!(slots.desired_music_kit(true, 0.0, false).kit_id(), 310);
        assert_eq!(slots.desired_ambience_kit(true).kit, 211);
        assert_eq!(slots.desired_reverb(false), 84);
        wmo_step(&mut slots, &rows, &holding(0), None, None, false);
        assert_eq!(slots.slots[SLOT_WORLD_STATE].music, [-1, -1]);
        assert_eq!(slots.slots[SLOT_WORLD_STATE].ambience, [-1, -1]);
        assert_eq!(slots.slots[SLOT_WORLD_STATE].reverb, -1);
        assert_eq!(slots.slots[SLOT_WORLD_STATE_INTRO].music, [-1, -1]);
        assert_eq!(slots.desired_music_kit(true, 0.0, false).kit_id(), 101);
        assert_eq!(slots.desired_ambience_kit(true).kit, 201);
        assert_eq!(slots.desired_reverb(false), 7);
    }
}
