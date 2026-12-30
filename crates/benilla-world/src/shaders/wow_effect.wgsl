// The effect-lane pass (particles, ribbons, decals, water foam, precipitation): texture bytes,
// never decoded on sample, times the authored track colour in gamma space, as the reference
// multiplies them. The output stays gamma; the FFXGlow combine decodes the frame once.
//
// Blend variants, one shader def per EffectBlend:
// - BLEND_ADD:      (rgb·α, 0) under (One, 1−srcα), the reference's `src·α` byte add.
// - BLEND_ALPHA:    straight (rgb, α) under standard alpha blending.
// - BLEND_OPAQUE:   (rgb, 1) with blending off.
// - BLEND_ALPHAKEY: BLEND_OPAQUE behind the alpha test (render state 0x08), a discard below
//   224/255.
// - BLEND_MULTIPLY: (rgb·α, α) under (Dst, 1−srcα) = `dst·lerp(1, rgb, α)`, ModelBlend::Mod at
//   α = 1.
// - BLEND_SHADOW:   (shade, 1) under BLEND_MULTIPLY's state, the blob shadow's (`shadow_shade`).
// - BLEND_MOD2X:    (rgb, 1) under (Dst, Src) = `2·src·dst`, rain's state; reads no alpha.
//   EffectBlend::ModAdd shares it under (Dst, One), and the M2 pair ModKeyed and Mod2xKeyed
//   under (Dst, Zero) and (Dst, Src), behind EFFECT_MOD_KEY; AlphaDepthWrite shares BLEND_ALPHA.
// - EFFECT_MOD_KEY: the alpha test at 1/255 (GEQUAL) that 12340 gives M2 Mod and Mod2x particles
//   and ribbons, the only place their alpha reaches.

#import bevy_render::view::View

