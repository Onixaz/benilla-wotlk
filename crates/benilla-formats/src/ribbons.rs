//! 3.3.5a M2 ribbon emitters (weapon trails, wisp streamers, missile trails), read from the
//! version-264 record (header +0x120/+0x124, stride 0xb0; loader `0x833702`), its tracks onto the
//! model's sequence bands ([`benilla_m2::Tracks264`]):
//!
//! ```text
//! +0x04 boneIndex(u16)  +0x08 position(C3Vector, bone-local)
//! +0x14 textureIndices(M2Array<u16> → M2 textures)  +0x1c materialIndices(M2Array<u16> → the
//!       M2 render-flags table @MD20+0x70, stride 4: flags u16, blend u16)
//! +0x24 colorTrack(M2Track<C3Vector>)  +0x38 alphaTrack(M2Track<fixed16>)
//! +0x4c heightAboveTrack(M2Track<f32>)  +0x60 heightBelowTrack(M2Track<f32>)
//! +0x74 edgesPerSecond(f32)  +0x78 edgeLifetime(f32, clamped ≥ 0.25)  +0x7c gravity(f32)
//! +0x80 textureRows(u16)  +0x82 textureCols(u16)
//! +0x84 texSlotTrack(M2Track<u16>)  +0x98 visibilityTrack(M2Track<u8>)
//! ```
//!
//! Every track bakes one loop per file sequence slot and samples at the ribbon bone's own state:
//! the primary slot and clip time, and for a linear sequence track the secondary slot mixed by
//! the blend factor (`0x82b3ca`-`0x82b447`). The visibility track sets the enable byte every
//! frame; it keys inside a sequence (`G_FrostTrap.m2` lights its upper streamers 200 ms into
//! `Custom0`) or on a global sequence's clock (`0x8284d0`), and a cleared byte skips the ribbon's
//! whole draw.

use std::collections::HashMap;

use anyhow::Result;
use benilla_m2::{M2Model, M2Track};

use crate::emit_timing::TrackClock;
use crate::models::{bake_track, KeyAnim, Lerp, SeqSlot};
use crate::particles::{texture_paths_264, HDR_RIBBONS};
use crate::ParticleBlend;

const STRIDE: usize = 0xb0;
/// The M2 render-flags (materials) table: `{flags u16, blend u16}` per entry.
const HDR_RENDER_FLAGS: usize = 0x70;

fn le_u16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn le_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn le_f32(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// One ribbon value track baked per file sequence slot: each slot holds its band-local keys (the
/// reference reads the playing sequence's key window), and a linear sequence track blends the
/// secondary slot by the bone state's factor (`0x82b3ca`-`0x82b447`).
#[derive(Debug, Clone, PartialEq)]
pub struct RibbonTrack<V> {
    /// One baked loop per file sequence slot, `None` where the track keys nothing.
    per_slot: Vec<Option<KeyAnim<V>>>,
    /// The value an unkeyed set or track holds.
    default: V,
    /// The track blends a secondary slot: its interpolation word is non-zero and its
    /// global-sequence word is unset (`0x82b3c0`-`0x82b3c4`, `0x82b3dd`), both per track and
    /// checked even when the primary slot has no keys (`0x82b368` -> `0x82b3b8` -> `0x82b3ca`).
    blendable: bool,
}

impl<V: Copy> RibbonTrack<V> {
    /// A single-key constant track (the parse fallback and test shape).
    pub fn constant(v: V) -> Self {
        Self::flat(v, false)
    }

    fn flat(v: V, blendable: bool) -> Self {
        Self {
            per_slot: vec![Some(KeyAnim {
                period: 0.0,
                step: true,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, v)],
            })],
            default: v,
            blendable,
        }
    }

    /// Test/tool constructor: one sequence slot whose loop is `keys` at band-local seconds.
    pub fn one_slot(keys: Vec<(f32, V)>, period: f32, step: bool, wrap: bool) -> Self {
        let default = keys.first().expect("at least one key").1;
        Self {
            per_slot: vec![Some(KeyAnim {
                period,
                step,
                wrap,
                gseq: false,
                keys,
            })],
            default,
            blendable: !step,
        }
    }

    /// Slot `slot`'s baked loop, `None` past the slots or when keyless.
    pub fn slot(&self, slot: usize) -> Option<&KeyAnim<V>> {
        self.per_slot.get(slot).and_then(Option::as_ref)
    }

    /// The number of file sequence slots baked.
    pub fn slot_count(&self) -> usize {
        self.per_slot.len()
    }
}

