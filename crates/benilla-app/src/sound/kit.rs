//! The kit player: plays a `SoundEntries` kit by id or by name, as the reference's two kit plays
//! do, through the client's audibility, duplicate and per-bus gates, the depleting weighted
//! variation pick, per-shot volume and pitch variation, and the per-frame channel pump.
//!
//! The variation gates are separate kit flag bits (0x400 pitch, 0x800 volume) and the draw is
//! [`math::variation_draw`]. A looping channel beyond its cutoff stops here and restarts on its
//! next trigger; the reference mutes it past the cutoff and restarts it on re-entry itself.

use std::collections::HashMap;

use anyhow::{anyhow, Context, Result};
use bevy::prelude::*;
use kira::sound::PlaybackState;

use benilla_formats::{sound_kit_flags, SoundKitCatalog};

use crate::creature_anim::LoopHold;
use benilla_assets::{AssetSet, LockRecover, WorldAssets};
use benilla_world::dev_state::DebugState;

use super::math;
use super::mixer::{self, StaticSoundData};
use super::{AudioListener, SoundConfig, SoundOutput};

/// The volume slider that scales a channel (master is global). Set by the caller, as the
/// reference's play drivers set channel flag 0x2 for music, 0x8 for ambience and SFX otherwise;
/// never derived from the kit's `SoundType`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SoundCategory {
    Sfx,
    Music,
    Ambience,
}

/// One kit's depleting variation pool: with all-1 weights, no repeat until every variation has
/// played.
struct PickState {
    remaining: Vec<u32>,
}

/// xorshift32. The client draws from its own engine generator; only the transform of a draw is
/// matched, not the sequence.
struct Rng(u32);

impl Rng {
    fn next(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }
}

/// The kit catalog and play-side caches; present only when the client data loaded.
#[derive(Resource)]
pub(crate) struct SoundKits {
    catalog: SoundKitCatalog,
    /// Decoded SFX by lowercased path, cloned per play with shared frames (SoundFileDataCache).
    cache: HashMap<String, StaticSoundData>,
    pick: HashMap<u32, PickState>,
    rng: Rng,
}

impl SoundKits {
    /// One 32-bit draw for [`bark_chance_pass`], off the stream the per-shot variations share.
    pub(super) fn roll(&mut self) -> u32 {
        self.rng.next()
    }

    /// The kit table, for [`super::vocal`]'s table build, which needs variation counts ahead of
    /// play (the reference reads the kit row's `+0x94` there).
    pub(super) fn catalog(&self) -> &SoundKitCatalog {
        &self.catalog
    }
}

/// A channel's own fade volume, ramped by the pump each frame as the engine's fade pass ramps it
/// (`0x87a2f0`): linear in amplitude, in from silence, out to silence, and turned round from
/// wherever it stands (`0x879400`, `0x879410`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ChannelFade {
    level: f32,
    in_secs: f32,
    out_secs: f32,
    out: bool,
}

impl ChannelFade {
    /// A fade-in from silence over `in_secs`, with `out_secs` for the fade-out to come.
    pub(super) fn from_silence(in_secs: f32, out_secs: f32) -> Self {
        Self {
            level: 0.0,
            in_secs,
            out_secs,
            out: false,
        }
    }

    pub(super) fn fade_in(&mut self) {
        self.out = false;
    }

    pub(super) fn fade_out(&mut self) {
        self.out = true;
    }

    /// Fade out over `secs` from wherever the fade stands: a stop sets the time and leaves the level
    /// (`0x87985d`, `0x879879`).
    fn fade_out_over(&mut self, secs: f32) {
        self.out_secs = secs;
        self.out = true;
    }

    pub(super) fn level(&self) -> f32 {
        self.level
    }

    /// Advance by `dt` seconds; `false` once a fade-out has reached silence.
    fn step(&mut self, dt: f32) -> bool {
        if self.out {
            self.level = (self.level - dt / self.out_secs).max(0.0);
            self.level > 0.0
        } else {
            self.level = (self.level + dt / self.in_secs).min(1.0);
            true
        }
    }
}

/// One playing channel the pump owns, the client's channel struct.
pub(crate) struct ActiveChannel {
    pub(crate) kit: u32,
    /// The entity this channel belongs to; [`Latch`] says whether it also holds a latch, which
    /// the pump's reap releases when the sound stops.
    source: Option<Entity>,
    /// The object the sound follows until it ends or the object goes (`0x879f70`).
    attached: Option<Entity>,
    /// The kit effect whose one sound handle this channel holds, its model root.
    handle_of: Option<Entity>,
    handle: mixer::StaticSoundHandle,
    /// The spatial track keeping the 3D voice alive; `None` = 2D (main track).
    track: Option<mixer::SpatialTrackHandle>,
    pos: Option<Vec3>,
    /// Kit `MinDistance`, the rolloff knee.
    min_dist: f32,
    /// Kit `DistanceCutoff`, the cull radius (0 = never cull).
    cutoff: f32,
    /// The per-shot volume `v` (base + variation) the mix multiplies each frame.
    v: f32,
    /// A driver-animated gain (default 1.0), the fade lane for loops whose volume the pump owns,
    /// such as the liquid loops' 5.0 s ramps; a handle-level fade would be overwritten. Set by
    /// [`set_source_kit_gain`].
    gain: f32,
    /// The channel's own fade ([`ChannelFade`]), `None` for a sound that starts and stops whole.
    pub(super) fade: Option<ChannelFade>,
    /// The object effect this channel plays, which with `source` names it to its manager
    /// ([`super::object_effect`]); its manager places it, so it is never `attached`.
    pub(super) effect: Option<u32>,
    /// The spell effect whose loop this is, its sound handle (`effect+0x34`).
    pub(super) spell_loop: Option<SpellLoop>,
    /// The playback rate the channel opened at, its kit's pitch variation; the pitch an object
    /// effect's modifier sets multiplies it, as the set scales the channel's first frequency
    /// (`0x878760`).
    rate: f64,
    /// The pitch last set on top of `rate`, 1 until one is.
    pitch: f32,
    category: SoundCategory,
    /// The voice bus this channel occupies, for the concurrency cap.
    bus: Bus,
    /// A loop is a bed, which the voice cap never steals ([`stealable`]).
    looping: bool,
    /// The effective amplitude, `category · v · gain · fade · rolloff · near_field`, refreshed
    /// each frame by [`pump_channels`] so the voice cap can rank channels without walking the
    /// world.
    amp: f32,
    /// The channel's place among its kit's loops, which scales `amp` for the ear alone.
    crowd: Crowd,
    /// Which per-unit latch this channel's liveness represents ([`Latch`]).
    pub(super) latch: Latch,
    /// The software-HRTF lowpass's cutoff, on a 3D voice opened with it ([`super::hrtf`]).
    hrtf: Option<std::sync::Arc<super::hrtf::HrtfCutoff>>,
    /// The sub track a 2D voice runs its DSP chain on ([`super::dsp`]).
    _chain_track: Option<kira::track::TrackHandle>,
}

/// The spell effect on the channel's `source` that a looping kit sound belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SpellLoop {
    pub(super) spell_id: u32,
    pub(super) kit_id: u32,
    pub(super) hold: LoopHold,
}

/// Which per-unit latch a channel holds. The reference keeps separate handles on a unit,
/// `[unit+0x8f4]` for its greeting and `[unit+0x908]` for its bark; a `source` tag alone only
/// means the channel belongs to the unit, so a body loop never holds the greeting latch.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Latch {
    /// Ownership only: the pump follows it, a despawn stops it, it blocks nothing (missile and
    /// liquid loops, spell holds).
    #[default]
    None,
    /// The body loop's `[unit+0xac4]`.
    BodyLoop,
    /// The greeting line's `[unit+0x8f4]`: a unit whose greeting still sounds refuses a new one.
    Greeting,
    /// The one-shot bark's `[unit+0x908]`, the per-unit slot of the bark dispatch, carrying the
    /// bark state `[unit+0x930]`. A new bark whose state is `<=` the sounding one is dropped; a
    /// higher one stops it and plays.
    ///
    /// | state | `CreatureSoundData` column | what |
    /// |---|---|---|
    /// | 0 | 10 | the hostile aggro bark (`SMSG_AI_REACTION`) |
    /// | 1 | 28 | the pet's order bark (`SMSG_PET_ACTION_SOUND` selector 0) |
    /// | 2 | 27 | the pet's attack bark (`SMSG_PET_ACTION_SOUND` selector 1) |
    /// | 3 | none | plays nothing, still stops and latches |
    /// | 4 | 6 | the death bark, the maximum |
    ///
    /// The state is read only while `[0x908]` is live, so it can live on the channel.
    Voice(u8),
    /// A `SMSG_PLAY_OBJECT_SOUND` (`0x278`) live on this unit, the `AISOUNDDESC` pool. While one is
    /// live the unit's own vocals of classes 0 to 3 and 8 are suppressed; the player twin has no
    /// such gate. It ends with the sound or when the emitter leaves `DistanceCutoff`.
    ObjectSound,
    /// The unit's emote voice, `[unit+0x934]`: it blocks nothing, a new emote voice stops the
    /// sounding one. Shared by the text-emote voice and the `$CSD` anim event.
    EmoteVoice,
}

/// The class-bark chance roll: `r = MulHi32(101, rand32)` in 0..=100, pass iff `threshold >= r`, so
/// P = (threshold + 1) / 101. The reference's generator is not reproduced: any 32-bit draw serves,
/// the arithmetic matches.
pub(super) fn bark_chance_pass(threshold: u32, roll: u32) -> bool {
    ((101u64 * u64::from(roll)) >> 32) as u32 <= threshold
}

/// The class-5 (`$FDX` stand) threshold, 40 in both the creature table and the player twin. Only
/// classes 0, 2 and 5 are below 100, so `$WNG`, `$WGG` (classes 7, 10) and the ALERT bark (class 8)
/// always pass.
pub(super) const STAND_CHANCE: u32 = 40;

/// The class-0 (exertion) threshold; the player twin is 35, so a player grunts about half as often.
/// Class 1 (ExertionCritical) is 100 in both, so a crit always grunts.
pub(super) const EXERTION_CHANCE_CREATURE: u32 = 70;
/// The player twin of [`EXERTION_CHANCE_CREATURE`].
pub(super) const EXERTION_CHANCE_PLAYER: u32 = 35;

/// The class-2 (ordinary injury) threshold; the player twin is 30. The twin is the victim's: the
/// roll runs in its `[vtable+0x88]`, on the route → the column selector. Classes 3 (InjuryCritical)
/// and 9 (InjuryCrushingBlow) are 100 in both and never rolled.
pub(super) const INJURY_CHANCE_CREATURE: u32 = 60;
/// The player twin of [`INJURY_CHANCE_CREATURE`].
pub(super) const INJURY_CHANCE_PLAYER: u32 = 30;

/// The class-5 cooldown: 10 000 ms on one global timestamp shared by every unit, stamped on an
/// allowed attempt before the column-is-zero bail, so a silent or culled `$FDX` burns it too.
pub(super) const STAND_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(10);

