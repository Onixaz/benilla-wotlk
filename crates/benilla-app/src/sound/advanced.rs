//! The advanced sounds: a kit with a `SoundEntriesAdvanced` row joins this list instead of playing
//! (`0x4c6e3e`, `0x4cb580`), and the list plays, stops and mixes it by the row (`0x4ca7b0`).
//!
//! Deviation, for the voices it saves: a loop out of range or refused a voice holds no channel, only
//! its fade, and a one-shot neither heard nor ducking is not opened; the reference plays both silent.

use anyhow::Result;
use bevy::prelude::*;

use benilla_assets::WorldAssets;
use benilla_formats::SoundAdvancedRow;

use super::kit::{
    copy_blocks, play_kit_ext, within, ActiveChannel, ChannelFade, Follow, KitRef, PlayExtras,
    SoundCategory, SoundKits, Tag, NEAR_SQ,
};
use super::{math, SoundConfig, SoundOutput};

/// A day in ms, the clock the hours of a row run on (`0x9f26a4`).
const DAY_MS: i32 = 86_400_000;

/// A loop's fades in and out (`0x9ebbc4`).
const LOOP_FADE_SECS: f32 = 3.0;

/// A one-shot's fades (`0x9f1968`).
const ONE_SHOT_FADE_SECS: f32 = 0.01;

/// `Usage`, forced to 0 by a caller that loops (`0x4cb6b1`); past 2 a sound never plays
/// (`0x4c9de4`).
pub(super) const USAGE_LOOP: i32 = 0;
pub(super) const USAGE_REPEAT: i32 = 1;
pub(super) const USAGE_ONCE: i32 = 2;

/// One play of an advanced sound, which names its channel: a loop that changes its take leaves the
/// old channel to fade under the number it had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Take {
    pub(super) id: u32,
    number: u32,
}

/// A play handed to the list.
pub(super) struct Request {
    pub(super) kit: u32,
    /// How many files the kit has: a loop changes its take only among several (`0x4ca8fd`).
    pub(super) files: usize,
    /// The kit's `DistanceCutoff`.
    pub(super) cutoff: f32,
    /// `None` and the origin are one: no place (`0x4cb811`).
    pub(super) pos: Option<Vec3>,
    /// The way the cone faces; zero is no cone.
    pub(super) facing: Vec3,
    pub(super) tag: Tag,
    /// The object the sound follows.
    pub(super) follows: Option<Entity>,
    pub(super) force_loop: bool,
    /// Skip the near test, the caller's distance check at 0 (`0x4cb5d2`).
    pub(super) stacks: bool,
}

/// One sound of the list (`0x4ca040`), its row's values as `0x4cb580` corrects them.
pub(super) struct AdvancedSound {
    id: u32,
    kit: u32,
    files: usize,
    row: SoundAdvancedRow,
    usage: i32,
    /// The hours' offset, drawn once (`0x4cb6a0`).
    offset: i32,
    pub(super) tag: Tag,
    pub(super) follows: Option<Entity>,
    pub(super) pos: Vec3,
    facing: Vec3,
    /// How far the sound is heard: its kit's cutoff or its 2D radius; 0 is any distance.
    range: f32,
    /// Its fade-out is asked for; a loop that then falls silent leaves the list (`0x4cab35`).
    stopped: bool,
    /// Its object effect let go of it (`0x6f6394`).
    let_go: bool,
    /// The ms to the next play, or the next take (`+0x5c`).
    next: i32,
    /// The volume of the hour (`+0x54`).
    volume: f32,
    /// Its ducking has reached down (`+0x80`).
    in_range: bool,
    /// How far the sound is 3D: 0 all 2D, 1 all 3D (`0x8787b0`).
    pan: f32,
    /// The current take's number, 0 before the first.
    take: u32,
    /// The current take has a live channel, read off the channels each update.
    voiced: bool,
    /// The fade of a loop playing without a channel, past its range or refused a voice.
    away: Option<ChannelFade>,
    /// The current take keeps its kit from doubling, until its stop (`0x4c63de`).
    blocks: bool,
}