impl<V: Copy + PartialEq + Lerp> RibbonTrack<V> {
    /// Bake `t` against every file sequence slot; `step_only` forces step sampling (the u16 slot
    /// and u8 visibility tracks never interpolate, `0x82bb50`/`0x82b270`).
    fn bake(t: &M2Track<V>, default: V, slots: &[SeqSlot], gseq: &[u32], step_only: bool) -> Self {
        let mut track = t.clone();
        if step_only {
            track.interp = 0;
        }
        let blendable = track.interp != 0 && track.gseq == 0xffff;
        if track.keys.is_empty() {
            return Self::flat(default, blendable);
        }
        let per_slot = slots
            .iter()
            .map(|&slot| bake_track(&track, gseq, Some(slot), |v| v, |_| false, |_| false))
            .collect();
        Self {
            per_slot,
            default,
            blendable,
        }
    }

    /// The track's value at `clock`: slot `clock.seq` at `clock.time` (slot 0 past the slots),
    /// blending the secondary slot when the track is a linear sequence track
    /// (`0x82b3c0`-`0x82b3c4`, `0x82b3dd`; a keyless primary slot blends from the default,
    /// `0x82b368` -> `0x82b3b8` -> `0x82b3ca`).
    pub fn sample_at(&self, clock: TrackClock, gseq_now: f64) -> V {
        let at = |seq: Option<usize>, t: f32| -> V {
            let slot = match seq {
                Some(i) if i < self.per_slot.len() => i,
                _ => 0,
            };
            match self.per_slot.get(slot).and_then(Option::as_ref) {
                Some(a) => a.sample_or(a.clock(t, gseq_now), self.default),
                None => self.default,
            }
        };
        let primary = at(clock.seq, clock.time);
        if clock.blend == 0.0 || !self.blendable {
            return primary;
        }
        let secondary = at(clock.secondary_seq, clock.secondary_time);
        Lerp::lerp(primary, secondary, clock.blend)
    }
}

impl RibbonTrack<f32> {
    /// The track's peak across every slot (a burst's first key is 0, its peak not).
    pub fn peak(&self) -> f32 {
        self.per_slot
            .iter()
            .flatten()
            .flat_map(|a| a.keys.iter().map(|&(_, v)| v))
            .fold(f32::MIN, f32::max)
    }
}

/// One M2 ribbon emitter, as the renderer needs it.
#[derive(Debug, Clone)]
pub struct RibbonEmitterDef {
    pub bone: u16,
    /// The priority plane (+0xac, `0x822705`), as
    /// [`ParticleEmitterDef::priority_plane`](crate::ParticleEmitterDef::priority_plane).
    pub priority_plane: i16,
    /// The origin in the host bone's frame, times the bone matrix every frame.
    pub position: [f32; 3],
    /// `textureIndices[0]`'s path; `None` if unresolved, and the ribbon is skipped.
    pub texture: Option<String>,
    /// `materialIndices[0]`'s render-flags blend, folded into a `ParticleBlend`.
    pub blend: ParticleBlend,
    /// The raw blend behind the lossy [`Self::blend`] fold, when the material resolves.
    pub blend_mode: Option<u16>,
    /// Whether the scene fogs it: its material's render flag 0x2 is clear (`0x833955`, `0x81fb61`).
    pub fogged: bool,
    /// Trail tint (colorTrack, RGB 0..1, per sequence slot; constant white when unkeyed).
    pub color: RibbonTrack<[f32; 3]>,
    /// Trail opacity (alphaTrack, int16 / 32767; constant 1.0 when unkeyed).
    pub alpha: RibbonTrack<f32>,
    /// Half-widths above and below the path, in the host bone's units, so times its scale; each edge
    /// keeps the width it was born with.
    pub height_above: RibbonTrack<f32>,
    pub height_below: RibbonTrack<f32>,
    /// Edges per second; with `edge_lifetime`, sizes the ring.
    pub edges_per_second: f32,
    /// Edge lifetime in seconds, clamped to at least 0.25 at load as the reference does.
    pub edge_lifetime: f32,
    /// Downward sag applied to live edges (the reference's `2·g·dt` per-frame term).
    pub gravity: f32,
    /// Texture atlas tiling (1×1 is the whole texture) and the slot index.
    pub tile_rows: u16,
    pub tile_cols: u16,
    /// The `+0x84` texture-slot track (a value slot, stepped); 0 when unkeyed.
    pub tex_slot: RibbonTrack<f32>,
    /// The `+0x98` enable track, `None` when always on; otherwise [`RibbonVisibility::at_slot`]
    /// is sampled on the ribbon bone's state every frame.
    pub visible: Option<RibbonVisibility>,
}