/// A voice bus, the reference's sound type (the play options' first field) and index into its cap
/// table. A play on a full bus is refused (`0x4c6ae2`), with no steal or queue, and callers do not
/// retry.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) struct Bus(pub(super) u8);

impl Bus {
    /// Bus 0, uncapped: spell impacts, UI, music, ambience, the `$CSS` miss whoosh and the `$FSD`
    /// armor foley, and every play not routed elsewhere.
    pub(super) const DEFAULT: Bus = Bus(0);

    /// Bus 7, cap 1 (`0x986d74`): your character's error speech, its only tenant. The reference
    /// tries the annoyed line and then the ordinary one; this cap keeps the second from sounding
    /// over the first.
    pub(super) const ERROR_SPEECH: Bus = Bus(7);

    /// Bus 9, cap 1: the attacker's exertion vocal (classes 0 and 1), one in the world at a time.
    /// The reference routes a creature with template flag `0x20` to bus 15, also cap 1
    /// (`0x746b30`).
    pub(super) const EXERTION: Bus = Bus(9);

    /// Bus 10, cap 2 (`0x4d0768`): a connecting swing's whoosh (`WeaponSwingSounds2`); the
    /// reference plays it or the miss whoosh on bus 0, never both.
    pub(super) const WEAPON_SWING: Bus = Bus(10);

    /// Bus 11, cap 2: the victim's wound vocal (classes 2, 3 and 9; no shipped row populates 9).
    /// Bus 16 is its twin for a creature with template flag `0x20`, also cap 2.
    pub(super) const INJURY: Bus = Bus(11);

    /// Bus 12, cap 1 (`0x763234`): the local player's own wound vocal, which the player twin
    /// substitutes for classes 2, 3 and 9. Exertion stays on [`Self::EXERTION`].
    pub(super) const SELF_INJURY: Bus = Bus(12);

    /// Bus 13, cap 6 (`0x4cf2f2`): the terrain footstep off `$FSD`, every unit's but your own. The
    /// same `$FSD` first plays the armor foley on bus 0 (`0x7472a7`).
    pub(super) const FOOTSTEP: Bus = Bus(13);

    /// Bus 17, cap 4 (`0x4cf2ae`): your own character's terrain footstep, which a crowd's steps
    /// therefore never keep out.
    pub(super) const OWN_FOOTSTEP: Bus = Bus(17);

    /// Bus 14, cap 4 (`0x4d06db`): melee contact, the `WeaponImpactSounds` hit, the
    /// `CustomAttack[n]` column that replaces it and the parry or block clang. The deflect clang is
    /// a fixed kit on bus 0.
    pub(super) const MELEE_IMPACT: Bus = Bus(14);

    /// The bus of a terrain footstep: your own character's or another unit's (`0x4cee50`).
    pub(super) const fn step(own: bool) -> Bus {
        if own {
            Self::OWN_FOOTSTEP
        } else {
            Self::FOOTSTEP
        }
    }
}

/// "No cap", as the reference's table writes it.
const UNCAPPED: u32 = 0x7fff_ffff;

/// The reference's cap table, `0x9f2268`: 18 dwords with no writer, read only. The first six are
/// effects, music, ambience, cinematic, script sound and script music.
const BUS_CAP: [u32; 18] = [
    UNCAPPED, UNCAPPED, UNCAPPED, UNCAPPED, UNCAPPED, UNCAPPED, 1, 1, 2, 1, 2, 2, 1, 6, 4, 1, 2, 4,
];

/// How many copies of one kit sound at once: the size of the sound group the reference makes for
/// each kit (`0x4cbdd2`). Copies of one file that start together add up, so a mass buff would
/// distort without it. A one-shot past it stops the quietest copy ([`quietest_copy`]), and a loop
/// past it plays on in silence ([`Crowd`]); neither is refused.
///
/// Deviation: the reference has two such groups per kit and moves a file from the first to the
/// second once it has played for 400 ms (`0x87a68b`). One-shots share one group here, and loops
/// the other. In its second group the reference silences some one-shots instead of stopping them
/// (play option `+0x30`, other units' steps at `0x4cf2fc`), and stops some spell loops.
const SAME_KIT_MAX: usize = 3;

/// The time a loop takes to fall silent past [`SAME_KIT_MAX`], or to come back (`0x4c59cb`,
/// `0x4c6e19`).
const CROWD_FADE_SECS: f32 = 0.5;

/// A loop's place among the copies of its kit: past the [`SAME_KIT_MAX`] loudest it is silent, and
/// it comes back when one of those ends or moves away (`0x8d330c`).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Crowd {
    level: f32,
}

impl Crowd {
    /// A sound opens silent when its group is full (`0x8d62d4`, `0x8e0253`).
    fn opening(looping: bool, live_copies: usize) -> Self {
        let silent = looping && live_copies >= SAME_KIT_MAX;
        Self {
            level: if silent { 0.0 } else { 1.0 },
        }
    }

    fn silent(self) -> bool {
        self.level == 0.0
    }

    /// Advance by `dt` seconds towards silence or full; `true` when the level moved.
    fn step(&mut self, silent: bool, dt: f32) -> bool {
        let before = self.level;
        let by = dt / CROWD_FADE_SECS;
        self.level = if silent {
            (before - by).max(0.0)
        } else {
            (before + by).min(1.0)
        };
        self.level != before
    }
}

/// The copy a new one-shot replaces: the quietest, and of equals the oldest (`0x8d6276`, over a
/// list the engine sorts by loudness at `0x8e067e`). `copies` runs oldest first.
fn quietest_copy(copies: impl Iterator<Item = (usize, f32)>) -> Option<usize> {
    copies
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| index)
}

/// Whether a loop of loudness `amp` is past the [`SAME_KIT_MAX`] loudest of its kit, given the
/// loudness of the others, `(amp, newer)`. Of equals the newer one comes first (`0x8dcd30`).
fn crowded_out(amp: f32, others: impl Iterator<Item = (f32, bool)>) -> bool {
    others
        .filter(|&(other, newer)| other > amp || (other == amp && newer))
        .nth(SAME_KIT_MAX - 1)
        .is_some()
}

/// The live copies of `kit` in the group a play joins, `(index, loudness)`, oldest first.
fn live_copies(
    channels: &[ActiveChannel],
    kit: u32,
    looping: bool,
) -> impl Iterator<Item = (usize, f32)> + '_ {
    channels
        .iter()
        .enumerate()
        .filter(move |(_, c)| {
            c.kit == kit && c.looping == looping && c.handle.state() != PlaybackState::Stopped
        })
        .map(|(i, c)| (i, c.amp))
}

/// Make room for a new play of `kit`: a one-shot past [`SAME_KIT_MAX`] stops the quietest copy, a
/// loop past it opens silent and takes no voice. `None` when no voice is to be had.
fn make_room(out: &mut SoundOutput, kit: u32, looping: bool, amp: f32) -> Option<Crowd> {
    let copies = live_copies(&out.channels, kit, looping).count();
    if !looping && copies >= SAME_KIT_MAX {
        if let Some(i) = quietest_copy(live_copies(&out.channels, kit, looping)) {
            out.channels.remove(i).handle.stop(mixer::declick());
            out.copies_dropped += 1;
        }
    }
    let crowd = Crowd::opening(looping, copies);
    (crowd.silent() || claim_voice(out, amp)).then_some(crowd)
}

/// Step every loop's [`Crowd`]. It compares each loop with the loops of its own kit only.
fn silence_crowded_loops(channels: &mut [ActiveChannel], dt: f32) {
    for i in 0..channels.len() {
        let (kit, amp) = (channels[i].kit, channels[i].amp);
        if !channels[i].looping {
            continue;
        }
        let silent = crowded_out(
            amp,
            live_copies(channels, kit, true)
                .filter(|&(j, _)| j != i)
                .map(|(j, other)| (other, j > i)),
        );
        let ch = &mut channels[i];
        if ch.crowd.step(silent, dt) {
            ch.handle
                .set_volume(mixer::amp_to_db(amp * ch.crowd.level), mixer::glide());
        }
    }
}

/// The reference's per-kit suppressor: kit flag 0x20 and a same-kit channel still live (lifts it
/// into the flags word the pre-play gate reads).
fn no_duplicates_blocks(dedupe_exempt: bool, flags: u32, live_same_kit: usize) -> bool {
    !dedupe_exempt && flags & sound_kit_flags::NO_DUPLICATES != 0 && live_same_kit > 0
}

/// Whether a play loops: the caller's loop mode, else the kit's 0x200 flag (`0x4c6da7`).
pub(super) fn loops(force_loop: bool, once: bool, flags: u32) -> bool {
    force_loop || (!once && flags & sound_kit_flags::LOOPING != 0)
}

/// Make room for one more voice or refuse; `true` if the caller may start a sound. At the ceiling
/// the quietest live one-shot loses its slot to a louder newcomer, and a newcomer quieter than
/// everything is dropped.
///
/// Deviation: the reference opens 512 virtual channels over its software voices (the engine init,
/// `System::init(512, …)` at `0x87d9cb`), so a voice that loses its slot goes virtual and returns
/// when it is audible again; here it stops.
fn claim_voice(out: &mut SoundOutput, candidate_amp: f32) -> bool {
    let ceiling = out.engine.voices;
    if out.live_voices() >= ceiling {
        // Reap first: a channel that ended earlier this frame would still count against the
        // ceiling until the pump runs.
        out.channels
            .retain(|c| c.handle.state() != PlaybackState::Stopped);
    }
    let stealable = out
        .channels
        .iter()
        .enumerate()
        .filter(|(_, c)| stealable(c.looping, c.latch))
        .map(|(i, c)| (i, c.amp));
    match pick_voice_slot(stealable, out.live_voices(), ceiling, candidate_amp) {
        VoiceSlot::Free => true,
        VoiceSlot::Steal(i) => {
            // Stopping a waveform mid-sample clicks; fade it.
            out.channels[i].handle.stop(mixer::declick());
            out.channels.remove(i);
            out.voices_stolen += 1;
            true
        }
        VoiceSlot::Denied => {
            out.voices_denied += 1;
            false
        }
    }
}

/// Can the voice cap steal this channel? Never a loop, whose loss leaves a hole that stays open,
/// and never a latch holder: its liveness is the unit's latch, so stealing it would let the unit
/// fire again at once. The emote voice holds no latch, only a slot the next one stops.
fn stealable(looping: bool, latch: Latch) -> bool {
    !looping && matches!(latch, Latch::None | Latch::EmoteVoice)
}

/// What [`claim_voice`] decided.
#[derive(Debug, PartialEq, Eq)]
enum VoiceSlot {
    /// Under the ceiling.
    Free,
    /// At the ceiling; this channel index loses its slot.
    Steal(usize),
    /// At the ceiling and nothing live is quieter: drop the new sound.
    Denied,
}

/// The voice-cap decision over the stealable channels' `(index, amplitude)` against `ceiling`, the
/// software voices the engine runs (`Sound_NumChannels`, [`super::engine::voice_ceiling`]); it
/// counts every channel, music and ambience included ([`SoundOutput::live_voices`]). Strict: a
/// newcomer must be louder than the quietest, so identical copies of a mass buff do not evict each
/// other.
fn pick_voice_slot(
    stealable: impl Iterator<Item = (usize, f32)>,
    live_voices: usize,
    ceiling: usize,
    candidate_amp: f32,
) -> VoiceSlot {
    if live_voices < ceiling {
        return VoiceSlot::Free;
    }
    match stealable.min_by(|a, b| a.1.total_cmp(&b.1)) {
        Some((i, amp)) if amp < candidate_amp => VoiceSlot::Steal(i),
        _ => VoiceSlot::Denied,
    }
}

