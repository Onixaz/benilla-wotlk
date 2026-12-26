//! M2 render-batch assembly: one [`RenderSubmesh`] per skin batch, split across billboard bones so
//! each card turns about its own pivot.

use std::sync::Arc;

use anyhow::{Context, Result};
use benilla_m2::{M2Model, M2TextureType};

use crate::Chain;

use super::anim::parse_m2_animations;
use super::key_anim::SeqSlot;
use super::m2_combiner;
use super::mat_anim;
use super::tex_anim;
use super::{read_model, remap_submesh};
use super::{
    AlphaAnim, BatchSort, Billboard, BillboardKind, BoneScaleAnim, CharSkinSlot, Combiner,
    CombinerOp, CombinerShader, FogPolicy, ModelBlend, RenderSubmesh, ShadowCast, ShadowRule,
    StageUv,
};

fn parent_dir(path: &str) -> &str {
    match path.rfind(['\\', '/']) {
        Some(i) => &path[..i],
        None => "",
    }
}

/// A batch's `.blp`: `Monster1/2/3` come from the creature's skin variations
/// (`<model-dir>\<name>.blp`), else the embedded filename.
fn resolve_texture(
    tex: &benilla_m2::M2Texture,
    dir: &str,
    skins: &[Option<String>],
) -> (Option<String>, Option<u8>, Option<CharSkinSlot>, bool) {
    // Texture type 14 is the icon slot, `ReplaceIconTexture`'s target.
    let icon_slot = matches!(tex.texture_type, M2TextureType::Other(14));
    let embedded = {
        let f = tex.filename.string.to_string_lossy();
        (!f.is_empty()).then(|| f.into_owned())
    };
    let variation = |i: usize| {
        skins
            .get(i)
            .and_then(|o| o.clone())
            .map(|name| format!("{dir}\\{name}.blp"))
    };
    // Character slots with no embedded path, filled per player at spawn: type 1 the body atlas,
    // 2 the object skin (item or cape), 6 the hair texture, 8 the extra skin (tauren fur).
    let char_slot = match tex.texture_type {
        M2TextureType::Other(1) => Some(CharSkinSlot::Body),
        M2TextureType::Other(2) => Some(CharSkinSlot::Object),
        M2TextureType::Other(6) => Some(CharSkinSlot::Hair),
        M2TextureType::Other(8) => Some(CharSkinSlot::SkinExtra),
        _ => None,
    };
    // The skin slot is reported so a skin-less load can fill it at spawn.
    match tex.texture_type {
        M2TextureType::Monster1 => (variation(0).or(embedded), Some(0), None, false),
        M2TextureType::Monster2 => (variation(1).or(embedded), Some(1), None, false),
        M2TextureType::Monster3 => (variation(2).or(embedded), Some(2), None, false),
        _ => (embedded, None, char_slot, icon_slot),
    }
}

/// A visibility track's static value: `None` if time-varying, `1.0` for an empty track.
fn track_constant(track: &benilla_m2::M2ScalarTrack) -> Option<f32> {
    if track.keys.is_empty() {
        return Some(1.0);
    }
    track.constant()
}

/// Whether a batch's constant alpha factors (`None` where the track animates) hold
/// `colorAlpha · weight` under [`mat_anim::MIN_BATCH_ALPHA`] for good. One such factor culls even
/// beside an animated one, which the bake cannot hold (`FlameShock_Impact_Chest.m2`'s glows: weight 0, colour animated).
fn constant_invisible(color_alpha: Option<f32>, weight: Option<f32>) -> bool {
    match (color_alpha, weight) {
        (Some(c), Some(w)) => !mat_anim::batch_draws(c * w),
        (Some(f), None) | (None, Some(f)) => !mat_anim::batch_draws(f),
        (None, None) => false,
    }
}

/// A batch's part in the shadow maps, from its material's render flags, its layer and whether it is
/// projected. The caster gather (`0x834660`) drops a projected batch, a layer above 0 and flag
/// `0x40` (`0x834755`), and only then lets flag `0x80` past the blend test (`0x83475a`).
fn shadow_rule(flags: u16, layer: u16, projected: bool) -> ShadowRule {
    ShadowRule {
        cast: if projected || layer != 0 || flags & 0x40 != 0 {
            ShadowCast::Never
        } else if flags & 0x80 != 0 {
            ShadowCast::Always
        } else {
            ShadowCast::ByBlend
        },
        unshaded: flags & 0x100 != 0,
        ..ShadowRule::default()
    }
}

/// The 4 raw `u8` weights as `f32` summing to 1; a weightless vertex binds wholly to bone 0.
fn normalize_weights(w: [u8; 4]) -> [f32; 4] {
    let sum = w.iter().map(|&x| f32::from(x)).sum::<f32>();
    if sum <= 0.0 {
        return [1.0, 0.0, 0.0, 0.0];
    }
    [
        f32::from(w[0]) / sum,
        f32::from(w[1]) / sum,
        f32::from(w[2]) / sum,
        f32::from(w[3]) / sum,
    ]
}

/// Bone `bone_idx`'s scale track as a global-sequence [`BoneScaleAnim`]; `None` for a sequence
/// track or fewer than two keys.
fn parse_bone_scale_anim(model: &M2Model, bone_idx: usize) -> Option<BoneScaleAnim> {
    let track = &model.bones.get(bone_idx)?.scale;
    if track.gseq == 0xffff || track.keys.len() <= 1 {
        return None; // a sequence track, or static: nothing to animate
    }
    let duration_ms = *model
        .global_sequences
        .get(usize::from(track.gseq))
        .filter(|&&d| d > 0)?;
    Some(BoneScaleAnim {
        duration_ms,
        interp: track.interp != 0,
        keys: track.keys.clone(),
    })
}