/// The `+0x98` enable track per file sequence slot: step keys in band-local seconds, the first
/// being the value the band opens on. A global-sequence track reads the global clock.
#[derive(Debug, Clone, PartialEq)]
pub struct RibbonVisibility {
    /// Per file slot, stepped 0/1; `None` is on, the loader default (the reference's byte 1).
    per_slot: Vec<Option<KeyAnim<f32>>>,
}

impl RibbonVisibility {
    /// From one baked entry per file sequence slot: step keys in band-local seconds, the first
    /// being the value the band opens on.
    pub fn new(by_slot: HashMap<u16, Vec<(f32, bool)>>) -> Self {
        let len = by_slot
            .keys()
            .map(|&slot| slot as usize + 1)
            .max()
            .unwrap_or(0);
        let mut per_slot = vec![None; len];
        for (slot, keys) in by_slot {
            let Some(&(last, _)) = keys.last() else {
                continue;
            };
            let anim = KeyAnim {
                period: last,
                step: true,
                wrap: false,
                gseq: false,
                keys: keys
                    .into_iter()
                    .map(|(t, on)| (t, f32::from(u8::from(on))))
                    .collect(),
            };
            if let Some(entry) = per_slot.get_mut(slot as usize) {
                *entry = Some(anim);
            }
        }
        Self { per_slot }
    }

    /// Test/tool constructor: a global-sequence gate loop of `period` seconds, keys at band-local
    /// seconds, sampled on the global clock (`0x8284d0`).
    pub fn global(keys: Vec<(f32, bool)>, period: f32) -> Self {
        let anim = KeyAnim {
            period,
            step: true,
            wrap: true,
            gseq: true,
            keys: keys
                .into_iter()
                .map(|(t, on)| (t, f32::from(u8::from(on))))
                .collect(),
        };
        Self {
            per_slot: vec![Some(anim)],
        }
    }

    /// Whether the trail emits `elapsed` seconds into file sequence slot `seq` (slot 0 past the
    /// slots), stepped; an unauthored slot is on. A global-sequence gate reads `gseq_now`.
    pub fn at_slot(&self, seq: Option<usize>, elapsed: f32, gseq_now: f64) -> bool {
        let slot = match seq {
            Some(i) if i < self.per_slot.len() => i,
            _ => 0,
        };
        let Some(anim) = self.per_slot.get(slot).and_then(Option::as_ref) else {
            return true;
        };
        anim.sample_or(anim.clock(elapsed, gseq_now), 1.0) > 0.0
    }

    /// Every `(slot, keys)` pair, for instruments that census the gate.
    pub fn per_slot(&self) -> impl Iterator<Item = (u16, &[(f32, f32)])> {
        self.per_slot
            .iter()
            .enumerate()
            .map(|(i, a)| (i as u16, a.as_ref().map_or(&[][..], |a| a.keys.as_slice())))
    }
}

/// The `+0x98` gate track as a [`RibbonVisibility`]; `None` when keyless or on everywhere. An
/// out-of-range slot clamps to slot 0 (`0x82b284`-`0x82b289`), and a global-sequence track reads
/// the model's global-sequence time array (`0x8284d0`, at `0x828500`-`0x828511`).
fn visibility_by_slot(
    vis: &M2Track<f32>,
    slots: &[SeqSlot],
    gseq: &[u32],
) -> Option<RibbonVisibility> {
    if vis.keys.is_empty() || vis.keys.iter().all(|&(_, v)| v > 0.0) {
        return None;
    }
    let mut step = vis.clone();
    step.interp = 0;
    let per_slot: Vec<Option<KeyAnim<f32>>> = slots
        .iter()
        .map(|&slot| {
            bake_track(
                &step,
                gseq,
                Some(slot),
                |v| f32::from(v != 0.0),
                |v| v > 0.0,
                |v| v > 0.0,
            )
        })
        .collect();
    per_slot
        .iter()
        .any(Option::is_some)
        .then_some(RibbonVisibility { per_slot })
}

/// A ribbon material's blend through the ribbon's own device table (`0xa45570`, built at load
/// `0x8339b0`): {0, 1, 2, 10, 3, 4, 5}, so 5 is Mod and 6 Mod2x. Above 6 the index is unchecked and
/// reads past the table; no stock ribbon has one.
fn ribbon_blend(blend_mode: Option<u16>) -> ParticleBlend {
    match blend_mode {
        Some(3 | 4) => ParticleBlend::Add,
        Some(2) => ParticleBlend::Alpha,
        Some(1) => ParticleBlend::AlphaKey,
        Some(5) => ParticleBlend::Mod,
        Some(6) => ParticleBlend::Mod2x,
        Some(_) => ParticleBlend::Opaque,
        None => ParticleBlend::Add, // unresolved material: trails are near-always additive
    }
}

