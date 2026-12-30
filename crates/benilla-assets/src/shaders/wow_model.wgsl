// The model pass for M2, WMO and ground-clutter meshes, lit and fogged in gamma space:
//   color = clamp01(ambient + diffuse·I·clamp01(N·L) + points) × tex × tint
//   fog:          color = mix(fog_color, color, fog_factor); out = color, raw gamma
// Every lit M2 vertex program writes this one sum (`Shaders\Vertex\arbvp1\Diffuse_T1.bls` and its
// siblings: c10 the diffuse, c11 the ambient, c12 the direction the one direct light travels,
// c17-c27 the points). Clutter and WMO are the FFP light (GL_LIGHTING, GL_LIGHT0,
// GL_COLOR_MATERIAL); clutter's normal is the terrain normal under the tuft, which the reference
// writes onto the clutter vertex.
// Not built: a specular term (the M2 per-material shininess is only inferred) and the WMO
// per-group authored colour.

#import bevy_pbr::{
    mesh_view_bindings::view,
    mesh_functions,
}
#import benilla_assets::wow_shadow

// bevy_pbr 0.18.1's `forward_io::FragmentOutput`. No depth output: a fragment depth write costs
// the pipeline early-Z, so the sky lane pins its depth in the vertex stage.
struct WowFragOut {
    @location(0) color: vec4<f32>,
}

