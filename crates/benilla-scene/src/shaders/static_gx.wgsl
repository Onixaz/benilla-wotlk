// The retained static-world pass: `wow_model.wgsl`'s shading for statics that never fade or
// animate (ADT doodads, WMO groups, interior M2 props), with per-vertex flag words and a per-item
// record in place of materials. `StaticGx::divert` admits opaque and alpha-tested batches with no
// env map and no depth flags. The light prefix, helpers and lighting lanes copy `wow_model.wgsl`'s
// and must stay in sync: naga_oil cannot import functions that use another module's bindings.

// Group 0 follows bevy's mesh view numbering for what it shares (the view at 0, the lights at 1,
// the directional shadow maps at 5 and 6), so the shadow-map receive imports as on the entity path.
#import bevy_pbr::mesh_view_bindings::view
#import benilla_assets::wow_shadow

// Prefix of lighting::global_light's buffer; field order in sync with it and wow_model.wgsl.
struct WowLight {
    light_ambient: vec4<f32>,
    light_diffuse: vec4<f32>,
    light_sun: vec4<f32>,
    light_spec: vec4<f32>,
    fog_color: vec4<f32>,
    fog_params: vec4<f32>,
    _unused: array<vec4<f32>, 6>,
    shadow_mode: vec4<f32>,
    _water: array<vec4<f32>, 4>,
    grade: vec4<f32>,
    wmo_fog_color: vec4<f32>,
    wmo_fog_params: vec4<f32>,
    point_count: vec4<f32>,
    points: array<vec4<f32>, 512>,
    // lighting::prop_probes: 8192 slots of 3 rows; the buffer's regions past the lamps are not
    // mirrored.
    prop_probes: array<vec4<f32>, 24576>,
    // lighting::group_lamps: 8192 slots of 8 rows, a WMO group's lamps.
    wmo_lamps: array<vec4<f32>, 65536>,
}
@group(0) @binding(32) var<storage, read> wow_light: WowLight;

// Per-cell state (static_gx/render.rs `cell_layout`).
struct GxCell {
    origin: vec4<f32>, // xyz = the bake's recentring origin
}
@group(1) @binding(0) var<uniform> cell: GxCell;
// The per-item records, indexed by the vertex word's low 16 bits: x the texture-array layer | the
// WMO batch order << 16 (0 on cells), y a unified WMO item's MOHD ambient r|g<<8|b<<16 with bit 24
// set (MOHD 0x2), z the MOMT SIDN colour r|g<<8|b<<16 in gamma bytes, w flags:
// bit 0 exile kill, bits 1..=13 the interior-prop probe slot (a WMO item: its group-lamp slot),
// bit 14 interior fog.
@group(1) @binding(1) var<storage, read> recs: array<vec4<u32>>;
@group(1) @binding(2) var tex_array: texture_2d_array<f32>;
// Repeat and clamp model-albedo samplers: trilinear, aniso 8, the same as the entity path's.
@group(1) @binding(3) var samp_repeat: sampler;
@group(1) @binding(4) var samp_clamp: sampler;

// Vertex word bits; keep in sync with static_gx/mod.rs WORD_*.
const WORD_WRAP_X: u32 = 65536u;    // 1 << 16
const WORD_WRAP_Y: u32 = 131072u;   // 1 << 17
const WORD_UNLIT: u32 = 262144u;    // 1 << 18
const WORD_FOG_OFF: u32 = 524288u;  // 1 << 19
const WORD_SHADE_LIT: u32 = 1048576u; // 1 << 20: ShadeSel::Lit, which no static carries
const WORD_TEXTURED: u32 = 2097152u;  // 1 << 21
// The WMO lane: the entity path's per-material facts as bits.
const WORD_WMO: u32 = 4194304u;        // 1 << 22: model_flags.x, a WMO surface
const WORD_INTERIOR: u32 = 8388608u;   // 1 << 23: model_flags.z, an interior group
const WORD_CLASS_INT: u32 = 16777216u; // 1 << 24: tint.w == 1, an INT batch
const WORD_CLASS_TRANS: u32 = 33554432u; // 1 << 25: tint.w == 2, a TRANS batch
const WORD_WINDOW: u32 = 67108864u;    // 1 << 26: sidn.w, the WINDOW midpoint light
const WORD_HAS_VC: u32 = 134217728u;   // 1 << 27: the batch authors vertex colours
// INTERIOR without WMO is an interior M2 prop, the entity shader's `interior_prop =
// flags.z && !flags.x`: probe lighting, interior fog.
const WORD_MATTE: u32 = 268435456u;    // 1 << 28: ShadeSel::Matte, fixed intensity 1.0