/// Bone `bone_idx`'s translation track cut to one sequence's `band` as a loop (the questgiver bob:
/// anim 0 on load, 190 raised); `None` under two keys in the band.
fn parse_bone_seq_translation(
    model: &M2Model,
    bone_idx: usize,
    band: (u32, u32),
) -> Option<BoneScaleAnim> {
    let (start, end) = band;
    let duration_ms = end.checked_sub(start).filter(|d| *d > 0)?;
    let track = &model.bones.get(bone_idx)?.translation;
    if track.gseq != 0xffff {
        return None; // a global-sequence loop
    }
    // Every sequence's keys share one timeline: keep this band's, rebased to its start.
    let keys: Vec<(u32, [f32; 3])> = track
        .keys
        .iter()
        .filter(|&&(t, _)| t >= start && t <= end)
        .map(|&(t, v)| (t - start, v))
        .collect();
    if keys.len() <= 1 {
        return None; // static in this band
    }
    Some(BoneScaleAnim {
        duration_ms,
        interp: track.interp != 0,
        keys,
    })
}

/// Load an M2 from the chain as render submeshes; creatures use [`load_m2_mesh_skinned`].
pub fn load_m2_mesh(chain: &mut Chain, raw_path: &str) -> Result<Vec<RenderSubmesh>> {
    load_m2_mesh_skinned(chain, raw_path, &[])
}

/// [`load_m2_mesh`] with `Monster1/2/3` filled from `skins` (`CreatureDisplayInfo` variations).
pub fn load_m2_mesh_skinned(
    chain: &mut Chain,
    raw_path: &str,
    skins: &[Option<String>],
) -> Result<Vec<RenderSubmesh>> {
    let (path, model) = read_model(chain, raw_path)?;
    parse_m2_render_submeshes(&model, parent_dir(&path), skins)
        .with_context(|| format!("parsing M2 {path}"))
}

/// A sky model's render batches and its [`crate::SkyRig`], read once from the chain (`0x7f30c0`).
pub fn load_sky_model(
    chain: &mut Chain,
    raw_path: &str,
) -> Result<(Vec<RenderSubmesh>, crate::SkyRig)> {
    let (path, model) = read_model(chain, raw_path)?;
    let subs = parse_m2_render_submeshes(&model, parent_dir(&path), &[])
        .with_context(|| format!("parsing M2 {path}"))?;
    Ok((subs, crate::SkyRig::new(&model)))
}

/// The billboard bones the card split declines as not rigidly separable.
pub fn non_separable_billboard_bones(model: &M2Model) -> Vec<u16> {
    let skin = &model.skin;
    let separable = separable_billboard_bones(model, skin.triangles(), skin.indices());
    model
        .bones
        .iter()
        .enumerate()
        .filter(|(i, b)| b.is_billboard() && !separable.get(*i).copied().unwrap_or(false))
        .map(|(i, _)| i as u16)
        .collect()
}

/// Per bone: may the card split claim it? Yes for a non-billboard bone, and for a billboard bone
/// that (1) wholly owns every vertex it influences and (2) every triangle touching one, checked
/// over the whole skin, since a flap's seam ring can sit in another batch than its tip.
fn separable_billboard_bones(
    model: &benilla_m2::M2Model,
    tris: &[u16],
    lookup: &[u16],
) -> Vec<bool> {
    let mut separable = vec![true; model.bones.len()];
    let mut deny = |b: usize| {
        if let Some(s) = separable.get_mut(b) {
            *s = false;
        }
    };
    // (1) Any partial weight on a bone disqualifies it.
    for v in &model.vertices {
        for i in 0..4 {
            let w = v.bone_weights[i];
            if w != 0 && w != u8::MAX {
                deny(v.bone_indices[i] as usize);
            }
        }
    }
    // The bone a vertex is wholly on, if any.
    let sole_bone = |g: usize| -> Option<usize> {
        let v = model.vertices.get(g)?;
        (0..4)
            .find(|&i| v.bone_weights[i] == u8::MAX)
            .map(|i| v.bone_indices[i] as usize)
    };
    // (2) A triangle not wholly on one bone denies every bone it touches, hard straddles too.
    for t in tris.as_chunks::<3>().0 {
        let g: Vec<usize> = t
            .iter()
            .filter_map(|&i| lookup.get(i as usize).map(|&x| x as usize))
            .collect();
        let [a, b, c] = g[..] else { continue };
        let (sa, sb, sc) = (sole_bone(a), sole_bone(b), sole_bone(c));
        if sa.is_some() && sa == sb && sb == sc {
            continue; // wholly on one bone
        }
        for &v in &[a, b, c] {
            let Some(vert) = model.vertices.get(v) else {
                continue;
            };
            for i in 0..4 {
                if vert.bone_weights[i] != 0 {
                    deny(vert.bone_indices[i] as usize);
                }
            }
        }
    }
    separable
}

