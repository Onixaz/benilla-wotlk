// Terrain splat shader: a custom vertex and fragment stage on Bevy's StandardMaterial. Blends up to
// four tiled layers by a per-chunk alpha map, lit as the reference's terrain shaders do, which draw
// a chunk's layers in one pass (`0x7d2d70`: `Terrain.bls`, and `Terrain1.bls` to `Terrain3.bls`):
//   diffuse  = clamp(ambient (row 1) + diffuse (row 0)·max(N·L, 0) + Σ point·att·N·L), evaluated
//     and clamped per vertex, Gouraud-interpolated, modulated 1× into each layer's texture before
//     the layers are blended; a layer with MCLY flag `0x80` takes none of it;
//   specular = clamp(row 9 · max(N·H, 0)^20) per vertex (local viewer), times the sheen mask (the
//     `_s` texture's per-texel alpha, blended like the colour), added after the modulate.
// Evaluated per pixel, or unmasked, the near-white row 9 would wash lit ground to cream.
//
// Bevy's `VertexOutput` has no slot for the interpolated specular, so the vertex transform and IO
// struct are our own and `main_pass_post_lighting_processing` is dropped; fog is in-shader.

#import bevy_pbr::{
    mesh_functions,
    view_transformations::position_world_to_clip,
    mesh_view_bindings::view,
}
#import benilla_assets::wow_shadow

// Bevy's `forward_io::Vertex` at Bevy's locations, the attributes every terrain cell carries, plus
// a vertex-colour map's MCCV at 14 (appended by `TerrainExtension::specialize`).
struct TerrainVertex {
    @builtin(instance_index) instance_index: u32,
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) uv_b: vec2<f32>,
    @location(5) color: vec4<f32>,
#ifdef TERRAIN_MCCV
    @location(14) mccv: vec4<f32>,
#endif
}

