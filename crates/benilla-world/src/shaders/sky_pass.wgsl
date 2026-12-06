// Unified sky-pass fragment shader (`SkyPassMaterial`): handles the sky gradient dome, celestial
// discs and glares, star patches, and procedural cloud dome under one `MaterialPlugin` so the
// engine does not run four separate `MaterialPlugin` specialization scans across the world each
// frame. Depth is pinned to the far plane in `sky_vertex.wgsl`; every mode writes colour only.

#import bevy_pbr::{
    forward_io::VertexOutput,
    mesh_view_bindings::view,
}

struct SkyPassParams {
    // Linear RGBA tint (`Celestial`, `Star`).
    base_color: vec4<f32>,
    // Celestial fade: `.x` horizon ramp slope, `.y` RGB brightness, `.z` 0 disc / 1 glare,
    // `.w` above-band alpha.
    fade: vec4<f32>,
    // Celestial disc vertical span in sin-elevation: `.x` bottom edge, `.y` top edge.
    span: vec4<f32>,
    // Gradient sky stops (zenith to 1.8°), horizon fog, and dawn/dusk warp.
    sky0: vec4<f32>,
    sky1: vec4<f32>,
    sky2: vec4<f32>,
    sky3: vec4<f32>,
    sky4: vec4<f32>,
    fog: vec4<f32>,
    warp: vec4<f32>,
};

@group(#{MATERIAL_BIND_GROUP}) @binding(0) var<uniform> params: SkyPassParams;
@group(#{MATERIAL_BIND_GROUP}) @binding(1) var sky_tex: texture_2d<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(2) var sky_samp: sampler;

#ifdef SKY_PASS_GRADIENT
// Glow `g` for a sun-relative azimuth phase, sampled linearly as the reference's warp samples its
// six-keyframe wrap-around table; 0.125 is the sun bearing.
fn azimuth_glow(phase: f32) -> f32 {
    let p = fract(phase);
    if (p < 0.125) { return mix(0.0, 1.0, (p + 0.125) / 0.25); }
    else if (p < 0.375) { return mix(1.0, 0.0, (p - 0.125) / 0.25); }
    else if (p < 0.5) { return mix(0.0, -0.5, (p - 0.375) / 0.125); }
    else if (p < 0.625) { return mix(-0.5, -0.7, (p - 0.5) / 0.125); }
    else if (p < 0.75) { return mix(-0.7, -0.5, (p - 0.625) / 0.125); }
    else if (p < 0.875) { return mix(-0.5, 0.0, (p - 0.75) / 0.125); }
    else { return mix(0.0, 1.0, (p - 0.875) / 0.25); }
}

// One mid-ring's warped colour for glow `g`: `S^2` is the prepass S nested in the per-segment S,
// and 0.7 is the reference's fixed constant.
fn warp_one(base: vec3<f32>, g: f32, s: f32) -> vec3<f32> {
    let s2 = s * s;
    if (g >= 0.0) {
        return mix(base, params.sky1.rgb, (1.0 - g) * s2);
    }
    return mix(mix(base, params.sky1.rgb, s), params.sky0.rgb, 0.7 * (-g) * s2);
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let dir = normalize(in.world_position.xyz - view.world_position.xyz);
    let elev = degrees(asin(clamp(dir.y, -1.0, 1.0)));

    var s1 = params.sky1.rgb;
    var s2c = params.sky2.rgb;
    var s3 = params.sky3.rgb;
    var s4 = params.sky4.rgb;
    let warp_s = params.warp.x;
    if (warp_s > 0.0) {
        let az = fract((atan2(dir.z, dir.x) - params.warp.y) / 6.2831853 + 0.125);
        let seg = az * 24.0;
        let s0 = floor(seg);
        let f = seg - s0;
        let g0 = azimuth_glow(s0 / 24.0);
        let g1 = azimuth_glow((s0 + 1.0) / 24.0);
        s1 = mix(warp_one(params.sky1.rgb, g0, warp_s), warp_one(params.sky1.rgb, g1, warp_s), f);
        s2c = mix(warp_one(params.sky2.rgb, g0, warp_s), warp_one(params.sky2.rgb, g1, warp_s), f);
        s3 = mix(warp_one(params.sky3.rgb, g0, warp_s), warp_one(params.sky3.rgb, g1, warp_s), f);
        s4 = mix(warp_one(params.sky4.rgb, g0, warp_s), warp_one(params.sky4.rgb, g1, warp_s), f);
    }

    var col: vec3<f32>;
    if (elev <= 0.0) {
        col = params.fog.rgb;
    } else if (elev < 1.8) {
        col = mix(params.fog.rgb, s4, elev / 1.8);
    } else if (elev < 3.7) {
        col = mix(s4, s3, (elev - 1.8) / (3.7 - 1.8));
    } else if (elev < 9.8) {
        col = mix(s3, s2c, (elev - 3.7) / (9.8 - 3.7));
    } else if (elev < 16.8) {
        col = mix(s2c, s1, (elev - 9.8) / (16.8 - 9.8));
    } else {
        col = mix(s1, params.sky0.rgb, (elev - 16.8) / (90.0 - 16.8));
    }

    return vec4<f32>(col, 1.0);
}
#endif

#ifdef SKY_PASS_CELESTIAL
fn vertex_alpha(y: f32) -> f32 {
    let ramp = y * params.fade.x;
    return select(params.fade.w, clamp(ramp, 0.0, 1.0), ramp < 1.0);
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * 12.92;
    let hi = 1.055 * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - 0.055;
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let texel = textureSample(sky_tex, sky_samp, in.uv);
    let base = params.base_color * texel;

    var a = base.a;
    if params.fade.z < 0.5 {
        let dir = normalize(in.world_position.xyz - view.world_position.xyz);
        let y = dir.y;
        if y <= 0.0 {
            a = 0.0;
        } else {
            let y_bot = max(params.span.x, 0.0);
            let a_bot = vertex_alpha(y_bot);
            let a_top = vertex_alpha(params.span.y);
            let t = clamp((y - y_bot) / max(params.span.y - y_bot, 1e-6), 0.0, 1.0);
            a *= mix(a_bot, a_top, t);
        }
    }

    let gamma = linear_to_srgb(base.rgb);
    if params.fade.z >= 0.5 {
        return vec4<f32>(gamma * a * params.fade.y, 0.0);
    }
    return vec4<f32>(gamma * a * params.fade.y, a);
}
#endif

#ifdef SKY_PASS_STAR
@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let texel = textureSample(sky_tex, sky_samp, in.uv);
    let a = params.base_color.a * texel.a;
    return vec4<f32>(vec3<f32>(a), a);
}
#endif

#ifdef SKY_PASS_CLOUD
@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let texel = textureSample(sky_tex, sky_samp, in.uv);
    var a = texel.a;
#ifdef VERTEX_COLORS
    a *= in.color.a;
#endif
    return vec4<f32>(texel.rgb * a, a);
}
#endif