impl AdvancedSound {
    /// Whether the reference's sound would be playing (`0x878730`).
    fn playing(&self) -> bool {
        self.voiced || self.away.is_some()
    }

    /// Whether the sound is a loop of `kit` past its range at a place `near` picks.
    pub(super) fn away_at(&self, kit: u32, near: impl Fn(Vec3) -> bool) -> bool {
        self.away.is_some() && self.kit == kit && near(self.pos)
    }

    /// Whether the sound is a loop without a channel that keeps `kit` from doubling.
    pub(super) fn away_blocks(&self, kit: u32) -> bool {
        self.blocks && self.away_at(kit, |_| true)
    }

    /// Whether the sound is the one `id` names.
    pub(super) fn is(&self, id: Option<u32>) -> bool {
        id == Some(self.id)
    }

    fn placed(&self) -> bool {
        self.pos != Vec3::ZERO
    }

    fn heard_from(&self, listener: Vec3) -> bool {
        within(listener, self.pos, self.range)
    }

    /// The least and the most of the interval (`0x4ca8ff`).
    fn interval(&self) -> [i32; 2] {
        self.row.interval
    }

    fn keeps_hours(&self) -> bool {
        self.row.times != [0; 4]
    }

    /// `now`, past midnight on the day the hours began (`0x4c9cf0`, `0x4caa70`).
    fn clock(&self, now: i32) -> i32 {
        let [a, .., d] = self.row.times;
        if d + self.offset >= DAY_MS && now < self.offset + a {
            now + DAY_MS
        } else {
            now
        }
    }

    /// Whether the sound plays at `now` (`0x4c9cf0`).
    fn in_hours(&self, now: i32) -> bool {
        let [a, .., d] = self.row.times;
        let now = self.clock(now);
        !self.keeps_hours() || (a + self.offset..=d + self.offset).contains(&now)
    }

    /// The volume of the hour: up from A to B, down from C to D. 12340 leaves the offset out of
    /// both slopes (`0x4caa91`, `0x4caae3`), a bug: a sound moved early would start half up.
    fn volume_at(&self, now: i32) -> f32 {
        let [a, b, c, d] = self.row.times;
        let now = self.clock(now) - self.offset;
        let part = |from: i32, to: i32| (now - from) as f32 / (to - from) as f32;
        if now < b {
            part(a, b).clamp(0.0, 1.0) // `0x4caa8e`
        } else if now < c {
            1.0 // `0x4caad9`
        } else if now < d {
            (1.0 - part(c, d)).clamp(0.0, 1.0) // `0x4caaeb`
        } else {
            0.0
        }
    }

    /// How far the sound is 3D from `listener` (`0x4ca964`).
    fn pan_from(&self, listener: Vec3) -> f32 {
        let (inner, outer) = (self.row.inner_radius_2d, self.row.outer_radius_2d);
        if outer <= 0.0 {
            return 1.0; // `0x4ca973`
        }
        let d_sq = math::dist_sq(listener, self.pos);
        if d_sq <= inner * inner {
            0.0 // `0x4ca9c1`
        } else if d_sq > outer * outer {
            1.0 // `0x4ca9e9`
        } else {
            (d_sq.sqrt() - inner) / (outer - inner)
        }
    }

    fn ducks(&self) -> bool {
        self.row.duck.iter().any(|d| (0.0..1.0).contains(d))
    }

    /// Whether the listener stands inside the sound's ducking (`0x4ca589`).
    fn ducks_at(&self, listener: Vec3) -> bool {
        let [inner, outer] = self.row.influence;
        let d = listener.distance(self.pos);
        !self.placed() || d < inner || (d < outer && self.in_range)
    }

    fn cone(&self) -> Cone {
        Cone {
            facing: self.facing,
            angles: self.row.cone_angles,
            outside_volume: self.row.cone_outside_volume,
        }
    }
}