// Per-material uniforms at binding 100, in `WowModelExt`'s field order (materials.rs).
//   clutter_fade: x = plateau-end view depth (yd, 0.75·far), y = ramp-zero view depth (the ~70 yd
//     detail-doodad horizon), z = the batch marker bits, w = clutter; off clutter, x and y are the
//     waterline word of a batch with no rig slot, its near side and height, or 0
//   model_flags: x = WMO, y = fade blend twin, z = interior (a WMO interior group, or an interior
//     M2 lit by its light probe), w = unlit fullbright (M2 UNLIT 0x01 or Mod/Mod2x, or WMO UNLIT on
//     an exterior-group batch; the interior drawer ignores it)
struct ModelParams {
    clutter_fade: vec4<f32>,
    model_flags: vec4<f32>,
    // x = the terrain-shade selector (see the doodad sun), y = the WMO batch order, zw = the
    // UV-scroll seed.
    sun_scale: vec4<f32>,
    // xyz = the animated M2Color tint (identity when static); w = the WMO interior batch class:
    // 0 exterior law, 1 INT, 2 TRANS.
    tint: vec4<f32>,
    // WMO glass, 0 on M2: xyz = the MOMT SIDN (0x10) emissive (gamma /255), w = MOMT WINDOW (0x20).
    sidn: vec4<f32>,
    // Rows of `wow_light.matanim`, 0 = identity: x = UV scroll, y = tint, z = texture-transform
    // affine, w = the UI tile's cell clip.
    anim_slots: vec4<f32>,
    // A WMO batch under its root's MOHD 0x2 (the unified law): xyz = the MOHD ambient (gamma /255),
    // w = 1. Zero elsewhere.
    wmo_unified: vec4<f32>,
    // An M2 batch's pixel combiner (`wow_combine`): x = its shader code + 1, 0 for the one-stage
    // modulate; y = bit 0 stage 1 on the sphere map, bit 1 stage 0 on the second UV set; z = 1 less
    // the batch's constant alpha.
    combiner: vec4<f32>,
    // The combiner's stage-1 texture transform: xy = its offset at t = 0, z/w = its UV-scroll and
    // affine rows of `wow_light.matanim`, 0 = identity.
    stage1: vec4<f32>,
    // Linear base_color RGBA (`StandardMaterial::base_color.to_linear()`).
    base_color: vec4<f32>,
    // x = alpha-mask cutoff (>= 0.0 for AlphaMode::Mask, -1.0 otherwise),
    // y = 1.0 when stage-0 texture is bound, else 0.0.
    alpha_params: vec4<f32>,
};
@group(#{MATERIAL_BIND_GROUP}) @binding(0) var<uniform> m: ModelParams;
// Stage-0 base colour texture (fallback white where none).
@group(#{MATERIAL_BIND_GROUP}) @binding(1) var wow_base_texture: texture_2d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(2) var wow_base_sampler: sampler;
// The combiner's stage-1 texture (white where none).
@group(#{MATERIAL_BIND_GROUP}) @binding(3) var wow_texture2: texture_2d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(4) var wow_sampler2: sampler;

// The shared light buffer (`lighting::global_light`, rows as packed there), updated once per
// frame; terrain.wgsl mirrors the prefix, so a tree and the ground under it fog alike.
struct WowLight {
    light_ambient: vec4<f32>, // rgb ambient; w = the character ambient, a unit's ambient factor
    light_diffuse: vec4<f32>, // rgb sun diffuse; w = clamp-light flag (>0.5 ⇒ saturate)
    light_sun: vec4<f32>,     // xyz sun travel dir (to-light = −xyz); w = directional enable
    light_spec: vec4<f32>,    // terrain's specular (w = its shininess); unread here
    fog_color: vec4<f32>,     // rgb row-7 fog (gamma); w = enable (>0.5)
    fog_params: vec4<f32>,    // x = start, y = end, z = shadow cutoff, w = farclip wall
    _unused: array<vec4<f32>, 6>, // rows 6-11
    shadow_mode: vec4<f32>,       // row 12: w = shadow mode 5
    _water: array<vec4<f32>, 4>, // rows 13-16: the liquid swatches, unread here
    // x = the SIDN night fraction (1 overnight, 0 by day).
    grade: vec4<f32>,
    // Rows 18-19: the interior fog, the 4 s camera-in-WMO MFOG crossfade (the scene fog outdoors).
    wmo_fog_color: vec4<f32>,    // rgb interior fog (gamma); w = enable (mirrors fog_color.w)
    wmo_fog_params: vec4<f32>,   // x = start yd, y = end yd; zw unused
    // Row 20 `.x` = the point-light count, then per light `[pos.xyz, range]`, `[rgb, 0]`. Here, not
    // in Bevy's clusterables, which the view layout gives the fragment stage only.
    point_count: vec4<f32>,
    points: array<vec4<f32>, 512>,
    // The light probes, 3 rows per slot (`MAX_PROP_PROBES` = 8192 slots): the ambient, its w 1 on a
    // body outdoors; the direct colour; and the unit vector toward the light. Only this shader
    // declares this tail; the other shaders bind the same buffer by its prefix.
    prop_probes: array<vec4<f32>, 24576>,
    // The WMO groups' lamps (`lighting::group_lamps`), 8 rows per slot (`MAX_LAMP_SLOTS` = 8192): per
    // lamp `[pos.xyz, count on the first]`, `[rgb, 0]`.
    wmo_lamps: array<vec4<f32>, 65536>,
    // Per rig slot (sizes mirrored in rig_palette.rs): the base bone index into `palettes` and the
    // body's bone count (`wow_rig_row`); 3 rows a bone, `rig_from_joint × inverse_bindpose` from
    // the rig's own origin.
    rig_table: array<u32, 2048>,
    // Per rig slot: the M2 body tint (`model+0x184/188/18c`) packed `0xFFRRGGBB` like the
    // reference's node value (`param | 0xff000000`); 0 is identity.
    rig_tint: array<u32, 2048>,
    // Per rig slot: the world origin its palette rows are measured from.
    rig_origin: array<vec4<f32>, 2048>,
    // The mat-anim rows (size mirrored in mat_anim_table.rs), row 0 zero: a UV-scroll delta (xy),
    // a tint delta (xyz), a texture-transform affine `[cos − 1, sin, sx − 1, sy − 1]` or a UI cell.
    matanim: array<vec4<f32>, 2048>,
    // Per rig slot, the straddle waterline (size mirrored in straddle.rs): x = its world height
    // (Bevy Y), y = the side the near copy keeps (+1 above, −1 below, 0 not straddling).
    water_clip: array<vec2<f32>, 2048>,
    palettes: array<vec4<f32>>,
};
@group(#{MATERIAL_BIND_GROUP}) @binding(5) var<storage, read> wow_light: WowLight;

// The M2 cutout alpha-test reference, 224/255; in sync with `materials::VANILLA_ALPHA_KEY_REF`.
const VANILLA_ALPHA_KEY: f32 = 0.8784314;
// The alpha test of a see-through M2 batch, 1/255 (`0xa45564`), less a rounding margin.
const MULTIPLY_ALPHA_REF: f32 = 0.0039;

// The detail-doodad pass's stage-0 `D3DSAMP_MIPMAPLODBIAS = +0.25`.
const DETAIL_DOODAD_LOD_BIAS: f32 = 0.25;

// Bevy's `VertexOutput` (same fields, locations and defs; no tangents, morphs or visibility
// ranges) plus our interpolants; the fragment rebuilds a `VertexOutput` from it.
struct WowVsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) world_position: vec4<f32>,
    @location(1) world_normal: vec3<f32>,
#ifdef VERTEX_UVS_A
    @location(2) uv: vec2<f32>,
#endif
#ifdef VERTEX_UVS_B
    @location(3) uv_b: vec2<f32>,
#endif
#ifdef VERTEX_COLORS
    @location(5) color: vec4<f32>,
#endif
#ifdef VERTEX_OUTPUT_INSTANCE_INDEX
    @location(6) @interpolate(flat) instance_index: u32,
#endif
    // The lit primary colour ([`wow_lit_primary`]), per vertex as the reference's vertex programs
    // write `result.color`; a unified WMO batch's lit-pass V.
    @location(8) lit_primary: vec3<f32>,
    // A unified WMO batch's lamps in its MOHD-ambient pass (`0x7a8b10` mode 3): clamp(ambient +
    // lamps) − ambient per vertex, zero without lamps.
    @location(13) wmo_amb_lamps: vec3<f32>,
    // The combiner's stage-1 coordinate: the second UV set or the sphere map.
    @location(11) uv2: vec2<f32>,
#ifdef WOW_MERGED_FADE
    // A merged blob's per-placement fade alpha, constant over the placement.
    @location(9) merged_fade: f32,
#endif
#ifdef WOW_MERGED_SLOT
    @location(10) @interpolate(flat) merged_slot: u32,
#endif
#ifdef WOW_LAYER_BLEND
    // A WMO Composite batch's blend between its textures, the second MOCV's alpha.
    @location(12) layer_blend: f32,
#endif
    // The fog factors ([`vertex_fog`]), per vertex as the reference's programs write
    // `result.fogcoord`, then interpolated: x the batch's own fog, y the scene fog of a unified
    // TRANS batch's lit pass.
    @location(14) fog: vec2<f32>,
}

// Zero-safe normalize. M2s author `(0,0,0)` normals (`Creature\QuirajProphet`) and the reference
// lights them: `Diffuse_T1.bls` normalizes with `RSQ`/`MUL`, where `0 × INF` is 0, leaving the
// ambient. `normalize(0)` is NaN, which clamps to 0 and blacks the batch. Wrapping `normalize`
// rather than `v · inverseSqrt(l2)` keeps every nonzero normal's bits.
fn wow_normalize(v: vec3<f32>) -> vec3<f32> {
    let l2 = dot(v, v);
    return select(vec3<f32>(0.0), normalize(v), l2 > 1e-12);
}

// Whether a model at `anchor` gathers the lamp at `lamp`. 12340 files each lamp in a 20-yard cell of
// the world's ground plane (`0x834c70`), and a model walks a block of two cells by two, the ones
// nearest its origin (`0x81e400`), so a lamp reaches it from 10 to 30 yards along each axis. Height
// does not count, and neither does the model's size: it passes a radius of 0 (`0x831b2a`). The grid
// repeats every 1,280 yards, which is left out: a lamp that far adds nothing.
fn lamp_in_cells(lamp: vec3<f32>, anchor: vec3<f32>) -> bool {
    // WoW x and y are Bevy −z and −x, and a floor is not symmetric.
    let first_x = floor(-anchor.z * 0.05 - 0.5);
    let first_y = floor(-anchor.x * 0.05 - 0.5);
    let last_x = floor(-anchor.z * 0.05 + 0.5);
    let last_y = floor(-anchor.x * 0.05 + 0.5);
    let cell_x = floor(-lamp.z * 0.05);
    let cell_y = floor(-lamp.x * 0.05);
    return cell_x >= first_x && cell_x <= last_x && cell_y >= first_y && cell_y <= last_y;
}

// The point lights at P, the `slots` nearest to the receiving model's own position `anchor`. A
// model's gather keeps the four nearest by squared distance (`0x834fa9`), and its vertex programs
// (`Diffuse_T1.bls`) take all four, c17-c24. Clutter is lit by the fixed-function device lights,
// whose slot 0 is the sun, which leaves three (`0x8354e2`). The cells, or clutter's range, bound
// candidacy only; a selected light falls off as `1/(0.7·d + 0.03·d²)` (`0x834a81`), diffuse only, on
// the submitted normal (no GL_LIGHT_MODEL_TWO_SIDE). static_gx.wgsl has the same function;
// terrain.wgsl keeps three.
fn point_light_sum(P: vec3<f32>, N: vec3<f32>, anchor: vec3<f32>, slots: u32) -> vec3<f32> {
    let count = u32(wow_light.point_count.x);
    var sel = array<u32, 4>(0u, 0u, 0u, 0u);
    var sd = array<f32, 4>(1e30, 1e30, 1e30, 1e30);
    for (var i = 0u; i < count; i = i + 1u) {
        let pos_range = wow_light.points[2u * i];
        let dv = pos_range.xyz - anchor;
        let d2 = dot(dv, dv);
        // Clutter, which takes three, keeps the lamp's own range.
        let near = select(d2 <= pos_range.w * pos_range.w, lamp_in_cells(pos_range.xyz, anchor), slots == 4u);
        if (!near || d2 >= sd[slots - 1u]) {
            continue;
        }
        // Insert by distance; the farthest falls out.
        var s = slots - 1u;
        for (; s > 0u && d2 < sd[s - 1u]; s = s - 1u) {
            sd[s] = sd[s - 1u];
            sel[s] = sel[s - 1u];
        }
        sd[s] = d2;
        sel[s] = i;
    }
    var sum = vec3<f32>(0.0);
    for (var s = 0u; s < slots; s = s + 1u) {
        if (sd[s] > 9.9e29) {
            break;
        }
        let pos_range = wow_light.points[2u * sel[s]];
        let to_light = pos_range.xyz - P;
        let d = length(to_light);
        let atten = 1.0 / (0.7 * d + 0.03 * d * d);
        let nl = max(dot(N, to_light / max(d, 1e-4)), 0.0);
        sum += wow_light.points[2u * sel[s] + 1u].rgb * (atten * nl);
    }
    return sum;
}

// The lamps a WMO batch's group keeps, at P: up to four, picked on the CPU from every lamp in the
// scene as 12340 picks them for each group it draws (`0x7964a0`, `lighting::group_lamps`), and
// summed in the order kept, as c17-c27 (`0x7a9160`). Slot 0 keeps none. Each falls off and lights
// as a model's lamp does (`point_light_sum`).
fn wmo_lamp_sum(P: vec3<f32>, N: vec3<f32>, slot: u32) -> vec3<f32> {
    let base = slot * 8u;
    let count = min(u32(wow_light.wmo_lamps[base].w), 4u);
    var sum = vec3<f32>(0.0);
    for (var s = 0u; s < count; s = s + 1u) {
        let to_light = wow_light.wmo_lamps[base + 2u * s].xyz - P;
        let d = length(to_light);
        let atten = 1.0 / (0.7 * d + 0.03 * d * d);
        let nl = max(dot(N, to_light / max(d, 1e-4)), 0.0);
        sum += wow_light.wmo_lamps[base + 2u * s + 1u].rgb * (atten * nl);
    }
    return sum;
}

// The light of a classic WMO section (`0x7a8b10`; `MapObjDiffuse_T1.bls`): every lit one takes the
// group's lamps inside its clamp, `clamp(c10 + N·L·c11 + Σ)`; the unlit ones none. 12340 picks the
// drawer by MOCV (`0x7abfdb`). The exterior drawer's batch is lit (mode 1, UNLIT the caller's
// fullbright); the interior drawer's EXT batch too, its WINDOW batch by the window light (mode 2),
// its INT batch unlit (mode 0, the light 1), and its TRANS batch both, its lit pass weighted by
// MOCV alpha (`0x7acc95`; the baked pass `[0xcfbeac] = 0`). `interior` is the submesh's class,
// MOGP `& 0x48 == 0`, which is the drawer on every classic stock group but ten of the test WMO
// `light_test.wmo`. `world` and `window` are the two lights before the lamps; static_gx.wgsl
// has the same function.
fn wmo_section_light(
    world: vec3<f32>,
    window: vec3<f32>,
    lamps: vec3<f32>,
    interior: bool,
    is_window: bool,
    class_int: bool,
    class_trans: bool,
    trans_a: f32,
) -> vec3<f32> {
    let lit_world = clamp(world + lamps, vec3<f32>(0.0), vec3<f32>(1.0));
    let lit_window = clamp(window + lamps, vec3<f32>(0.0), vec3<f32>(1.0));
    let lit_base = select(lit_world, lit_window, is_window);
    let lit_trans = mix(vec3<f32>(1.0), lit_base, trans_a);
    let lit_interior = select(select(lit_base, vec3<f32>(1.0), class_int), lit_trans, class_trans);
    return select(lit_world, lit_interior, interior);
}

// What the lamps add to the unified drawer's MOHD-ambient pass, a lit one (`0x7a8b10` mode 3: c10
// the ambient, c11 zero): `clamp(ambient + Σ) − ambient`, per vertex. Zero without lamps, so a room
// without any keeps its ambient exactly. static_gx.wgsl has the same function.
fn wmo_amb_lamps(ambient: vec3<f32>, lamps: vec3<f32>) -> vec3<f32> {
    return clamp(ambient + lamps, vec3<f32>(0.0), vec3<f32>(1.0)) - ambient;
}

// The centre of the MCNK chunk under P, the light anchor for world-merged clutter, since the
// reference gathers lights per terrain chunk (mirrored in terrain.wgsl). WoW x/y are Bevy −z/−x
// and the grid is symmetric, so snapping Bevy x/z lands on the same cells. The height is the
// vertex's own, not the chunk record's: lights sit near the surface.
fn mcnk_cell_anchor(P: vec3<f32>) -> vec3<f32> {
    let cell = 533.33333 / 16.0;
    let half = 32.0 * 533.33333;
    let ix = floor((half + P.x) / cell);
    let iz = floor((half + P.z) / cell);
    return vec3<f32>((ix + 0.5) * cell - half, P.y, (iz + 0.5) * cell - half);
}

#ifdef WOW_MERGED_FADE
// The doodad fade curve (in sync with `model_fade::doodad_fade_alpha`): alpha =
// 1 − (d − start)/range, d = horizontal distance − radius, over a size-bucketed band.
fn merged_fade_alpha(radius: f32, horiz_dist: f32) -> f32 {
    if (radius > 7.0) {
        return 1.0;
    }
    var start = 150.0;
    var range = 50.0;
    if (radius <= 0.5) {
        start = 40.0;
        range = 10.0;
    } else if (radius <= 2.5) {
        start = 100.0;
        range = 25.0;
    }
    let d = horiz_dist - radius;
    return clamp(1.0 - (d - start) / range, 0.0, 1.0);
}
#endif

// Bevy 0.18's `forward_io::Vertex` at Bevy's locations, plus the palette joints at 10/11 (appended
// by `WowModelExt::specialize` for a mesh with `ATTRIBUTE_WOW_JOINT_INDEX`), the merged-blob
// attributes at 12/13 and a WMO Composite batch's layer blend at 14.
struct WowVertex {
    @builtin(instance_index) instance_index: u32,
#ifdef VERTEX_POSITIONS
    @location(0) position: vec3<f32>,
#endif
#ifdef VERTEX_NORMALS
    @location(1) normal: vec3<f32>,
#endif
#ifdef VERTEX_UVS_A
    @location(2) uv: vec2<f32>,
#endif
#ifdef VERTEX_UVS_B
    @location(3) uv_b: vec2<f32>,
#endif
#ifdef VERTEX_COLORS
    @location(5) color: vec4<f32>,
#endif
#ifdef WOW_RIG_SKIN
    @location(10) joint_indices: vec4<u32>,
    @location(11) joint_weights: vec4<f32>,
#endif
#ifdef WOW_MERGED_FADE
    // The placement fade sphere: xyz = world centre, w = fade radius.
    @location(12) fade_sphere: vec4<f32>,
#endif
#ifdef WOW_MERGED_SLOT
    // The interior-prop probe slot, in place of the per-entity MeshTag payload.
    @location(13) merged_slot: u32,
#endif
#ifdef WOW_LAYER_BLEND
    @location(14) layer_blend: f32,
#endif
}

#ifdef WOW_RIG_SKIN
// A slot's table word holds the base bone (bits 0..=16) and the body's bone count above it; a joint
// with bit 15 names a rider row after the body's bones (model.rs `RIDER_JOINT_BIT`).
fn wow_rig_row(word: u32, joint: u32) -> u32 {
    let base = word & 0x1ffffu;
    return select(base + joint, base + (word >> 17u) + (joint & 0x7fffu), joint >= 0x8000u);
}

fn wow_rig_slot(instance_index: u32) -> u32 {
    return (mesh_functions::get_tag(instance_index) >> 19u) & 0x7ffu;
}

// Blends the four weighted bones' palette rows into `rig_from_local`, which replaces the mesh's
// world matrix like Bevy's `skin_model`; its translation is relative to `rig_origin[slot]`.
fn wow_skin_model(instance_index: u32, indices: vec4<u32>, weights: vec4<f32>) -> mat4x4<f32> {
    let word = wow_light.rig_table[wow_rig_slot(instance_index)];
    let b0 = 3u * wow_rig_row(word, indices.x);
    let b1 = 3u * wow_rig_row(word, indices.y);
    let b2 = 3u * wow_rig_row(word, indices.z);
    let b3 = 3u * wow_rig_row(word, indices.w);
    let r0 = weights.x * wow_light.palettes[b0]
        + weights.y * wow_light.palettes[b1]
        + weights.z * wow_light.palettes[b2]
        + weights.w * wow_light.palettes[b3];
    let r1 = weights.x * wow_light.palettes[b0 + 1u]
        + weights.y * wow_light.palettes[b1 + 1u]
        + weights.z * wow_light.palettes[b2 + 1u]
        + weights.w * wow_light.palettes[b3 + 1u];
    let r2 = weights.x * wow_light.palettes[b0 + 2u]
        + weights.y * wow_light.palettes[b1 + 2u]
        + weights.z * wow_light.palettes[b2 + 2u]
        + weights.w * wow_light.palettes[b3 + 2u];
    // r0/r1/r2 are the affine's rows; a WGSL matrix is column-major.
    return mat4x4<f32>(
        vec4<f32>(r0.x, r1.x, r2.x, 0.0),
        vec4<f32>(r0.y, r1.y, r2.y, 0.0),
        vec4<f32>(r0.z, r1.z, r2.z, 0.0),
        vec4<f32>(r0.w, r1.w, r2.w, 1.0),
    );
}

// bevy_pbr::skinning's inverse-transpose via the adjugate, verbatim.
fn inverse_transpose_3x3m(in: mat3x3<f32>) -> mat3x3<f32> {
    let x = cross(in[1], in[2]);
    let y = cross(in[2], in[0]);
    let z = cross(in[0], in[1]);
    let det = dot(in[2], z);
    return mat3x3<f32>(x / det, y / det, z / det);
}

fn wow_skin_normals(frame_from_local: mat4x4<f32>, normal: vec3<f32>) -> vec3<f32> {
    return wow_normalize(
        inverse_transpose_3x3m(mat3x3<f32>(
            frame_from_local[0].xyz,
            frame_from_local[1].xyz,
            frame_from_local[2].xyz
        )) * normal
    );
}
#endif

// The env stage's generated coordinate, `Diffuse_Env.bls` and `Diffuse_T1_Env.bls`: in view space,
// h = −R + (0, 0, 1) for R = reflect(P̂, N), and uv = h.xy / |h| · ½ + ½. The reference view basis
//Is Bevy's with z negated, so −R there is (−R.x, −R.y, R.z) here.
fn wow_sphere_map(p_view: vec3<f32>, n_view: vec3<f32>) -> vec2<f32> {
    let r = reflect(normalize(p_view), n_view);
    let h = vec3<f32>(-r.x, -r.y, r.z + 1.0);
    return h.xy * inverseSqrt(max(dot(h, h), 1e-12)) * 0.5 + vec2<f32>(0.5, 0.5);
}

// A WMO Env stage's coordinate, `MapObjDiffuse_T1_Refl.bls`: the view-space reflection's x and y,
// E.xy − 2(N·E)·N.xy for E the normalized eye-space position, used as the UV unscaled. The
// reference basis differs from Bevy's by z alone, which changes neither.
fn wow_wmo_reflection(p_view: vec3<f32>, n_view: vec3<f32>) -> vec2<f32> {
    return reflect(normalize(p_view), n_view).xy;
}

// The lit primary colour of one vertex. The reference lights per vertex: an M2's vertex program
// (`Model2.wfx` → `Diffuse_T1.bls`) and a WMO's (`MapObjDiffuse_T1.bls`, `MapObjUDiffuse_T1.bls`)
// write the light sum to `result.color`, clamped there, and the pixel combiners modulate the
// texture by the interpolated `fragment.color.primary`. So the families below run per vertex and
// the fragment keeps the texture, the shadow-map receive and the fog. A zero normal lights with the
// ambient alone (`wow_normalize`), and its colour interpolates into its lit neighbours.
// `point_diffuse` is the point-light sum; `vc` the vertex colour (`has_vc`), white without one.
// A unified WMO batch (MOHD 0x2) returns its lit pass's V instead of the primary colour.
fn wow_lit_primary(
    world_normal: vec3<f32>,
    point_diffuse: vec3<f32>,
    raw_tag: u32,
    probe_slot: u32,
    vc: vec4<f32>,
    has_vc: bool,
) -> vec3<f32> {
    // The MeshTag fields the light reads (layout at the fragment's tag decode).
    let highlighted = (raw_tag & 0x80000000u) != 0u;
    let fade_tag = raw_tag & 0x3fffffffu;
    let highlight = select(vec3<f32>(0.0), wow_light.light_ambient.rgb, highlighted);
    let interior_prop = m.model_flags.z > 0.5 && m.model_flags.x < 0.5;
    // The body tint by rig slot, 0 = identity: the vertex programs' c28.
    let tint_word = wow_light.rig_tint[(fade_tag >> 19u) & 0x7ffu];
    let inst_tint = select(
        vec3<f32>(
            f32((tint_word >> 16u) & 0xffu),
            f32((tint_word >> 8u) & 0xffu),
            f32(tint_word & 0xffu),
        ) * (1.0 / 255.0),
        vec3<f32>(1.0),
        tint_word == 0u,
    );
    let is_clutter = m.clutter_fade.w > 0.5;
    let L = -normalize(wow_light.light_sun.xyz);
    // The reference never enables GL_LIGHT_MODEL_TWO_SIDE: the submitted normal, unflipped.
    let n_lit = wow_normalize(world_normal);
    let ndotl = max(dot(n_lit, L), 0.0);
    // A unit's part (exterior payload bit 14) takes the character ambient, row 0 `.w`: its ambient
    // times the area's factor, each channel held at 1 (`0x7c1968`).
    // A WMO batch's bits 6..=18 are its lamp slot, not a shade byte and unit bit.
    let unit_lit = !interior_prop && m.model_flags.x < 0.5 && (fade_tag & 0x4000u) != 0u;
    let character_ambient = select(1.0, wow_light.light_ambient.w, unit_lit);
    let ambient_nl = min(wow_light.light_ambient.rgb * character_ambient, vec3<f32>(1.0));
    let lit_nl = clamp(ambient_nl + wow_light.light_diffuse.rgb * ndotl, vec3<f32>(0.0), vec3<f32>(1.0));
    // A model's one direct light: the scene's sun at the per-instance intensity I, `[node+0xa4]`
    // (animator targets 2.5 lit and 0.5 shadowed; 1.0 indoors). `sun_scale.x` picks the family:
    //   ≥ 0.85: an entity M2, 2.5 mixed toward 0.5 by the tag's shade byte
    //   0.5..0.85: a doodad (ADT MDDF or WMO MODD, both one doodad-def kind): 1.0, never 2.5
    //   < 0.5: a doodad on MCSH-shadowed ground: 0.5
    // `min(I, 1)` is the reference's own: it holds I at 1 after every step (`0x7a2032`), and the
    // upload holds each channel of the direct colour at 1 again (`0x873d97`).
    let inst_shade = select(f32((fade_tag >> 6u) & 0xffu) / 255.0, 0.0, interior_prop);
    let mat_shade = select(0.0, 1.0, m.sun_scale.x < 0.5);
    let shade_t = max(mat_shade, inst_shade);
    let mid_band = m.sun_scale.x >= 0.5 && m.sun_scale.x < 0.85;
    let intensity = min(select(mix(2.5, 0.5, shade_t), 1.0, mid_band || is_clutter), 1.0);
    var model_ambient = ambient_nl;
    var model_direct = wow_light.light_diffuse.rgb * intensity;
    var model_nl = ndotl;
    // An interior M2 (a WMO's MODD doodad, a unit in a room) takes its own ambient, direct colour
    // and axis from its probe (`lighting::prop_probe_rows`). So does the authored-rig lane
    // (`sun_scale.x` ≥ 1.5, glue scenes), whose scene's lights are merged into probe slot 0 of the
    // material's own buffer (tag 0).
    if (interior_prop || m.sun_scale.x >= 1.5) {
        let probe = 3u * probe_slot;
        model_ambient = wow_light.prop_probes[probe].rgb;
        model_direct = wow_light.prop_probes[probe + 1u].rgb;
        model_nl = max(dot(n_lit, wow_light.prop_probes[probe + 2u].xyz), 0.0);
    }
    // One clamp, after the point lights: a lamp counts only up to what the ambient and the direct
    // light leave below 1.
    let lit_model = clamp(
        model_ambient + model_direct * model_nl + point_diffuse,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    let is_wmo = m.model_flags.x > 0.5;
    let is_interior = m.model_flags.z > 0.5;
    // WMO interior groups (`groupFlags & 0x48 == 0`) by batch class (`tint.w`): INT (1) is unlit
    // `tex × MOCV`; TRANS (2) is the reference's two passes, lit × MOCV.a + unlit × (1 − MOCV.a),
    // as one lerp; EXT (0) is `lit_nl`. A WINDOW batch (MOMT 0x20) on the interior drawer lights
    // with ambient = diffuse = the Direct/Ambient midpoint, ambient +16/255. Every lit WMO light
    // (`0x7a8b10` modes 1-3) takes the group's lamps inside its clamp, `clamp(c10 + N·L·c11 + Σ)`
    // (`MapObj(U)Diffuse_T1.bls`); the unlit ones (mode 0: INT, a TRANS batch's baked pass, UNLIT
    // on an exterior batch) take none. `lit_nl` is ≥ 0 and the lamps too, so adding them after its
    // own clamp is the one clamp.
    let trans_a = vc.a;
    let window_mid = 0.5 * (wow_light.light_ambient.rgb + wow_light.light_diffuse.rgb);
    let window_light = window_mid + vec3<f32>(16.0 / 255.0) + window_mid * ndotl;
    let lit = wmo_section_light(
        lit_nl,
        window_light,
        point_diffuse,
        is_interior,
        m.sidn.w > 0.5,
        m.tint.w >= 0.5 && m.tint.w <= 1.5,
        m.tint.w > 1.5,
        trans_a,
    );
    // SIDN night glow: the emissive × the night fraction (ramping 20:30→21:30, 06:00→07:00), a
    // GL_EMISSION term inside the clamped lit sum.
    var sidn_w = 1.0;
    if (is_interior && is_wmo) {
        if (m.tint.w > 1.5) {
            sidn_w = trans_a; // TRANS: weighted by its lit pass
        } else if (m.tint.w > 0.5) {
            sidn_w = 0.0; // INT: unlit, so no emission
        }
    }
    let sidn_e = m.sidn.rgb * (wow_light.grade.x * sidn_w);
    // MOHD 0x2, the unified drawer: `MapObjUDiffuse_T1` writes V(L) = clamp(L·127/255 + M + e/2)
    // (the fragment's unified branch has the whole law); the lit pass's V, from the section's light.
    if (is_wmo && m.wmo_unified.w > 0.5) {
        // No MOCV adds no light: the unified vertex default is black (`0x7c86f7`).
        let mocv = select(vec3<f32>(0.0), vc.rgb, has_vc);
        let e = 0.5 * clamp(m.sidn.rgb * wow_light.grade.x + highlight, vec3<f32>(0.0), vec3<f32>(1.0));
        // The lit pass: a lit light, the lamps inside its clamp.
        let lit_a = clamp(
            select(lit_nl, window_light, m.sidn.w > 0.5) + point_diffuse,
            vec3<f32>(0.0),
            vec3<f32>(1.0),
        );
        return clamp(lit_a * (127.0 / 255.0) + mocv + e, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    // A WMO's combine is the FFP one: the light sum clamps, `clamp(C·sum + emission)`, with C the
    // GL_COLOR_MATERIAL colour, its MOCV. Its emission is the byte-saturated `SIDN + highlight`
    // (`0x7ac8bc`, `0x7acbc2`). A WMO batch without MOCV takes the identity tint slot 0.
    if (is_wmo) {
        let c = select(inst_tint, vc.rgb, has_vc);
        return clamp(
            c * lit + clamp(sidn_e + highlight, vec3<f32>(0.0), vec3<f32>(1.0)),
            vec3<f32>(0.0),
            vec3<f32>(1.0),
        );
    }
    // A model's: `clamp(clamp(sum)·c28 + c29)`. c28 is the body tint times the M2Color, c29 the
    // highlight's emission, which neither multiplies (`0x8201e6`-`0x82033f`). The fragment
    // multiplies the M2Color in where nothing is highlighted: it is at most 1, so the clamp here
    // cuts nothing then.
    var c28 = inst_tint;
    if (highlighted) {
        c28 = c28 * vc.rgb * (m.tint.rgb + wow_light.matanim[u32(m.anim_slots.y)].xyz);
    }
    return clamp(lit_model * c28 + highlight, vec3<f32>(0.0), vec3<f32>(1.0));
}

// Bevy 0.18's `mesh.wgsl` vertex stage plus our skinning and point lights. A `MaterialExtension`
// replaces the whole stage, so this must track Bevy's on upgrades.
@vertex
fn vertex(vertex: WowVertex) -> WowVsOut {
    var out: WowVsOut;

    let mesh_world_from_local = mesh_functions::get_world_from_local(vertex.instance_index);
    // Precision: `frame_from_local` holds the orientation and a small translation, `frame_origin`
    // the ~9 k yd world position, so no f32 product mixes the two (an f32 ULP at 9 k is ~1 mm).
#ifdef WOW_RIG_SKIN
    var frame_from_local = wow_skin_model(
        vertex.instance_index,
        vertex.joint_indices,
        vertex.joint_weights
    );
    let frame_origin = wow_light.rig_origin[wow_rig_slot(vertex.instance_index)].xyz;
#else
    var frame_from_local = mesh_world_from_local;
    let frame_origin = mesh_world_from_local[3].xyz;
    frame_from_local[3] = vec4<f32>(0.0, 0.0, 0.0, 1.0);
#endif

#ifdef VERTEX_NORMALS
#ifdef WOW_RIG_SKIN
    out.world_normal = wow_skin_normals(frame_from_local, vertex.normal);
#else
    out.world_normal = mesh_functions::mesh_normal_local_to_world(
        vertex.normal,
        vertex.instance_index
    );
#endif
#endif
#ifdef VERTEX_POSITIONS
    // Precision: camera-relative to clip space; `clip_from_world × p_world` cancels
    // catastrophically with camera and geometry near 9 k yd. `world_position` is absolute again:
    // lighting and fog need no such precision.
    let p_cam = (frame_from_local * vec4<f32>(vertex.position, 1.0)).xyz
        + (frame_origin - view.world_position);
    out.world_position = vec4<f32>(p_cam + view.world_position, 1.0);
    let view_rot = mat3x3<f32>(
        view.view_from_world[0].xyz,
        view.view_from_world[1].xyz,
        view.view_from_world[2].xyz,
    );
    out.position = view.clip_from_view * vec4<f32>(view_rot * p_cam, 1.0);
    // WMO batch order (`sun_scale.y`, 0 off WMO): the reference layers coplanar batches by MOBA
    // draw order under depth-write + LEQUAL; Bevy reorders draws, so a later batch must win the
    // reverse-Z GreaterEqual test. Scaling clip z by (1 + n·2⁻²³) raises z/w by n ULPs. Uniform
    // data, not a `DepthBiasState`, which would make every batch index its own pipeline.
    out.position.z *= 1.0 + m.sun_scale.y * 1.1920929e-7;
#ifdef WOW_SKY_DEPTH
    // The WMO-skybox lane (`clutter_fade.z` bit 13): clip z = 0 is reverse-Z infinitely far, so
    // the world always draws over the sky shell (`benilla_world::sky_order`).
    out.position.z = 0.0;
#endif
#ifdef WOW_MERGED_FADE
    // A fully faded placement leaves the clip volume, so its triangles never rasterize.
    let fade_d = distance(view.world_position.xz, vertex.fade_sphere.xz);
    out.merged_fade = merged_fade_alpha(vertex.fade_sphere.w, fade_d);
    if (out.merged_fade <= 0.0) {
        out.position = vec4<f32>(0.0, 0.0, 2.0, 1.0);
    }
#ifdef WOW_MERGED_SLOT
    out.merged_slot = vertex.merged_slot;
#endif
#endif
    // Planar eye depth, camera-relative: the fog's z.
    out.fog = vertex_fog(
        (mesh_functions::get_tag(vertex.instance_index) & 0x40000000u) != 0u,
        -(view_rot * p_cam).z,
    );
#else
    out.fog = vec2<f32>(1.0);
#endif

    let combiner_flags = u32(m.combiner.y);
#ifdef VERTEX_UVS_A
    out.uv = vertex.uv;
    out.uv2 = vertex.uv;
#ifdef VERTEX_UVS_B
    // A combiner stage on `T2` reads the second UV set (`Diffuse_T2`, `Diffuse_T1_T2`).
    out.uv2 = vertex.uv_b;
    if ((combiner_flags & 2u) != 0u) {
        out.uv = vertex.uv_b;
    }
#endif
    // Env-mapped stages generate their texcoord per vertex (`wow_sphere_map`): stage 0 under
    // `clutter_fade.z` bit 12 (`texture_unit_lookup[texCoordSet] > 2`), a combiner's stage 1 under
    // its bit 0.
#ifdef VERTEX_POSITIONS
#ifdef VERTEX_NORMALS
    let env0 = (u32(m.clutter_fade.z) & 4096u) != 0u;
    let env1 = (combiner_flags & 1u) != 0u;
    if (env0 || env1) {
        let p_view = view_rot * p_cam;
        let n_view = normalize(view_rot * out.world_normal);
        let env = wow_sphere_map(p_view, n_view);
        if (env0) {
            out.uv = env;
        }
        if (env1) {
            // A WMO Env or EnvMetal effect (codes 81, 82) reflects instead.
            let code = u32(m.combiner.x) - 1u;
            out.uv2 = select(env, wow_wmo_reflection(p_view, n_view), code == 81u || code == 82u);
        }
    }
#endif
#endif
#else
    out.uv2 = vec2<f32>(0.0);
#endif
#ifdef VERTEX_UVS_B
    out.uv_b = vertex.uv_b;
#endif
#ifdef WOW_LAYER_BLEND
    out.layer_blend = vertex.layer_blend;
#endif

#ifdef VERTEX_COLORS
    out.color = vertex.color;
#endif

#ifdef VERTEX_OUTPUT_INSTANCE_INDEX
    out.instance_index = vertex.instance_index;
#endif

    // Point lights: a WMO batch's its group's four, picked on the CPU and read by the slot in its
    // tag (`0x7964a0`, `lighting::group_lamps`); else the four nearest to the instance origin in its
    // cells (clutter: the three nearest to its MCNK chunk). Every model gathers from the one scene
    // list, indoors as out (`0x831b58`), so a room's props and units take the lamps an outdoor model
    // would.
    var point_lit = vec3<f32>(0.0);
    if (m.model_flags.x > 0.5) {
        let lamp_slot = (mesh_functions::get_tag(vertex.instance_index) >> 6u) & 0x1fffu;
        point_lit = wmo_lamp_sum(out.world_position.xyz, out.world_normal, lamp_slot);
    } else {
        var anchor = mesh_world_from_local[3].xyz;
#ifdef WOW_MERGED_FADE
        // A merged blob's origin is the blob's middle: each placement chooses from its own.
        anchor = vertex.fade_sphere.xyz;
#endif
        var slots = 4u;
        if (m.clutter_fade.w > 0.5) {
            anchor = mcnk_cell_anchor(out.world_position.xyz);
            slots = 3u;
        }
        point_lit = point_light_sum(out.world_position.xyz, out.world_normal, anchor, slots);
    }
    // The unified drawer's MOHD-ambient pass is a lit one too: c10 the ambient, c11 zero, and the
    // lamps inside the light's clamp (`0x7a8b10` mode 3, `MapObjUDiffuse_T1.bls`).
    out.wmo_amb_lamps = wmo_amb_lamps(m.wmo_unified.rgb, point_lit);
    var vc = vec4<f32>(1.0);
    var has_vc = false;
#ifdef VERTEX_COLORS
    vc = vertex.color;
    has_vc = true;
#endif
#ifdef WOW_MERGED_SLOT
    let probe_slot = vertex.merged_slot;
#else
    let probe_slot = (mesh_functions::get_tag(vertex.instance_index) >> 6u) & 0x1fffu;
#endif
    out.lit_primary = wow_lit_primary(
        out.world_normal,
        point_lit,
        mesh_functions::get_tag(vertex.instance_index),
        probe_slot,
        vc,
        has_vc,
    );
    return out;
}

// What a combiner leaves of the reference's `rgb = mul·P + add` and its alpha, P the primary
// colour (light × M2Color, the batch alpha in P.a). Where the alpha is a product of P.a the batch
// alpha multiplies it afterwards with the fade; where P.a is added (`has_pa`) it is already in.
struct Combined {
    mul: vec3<f32>,
    add: vec3<f32>,
    a: f32,
    has_pa: bool,
}

// The pixel shaders `Combiners_*.bls` by `CombinerShader::code`: one stage `op`, two stages
// `8 + 8·op0 + op1`, the layered shaders 64-66. Ops: 0 Opaque, 1 Mod, 3 Add, 4 Mod2x, 6 Mod2xNA,
// 7 AddNA.
fn wow_combine(code: u32, t0: vec4<f32>, t1: vec4<f32>, pa: f32) -> Combined {
    var c: Combined;
    c.mul = t0.rgb;
    c.add = vec3<f32>(0.0);
    c.a = t0.a;
    c.has_pa = false;
    switch code {
        case 0u: { c.a = 1.0; }
        case 3u: { c.mul = vec3<f32>(1.0); c.add = t0.rgb; c.a = 1.0; }
        case 4u: { c.mul = 2.0 * t0.rgb; c.a = 2.0 * t0.a; }
        // Opaque_Opaque, _Mod, _Add, _Mod2x, _Mod2xNA, _AddNA.
        case 8u: { c.mul = t0.rgb * t1.rgb; c.a = 1.0; }
        case 9u: { c.mul = t0.rgb * t1.rgb; c.a = t1.a; }
        // Opaque_Add: alpha `P.a + t1.a`.
        case 11u: { c.add = t1.rgb; c.a = pa + t1.a; c.has_pa = true; }
        case 12u: { c.mul = 2.0 * t0.rgb * t1.rgb; c.a = 2.0 * t1.a; }
        case 14u: { c.mul = 2.0 * t0.rgb * t1.rgb; c.a = 1.0; }
        case 15u: { c.add = t1.rgb; c.a = 1.0; }
        // Mod_Opaque, _Mod, _Add, _Mod2x, _Mod2xNA, _AddNA.
        case 16u: { c.mul = t0.rgb * t1.rgb; }
        case 17u: { c.mul = t0.rgb * t1.rgb; c.a = t0.a * t1.a; }
        // Mod_Add: alpha `t0.a·P.a + t1.a`.
        case 19u: { c.add = t1.rgb; c.a = t0.a * pa + t1.a; c.has_pa = true; }
        case 20u: { c.mul = 2.0 * t0.rgb * t1.rgb; c.a = 2.0 * t0.a * t1.a; }
        case 22u: { c.mul = 2.0 * t0.rgb * t1.rgb; }
        case 23u: { c.add = t1.rgb; }
        // Add_Mod: `t1·P + t0·t1`, alpha `t1.a·(P.a + t0.a)`.
        case 33u: { c.mul = t1.rgb; c.add = t0.rgb * t1.rgb; c.a = t1.a * (pa + t0.a); c.has_pa = true; }
        // Mod2x_Mod2x.
        case 44u: { c.mul = 4.0 * t0.rgb * t1.rgb; c.a = 4.0 * t0.a * t1.a; }
        // Opaque_Mod2xNA_Alpha: the env doubled over the texel, back to the bare texel by its alpha.
        case 64u: { c.mul = mix(2.0 * t0.rgb * t1.rgb, t0.rgb, t0.a); c.a = 1.0; }
        // Opaque_AddAlpha: the env added, weighted by its own alpha.
        case 65u: { c.add = t1.rgb * t1.a; c.a = 1.0; }
        // Opaque_AddAlpha_Alpha: the same add, held back where the texel's alpha is.
        case 66u: { c.mul = t0.rgb + t1.rgb * t1.a * (1.0 - t0.a); c.a = 1.0; }
        default: {}
    }
    c.a = clamp(c.a, 0.0, 1.0);
    return c;
}

// A WMO batch's MOMT effect (`benilla_formats::WmoEffect`, `MapObj*.bls`): the texel the light
// multiplies, alpha included, and the term added after the light.
// 80 Opaque (Specular, Metal, Opaque): the texture's alpha dropped. 81 Env: `+ tex0.a·tex1`.
// 82 EnvMetal: `+ tex0.rgb·tex0.a·tex1`. 83 Composite: `lerp(tex1, tex0, w)`, w the second MOCV's
// alpha. 84 Diffuse, named for a TRANS batch of a material that is not opaque: the texel whole.
struct WmoEffectOut {
    texel: vec4<f32>,
    add: vec3<f32>,
}

fn wow_wmo_effect(code: u32, t0: vec4<f32>, t1: vec4<f32>, w: f32) -> WmoEffectOut {
    var e: WmoEffectOut;
    e.texel = vec4<f32>(t0.rgb, 1.0);
    e.add = vec3<f32>(0.0);
    switch code {
        case 81u: { e.add = t0.a * t1.rgb; }
        case 82u: { e.add = t0.rgb * t0.a * t1.rgb; }
        case 83u: { e.texel = mix(t1, t0, w); }
        case 84u: { e.texel = t0; }
        default: {}
    }
    return e;
}

// An M2's unlit program outputs `c28 + c29` (the tint·M2Color term folded into `c29` beside the
// highlight), so the texel modulates `clamp(C·tint + highlight)`, C the M2Color. The constant
// M2Color rides the vertex colour `vc`, white without one; `tex` is the texel without it, since a
// black batch still shows the highlight.
fn wow_m2_unlit(
    tex: vec3<f32>,
    vc: vec3<f32>,
    anim_tint: vec3<f32>,
    inst_tint: vec3<f32>,
    highlight: vec3<f32>,
) -> vec3<f32> {
    let unlit_sum = vc * anim_tint * inst_tint + highlight;
    return tex * clamp(unlit_sum, vec3<f32>(0.0), vec3<f32>(1.0));
}

// The reference's fog curve, as every model vertex program computes it from c30, which the fog
// setter builds from start, end and rate (`0x873210`, uploaded at `0x8733cb`): the linear factor
// `(end - z) / (end - start)` clamped to [0, 1], raised to the rate (row 20; 0 reads as 1).
fn fog_curve(span: vec2<f32>, rate: f32, eye_z: f32) -> f32 {
    let linear = clamp((span.y - eye_z) / max(span.y - span.x, 0.001), 0.0, 1.0);
    let r = select(1.0, rate, rate > 0.0);
    return select(pow(linear, r), linear, r == 1.0);
}

// One vertex's fog factors at planar eye depth `eye_z`: x the batch's own fog, the interior triple
// under tag bit 30 (`interior`), else the scene's; y the scene fog, which a unified TRANS batch's
// lit pass always takes. The reference writes the factor per vertex (`result.fogcoord`) and the
// pixel programs (`ARB_fog_linear`) take it interpolated, so a triangle that crosses the fog's
// start or end, or any triangle under a rate other than 1, fogs by the interpolation of its
// corners' factors, not by the curve of the interpolated depth.
fn vertex_fog(interior: bool, eye_z: f32) -> vec2<f32> {
    let span = select(wow_light.fog_params.xy, wow_light.wmo_fog_params.xy, interior);
    let rate = select(wow_light.point_count.z, wow_light.point_count.w, interior);
    let own = fog_curve(span, rate, eye_z);
    let scene = fog_curve(wow_light.fog_params.xy, wow_light.point_count.z, eye_z);
    return vec2<f32>(own, scene);
}

@fragment
fn fragment(in: WowVsOut) -> WowFragOut {
    // The UI model tile's cell clip: the reference gives each `<Model>` pane its widget rect as the
    // viewport; our panes share an atlas, so the tile passes its cell as a mat-anim row
    // (`anim_slots.w`, `[min.x, min.y, max.x, max.y]` in atlas texels) and this is the scissor.
#ifdef WOW_UI_CELL
    let r = wow_light.matanim[u32(m.anim_slots.w)];
    if (in.position.x < r.x || in.position.y < r.y
        || in.position.x > r.z || in.position.y > r.w) {
        discard;
    }
#endif
    // The far-clip wall: discard past `farclip` (`fog_params.w`, 0 = off) by planar eye depth, as
    // terrain.wgsl does. Off on a part wholly inside the wall (`benilla_world::far_wall`) and
    // off-world (the rig lane), where it is inert (`LightBlob::fog_span`).
#ifdef WOW_FAR_WALL
    if (wow_light.fog_params.w > 0.0) {
        let clip_z = -(view.view_from_world * vec4<f32>(in.world_position.xyz, 1.0)).z;
        if (clip_z > wow_light.fog_params.w) {
            discard;
        }
    }
#endif
#ifdef WOW_WATER_CLIP
    // The straddle split: a translucent model crossing its water plane draws on each side of the
    // water pass (the far copy has `clutter_fade.z` bit 11) and each copy keeps its half, the
    // reference's `M2UseClipPlanes` plane at the waterline. In sync with `straddle::keeps`.
    // A batch with no rig slot holds its word in the material, off the clutter lane.
    let clip_slot = (mesh_functions::get_tag(in.instance_index) >> 19u) & 0x7ffu;
    let own_clip = select(m.clutter_fade.yx, vec2<f32>(0.0), m.clutter_fade.w > 0.5);
    let water_clip = select(wow_light.water_clip[clip_slot], own_clip, clip_slot == 0u);
    if (water_clip.y != 0.0) {
        let far_copy = (u32(m.clutter_fade.z) & 2048u) != 0u;
        let keep_side = select(water_clip.y, -water_clip.y, far_copy);
        if (keep_side * (in.world_position.y - water_clip.x) < 0.0) {
            discard;
        }
    }
#endif
    // M2 texture transform (in sync with `tex_anim::uv_transform`):
    // uv' = R((uv + t − p) ⊙ s) + p, p = (½, ½), t = `sun_scale.zw` plus its mat-anim delta,
    // R and s from the affine row `[cos − 1, sin, sx − 1, sy − 1]`.
#ifdef VERTEX_UVS_A
    // An env-mapped coordinate takes no UV animation: the reference excludes an env stage from
    // `textureTransform`.
    var uv0: vec2<f32>;
    if ((u32(m.clutter_fade.z) & 4096u) != 0u) {
        uv0 = in.uv;
    } else {
        let uv_t = in.uv + m.sun_scale.zw + wow_light.matanim[u32(m.anim_slots.x)].xy;
        let affine = wow_light.matanim[u32(m.anim_slots.z)];
        let d = (uv_t - vec2<f32>(0.5, 0.5)) * vec2<f32>(1.0 + affine.z, 1.0 + affine.w);
        let c = 1.0 + affine.x;
        uv0 = vec2<f32>(0.5 + d.x * c - d.y * affine.y, 0.5 + d.x * affine.y + d.y * c);
    }
    let lod_bias = select(view.mip_bias, view.mip_bias + DETAIL_DOODAD_LOD_BIAS, m.clutter_fade.w > 0.5);
    let tex0 = select(
        vec4<f32>(1.0),
        textureSampleBias(wow_base_texture, wow_base_sampler, uv0, lod_bias),
        m.alpha_params.y > 0.5,
    );
#else
    let tex0 = vec4<f32>(1.0);
#endif
    var base_color = m.base_color * tex0;
#ifdef VERTEX_COLORS
    // WMO MOCV alpha is lighting data (the TRANS lerp, the INT glow mask), and the reference's WMO
    // output alpha is tex.a alone.
    if (m.model_flags.x > 0.5) {
        base_color = vec4<f32>(base_color.rgb * in.color.rgb, base_color.a);
    } else {
        base_color = base_color * in.color;
    }
#endif
    // The MeshTag (mesh_tag.rs): bit 31 = highlight, bit 30 = interior fog; payload bits 0-5 = the
    // fade alpha (a zero payload is untagged, opaque), 19-29 = the rig slot, 6-13 = the ground
    // shade (0 lit, 255 MCSH-shadowed) and 14 = a unit's part, or, on an interior-prop material,
    // 6-18 = the probe slot.
    let interior_prop = m.model_flags.z > 0.5 && m.model_flags.x < 0.5;
    let raw_tag = mesh_functions::get_tag(in.instance_index);
    let highlighted = (raw_tag & 0x80000000u) != 0u;
    let interior_fogged = (raw_tag & 0x40000000u) != 0u;
    let fade_tag = raw_tag & 0x3fffffffu;
    let alpha6 = f32(fade_tag & 0x3fu) / 63.0;
    // The batch's constant alpha is the material's, a float as in the reference (`0x82031f`): six
    // bits would round 1/255 up fourfold.
    var obj_fade = select(alpha6, 1.0, fade_tag == 0u) * (1.0 - m.combiner.z);
#ifdef WOW_MERGED_FADE
    // A merged blob's per-vertex fade composes where the tag fade does, so it feathers the same.
    obj_fade = obj_fade * in.merged_fade;
#endif
    // The pixel combiner of a 3.3.5a M2 batch (`wow_combine`): the texels recombined over the
    // primary colour, which Bevy's fold leaves as the vertex colour (the material colour is white),
    // its alpha the batch alpha `obj_fade`.
    var combine_add = vec3<f32>(0.0);
    var alpha_has_fade = false;
    let combined = m.combiner.x > 0.5;
    // The texel a WMO batch's light multiplies: stage 0's, or its MOMT effect's combination.
    var wmo_tex = tex0;
    // The texel an M2 batch's primary colour multiplies, its M2Color left out.
    var m2_tex = m.base_color.rgb * tex0.rgb;
#ifdef VERTEX_UVS_A
    if (combined) {
        // Stage 1's own texture transform (the texture setup, `0x81f450`), the stage-0 law on the
        // second coordinate; a sphere-map stage takes none.
        var uv1 = in.uv2;
        if ((u32(m.combiner.y) & 1u) == 0u) {
            let uv_t = in.uv2 + m.stage1.xy + wow_light.matanim[u32(m.stage1.z)].xy;
            let affine = wow_light.matanim[u32(m.stage1.w)];
            let d = (uv_t - vec2<f32>(0.5, 0.5)) * vec2<f32>(1.0 + affine.z, 1.0 + affine.w);
            let c = 1.0 + affine.x;
            uv1 = vec2<f32>(0.5 + d.x * c - d.y * affine.y, 0.5 + d.x * affine.y + d.y * c);
        }
        let t1 = textureSampleBias(wow_texture2, wow_sampler2, uv1, view.mip_bias);
        var p0 = vec3<f32>(1.0);
#ifdef VERTEX_COLORS
        p0 = in.color.rgb;
#endif
        let code = u32(m.combiner.x) - 1u;
        if (code >= 80u) {
            // A WMO MOMT effect: its texel keeps the WMO convention, MOCV folded into rgb, and
            // its alpha is the texel's or 1, never the MOCV's.
            var w = 1.0;
#ifdef WOW_LAYER_BLEND
            w = in.layer_blend;
#endif
            let e = wow_wmo_effect(code, tex0, t1, w);
            wmo_tex = e.texel;
            base_color = vec4<f32>(p0 * e.texel.rgb, e.texel.a);
            combine_add = e.add;
        } else {
            let c = wow_combine(code, tex0, t1, obj_fade);
            base_color = vec4<f32>(p0 * c.mul, c.a);
            m2_tex = c.mul;
            combine_add = c.add;
            alpha_has_fade = c.has_pa;
        }
    }
#endif
    // The clutter distance fade, the reference's stage-1 ramp: u = (z_eye − 52.5)/17.5 by a
    // camera-space texgen, so the boundary is a view plane, not a sphere; the ramp is
    // a bilinear read of the 64-texel table `4·(63 − col)`. It multiplies the alpha
    // the cutout tests (ALPHAREF `detailDoodadAlpha` = 128).
    if (m.clutter_fade.w > 0.5) {
        let z_eye = -(view.view_from_world * vec4<f32>(in.world_position.xyz, 1.0)).z;
        let u = (z_eye - m.clutter_fade.x) / max(m.clutter_fade.y - m.clutter_fade.x, 0.001);
        let ramp = clamp((254.0 - 256.0 * u) / 255.0, 0.0, 252.0 / 255.0);
        base_color.a = base_color.a * ramp;
    }

    // The body tint (an aura colouring the whole model), by rig slot, 0 = identity: the material
    // ambient+diffuse colour (gx render state 1, GL_COLOR_MATERIAL), so it multiplies the light sum
    // inside the clamp, never the emission.
    let tint_word = wow_light.rig_tint[(fade_tag >> 19u) & 0x7ffu];
    let inst_tint = select(
        vec3<f32>(
            f32((tint_word >> 16u) & 0xffu),
            f32((tint_word >> 8u) & 0xffu),
            f32(tint_word & 0xffu),
        ) * (1.0 / 255.0),
        vec3<f32>(1.0),
        tint_word == 0u,
    );
    // The blend twin re-applies its source's cutout: the reference scales ALPHAREF with the fade,
    // so the cutoff stays tex.a < 224/255 on the unfaded alpha. Only for a source batch that
    // alpha-tests (bit 10): ALPHAREF keys on the stored blend mode.
#ifdef WOW_TWIN_CUTOUT
    if (base_color.a < VANILLA_ALPHA_KEY) {
        discard;
    }
#endif
    // A single-stage opaque fade twin (bit 15): stage-0 op 0 samples only the texture's rgb and
    // passes the primary alpha (`0x836600`), so it fades at `obj_fade` alone.
    let opaque_fade = (u32(m.clutter_fade.z) & 32768u) != 0u;
    // A TRANS batch's Diffuse alpha (code 84) weights its two passes and draws no blend.
    let trans_diffuse = m.combiner.x > 84.5 && m.combiner.x < 85.5;
    let src_alpha = select(base_color.a, 1.0, (opaque_fade && !combined) || trans_diffuse);
    let faded_alpha = select(src_alpha * obj_fade, base_color.a, alpha_has_fade);
    var base = base_color;
    if (m.alpha_params.x >= 0.0) {
        if (base.a < m.alpha_params.x) {
            discard;
        }
        base.a = 1.0;
    }
    // The depth-prime twin (`M2UseZFill`) masks colour writes, so only the discards above shape its
    // depth and its fragment ends here. A compile-time cut, not a runtime return: naga's MSL
    // backend miscompiles a dead tail ("redefinition of '_tmp'").
#ifdef WOW_ZFILL
    var prime: WowFragOut;
    prime.color = vec4<f32>(0.0);
    return prime;
#else

    // A unified TRANS batch's two passes (below), kept apart so each takes its own fog: the lit
    // pass and the MOHD-ambient pass, weighted by MOCV.a (`trans_w`) and 1 − MOCV.a.
    var two_pass = false;
    var pass_lit = vec3<f32>(0.0);
    var pass_amb = vec3<f32>(0.0);
    var trans_w = 1.0;
    // The shadow-map scale the receive applied to `rgb`, re-applied to each pass, and a TRANS
    // batch's lit pass's own.
    var shade_k = 1.0;
    var shade_lit = 1.0;
    let highlight = select(vec3<f32>(0.0), wow_light.light_ambient.rgb, highlighted);
    let anim_tint = m.tint.rgb + wow_light.matanim[u32(m.anim_slots.y)].xyz;
#ifdef WOW_UNLIT_M2
    // An unlit M2 batch (`WowModelKey::unlit_m2`): the lit path's every term is discarded below
    // (`select(lit_rgb, unlit_rgb, is_emissive)`, no unified drawer, no shadow), so the pipeline
    // is compiled without it. Same pixels, a fraction of the ALU and registers.
    let is_wmo = false;
#ifdef VERTEX_COLORS
    var rgb = wow_m2_unlit(m2_tex, in.color.rgb, anim_tint, inst_tint, highlight);
#else
    var rgb = wow_m2_unlit(m2_tex, vec3<f32>(1.0), anim_tint, inst_tint, highlight);
#endif
#else
    // --- Lighting: the interpolated vertex light (`wow_lit_primary`) modulates the texel --------
    let is_wmo = m.model_flags.x > 0.5;
    let is_interior = m.model_flags.z > 0.5;
    var trans_a = 1.0;
#ifdef VERTEX_COLORS
    trans_a = in.color.a;
#endif
    // Gamma-space albedo: lighting runs on the authored byte values. `m.tint` plus its mat-anim
    // delta (`anim_tint`, above) is the animated M2Color tint.
    let albedo = base.rgb * anim_tint;
    // The texel's part of a TRANS batch's pass weight: its effect's alpha, 1 without one. An opaque
    // material has none: 12340 draws its Diffuse texture with alpha by Opaque (`0x7a94e4`-`0x7a94f3`,
    // `0x7acb5c`-`0x7acb6e`).
    let pass_a = select(1.0, base.a, combined);
    // An unlit batch replaces the lit path: fullbright, with only the highlight added (below).
    let is_emissive = m.model_flags.w > 0.5;
    // The pixel combiner: `tex × P`, P the clamped primary colour. The WMO branch divides Bevy's
    // MOCV fold back out of the texel, guarded; a dim channel's product is ~0 either way.
    var lit_rgb = albedo * in.lit_primary;
    // A highlighted model's primary colour has the M2Color in it already (`wow_lit_primary`).
    if (highlighted && !is_wmo) {
        lit_rgb = m2_tex * in.lit_primary;
    }
    // The baked pass's part of a TRANS batch's `lit_rgb`.
    var baked = vec3<f32>(0.0);
#ifdef VERTEX_COLORS
    if (is_wmo) {
        let vc = in.color.rgb;
        let tex_rgb = base.rgb / max(vc, vec3<f32>(1.0 / 255.0));
        lit_rgb = tex_rgb * m.tint.rgb * in.lit_primary;
        baked = tex_rgb * m.tint.rgb * vc * (1.0 - trans_a);
        if (is_interior && m.tint.w > 0.5 && m.tint.w < 1.5) {
            // INT: the reference's interior pixel shader, `tex·MOCV.rgb·(1 + 4·MOCV.a)` with only
            // the framebuffer's final clamp.
            lit_rgb = clamp(
                tex_rgb * m.tint.rgb * vc * (1.0 + 4.0 * trans_a),
                vec3<f32>(0.0),
                vec3<f32>(1.0),
            );
        }
        if (m.tint.w > 1.5 && m.wmo_unified.w < 0.5) {
            // A classic TRANS batch: each pass's weight is the pixel shader's alpha, the effect's
            // (`pass_a`) times MOCV.a, and the batch draws opaque, so where that alpha is clear the
            // baked pass alone shows. `lit_rgb` is weighted by MOCV.a alone.
            let baked_pass = tex_rgb * m.tint.rgb * vc;
            lit_rgb = mix(baked_pass, lit_rgb, pass_a);
            baked = baked_pass * (1.0 - trans_a * pass_a);
        }
    }
#endif
    // The unlit path: an M2's is `wow_m2_unlit`; a WMO keeps the plain modulate.
    var unlit_rgb = albedo * inst_tint;
    if (!is_wmo) {
#ifdef VERTEX_COLORS
        unlit_rgb = wow_m2_unlit(m2_tex, in.color.rgb, anim_tint, inst_tint, highlight);
#else
        unlit_rgb = wow_m2_unlit(m2_tex, vec3<f32>(1.0), anim_tint, inst_tint, highlight);
#endif
    }
    var rgb = select(lit_rgb, unlit_rgb, is_emissive);
    // MOHD 0x2, the unified drawer (`0x7a9380`, `MapObjU.wfx`). Its vertex program
    // `MapObjUDiffuse_T1` adds the MOCV M to the light at 127/255 (c28 = `0xff7f7f7f`, `0x7a8940`)
    // beside the halved emission (c29), V(L) = clamp(L·127/255 + M + e/2), and `MapObjDiffuse`
    // doubles it: out = 2·tex·V. The light by section (`0x7a8b10` modes, `0x7a9a66`): an exterior
    // group's batch the Direct/Ambient N·L, an UNLIT one the bare V = M; an interior group's the
    // MOHD ambient alone, a WINDOW batch the midpoint light. A TRANS batch of any group draws twice:
    // the lit pass (SrcAlphaOpaque, the scene fog, `0x7a9656`) weighted by MOCV.a, the MOHD-ambient
    // pass (InvSrcAlphaAdd, the group's fog, `0x7a96ea`) by 1 − a. Black fog is the fixed-function
    // fallback's alone (`0x7a9877`). The lit pass's V is the vertex's (`wow_lit_primary`).
    if (is_wmo && m.wmo_unified.w > 0.5) {
        // No MOCV adds no light: the unified vertex default is black (`0x7c86f7`).
        var mocv = vec4<f32>(0.0, 0.0, 0.0, 1.0);
        var tex_u = base.rgb;
#ifdef VERTEX_COLORS
        mocv = in.color;
        tex_u = wmo_tex.rgb;
#endif
        let k = 127.0 / 255.0;
        // The emission byte-saturates before the drawer halves it (`0x7a9547`).
        let e = 0.5 * clamp(m.sidn.rgb * wow_light.grade.x + highlight, vec3<f32>(0.0), vec3<f32>(1.0));
        let v_unlit = clamp(mocv.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        // The MOHD-ambient pass's light, its lamps added inside the clamp per vertex.
        let v_amb = clamp(
            (m.wmo_unified.rgb + in.wmo_amb_lamps) * k + mocv.rgb + e,
            vec3<f32>(0.0),
            vec3<f32>(1.0),
        );
        let v_lit = in.lit_primary;
        if (m.tint.w > 1.5) {
            // Each pass writes its own clamped colour; the blend sums them.
            two_pass = true;
            // The passes are weighted by the pixel shader's alpha, the effect's (`pass_a`) times
            // MOCV.a. The batch draws opaque, so where that alpha is clear the ambient pass alone
            // shows.
            trans_w = mocv.a * pass_a;
            pass_lit = clamp(
                2.0 * tex_u * select(v_lit, v_unlit, is_emissive),
                vec3<f32>(0.0),
                vec3<f32>(1.0),
            );
            pass_amb = clamp(2.0 * tex_u * v_amb, vec3<f32>(0.0), vec3<f32>(1.0));
            rgb = mix(pass_amb, pass_lit, trans_w);
        } else {
            let v = select(
                select(v_lit, v_unlit, is_emissive),
                select(v_amb, v_lit, m.sidn.w > 0.5),
                is_interior,
            );
            rgb = clamp(2.0 * tex_u * v, vec3<f32>(0.0), vec3<f32>(1.0));
        }
    }
    // The shadow maps on every lit batch but one flagged `0x100` (`clutter_fade.z` bit 16), an
    // additive one too (`0x81f282`-`0x81f2b5`; a map object's whatever its blend, `0x7a84d0`): the
    // primary colour scaled by 0.7 + 0.3·shadow, the shadow eased off edge-on to the sun. The rig
    // lane is off-world (glue scenes, `<Model>` panes) and the reference's shadow cache is the
    // world's, so its pipeline compiles the receive out: dead code that still costs registers.
#ifndef WOW_RIG_LANE
    if (!is_emissive && (u32(m.clutter_fade.z) & 65536u) == 0u) {
        // Detail doodads bind the empty plane `0xd431ac` (`0x874760`).
        let cutoff = select(wow_light.fog_params.z, 1e9, m.clutter_fade.w > 0.5);
        let cascaded = wow_light.shadow_mode.w > 0.5;
        // A TRANS batch, by a doorway, draws two passes: the lit one takes the outdoor maps, the
        // baked one the indoor map (`0x7a9613`, `0x7a9706`, `0x7acc73`, `0x7acddf`).
        let trans = is_wmo && m.tint.w > 1.5;
        // A body out of its room keeps its probe while its ambient ramps back to the sky's, but the
        // outdoor maps shade it at once: each draw marks a model by its node's class (`0x780d6a`),
        // and only a marked one takes the indoor map (`0x81f2a5`).
        var indoors = is_interior;
#ifndef WOW_MERGED_SLOT
        if (interior_prop) {
            indoors = wow_light.prop_probes[3u * ((fade_tag >> 6u) & 0x1fffu)].w < 0.5;
        }
#endif
        let shadow = wow_shadow::model_term(
            in.world_position.xyz,
            indoors || trans,
            cascaded,
            cutoff,
        );
        if (shadow < 1.0) {
            shade_k = wow_shadow::receive_scale(shadow, in.world_normal);
        }
        shade_lit = shade_k;
        if (trans) {
            let outdoors =
                wow_shadow::model_term(in.world_position.xyz, false, cascaded, cutoff);
            shade_lit = wow_shadow::receive_scale(outdoors, in.world_normal);
        }
        if (shade_lit != shade_k) {
            rgb = baked * shade_k + (rgb - baked) * shade_lit;
        } else if (shade_k < 1.0) {
            rgb = rgb * shade_k;
        }
    }
#endif
#endif // WOW_UNLIT_M2
    // An M2 Mod or Mod2x batch draws its texel times the blend identity: the reference zeroes its
    // tint·M2Color term and sets the primary colour to 1.0 (mode 5, `0x8202cb`) or 0.5 (mode 6,
    // `0x8202b8`), so neither the animated M2Color nor the body tint reaches it, and its program
    // leaves the alpha out of the colour (below).
    let is_mod = (u32(m.clutter_fade.z) & 128u) != 0u;
    let is_mod2x = (u32(m.clutter_fade.z) & 256u) != 0u;
    if ((is_mod || is_mod2x) && !is_wmo) {
        rgb = base.rgb * select(1.0, 0.5, is_mod2x);
    }

    // Fog by planar eye depth, as in terrain.wgsl. Per-batch colour policy (`clutter_fade.z`
    // bits 4-6, the M2 state setter): 0 scene, 1 black (additive), 2 white (Mod),
    // 3 grey (Mod2x), 4 unfogged (render flag 0x02). Tag bit 30, not the static `model_flags.z`,
    // selects the interior triple: WMO content by the per-group gate on the pushes
    //An entity M2 by its node's classification (`[node+0xc]`).
    // The combiner's added term follows the primary colour; the result clamps like the
    // reference's fixed-point output.
    if (two_pass) {
        // One effect stays bound for both passes (`0x7a95d2`): each pass writes its own clamped
        // colour with the effect's added term.
        let add = select(vec3<f32>(0.0), combine_add, combined);
        pass_amb = clamp(pass_amb * shade_k + add, vec3<f32>(0.0), vec3<f32>(1.0));
        pass_lit = clamp(pass_lit * shade_lit + add, vec3<f32>(0.0), vec3<f32>(1.0));
        rgb = mix(pass_amb, pass_lit, trans_w);
    } else if (combined) {
        rgb = clamp(rgb + combine_add, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    // The factors are the vertex stage's, interpolated ([`vertex_fog`]); the colour stays here.
    let fog_color = select(wow_light.fog_color, wow_light.wmo_fog_color, interior_fogged);
    let fog_policy = (u32(m.clutter_fade.z) >> 4u) & 7u;
    if (fog_color.w > 0.5 && fog_policy != 4u) {
        let factor = in.fog.x;
        var fog_rgb = fog_color.xyz;
        if (fog_policy == 1u) { fog_rgb = vec3<f32>(0.0); }
        else if (fog_policy == 2u) { fog_rgb = vec3<f32>(1.0); }
        else if (fog_policy == 3u) { fog_rgb = vec3<f32>(0.50196078); }
        rgb = mix(fog_rgb, rgb, factor);
        if (two_pass) {
            // The lit pass always takes the scene fog (mode 2), the ambient pass the group's.
            let lit_factor = in.fog.y;
            rgb = mix(
                mix(fog_rgb, pass_amb, factor),
                mix(wow_light.fog_color.xyz, pass_lit, lit_factor),
                trans_w,
            );
        }
    }


    var out: WowFragOut;
    // Output alpha is tex × fade. Opaque intent (`clutter_fade.z` bit 3) pins it to 1: a no-op
    // under correct pipeline state, and a guard for macOS/Metal with an extra camera, where an
    // opaque draw can bind a blending pipeline and show the BLP's garbage alpha.
    let opaque_intent = (u32(m.clutter_fade.z) & 8u) != 0u;
    // Additive (`clutter_fade.z` bit 2, the bit `specialize` keys the (ONE, ONE) blend on): the
    // alpha weight folds into the colour here, in gamma, as the reference weights its source.
    let is_additive = (u32(m.clutter_fade.z) & 4u) != 0u;
    var out_rgb = rgb;
    if (is_additive) {
        out_rgb = out_rgb * faded_alpha;
    }
    // Mod (bit 7) and Mod2x (bit 8) read no source alpha, and `Combiners_Mod` leaves alpha out of
    // the colour, so a fading batch keeps its whole strength until the cull at 0.0001 (`0x821ef0`),
    // the Visibility authority's. The alpha test every see-through M2 batch has, at 1/255
    // (`0xa45564`, set at `0x81ff88`), drops a wing sheet's clear texels, whose colour would
    // multiply here: they draw as the blend's identity, white or 0.5 grey.
    if ((is_mod || is_mod2x) && !is_wmo && faded_alpha < MULTIPLY_ALPHA_REF) {
        out_rgb = select(vec3<f32>(1.0), vec3<f32>(0.5), is_mod2x);
    }
    // Raw gamma out: blending happens in gamma like the reference's byte framebuffer; the frame
    // decodes once, in the FFXGlow combine.
    out.color = vec4<f32>(out_rgb, select(faded_alpha, 1.0, opaque_intent));
    return out;
#endif // WOW_ZFILL
}