/// Is `bus` already carrying its cap of live channels?
fn bus_at_cap(live: impl Iterator<Item = Bus>, bus: Bus) -> bool {
    let cap = BUS_CAP[usize::from(bus.0)];
    // Bus 0 is effectively unlimited: skip the walk on the common path.
    cap != UNCAPPED && live.filter(|b| *b == bus).count() as u32 >= cap
}

/// The optional half of [`play_kit_ext`]'s play surface.
#[derive(Clone, Copy, Default)]
pub(super) struct PlayExtras {
    /// An explicit file, bypassing the depleting pool and clamped to the last (`0x4cbb0f`, the
    /// client's `variant != -1`): the NPC greeting cycler and a text emote's echoed index.
    pub(super) variant: Option<usize>,
    /// The entity the channel belongs to ([`ActiveChannel`]'s `source`).
    pub(super) source: Option<Entity>,
    /// Loop regardless of the kit's 0x200 flag, for drivers whose column is the loop authority:
    /// every `CreatureSoundData` column-23 kit is named `*Loop*` yet half lack 0x200. The
    /// reference's loop start is untraced.
    pub(super) force_loop: bool,
    /// Play once whatever the kit's 0x200 flag, the play options' loop mode 2 (`0x4c6da7`).
    pub(super) once: bool,
    /// Skip `NO_DUPLICATES`, the one-shot lane's gate. The ambient emitter pool
    /// ([`super::emitter_pool`]) keeps one entry per kit and opens, which never reaches that gate;
    /// gated, a 0x220 kit such as `NightElfStreetLampLoop` could not replace its own fade-out.
    pub(super) dedupe_exempt: bool,
    /// Which per-unit latch this play takes; a `source` alone takes none.
    pub(super) latch: Latch,
    /// The voice bus this play competes on; defaults to the uncapped bus 0.
    pub(super) bus: Bus,
    /// A sound of our own unit ([`placement`]).
    pub(super) own: bool,
    /// The reference's per-shot multiplier (1.0 at every site but one), applied inside
    /// [`math::variation_volume`] before the 0..1 clamp and distance attenuation.
    pub(super) volume_mult: Volume,
    /// The DSP chain the sound plays through (the kit properties' DSP-chain field), from
    /// [`voice_filter`]; ignored when the engine built none.
    pub(super) voice_filter: Option<super::dsp::VoiceFilter>,
    /// The channel's fade ([`ChannelFade`]); it opens at the fade's level.
    pub(super) fade: Option<ChannelFade>,
    /// The object effect the channel loops ([`ActiveChannel`]'s `effect`).
    pub(super) effect: Option<u32>,
    /// The spell effect the channel loops for ([`ActiveChannel`]'s `spell_loop`).
    pub(super) spell_loop: Option<SpellLoop>,
    /// What the sound follows.
    pub(super) follow: Follow,
    /// The kit effect whose sound handle the play takes, stopping its last sound (`0x4c6c96`).
    pub(super) handle_of: Option<Entity>,
}

/// What a positioned sound follows; a flat one follows nothing (`0x4c5c93`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Follow {
    /// A loop its `source`; a one-shot stays where it starts.
    #[default]
    SourceLoop,
    /// This object, loop or not (`0x4c5c80`).
    Object(Entity),
    /// Nothing.
    Stay,
}

impl Follow {
    /// The object a channel opened at `pos` is attached to.
    pub(super) fn attach(
        self,
        pos: Option<Vec3>,
        source: Option<Entity>,
        looping: bool,
        effect: Option<u32>,
    ) -> Option<Entity> {
        pos?;
        match self {
            Self::SourceLoop => source.filter(|_| looping && effect.is_none()),
            Self::Object(object) => Some(object),
            Self::Stay => None,
        }
    }
}

/// The volume of our own unit's sounds under [`placement`] (`0x9f2818`).
const OWN_VOLUME: f32 = 0.65;

/// Where a sound plays and its volume scale. While `Sound_ListenerAtCharacter` is on, a sound of our
/// own unit has no position and plays at [`OWN_VOLUME`]; any other plays at `pos` in full. Thirteen
/// plays of the reference ask this, each for itself: the splash (`0x746763`-`0x7467c6`), the step
/// (`0x4cf200`), the foley (`0x4cfc89`), the barks (`0x7474b0`), the vocals (`0x747310`,
/// `0x7631a0`), the emote voice (`0x746f66`), a pushed object sound (`0x746a0e`), the dismount
/// (`0x7470d0`), a spell kit's sound (`0x6f9b7c`) and its model's `$SND` key (`0x6f7b69`) among
/// them. Which unit is our own differs: the active mover, our character or either, and for a kit's
/// sound [`crate::far_sight::Viewer::our_unit`].
pub(super) fn placement(
    own: bool,
    listener_at_character: bool,
    pos: Option<Vec3>,
) -> (Option<Vec3>, f32) {
    if own && listener_at_character {
        (None, OWN_VOLUME)
    } else {
        (pos, 1.0)
    }
}

/// A unit's voice chain for its vocals: a Death Knight's (the reference's player filter name),
/// when the engine built the chains (`Sound_EnableDSPEffects` at init, the sound init → the DSP
/// init).
pub(super) fn voice_filter(
    out: &SoundOutput,
    store: Option<&crate::net::ObjectStore>,
) -> Option<super::dsp::VoiceFilter> {
    if !out.engine.dsp {
        return None;
    }
    out.voice_filters.for_unit(&store?.0)
}

/// A per-shot volume multiplier defaulting to 1.0, so `PlayExtras` can derive `Default`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Volume(pub(super) f32);

impl Default for Volume {
    fn default() -> Self {
        Self(1.0)
    }
}

/// A kit to play, by id or by kit name.
pub(crate) enum KitRef<'a> {
    Id(u32),
    Name(&'a str),
}

/// Resolve, gate, pick, decode, play. `pos: None` is 2D; `category` is the caller's
/// ([`SoundCategory`]). `Ok(false)` means a gate dropped it, which is not an error.
pub(crate) fn play_kit(
    kits: &mut SoundKits,
    assets: &WorldAssets,
    out: &mut SoundOutput,
    config: &SoundConfig,
    listener: Vec3,
    kit_ref: KitRef<'_>,
    pos: Option<Vec3>,
    category: SoundCategory,
) -> Result<bool> {
    play_kit_ext(
        kits,
        assets,
        out,
        config,
        listener,
        kit_ref,
        pos,
        category,
        PlayExtras::default(),
    )
}

/// [`play_kit`] with [`PlayExtras`] (`(kit, variant, posPtr)`). Returns whether a channel opened,
/// as the play core returns the channel or 0; [`super::vocal`]'s escalation counter reads it.
pub(super) fn play_kit_ext(
    kits: &mut SoundKits,
    assets: &WorldAssets,
    out: &mut SoundOutput,
    config: &SoundConfig,
    listener: Vec3,
    kit_ref: KitRef<'_>,
    pos: Option<Vec3>,
    category: SoundCategory,
    extras: PlayExtras,
) -> Result<bool> {
    let PlayExtras {
        variant,
        source,
        force_loop,
        once,
        dedupe_exempt,
        latch,
        bus,
        own,
        volume_mult: Volume(mult),
        voice_filter,
        fade,
        effect,
        spell_loop,
        follow,
        handle_of,
    } = extras;
    // No sound starts under the loading screen ([`SoundConfig::world_hold`]): the reference's
    // world load blocks, so the events these would voice pass unheard.
    if config.world_hold {
        return Ok(false);
    }
    let (pos, scale) = placement(own, config.listener_at_character, pos);
    let mult = mult * scale;
    let kit = match kit_ref {
        KitRef::Id(id) => kits.catalog.get(id),
        KitRef::Name(name) => kits.catalog.by_name(name),
    }
    .ok_or_else(|| anyhow!("unknown sound kit"))?;

    let (id, volume, flags, min_dist, cutoff, eax_def) = (
        kit.id,
        kit.volume,
        kit.flags,
        kit.min_distance,
        kit.distance_cutoff,
        kit.eax_def,
    );
    // Selection-time audibility: a positional kit beyond its cutoff never allocates.
    let d_sq = pos.map(|p| math::dist_sq(listener, p));
    if let Some(d_sq) = d_sq {
        if cutoff > 0.0 && !math::audible(d_sq, cutoff) {
            return Ok(false);
        }
    }

    let weights: Vec<u32> = kit.files.iter().map(|(_, w)| *w).collect();
    if weights.is_empty() {
        return Ok(false); // a kit with no files is playable-as-nothing, not an error
    }

    // The per-bus cap, the always-on arm of the reference's pre-play gate, before the duplicate
    // walk. It counts allocated channels per bus, and a distance cull releases one, as the pump's
    // reap does here.
    if bus_at_cap(out.channels.iter().map(|c| c.bus), bus) {
        return Ok(false);
    }

    // Duplicate suppression, the gate's other arm: kit flag 0x20 and a same-kit channel still live
    // drop the play (lifts `SoundEntries +0x7c` bit 0x20 into the flags word).
    let live_same_kit = out.channels.iter().filter(|c| c.kit == id).count();
    if no_duplicates_blocks(dedupe_exempt, flags, live_same_kit) {
        return Ok(false);
    }

    // Past the gates, the handle's last sound stops for the new one (`0x4c6c96`).
    if let Some(handle) = handle_of {
        stop_handle(out, handle);
    }

    // An explicit index when the caller drives the cycle, else the depleting weighted pick.
    let pick = match variant {
        Some(i) => i.min(weights.len() - 1),
        None => kits.pick_variation(id, &weights),
    };
    if latch == Latch::EmoteVoice && benilla_assets::trace::enabled() {
        benilla_assets::trace::line(
            "voice",
            &format!(
                "emote kit={id} file={pick} of {} mult={mult} flat={}",
                weights.len(),
                pos.is_none()
            ),
        );
    }
    let path = kits.catalog.get(id).expect("resolved above").files[pick]
        .0
        .clone();

    // Decode (cached).
    let mut data = kits.sfx(assets, &path)?;

    // Per-shot variation: 0x800 volume, 0x400 pitch. No 1.12 kit sets 0x800.
    let v = if flags & sound_kit_flags::VARY_VOLUME != 0 {
        let draw = math::variation_draw(kits.rng.next());
        math::variation_volume(Some(draw), volume, mult)
    } else {
        math::variation_volume(None, volume, mult)
    };

    let atten = d_sq.map_or(1.0, |d| {
        math::fmod_rolloff(d, min_dist) * near_field(d, cutoff)
    });
    let amp = config.category_amp(category) * v * atten;
    // A faded channel opens at its fade's level, but competes for a voice at its full one.
    let opening = amp * fade.map_or(1.0, |f| f.level());
    let mut rate = 1.0;
    if flags & sound_kit_flags::VARY_PITCH != 0 {
        let draw = math::variation_draw(kits.rng.next());
        let freq = math::variation_pitch_freq(draw);
        rate = freq as f64 / data.sample_rate as f64;
        data = data.playback_rate(rate);
    }
    let looping = loops(force_loop, once, flags);
    if looping {
        data = data.loop_region(..);
    }

    // The same-kit cap and the global ceiling go last: they alone can stop another sound, and must
    // not for a play a cheaper gate drops.
    let Some(crowd) = make_room(out, id, looping, amp) else {
        return Ok(false);
    };
    let data = data.volume(mixer::amp_to_db(opening * crowd.level));

    // No audio device (`WOW_NOSOUND=1`, CI, a lost device) is a no-op: `sound::plugin` warns once
    // at startup, and `false` already means dropped.
    let hrtf_on = out.engine.hrtf;
    let chain = voice_filter
        .filter(|_| out.engine.dsp)
        .and_then(|f| out.voice_filters.chain(f))
        .map(<[_]>::to_vec);
    let Some(mixer) = out.mixer.as_mut() else {
        return Ok(false);
    };
    let (track, handle, hrtf, chain_track) = match (pos, chain) {
        (Some(p), chain) => {
            // `EAXDef 0` has no `SoundSamplePreferences` row and the reference gives it no reverb,
            // so NPC voice lines (every `SoundType 17` row) stay dry.
            let (t, h, cutoff) = mixer.play_3d(data, p, eax_def != 0, hrtf_on, chain)?;
            (Some(t), h, cutoff, None)
        }
        (None, Some(chain)) => {
            let (t, h) = mixer.play_2d_chain(data, chain)?;
            (None, h, None, Some(t))
        }
        (None, None) => (None, mixer.play_2d(data)?, None, None),
    };
    // Every play, named with its wet or dry class, at `RUST_LOG=benilla_app::sound=debug`.
    let name = kits.catalog.get(id).map_or("?", |k| k.name.as_str());
    let cat = match category {
        SoundCategory::Sfx => "sfx",
        SoundCategory::Music => "music",
        SoundCategory::Ambience => "ambience",
    };
    let spatial = match pos {
        Some(_) if eax_def != 0 => "3d wet",
        Some(_) => "3d dry",
        None => "2d",
    };
    debug!("sound: play kit {id} ({name}) {cat} {spatial}");
    // And on the probe's timeline when one is recording.
    if let Some(probe) = out.probe.as_ref() {
        probe.note_play(id, name, cat, spatial);
    }
    out.channels.push(ActiveChannel {
        kit: id,
        source,
        attached: follow.attach(pos, source, looping, effect),
        handle_of,
        handle,
        track,
        pos,
        min_dist,
        cutoff,
        v,
        gain: 1.0,
        fade,
        effect,
        spell_loop,
        rate,
        pitch: 1.0,
        category,
        looping,
        amp: opening,
        crowd,
        bus,
        latch,
        hrtf,
        _chain_track: chain_track,
    });
    Ok(true)
}