/// The way a sound faces and how it falls off behind; a zero facing is no cone.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Cone {
    facing: Vec3,
    angles: [f32; 2],
    outside_volume: f32,
}

impl Cone {
    /// The gain at `listener` of a sound at `pos`: whole inside the inner angle, the outside volume
    /// past the outer one, both over the full circle (`0x8dcf80`).
    fn gain(&self, listener: Vec3, pos: Vec3) -> f32 {
        let [inside, outside] = self.angles;
        let (Some(facing), Some(to)) = (
            self.facing.try_normalize(),
            (listener - pos).try_normalize(),
        ) else {
            return 1.0;
        };
        let angle = (1.0 - to.dot(facing)) * 180.0;
        if angle < inside {
            1.0
        } else if angle < outside {
            let part = (angle - inside) / (outside - inside);
            1.0 + (self.outside_volume - 1.0) * part
        } else {
            self.outside_volume
        }
    }
}

/// The volume a row's sound plays under, whatever its caller's (`0x4c9dc0`).
pub(super) fn category(row: &SoundAdvancedRow) -> SoundCategory {
    match row.volume_slider {
        1 => SoundCategory::Music,
        2 => SoundCategory::Ambience,
        _ => SoundCategory::Sfx,
    }
}

/// One sound's ducking of the three volumes (`0x4ca1e0`).
struct Suppressor {
    /// `None` once the sound is gone or the listener has left it: the levels then come back.
    sound: Option<u32>,
    levels: [f32; 3],
    unduck_ms: i32,
}

/// The advanced sounds and their ducking (`0xb4ad2c`, `0xac392c`).
#[derive(Default)]
pub(crate) struct AdvancedSounds {
    /// In the order they came, which is their ids' (`0xac390c`).
    sounds: Vec<AdvancedSound>,
    suppressors: Vec<Suppressor>,
    last_id: u32,
    /// The clock of the last update (`0xb4ad38`).
    now: i32,
}

/// What an advanced sound makes of its channel's mix.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Mix {
    /// Where the sound is now, for the current take.
    pub(super) pos: Option<Vec3>,
    /// How far the sound is 3D.
    pub(super) pan: f32,
    cone: Cone,
    /// The volume of the hour.
    pub(super) volume: f32,
    /// How far a loop is heard, 0 for any distance.
    pub(super) range: f32,
}

impl Default for Mix {
    fn default() -> Self {
        Self {
            pos: None,
            pan: 1.0,
            cone: Cone::default(),
            volume: 1.0,
            range: 0.0,
        }
    }
}

impl Mix {
    /// The gain at `listener` of the place `pos`, `attenuation` in 3D and whole in 2D.
    pub(super) fn attenuated(&self, attenuation: f32, listener: Vec3, pos: Vec3) -> f32 {
        1.0 + (attenuation * self.cone.gain(listener, pos) - 1.0) * self.pan
    }
}

impl AdvancedSounds {
    /// Set the clock to `day`'s part of the game day, or `dt` seconds on without one, and return the
    /// ms that passed; a clock set back is none (`0x4ca7db`).
    pub(super) fn tick(&mut self, day: Option<f64>, dt: f32) -> i32 {
        let now = match day {
            Some(day) => (day * f64::from(DAY_MS)) as i32,
            None => self.now + (dt * 1000.0).round() as i32,
        };
        let elapsed = (now - self.now).max(0);
        self.now = now;
        elapsed
    }

    pub(super) fn sounds(&self) -> &[AdvancedSound] {
        &self.sounds
    }

    pub(super) fn sounds_mut(&mut self) -> &mut [AdvancedSound] {
        &mut self.sounds
    }

    fn sound(&self, id: u32) -> Option<&AdvancedSound> {
        let at = self.sounds.binary_search_by_key(&id, |s| s.id).ok()?;
        self.sounds.get(at)
    }

