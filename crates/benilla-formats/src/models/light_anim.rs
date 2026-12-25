//! An M2 point light's tracks per sequence: the visibility, the diffuse intensity and the diffuse
//! colour ([`LightAnim`]). 12340 samples them at the light bone's sequence and time (`0x82b0a6`,
//! `0x8284d0`): the visibility every update, and the colour × intensity × model alpha
//! (`0x8305b9`–`0x8305fe`) every update until the model has updated at full alpha (`0x828f7b`),
//! after that only when the colour track is re-sampled
//! ([`benilla_m2::M2LightDef::diffuse_color_resampled`], `0x830572`).

use benilla_m2::{M2LightDef, M2Model};

use super::key_anim::{bake_track, KeyAnim, SeqSlot};
use super::mat_anim::{RgbAnim, ScalarAnim};
use super::records::{parse_m2_lights, M2Light};

/// What a track with no timestamp arrays holds: 12340 never samples it (`0x8304bc`), so it keeps
/// the light record's setup (`0x833462`): visible, intensity 1.0, and a colour product of 0.
const SETUP: LightSample = LightSample {
    visible: true,
    diffuse_color: [0.0; 3],
    diffuse_intensity: 1.0,
};

/// What an empty timestamp array reads, the track's default (`0x82b158`; the visibility's at
/// `0x830448`): visible, black, intensity 0. The reader pads an empty array with these values, so
/// a baked slot carries them; the sampler falls back to them for a loop with no keys.
const EMPTY: LightSample = LightSample {
    visible: true,
    diffuse_color: [0.0; 3],
    diffuse_intensity: 0.0,
};

/// One sequence slot's baked light tracks. A slot whose array is empty reads the track's default
/// (`0x82b158`): visible, black, intensity 0. `None` is a track with no timestamp arrays, which
/// keeps its setup value ([`SETUP`]).
#[derive(Clone, Debug, PartialEq, Default)]
pub struct LightSeq {
    visibility: Option<ScalarAnim>,
    intensity: Option<ScalarAnim>,
    color: Option<RgbAnim>,
}

/// A light's state at one instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightSample {
    /// The visibility byte is nonzero: the light is in the scene this frame (`0x828aa8`).
    pub visible: bool,
    pub diffuse_color: [f32; 3],
    pub diffuse_intensity: f32,
}

impl LightSample {
    /// The light as the static path reads it: each track's first value.
    pub fn rest_of(light: &M2Light) -> Self {
        Self {
            visible: !light.visibility_off,
            diffuse_color: light.diffuse_color,
            diffuse_intensity: light.diffuse_intensity,
        }
    }
}

/// Each light's [`LightAnim`] in file order, `None` for one whose tracks are constant, beside
/// [`parse_m2_lights`]'s static records.
pub fn parse_m2_light_anims(model: &M2Model) -> Vec<Option<std::sync::Arc<LightAnim>>> {
    model
        .lights
        .iter()
        .zip(parse_m2_lights(model))
        .map(|(def, light)| {
            LightAnim::bake(model, def, LightSample::rest_of(&light)).map(std::sync::Arc::new)
        })
        .collect()
}

/// A point light's tracks baked per file sequence slot. A light whose tracks hold its static
/// first values in every slot has none: the static path describes it.
///
/// 12340 rewrites the light's visibility byte from the playing sequence each frame, so one model
/// can be dark in one animation, lit in another and flicker in a third:
/// `Dalaran_Lamppost01.m2`'s light is dark in Stand (slot 0), flickers in anim 148 and is lit in
/// the sequence its GameObject plays at night (anim 149).
///
/// A slot reads its own timestamp array, or array 0 when the slot is past the track's array count
/// (`0x82b0b6`–`0x82b0bb`); a global-sequence track reads array 0 on the global clock
/// (`0x828500`–`0x82851d`). The reader lays that choice out per slot on the timeline, so a
/// one-array track reaches every slot.
#[derive(Clone, Debug, PartialEq)]
pub struct LightAnim {
    per_seq: Vec<LightSeq>,
    /// The def's first values: what the static path spawns with, and what a model with no
    /// sequences reads.
    rest: LightSample,
    /// The colour × intensity keeps following the clock once the model has updated at full alpha.
    color_follows: bool,
}