/// Stop the sound on a kit effect's handle at once (`0x4c6390`).
fn stop_handle(out: &mut SoundOutput, handle: Entity) {
    out.channels.retain_mut(|c| {
        let stop = c.handle_of == Some(handle);
        if stop {
            c.handle.stop(mixer::declick());
        }
        !stop
    });
}

/// The state of `unit`'s live bark: `[unit+0x908]` live and `[unit+0x930]`; `None` is a free slot.
/// The body loop and the greeting are separate handles.
pub(super) fn unit_voice_state(out: &SoundOutput, unit: Entity) -> Option<u8> {
    out.channels.iter().find_map(|c| match c.latch {
        Latch::Voice(state) if c.source == Some(unit) => Some(state),
        _ => None,
    })
}

/// Stop whatever holds `unit`'s bark slot. It runs on every admitted bark before the column is
/// read, so a bark with column 0 still silences the one it supersedes.
pub(super) fn stop_unit_voice(out: &mut SoundOutput, unit: Entity) {
    out.channels.retain_mut(|c| {
        if occupies_voice_slot(c.source, c.latch, unit) {
            c.handle.stop(mixer::declick());
            false
        } else {
            true
        }
    });
}

/// Does this channel hold `unit`'s bark slot (`[unit+0x908]`)? Disjoint from
/// [`occupies_greeting_latch`].
pub(super) fn occupies_voice_slot(source: Option<Entity>, latch: Latch, unit: Entity) -> bool {
    source == Some(unit) && matches!(latch, Latch::Voice(_))
}

/// Stop `unit`'s bark, the voice slot's channel.
pub(super) fn stop_voice(out: &mut SoundOutput, unit: Entity) {
    out.channels.retain_mut(|c| {
        let stop = occupies_voice_slot(c.source, c.latch, unit);
        if stop {
            c.handle.stop(mixer::declick());
        }
        !stop
    });
}

/// Stop `unit`'s emote voice (`[unit+0x934]`), as its death does (`0x729399`).
pub(super) fn stop_emote_voice(out: &mut SoundOutput, unit: Entity) {
    out.channels.retain_mut(|c| {
        let stop = occupies_emote_slot(c.source, c.latch, unit);
        if stop {
            c.handle.stop(mixer::declick());
        }
        !stop
    });
}

/// Cut `unit`'s greeting (`[unit+0x8f4]`), as its death does (`0x72937c`).
pub(super) fn stop_greeting(out: &mut SoundOutput, unit: Entity) {
    out.channels.retain_mut(|c| {
        let stop = occupies_greeting_latch(c.source, c.latch, unit);
        if stop {
            c.handle.stop(mixer::declick());
        }
        !stop
    });
}

/// The fade a disabled unit's greeting stops with (`0xa4040c`, loaded at `0x73561c`).
const GREETING_DISABLE_FADE_SECS: f32 = 2.0;

/// The fade a unit's body loop stops with (`0x9e2ec4`, loaded at `0x746340` and `0x7468da`).
const BODY_LOOP_FADE_SECS: f32 = 0.5;

/// Fade out `unit`'s greeting and let go of it, as its disable does (`0x735630`).
pub(super) fn release_greeting(out: &mut SoundOutput, unit: Entity) {
    release_latch(out, unit, Latch::Greeting, GREETING_DISABLE_FADE_SECS);
}

/// Fade out `unit`'s body loop and let go of it (`0x746355`, `0x7468ef`).
pub(super) fn release_body_loop(out: &mut SoundOutput, unit: Entity) {
    release_latch(out, unit, Latch::BodyLoop, BODY_LOOP_FADE_SECS);
}

/// Stop `unit`'s `latch` with a fade: the pump ramps it out while the unit's handle is empty
/// (`0x879879`, `0x8798a7`).
fn release_latch(out: &mut SoundOutput, unit: Entity, latch: Latch, secs: f32) {
    let held = |c: &&mut ActiveChannel| c.source == Some(unit) && c.latch == latch;
    for c in out.channels.iter_mut().filter(held) {
        c.fade
            .get_or_insert(ChannelFade {
                level: 1.0,
                in_secs: secs,
                out_secs: secs,
                out: false,
            })
            .fade_out_over(secs);
        c.latch = Latch::None;
        c.detach();
    }
}

/// Stop every emote voice of `unit` but the newest channel.
pub(super) fn stop_older_emote_voices(out: &mut SoundOutput, unit: Entity) {
    let newest = out.channels.len().saturating_sub(1);
    let mut i = 0;
    out.channels.retain_mut(|c| {
        let stop = i != newest && occupies_emote_slot(c.source, c.latch, unit);
        i += 1;
        if stop {
            c.handle.stop(mixer::declick());
        }
        !stop
    });
}

/// Does this channel hold `unit`'s emote-voice slot (`[unit+0x934]`)?
pub(super) fn occupies_emote_slot(source: Option<Entity>, latch: Latch, unit: Entity) -> bool {
    source == Some(unit) && latch == Latch::EmoteVoice
}

/// Does this channel hold `unit`'s greeting latch (`[unit+0x8f4]`)?
pub(super) fn occupies_greeting_latch(source: Option<Entity>, latch: Latch, unit: Entity) -> bool {
    source == Some(unit) && latch == Latch::Greeting
}

/// Is a server-pushed object sound live on `unit` (the `AISOUNDDESC` pool query)? See
/// [`Latch::ObjectSound`].
pub(super) fn object_sound_playing(out: &SoundOutput, unit: Entity) -> bool {
    out.channels
        .iter()
        .any(|c| c.source == Some(unit) && c.latch == Latch::ObjectSound)
}

/// Is `source`'s greeting line still live (`[unit+0x8f4]`, `0x7208c9`)? A unit whose greeting sounds refuses a
/// new one; the pump's reap releases it. Other owned channels do not count.
pub(super) fn source_playing(out: &SoundOutput, source: Entity) -> bool {
    out.channels
        .iter()
        .any(|c| occupies_greeting_latch(c.source, c.latch, source))
}

/// Is `source` playing kit `kit_id`? The creature body loop's not-already-playing gate; kit-scoped
/// so a greeting or spell hold never masks it.
impl ActiveChannel {
    /// The entity this channel belongs to, if any.
    pub(super) fn source(&self) -> Option<Entity> {
        self.source
    }

    /// Whether the channel is a loop its kit's louder copies silence ([`Crowd`]).
    pub(super) fn crowded_silent(&self) -> bool {
        self.crowd.silent()
    }

    /// Whether the channel loops.
    pub(super) fn looping(&self) -> bool {
        self.looping
    }

    /// Move a positional channel to `p`; a 2D one stays 2D.
    pub(super) fn place(&mut self, p: Vec3) {
        if self.pos.is_none_or(|old| old == p) {
            return;
        }
        self.pos = Some(p);
        if let Some(track) = self.track.as_mut() {
            mixer::set_track_position(track, p);
        }
    }

    /// Set the pitch over the opening rate (`0x4cfb50` -> `0x878760`); `true` when it changed.
    pub(super) fn set_pitch(&mut self, pitch: f32) -> bool {
        if pitch == self.pitch {
            return false;
        }
        self.pitch = pitch;
        self.handle
            .set_playback_rate(self.rate * f64::from(pitch), mixer::snap());
        true
    }

    /// The pitch last set over the opening rate.
    #[cfg(test)]
    pub(super) fn pitch(&self) -> f32 {
        self.pitch
    }

    /// Cut the channel loose from its source and effect: the despawn reaper and the follow
    /// lose it, so it ends where it stands.
    pub(super) fn detach(&mut self) {
        self.source = None;
        self.effect = None;
        self.attached = None;
    }
}

pub(super) fn source_kit_playing(out: &SoundOutput, source: Entity, kit_id: u32) -> bool {
    out.channels
        .iter()
        .any(|c| c.source == Some(source) && c.kit == kit_id)
}

/// The kit's name, or `None` with no `SoundEntries` row: the reference's kit-lookup null test,
/// which permanently fails a doodad emitter pool entry (`[+0xE00] = -id`).
pub(super) fn kit_name(kits: &SoundKits, id: u32) -> Option<&str> {
    kits.catalog.get(id).map(|k| k.name.as_str())
}