    fn sound_mut(&mut self, id: u32) -> Option<&mut AdvancedSound> {
        let at = self.sounds.binary_search_by_key(&id, |s| s.id).ok()?;
        self.sounds.get_mut(at)
    }

    /// Drop the sounds `ends` picks (`0x4cb1d0`); their ducking comes back (`0x4ca080`). Returns
    /// how many.
    pub(super) fn remove(&mut self, mut ends: impl FnMut(&AdvancedSound) -> bool) -> usize {
        let Self {
            sounds,
            suppressors,
            ..
        } = self;
        let before = sounds.len();
        sounds.retain(|s| {
            let end = ends(s);
            if end {
                let own = suppressors.iter_mut().filter(|p| p.sound == Some(s.id));
                own.for_each(|p| p.sound = None);
            }
            !end
        });
        before - sounds.len()
    }

    /// Drop the sounds on the handle of a kit effect whose root is no longer `alive` (`0x4c744b`,
    /// `0x4cab2b`); the pump stops their channels or lets them ring (`0x6f8843`).
    pub(super) fn end_with_effects(&mut self, alive: impl Fn(Entity) -> bool) {
        self.remove(|s| s.tag.handle_of.is_some_and(|root| !alive(root)));
    }

    /// Drop every sound and all ducking, as the world's teardown does (`0x4cb3b0`).
    pub(super) fn clear(&mut self) {
        self.sounds.clear();
        self.suppressors.clear();
    }

    /// Drop the ducking alone, the sound restart's part (`0x4ca4e0`).
    pub(super) fn clear_ducking(&mut self) {
        self.suppressors.clear();
    }

    pub(super) fn idle(&self) -> bool {
        self.sounds.is_empty() && self.suppressors.is_empty()
    }

    /// What the others leave of `category`'s volume for the sound `own` (`0x4c9fe0`): the lowest
    /// level, forgetting those listed ahead of `own`'s own, as 12340 does (`0x4ca014`).
    pub(super) fn duck(&self, category: SoundCategory, own: Option<u32>) -> f32 {
        let i = match category {
            SoundCategory::Sfx => 0,
            SoundCategory::Music => 1,
            SoundCategory::Ambience => 2,
        };
        self.suppressors.iter().fold(1.0, |volume, s| {
            if s.sound.is_some() && s.sound == own {
                1.0
            } else {
                s.levels[i].min(volume)
            }
        })
    }

    /// The mix of the channel that plays `take` and had `last`; `None` once its sound is gone. A
    /// take the next one plays over keeps its place and its 2D part (`0x4ca94d`, `0x4caa17`).
    pub(super) fn mix(&self, take: Take, last: &Mix) -> Option<Mix> {
        let s = self.sound(take.id)?;
        let (volume, range) = (s.volume, s.range);
        if take.number != s.take {
            return Some(Mix {
                pos: None,
                volume,
                range,
                ..*last
            });
        }
        Some(Mix {
            pos: (s.placed() || s.usage == USAGE_LOOP).then_some(s.pos),
            pan: s.pan,
            cone: s.cone(),
            volume,
            range,
        })
    }

    /// The channel of `take` went out of range: its loop plays on without one.
    pub(super) fn leave(&mut self, take: Take, fade: Option<ChannelFade>) {
        if let Some(s) = self.sound_mut(take.id).filter(|s| s.take == take.number) {
            s.away = fade;
        }
    }

    /// Whether the play `take` keeps its kit from doubling.
    pub(super) fn blocks(&self, take: Take) -> bool {
        self.sound(take.id).is_none_or(|s| s.blocks)
    }

    /// Whether a sound of the row `row` is listed beside `pos` (`0x4ca130`).
    pub(super) fn beside(&self, row: u32, pos: Vec3) -> bool {
        let mut sounds = self.sounds.iter();
        sounds.any(|s| s.row.id == row && math::dist_sq(s.pos, pos) < NEAR_SQ)
    }