@group(#{MATERIAL_BIND_GROUP}) @binding(100) var layer_array: texture_2d_array<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(104) var alpha_array: texture_2d_array<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(105) var splat_samp: sampler;
@group(#{MATERIAL_BIND_GROUP}) @binding(110) var shadow_array: texture_2d_array<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(111) var env_cubes: texture_cube_array<f32>;

// Per-tile Vec4 uniforms, packed into one buffer (binding 106); the field order must match the Rust
// `TerrainExtension`. params.x = layer tiling factor; params.y = 1 on a big-alpha map; params.z = 1
// with a reflection base layer on the tile; params.w = 1 with a layer that slides or takes no light.
struct TerrainParams {
    params: vec4<f32>,
};
@group(#{MATERIAL_BIND_GROUP}) @binding(106) var<uniform> t: TerrainParams;

// The shared global light (`lighting::global_light`), updated in place once a frame; this mirrors
// its row layout, which must match.
struct WowLight {
    light_ambient: vec4<f32>, // rgb = row 1 ambient; w = the character ambient (unread here).
    light_diffuse: vec4<f32>, // rgb = row 0 sun diffuse; w = clamp-light flag (>0.5 ⇒ saturate).
    light_sun: vec4<f32>,     // xyz = world-space sun travel direction (to-light = −xyz); w unused.
    light_spec: vec4<f32>,    // rgb = row 9 specular color; w = shininess (20). rgb == 0 disables.
    fog_color: vec4<f32>,     // rgb = row 7 fog (raw, gamma 0..1); w = enable (>0.5 ⇒ blend).
    fog_params: vec4<f32>,    // x = fog_start yd; y = fog_end yd; z = shadow cutoff; w = farclip wall.
    // The slides' texture offsets at speed 1, two directions a row (`GroundSlide::rows`).
    slide: array<vec4<f32>, 4>, // rows 6-9
    _unused: array<vec4<f32>, 2>, // rows 10-11.
    shadow_mode: vec4<f32>,   // row 12: w = mode 5.
    _water: array<vec4<f32>, 4>, // rows 13-16: liquid swatches, unread by terrain.
    grade: vec4<f32>,         // row 17: reserved, layout only.
    _wmo_fog: vec4<f32>,      // row 18: interior fog, unread by terrain.
    // Row 19: xy interior fog, unread here; z = `specular` (Terrain Highlights) on; w = 1 at
    // Terrain Texture Low, the half-size alpha and shadow maps (`global_light::build_light_data`).
    terrain_opts: vec4<f32>,
    // The dynamic point-light table (`global_light::build_light_data`): row 20 `.x` = live count,
    // then two rows per light, `[pos.xyz, range]` and `[rgb, 0]`.
    point_count: vec4<f32>,
    points: array<vec4<f32>, 512>,
};
@group(#{MATERIAL_BIND_GROUP}) @binding(90) var<storage, read> wow_light: WowLight;

// The vertex-to-fragment payload; `specular` is clamped per vertex, then Gouraud-interpolated.
struct TerrainVsOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) world_position: vec4<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) uv_b: vec2<f32>,
    // Flat: it carries whole numbers, the same on every vertex of a chunk.
    @location(4) @interpolate(flat) color: vec4<f32>,
    @location(5) specular: vec3<f32>,
    // The Gouraud diffuse, summed and clamped per vertex as the reference does: an over-gamut light
    // (a carried torch is (1.4, 0.87, 0.40)) saturates one vertex and falls off linearly from it,
    // where clamping per pixel would pin a wide plateau at white.
    @location(6) primary: vec3<f32>,
    // A reflection base layer's cube lookup, generated per vertex as the reference's texgen is.
    @location(7) env_dir: vec3<f32>,
    // The scene fog's factor ([`vertex_fog`]), per vertex as `Terrain.bls` writes
    // `result.fogcoord`, then interpolated.
    @location(1) fog: f32,
}

// Terrain's point-light candidacy half-width (yd): `w + 10`, `w` being the chunk's bounding-sphere
// radius `sqrt(2·16.666666² + (zExtent/2)²)`, 23.570166 on flat ground.
// This takes the flat `w` everywhere, so steep chunks gather slightly narrower than the reference;
// the lights that differ are 33 yd out or more, where att ≈ 0.02.
const TERRAIN_REACH: f32 = 33.570166;

// Terrain Texture Low: a chunk's 64² alpha or shadow map as the reference's half-size copy, which
// keeps texels 0, 2, …, 60 and 63 of rows 0, 2, …, 60 and 63 (`0x7b8c70` and its siblings: the
// last column after the stride loop's `x++`, the last row after the extra row skip at
// `y == size − 4`). An unfixed map's texel 63 is its fixed-up copy of 62, which `0x7b8620` reads
// instead, so 63 serves both. Sampled as the device's bilinear clamp-to-edge read of that 32² copy
// at the full map's coordinates. Level 0 is the arrays' only mip.
fn half_map(tex: texture_2d_array<f32>, uv: vec2<f32>, layer: i32) -> vec4<f32> {
    let p = uv * 32.0 - 0.5;
    let base = floor(p);
    let f = p - base;
    // Clamp-to-edge clamps each tap on its own: below the first texel centre (`base` −1) both
    // taps are texel 0, not texels 0 and 1, which drew a seam strip along every chunk's near edges.
    let i0 = clamp(vec2<i32>(base), vec2<i32>(0), vec2<i32>(31));
    let i1 = clamp(vec2<i32>(base) + vec2<i32>(1), vec2<i32>(0), vec2<i32>(31));
    let src = vec4<i32>(
        select(i0.x * 2, 63, i0.x == 31),
        select(i1.x * 2, 63, i1.x == 31),
        select(i0.y * 2, 63, i0.y == 31),
        select(i1.y * 2, 63, i1.y == 31),
    );
    let t00 = textureLoad(tex, vec2<i32>(src.x, src.z), layer, 0);
    let t10 = textureLoad(tex, vec2<i32>(src.y, src.z), layer, 0);
    let t01 = textureLoad(tex, vec2<i32>(src.x, src.w), layer, 0);
    let t11 = textureLoad(tex, vec2<i32>(src.y, src.w), layer, 0);
    return mix(mix(t00, t10, f.x), mix(t01, t11, f.x), f.y);
}

// The dynamic point-light term. The reference commits at most three point lights per draw, the
// nearest by squared distance to the receiving unit, into GL slots 1-3; terrain's unit is the MCNK
// chunk, so `anchor` is its cell centre. Candidacy is a 20-yd spatial-hash sweep over
// `[floor((c - w - 10)/20), floor((c + w + 10)/20)]`, a Chebyshev box (`w` is `chunk+0x68`,
// copied) of half-width `w + 10`, at least `TERRAIN_REACH`. A committed light is
// diffuse only (the ambient and specular slots are zeroed), falls off as
// `1/(0.7·d + 0.03·d²)` on the vertex normal, and has no distance cutoff. The M2 lane in
// wow_model.wgsl uses the packed per-light range: the lanes differ on purpose.
fn point_light_sum(P: vec3<f32>, N: vec3<f32>, anchor: vec3<f32>) -> vec3<f32> {
    let count = u32(wow_light.point_count.x);
    var sel = array<u32, 3>(0u, 0u, 0u);
    var sd = array<f32, 3>(1e30, 1e30, 1e30);
    for (var i = 0u; i < count; i = i + 1u) {
        let pos_range = wow_light.points[2u * i];
        let dv = pos_range.xyz - anchor;
        let d2 = dot(dv, dv);
        // The hash sweep is horizontal (the grid keys on WoW x/y = Bevy z/x) and has no vertical
        // bound; ranking below is the full 3-D distance, as the reference does.
        if (max(abs(dv.x), abs(dv.z)) > TERRAIN_REACH) {
            continue;
        }
        if (d2 < sd[0]) {
            sd[2] = sd[1]; sel[2] = sel[1];
            sd[1] = sd[0]; sel[1] = sel[0];
            sd[0] = d2; sel[0] = i;
        } else if (d2 < sd[1]) {
            sd[2] = sd[1]; sel[2] = sel[1];
            sd[1] = d2; sel[1] = i;
        } else if (d2 < sd[2]) {
            sd[2] = d2; sel[2] = i;
        }
    }
    var sum = vec3<f32>(0.0);
    for (var s = 0u; s < 3u; s = s + 1u) {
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

// The MCNK chunk cell centre under a world point: the reference's light anchor, the chunk's world
// AABB centre at chunk `+0x5c..0x64`. The grid is fixed world-wide (chunk
// 533.33333/16 yd, half-extent 32 tiles) and symmetric, and WoW x/y are Bevy −z/−x, so snapping
// Bevy x/z lands on the same cells; wow_model.wgsl mirrors it for clutter.
// The anchor height is the vertex's own y, not the chunk's mid-height `(minH + maxH)/2`, so on
// relief one chunk's vertices can select different lights: the per-chunk constant is not plumbed
// to the vertex stage. On flat ground the two agree.
fn mcnk_cell_anchor(P: vec3<f32>) -> vec3<f32> {
    let cell = 533.33333 / 16.0;
    let half = 32.0 * 533.33333;
    let ix = floor((half + P.x) / cell);
    let iz = floor((half + P.z) / cell);
    return vec3<f32>((ix + 0.5) * cell - half, P.y, (iz + 0.5) * cell - half);
}

// WoW axes from Bevy's: x north is −z, y west is −x, z up is y.
fn to_wow(b: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(-b.z, -b.x, b.y);
}

// The cube lookup of an MCLY `0x400` base layer, which `Terrain0_env.bls` samples as a CUBE: GL
// reflection-map texgen `reflect(normalize(P − eye), N)` in the reference's eye space, world-aligned
// with the camera at the origin, then the layer texture matrix (`0x7d06b0`): x and y swapped, the
// camera-to-chunk-origin offset added, scaled by −geoToTex, of which a cube reads only the sign.
// The origin is the chunk's NW corner, from its UV; its height is the vertex's, where the reference
// keeps the MCNK base, which is the surface on the flat ice these layers paint.
fn env_cube_dir(world: vec3<f32>, normal: vec3<f32>, uv: vec2<f32>) -> vec3<f32> {
    let chunk_yd = 533.33333 / 16.0;
    let p = to_wow(world);
    let eye = to_wow(view.world_position.xyz);
    let r = reflect(normalize(p - eye), to_wow(normal));
    let origin = vec3<f32>(p.x + uv.y * chunk_yd, p.y + uv.x * chunk_yd, p.z);
    let q = r + eye - origin;
    return -vec3<f32>(q.y, q.x, q.z);
}

@vertex
fn vertex(in: TerrainVertex) -> TerrainVsOut {
    var out: TerrainVsOut;
    let world_from_local = mesh_functions::get_world_from_local(in.instance_index);
    out.world_position =
        mesh_functions::mesh_position_local_to_world(world_from_local, vec4<f32>(in.position, 1.0));
    out.clip_position = position_world_to_clip(out.world_position.xyz);
    // Pack planar eye-Z in world_position.w so the fragment skips two mat4x4 multiplies.
    out.world_position.w = -(view.view_from_world * vec4<f32>(out.world_position.xyz, 1.0)).z;
    out.fog = vertex_fog(out.world_position.w);
    let world_normal = mesh_functions::mesh_normal_local_to_world(in.normal, in.instance_index);
    out.uv = in.uv;
    out.uv_b = in.uv_b;
    out.color = in.color;

    // Sun specular per vertex: white material, row-9 colour, shininess `light_spec.w` (20), local
    // viewer; clamped here, then Gouraud-interpolated.
    let n = normalize(world_normal);
    out.env_dir = env_cube_dir(out.world_position.xyz, n, in.uv);
    let l = -normalize(wow_light.light_sun.xyz); // to-light (the sun travels along +light_sun)
    let v = normalize(view.world_position.xyz - out.world_position.xyz); // to-eye (local viewer)
    let h = normalize(l + v);
    let ndoth = max(dot(n, h), 0.0);
    out.specular = clamp(wow_light.light_spec.rgb * pow(ndoth, wow_light.light_spec.w), vec3<f32>(0.0), vec3<f32>(1.0));

    // The whole diffuse sum on the MCNR normal, clamped per vertex: ambient, sun N·L, and the
    // chunk's three nearest point lights with their over-gamut colours raw.
    let ndotl = max(dot(n, l), 0.0);
    let points = point_light_sum(out.world_position.xyz, n, mcnk_cell_anchor(out.world_position.xyz));
    out.primary = clamp(
        wow_light.light_ambient.rgb + wow_light.light_diffuse.rgb * ndotl + points,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
#ifdef TERRAIN_MCCV
    // `Terrain.bls` permutation 4 scales the clamped sum by the MCCV colour where permutation 0
    // takes 0.5, and the fragment doubles both: 127 is neutral, below darkens, above brightens.
    out.primary *= in.mccv.rgb * 2.0;
#endif
    return out;
}

// The reference's fog curve, as every world vertex program computes it from its fog constants
// (`Terrain.bls` c12; the models' c30, which the fog setter builds from start, end and rate at
// `0x873210` and uploads at `0x8733cb`): the linear factor `(end - z) / (end - start)` clamped to
// [0, 1], raised to the rate (row 20; 0 reads as 1). The reference computes it per vertex and its
// pixel programs take it interpolated, so a triangle crossing the fog's start or end, or under a
// rate other than 1, fogs by its corners' factors, not by the curve of the interpolated depth.
fn fog_curve(span: vec2<f32>, rate: f32, eye_z: f32) -> f32 {
    let linear = clamp((span.y - eye_z) / max(span.y - span.x, 0.001), 0.0, 1.0);
    let r = select(1.0, rate, rate > 0.0);
    return select(pow(linear, r), linear, r == 1.0);
}

// One vertex's fog factor at planar eye depth `eye_z`: the scene fog by its rate.
fn vertex_fog(eye_z: f32) -> f32 {
    return fog_curve(wow_light.fog_params.xy, wow_light.point_count.z, eye_z);
}

// A layer's flags in `color`, above its array index (`ChunkShading::color`).
const LAYER_FLAG_SCALE: i32 = 4096;
// MCLY flags: `0x40` slides, `0x80` takes no light.
const LAYER_SLIDES: i32 = 0x40;
const LAYER_UNLIT: i32 = 0x80;
// The divisors of a slide by MCLY bits 3 to 5 (`0xaf14f8`).
const SLIDE_SPEEDS = array<f32, 8>(64.0, 48.0, 32.0, 16.0, 8.0, 4.0, 2.0, 1.0);

// What a sliding layer adds to its texture coordinates (`0x7d2ea5`): the offset of its direction
// (bits 0 to 2) over its speed.
fn slide_offset(flags: i32) -> vec2<f32> {
    let direction = flags & 7;
    let pair = wow_light.slide[direction / 2];
    var speeds = SLIDE_SPEEDS;
    return select(pair.xy, pair.zw, (direction & 1) == 1) / speeds[(flags >> 3u) & 7];
}

// The light on a layer: none on an unlit one, whose texture stays as it is (`Terrain1.bls`
// permutations 16 to 31).
fn layer_light(flags: i32, primary: vec3<f32>) -> vec3<f32> {
    return select(primary, vec3<f32>(1.0), (flags & LAYER_UNLIT) != 0);
}

// One planar layer's texel, slid and lit; `.a` is the sheen mask, which no flag touches.
fn layer_texel(
    index: i32,
    flags: i32,
    tiled: vec2<f32>,
    ddx: vec2<f32>,
    ddy: vec2<f32>,
    primary: vec3<f32>,
) -> vec4<f32> {
    var uv = tiled;
    if ((flags & LAYER_SLIDES) != 0) {
        uv += slide_offset(flags);
    }
    let texel = textureSampleGrad(layer_array, splat_samp, uv, index, ddx, ddy);
    return vec4<f32>(texel.rgb * layer_light(flags, primary), texel.a);
}

@fragment
fn fragment(in: TerrainVsOut) -> @location(0) vec4<f32> {
    let eye_z = in.world_position.w;
    // The far-clip wall: the reference clips the detailed world per pixel at its far plane
    // (`farclip`, about 777 yd). Discard beyond `fog_params.w` (0 disables) on planar eye-Z. Off on
    // a cell wholly inside the wall (`benilla_world::far_wall`).
#ifdef WOW_FAR_WALL
    if (wow_light.fog_params.w > 0.0 && eye_z > wow_light.fog_params.w) {
        discard;
    }
#endif

    // Per-chunk array indices baked per vertex, COLOR the 4 layers and UV1.x the alpha; constant
    // across a chunk, so they interpolate back to the integer. A layer's flags are above its index,
    // and only a tile with a flagged layer takes them apart.
    var li = vec4<i32>(round(in.color));
    var flags = vec4<i32>(0);
    if (t.params.w > 0.5) {
        let word = abs(li);
        flags = word / LAYER_FLAG_SCALE;
        let index = word % LAYER_FLAG_SCALE;
        li = select(index, -index, li < vec4<i32>(0));
    }
    let ai = i32(round(in.uv_b.x));

    let tiled = in.uv * t.params.x;
    // Compute explicit gradients once in uniform control flow, scaled by render-scale mip_bias,
    // so only non-zero splat layers sample `layer_array`.
    let lod_scale = exp2(view.mip_bias);
    let ddx = dpdx(tiled) * lod_scale;
    let ddy = dpdy(tiled) * lod_scale;

    // The alpha and shadow maps (one untiled 64² grid per chunk) share the layers' repeat sampler,
    // so a linear footprint at a chunk edge would wrap to the far edge; a half-texel inset clamps.
    let auv = clamp(in.uv, vec2<f32>(0.5 / 64.0), vec2<f32>(1.0 - 0.5 / 64.0));
    let low = wow_light.terrain_opts.w > 0.5;
    var a: vec4<f32>;
    if (low) {
        a = half_map(alpha_array, auv, ai);
    } else {
        a = textureSampleLevel(alpha_array, splat_samp, auv, ai, 0.0);
    }

    let primary = in.primary;
    // `.a` is the `_s` texture's sheen mask, 0 without an `_s`. A negative base index names a
    // reflection cube (`-1 - index`); `t.params.z` is uniform per tile so tiles without cubes
    // skip the cubemap sample completely.
    var s0 = layer_texel(max(li.x, 0), flags.x, tiled, ddx, ddy, primary);
    if (t.params.z > 0.5) {
        // A cube's lookup has no offset to slide (`Terrain.bls`), but the light flag holds for it.
        let env0 =
            textureSampleBias(env_cubes, splat_samp, in.env_dir, max(-li.x - 1, 0), view.mip_bias);
        s0 = select(s0, vec4<f32>(env0.rgb * layer_light(flags.x, primary), env0.a), li.x < 0);
    }

    // The splat, over layers already lit. On a big-alpha map the layers are a weighted sum: the base
    // pass scales layer 0 by `1 − saturate(a.r + a.g + a.b)` and each later pass adds its layer times
    // its own weight (`GxBlend_NoAlphaAdd`, `0x7d13f0`). Otherwise each layer lerps over the result
    // so far (`GxBlend_Alpha`, `0x7d1ad0`). The `.a` sheen mask blends with the colour's weights (the
    // fragment program's `secondary · texture[0].w`).
    var texel: vec4<f32>;
    if (t.params.y > 0.5) {
        let base_w = 1.0 - saturate(a.r + a.g + a.b);
        texel = s0 * base_w;
        if (a.r > 0.0) {
            texel += layer_texel(li.y, flags.y, tiled, ddx, ddy, primary) * a.r;
        }
        if (a.g > 0.0) {
            texel += layer_texel(li.z, flags.z, tiled, ddx, ddy, primary) * a.g;
        }
        if (a.b > 0.0) {
            texel += layer_texel(li.w, flags.w, tiled, ddx, ddy, primary) * a.b;
        }
    } else {
        texel = s0;
        if (a.r > 0.0) {
            texel = mix(texel, layer_texel(li.y, flags.y, tiled, ddx, ddy, primary), a.r);
        }
        if (a.g > 0.0) {
            texel = mix(texel, layer_texel(li.z, flags.z, tiled, ddx, ddy, primary), a.g);
        }
        if (a.b > 0.0) {
            texel = mix(texel, layer_texel(li.w, flags.w, tiled, ddx, ddy, primary), a.b);
        }
    }
    let lit = texel.rgb;
    let specmask = texel.a;

    // MCSH baked shadow. With `pixelShaders` and `specular` on, terrain is one pass through
    // `terrainp_s.bls`, which reads the MCSH bit from the blend texture's alpha (1 lit, 0 shadowed)
    // and uses it twice, below; with them off the reference draws a separate ambient-tint overlay.
    // Our `shadow_array` is 255 shadowed, 0 lit; a chunk with no MCSH map (`uv_b.y < 0`) is lit.
    var shadow_lit = 1.0;
    let si = in.uv_b.y;
    if (si >= 0.0) {
        var mcsh: f32;
        if (low) {
            mcsh = half_map(shadow_array, auv, i32(round(si))).r;
        } else {
            mcsh = textureSampleLevel(shadow_array, splat_samp, auv, i32(round(si)), 0.0).r;
        }
        shadow_lit = 1.0 - mcsh;
    }
    // The shadow maps' receive, without the model programs' grazing fade.
    shadow_lit = wow_shadow::terrain_term(
        in.world_position.xyz,
        shadow_lit,
        wow_light.shadow_mode.w > 0.5,
    );

    // The `terrainp_s.bls` combine, then an LDR clamp:
    //   diffuse  = lit layers · (0.3·shadow + 0.7)       (a flat −30% in shadow, no tint)
    //   specular = sheen · mask · shadow                 (none in shadow)
    let diffuse_term = lit * (0.3 * shadow_lit + 0.7);
    // Terrain Highlights off draws no sheen (the map's specular flag, `0x7bd8a0`).
    let spec_term = in.specular * specmask * shadow_lit * wow_light.terrain_opts.z;
    var tuned = clamp(diffuse_term + spec_term, vec3<f32>(0.0), vec3<f32>(1.0));

    // Gamma-space fog on planar eye-Z, as the reference computes `fogcoord`, not radial distance,
    // through its curve ([`fog_curve`]) per vertex, interpolated.
    if (wow_light.fog_color.w > 0.5) {
        let factor = in.fog;
        tuned = mix(wow_light.fog_color.xyz, tuned, factor);
    }

    // Raw gamma out: the framebuffer holds gamma bytes and blends in gamma like the reference's;
    // the frame's one decode is the FFXGlow combine.
    return vec4<f32>(tuned, 1.0);
}