/// A loop holding `v` with no clock.
fn constant<V>(v: V) -> KeyAnim<V> {
    KeyAnim {
        period: 0.0,
        step: true,
        wrap: true,
        gseq: false,
        keys: vec![(0.0, v)],
    }
}

impl LightAnim {
    /// Bake `def`'s tracks for every sequence of `model`, or `None` when they are constant.
    pub fn bake(model: &M2Model, def: &M2LightDef, rest: LightSample) -> Option<Self> {
        let bands: Vec<((u32, u32), bool)> = model
            .sequences
            .iter()
            .map(|s| ((s.start, s.end), s.flags & 1 == 0))
            .collect();
        Self::bake_bands(&bands, &model.global_sequences, def, rest)
    }

    /// Whether the colour × intensity is re-sampled after the model has updated at full alpha
    /// (`0x830572`), rather than holding the value of that update.
    pub fn color_follows(&self) -> bool {
        self.color_follows
    }

    /// [`Self::bake`] over each sequence's `(band, looping)` in file order.
    fn bake_bands(
        bands: &[((u32, u32), bool)],
        gseq: &[u32],
        def: &M2LightDef,
        rest: LightSample,
    ) -> Option<Self> {
        let slots: Vec<SeqSlot> = bands
            .iter()
            .enumerate()
            .map(|(index, &(band, looping))| SeqSlot {
                index,
                band,
                looping,
            })
            .collect();
        // Keep every shape, constants included: a held value is what a slot shows.
        let scalar = |t, s| bake_track(t, gseq, Some(s), |v: f32| v, |_| false, |_| false);
        let per_seq: Vec<LightSeq> = slots
            .iter()
            .map(|&s| LightSeq {
                visibility: scalar(&def.visibility, s),
                intensity: scalar(&def.diffuse_intensity, s),
                color: bake_track(
                    &def.diffuse_color,
                    gseq,
                    Some(s),
                    |v| v,
                    |_| false,
                    |_| false,
                ),
            })
            .collect();
        let anim = Self {
            per_seq,
            rest,
            color_follows: def.diffuse_color_resampled,
        };
        (!anim.is_static()).then_some(anim)
    }

    /// Test/tool constructor: one constant visibility per slot, at `rest`'s colour and intensity.
    pub fn with_slot_visibility(visible: &[bool], rest: LightSample) -> Self {
        Self {
            per_seq: visible
                .iter()
                .map(|&v| LightSeq {
                    visibility: Some(constant(f32::from(u8::from(v)))),
                    intensity: Some(constant(rest.diffuse_intensity)),
                    color: Some(constant(rest.diffuse_color)),
                })
                .collect(),
            rest,
            color_follows: false,
        }
    }

    /// Test/tool: the same light with its colour track re-sampled ([`Self::color_follows`]).
    pub fn with_color_following(mut self) -> Self {
        self.color_follows = true;
        self
    }

    /// Whether no frame differs from the rest values the static path spawns with: the light never
    /// shows, or every slot holds the rest visibility, intensity and colour.
    fn is_static(&self) -> bool {
        fn holds<V: PartialEq + Copy>(a: &Option<KeyAnim<V>>, setup: V, rest: V) -> bool {
            a.as_ref()
                .map_or(setup == rest, |a| a.keys.iter().all(|&(_, v)| v == rest))
        }
        let rest = self.rest;
        let vis = |a: &Option<ScalarAnim>| {
            a.as_ref().map_or(SETUP.visible == rest.visible, |a| {
                a.keys.iter().all(|&(_, v)| (v > 0.5) == rest.visible)
            })
        };
        !self.ever_visible()
            || self.per_seq.iter().all(|s| {
                vis(&s.visibility)
                    && holds(
                        &s.intensity,
                        SETUP.diffuse_intensity,
                        rest.diffuse_intensity,
                    )
                    && holds(&s.color, SETUP.diffuse_color, rest.diffuse_color)
            })
    }