    /// Add `request` on `row` (`0x4cb580`) and return its id; `None` when one of the row is near.
    fn add(
        &mut self,
        mut row: SoundAdvancedRow,
        request: Request,
        kits: &mut SoundKits,
    ) -> Option<u32> {
        let near = |p: Vec3| self.beside(row.id, p);
        // The refusal needs a place and the caller's check (`0x4cb5c9`, `0x4cb5d2` -> `0x4ca130`).
        if !request.stacks && request.pos.is_some_and(near) {
            return None;
        }
        // Each hour not before the last (`0x4cb66a`, `0x4cb679`, `0x4cb689`).
        for i in 1..4 {
            if row.times[i] < row.times[i - 1] {
                row.times[i] += DAY_MS;
            }
        }
        for duck in &mut row.duck {
            if !(0.0..=1.0).contains(duck) {
                *duck = 1.0;
            }
        }
        if row.influence[1] < row.influence[0] {
            row.influence[0] = row.influence[1]; // `0x4cb7b5`
        }
        if row.cone_angles[1] < row.cone_angles[0] {
            row.cone_angles[0] = row.cone_angles[1]; // `0x4cb7f7`
        }
        let usage = if request.force_loop {
            USAGE_LOOP
        } else {
            row.usage
        };
        self.last_id += 1;
        self.sounds.push(AdvancedSound {
            id: self.last_id,
            kit: request.kit,
            files: request.files,
            usage,
            offset: random_between(-row.random_offset, row.random_offset, kits.roll()),
            tag: request.tag,
            follows: request.follows,
            pos: request.pos.unwrap_or(Vec3::ZERO),
            facing: request.facing,
            range: if request.cutoff > 0.0 {
                request.cutoff.max(row.outer_radius_2d)
            } else {
                0.0
            },
            stopped: false,
            let_go: false,
            next: random_between(row.interval[0], row.interval[1], kits.roll()),
            volume: 1.0,
            in_range: false,
            pan: 1.0,
            take: 0,
            voiced: false,
            away: None,
            blocks: true,
            row,
        });
        Some(self.last_id)
    }

    /// Start ducking for the sound `id` where its row ducks and it does not already (`0x4ca1e0`).
    fn suppress(&mut self, id: u32) {
        let Some(s) = self.sound(id).filter(|s| s.ducks()) else {
            return;
        };
        let unduck_ms = s.row.duck_ms[1];
        if self.suppressors.iter().all(|p| p.sound != Some(id)) {
            self.suppressors.push(Suppressor {
                sound: Some(id),
                levels: [1.0; 3],
                unduck_ms,
            });
        }
    }

    /// Step the ducking by `elapsed` ms (`0x4ca4f0`): down while the listener is near the sound,
    /// back up once he leaves or the sound is gone, and off the list once all is back.
    fn step_ducking(&mut self, elapsed: i32, listener: Vec3) {
        for at in 0..self.suppressors.len() {
            for i in 0..3 {
                let own = self.suppressors[at].sound;
                let near = own.and_then(|id| {
                    let s = self.sound_mut(id)?;
                    s.in_range = s.ducks_at(listener);
                    s.in_range.then(|| (s.row.duck[i], s.row.duck_ms[0]))
                });
                if let Some((duck, down_ms)) = near {
                    let level = &mut self.suppressors[at].levels[i];
                    *level = if down_ms > 0 {
                        (*level - elapsed as f32 / down_ms as f32).max(duck)
                    } else {
                        duck // `0x4ca64f`
                    };
                    continue;
                }
                if own.is_some() {
                    // Every ducking of a sound he left lets go of it, and comes back from the next
                    // volume on (`0x4ca5ce`).
                    let left = self.suppressors.iter_mut().filter(|p| p.sound == own);
                    left.for_each(|p| p.sound = None);
                    continue;
                }
                let p = &mut self.suppressors[at];
                p.levels[i] = if p.unduck_ms > 0 {
                    (p.levels[i] + elapsed as f32 / p.unduck_ms as f32).min(1.0)
                } else {
                    1.0
                };
            }
        }
        self.suppressors
            .retain(|p| p.sound.is_some() || p.levels != [1.0; 3]);
    }