const WORD_UNSHADED: u32 = 536870912u; // 1 << 29: M2 render flag 0x100, lit but takes no shadow map

// The alpha-test cutout reference 224/255, as wow_model.wgsl's VANILLA_ALPHA_KEY.
const VANILLA_ALPHA_KEY: f32 = 0.8784314;
// The shadow casters' own, 128/255 (`0x82da8f`), as wow_model_shadow.wgsl's CASTER_ALPHA_KEY.
const CASTER_ALPHA_KEY: f32 = 0.5019608;

// ---- mirrored law (wow_model.wgsl) ----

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

// The lamps a WMO item's group keeps, at P: up to four, picked on the CPU from every lamp in the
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
// `light_test.wmo`. `world` and `window` are the two lights before the lamps; wow_model.wgsl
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
// without any keeps its ambient exactly. wow_model.wgsl has the same function.
fn wmo_amb_lamps(ambient: vec3<f32>, lamps: vec3<f32>) -> vec3<f32> {
    return clamp(ambient + lamps, vec3<f32>(0.0), vec3<f32>(1.0)) - ambient;
}

// ---- the pass ----

struct GxVertex {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) word: u32,
    @location(4) anchor: vec3<f32>,
    // MOCV or the baked constant tint; white where the batch authors none (WORD_HAS_VC).
    @location(5) color: vec4<f32>,
}

struct GxVsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) world_position: vec4<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) @interpolate(flat) word: u32,
    // The lit primary colour (`gx_lit_primary`), per vertex as wow_model.wgsl's `lit_primary`.
    @location(4) lit_primary: vec3<f32>,
    @location(5) color: vec4<f32>,
    // A unified WMO item's lamps in its MOHD-ambient pass, as wow_model.wgsl's `wmo_amb_lamps`.
    @location(6) amb_lamps: vec3<f32>,
    // The fog factors (`vertex_fog`), per vertex as the reference's programs write
    // `result.fogcoord`, then interpolated: x the item's own fog, y the scene fog of a unified
    // TRANS item's lit pass.
    @location(7) fog: vec2<f32>,
}

@vertex
fn vertex(v: GxVertex) -> GxVsOut {
    var out: GxVsOut;
    // Exile kill bit (record w bit 0): every vertex of the item collapses to one point, so its
    // triangles are zero-area and rasterize nothing; triangles never span items.
    if ((recs[v.word & 0xffffu].w & 1u) != 0u) {
        out.position = vec4<f32>(0.0, 0.0, 2.0, 1.0);
        out.world_position = vec4<f32>(0.0);
        out.world_normal = vec3<f32>(0.0, 1.0, 0.0);
        out.uv = vec2<f32>(0.0);
        out.word = v.word;
        out.lit_primary = vec3<f32>(0.0);
        out.color = vec4<f32>(1.0);
        out.amb_lamps = vec3<f32>(0.0);
        out.fog = vec2<f32>(1.0);
        return out;
    }
    // Camera-relative for f32 precision: the recentred vertex plus (cell origin - camera).
    let p_cam = v.position + (cell.origin.xyz - view.world_position);
    let world = v.position + cell.origin.xyz;
    let view_rot = mat3x3<f32>(
        view.view_from_world[0].xyz,
        view.view_from_world[1].xyz,
        view.view_from_world[2].xyz,
    );
    let view_pos = view_rot * p_cam;
    // Pack planar eye-Z in world_position.w so the fragment skips a mat4x4 multiply.
    out.world_position = vec4<f32>(world, -view_pos.z);
    out.position = view.clip_from_view * vec4<f32>(view_pos, 1.0);
    // Authored MOBA batch order (record x high half, 0 on cells): a later coplanar batch wins
    // reverse-Z GreaterEqual in any draw order, because the draw sort does not keep authored order.
    out.position.z *= 1.0 + f32(recs[v.word & 0xffffu].x >> 16u) * 1.1920929e-7;
    out.world_normal = v.normal;
    out.uv = v.uv;
    out.word = v.word;
    out.color = v.color;
    // The point lights (wow_model.wgsl): a model's four nearest to its placement origin, interior
    // props too; a WMO item's its group's four, by the slot in its record (`0x7964a0`).
    let rec = recs[v.word & 0xffffu];
    var point_lit = vec3<f32>(0.0);
    if ((v.word & WORD_WMO) != 0u) {
        point_lit = wmo_lamp_sum(world, v.normal, (rec.w >> 1u) & 0x1fffu);
    } else {
        point_lit = point_light_sum(world, v.normal, v.anchor, 4u);
    }
    out.lit_primary = gx_lit_primary(v.word, rec, v.normal, point_lit, v.color);
    // The unified drawer's MOHD-ambient pass takes the lamps inside its clamp (`0x7a8b10` mode 3).
    let amb = vec3<f32>(f32(rec.y & 0xffu), f32((rec.y >> 8u) & 0xffu), f32((rec.y >> 16u) & 0xffu))
        / 255.0;
    out.amb_lamps = wmo_amb_lamps(amb, point_lit);
    // The interior triple keys on the per-frame record bit 14, not `WORD_INTERIOR`: the client
    // sets it per group.
    out.fog = vertex_fog((rec.w & 16384u) != 0u, -view_pos.z);
    return out;
}