    /// Whether some frame of some slot shows the light: a light dark throughout never registers,
    /// so it need not spawn.
    pub fn ever_visible(&self) -> bool {
        self.per_seq.iter().any(|s| {
            s.visibility
                .as_ref()
                .is_none_or(|a| a.keys.iter().any(|&(_, v)| v > 0.5))
        })
    }

    /// The light in slot `seq` (slot 0 when unknown or past the model's sequences) at `t` seconds
    /// into it, or at `gseq_now` on a global sequence.
    ///
    /// 12340 blends a second sequence while bones cross-fade (`0x82b176`); this samples the
    /// current one alone.
    pub fn sample(&self, seq: Option<usize>, t: f32, gseq_now: f64) -> LightSample {
        let Some(s) = seq
            .and_then(|i| self.per_seq.get(i))
            .or_else(|| self.per_seq.first())
        else {
            return self.rest;
        };
        LightSample {
            visible: s.visibility.as_ref().map_or(SETUP.visible, |a| {
                a.sample_or(a.clock(t, gseq_now), f32::from(u8::from(EMPTY.visible))) > 0.5
            }),
            diffuse_intensity: s.intensity.as_ref().map_or(SETUP.diffuse_intensity, |a| {
                a.sample_or(a.clock(t, gseq_now), EMPTY.diffuse_intensity)
            }),
            diffuse_color: s.color.as_ref().map_or(SETUP.diffuse_color, |a| {
                a.sample_or(a.clock(t, gseq_now), EMPTY.diffuse_color)
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use benilla_m2::{M2ScalarTrack, M2Track, M2Vec3Track};

    fn track(interp: u16, ranges: Vec<(u32, u32)>, keys: Vec<(u32, f32)>) -> M2ScalarTrack {
        M2Track {
            interp,
            gseq: 0xffff,
            ranges,
            keys,
        }
    }

    /// The lamp post's shape: dark in slot 0, flickering on in slot 1, lit in slot 2.
    const BANDS: [((u32, u32), bool); 3] = [
        ((0, 1000), true),
        ((1000, 2000), true),
        ((2000, 3000), true),
    ];

    fn lamp() -> M2LightDef {
        M2LightDef {
            light_type: 1,
            bone: -1,
            position: [0.0, 0.0, 8.0],
            ambient_color: M2Vec3Track::default(),
            ambient_intensity: M2ScalarTrack::default(),
            diffuse_color: M2Track {
                interp: 0,
                gseq: 0xffff,
                ranges: vec![],
                keys: vec![(0, [0.97, 0.93, 0.63])],
            },
            diffuse_intensity: track(
                1,
                vec![(0, 0), (1, 2), (3, 3)],
                vec![(0, 1.0), (1000, 1.0), (1500, 1.2), (2000, 1.0)],
            ),
            attenuation_start: M2ScalarTrack::default(),
            attenuation_end: M2ScalarTrack::default(),
            visibility: track(
                0,
                vec![(0, 0), (1, 3), (4, 4)],
                vec![(0, 0.0), (1000, 0.0), (1100, 1.0), (1200, 0.0), (2000, 1.0)],
            ),
            diffuse_color_resampled: false,
        }
    }

    const REST: LightSample = LightSample {
        visible: false,
        diffuse_color: [0.97, 0.93, 0.63],
        diffuse_intensity: 1.0,
    };

    #[test]
    fn a_light_follows_its_sequence_clock() {
        let def = lamp();
        let anim = LightAnim::bake_bands(&BANDS, &[], &def, REST).expect("the slots differ");
        assert!(anim.ever_visible());
        assert!(!anim.sample(Some(0), 0.5, 0.0).visible, "dark in Stand");
        // The flicker: dark, lit from 100 ms, dark again from 200 ms.
        assert!(!anim.sample(Some(1), 0.05, 0.0).visible);
        assert!(anim.sample(Some(1), 0.15, 0.0).visible);
        assert!(!anim.sample(Some(1), 0.25, 0.0).visible);
        let lit = anim.sample(Some(2), 0.5, 0.0);
        assert!(lit.visible, "lit in the night sequence");
        assert_eq!(lit.diffuse_color, [0.97, 0.93, 0.63]);
        // An unknown slot reads slot 0, as every other lane does.
        assert!(!anim.sample(Some(9), 0.5, 0.0).visible);
    }

    /// One colour key: the colour track is not re-sampled once the model has updated at full
    /// alpha; the clock still reads the intensity, which a re-sampled colour track carries into
    /// the light.
    #[test]
    fn a_light_with_one_colour_key_holds_its_colour() {
        let mut def = lamp();
        let anim = LightAnim::bake_bands(&BANDS, &[], &def, REST).expect("the slots differ");
        assert!(!anim.color_follows());
        assert!((anim.sample(Some(1), 0.5, 0.0).diffuse_intensity - 1.2).abs() < 1e-4);
        def.diffuse_color_resampled = true;
        let anim = LightAnim::bake_bands(&BANDS, &[], &def, REST).expect("the slots differ");
        assert!(anim.color_follows());
    }

    #[test]
    fn a_light_lit_only_past_its_first_frames_shows() {
        let mut def = lamp();
        def.visibility = track(
            0,
            vec![(0, 0), (1, 2), (3, 3)],
            vec![(0, 0.0), (1000, 0.0), (1100, 1.0), (2000, 0.0)],
        );
        let anim = LightAnim::bake_bands(&BANDS, &[], &def, REST).expect("the slots differ");
        assert!(anim.ever_visible());
    }

    #[test]
    fn constant_tracks_bake_nothing() {
        let mut def = lamp();
        def.visibility = track(0, vec![], vec![(0, 1.0)]);
        def.diffuse_intensity = track(0, vec![], vec![(0, 1.0)]);
        let rest = LightSample {
            visible: true,
            ..REST
        };
        assert_eq!(LightAnim::bake_bands(&BANDS, &[], &def, rest), None);
    }

    /// A track with no timestamp arrays is never sampled: the intensity keeps its setup 1.0, and
    /// the colour product stays 0 (`0x8304bc`).
    #[test]
    fn a_track_with_no_arrays_keeps_its_setup_value() {
        let mut def = lamp();
        def.diffuse_intensity = M2ScalarTrack::default();
        let anim = LightAnim::bake_bands(&BANDS, &[], &def, REST).expect("the slots differ");
        let lit = anim.sample(Some(2), 0.5, 0.0);
        assert!(lit.visible);
        assert_eq!(lit.diffuse_intensity, 1.0);
        assert_eq!(lit.diffuse_color, [0.97, 0.93, 0.63]);
        def.diffuse_color = M2Vec3Track::default();
        let anim = LightAnim::bake_bands(&BANDS, &[], &def, REST).expect("the slots differ");
        assert_eq!(anim.sample(Some(2), 0.5, 0.0).diffuse_color, [0.0; 3]);
    }

    /// An empty array reads the track's default (`0x82b158`), which the reader pads the slot with:
    /// the intensity 0 there, not the rest value.
    #[test]
    fn an_empty_array_reads_the_tracks_default() {
        let mut def = lamp();
        def.diffuse_intensity = track(
            1,
            vec![(0, 0), (1, 1), (2, 2)],
            vec![(0, 1.0), (1000, 0.0), (2000, 1.5)],
        );
        let anim = LightAnim::bake_bands(&BANDS, &[], &def, REST).expect("the slots differ");
        assert_eq!(anim.sample(Some(1), 0.5, 0.0).diffuse_intensity, 0.0);
        assert_eq!(anim.sample(Some(2), 0.5, 0.0).diffuse_intensity, 1.5);
    }

    /// Dark throughout with one colour key: no frame differs from the rest, so nothing bakes and
    /// the static light, dark, never spawns.
    #[test]
    fn a_light_dark_in_every_sequence_bakes_nothing() {
        let mut def = lamp();
        def.visibility = track(
            0,
            vec![(0, 0), (1, 1), (2, 2)],
            vec![(0, 0.0), (1000, 0.0), (2000, 0.0)],
        );
        assert_eq!(LightAnim::bake_bands(&BANDS, &[], &def, REST), None);
    }
}