    /// Note which sounds' current takes have a live channel.
    fn read_voices(&mut self, channels: &[ActiveChannel]) {
        for s in &mut self.sounds {
            s.voiced = false;
        }
        for take in channels.iter().filter_map(|c| c.live_take()) {
            if let Some(s) = self.sound_mut(take.id).filter(|s| s.take == take.number) {
                s.voiced = true;
            }
        }
    }
}

/// A draw from `low` to `high`, or `high` where they are no range (`0x4c9d90`).
fn random_between(low: i32, high: i32, roll: u32) -> i32 {
    if high <= low {
        return high;
    }
    let span = (i64::from(high) - i64::from(low)) as u64;
    (i64::from(low) + ((span * u64::from(roll)) >> 32) as i64) as i32
}

/// What the plays of the list need.
pub(super) struct Player<'a> {
    pub(super) kits: &'a mut SoundKits,
    pub(super) assets: &'a WorldAssets,
    pub(super) config: &'a SoundConfig,
    pub(super) listener: Vec3,
}

/// Play `request` on its kit's `row` (`0x4c6e69` -> `0x4cb580`). A one-shot starts here and ducks;
/// the rest wait for the update. Returns whether the list holds the sound.
pub(super) fn play(
    out: &mut SoundOutput,
    player: &mut Player,
    row: SoundAdvancedRow,
    request: Request,
) -> Result<bool> {
    let Some(id) = out.advanced.add(row, request, player.kits) else {
        return Ok(false);
    };
    let once = |s: &&AdvancedSound| s.usage == USAGE_ONCE;
    if out.advanced.sound(id).filter(once).is_none() {
        return Ok(true);
    }
    let opened = start(out, player, id);
    if matches!(opened, Ok(true)) {
        out.advanced.suppress(id); // `0x4cb8a5`
    } else {
        out.advanced.remove(|s| s.id == id);
    }
    opened
}

/// Start a take of the sound `id` (`0x4c9dc0`). Returns whether it plays.
fn start(out: &mut SoundOutput, player: &mut Player, id: u32) -> Result<bool> {
    let listener = player.listener;
    let Some(s) = out.advanced.sound_mut(id) else {
        return Ok(false);
    };
    s.take += 1;
    s.voiced = false;
    s.blocks = true;
    let looped = s.usage == USAGE_LOOP;
    let secs = match s.usage {
        USAGE_LOOP => LOOP_FADE_SECS,
        USAGE_REPEAT | USAGE_ONCE => ONE_SHOT_FADE_SECS,
        _ => return Ok(false),
    };
    let fade = ChannelFade::from_silence(secs, secs);
    // A one-shot under the loading screen waits for the drop, from wherever it is.
    let heard = player.config.world_hold || s.heard_from(listener);
    let kit = s.kit;
    if looped && player.kits.single(kit) && copy_blocks(out, kit, Some(id)) {
        return Ok(false); // refused at any distance, and asked again with a new fade (`0x4cab55`)
    }
    let Some(s) = out.advanced.sound_mut(id) else {
        return Ok(false);
    };
    if looped && !heard {
        s.away = Some(fade);
        return Ok(true);
    }
    s.away = None;
    let silent = s.placed() && !heard;
    if silent && !(s.ducks() && s.ducks_at(listener)) {
        return Ok(false);
    }
    let opened = open(out, player, id, fade)?;
    // A loop refused a voice plays on without one, where the reference's goes virtual (`0x87d9cb`).
    if let Some(s) = out.advanced.sound_mut(id).filter(|_| looped && !opened) {
        s.away = Some(fade);
    }
    Ok(opened || looped)
}