/// A model's ribbon emitters; empty when it has none.
pub fn parse_m2_ribbon_emitters(model: &M2Model) -> Result<Vec<RibbonEmitterDef>> {
    let bytes = model.bytes();
    let count = le_u32(bytes, HDR_RIBBONS) as usize;
    let base = le_u32(bytes, HDR_RIBBONS + 4) as usize;
    // `count` sizes the reservation, so a hostile one is refused; 256 is far past any shipped
    // model, and checking it first keeps `count * STRIDE` from overflowing.
    if count == 0 || count > 256 || base + count * STRIDE > bytes.len() {
        return Ok(Vec::new());
    }
    let textures = texture_paths_264(bytes);
    let mut tracks = model.tracks();
    let rf_count = le_u32(bytes, HDR_RENDER_FLAGS) as usize;
    let rf_base = le_u32(bytes, HDR_RENDER_FLAGS + 4) as usize;
    // Each sequence's band and loop flag (flags bit 0 clear loops); a model with none gets one
    // whole-timeline slot so its tracks still bake.
    let mut slots: Vec<SeqSlot> = tracks
        .sequences()
        .into_iter()
        .enumerate()
        .map(|(index, (band, flags))| SeqSlot {
            index,
            band,
            looping: flags & 1 == 0,
        })
        .collect();
    if slots.is_empty() {
        slots.push(SeqSlot {
            index: 0,
            band: (0, u32::MAX),
            looping: true,
        });
    }
    let gseq = model.global_sequences.clone();
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let e = base + i * STRIDE;
        // textureIndices[0] → the M2 textures table → path.
        let texture = {
            let n = le_u32(bytes, e + 0x14);
            let ofs = le_u32(bytes, e + 0x18) as usize;
            (n > 0 && ofs + 2 <= bytes.len())
                .then(|| le_u16(bytes, ofs) as usize)
                .and_then(|ti| textures.get(ti).cloned().flatten())
        };
        // materialIndices[0] → render-flags entry → flags and blend u16s.
        let material = {
            let n = le_u32(bytes, e + 0x1c);
            let ofs = le_u32(bytes, e + 0x20) as usize;
            (n > 0 && ofs + 2 <= bytes.len())
                .then(|| le_u16(bytes, ofs) as usize)
                .filter(|&m| m < rf_count && rf_base + m * 4 + 4 <= bytes.len())
                .map(|m| rf_base + m * 4)
        };
        let blend_mode = material.map(|m| le_u16(bytes, m + 2));
        let fogged = material.is_none_or(|m| le_u16(bytes, m) & 0x2 == 0);
        let blend = ribbon_blend(blend_mode);
        let color = tracks.vec3(e + 0x24, [1.0; 3]).unwrap_or_default();
        // fix16 keys are signed; the draw clamps a negative to 0.
        let alpha = tracks.fixed16(e + 0x38, 0x7fff).unwrap_or_default();
        let above = tracks.float(e + 0x4c, 0.0).unwrap_or_default();
        let below = tracks.float(e + 0x60, 0.0).unwrap_or_default();
        let slot = tracks.short(e + 0x84, 0).unwrap_or_default();
        let vis = tracks.byte(e + 0x98, 1).unwrap_or_default();
        out.push(RibbonEmitterDef {
            bone: le_u16(bytes, e + 0x04),
            priority_plane: le_u16(bytes, e + 0xac) as i16,
            position: [
                le_f32(bytes, e + 0x08),
                le_f32(bytes, e + 0x0c),
                le_f32(bytes, e + 0x10),
            ],
            texture,
            blend,
            blend_mode,
            fogged,
            color: RibbonTrack::bake(&color, [1.0; 3], &slots, &gseq, false),
            alpha: RibbonTrack::bake(&alpha, 1.0, &slots, &gseq, false),
            height_above: RibbonTrack::bake(&above, 0.0, &slots, &gseq, false),
            height_below: RibbonTrack::bake(&below, 0.0, &slots, &gseq, false),
            edges_per_second: le_f32(bytes, e + 0x74),
            edge_lifetime: le_f32(bytes, e + 0x78).max(0.25),
            gravity: le_f32(bytes, e + 0x7c),
            tile_rows: le_u16(bytes, e + 0x80).max(1),
            tile_cols: le_u16(bytes, e + 0x82).max(1),
            tex_slot: RibbonTrack::bake(&slot, 0.0, &slots, &gseq, true),
            visible: visibility_by_slot(&vis, &slots, &gseq),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-ribbon model with two sequences of anim 0 (length 1000 ms) whose value tracks key
    /// each slot differently; `gseq_vis` swaps the enable track for a global-sequence loop.
    fn ribbon_fixture(gseq_vis: bool) -> benilla_m2::M2Model {
        use benilla_m2::fixture::{self, floats, header as h, sequence, shorts, Model};
        let mut m = Model::new();
        m.array(
            h::SEQUENCES,
            2,
            &[sequence(0, 1000, 0x20), sequence(0, 1000, 0x20)].concat(),
        );
        let g = m.data(&1000u32.to_le_bytes());
        m.put_arr(h::GLOBAL_SEQUENCES, 1, g);
        let mut rec = vec![0u8; STRIDE];
        rec[4..6].copy_from_slice(&2u16.to_le_bytes());
        rec[0x74..0x78].copy_from_slice(&10.0f32.to_le_bytes());
        rec[0x78..0x7c].copy_from_slice(&1.0f32.to_le_bytes());
        rec[0x80..0x82].copy_from_slice(&1u16.to_le_bytes());
        rec[0x82..0x84].copy_from_slice(&1u16.to_le_bytes());
        let put = |rec: &mut [u8], at: usize, hdr: Vec<u8>| {
            rec[at..at + 0x14].copy_from_slice(&hdr);
        };
        let color = m.track(
            1,
            0xffff,
            &[
                &[(0, floats(&[1.0, 0.0, 0.0]))],
                &[(0, floats(&[0.0, 0.0, 1.0]))],
            ],
        );
        put(&mut rec, 0x24, color);
        let alpha = m.track(
            0,
            0xffff,
            &[
                &[(0, 32767i16.to_le_bytes().to_vec())],
                &[(0, 32767i16.to_le_bytes().to_vec())],
            ],
        );
        put(&mut rec, 0x38, alpha);
        let above = m.track(0, 0xffff, &[&[(0, floats(&[1.0]))], &[(0, floats(&[2.0]))]]);
        put(&mut rec, 0x4c, above);
        let below = m.track(0, 0xffff, &[&[(0, floats(&[0.0]))], &[(0, floats(&[0.0]))]]);
        put(&mut rec, 0x60, below);
        let slot = m.track(0, 0xffff, &[&[(0, shorts(&[0]))], &[(0, shorts(&[1]))]]);
        put(&mut rec, 0x84, slot);
        let vis = if gseq_vis {
            m.track(0, 0, &[&[(0, vec![0u8]), (500, vec![1u8])]])
        } else {
            m.track(0, 0xffff, &[&[(0, vec![1u8])], &[(0, vec![0u8])]])
        };
        put(&mut rec, 0x98, vis);
        m.array(h::RIBBON_EMITTERS, 1, &rec);
        m.parse(&fixture::empty_skin()).unwrap()
    }

    /// Ribbon value tracks bake and index by the file sequence slot (`0x82b280`-`0x82b28e`),
    /// clamp past the slots to slot 0, and a linear track blends its secondary slot.
    #[test]
    fn a_ribbons_tracks_bake_per_sequence_slot() {
        let model = ribbon_fixture(false);
        let defs = parse_m2_ribbon_emitters(&model).expect("parse ribbons");
        assert_eq!(defs.len(), 1);
        let r = &defs[0];
        let at = |seq, t| TrackClock::primary(Some(seq), t);
        assert_eq!(r.color.sample_at(at(0, 0.0), 0.0), [1.0, 0.0, 0.0]);
        assert_eq!(r.color.sample_at(at(1, 0.0), 0.0), [0.0, 0.0, 1.0]);
        assert_eq!(
            r.color.sample_at(at(9, 0.0), 0.0),
            [1.0, 0.0, 0.0],
            "past the slots clamps to slot 0"
        );
        assert_eq!(r.height_above.sample_at(at(0, 0.0), 0.0), 1.0);
        assert_eq!(r.height_above.sample_at(at(1, 0.0), 0.0), 2.0);
        assert_eq!(r.alpha.sample_at(at(0, 0.0), 0.0), 1.0);
        assert_eq!(r.tex_slot.sample_at(at(0, 0.0), 0.0), 0.0);
        assert_eq!(r.tex_slot.sample_at(at(1, 0.0), 0.0), 1.0);
        let blended = r.color.sample_at(
            TrackClock {
                seq: Some(1),
                time: 0.0,
                secondary_seq: Some(0),
                secondary_time: 0.0,
                blend: 0.25,
            },
            0.0,
        );
        assert_eq!(blended, [0.25, 0.0, 0.75]);
        let vis = r.visible.as_ref().expect("one slot dark gates the ribbon");
        assert!(vis.at_slot(Some(0), 0.0, 0.0), "slot 0 is on");
        assert!(
            !vis.at_slot(Some(1), 0.0, 0.0),
            "slot 1 reads its own off key"
        );
        assert!(
            vis.at_slot(Some(9), 0.0, 0.0),
            "past the slots clamps to slot 0"
        );
    }

    /// A global-sequence enable track is kept and sampled on the global clock (`0x8284d0`), not
    /// dropped to always-on.
    #[test]
    fn a_global_sequence_visibility_track_samples_on_the_global_clock() {
        let model = ribbon_fixture(true);
        let defs = parse_m2_ribbon_emitters(&model).expect("parse ribbons");
        let vis = defs[0]
            .visible
            .as_ref()
            .expect("the global-sequence gate is kept");
        assert!(
            !vis.at_slot(Some(0), 0.1, 0.1),
            "global cursor 0.1 s is dark"
        );
        assert!(vis.at_slot(Some(0), 0.1, 0.6), "global cursor 0.6 s is lit");
        assert!(
            !vis.at_slot(Some(3), 0.0, 1.1),
            "the global cursor wraps on its 1 s period"
        );
    }

    #[test]
    fn a_hostile_ribbon_count_yields_nothing_not_an_abort() {
        use benilla_m2::fixture::{self, Model};
        let mut m = Model::new();
        m.put_arr(HDR_RIBBONS, u32::MAX as usize, 0);
        let model = m.parse(&fixture::empty_skin()).unwrap();
        assert!(parse_m2_ribbon_emitters(&model).unwrap().is_empty());
        // A plausible count whose table the file cannot hold is refused too.
        let end = m.b.len() as u32;
        m.put_arr(HDR_RIBBONS, 3, end);
        let model = m.parse(&fixture::empty_skin()).unwrap();
        assert!(parse_m2_ribbon_emitters(&model).unwrap().is_empty());
    }

    #[test]
    fn visibility_samples_step_and_clamps_to_slot_zero() {
        let vis = RibbonVisibility::new(HashMap::from([
            (0u16, vec![(0.0, false)]),
            (1u16, vec![(0.0, false), (0.2, true), (1.4, false)]),
        ]));
        assert!(!vis.at_slot(Some(1), 0.0, 0.0));
        assert!(!vis.at_slot(Some(1), 0.199, 0.0));
        assert!(
            vis.at_slot(Some(1), 0.2, 0.0),
            "step: the key's value takes effect AT it"
        );
        assert!(vis.at_slot(Some(1), 1.399, 0.0));
        assert!(!vis.at_slot(Some(1), 1.4, 0.0));
        assert!(
            !vis.at_slot(Some(9), 0.0, 0.0),
            "past the slots clamps to slot 0"
        );
        assert!(!vis.at_slot(None, 0.0, 0.0), "no slot reads slot 0");
        let others = RibbonVisibility::new(HashMap::from([(1u16, vec![(0.0, false)])]));
        assert!(
            others.at_slot(Some(0), 0.0, 0.0),
            "an unauthored slot is on"
        );
    }

    #[test]
    fn visibility_samples_a_global_sequence_on_the_global_clock() {
        let vis = RibbonVisibility::global(vec![(0.0, false), (0.5, true)], 1.0);
        assert!(!vis.at_slot(Some(3), 0.1, 0.1), "the clip time is ignored");
        assert!(
            vis.at_slot(Some(3), 0.1, 0.6),
            "the global cursor reads the loop"
        );
        assert!(
            !vis.at_slot(Some(0), 0.0, 1.1),
            "the global cursor wraps on its period"
        );
    }

    /// A linear sequence track mixes its secondary slot by the clock's blend factor
    /// (`0x82b3ca`-`0x82b447`); a step track keeps the primary value.
    #[test]
    fn a_linear_ribbon_track_blends_the_secondary_slot() {
        let slots = vec![
            SeqSlot {
                index: 0,
                band: (0, 1000),
                looping: true,
            },
            SeqSlot {
                index: 1,
                band: (1001, 2001),
                looping: true,
            },
        ];
        let make = |interp: u16| M2Track {
            interp,
            gseq: 0xffff,
            ranges: vec![(0, 1), (2, 3)],
            keys: vec![(0, 0.0), (500, 0.0), (1001, 10.0), (1501, 10.0)],
        };
        let linear = RibbonTrack::bake(&make(1), 0.0, &slots, &[], false);
        let clock = TrackClock {
            seq: Some(1),
            time: 0.25,
            secondary_seq: Some(0),
            secondary_time: 0.25,
            blend: 0.25,
        };
        assert!((linear.sample_at(clock, 0.0) - 7.5).abs() < 1e-6);
        let step = RibbonTrack::bake(&make(0), 0.0, &slots, &[], false);
        assert_eq!(step.sample_at(clock, 0.0), 10.0, "step tracks never blend");
    }

    /// A linear ribbon track whose primary slot has no keys blends the secondary slot from the
    /// default (`0x82b368` -> `0x82b3b8` stores the default, then `0x82b3c0`-`0x82b3c4` and
    /// `0x82b3dd` test the track's own words); a step track returns before the blend branch.
    #[test]
    fn a_linear_ribbon_track_blends_from_the_default_when_the_primary_slot_is_keyless() {
        let slots = vec![
            SeqSlot {
                index: 0,
                band: (0, 1000),
                looping: true,
            },
            SeqSlot {
                index: 1,
                band: (1001, 2001),
                looping: true,
            },
        ];
        let make = |interp: u16| M2Track {
            interp,
            gseq: 0xffff,
            ranges: vec![(0, 1), (2, 3)],
            keys: vec![(0, 10.0), (500, 10.0), (1001, 0.0), (1501, 0.0)],
        };
        let clock = TrackClock {
            seq: Some(1),
            time: 0.25,
            secondary_seq: Some(0),
            secondary_time: 0.25,
            blend: 0.25,
        };
        let mut linear = RibbonTrack::bake(&make(1), 0.0, &slots, &[], false);
        linear.per_slot[1] = None;
        assert!((linear.sample_at(clock, 0.0) - 2.5).abs() < 1e-6);
        let mut step = RibbonTrack::bake(&make(0), 0.0, &slots, &[], false);
        step.per_slot[1] = None;
        assert_eq!(
            step.sample_at(clock, 0.0),
            0.0,
            "step tracks keep the default without blending"
        );
    }

    /// Smite's impact slash is two ribbons keyed inside the band [3300, 4433]: height 0 to 0.167
    /// and back over 267 ms, alpha 1 to 0 by 467 ms.
    #[test]
    fn real_holy_smite_slash_ribbons_are_keyed_flares() {
        let data = crate::wow_data_or_skip!();
        let chain = crate::open_chain(&data).expect("open chain");
        let bytes = crate::read_m2(&chain, "Spells\\HolySmite_Low_Chest.m2")
            .expect("read HolySmite_Low_Chest.m2");
        let defs = parse_m2_ribbon_emitters(&bytes).expect("parse ribbons");
        assert_eq!(defs.len(), 2);
        let slot0 = |t: f32| TrackClock::primary(Some(0), t);
        for r in &defs {
            assert_eq!(
                r.height_above.sample_at(slot0(0.0), 0.0),
                0.0,
                "value[0] bake = no slash"
            );
            assert!((r.height_above.peak() - 0.167).abs() < 1e-3);
            assert!((r.height_above.sample_at(slot0(0.2), 0.0) - 0.167).abs() < 1e-3);
            assert_eq!(
                r.height_above.sample_at(slot0(0.4), 0.0),
                0.0,
                "collapsed by 267 ms"
            );
            assert_eq!(
                r.height_below.slot(0).map(|a| &a.keys),
                r.height_above.slot(0).map(|a| &a.keys),
                "symmetric slash"
            );
            assert_eq!(r.alpha.sample_at(slot0(0.0), 0.0), 1.0);
            assert!(r.alpha.sample_at(slot0(0.6), 0.0) < 1e-6);
            // Rebased: every key is inside the 1133 ms clip.
            assert!(r
                .height_above
                .slot(0)
                .expect("a loop")
                .keys
                .iter()
                .all(|&(t, _)| t <= 1.133));
            assert_eq!(r.color.sample_at(slot0(0.0), 0.0), [1.0; 3]);
            // Always on, its alpha doing the fade: no gate to darken it against Stand.
            assert_eq!(
                r.visible, None,
                "an always-on slash carries no visibility gate"
            );
        }
    }

    #[test]
    fn real_thrown_dagger_trail_is_lit_only_in_flight() {
        let data = crate::wow_data_or_skip!();
        let chain = crate::open_chain(&data).expect("open chain");
        let model = crate::read_m2(
            &chain,
            "Item\\ObjectComponents\\Weapon\\Thrown_1H_Dagger_A_01.m2",
        )
        .expect("read Thrown_1H_Dagger_A_01.m2");
        let defs = parse_m2_ribbon_emitters(&model).expect("parse ribbons");
        assert_eq!(defs.len(), 1, "the dagger authors one trail ribbon");
        let vis = defs[0]
            .visible
            .as_ref()
            .expect("the thrown dagger's trail IS visibility-gated");
        let slot = |anim: u16| model.sequences.iter().position(|s| s.id == anim);
        assert!(
            !vis.at_slot(slot(0), 0.0, 0.0),
            "Stand (worn in hand): dark"
        );
        assert!(vis.at_slot(slot(144), 0.0, 0.0), "InFlight (flying): lit");
        assert!(!vis.at_slot(slot(191), 0.0, 0.0), "Impact (landed): dark");
    }

    /// The twelve stock Mod2x trails (material blend 6, render flags 0x17): six on
    /// `ShadowWordDominate_Chest.m2`, six on `ShadowWordFumble_Head.m2`. The ribbon table
    /// (`0xa45570`) draws them as device blend 5.
    #[test]
    fn the_shadow_word_trails_are_mod2x() {
        let data = crate::wow_data_or_skip!();
        let chain = crate::open_chain(&data).expect("open chain");
        for path in [
            "SPELLS\\ShadowWordDominate_Chest.m2",
            "SPELLS\\ShadowWordFumble_Head.m2",
        ] {
            let model = crate::read_m2(&chain, path).unwrap_or_else(|e| panic!("{path}: {e:#}"));
            let defs = parse_m2_ribbon_emitters(&model).expect("parse ribbons");
            assert_eq!(defs.len(), 6, "{path}");
            for r in &defs {
                assert_eq!(r.blend_mode, Some(6), "{path}");
                assert_eq!(r.blend, ParticleBlend::Mod2x, "{path}");
                assert!(!r.fogged, "{path}: render flag 0x2");
            }
        }
    }

    /// The ribbon table's 5 and 6 are Mod and Mod2x; a byte past it stays `Opaque`.
    #[test]
    fn a_ribbon_material_blend_maps_through_the_ribbon_table() {
        for (mode, want) in [
            (0, ParticleBlend::Opaque),
            (1, ParticleBlend::AlphaKey),
            (2, ParticleBlend::Alpha),
            (3, ParticleBlend::Add),
            (4, ParticleBlend::Add),
            (5, ParticleBlend::Mod),
            (6, ParticleBlend::Mod2x),
            (7, ParticleBlend::Opaque),
        ] {
            assert_eq!(ribbon_blend(Some(mode)), want, "blend {mode}");
        }
        assert_eq!(ribbon_blend(None), ParticleBlend::Add);
    }

    /// `G_FrostTrap.m2`: four low ribbons light 534 ms into Spawn and stay lit through Closed;
    /// twelve upper ones are dark at rest and light 200 ms into `Custom0`, when the trap springs.
    #[test]
    fn real_frost_trap_upper_streamers_light_only_inside_the_trigger() {
        let data = crate::wow_data_or_skip!();
        let chain = crate::open_chain(&data).expect("open chain");
        let model =
            crate::read_m2(&chain, "World\\Goober\\G_FrostTrap.m2").expect("read G_FrostTrap.m2");
        let defs = parse_m2_ribbon_emitters(&model).expect("parse ribbons");
        assert_eq!(defs.len(), 16, "the frost trap authors sixteen trails");
        let slot = |anim: u16| model.sequences.iter().position(|s| s.id == anim);
        let (spawn, closed, open, trigger) = (slot(145), slot(147), slot(148), slot(153));

        // Ribbons 0..4: key 867 inside Spawn's 333..1067 band.
        for r in &defs[0..4] {
            let v = r.visible.as_ref().expect("the low swirl IS gated");
            assert!(!v.at_slot(spawn, 0.0, 0.0), "Spawn opens dark");
            assert!(v.at_slot(spawn, 0.6, 0.0), "…and lights 534 ms in");
            assert!(
                v.at_slot(closed, 0.0, 0.0),
                "Closed: lit — the placed trap's swirl"
            );
        }
        // Ribbons 4..16: key 4200 inside the trigger's 4000..5400 band.
        for r in &defs[4..16] {
            let v = r.visible.as_ref().expect("the upper streamers ARE gated");
            assert!(
                !v.at_slot(closed, 0.0, 0.0),
                "Closed: dark — no column on a placed trap"
            );
            assert!(!v.at_slot(open, 0.0, 0.0), "Open: dark");
            assert!(!v.at_slot(trigger, 0.0, 0.0), "the trigger OPENS dark");
            assert!(v.at_slot(trigger, 0.5, 0.0), "…and lights 200 ms in");
            assert!(
                !v.at_slot(trigger, 1.45, 0.0),
                "…then goes dark again at the band end"
            );
        }
    }
}