/// Whether kit `id` loops (flag 0x200), the client's split between tracked loops and one-shots.
pub(super) fn kit_looping(kits: &SoundKits, id: u32) -> bool {
    kits.catalog
        .get(id)
        .is_some_and(|k| k.flags & sound_kit_flags::LOOPING != 0)
}

/// Set the fade gain of `source`'s channel on `kit_id` ([`ActiveChannel::gain`]), applied by the
/// pump next frame. No-op if the channel is gone.
pub(super) fn set_source_kit_gain(out: &mut SoundOutput, source: Entity, kit_id: u32, gain: f32) {
    for c in &mut out.channels {
        if c.source == Some(source) && c.kit == kit_id {
            c.gain = gain.clamp(0.0, 1.0);
        }
    }
}

/// The fade a spell effect's loop stops with, 0.15 s (`0x9f23d4`, `0x6f885d`).
const SPELL_LOOP_FADE_MS: u64 = 150;

/// Stop the loops of `source`'s spell effects that `ends` picks, each effect its own sound.
pub(super) fn stop_spell_loops(
    out: &mut SoundOutput,
    source: Entity,
    ends: impl Fn(SpellLoop) -> bool,
) {
    out.channels.retain_mut(|c| {
        if c.source == Some(source) && c.spell_loop.is_some_and(&ends) {
            c.handle.stop(mixer::fade(SPELL_LOOP_FADE_MS));
            false
        } else {
            true
        }
    });
}

/// Fade out `source`'s channels on kit `kit_id` over `ms` and give them up, so the kit can be
/// opened again at once.
pub(super) fn fade_source_kit(out: &mut SoundOutput, source: Entity, kit_id: u32, ms: u64) {
    out.channels.retain_mut(|c| {
        if c.source == Some(source) && c.kit == kit_id {
            c.handle.stop(mixer::fade(ms));
            false
        } else {
            true
        }
    });
}

/// The fades of a DynamicObject's loop, 2 s in (`0xa4040c`) and 3 s out (`0x9ebbc4`, `0x704980`).
pub(super) const AREA_FADE_IN_SECS: f32 = 2.0;
pub(super) const AREA_FADE_OUT_SECS: f32 = 3.0;

/// Fade out the loop of the DynamicObject `source`, which is gone, where it stands (`0x879840`).
pub(super) fn release_area_loops(out: &mut SoundOutput, source: Entity) {
    let area = |c: &&mut ActiveChannel| {
        c.source == Some(source) && c.spell_loop.is_some_and(|l| l.hold == LoopHold::Area)
    };
    for c in out.channels.iter_mut().filter(area) {
        if let Some(fade) = c.fade.as_mut() {
            fade.fade_out();
        }
        c.detach();
    }
}

/// Force-stop `source`'s channels on kit `kit_id`. Kit-scoped so the source's greeting survives.
pub(super) fn stop_source_kit(out: &mut SoundOutput, source: Entity, kit_id: u32) {
    out.channels.retain_mut(|c| {
        if c.source == Some(source) && c.kit == kit_id {
            c.handle.stop(mixer::declick());
            false
        } else {
            true
        }
    });
}

/// Stop every kit channel, the sound-system restart's stop-all (`0x87ded0`).
pub(super) fn stop_all(out: &mut SoundOutput) {
    for mut c in out.channels.drain(..) {
        c.handle.stop(mixer::declick());
    }
}

/// Force-stop every channel tagged with `source` on despawn, the unit teardown stop. Returns how
/// many it stopped, so the doodad reaper in [`super::anim_events`] can tell a reaped loop from a
/// silent source.
pub(super) fn stop_source(out: &mut SoundOutput, source: Entity) -> usize {
    let before = out.channels.len();
    out.channels.retain_mut(|c| {
        if c.source == Some(source) {
            c.handle.stop(mixer::declick());
            false
        } else {
            true
        }
    });
    before - out.channels.len()
}

/// The `PlaySoundFile` path: a raw file with no gates and no variation, volume 1.0, 2D on the
/// caller's category, through the kit decode cache. Kit id 0 keeps it out of kit dedupe.
pub(crate) fn play_file(
    kits: &mut SoundKits,
    assets: &WorldAssets,
    out: &mut SoundOutput,
    config: &SoundConfig,
    path: &str,
    category: SoundCategory,
) -> Result<()> {
    // The loading-screen hold, as in [`play_kit_ext`].
    if config.world_hold {
        return Ok(());
    }
    let data = kits.sfx(assets, path)?;
    let amp = config.category_amp(category);
    let data = data.volume(mixer::amp_to_db(amp));
    if !claim_voice(out, amp) {
        return Ok(());
    }
    // No device is a no-op, as in [`play_kit_ext`].
    let Some(mixer) = out.mixer.as_mut() else {
        return Ok(());
    };
    let handle = mixer.play_2d(data)?;
    if let Some(probe) = out.probe.as_ref() {
        probe.note_play(0, path, "sfx", "2d");
    }
    out.channels.push(ActiveChannel {
        kit: 0,
        source: None,
        attached: None,
        handle_of: None,
        handle,
        track: None,
        pos: None,
        min_dist: 0.0,
        cutoff: 0.0,
        v: 1.0,
        gain: 1.0,
        fade: None,
        effect: None,
        spell_loop: None,
        rate: 1.0,
        pitch: 1.0,
        category,
        looping: false,
        amp,
        crowd: Crowd::opening(false, 0),
        bus: Bus::DEFAULT,
        latch: Latch::None,
        hrtf: None,
        _chain_track: None,
    });
    Ok(())
}

/// A 2D looping channel of silence on a mock device, as [`play_kit_ext`] opens a loop, for the
/// tests of the channel's owners.
#[cfg(test)]
pub(super) fn silent_loop(
    manager: &mut kira::AudioManager<kira::backend::mock::MockBackend>,
    kit: u32,
    source: Entity,
    effect: u32,
    fade: ChannelFade,
) -> ActiveChannel {
    let data = StaticSoundData {
        sample_rate: 100,
        frames: vec![kira::Frame::ZERO; 100].into(),
        settings: Default::default(),
        slice: None,
    };
    ActiveChannel {
        kit,
        source: Some(source),
        attached: None,
        handle_of: None,
        handle: manager.play(data.loop_region(..)).expect("play"),
        track: None,
        pos: None,
        min_dist: 0.0,
        cutoff: 0.0,
        v: 1.0,
        gain: 1.0,
        fade: Some(fade),
        effect: Some(effect),
        spell_loop: None,
        rate: 1.0,
        pitch: 1.0,
        category: SoundCategory::Sfx,
        looping: true,
        amp: 0.0,
        crowd: Crowd::opening(true, 0),
        bus: Bus::DEFAULT,
        latch: Latch::None,
        hrtf: None,
        _chain_track: None,
    }
}

/// Near-field ramp, tolerant of the `cutoff == 0` non-positional sentinel.
fn near_field(d_sq: f32, cutoff: f32) -> f32 {
    if cutoff > 0.0 {
        math::near_field_atten(d_sq, cutoff)
    } else {
        1.0
    }
}

impl SoundKits {
    pub(crate) fn new(catalog: SoundKitCatalog) -> Self {
        Self {
            catalog,
            cache: HashMap::new(),
            pick: HashMap::new(),
            rng: Rng(0x9e37_79b9),
        }
    }

    /// A kit's variation count (0 for unknown or file-less); the NPC greeting cycler uses it to
    /// know when repeat interacts reach the pissed line.
    pub(super) fn variations(&self, kit: u32) -> usize {
        self.catalog.get(kit).map_or(0, |k| k.files.len())
    }

    /// The text-emote sender's file pick (`0x4ceb70`): a file of `kit`, `-1` for a kit with none.
    pub(super) fn pick_file_index(&mut self, kit: u32) -> i32 {
        let Some(weights) = self
            .catalog
            .get(kit)
            .map(|k| k.files.iter().map(|(_, w)| *w).collect::<Vec<_>>())
            .filter(|w| !w.is_empty())
        else {
            return -1;
        };
        self.pick_variation(kit, &weights) as i32
    }

    /// `(file path, base volume)` of a picked variation, for zone music and ambience, which stream
    /// the file instead of decoding it.
    pub(super) fn pick_stream(&mut self, kit_id: u32) -> Option<(String, f32)> {
        let kit = self.catalog.get(kit_id)?;
        if kit.files.is_empty() {
            return None;
        }
        let volume = kit.volume;
        let weights: Vec<u32> = kit.files.iter().map(|(_, w)| *w).collect();
        let pick = self.pick_variation(kit_id, &weights);
        let path = self.catalog.get(kit_id)?.files[pick].0.clone();
        Some((path, volume))
    }

    /// Weighted-random pick over the kit's *remaining* weight pool, refilled when exhausted.
    fn pick_variation(&mut self, kit: u32, weights: &[u32]) -> usize {
        if weights.len() == 1 {
            return 0;
        }
        let st = self.pick.entry(kit).or_insert_with(|| PickState {
            remaining: weights.to_vec(),
        });
        let mut total: u32 = st.remaining.iter().sum();
        if total == 0 {
            st.remaining.copy_from_slice(weights);
            total = st.remaining.iter().sum();
        }
        if total == 0 {
            return 0; // all-zero weights: degenerate data, take the first
        }
        let r = self.rng.next() % total;
        let mut acc = 0u32;
        for (i, w) in st.remaining.iter().enumerate() {
            acc += w;
            if acc > r {
                st.remaining[i] -= 1;
                return i;
            }
        }
        st.remaining.len() - 1
    }

    /// Whether a play has opened one of `kit`'s files.
    #[cfg(test)]
    pub(super) fn opened(&self, kit: u32) -> bool {
        let files = &self.catalog.get(kit).expect("a SoundEntries row").files;
        files
            .iter()
            .any(|(path, _)| self.cache.contains_key(&path.to_ascii_lowercase()))
    }

    /// A decoded kit file, read and decoded whole on a cache miss.
    fn sfx(&mut self, assets: &WorldAssets, path: &str) -> Result<StaticSoundData> {
        let key = path.to_ascii_lowercase();
        if let Some(d) = self.cache.get(&key) {
            return Ok(d.clone());
        }
        // The chain, then an addon's loose file ([`benilla_assets::read_chain_or_loose`]):
        // `PlaySoundFile` is by path, and addon audio lives on disk, never in an MPQ.
        let bytes = assets
            .read_file_or_loose(path)
            .with_context(|| format!("reading {path}"))?;
        let data = mixer::sfx_from_bytes(bytes)?;
        self.cache.insert(key, data.clone());
        DECODES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(data)
    }
}

/// First-play decodes so far, each a main-thread read and decode; `FPS_PROBE` reads it per frame
/// to annotate a slow frame.
pub(crate) static DECODES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Startup: load the kit catalog off the chain; on failure there is no resource and every play
/// site tolerates that.
pub(super) fn load_sound_kits(mut commands: Commands, assets: Option<Res<WorldAssets>>) {
    let Some(assets) = assets else { return };
    let loaded = {
        let mut chain = assets.chain.lock_recover();
        benilla_formats::load_sound_kit_catalog(&mut chain)
    };
    match loaded {
        Ok(catalog) => {
            info!("sound: {} kits loaded", catalog.len());
            commands.insert_resource(SoundKits::new(catalog));
        }
        Err(e) => warn!("sound: SoundEntries failed to load — kits disabled: {e:#}"),
    }
}