/// Open the current take's channel at `fade`: a loop at its place even where it has none
/// (`0x4c9fb6`), a one-shot without a place in 2D (`0x4c9ead`).
fn open(out: &mut SoundOutput, player: &mut Player, id: u32, fade: ChannelFade) -> Result<bool> {
    let Some(s) = out.advanced.sound(id) else {
        return Ok(false);
    };
    let looped = s.usage == USAGE_LOOP;
    let extras = PlayExtras {
        source: s.tag.source,
        latch: s.tag.latch,
        effect: s.tag.effect,
        held: s.tag.held,
        spell_loop: s.tag.spell_loop,
        follow: s.follows.map_or(Follow::Stay, Follow::Object),
        handle_of: s.tag.handle_of,
        force_loop: looped,
        once: !looped,
        fade: Some(fade),
        take: Some(Take { id, number: s.take }),
        waits: true,
        ..default()
    };
    let (kit, category) = (s.kit, category(&s.row));
    let pos = (s.placed() || looped).then_some(s.pos);
    let opened = play_kit_ext(
        player.kits,
        player.assets,
        out,
        player.config,
        player.listener,
        KitRef::Id(kit),
        pos,
        category,
        extras,
    )?;
    if let Some(s) = out.advanced.sound_mut(id) {
        s.voiced = opened;
        if opened {
            s.away = None;
        }
    }
    Ok(opened)
}

/// How [`stop_take`] stops.
#[derive(Clone, Copy, PartialEq)]
enum Stop {
    AtOnce,
    /// Over the take's own fade.
    Fading,
    /// Fading, for the next take to play over it.
    ForNext,
}

/// Stop the current take of the sound `id` (`0x4c9d50`, `0x4ca8b4`).
fn stop_take(out: &mut SoundOutput, id: u32, stop: Stop) {
    let Some(s) = out.advanced.sound_mut(id) else {
        return;
    };
    s.stopped = true;
    s.blocks = false;
    match s.away.as_mut() {
        Some(fade) if stop == Stop::Fading => fade.fade_out(),
        _ => s.away = None,
    }
    s.voiced &= stop == Stop::Fading;
    let take = s.take;
    let current = |c: &ActiveChannel| c.live_take() == Some(Take { id, number: take });
    if let Some(at) = out.channels.iter().position(current) {
        match stop {
            Stop::AtOnce => out.channels.remove(at).cut(),
            Stop::Fading => out.channels[at].fade_out(),
            Stop::ForNext => {
                out.channels[at].fade_out();
                out.channels[at].detach();
            }
        }
    }
}

/// The list's update, `elapsed` ms after the last (`0x4ca7b0`).
pub(super) fn update(out: &mut SoundOutput, player: &mut Player, elapsed: i32) {
    let now = out.advanced.now;
    let listener = player.listener;
    out.advanced.step_ducking(elapsed, listener);
    let SoundOutput {
        advanced, channels, ..
    } = &mut *out;
    advanced.read_voices(channels);
    let mut at = 0;
    while let Some(s) = out.advanced.sounds.get_mut(at) {
        let id = s.id;
        match step(out, player, id, now, elapsed) {
            Ok(true) => at += 1,
            Ok(false) => {
                out.advanced.remove(|s| s.id == id);
            }
            // A kit that cannot play stays silent; asking again each frame would only repeat it.
            Err(e) => {
                warn!("advanced sound: {e:#}");
                out.advanced.remove(|s| s.id == id);
            }
        }
    }
}