// Prefix of `lighting::global_light`'s buffer; keep in sync with wow_model.wgsl's copy.
struct WowLight {
    light_ambient: vec4<f32>,
    light_diffuse: vec4<f32>,
    light_sun: vec4<f32>,
    light_spec: vec4<f32>,
    fog_color: vec4<f32>,  // rgb row-7 fog (gamma); w = enable (>0.5)
    fog_params: vec4<f32>, // x=start y=end z=shadow cutoff w=farclip wall
    _unused: array<vec4<f32>, 6>,
    shadow_mode: vec4<f32>,
    _water: array<vec4<f32>, 4>,
    grade: vec4<f32>,
    _wmo_fog: array<vec4<f32>, 2>,
    // Row 20: z = the scene fog's rate (`point_count` in wow_model.wgsl).
    point_count: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(1) @binding(0) var effect_texture: texture_2d<f32>;
@group(1) @binding(1) var effect_sampler: sampler;
@group(1) @binding(2) var<storage, read> wow_light: WowLight;
// Per-draw params. `fog`: x the fog colour policy, the reference's per-blend table (0 off for file
// flag 0x8, 1 scene, 2 black for Add, 3 white for Mod, 4 grey for Mod2x); y rain's forced fog, zw
// its start and end; otherwise z the curve (`effect_fog`). `clip`: the target rect in pixels (min.xy, max.xy), the whole target when
// z <= x; the reference clips a UI model to its widget's viewport, and model panes share an atlas.
struct EffectParams {
    fog: vec4<f32>,
    clip: vec4<f32>,
    // The raindrops' tail turn (a quaternion), and their half width and tail length.
    tilt: vec4<f32>,
    streak: vec4<f32>,
};
@group(1) @binding(3) var<uniform> wow_params: EffectParams;

// The M2 Mod/Mod2x alpha test, 1/255 less a rounding margin (wow_model.wgsl's MULTIPLY_ALPHA_REF).
const MOD_KEY_REF: f32 = 0.0039;

// The rain pass's forced fog colour: 0x80808080 → grey (render-state 0x0d).
const RAIN_FOG_GREY: vec3<f32> = vec3<f32>(0.50196078, 0.50196078, 0.50196078);

// The reference's fog curve, as its vertex programs compute it from c30, which the fog setter
// builds from start, end and rate (`0x873210`, uploaded at `0x8733cb`): the linear factor
// `(end - z) / (end - start)` clamped to [0, 1], raised to the rate (row 20; 0 reads as 1).
fn fog_curve(span: vec2<f32>, rate: f32, eye_z: f32) -> f32 {
    let linear = clamp((span.y - eye_z) / max(span.y - span.x, 0.001), 0.0, 1.0);
    let r = select(1.0, rate, rate > 0.0);
    return select(pow(linear, r), linear, r == 1.0);
}

// The scene fog's factor for one draw at planar eye-Z `eye_z`. An M2 effect (`fog.z` set:
// particles, ribbons, ground effects) takes its model's curve, the scene rate included: the
// reference fogs it in the M2 material state with the model's light (`0x81fb10` → `0x873210`, rate
// into c30.z), and the `Particle` effects' programs (`CDiffuse_T1`, `Color_T1`) raise the factor
// to c30.z. The drift cloud binds no effect and stays linear.
fn effect_fog(fog: vec4<f32>, eye_z: f32) -> f32 {
    let rate = select(1.0, wow_light.point_count.z, fog.z > 0.5);
    return fog_curve(wow_light.fog_params.xy, rate, eye_z);
}

// Rain's forced fog factor at planar eye-Z `eye_z`: linear over the draw's own start and end
// (`fog.zw`).
fn rain_fog(fog: vec4<f32>, eye_z: f32) -> f32 {
    return clamp((fog.w - eye_z) / max(fog.w - fog.z, 0.001), 0.0, 1.0);
}

// One vertex's fog factors at planar eye-Z `eye_z`: x the scene fog's (`effect_fog`), y rain's
// forced fog's (`rain_fog`). The reference writes the factor per vertex, in the M2 effects'
// programs (`CDiffuse_T1`, `Color_T1`, `Diffuse_Proj_Proj`) and in `rain.bls` as
// `result.fogcoord`, and the drift cloud, which binds no program, through the device's linear
// vertex fog (`D3DRS_FOGVERTEXMODE`, set at `0x6a3ab5`); the pixel takes it interpolated, so a
// quad crossing the fog's start or end, or under a rate other than 1, fogs by its corners'
// factors, not by the curve of the interpolated depth.
fn vertex_fog(fog: vec4<f32>, eye_z: f32) -> vec2<f32> {
    return vec2<f32>(effect_fog(fog, eye_z), rain_fog(fog, eye_z));
}

struct Vertex {
    // Camera-relative for f32 precision (absolute verts through `clip_from_world` shear thin
    // geometry far from the origin), except decals under DECAL_WORLD_CLIP, which arrive absolute.
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,    // raw authored gamma RGBA; α is the blend weight
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    // Planar eye-Z for fog and the farclip wall, positive in front of the camera.
    @location(2) view_z: f32,
#ifdef EFFECT_GROUND_MAP
    // The height above the map's own.
    @location(3) rise: f32,
#endif
    // The fog factors (`vertex_fog`), per vertex, then interpolated.
    @location(4) fog: vec2<f32>,
};

#ifdef EFFECT_GROUND_MAP
// The map's alpha-weighted sheet heights and slab half-heights (`shaders/ground_map.wgsl`).
@group(2) @binding(0) var map_slab: texture_2d<f32>;
#endif

#ifdef EFFECT_PARTICLES
// GPU-expanded particles: `particles/quads.rs::expand_quads` per vertex. A particle owns 12
// vertex ids, its head quad then its tail quad, each the CPU writer's `[0, 1, 2, 0, 2, 3]` over
// its four corners; a quad the CPU would not push collapses to one clipped point.
struct GpuPool {
    mat: array<vec4<f32>, 3>,
    base_r: vec4<f32>,
    base_u: vec4<f32>,
    color_t: vec4<f32>,
    color_v: array<vec4<f32>, 4>,
    alpha_t: vec4<f32>,
    alpha_v: vec4<f32>,
    scale_t: vec4<f32>,
    scale_v: array<vec4<f32>, 2>,
    head_t: vec4<f32>,
    head_v: vec4<f32>,
    tail_t: vec4<f32>,
    tail_v: vec4<f32>,
    counts: vec4<u32>,
    counts2: vec4<u32>,
    params: vec4<f32>,
    params2: vec4<f32>,
    light: vec4<f32>,
};

struct GpuParticle {
    pos: vec3<f32>,
    age: f32,
    vel: vec3<f32>,
    life: f32,
    size_mul: vec2<f32>,
    base_spin: f32,
    spin: f32,
    phase: u32,
    cell: u32,
    pool: u32,
    pad: u32,
};

@group(2) @binding(0) var<storage, read> pools: array<GpuPool>;
@group(2) @binding(1) var<storage, read> particles: array<GpuParticle>;
@group(2) @binding(2) var<storage, read> twinkle: array<vec4<f32>, 32>;
@group(2) @binding(3) var<storage, read> particle_order: array<u32>;

const DRAWS_HEAD: u32 = 1u;
const DRAWS_TAIL: u32 = 2u;
const ROTATES: u32 = 4u;
const RANDOM_SPIN_SIGN: u32 = 8u;
const TAIL_CLAMPS: u32 = 16u;

// The life-track key lookup (`0x9793b0`): two keys span the life whatever their times say, three
// split at the middle key, four take the binary search over the inner times. (lo, hi, fraction).
fn locate(t: vec4<f32>, n: u32, u: f32) -> vec3<f32> {
    if (n <= 2u) {
        return vec3<f32>(0.0, 1.0, u);
    }
    if (n == 3u) {
        let mid = t.y;
        if (u < mid) {
            return vec3<f32>(0.0, 1.0, u / mid);
        }
        return vec3<f32>(1.0, 2.0, (u - mid) / (1.0 - mid));
    }
    var k = 0u;
    if (t.y <= u) { k = 1u; }
    if (t.z <= u) { k = 2u; }
    var tt = t;
    return vec3<f32>(f32(k), f32(k + 1u), (u - tt[k]) / (tt[k + 1u] - tt[k]));
}

fn track1(t: vec4<f32>, v: vec4<f32>, n: u32, u: f32, def: f32) -> f32 {
    if (n == 0u) { return def; }
    if (n == 1u) { return v.x; }
    let l = locate(t, n, u);
    var vv = v;
    let a = vv[u32(l.x)];
    let b = vv[u32(l.y)];
    return a + (b - a) * l.z;
}

fn color_key(pool: GpuPool, i: u32) -> vec3<f32> {
    return pool.color_v[i].xyz;
}

fn scale_key(pool: GpuPool, i: u32) -> vec2<f32> {
    let row = pool.scale_v[i / 2u];
    if ((i & 1u) == 0u) { return row.xy; }
    return row.zw;
}

// The colour bytes' `fistp` round (`0x979702`): ties to even, then the byte's wrap.
fn byte(v: f32) -> f32 {
    return f32(bitcast<u32>(i32(round(v))) & 255u) / 255.0;
}

// `cell_lerp`: `fistp` of the lerp, the u16 wrap.
fn cell_of(t: vec4<f32>, v: vec4<f32>, n: u32, u: f32) -> u32 {
    if (n == 1u) { return bitcast<u32>(i32(round(v.x))) & 65535u; }
    let l = locate(t, n, u);
    var vv = v;
    let a = vv[u32(l.x)];
    let b = vv[u32(l.y)];
    return bitcast<u32>(i32(round(a + (b - a) * l.z))) & 65535u;
}

fn dead() -> VertexOutput {
    var out: VertexOutput;
    // Every corner of a dropped quad lands on this one clipped point: zero area, nothing drawn.
    out.clip_position = vec4<f32>(0.0, 0.0, -1.0, 1.0);
    out.uv = vec2<f32>(0.0);
    out.color = vec4<f32>(0.0);
    out.view_z = 0.0;
    out.fog = vec2<f32>(1.0);
    return out;
}

@vertex
fn vertex(
    @builtin(vertex_index) local: u32,
    @builtin(instance_index) instance: u32,
) -> VertexOutput {
    let p = particles[particle_order[instance]];
    let pool = pools[p.pool];
    let is_tail = local >= 6u;
    let k = select(local, local - 6u, is_tail);
    var corner = k;
    if (k == 3u) { corner = 0u; } else if (k == 4u) { corner = 2u; } else if (k == 5u) { corner = 3u; }
    let flags = pool.counts2.y;
    if ((!is_tail && (flags & DRAWS_HEAD) == 0u) || (is_tail && (flags & DRAWS_TAIL) == 0u)) {
        return dead();
    }
    // The twinklePercent gate on the table's `(floor(clamp(speed·age)) + phase)`.
    let idx = (u32(clamp(pool.params.z * p.age, 0.0, 255.0)) + p.phase) & 127u;
    var row = twinkle[idx >> 2u];
    let noise = row[idx & 3u];
    if (pool.params.w < 1.0 && noise > pool.params.w) {
        return dead();
    }
    let u = clamp(p.age / p.life, 0.0, 1.0);
    var rgb = vec3<f32>(255.0);
    let cn = pool.counts.x;
    if (cn == 1u) {
        rgb = color_key(pool, 0u);
    } else if (cn > 1u) {
        let l = locate(pool.color_t, cn, u);
        let a = color_key(pool, u32(l.x));
        let b = color_key(pool, u32(l.y));
        rgb = a + (b - a) * l.z;
    }
    let alpha = track1(pool.alpha_t, pool.alpha_v, pool.counts.y, u, 1.0);
    var color = vec4<f32>(byte(rgb.x), byte(rgb.y), byte(rgb.z), alpha);
    color.w = color.w * pool.params.x;
    var size = vec2<f32>(1.0);
    let sn = pool.counts.z;
    if (sn == 1u) {
        size = scale_key(pool, 0u);
    } else if (sn > 1u) {
        let l = locate(pool.scale_t, sn, u);
        let a = scale_key(pool, u32(l.x));
        let b = scale_key(pool, u32(l.y));
        size = vec2<f32>(a.x + (b.x - a.x) * l.z, a.y + (b.y - a.y) * l.z);
    }
    let center = vec3<f32>(
        dot(pool.mat[0].xyz, p.pos) + pool.mat[0].w,
        dot(pool.mat[1].xyz, p.pos) + pool.mat[1].w,
        dot(pool.mat[2].xyz, p.pos) + pool.mat[2].w,
    );
    let tmin = pool.params2.x;
    let tmax = pool.params2.y;
    // `min + noise · (max − min)`, a steady `min` on a degenerate range (`0x97bf88`).
    let twk = tmin + noise * (tmax - tmin);
    let kk = twk * pool.params.y;
    let half = vec2<f32>(size.x * p.size_mul.x * kk, size.y * p.size_mul.y * kk);
    let cols = pool.counts2.z;
    let rows = pool.counts2.w;
    let inv_cols = 1.0 / f32(cols);
    let inv_rows = 1.0 / f32(rows);
    var cell = 0u;
    var world = center;
    var uv = vec2<f32>(0.0);
    if (!is_tail) {
        cell = p.cell;
        if (pool.counts.w > 0u) {
            cell = cell_of(pool.head_t, pool.head_v, pool.counts.w, u);
        }
        let cx = f32(cell & (cols - 1u));
        let cy = f32(cell >> countTrailingZeros(cols));
        let u0 = cx * inv_cols;
        let u1 = (cx + 1.0) * inv_cols;
        let v0 = cy * inv_rows;
        let v1 = (cy + 1.0) * inv_rows;
        let base_r = pool.base_r.xyz;
        let base_u = pool.base_u.xyz;
        var r = base_r * half.x;
        var up = base_u * half.y;
        if ((flags & ROTATES) != 0u) {
            var angle = p.spin * p.age + p.base_spin;
            if ((flags & RANDOM_SPIN_SIGN) != 0u && (p.phase & 32u) != 0u) {
                angle = -angle;
            }
            let sa = sin(angle);
            let ca = cos(angle);
            r = (base_r * ca + base_u * sa) * half.x;
            up = (base_u * ca - base_r * sa) * half.y;
        }
        if (corner == 0u) { world = center - r - up; uv = vec2<f32>(u0, v1); }
        else if (corner == 1u) { world = center + r - up; uv = vec2<f32>(u1, v1); }
        else if (corner == 2u) { world = center + r + up; uv = vec2<f32>(u1, v0); }
        else { world = center - r + up; uv = vec2<f32>(u0, v0); }
    } else {
        if (pool.counts2.x > 0u) {
            cell = cell_of(pool.tail_t, pool.tail_v, pool.counts2.x, u);
        }
        let cx = f32(cell & (cols - 1u));
        let cy = f32(cell >> countTrailingZeros(cols));
        let u0 = cx * inv_cols;
        let u1 = (cx + 1.0) * inv_cols;
        let v0 = cy * inv_rows;
        let v1 = (cy + 1.0) * inv_rows;
        let half_t = half.x;
        let vel_world = vec3<f32>(
            dot(pool.mat[0].xyz, p.vel),
            dot(pool.mat[1].xyz, p.vel),
            dot(pool.mat[2].xyz, p.vel),
        );
        var t_eff = pool.params2.z;
        if ((flags & TAIL_CLAMPS) != 0u) { t_eff = min(t_eff, p.age); }
        let tail = -vel_world * t_eff;
        // Camera right and up are rows 0 and 1 of view_from_world's orthonormal rotation block.
        let cam_r = vec3<f32>(
            view.view_from_world[0].x,
            view.view_from_world[1].x,
            view.view_from_world[2].x,
        );
        let cam_u = vec3<f32>(
            view.view_from_world[0].y,
            view.view_from_world[1].y,
            view.view_from_world[2].y,
        );
        let tr = dot(tail, cam_r);
        let tu = dot(tail, cam_u);
        let l2 = tr * tr + tu * tu;
        if (l2 < 7.7e-4) {
            // Degenerate: the plain-billboard fallback.
            let r = cam_r * half_t;
            let up = cam_u * half_t;
            if (corner == 0u) { world = center - r - up; uv = vec2<f32>(u0, v1); }
            else if (corner == 1u) { world = center + r - up; uv = vec2<f32>(u1, v1); }
            else if (corner == 2u) { world = center + r + up; uv = vec2<f32>(u1, v0); }
            else { world = center - r + up; uv = vec2<f32>(u0, v0); }
        } else {
            let inv_l = half_t / sqrt(l2);
            let perp = (cam_u * tr - cam_r * tu) * inv_l;
            if (corner == 0u) { world = center - perp; uv = vec2<f32>(u0, v1); }
            else if (corner == 1u) { world = center + perp; uv = vec2<f32>(u0, v0); }
            else if (corner == 2u) { world = center + tail + perp; uv = vec2<f32>(u1, v0); }
            else { world = center + tail - perp; uv = vec2<f32>(u1, v1); }
        }
    }
    // The committed light, folded per channel and clamped, as `fold_committed_light`.
    if (pool.light.w > 0.5) {
        color = vec4<f32>(clamp(color.xyz * pool.light.xyz, vec3<f32>(0.0), vec3<f32>(1.0)), color.w);
    }
    var out: VertexOutput;
    // The CPU writer's rebase, here: the absolute corner less the same `world_position`.
    let rel = world - view.world_position;
    let view_pos = mat3x3<f32>(
        view.view_from_world[0].xyz,
        view.view_from_world[1].xyz,
        view.view_from_world[2].xyz,
    ) * rel;
    out.clip_position = view.clip_from_view * vec4<f32>(view_pos, 1.0);
    out.view_z = -view_pos.z;
    out.fog = vertex_fog(wow_params.fog, out.view_z);
    out.uv = uv;
    out.color = color;
    return out;
}
#else
#ifdef EFFECT_STREAKS
// Rain's falling drops: a triangle per drop, its base across the fall and square to the eye, its
// apex up the tail, which alone takes the wind's tilt.
struct Streak {
    @location(0) pos: vec3<f32>, // world space
    @location(1) vel: vec3<f32>,
};

fn normal_or(v: vec3<f32>, other: vec3<f32>) -> vec3<f32> {
    let l = length(v);
    if (l > 0.0) { return v / l; }
    return other;
}

fn turned(q: vec4<f32>, v: vec3<f32>) -> vec3<f32> {
    return v + 2.0 * cross(q.xyz, cross(q.xyz, v) + q.w * v);
}

@vertex
fn vertex(@builtin(vertex_index) corner: u32, drop: Streak) -> VertexOutput {
    let up = normal_or(-drop.vel, vec3<f32>(0.0, 1.0, 0.0));
    let to_eye = normal_or(view.world_position - drop.pos, vec3<f32>(1.0, 0.0, 0.0));
    let right = normal_or(cross(to_eye, up), vec3<f32>(1.0, 0.0, 0.0)) * wow_params.streak.x;
    var at = drop.pos - view.world_position;
    var uv = vec2<f32>(0.0, 1.0);
    if (corner == 0u) {
        at -= right;
    } else if (corner == 1u) {
        at += right;
        uv = vec2<f32>(1.0, 1.0);
    } else {
        at += turned(wow_params.tilt, up * wow_params.streak.y);
        uv = vec2<f32>(0.5, 0.0);
    }
    let view_pos = mat3x3<f32>(
        view.view_from_world[0].xyz,
        view.view_from_world[1].xyz,
        view.view_from_world[2].xyz,
    ) * at;
    var out: VertexOutput;
    out.clip_position = view.clip_from_view * vec4<f32>(view_pos, 1.0);
    out.view_z = -view_pos.z;
    out.fog = vertex_fog(wow_params.fog, out.view_z);
    out.uv = uv;
    out.color = vec4<f32>(1.0);
    return out;
}
#else
@vertex
fn vertex(v: Vertex) -> VertexOutput {
    var out: VertexOutput;
#ifdef DECAL_WORLD_CLIP
    // Decals (raster_bias ≠ 0) take absolute verts through the world meshes' `clip_from_world`:
    // their depth must tie the ground within the raster bias, and the cam-relative route rounds
    // differently by more than that at world-scale coordinates.
    out.clip_position = view.clip_from_world * vec4<f32>(v.position, 1.0);
    // Eye-Z via the full affine transform; its rounding is yard-scale and harmless.
    out.view_z = -(view.view_from_world * vec4<f32>(v.position, 1.0)).z;
#else
    // Cam-relative verts: view_from_world is [R | −R·cam] and the rebase already subtracted cam,
    // so only the rotation applies.
    let view_pos = mat3x3<f32>(
        view.view_from_world[0].xyz,
        view.view_from_world[1].xyz,
        view.view_from_world[2].xyz,
    ) * v.position;
    out.clip_position = view.clip_from_view * vec4<f32>(view_pos, 1.0);
    out.view_z = -view_pos.z;
#endif
    out.fog = vertex_fog(wow_params.fog, out.view_z);
    out.uv = v.uv;
    out.color = v.color;
#ifdef EFFECT_GROUND_MAP
    out.rise = v.position.y - v.color.x;
#endif
    return out;
}
#endif
#endif

#ifdef BLEND_SHADOW
// The blob shadow's two texture stages. Stage 0 lerps from the white diffuse to the disc by the
// vertex alpha and never reads the disc's own alpha (`0x7e4904`-`0x7e490f`). Stage 1 adds a 64-wide
// ramp over the height in the box (`0x7e3f43`-`0x7e3f88`, built at `0x7e3820`): 0 at the bottom
// and the top, 1 from a sixth to five sixths, inverted, so the disc shrinks and pales towards both
// ends rather than fading evenly. The sum saturates.
fn shadow_shade(disc: vec3<f32>, height: f32, alpha: f32) -> vec3<f32> {
    // Texel i of 64 holds the ramp at 12·i/63 (`0x7e38b3`), and is read at its centre.
    let x = 12.0 * (64.0 * height - 0.5) / 63.0;
    let ramp = clamp(0.5 * min(x, 12.0 - x), 0.0, 1.0);
    return min(mix(vec3<f32>(1.0), disc, alpha) + (1.0 - ramp), vec3<f32>(1.0));
}
#endif

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    // The target-rect clip; `@builtin(position)` is the framebuffer pixel, a UI tile's atlas texel.
    if (wow_params.clip.z > wow_params.clip.x) {
        let p = in.clip_position.xy;
        if (p.x < wow_params.clip.x || p.y < wow_params.clip.y
            || p.x > wow_params.clip.z || p.y > wow_params.clip.w) {
            discard;
        }
    }
    // `$WOW_PARTICLE_FLAT` debug instrument: solid magenta, no inputs.
#ifdef WOW_PARTICLE_FLAT
    return vec4<f32>(1.0, 0.0, 1.0, 1.0);
#else
    // The hard farclip wall (the live `farclip`, 177 to 777 yd): the reference's far plane clips
    // effects and ours is farther, so every world shader discards. The fog ends by the farclip, so
    // this cuts only fog.
    if (wow_light.fog_params.w > 0.0 && in.view_z > wow_light.fog_params.w) {
        discard;
    }
    // Texture bytes × authored vertex colour in gamma space; `view.mip_bias` is the render-scale
    // LOD compensation, 0.0 at native and above.
#ifdef EFFECT_GROUND_MAP
    // `(Σ rgb·a, Σ a)`: the fade is the sheets' own at their mean height, 1 within a quarter of the
    // slab, and the fog mixes toward its colour times the summed alpha.
    let map = textureSampleLevel(effect_texture, effect_sampler, in.uv, 0.0);
    let slab = textureSampleLevel(map_slab, effect_sampler, in.uv, 0.0).xy / max(map.a, 1e-4);
    let fade = clamp((slab.y - abs(in.rise - slab.x)) / max(0.75 * slab.y, 1e-4), 0.0, 1.0);
    let sum = map * fade;
    var fogged = sum.rgb;
    if (wow_light.fog_color.w > 0.5 && wow_params.fog.x > 0.5) {
        let factor = in.fog.x;
        var fog_rgb = wow_light.fog_color.xyz;
        if (wow_params.fog.x > 1.5) { fog_rgb = vec3<f32>(0.0); }
        fogged = mix(fog_rgb * sum.a, sum.rgb, factor);
    }
    return vec4<f32>(fogged, 0.0);
#else
#ifdef BLEND_SHADOW
    let disc = textureSample(effect_texture, effect_sampler, in.uv).rgb;
    return vec4<f32>(shadow_shade(disc, in.color.r, in.color.a), 1.0);
#else
    let c = textureSampleBias(effect_texture, effect_sampler, in.uv, view.mip_bias) * in.color;
#ifdef EFFECT_MOD_KEY
    // Render state 0x07 at 1/255 (`0x81ff88` particles, `0x873ee0` ribbons), `GL_GEQUAL`: a texel
    // of alpha 0 leaves what is behind it; any other multiplies at full strength.
    if (c.a < MOD_KEY_REF) {
        discard;
    }
#endif
#ifdef BLEND_ALPHAKEY
    // The fixed-function alpha test (render state 0x08, `glAlphaFunc(GL_GEQUAL, ref/255)`): the
    // draw sets ref = round(instanceAlpha × 224), 224 at full alpha, and `c.a` is the reference's
    // fragment alpha (texture α × track α, GL_MODULATE). GEQUAL passes at the ref.
    if (c.a < 224.0 / 255.0) {
        discard;
    }
#endif
    var rgb = c.rgb;
#ifdef EFFECT_LIT
    // Scene lighting (render state 0x0e) when the emitter clears the unlit flag 0x1 and its blend
    // is not Mod or Mod2x: the fixed-function matte with N = world up for the whole draw, as the
    // reference takes the normal from view row 2 and moves the light into that frame, so N·L holds
    // as the camera orbits. Bevy +Y is WoW +Z.
    let L = -normalize(wow_light.light_sun.xyz);
    let N = vec3<f32>(0.0, 1.0, 0.0);
    let lit = clamp(
        wow_light.light_ambient.rgb + wow_light.light_diffuse.rgb * max(dot(N, L), 0.0),
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );
    rgb = rgb * lit;
#endif
    // Scene fog: the world's start and end on planar eye-Z, in gamma space before the blend, by the
    // draw's curve (`effect_fog`) per vertex, interpolated; its colour follows the per-blend policy
    // in `wow_params.fog.x`.
    if (wow_light.fog_color.w > 0.5 && wow_params.fog.x > 0.5) {
        let factor = in.fog.x;
        var fog_rgb = wow_light.fog_color.xyz;
        if (wow_params.fog.x > 1.5 && wow_params.fog.x < 2.5) { fog_rgb = vec3<f32>(0.0); }
        else if (wow_params.fog.x > 2.5 && wow_params.fog.x < 3.5) { fog_rgb = vec3<f32>(1.0); }
        else if (wow_params.fog.x > 3.5) { fog_rgb = RAIN_FOG_GREY; }
        rgb = mix(fog_rgb, rgb, factor);
    }
    // Rain's forced fog: grey over the draw's own start/end, whatever the scene fog; grey is
    // neutral under Mod2x, so this is the streaks' distance fade.
    if (wow_params.fog.y > 0.5) {
        let factor = in.fog.y;
        rgb = mix(RAIN_FOG_GREY, rgb, factor);
    }
#ifdef BLEND_ADD
    // Premultiplied in gamma, so stacked quads sum like the reference's bytes.
    return vec4<f32>(rgb * c.a, 0.0);
#else
#ifdef BLEND_OPAQUE
    return vec4<f32>(rgb, 1.0);
#else
#ifdef BLEND_ALPHAKEY
    // Blending is off (blend mode 1 → `glDisable(GL_BLEND)`); the surviving fragments are solid.
    return vec4<f32>(rgb, 1.0);
#else
#ifdef BLEND_MULTIPLY
    return vec4<f32>(rgb * c.a, c.a);
#else
#ifdef BLEND_MOD2X
    return vec4<f32>(rgb, 1.0);
#else
    return vec4<f32>(rgb, c.a);
#endif
#endif
#endif
#endif
#endif
#endif
#endif
#endif
}