// The lit primary colour of one vertex: wow_model.wgsl's `wow_lit_primary` (which cites the
// reference's vertex programs) over this pass's flag words. The fragment modulates the texel by it.
// A unified WMO item (MOHD 0x2) gets its lit pass's V instead.
fn gx_lit_primary(
    word: u32,
    rec: vec4<u32>,
    normal: vec3<f32>,
    point_lit: vec3<f32>,
    color: vec4<f32>,
) -> vec3<f32> {
    // Both faces light from the submitted normal (no GL_LIGHT_MODEL_TWO_SIDE in the reference).
    // A zero normal lights with the ambient alone.
    let n_lit = wow_normalize(normal);
    let L = -normalize(wow_light.light_sun.xyz);
    let ndotl = max(dot(n_lit, L), 0.0);
    let lit_nl = clamp(
        wow_light.light_ambient.rgb + wow_light.light_diffuse.rgb * ndotl,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    let has_vc = (word & WORD_HAS_VC) != 0u;
    let vc = select(vec4<f32>(1.0), color, has_vc);
    let window = (word & WORD_WINDOW) != 0u;
    // WINDOW (MOMT 0x20), interior drawer only: GL_LIGHT0 becomes the Direct/Ambient
    // midpoint pair, ambient +16/255 saturating.
    let window_mid = 0.5 * (wow_light.light_ambient.rgb + wow_light.light_diffuse.rgb);
    let window_light = window_mid + vec3<f32>(16.0 / 255.0) + window_mid * ndotl;
    let sidn_rgb = vec3<f32>(
        f32(rec.z & 0xffu),
        f32((rec.z >> 8u) & 0xffu),
        f32((rec.z >> 16u) & 0xffu),
    ) / 255.0;
    if ((word & WORD_WMO) != 0u) {
        if ((rec.y & 16777216u) != 0u) {
            // A unified WMO item (MOHD 0x2): the lit pass's V(L) = clamp(L·127/255 + M + e/2).
            // No MOCV adds no light.
            let mocv = select(vec3<f32>(0.0), color.rgb, has_vc);
            let e = 0.5 * sidn_rgb * wow_light.grade.x;
            // The lit pass: a lit light, the lamps inside its clamp.
            let lit_a = clamp(select(lit_nl, window_light, window) + point_lit, vec3<f32>(0.0), vec3<f32>(1.0));
            return clamp(lit_a * (127.0 / 255.0) + mocv + e, vec3<f32>(0.0), vec3<f32>(1.0));
        }
        // ---- WMO surfaces: wow_model.wgsl's is_wmo branch ----
        let interior = (word & WORD_INTERIOR) != 0u;
        let class_int = (word & WORD_CLASS_INT) != 0u;
        let class_trans = (word & WORD_CLASS_TRANS) != 0u;
        let trans_a = vc.a; // 1.0 where no MOCV is authored
        // Interior batch classes: INT is unlit (the bake is the room's light), TRANS lerps lit
        // to bake by MOCV alpha, EXT is plain lit_nl. Exterior groups take lit_nl at sun scale 1,
        // no terrain shade (prog 198/VS 151).
        let lit_wmo = wmo_section_light(
            lit_nl,
            window_light,
            point_lit,
            interior,
            window,
            class_int,
            class_trans,
            trans_a,
        );
        // SIDN night glow (MOMT 0x10): authored emissive × night fraction, an emission term
        // inside the clamp and never MOCV-multiplied; zero on INT, MOCV-alpha weighted on TRANS.
        var sidn_w = 1.0;
        if (interior) {
            if (class_trans) {
                sidn_w = trans_a;
            } else if (class_int) {
                sidn_w = 0.0;
            }
        }
        let sidn_e = sidn_rgb * (wow_light.grade.x * sidn_w);
        // GL_COLOR_MATERIAL: MOCV multiplies the lit terms inside the clamp; emission adds beside.
        return clamp(vc.rgb * lit_wmo + sidn_e, vec3<f32>(0.0), vec3<f32>(1.0));
    }
    // ---- models: wow_model.wgsl's one direct light, then the points, in one clamp ----
    // An exterior doodad takes the sun at intensity 0.5 Shaded (MCSH) or 1.0 Matte; Lit's 2.5 is
    // held at 1, as in wow_model.wgsl.
    let shade_t = select(1.0, 0.0, (word & WORD_SHADE_LIT) != 0u);
    let intensity = min(select(mix(2.5, 0.5, shade_t), 1.0, (word & WORD_MATTE) != 0u), 1.0);
    var ambient = wow_light.light_ambient.rgb;
    var direct = wow_light.light_diffuse.rgb * intensity;
    var nl = ndotl;
    if ((word & WORD_INTERIOR) != 0u) {
        // An interior M2 prop: its probe's ambient, direct colour and axis.
        let probe = 3u * ((rec.w >> 1u) & 0x1fffu);
        ambient = wow_light.prop_probes[probe].rgb;
        direct = wow_light.prop_probes[probe + 1u].rgb;
        nl = max(dot(n_lit, wow_light.prop_probes[probe + 2u].xyz), 0.0);
    }
    return clamp(ambient + direct * nl + point_lit, vec3<f32>(0.0), vec3<f32>(1.0));
}

// The reference's fog curve, as every model vertex program computes it from c30, which the fog
// setter builds from start, end and rate (`0x873210`, uploaded at `0x8733cb`): the linear factor
// `(end - z) / (end - start)` clamped to [0, 1], raised to the rate (row 20; 0 reads as 1).
fn fog_curve(span: vec2<f32>, rate: f32, eye_z: f32) -> f32 {
    let linear = clamp((span.y - eye_z) / max(span.y - span.x, 0.001), 0.0, 1.0);
    let r = select(1.0, rate, rate > 0.0);
    return select(pow(linear, r), linear, r == 1.0);
}

// One vertex's fog factors at planar eye depth `eye_z`, as wow_model.wgsl's `vertex_fog`: x the
// item's own fog, the interior triple under `interior`, else the scene's; y the scene fog. The
// reference writes the factor per vertex and its pixel programs take it interpolated.
fn vertex_fog(interior: bool, eye_z: f32) -> vec2<f32> {
    let span = select(wow_light.fog_params.xy, wow_light.wmo_fog_params.xy, interior);
    let rate = select(wow_light.point_count.z, wow_light.point_count.w, interior);
    let own = fog_curve(span, rate, eye_z);
    let scene = fog_curve(wow_light.fog_params.xy, wow_light.point_count.z, eye_z);
    return vec2<f32>(own, scene);
}

// The item's texture under its two wrap modes; explicit gradients, so only the active one samples.
fn sample_layer(
    word: u32,
    rec: vec4<u32>,
    uv: vec2<f32>,
    uv_ddx: vec2<f32>,
    uv_ddy: vec2<f32>,
) -> vec4<f32> {
    let layer = i32(rec.x & 0xffffu);
    let wrap_x = (word & WORD_WRAP_X) != 0u;
    let wrap_y = (word & WORD_WRAP_Y) != 0u;
    if (wrap_x && wrap_y) {
        return textureSampleGrad(tex_array, samp_repeat, uv, layer, uv_ddx, uv_ddy);
    }
    if (!wrap_x && !wrap_y) {
        return textureSampleGrad(tex_array, samp_clamp, uv, layer, uv_ddx, uv_ddy);
    }
    let dims = vec2<f32>(textureDimensions(tex_array).xy);
    let inset = 0.5 / dims;
    let uv_mixed = vec2<f32>(
        select(clamp(uv.x, inset.x, 1.0 - inset.x), uv.x, wrap_x),
        select(clamp(uv.y, inset.y, 1.0 - inset.y), uv.y, wrap_y),
    );
    return textureSampleGrad(tex_array, samp_repeat, uv_mixed, layer, uv_ddx, uv_ddy);
}

@fragment
fn fragment(in: GxVsOut) -> @location(0) vec4<f32> {
    let eye_z = in.world_position.w;
    // The hard farclip wall: per-pixel planar eye-Z, compiled out (`GX_FAR_WALL`) for opaque
    // regions wholly inside farclip so tile GPUs keep hardware hidden-surface removal.
#ifdef GX_FAR_WALL
    if (wow_light.fog_params.w > 0.0 && eye_z > wow_light.fog_params.w) {
        discard;
    }
#endif
    let rec = recs[in.word & 0xffffu];
    // Gradients taken in uniform control flow, scaled by render-scale mip_bias.
    let lod_scale = exp2(view.mip_bias);
    let uv_ddx = dpdx(in.uv) * lod_scale;
    let uv_ddy = dpdy(in.uv) * lod_scale;
    var base = vec4<f32>(1.0);
    if ((in.word & WORD_TEXTURED) != 0u) {
        base = sample_layer(in.word, rec, in.uv, uv_ddx, uv_ddy);
    }
#ifdef GX_CUTOUT
    if (base.a < VANILLA_ALPHA_KEY) {
        discard;
    }
#endif
    // A colour-less batch takes a constant 1.0, not interpolated white: interpolating a constant
    // attribute gives 1.0±ε, and base × 0.99999994 rounds about half the pixels one byte down.
    let has_vc = (in.word & WORD_HAS_VC) != 0u;
    let vc = select(vec4<f32>(1.0), in.color, has_vc);
    let folded = select(base.rgb, base.rgb * vc.rgb, has_vc);
    // The pixel combiner: the texel modulated by the interpolated vertex light (`gx_lit_primary`).
    var rgb = folded * in.lit_primary;
    // The baked pass's part of a TRANS item's `rgb`.
    var baked = vec3<f32>(0.0);
    if ((in.word & WORD_WMO) != 0u) {
        // The entity path's algebra: (tex×vc)/max(vc, 1/255) is not tex in floats; keep it.
        let tex_rgb = folded / max(vc.rgb, vec3<f32>(1.0 / 255.0));
        rgb = tex_rgb * in.lit_primary;
        baked = tex_rgb * vc.rgb * (1.0 - vc.a);
        let interior = (in.word & WORD_INTERIOR) != 0u;
        if (interior && (in.word & WORD_CLASS_INT) != 0u && has_vc) {
            // INT self-illumination, the reference's interior pixel shader (literal 4.0):
            // tex·MOCV·(1 + 4·MOCV.a), clamped once. A colour-less INT batch keeps tex × lit.
            rgb = clamp(
                tex_rgb * vc.rgb * (1.0 + 4.0 * vc.a),
                vec3<f32>(0.0),
                vec3<f32>(1.0),
            );
        }
    }
    // Unlit (M2 UNLIT 0x01, WMO UNLIT on an exterior group): texture × vertex colour, no light.
    if ((in.word & WORD_UNLIT) != 0u) {
        rgb = folded;
    }
    // A unified WMO item (MOHD 0x2): wow_model.wgsl's unified branch, which documents the law.
    // `base` is the bare texel here; no MOCV adds no light.
    // A TRANS item's two passes, kept apart for their own fogs (wow_model.wgsl's `two_pass`).
    var two_pass = false;
    var pass_lit = vec3<f32>(0.0);
    var pass_amb = vec3<f32>(0.0);
    var trans_w = 1.0;
    var shade_k = 1.0;
    var shade_lit = 1.0;
    let unified = rec.y;
    if ((in.word & WORD_WMO) != 0u && (unified & 16777216u) != 0u) {
        let mocv = select(vec4<f32>(0.0, 0.0, 0.0, 1.0), in.color, has_vc);
        let amb = vec3<f32>(
            f32(unified & 0xffu),
            f32((unified >> 8u) & 0xffu),
            f32((unified >> 16u) & 0xffu),
        ) / 255.0;
        let sidn_rgb = vec3<f32>(
            f32(rec.z & 0xffu),
            f32((rec.z >> 8u) & 0xffu),
            f32((rec.z >> 16u) & 0xffu),
        ) / 255.0;
        let k = 127.0 / 255.0;
        let e = 0.5 * sidn_rgb * wow_light.grade.x;
        let window = (in.word & WORD_WINDOW) != 0u;
        let unlit = (in.word & WORD_UNLIT) != 0u;
        let v_unlit = clamp(mocv.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        let v_amb = clamp((amb + in.amb_lamps) * k + mocv.rgb + e, vec3<f32>(0.0), vec3<f32>(1.0));
        // The lit pass's V, per vertex (`gx_lit_primary`).
        let v_lit = in.lit_primary;
        if ((in.word & WORD_CLASS_TRANS) != 0u) {
            two_pass = true;
            trans_w = mocv.a;
            pass_lit = clamp(
                2.0 * base.rgb * select(v_lit, v_unlit, unlit),
                vec3<f32>(0.0),
                vec3<f32>(1.0),
            );
            pass_amb = clamp(2.0 * base.rgb * v_amb, vec3<f32>(0.0), vec3<f32>(1.0));
            rgb = mix(pass_amb, pass_lit, trans_w);
        } else {
            let v = select(
                select(v_lit, v_unlit, unlit),
                select(v_amb, v_lit, window),
                (in.word & WORD_INTERIOR) != 0u,
            );
            rgb = clamp(2.0 * base.rgb * v, vec3<f32>(0.0), vec3<f32>(1.0));
        }
    }
    // The shadow maps on a lit item, wow_model.wgsl's receive (`benilla_world::ext_shadow`); its
    // edge-on ease reads the interpolated normal.
    if ((in.word & (WORD_UNLIT | WORD_UNSHADED)) == 0u) {
        let cutoff = wow_light.fog_params.z;
        let cascaded = wow_light.shadow_mode.w > 0.5;
        let trans = (in.word & WORD_WMO) != 0u && (in.word & WORD_CLASS_TRANS) != 0u;
        let shadow = wow_shadow::model_term(
            in.world_position.xyz,
            (in.word & WORD_INTERIOR) != 0u || trans,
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
    // Planar eye-Z fog; other fog modes belong to blends never admitted here. The factors are the
    // vertex stage's, interpolated (`vertex_fog`); the colour is the same record bit's triple.
    let fog_color = select(wow_light.fog_color, wow_light.wmo_fog_color, (rec.w & 16384u) != 0u);
    if (fog_color.w > 0.5 && (in.word & WORD_FOG_OFF) == 0u) {
        let factor = in.fog.x;
        rgb = mix(fog_color.xyz, rgb, factor);
        if (two_pass) {
            // The lit pass always takes the scene fog (mode 2), the ambient pass the item's.
            let lit_factor = in.fog.y;
            rgb = mix(
                mix(fog_color.xyz, pass_amb * shade_k, factor),
                mix(wow_light.fog_color.xyz, pass_lit * shade_lit, lit_factor),
                trans_w,
            );
        }
    }
    // Gamma-space output; alpha pinned 1.0, every draw here is opaque.
    return vec4<f32>(rgb, 1.0);
}

// ---- the shadow-map caster pass (`benilla_world::ext_shadow`, `ShadowMapSL.bls`) ----
// Every admitted static is an opaque or alpha-key batch, all casters of the reference's
// (`0x834660`); depth only, into each cascade the node binds as the view.

struct GxShadowOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) word: u32,
}

@vertex
fn vertex_shadow(v: GxVertex) -> GxShadowOut {
    var out: GxShadowOut;
    out.uv = v.uv;
    out.word = v.word;
    if ((recs[v.word & 0xffffu].w & 1u) != 0u) {
        out.position = vec4<f32>(0.0, 0.0, 2.0, 1.0);
        return out;
    }
    out.position = view.clip_from_world * vec4<f32>(v.position + cell.origin.xyz, 1.0);
    return out;
}

// The alpha-key test of a cutout batch, at the casters' own key and mipped by the map's texel.
@fragment
fn fragment_shadow(in: GxShadowOut) {
    let uv_ddx = dpdx(in.uv);
    let uv_ddy = dpdy(in.uv);
    if ((in.word & WORD_TEXTURED) != 0u) {
        let a = sample_layer(in.word, recs[in.word & 0xffffu], in.uv, uv_ddx, uv_ddy).a;
        if (a < CASTER_ALPHA_KEY) {
            discard;
        }
    }
}
