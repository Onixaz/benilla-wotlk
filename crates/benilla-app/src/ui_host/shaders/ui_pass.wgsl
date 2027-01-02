// Custom batched 2D player-UI shader: one vertex buffer, one index buffer, one storage buffer of
// per-run uniforms indexed by `@builtin(instance_index)`. Fragment math is identical to
// `ui_quad.wgsl`: gamma-byte tinting and premultiplication into `(One, OneMinusSrcAlpha)`, decoded
// once by `ui_gamma.wgsl`.

#import bevy_render::view::View

struct UiRunGpu {
    mask_rect: vec4<f32>,
    uv_clamp: vec4<f32>,
    // Bit 0: additive, 1: circular, 2: desaturate, 3: premultiplied, 4: gamma_texel.
    flags: u32,
    alpha_ref: f32,
    pan: vec2<f32>,
}

@group(0) @binding(0) var<uniform> view: View;
@group(0) @binding(1) var<storage, read> runs: array<UiRunGpu>;

@group(1) @binding(0) var quad_texture: texture_2d<f32>;
@group(1) @binding(1) var quad_sampler: sampler;
@group(1) @binding(2) var mask_texture: texture_2d<f32>;
@group(1) @binding(3) var mask_sampler: sampler;

struct VertexIn {
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
}

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) run_idx: u32,
}

@vertex
fn vertex(in: VertexIn, @builtin(instance_index) instance_index: u32) -> VertexOut {
    let run = runs[instance_index];
    var out: VertexOut;
    out.position = view.clip_from_world * vec4<f32>(in.pos + run.pan, 0.0, 1.0);
    out.uv = in.uv;
    out.color = in.color;
    out.run_idx = instance_index;
    return out;
}

// BT.601 luma, `Desaturate.bls`'s `c[0]` as f32 words `0x3E991687`, `0x3F1645A2`, `0x3DE978D5`.
const LUMA: vec3<f32> = vec3<f32>(0.299, 0.587, 0.114);

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let higher = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    let lower = c * 12.92;
    return select(higher, lower, c <= vec3<f32>(0.0031308));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let higher = pow((max(c, vec3<f32>(0.0)) + 0.055) / 1.055, vec3<f32>(2.4));
    let lower = c / 12.92;
    return select(higher, lower, c <= vec3<f32>(0.04045));
}

@fragment
fn fragment(in: VertexOut) -> @location(0) vec4<f32> {
    let run = runs[in.run_idx];
    let lo = min(run.uv_clamp.xy, run.uv_clamp.zw);
    let hi = max(run.uv_clamp.xy, run.uv_clamp.zw);
    let uv = select(in.uv, clamp(in.uv, lo, hi), run.uv_clamp.xy <= run.uv_clamp.zw);
    let t = textureSample(quad_texture, quad_sampler, uv);
    let c = in.color;
    let gamma_texel = (run.flags & 16u) != 0u;
    let texel = select(linear_to_srgb(t.rgb), t.rgb, gamma_texel);
    var rgb = texel * c.rgb;
    if (run.flags & 4u) != 0u {
        rgb = vec3<f32>(dot(texel, LUMA));
    }
    var k = c.a;
    if (run.flags & 2u) != 0u {
        k *= 1.0 - smoothstep(0.48, 0.5, distance(in.uv, vec2<f32>(0.5)));
    }
    if run.mask_rect.z > run.mask_rect.x {
        let muv = (in.position.xy - run.mask_rect.xy) / (run.mask_rect.zw - run.mask_rect.xy);
        let inside = f32(all(muv >= vec2<f32>(0.0)) && all(muv <= vec2<f32>(1.0)));
        let m = textureSampleLevel(
            mask_texture,
            mask_sampler,
            clamp(muv, vec2<f32>(0.0), vec2<f32>(1.0)),
            0.0,
        ).a;
        k *= m * inside;
    }
    if run.alpha_ref > 0.0 {
        if t.a * c.a < run.alpha_ref {
            discard;
        }
        return vec4<f32>(srgb_to_linear(t.rgb) * c.rgb, 1.0);
    }
    let a = t.a * k;
    let weight = select(a, k, (run.flags & 8u) != 0u);
    if (run.flags & 1u) != 0u {
        return vec4<f32>(rgb * weight, 0.0);
    }
    return vec4<f32>(rgb * weight, a);
}