/// The per-frame channel pump: reap finished channels, step fades and drop a faded-out one, follow
/// attached objects, cull positional ones beyond cutoff, recompute each volume.
pub(super) fn pump_channels(
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
    time: Res<Time<Real>>,
    transforms: Query<&Transform, Without<Camera3d>>,
) {
    let (listener, facing) = (listener.pos, listener.rot);
    let dt = time.delta_secs();
    out.channels.retain_mut(|ch| {
        if ch.handle.state() == PlaybackState::Stopped {
            debug!("sound: stopped kit {}", ch.kit);
            return false;
        }
        // An ended effect's loop fades out over 0.15 s (`0x6f8843`); a one-shot rings out.
        if ch.looping && ch.handle_of.is_some_and(|root| !transforms.contains(root)) {
            ch.handle.stop(mixer::fade(SPELL_LOOP_FADE_MS));
            return false;
        }
        if ch.fade.as_mut().is_some_and(|f| !f.step(dt)) {
            ch.handle.stop(mixer::declick());
            return false;
        }
        let faded = ch.gain * ch.fade.map_or(1.0, |f| f.level());
        // An attached sound sits at its object's position, not where it was played; once the
        // object is gone it plays on where it last was (`0x879fd5`).
        if let Some(object) = ch.attached {
            match transforms.get(object) {
                Ok(t) => ch.place(t.translation),
                Err(_) => ch.attached = None,
            }
        }
        // Write only on change: `set_volume` queues an audio-thread command even when the value
        // is unchanged. `ch.amp` with its crowd level mirrors the handle's volume from `play` on.
        let Some(p) = ch.pos else {
            // 2D: only the category slider can move under a live channel.
            let amp = config.category_amp(ch.category) * ch.v * faded;
            if amp != ch.amp {
                ch.amp = amp;
                ch.handle
                    .set_volume(mixer::amp_to_db(ch.amp * ch.crowd.level), mixer::glide());
            }
            return true;
        };
        if let Some(cutoff) = ch.hrtf.as_ref() {
            cutoff.set(super::hrtf::cutoff_for(listener, facing, p));
        }
        let d_sq = math::dist_sq(listener, p);
        if ch.cutoff > 0.0 && !math::audible(d_sq, ch.cutoff) {
            // Beyond cutoff the reference mutes the channel; here it stops.
            ch.handle.stop(mixer::declick());
            return false;
        }
        let amp = config.category_amp(ch.category)
            * ch.v
            * faded
            * math::fmod_rolloff(d_sq, ch.min_dist)
            * near_field(d_sq, ch.cutoff);
        if amp != ch.amp {
            ch.amp = amp;
            // Glide, not snap: a step is a click, and a hitch steps every live channel at once.
            ch.handle
                .set_volume(mixer::amp_to_db(ch.amp * ch.crowd.level), mixer::glide());
        }
        true
    });
    silence_crowded_loops(&mut out.channels, dt);
}

/// Drain the debug panel's "play kit" request: an id, a name, or a path, which plays through
/// [`play_file`].
pub(super) fn apply_kit_debug(
    mut debug: ResMut<DebugState>,
    kits: Option<ResMut<SoundKits>>,
    assets: Option<Res<WorldAssets>>,
    mut out: NonSendMut<SoundOutput>,
    config: Res<SoundConfig>,
    listener: Res<AudioListener>,
) {
    // Read before borrowing mutably: `&mut` through `ResMut` marks `DebugState` changed.
    if !debug.sound.play_kit {
        return;
    }
    let s = &mut debug.sound;
    if !std::mem::take(&mut s.play_kit) {
        return;
    }
    let (Some(mut kits), Some(assets)) = (kits, assets) else {
        warn!("sound debug: kit catalog not loaded");
        return;
    };
    let query = s.kit_query.trim().to_owned();
    if query.contains(['\\', '/']) {
        match play_file(
            &mut kits,
            &assets,
            &mut out,
            &config,
            &query,
            SoundCategory::Sfx,
        ) {
            Ok(()) => info!("sound debug: file \"{query}\" played"),
            Err(e) => warn!("sound debug: file \"{query}\" — {e:#}"),
        }
        return;
    }
    let kit_ref = match query.parse::<u32>() {
        Ok(id) => KitRef::Id(id),
        Err(_) => KitRef::Name(&query),
    };
    let listener = listener.pos;
    // `copies` plays the kit N times in one frame (five of kit 3116 is a mass Fortitude on a full
    // party); the per-kit gates still apply.
    let copies = s.play_copies.max(1);
    for _ in 0..copies {
        if let Err(e) = play_kit(
            &mut kits,
            &assets,
            &mut out,
            &config,
            listener,
            match kit_ref {
                KitRef::Id(id) => KitRef::Id(id),
                KitRef::Name(n) => KitRef::Name(n),
            },
            None,
            SoundCategory::Sfx,
        ) {
            warn!("sound debug: kit \"{query}\" — {e:#}");
            return;
        }
    }
    info!("sound debug: kit \"{query}\" played x{copies}");
}

/// `OnExit(InWorld)`: every live kit channel dies with the world; the glue screens' clicks start
/// after this edge.
fn stop_all_channels(mut out: NonSendMut<SoundOutput>) {
    let n = out.channels.len();
    for ch in &mut out.channels {
        ch.handle.stop(mixer::declick());
    }
    out.channels.clear();
    if n > 0 {
        info!("sound: {n} kit channel(s) stopped (left world)");
    }
}

/// Drop the decoded-SFX cache on a map change so the old map's decodes do not pile up; playing
/// channels share their frames, so nothing audible cuts.
fn evict_kit_cache(
    mut changes: MessageReader<benilla_world::world_map::MapChange>,
    kits: Option<ResMut<SoundKits>>,
) {
    if changes.is_empty() {
        return;
    }
    changes.clear();
    if let Some(mut k) = kits {
        k.cache.clear();
    }
}

/// The debug panel's play request, on the heartbeat ahead of the cache's drop.
pub(super) fn debug_systems(app: &mut App) {
    app.add_systems(
        Update,
        apply_kit_debug
            .before(evict_kit_cache)
            .in_set(crate::game_loop::NetStep::Startup),
    );
}