/// One sound's update; `false` once it leaves the list (`0x4ca829`).
fn step(
    out: &mut SoundOutput,
    player: &mut Player,
    id: u32,
    now: i32,
    elapsed: i32,
) -> Result<bool> {
    let Some(s) = out.advanced.sound_mut(id) else {
        return Ok(false);
    };
    let in_hours = s.in_hours(now);
    let interval = s.interval();
    if !s.playing() {
        // `0x4cab15`: a finished one-shot, a stopped loop and what its effect let go of end.
        if s.usage == USAGE_ONCE || (s.usage == USAGE_LOOP && s.stopped) || s.let_go {
            return Ok(false);
        }
        if !in_hours {
            return Ok(true);
        }
        if s.usage == USAGE_LOOP {
            start(out, player, id)?; // `0x4cab55`
        } else if s.usage == USAGE_REPEAT {
            s.next = s.next.saturating_sub(elapsed);
            if s.next < 0 {
                start(out, player, id)?; // `0x4cab73`
                let next = random_between(interval[0], interval[1], player.kits.roll());
                if let Some(s) = out.advanced.sound_mut(id) {
                    s.next = next;
                }
            }
        }
        return Ok(true);
    }
    if !in_hours {
        // A one-shot rings out (`0x4ca899`); a loop fades, or is cut where the hour is silent.
        if s.usage == USAGE_LOOP {
            let silent = s.volume <= 0.0;
            stop_take(out, id, if silent { Stop::AtOnce } else { Stop::Fading });
        }
        return Ok(true);
    }
    if s.usage == USAGE_LOOP && s.files > 1 && interval[0] > 0 && interval[1] > 0 {
        s.next = s.next.saturating_sub(elapsed);
        if s.next < 0 {
            stop_take(out, id, Stop::ForNext); // `0x4ca926`
            start(out, player, id)?;
            let next = random_between(interval[0], interval[1], player.kits.roll());
            if let Some(s) = out.advanced.sound_mut(id) {
                s.next = next;
            }
        }
    }
    let listener = player.listener;
    let Some(s) = out.advanced.sound_mut(id) else {
        return Ok(false);
    };
    s.pan = s.pan_from(listener);
    // A sound with a 2D part ducks from inside its influence on (`0x4caa05`).
    let inner = s.row.influence[0];
    let ducks = s.row.outer_radius_2d > 0.0 && math::dist_sq(listener, s.pos) <= inner * inner;
    if s.usage != USAGE_ONCE && s.keeps_hours() {
        s.volume = s.volume_at(now); // `0x4caa43`
    }
    if ducks {
        out.advanced.suppress(id);
    }
    Ok(true)
}

/// Step the fades of the loops without a channel by `dt` seconds, and open one for each that is in
/// range.
pub(super) fn return_to_range(out: &mut SoundOutput, player: &mut Player, dt: f32) {
    for at in 0..out.advanced.sounds.len() {
        let s = &mut out.advanced.sounds[at];
        let Some(fade) = s.away.as_mut() else {
            continue;
        };
        if !fade.step(dt) {
            s.away = None;
            continue;
        }
        let (id, fade) = (s.id, *fade);
        if s.heard_from(player.listener) {
            if let Err(e) = open(out, player, id, fade) {
                warn!("advanced sound: {e:#}");
                out.advanced.sounds[at].away = None;
                out.advanced.sounds[at].stopped = true;
            }
        }
    }
}

/// Fade out the sounds `ends` picks over `secs` and keep them their owner's, to take back
/// (`0x4cb4e0` -> `0x4cb440`). Returns whether there were any.
pub(super) fn release(out: &mut SoundOutput, secs: f32, ends: impl Fn(&Tag) -> bool) -> bool {
    let mut found = false;
    for s in out.advanced.sounds.iter_mut().filter(|s| ends(&s.tag)) {
        s.stopped = true;
        s.let_go = true;
        if let Some(fade) = s.away.as_mut() {
            fade.fade_out_over(secs);
        }
        found = true;
    }
    found
}

/// Take back the sounds `keeps` picks (`0x6f6420`): they fade in again from where they stand.
pub(super) fn take_back(out: &mut SoundOutput, keeps: impl Fn(&Tag) -> bool) -> bool {
    let mut found = false;
    for s in out.advanced.sounds.iter_mut().filter(|s| keeps(&s.tag)) {
        s.let_go = false;
        if let Some(fade) = s.away.as_mut() {
            fade.fade_in();
        }
        found = true;
    }
    found
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod update_tests;