/// A parsed M2 as render submeshes; `dir` resolves texture paths, `skins` fill `Monster1/2/3`.
pub fn parse_m2_render_submeshes(
    model: &M2Model,
    dir: &str,
    skins: &[Option<String>],
) -> Result<Vec<RenderSubmesh>> {
    let skin = &model.skin;

    let vertex = |g: u32| {
        let v = &model.vertices[g as usize];
        (
            [v.position.x, v.position.y, v.position.z],
            [v.normal.x, v.normal.y, v.normal.z],
            [v.tex_coords.x, v.tex_coords.y],
            [1.0, 1.0, 1.0, 1.0], // M2 has no MOCV; cleared below so no ATTRIBUTE_COLOR is emitted
        )
    };
    // `triangles` index into `indices`, which index the global vertices.
    let lookup = skin.indices();
    let tris = skin.triangles();
    let global = |t_range: std::ops::Range<usize>| -> Vec<u32> {
        tris.get(t_range)
            .unwrap_or(&[])
            .iter()
            .filter_map(|&t| lookup.get(t as usize).copied())
            .map(u32::from)
            .filter(|&g| (g as usize) < model.vertices.len())
            .collect()
    };

    // A split card turns rigidly about its pivot, while the reference skins every vertex through
    // the palette, a billboard bone's camera-replaced matrix one more weight. The two agree only
    // for a rigidly separable bone; the rest stay whole, skinned on a rigged spawn
    // (the animate, `0x82f0f0`).
    let separable = separable_billboard_bones(model, tris, lookup);

    // Every sequence's (anim id, absolute band, loops). The loop flag is the baked loop's clock
    // (`KeyAnim::wrap`): a one-shot such as Death must not wrap back to its opening alpha.
    let seq_bands: Vec<(u16, (u32, u32), bool)> = model
        .sequences
        .iter()
        .map(|s| (s.id, (s.start, s.end), s.flags & 1 == 0))
        .collect();
    // File slot, band and clock; the slot indexes key ranges, so this keeps file order.
    let seq_slots: Vec<SeqSlot> = seq_bands
        .iter()
        .enumerate()
        .map(|(index, &(_, band, looping))| SeqSlot {
            index,
            band,
            looping,
        })
        .collect();
    // Slot 0: the one band the shared-material UV and tint registries key on.
    let seq0_slot = seq_slots.first().copied();

    let moves = model.bones.iter().any(|b| b.flags.bits() & 0x2f8 != 0);
    let sections = skin.submeshes();
    let effects = m2_combiner::batch_effects(model, skin.batches());
    let mut out = Vec::new();
    for ((batch, effect), batch_index) in skin.batches().iter().zip(&effects).zip(0u16..) {
        // A layer folded into its base's specialized shader is never drawn (`0x821e97`).
        if effect.parked {
            continue;
        }
        let Some(section) = sections.get(batch.skin_section_index as usize) else {
            continue;
        };
        let start = section.triangle_start as usize;
        let global_indices = global(start..start + section.triangle_count as usize);
        if global_indices.is_empty() {
            continue;
        }
        let tex_record = model
            .texture_index(batch.texture_combo_index as usize)
            .and_then(|ti| model.textures.get(ti as usize));
        // The record's address mode (`flags & 0x1/0x2`); repeat without a record.
        let (wrap_x, wrap_y) = tex_record.map_or((true, true), |t| (t.wrap_x, t.wrap_y));
        let (texture, skin_slot, char_slot, icon_slot) = tex_record
            .map(|t| resolve_texture(t, dir, skins))
            .unwrap_or((None, None, None, false));
        let material = model.materials.get(batch.material_index as usize);
        // A layered batch's transparent pick reads the material its layer count below its own
        // (`0x821f32`-`0x821f47`); a base blending above AlphaKey is transparent at every alpha
        // (`0x821f4c`-`0x821f68`).
        let base_material = if batch.material_layer == 0 {
            material
        } else {
            // 12340 subtracts unchecked (`0x821f3e`); a layer count above the index reads its own.
            batch
                .material_index
                .checked_sub(batch.material_layer)
                .and_then(|i| model.materials.get(i as usize))
                .or(material)
        };
        let always_transparent = base_material.is_some_and(|m| m.blend_mode.bits() > 1);
        // The one-stage modulate on the first UV set, and an opaque batch's `Combiners_Opaque`,
        // are the plain textured draw; any other effect rides a [`Combiner`].
        let plain = !effect.stage0_t2
            && match effect.shader {
                CombinerShader::One(CombinerOp::Mod) => true,
                CombinerShader::One(CombinerOp::Opaque) => {
                    material.is_none_or(|m| m.blend_mode.bits() == 0)
                }
                _ => false,
            };
        let combiner = (!plain).then(|| {
            let record = effect
                .texture2
                .and_then(|t| model.textures.get(usize::from(t)));
            // Stage 1's transform, `textureTransformCombos[combo + 1]` (`0x81f450`).
            let uv1 = (effect.shader.two_stages() && !effect.stage1_env)
                .then(|| batch.texture_transform_combo_index.checked_add(1))
                .flatten()
                .map(|combo| StageUv {
                    anim: tex_anim::bake_uv_anim(model, combo, seq0_slot).map(Arc::new),
                    seq: tex_anim::bake_uv_seqs(model, combo, &seq_slots)
                        .filter(|set| set.uniform().is_none())
                        .map(Arc::new),
                    rot_seq: tex_anim::bake_uv_rot_seqs(model, combo, &seq_slots).map(Arc::new),
                    scale_seq: tex_anim::bake_uv_scale_seqs(model, combo, &seq_slots).map(Arc::new),
                })
                .filter(|uv| {
                    uv.anim.is_some()
                        || uv.seq.is_some()
                        || uv.rot_seq.is_some()
                        || uv.scale_seq.is_some()
                });
            let (texture2, skin_slot2, _, _) = record
                .map(|t| resolve_texture(t, dir, skins))
                .unwrap_or((None, None, None, false));
            Combiner {
                shader: effect.shader,
                texture2,
                skin_slot2,
                wrap2: record.map_or((true, true), |t| (t.wrap_x, t.wrap_y)),
                stage0_t2: effect.stage0_t2,
                stage1_env: effect.stage1_env,
                uv1,
            }
        });
        let reads_t2 = combiner
            .as_ref()
            .is_some_and(|c| c.stage0_t2 || (c.shader.two_stages() && !c.stage1_env));
        let blend = match material.map(|m| m.blend_mode.bits()) {
            Some(0) | None => ModelBlend::Opaque,
            Some(1) => ModelBlend::AlphaTest,
            // Modes 5/6 multiply: 5 Mod is `DST_COLOR/ZERO`, 6 Mod2x `DST_COLOR/SRC_COLOR`, the
            // ARMORREFLECT sheen layers.
            Some(5) => ModelBlend::Mod,
            Some(6) => ModelBlend::Mod2x,
            Some(_) => ModelBlend::Blend,
        };
        // The mouse trace's every-mode skip (`0x81daf0`): a layer above 0 or batch flag 0x08.
        let hit_skip = batch.material_layer != 0 || batch.flags & 0x08 != 0;
        // The mouse trace's mode-1 batch filter (`0x81db2d`-`0x81db81`).
        let hit_test = !hit_skip
            && material.is_none_or(|m| m.blend_mode.bits() == 0 || m.flags.bits() & 0x20 != 0);
        // Blend modes 3 (NoAlphaAdd) and 4 (Add) add the batch's colour (glow cards, coronae).
        let additive = matches!(material.map(|m| m.blend_mode.bits()), Some(3) | Some(4));
        // Render flag 0x04: two-sided; without it the reference culls back faces.
        let two_sided = material.is_some_and(|m| m.flags.bits() & 0x04 != 0);
        // `texCoordSet (+0x12) → texture_unit_lookup (0x9c)` above 2 is a generated environment
        // coordinate, as the reference gates it; stage 0 only, one texture a batch.
        let env_map = model.stage_is_env_mapped(batch, 0);
        // Render flag 0x01, unlit: full texture brightness (lamp glass, glow cards).
        let emissive = material.is_some_and(|m| m.flags.bits() & 0x01 != 0);
        // Render flags 0x10 (no depth write) and 0x08 (no depth test): the reference keys depth
        // state on these bits, not on the blend mode.
        let no_depth_write = material.is_some_and(|m| m.flags.bits() & 0x10 != 0);
        let no_depth_test = material.is_some_and(|m| m.flags.bits() & 0x08 != 0);
        let shadow = shadow_rule(
            material.map_or(0, |m| m.flags.bits()),
            batch.material_layer,
            batch.flags & 4 != 0,
        );
        // Fog colour: off under render flag 0x02, else by blend mode from The mode table
        // `{1,1,1,2,2,3,4}`: modes 0/1/2 the scene colour, 3/4 black, 5 white, 6 grey.
        let fog_policy = match material {
            Some(m) if m.flags.bits() & 0x02 != 0 => FogPolicy::Off,
            Some(m) => match m.blend_mode.bits() {
                3 | 4 => FogPolicy::Black,
                5 => FogPolicy::White,
                6 => FogPolicy::Grey,
                _ => FogPolicy::Scene,
            },
            None => FogPolicy::Scene,
        };
        // Static cull: the reference skips any batch, opaque too, whose
        // `instanceAlpha · colorAlpha · transparencyWeight ≤ 0`; a constant-0 track is dropped here
        // (`OrgrimmarFloatingEmbers`' box), as instance alpha is 1 at build.
        let color_alpha = if (batch.color_index as usize) < model.color_alpha_tracks.len() {
            track_constant(&model.color_alpha_tracks[batch.color_index as usize])
        } else {
            Some(1.0) // colorIndex out of range (0xffff is none): no colour factor
        };
        let weight = if batch.texture_count != 0 {
            model
                .transparency_lookup
                .get(batch.weight_combo_index as usize)
                .and_then(|&t| model.transparency_tracks.get(t as usize))
                .map_or(Some(1.0), track_constant)
        } else {
            Some(1.0) // textureCount 0: no transparency factor
        };
        if constant_invisible(color_alpha, weight) {
            continue; // the reference never draws it
        }
        // What the static cull cannot fold away bakes to an `AlphaAnim`, one per sequence, as the
        // reference reads the playing sequence's key window each frame.
        let alpha_anim = {
            let color_track = model.color_alpha_tracks.get(batch.color_index as usize);
            let weight_track = (batch.texture_count != 0)
                .then(|| {
                    model
                        .transparency_lookup
                        .get(batch.weight_combo_index as usize)
                        .and_then(|&t| model.transparency_tracks.get(t as usize))
                })
                .flatten();
            let per_seq = seq_slots
                .iter()
                .map(|&slot| mat_anim::AlphaSeq {
                    color: color_track.and_then(|t| {
                        mat_anim::bake_scalar_anim(t, &model.global_sequences, Some(slot))
                    }),
                    weight: weight_track.and_then(|t| {
                        mat_anim::bake_scalar_anim(t, &model.global_sequences, Some(slot))
                    }),
                })
                .collect();
            // An appearance's composite sheet has one material for all its batches, so its batches
            // keep a constant in the tag.
            let composite = matches!(
                char_slot,
                Some(CharSkinSlot::Body | CharSkinSlot::Hair | CharSkinSlot::SkinExtra)
            );
            AlphaAnim::new(per_seq).map(|a| if composite { a } else { a.in_material() })
        };
        // The UV loop: batch combo → `texAnimLookup` → translation track, on the same clocks.
        let uv_anim = tex_anim::bake_uv_anim(model, batch.texture_transform_combo_index, seq0_slot);
        // Per sequence only when the slots disagree: the shared registry cannot key on one.
        let uv_seq = tex_anim::bake_uv_seqs(model, batch.texture_transform_combo_index, &seq_slots)
            .filter(|set| set.uniform().is_none());
        // Rotation and scaling per slot, for lanes owning a material per instance (UI model tiles).
        let uv_rot_seq =
            tex_anim::bake_uv_rot_seqs(model, batch.texture_transform_combo_index, &seq_slots);
        let uv_scale_seq =
            tex_anim::bake_uv_scale_seqs(model, batch.texture_transform_combo_index, &seq_slots);
        // The M2Color tint of a track with more than one colour, in time or between sequences: it
        // bakes slot 0's loop or constant, replacing the vertex tint.
        let rgb_track = model.color_rgb_tracks.get(batch.color_index as usize);
        let rgb_anim =
            rgb_track.and_then(|t| mat_anim::bake_rgb_anim(t, &model.global_sequences, seq0_slot));
        let rgb_seq = rgb_track
            .and_then(|t| mat_anim::bake_rgb_seqs(t, &model.global_sequences, &seq_slots))
            .filter(|set| set.uniform().is_none());
        // The reference turns each billboard bone to the camera about its own pivot, and a batch
        // can hold cards on several bones (a candelabra's glows): one submesh per billboard bone.
        let make_billboard = |bone_idx: usize| -> Option<Billboard> {
            let bone = model.bones.get(bone_idx)?;
            Some(Billboard {
                pivot: [bone.pivot.x, bone.pivot.y, bone.pivot.z],
                bone: bone_idx as u16,
                kind: BillboardKind::from_bone_flags(bone.flags.bits())?,
                // The glow-card pulse: the bone's global-sequence scale track.
                scale_anim: parse_bone_scale_anim(model, bone_idx),
                // Per-sequence translation loops (the questgiver bob: anim 0 low, 190 raised).
                seq_translations: seq_bands
                    .iter()
                    .filter_map(|&(id, band, _)| {
                        Some((id, parse_bone_seq_translation(model, bone_idx, band)?))
                    })
                    .collect(),
            })
        };
        // A vertex's primary bone if a separable billboard bone; `None` is the ordinary group.
        let primary_billboard_bone = |g: u32| -> Option<usize> {
            let b = model.vertices.get(g as usize)?.bone_indices[0] as usize;
            (model.bones.get(b).is_some_and(|bone| bone.is_billboard())
                && separable.get(b).copied().unwrap_or(false))
            .then_some(b)
        };
        let mut groups: Vec<(Option<usize>, Vec<u32>)> = Vec::new();
        for tri in global_indices.as_chunks::<3>().0 {
            let key = primary_billboard_bone(tri[0]);
            if let Some(pos) = groups.iter().position(|(k, _)| *k == key) {
                groups[pos].1.extend_from_slice(tri);
            } else {
                groups.push((key, tri.to_vec()));
            }
        }
        // M2Color (header `0x54`, by `texUnit.colorIndex`), which the reference multiplies into the
        // vertex colour: a constant bakes in here, RGB only, as its alpha is already in the cull
        // and `alpha_anim`. It is all the warmth of a glow on a neutral texture (the Orgrimmar
        // bonfire's `GenericGlow_Alpha_128`).
        let color_tint: Option<[f32; 4]> = match &rgb_anim {
            Some(_) => None,
            // Mod and Mod2x discard the M2Color RGB (zero the tint·M2Color term), so their vertex
            // colours stay untinted.
            None if matches!(blend, ModelBlend::Mod | ModelBlend::Mod2x) => None,
            None => model
                .color_rgb_tracks
                .get(batch.color_index as usize)
                .and_then(|t| t.keys.first())
                .map(|&(_, rgb)| [rgb[0], rgb[1], rgb[2], 1.0]),
        };
        for (bone, idx) in groups {
            let (mut sub, globals) = remap_submesh(
                idx.into_iter(),
                vertex,
                texture.clone(),
                blend,
                two_sided,
                false, // M2 has no interior/exterior group concept
                emissive,
            );
            sub.billboard = bone.and_then(make_billboard);
            // Geometry on a billboard bone the split refused, by the same `separable` table.
            sub.welded_billboard = globals.iter().any(|&g| {
                let v = &model.vertices[g as usize];
                (0..4).any(|i| {
                    let b = v.bone_indices[i] as usize;
                    v.bone_weights[i] != 0
                        && model.bones.get(b).is_some_and(|bone| bone.is_billboard())
                        && !separable.get(b).copied().unwrap_or(false)
                })
            });
            sub.env_map = env_map;
            sub.additive = additive;
            sub.no_depth_write = no_depth_write;
            sub.no_depth_test = no_depth_test;
            sub.fog_policy = fog_policy;
            sub.skin_slot = skin_slot;
            sub.geoset_id = section.id;
            sub.section = Some(batch.skin_section_index);
            sub.wrap_x = wrap_x;
            sub.wrap_y = wrap_y;
            sub.char_slot = char_slot;
            sub.icon_slot = icon_slot;
            sub.joints = globals
                .iter()
                .map(|&g| {
                    let bi = model.vertices[g as usize].bone_indices;
                    [
                        u16::from(bi[0]),
                        u16::from(bi[1]),
                        u16::from(bi[2]),
                        u16::from(bi[3]),
                    ]
                })
                .collect();
            sub.weights = globals
                .iter()
                .map(|&g| normalize_weights(model.vertices[g as usize].bone_weights))
                .collect();

            // No tint leaves the vec empty, so the renderer emits no `ATTRIBUTE_COLOR`.
            match color_tint {
                Some(c) => sub.vertex_colors = vec![c; sub.positions.len()],
                None => sub.vertex_colors.clear(),
            }
            sub.alpha_anim = alpha_anim.clone();
            sub.uv_anim = uv_anim.clone();
            sub.uv_seq = uv_seq.clone();
            sub.uv_rot_seq = uv_rot_seq.clone();
            sub.uv_scale_seq = uv_scale_seq.clone();
            sub.rgb_anim = rgb_anim.clone();
            sub.rgb_seq = rgb_seq.clone();
            sub.combiner = combiner.clone();
            sub.shadow = ShadowRule {
                moves,
                radius: model.header.bounding_sphere_radius,
                ..shadow
            };
            sub.hit_test = hit_test;
            sub.hit_skip = hit_skip;
            sub.always_transparent = always_transparent;
            sub.sort = Some(BatchSort {
                model_depth: model.global_flags & 0x10 != 0,
                priority_plane: batch.priority_plane(),
                center: section.sort_center,
                billboard_pivot: spherical_pivot(model, section.center_bone),
                radius: section.sort_radius,
                push: match batch.flags & 3 {
                    0 => 0,
                    f if f & 1 != 0 => 1,
                    _ => 2,
                },
                material_layer: batch.material_layer,
                index: batch_index,
                over_solid: !always_transparent,
                projected: batch.flags & 4 != 0,
            });
            if reads_t2 {
                sub.uvs2 = globals
                    .iter()
                    .map(|&g| {
                        let v = &model.vertices[g as usize];
                        let t = if effect.stage1_t1 {
                            &v.tex_coords
                        } else {
                            &v.tex_coords2
                        };
                        [t.x, t.y]
                    })
                    .collect();
            }
            out.push(sub);
        }
    }
    // The invisible `SpellObject_InvisibleTrap` placeholder, which the reference draws at alpha ≈0
    // (8.5e-05 in a trace) from an untraced source; this drops its geometry instead.
    if is_white1_placeholder(
        model.header.bounding_box_min,
        model.header.bounding_box_max,
        &out,
    ) {
        out.clear();
    }
    Ok(out)
}