/// Registration hook for [`super::SoundPlugin`].
pub(super) fn plugin(app: &mut App) {
    app.add_systems(Startup, load_sound_kits.after(AssetSet::Open))
        .add_systems(
            PostUpdate,
            pump_channels.in_set(benilla_world::schedule::WorldStage::Present),
        )
        .add_systems(
            Update,
            // The cache's drop on a map change, on the sound engine's heartbeat (`0x87c9be` ->
            // `0x87c4b0`) behind the stream that announces the map.
            evict_kit_cache
                .before(super::poll_mix_health)
                .in_set(crate::game_loop::NetStep::Startup),
        )
        .add_systems(
            OnExit(crate::char_select::ClientState::InWorld),
            stop_all_channels,
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A world running the pump over `channel`, with its unit and effect root.
    fn pumping(looping: bool, follow: Follow) -> (World, Entity, Entity, impl Sized) {
        let mut world = World::new();
        let unit = world.spawn(Transform::from_xyz(1.0, 0.0, 0.0)).id();
        let root = world.spawn(Transform::default()).id();
        let mut device = kira::AudioManager::new(Default::default()).expect("a mock device");
        let fade = ChannelFade::from_silence(1.0, 1.0);
        let at = Some(Vec3::ZERO);
        let follow = match follow {
            Follow::Object(_) => Follow::Object(unit),
            other => other,
        };
        let channel = ActiveChannel {
            source: None,
            effect: None,
            fade: None,
            pos: at,
            attached: follow.attach(at, None, looping, None),
            handle_of: Some(root),
            looping,
            ..silent_loop(&mut device, 1, unit, 0, fade)
        };
        world.insert_non_send_resource(SoundOutput {
            mixer: None,
            channels: vec![channel],
            probe: None,
            zone_streams: 0,
            glue_streams: 0,
            cinematic_streams: 0,
            movie_streams: 0,
            voices_stolen: 0,
            voices_denied: 0,
            copies_dropped: 0,
            engine: super::super::engine::EngineSettings::default(),
            voice_filters: super::super::dsp::VoiceFilters::default(),
        });
        world.init_resource::<SoundConfig>();
        world.init_resource::<AudioListener>();
        world.init_resource::<Time<Real>>();
        (world, unit, root, device)
    }

    /// Run the pump `secs` on; the live channels' places.
    fn pump(world: &mut World, secs: f32) -> Vec<Option<Vec3>> {
        use bevy::ecs::system::RunSystemOnce;
        world
            .resource_mut::<Time<Real>>()
            .advance_by(std::time::Duration::from_secs_f32(secs));
        world.run_system_once(pump_channels).expect("pump");
        let out = world.non_send_resource::<SoundOutput>();
        out.channels.iter().map(|c| c.pos).collect()
    }

    /// An effect's one-shot sits at its moving unit's own position (`0x879f70`), plays on past the
    /// effect's end (`0x6f8868`) and past the unit's going, where it last was (`0x879fd5`), out of
    /// the despawn reaper's reach; one whose effect stays put never moves.
    #[test]
    fn an_attached_one_shot_follows_its_unit_and_outlives_it() {
        let (mut world, unit, root, _device) = pumping(false, Follow::Object(Entity::PLACEHOLDER));
        assert_eq!(pump(&mut world, 0.1), [Some(Vec3::X)]);
        let there = Vec3::new(5.0, 1.0, 0.0);
        *world.get_mut::<Transform>(unit).unwrap() = Transform::from_translation(there);
        assert_eq!(pump(&mut world, 0.1), [Some(there)]);
        world.despawn(root);
        assert_eq!(pump(&mut world, 1.0), [Some(there)]);
        world.despawn(unit);
        let mut out = world.non_send_resource_mut::<SoundOutput>();
        assert_eq!(stop_source(&mut out, unit), 0);
        assert_eq!(pump(&mut world, 0.1), [Some(there)]);

        let (mut world, unit, _, _device) = pumping(false, Follow::Stay);
        *world.get_mut::<Transform>(unit).unwrap() = Transform::from_translation(there);
        assert_eq!(pump(&mut world, 0.1), [Some(Vec3::ZERO)]);
    }

    /// An effect's loop plays while the effect lives and fades out over 0.15 s with it
    /// (`0x6f884f`).
    #[test]
    fn an_effects_loop_ends_with_the_effect() {
        let (mut world, _, root, _device) = pumping(true, Follow::Object(Entity::PLACEHOLDER));
        assert_eq!(pump(&mut world, 5.0).len(), 1);
        world.despawn(root);
        assert_eq!(pump(&mut world, 0.1).len(), 0);
    }

    /// A new sound on an effect's handle stops that effect's last one alone (`0x4c6c96`).
    #[test]
    fn a_handles_new_sound_stops_its_last() {
        let (mut world, unit, root, _device) = pumping(false, Follow::Stay);
        let mut out = world.non_send_resource_mut::<SoundOutput>();
        stop_handle(&mut out, unit);
        assert_eq!(out.channels.len(), 1, "another effect's");
        stop_handle(&mut out, root);
        assert!(out.channels.is_empty());
    }

    /// A flat sound is attached to nothing (`0x4c5c93`); by default only a sourced loop follows,
    /// and never an object effect's, which its manager places.
    #[test]
    fn only_a_positioned_sound_is_attached() {
        let id = |n| Entity::from_raw_u32(n).expect("a test entity id");
        let (unit, source) = (id(1), Some(id(2)));
        let at = Some(Vec3::ZERO);
        assert_eq!(
            Follow::Object(unit).attach(at, None, false, None),
            Some(unit)
        );
        assert_eq!(Follow::Object(unit).attach(None, None, false, None), None);
        assert_eq!(Follow::Stay.attach(at, source, true, None), None);
        assert_eq!(Follow::SourceLoop.attach(at, source, true, None), source);
        assert_eq!(Follow::SourceLoop.attach(None, source, true, None), None);
        assert_eq!(Follow::SourceLoop.attach(at, source, false, None), None);
        assert_eq!(Follow::SourceLoop.attach(at, source, true, Some(3)), None);
    }

    /// Our own unit's sound has no position and plays at 0.65 with the listener on the character. Any
    /// other unit's, or any with the listener at the camera, plays at its point in full.
    #[test]
    fn a_sound_of_our_own_unit_is_flat_and_quieter() {
        let at = Some(Vec3::new(1.0, 2.0, 3.0));
        assert_eq!(placement(true, true, at), (None, 0.65));
        assert_eq!(placement(true, false, at), (at, 1.0));
        assert_eq!(placement(false, true, at), (at, 1.0));
        assert_eq!(placement(false, false, at), (at, 1.0));
    }

    /// Every bus in use has the cap of its dword at `0x9f2268`.
    #[test]
    fn each_bus_has_the_cap_at_0x9f2268() {
        let cap = |bus: Bus| BUS_CAP[usize::from(bus.0)];
        assert_eq!(cap(Bus::DEFAULT), i32::MAX as u32);
        assert_eq!(cap(Bus::ERROR_SPEECH), 1);
        assert_eq!(cap(Bus::EXERTION), 1);
        assert_eq!(cap(Bus::WEAPON_SWING), 2);
        assert_eq!(cap(Bus::INJURY), 2);
        assert_eq!(cap(Bus::SELF_INJURY), 1);
        assert_eq!(cap(Bus::FOOTSTEP), 6);
        assert_eq!(cap(Bus::MELEE_IMPACT), 4);
        assert_eq!(cap(Bus::OWN_FOOTSTEP), 4);
    }

    /// Six steps of a crowd refuse a seventh, and never your own.
    #[test]
    fn a_crowds_steps_do_not_keep_yours_out() {
        let crowd = || std::iter::repeat_n(Bus::step(false), 6);
        assert!(bus_at_cap(crowd(), Bus::step(false)));
        assert!(!bus_at_cap(crowd(), Bus::step(true)));
        let own = |n| std::iter::repeat_n(Bus::step(true), n);
        assert!(!bus_at_cap(own(3), Bus::step(true)));
        assert!(bus_at_cap(own(4), Bus::step(true)));
    }

    /// Each bus refuses at its own cap and not before; bus 0 never refuses.
    #[test]
    fn a_bus_refuses_at_its_cap_and_only_its_own() {
        let live = |bus: u8, n: usize| std::iter::repeat_n(Bus(bus), n);

        // Bus 0 is uncapped: a thousand live channels still admit the next one.
        assert!(!bus_at_cap(live(0, 1000), Bus::DEFAULT));

        // A cap-1 bus (9 = exertion) admits the first and refuses the second.
        assert!(!bus_at_cap(std::iter::empty(), Bus(9)));
        assert!(bus_at_cap(live(9, 1), Bus(9)));

        // A cap-2 bus (11 = injury) admits two.
        assert!(!bus_at_cap(live(11, 1), Bus(11)));
        assert!(bus_at_cap(live(11, 2), Bus(11)));

        // The capped melee/footstep pair, at their own numbers.
        assert!(!bus_at_cap(live(14, 3), Bus(14)));
        assert!(bus_at_cap(live(14, 4), Bus(14)));
        assert!(!bus_at_cap(live(13, 5), Bus(13)));
        assert!(bus_at_cap(live(13, 6), Bus(13)));

        // Buses are independent domains: a saturated bus 9 does not gate bus 11.
        assert!(!bus_at_cap(live(9, 9), Bus(11)));
    }

    /// With all-1 weights every variation plays once per cycle.
    #[test]
    fn depleting_pick_covers_all_variations_each_cycle() {
        let mut kits = SoundKits::new(benilla_formats::SoundKitCatalog::empty_for_tests());
        let weights = [1u32, 1, 1, 1, 1];
        for cycle in 0..3 {
            let mut seen = [false; 5];
            for _ in 0..5 {
                let i = kits.pick_variation(7, &weights);
                assert!(!seen[i], "repeat within cycle {cycle}: index {i}");
                seen[i] = true;
            }
            assert!(seen.iter().all(|&s| s), "cycle {cycle} covered all 5");
        }
    }

    /// The compare is inclusive: threshold 100 always passes, 40 admits 41 of the 101 buckets.
    #[test]
    fn the_bark_chance_is_inclusive_and_100_is_a_tautology() {
        // 100 never refuses, at either end of the draw space.
        for roll in [0, 1, u32::MAX / 2, u32::MAX - 1, u32::MAX] {
            assert!(bark_chance_pass(100, roll), "threshold 100 refused {roll}");
        }
        // Walked over the bucket boundaries, not sampled.
        let bucket = |r: u32| ((101u64 * u64::from(r)) >> 32) as u32;
        assert_eq!(bucket(0), 0);
        assert_eq!(bucket(u32::MAX), 100);
        let admitted = (0..=100)
            .filter(|&b| {
                // the first draw landing in bucket b
                let r = ((u64::from(b) << 32) / 101) as u32 + 1;
                bucket(r) == b && bark_chance_pass(STAND_CHANCE, r)
            })
            .count();
        assert_eq!(admitted, 41, "P = 41/101 for the class-5 stand vocal");
    }

    /// A crit always grunts; an ordinary swing is rolled, a player half as often as a creature.
    #[test]
    fn a_crit_always_grunts_and_a_player_grunts_half_as_often() {
        let bucket = |r: u32| ((101u64 * u64::from(r)) >> 32) as u32;
        let admitted = |threshold: u32| {
            (0..=100)
                .filter(|&b| {
                    let r = ((u64::from(b) << 32) / 101) as u32 + 1;
                    bucket(r) == b && bark_chance_pass(threshold, r)
                })
                .count()
        };
        assert_eq!(
            admitted(EXERTION_CHANCE_CREATURE),
            71,
            "P = 71/101 ≈ 70.3 %"
        );
        assert_eq!(admitted(EXERTION_CHANCE_PLAYER), 36, "P = 36/101 ≈ 35.6 %");
        // Roughly half.
        assert!(admitted(EXERTION_CHANCE_PLAYER) * 2 <= admitted(EXERTION_CHANCE_CREATURE) + 2);
        // Class 1 (ExertionCritical) is 100 in both twins, so combat.rs skips the roll on a crit.
        assert_eq!(admitted(100), 101, "a critical swing always grunts");
    }

    /// Class 2 is rolled; classes 3 and 9 always sound.
    #[test]
    fn an_ordinary_wound_grunt_is_rolled_but_a_crit_and_a_crush_always_sound() {
        let bucket = |r: u32| ((101u64 * u64::from(r)) >> 32) as u32;
        let admitted = |threshold: u32| {
            (0..=100)
                .filter(|&b| {
                    let r = ((u64::from(b) << 32) / 101) as u32 + 1;
                    bucket(r) == b && bark_chance_pass(threshold, r)
                })
                .count()
        };
        assert_eq!(admitted(INJURY_CHANCE_CREATURE), 61, "P = 61/101 ≈ 60.4 %");
        assert_eq!(admitted(INJURY_CHANCE_PLAYER), 31, "P = 31/101 ≈ 30.7 %");
        // Classes 3 and 9 are 100 in both twins, so combat.rs skips the roll for them.
        assert_eq!(
            admitted(100),
            101,
            "a crit and a crushing blow always sound"
        );
        // The victim grunts less often than the attacker, on either twin.
        assert!(admitted(INJURY_CHANCE_CREATURE) < admitted(EXERTION_CHANCE_CREATURE));
        assert!(admitted(INJURY_CHANCE_PLAYER) < admitted(EXERTION_CHANCE_PLAYER));
    }

    /// The bark slot (`[unit+0x908]`) and the greeting latch (`[unit+0x8f4]`) are disjoint.
    #[test]
    fn the_voice_slot_and_the_greeting_latch_are_disjoint() {
        let bear = Entity::from_raw_u32(1).expect("valid entity id");
        let other = Entity::from_raw_u32(2).expect("valid entity id");
        let bark = (Some(bear), Latch::Voice(0));
        let greet = (Some(bear), Latch::Greeting);
        // The body loop has a handle of its own (`[unit+0xac4]`).
        let body_loop = (Some(bear), Latch::BodyLoop);

        assert!(occupies_voice_slot(bark.0, bark.1, bear));
        assert!(!occupies_greeting_latch(bark.0, bark.1, bear));
        assert!(occupies_greeting_latch(greet.0, greet.1, bear));
        assert!(!occupies_voice_slot(greet.0, greet.1, bear));

        assert!(
            !occupies_greeting_latch(body_loop.0, body_loop.1, bear),
            "a body loop must not hold the greeting latch — 6 of the 4509 greeting displays \
             also carry a nonzero loop_sound, and every one of them was mute"
        );
        assert!(!occupies_voice_slot(body_loop.0, body_loop.1, bear));

        // Neither slot is world-global: a bark on one unit says nothing about another.
        assert!(!occupies_voice_slot(bark.0, bark.1, other));
        assert!(!occupies_greeting_latch(greet.0, greet.1, other));

        // An untagged channel (every ordinary one-shot) is in neither slot.
        assert!(!occupies_voice_slot(None, Latch::None, bear));
        assert!(!occupies_greeting_latch(None, Latch::None, bear));
    }

    /// `Sound_NumChannels`' default.
    const SOFTWARE_CHANNELS: usize = 32;

    /// Under the ceiling everything plays, whatever the amplitudes.
    #[test]
    fn under_the_ceiling_everything_plays() {
        let live = [(0, 0.9f32), (1, 0.8)];
        assert_eq!(
            pick_voice_slot(
                live.into_iter(),
                SOFTWARE_CHANNELS - 1,
                SOFTWARE_CHANNELS,
                0.001
            ),
            VoiceSlot::Free,
            "a near-silent sound still plays while there is room"
        );
    }

    /// At the ceiling the quietest one-shot loses, not the oldest.
    #[test]
    fn at_the_ceiling_the_quietest_one_shot_loses_to_a_louder_newcomer() {
        // Index 2 is the quietest; index 0 is the oldest and must survive.
        let live = [(0, 0.50f32), (1, 0.30), (2, 0.05), (3, 0.40)];
        assert_eq!(
            pick_voice_slot(live.into_iter(), SOFTWARE_CHANNELS, SOFTWARE_CHANNELS, 0.9),
            VoiceSlot::Steal(2)
        );
    }

    /// A newcomer quieter than everything playing is dropped.
    #[test]
    fn at_the_ceiling_a_quieter_newcomer_is_dropped() {
        let live = [(0, 0.50f32), (1, 0.30), (2, 0.20)];
        assert_eq!(
            pick_voice_slot(live.into_iter(), SOFTWARE_CHANNELS, SOFTWARE_CHANNELS, 0.10),
            VoiceSlot::Denied
        );
    }

    /// Equal-amplitude copies of a mass buff are dropped, not evicting each other in a loop.
    #[test]
    fn identical_copies_do_not_churn_the_budget() {
        let live: Vec<(usize, f32)> = (0..12).map(|i| (i, 0.7)).collect();
        assert_eq!(
            pick_voice_slot(
                live.iter().copied(),
                SOFTWARE_CHANNELS,
                SOFTWARE_CHANNELS,
                0.7
            ),
            VoiceSlot::Denied,
            "an equally-loud copy must not evict its own twin"
        );
    }

    /// A ceiling reached entirely by loops drops the newcomer.
    #[test]
    fn beds_are_never_stolen() {
        // `claim_voice` filters loops out, so only loops live is an empty stealable set.
        assert_eq!(
            pick_voice_slot(
                std::iter::empty(),
                SOFTWARE_CHANNELS,
                SOFTWARE_CHANNELS,
                1.0
            ),
            VoiceSlot::Denied
        );
    }

    /// A latch holder is never stolen: that would release the latch and let the unit re-fire.
    #[test]
    fn a_channel_holding_a_units_latch_is_never_stolen() {
        assert!(
            stealable(false, Latch::None),
            "an ordinary one-shot is the whole point of the steal"
        );
        assert!(
            !stealable(false, Latch::Greeting),
            "a greeting line holds [unit+0x8f4] — stealing it lets the unit re-greet at once"
        );
        assert!(
            !stealable(false, Latch::Voice(0)),
            "a bark holds [unit+0x908] — stealing it lets the unit re-bark at once"
        );
        assert!(
            stealable(false, Latch::EmoteVoice),
            "an emote voice blocks nothing, so losing it re-fires nothing"
        );
        assert!(
            !stealable(true, Latch::None),
            "beds are held for their own reason"
        );
    }

    /// A sound engine whose channels play on a mock device.
    struct Rig {
        device: kira::AudioManager<kira::backend::mock::MockBackend>,
        out: SoundOutput,
    }

    impl Rig {
        fn new() -> Self {
            let mut world = World::new();
            super::super::glue::test_rig(&mut world);
            Self {
                device: mixer::tests::mock_manager(),
                out: world
                    .remove_non_send_resource::<SoundOutput>()
                    .expect("the rig's engine"),
            }
        }

        /// Open a 2D play of `kit` at loudness `v`, as [`play_kit_ext`] does past its gates.
        fn play(&mut self, kit: u32, looping: bool, v: f32) {
            let Some(crowd) = make_room(&mut self.out, kit, looping, v) else {
                return;
            };
            let source = Entity::from_raw_u32(1).expect("valid entity id");
            let fade = ChannelFade::from_silence(1.0, 1.0);
            let mut c = silent_loop(&mut self.device, kit, source, 0, fade);
            c.fade = None;
            c.looping = looping;
            (c.v, c.amp, c.crowd) = (v, v, crowd);
            self.out.channels.push(c);
        }

        /// `(loudness, crowd level)` of every live play of `kit`, oldest first.
        fn plays(&self, kit: u32) -> Vec<(f32, f32)> {
            let of_kit = self.out.channels.iter().filter(|c| c.kit == kit);
            of_kit.map(|c| (c.v, c.crowd.level)).collect()
        }

        /// One frame of the pump, `ms` long.
        fn frame(self, ms: u64) -> Self {
            let mut world = World::new();
            let mut time = Time::<Real>::default();
            time.advance_by(std::time::Duration::from_millis(ms));
            world.insert_resource(time);
            world.init_resource::<AudioListener>();
            world.init_resource::<SoundConfig>();
            world.insert_non_send_resource(self.out);
            bevy::ecs::system::RunSystemOnce::run_system_once(&mut world, pump_channels)
                .expect("the pump");
            Self {
                device: self.device,
                out: world.remove_non_send_resource().expect("the engine"),
            }
        }
    }

    /// A new copy always sounds. Up to three play together; the fourth takes the place of the
    /// quietest, of equals the oldest, and leaves other kits alone.
    #[test]
    fn a_new_copy_takes_the_quietest_ones_place() {
        const STEP: u32 = 650;
        let mut rig = Rig::new();
        rig.play(560, false, 0.01);
        for v in [0.3, 0.5, 0.3] {
            rig.play(STEP, false, v);
        }
        assert_eq!(rig.plays(STEP), [(0.3, 1.0), (0.5, 1.0), (0.3, 1.0)]);

        rig.play(STEP, false, 0.2);
        assert_eq!(rig.plays(STEP), [(0.5, 1.0), (0.3, 1.0), (0.2, 1.0)]);
        rig.play(STEP, false, 0.4);
        assert_eq!(rig.plays(STEP), [(0.5, 1.0), (0.3, 1.0), (0.4, 1.0)]);
        assert_eq!(rig.plays(560).len(), 1);
        assert_eq!(rig.out.copies_dropped, 2);
    }

    /// Prayer of Fortitude's five copies of `HolyProtection` in one frame leave three.
    #[test]
    fn a_mass_buff_leaves_three_copies() {
        let mut rig = Rig::new();
        for _ in 0..5 {
            rig.play(3116, false, 0.7);
        }
        assert_eq!(rig.plays(3116).len(), 3);
    }

    /// A loop of the kit is no copy of its one-shots, nor they of it.
    #[test]
    fn loops_and_one_shots_count_apart() {
        let mut rig = Rig::new();
        for looping in [true, true, true, false, false, false] {
            rig.play(7, looping, 0.5);
        }
        assert_eq!(rig.plays(7), [(0.5, 1.0); 6]);
    }

    /// No loop is refused or stopped. Past the three loudest of its kit it is silent, takes no
    /// voice, and comes back over half a second once it is among them.
    #[test]
    fn the_quietest_loops_past_three_fall_silent_and_come_back() {
        let mut rig = Rig::new();
        rig.play(10, true, 0.9);
        for v in [0.4, 0.3, 0.2, 0.1] {
            rig.play(9, true, v);
        }
        let levels = |rig: &Rig| rig.plays(9).iter().map(|p| p.1).collect::<Vec<_>>();
        assert_eq!(levels(&rig), [1.0, 1.0, 1.0, 0.0], "opens silent");
        assert_eq!(rig.out.live_voices(), 4);
        rig = rig.frame(250);
        assert_eq!(levels(&rig), [1.0, 1.0, 1.0, 0.0], "stays so");

        rig.out.channels[4].v = 0.8;
        rig = rig.frame(250);
        assert_eq!(levels(&rig), [1.0, 1.0, 0.5, 0.5], "half way over");
        rig = rig.frame(250);
        assert_eq!(levels(&rig), [1.0, 1.0, 0.0, 1.0], "swapped");
        assert_eq!(rig.out.live_voices(), 4);
    }

    /// A silent loop opens on a full device, and no sound is stopped for it.
    #[test]
    fn a_silent_loop_claims_no_voice() {
        let mut rig = Rig::new();
        rig.out.engine.voices = 4;
        rig.play(560, false, 0.1);
        for _ in 0..4 {
            rig.play(9, true, 0.5);
        }
        assert_eq!(rig.plays(9).len(), 4);
        assert_eq!(rig.plays(560).len(), 1);
        assert_eq!((rig.out.voices_stolen, rig.out.voices_denied), (0, 0));
    }

    /// Of equally loud loops the oldest is the silent one.
    #[test]
    fn of_equal_loops_the_newest_three_sound() {
        let mut rig = Rig::new();
        for _ in 0..4 {
            rig.play(9, true, 0.5);
        }
        rig = rig.frame(500);
        assert_eq!(rig.plays(9).iter().filter(|p| p.1 == 0.0).count(), 1);
        assert_eq!(rig.plays(9)[0].1, 0.0);
    }

    /// The emitter pool's lane skips the one-shot suppressor: a 0x220 lamp loop must replace its
    /// own 3.0 s fade-out.
    #[test]
    fn the_emitter_pool_lane_is_exempt_from_the_one_shot_suppressor() {
        const LAMP: u32 = 0x220;
        assert!(
            no_duplicates_blocks(false, LAMP, 1),
            "the one-shot lane still honours the reference's own 0x20"
        );
        assert!(
            !no_duplicates_blocks(true, LAMP, 1),
            "a pool entry must be able to replace its own fading channel"
        );
    }

    /// The kit's 0x200 flag loops a play unless its caller picks the loop mode (`0x4c6da7`).
    #[test]
    fn a_play_that_rings_once_ignores_the_loop_flag() {
        const LOOPING: u32 = sound_kit_flags::LOOPING;
        assert!(loops(false, false, LOOPING));
        assert!(!loops(false, true, LOOPING));
        assert!(loops(true, false, 0));
        assert!(!loops(false, false, 0));
    }

    /// A kit with flag 0x20 is still capped at one; the looser cap does not loosen it.
    #[test]
    fn the_reference_no_duplicate_flag_still_wins() {
        const { assert!(SAME_KIT_MAX > 1) };
        assert_eq!(sound_kit_flags::NO_DUPLICATES, 0x20);
    }

    /// A gone DynamicObject's loop fades from where it stands over 3 s and is nobody's meanwhile
    /// (`0x704980`, `0x879840`); every other loop of the entity stays its own.
    #[test]
    fn a_gone_areas_loop_fades_out_over_three_seconds() {
        let mut world = World::new();
        super::super::glue::test_rig(&mut world);
        let object = world.spawn_empty().id();
        let mut device = mixer::tests::mock_manager();
        let mut out = world.non_send_resource_mut::<SoundOutput>();
        for hold in [LoopHold::Area, LoopHold::State] {
            let fade = ChannelFade::from_silence(AREA_FADE_IN_SECS, AREA_FADE_OUT_SECS);
            let mut c = silent_loop(&mut device, 7, object, 0, fade);
            c.spell_loop = Some(SpellLoop {
                spell_id: 10,
                kit_id: 5,
                hold,
            });
            out.channels.push(c);
        }
        // Halfway in.
        let step = |c: &mut ActiveChannel, dt| c.fade.as_mut().expect("a fade").step(dt);
        for c in &mut out.channels {
            assert!(step(c, 1.0));
        }
        release_area_loops(&mut out, object);
        let [area, state] = &mut out.channels[..] else {
            panic!("both play on");
        };
        assert_eq!((area.source, state.source), (None, Some(object)));
        assert!(step(area, 1.4) && step(state, 1.4));
        assert!(area.fade.expect("a fade").level() < 0.05);
        assert_eq!(state.fade.expect("a fade").level(), 1.0);
        assert!(!step(area, 0.2), "silent after half of the 3 s");
    }
}