/// A flat render box whose every batch is opaque `WHITE1.BLP`: no GameObject model but the
/// placeholder matches, and textured flat decals stay.
fn is_white1_placeholder(bbox_min: [f32; 3], bbox_max: [f32; 3], subs: &[RenderSubmesh]) -> bool {
    if subs.is_empty() {
        return false;
    }
    let degenerate = (0..3).any(|k| (bbox_max[k] - bbox_min[k]).abs() < 1e-3);
    degenerate
        && subs.iter().all(|s| {
            matches!(s.blend, ModelBlend::Opaque)
                && !s.additive
                && s.texture
                    .as_deref()
                    .is_some_and(|t| t.to_ascii_lowercase().ends_with("white1.blp"))
        })
}

/// A bone's pivot where the bone is a spherical billboard (`0x08`), else `None`.
fn spherical_pivot(model: &M2Model, bone: u16) -> Option<[f32; 3]> {
    let b = model.bones.get(usize::from(bone))?;
    (BillboardKind::from_bone_flags(b.flags.bits()) == Some(BillboardKind::Spherical))
        .then_some([b.pivot.x, b.pivot.y, b.pivot.z])
}

/// How far a model's transparent batches sort from its origin, yards: the reference draws a
/// model's emitters after its batches, which one sorted list gets by biasing past them. A batch
/// sorts at its bind-pose box centre, not [`super::M2Bounds::vert_max_from_origin`].
pub fn m2_owner_reach(subs: &[RenderSubmesh]) -> f32 {
    subs.iter()
        .filter(|s| {
            s.additive
                || matches!(
                    s.blend,
                    ModelBlend::Blend | ModelBlend::Mod | ModelBlend::Mod2x
                )
        })
        .filter(|s| !s.positions.is_empty())
        .map(|s| {
            let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
            for p in &s.positions {
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
            // A length, so the same in WoW and Bevy axes (a signed axis permutation apart).
            let c: [f32; 3] = std::array::from_fn(|k| 0.5 * (lo[k] + hi[k]));
            (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt()
        })
        .fold(0.0f32, f32::max)
}

/// The `Transparent3d` depth bias sorting an effect after its owner's transparent batches and no
/// further: the next whole yard above the reach, since Bevy keys pipelines on `depth_bias as i32`
/// and a batch centred at the reach must not tie.
pub fn owner_last_rung(reach_world: f32) -> f32 {
    // Deviation: owners past the ceiling (Maraudon's waterfalls, the glue screens) keep the
    // interleave with their emitters, because a bias past a 200-yard owner would jump every
    // transparent surface in the zone.
    const MAX_RUNG: f32 = 32.0;
    (reach_world.max(0.0).floor() + 1.0).min(MAX_RUNG)
}

/// The rungs a mesh-shard material may carry, a pipeline-key axis through `depth_bias`: a closed
/// set `pipe_warm` compiles behind the loading cover. Most spell-kit owners fit the first.
pub const OWNER_RUNG_BUCKETS: [f32; 3] = [4.0, 12.0, 32.0];

/// Snap a rung up to its bucket, the last one past the end, so the key space stays closed.
pub fn owner_last_rung_bucket(rung: f32) -> f32 {
    for b in OWNER_RUNG_BUCKETS {
        if rung <= b {
            return b;
        }
    }
    OWNER_RUNG_BUCKETS[OWNER_RUNG_BUCKETS.len() - 1]
}

/// The textures sequence `anim_id` shows, in batch order: a model can hold alternative arts whose
/// M2Color alpha steps to 1 only in their own band (`Rotating-MinimapArrow`). Each track holds its
/// last key at or before the band, searched in the sequence's key window as the reference does.
pub fn m2_sequence_visible_textures(model: &M2Model, anim_id: u16) -> Option<Vec<String>> {
    let skin = &model.skin;
    let seq = parse_m2_animations(model)
        .into_iter()
        .find(|a| a.anim_id == anim_id)?;

    // An empty window (`lo >= hi`) gives `keys[lo]`, as the reference's key search does.
    let at_band_start = |track: &benilla_m2::M2ScalarTrack| -> f32 {
        let (lo, hi) = track
            .ranges
            .get(seq.seq_index)
            .copied()
            .unwrap_or((0, track.keys.len().saturating_sub(1) as u32));
        let (lo, hi) = (
            lo as usize,
            (hi as usize).min(track.keys.len().saturating_sub(1)),
        );
        let window = track.keys.get(lo..=hi).unwrap_or(&[]);
        window
            .iter()
            .take_while(|(ts, _)| *ts <= seq.start_ms)
            .last()
            .or(window.first())
            .map_or(1.0, |&(_, v)| v)
    };

    let mut shown = Vec::new();
    for b in skin.batches() {
        let alpha = model
            .color_alpha_tracks
            .get(b.color_index as usize)
            .map_or(1.0, at_band_start);
        let weight = model
            .transparency_lookup
            .get(b.weight_combo_index as usize)
            .and_then(|&t| model.transparency_tracks.get(t as usize))
            .map_or(1.0, at_band_start);
        if alpha <= 0.0 || weight <= 0.0 {
            continue;
        }
        let Some(tex) = model
            .texture_index(b.texture_combo_index as usize)
            .and_then(|t| model.textures.get(t as usize))
        else {
            continue;
        };
        shown.push(tex.filename.string.to_string_lossy().to_string());
    }
    Some(shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bucket never sorts under the exact rung, which its sibling quad cloud keeps.
    #[test]
    fn owner_rung_buckets_cover_every_reachable_rung() {
        let max = OWNER_RUNG_BUCKETS[OWNER_RUNG_BUCKETS.len() - 1];
        assert_eq!(owner_last_rung(f32::MAX), max, "one shared ceiling");
        let mut prev = 0.0f32;
        for r in 1..=32 {
            let b = owner_last_rung_bucket(r as f32);
            assert!(b >= r as f32, "bucket({r}) sorts under the exact rung");
            assert!(b >= prev, "bucket must be monotonic");
            assert!(
                OWNER_RUNG_BUCKETS.contains(&b),
                "bucket({r}) not in the set"
            );
            prev = b;
        }
        // The snap-up scan relies on the set ascending.
        assert!(OWNER_RUNG_BUCKETS.windows(2).all(|w| w[0] < w[1]));
    }

    /// A constant factor at or below 0 culls alone; two animated factors never cull statically.
    #[test]
    fn one_constant_zero_factor_culls_the_batch() {
        assert!(constant_invisible(Some(1.0), Some(0.0)));
        assert!(
            constant_invisible(None, Some(0.0)),
            "weight 0 beside a colour fade"
        );
        assert!(
            constant_invisible(Some(0.0), None),
            "colour 0 beside a weight loop"
        );
        assert!(!constant_invisible(None, None));
        assert!(!constant_invisible(Some(0.5), None));
        assert!(!constant_invisible(None, Some(1.0)));
    }

    /// The cull is at 0.0001 (`0x9e8cd0`), itself drawn: a constant of 3/32767 is under it.
    #[test]
    fn a_batch_culls_under_a_ten_thousandth() {
        for (alpha, drawn) in [
            (0.0, false),
            (3.0 / 32767.0, false),
            (0.0001, true),
            (4.0 / 32767.0, true),
            (1.0, true),
        ] {
            assert_eq!(mat_anim::batch_draws(alpha), drawn, "{alpha}");
            assert_eq!(constant_invisible(Some(alpha), Some(1.0)), !drawn);
            assert_eq!(constant_invisible(Some(alpha), None), !drawn);
        }
        assert!(constant_invisible(Some(0.005), Some(0.005)), "the product");
    }

    /// `FlameShock_Impact_Chest.m2` keeps its six `YELLOW_GLOW3` glow cards (up to 4.15 yd) on
    /// transparency weight 2, a constant 0, beside an animated colour alpha: never drawn. Its star
    /// cards hold colour alpha 1 (step keys) until 1.034 s, then cull.
    #[test]
    fn flame_shock_impact_never_draws_its_zero_weight_glows() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let subs = load_m2_mesh(&mut chain, "Spells\\FlameShock_Impact_Chest.m2")
            .expect("parse FlameShock_Impact_Chest");
        let tex = |s: &RenderSubmesh| s.texture.as_deref().unwrap_or("").to_ascii_uppercase();
        assert!(
            !subs.iter().any(|s| tex(s).ends_with("YELLOW_GLOW3.BLP")),
            "a weight-0 batch is culled whatever its colour does"
        );
        let stars: Vec<_> = subs
            .iter()
            .filter(|s| s.billboard.is_some() && tex(s).contains("STAR"))
            .collect();
        assert_eq!(stars.len(), 3, "the three star cards on bones 32-34 remain");
        for s in stars {
            let a = s
                .alpha_anim
                .as_ref()
                .expect("the stars' colour alpha animates");
            assert_eq!(a.sample(Some(0), 0.36, 0.0), 1.0, "a step key holds 1");
            assert_eq!(a.sample(Some(0), 1.04, 0.0), 0.0, "and drops at 1.034 s");
        }
    }

    /// `TaurenMale.m2`'s type-8 fur, opaque core and alpha-cut two-sided fringe alike, surfaces as
    /// [`CharSkinSlot::SkinExtra`]; unmapped, it draws flat white.
    #[test]
    fn tauren_fur_batches_carry_the_skin_extra_slot() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let subs = load_m2_mesh(&mut chain, "Character\\Tauren\\Male\\TaurenMale.m2")
            .expect("parse TaurenMale");
        let extra: Vec<_> = subs
            .iter()
            .filter(|s| s.char_slot == Some(CharSkinSlot::SkinExtra))
            .collect();
        assert!(
            extra.len() > 20,
            "the tauren fur is many batches, got {}",
            extra.len()
        );
        assert!(
            extra.iter().all(|s| s.texture.is_none()),
            "type 8 has no embedded path — the spawn site fills it"
        );
        assert!(
            extra
                .iter()
                .any(|s| matches!(s.blend, ModelBlend::Opaque) && !s.two_sided),
            "the opaque single-sided fur core flavor exists"
        );
        assert!(
            extra
                .iter()
                .any(|s| matches!(s.blend, ModelBlend::AlphaTest) && s.two_sided),
            "the alpha-cut two-sided fringe flavor exists"
        );
    }

    /// `Axe_2H_Horde_C_01.m2`'s ARMORREFLECT layer is material `{flags 0x10, blendMode 6}`.
    #[test]
    #[ignore = "reads 1.12.1 data; port to the 3.3.5a install (#51)"]
    fn whirlwind_axe_reflect_layer_is_mod2x() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let subs = load_m2_mesh(
            &mut chain,
            "Item\\ObjectComponents\\Weapon\\Axe_2H_Horde_C_01.m2",
        )
        .expect("parse Axe_2H_Horde_C_01");
        assert_eq!(subs.len(), 3, "handle + blade + reflect layer");
        let object: Vec<_> = subs
            .iter()
            .filter(|s| s.char_slot == Some(CharSkinSlot::Object))
            .collect();
        assert_eq!(
            object.len(),
            2,
            "handle + blade bind the item's Object skin"
        );
        let reflect = subs
            .iter()
            .find(|s| {
                s.texture
                    .as_deref()
                    .is_some_and(|t| t.to_ascii_uppercase().contains("ARMORREFLECT"))
            })
            .expect("the ARMORREFLECT layer exists");
        assert_eq!(reflect.blend, ModelBlend::Mod2x);
        assert!(!reflect.additive, "Mod2x is a multiply, not an add");
        assert!(reflect.no_depth_write, "render flag 0x10");
    }

    /// `LShoulder_Plate_PVPAlliance_A_01.m2`'s spikes ride billboard bones through 50/50 seam rings
    /// that sit in the body's batch, so only a model-wide test sees the weld.
    #[test]
    fn a_welded_billboard_spike_is_never_split_into_a_card() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let path = "Item\\ObjectComponents\\Shoulder\\LShoulder_Plate_PVPAlliance_A_01.m2";
        let subs = load_m2_mesh(&mut chain, path).expect("parse LShoulder_Plate_PVPAlliance_A_01");
        assert_eq!(subs.len(), 1, "body + both spikes stay one welded batch");
        assert!(
            subs[0].billboard.is_none(),
            "a welded bone is never claimed by the card split"
        );
        assert_eq!(subs[0].positions.len(), 152, "every vertex is present");
        // The seam is present, or a build that dropped the spikes would pass.
        let seam = subs[0]
            .weights
            .iter()
            .filter(|w| w.iter().any(|&x| x > 0.0 && x < 0.999))
            .count();
        assert_eq!(
            seam, 16,
            "the two 8-vertex 50/50 seam rings are in the mesh"
        );
        assert!(
            subs[0].welded_billboard,
            "the welded batch announces itself to the render lanes"
        );
        let bytes = crate::read_m2(&chain, path).expect("read the m2");
        assert_eq!(non_separable_billboard_bones(&bytes), vec![1, 2]);
    }

    /// `Sword_2H_PVPAlliance_A_01.m2`'s hilt glows are 4-vertex quads wholly on their own bones.
    #[test]
    fn a_detached_glow_card_is_still_split_out() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let path = "Item\\ObjectComponents\\Weapon\\Sword_2H_PVPAlliance_A_01.m2";
        let subs = load_m2_mesh(&mut chain, path).expect("parse Sword_2H_PVPAlliance_A_01");
        let cards: Vec<_> = subs.iter().filter(|s| s.billboard.is_some()).collect();
        assert_eq!(cards.len(), 2, "both hilt glows stay cards");
        assert!(
            cards.iter().all(|c| c.positions.len() == 4),
            "each is its own 4-vertex quad"
        );
        assert!(
            subs.iter().all(|s| !s.welded_billboard),
            "…so no batch of it asks a lane to skin anything"
        );
        let bytes = crate::read_m2(&chain, path).expect("read the m2");
        assert!(
            non_separable_billboard_bones(&bytes).is_empty(),
            "nothing on this model is welded"
        );
    }

    /// The questgiver `?` bobs z 0.000 → −0.089 in anim 0 and +0.517 → +0.427 in anim 190, the
    /// raised bob the client arms under an overhead name.
    #[test]
    fn questionmark_marker_batch_carries_both_bob_loops() {
        let data = crate::wow_data_or_skip!();
        let mut chain = crate::open_chain(&data).expect("open chain");
        let subs = load_m2_mesh(&mut chain, "Interface\\Buttons\\TalkToMeQuestionMark.mdx")
            .expect("parse TalkToMeQuestionMark");
        let bb = subs
            .iter()
            .find_map(|s| s.billboard.as_ref())
            .expect("the ? marker rides a billboard bone");
        assert!(matches!(bb.kind, BillboardKind::LockZ));
        let bob = |id: u16| {
            bb.seq_translations
                .iter()
                .find(|(a, _)| *a == id)
                .map(|(_, l)| l)
        };
        let low = bob(0).expect("the load-arm loop bakes");
        assert_eq!(low.duration_ms, 1533, "the first sequence's band");
        assert!(low.keys.len() >= 2, "a moving track: {:?}", low.keys);
        let (a, b) = (low.sample(0), low.sample(low.duration_ms / 2));
        assert_ne!(a, b, "the sampled offset varies across the loop");
        assert!(
            low.keys.iter().all(|(_, v)| v[2] <= 0.0),
            "anim 0 bobs at/below the attach point: {:?}",
            low.keys
        );
        let raised = bob(190).expect("the raised loop bakes");
        assert_eq!(raised.duration_ms, 1533, "same period as the low bob");
        assert!(
            raised.keys.iter().all(|(_, v)| v[2] > 0.4),
            "anim 190 is the authored raised bob: {:?}",
            raised.keys
        );
    }

    /// The caster gather's order: a projected batch, a layer above 0 and flag `0x40` cast nothing,
    /// even beside flag `0x80`; flag `0x100` is the receive's alone.
    #[test]
    fn a_batchs_flags_say_whether_it_casts() {
        for (flags, layer, projected, cast) in [
            (0x000, 0, false, ShadowCast::ByBlend),
            (0x040, 0, false, ShadowCast::Never),
            (0x080, 0, false, ShadowCast::Always),
            (0x0c0, 0, false, ShadowCast::Never),
            (0x080, 1, false, ShadowCast::Never),
            (0x000, 1, false, ShadowCast::Never),
            (0x080, 0, true, ShadowCast::Never),
            (0x100, 0, false, ShadowCast::ByBlend),
        ] {
            let rule = shadow_rule(flags, layer, projected);
            assert_eq!(rule.cast, cast, "{flags:#x} {layer} {projected}");
            assert_eq!(rule.unshaded, flags & 0x100 != 0);
        }
    }
}
