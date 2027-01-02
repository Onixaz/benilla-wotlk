// How much of each glare body's disc quad no depth write covers: 12340's occlusion query on that
// quad (`0x9abe00`), taken as a grid of samples of the frame's depth. The sky writes only its far
// pin, reverse-Z 0.0, the clear value, so a texel above it is the world in front of the body.

/// A quad in clip space: its centre and its half edges.
struct Quad {
    centre: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
}

struct Measure {
    quads: array<Quad, 2>,
    /// The view's rect in the depth texture: origin and size, in pixels.
    viewport: vec4<f32>,
    /// Non-zero for the bodies to measure.
    wanted: vec4<u32>,
}

@group(0) @binding(0) var<uniform> measure: Measure;
@group(0) @binding(1) var<storage, read_write> shares: array<f32, 4>;
// One entry point reads each, by the view's sample count.
@group(0) @binding(2) var depth: texture_depth_2d;
@group(0) @binding(2) var depth_ms: texture_depth_multisampled_2d;

/// Samples a side.
const GRID: u32 = 16u;

/// The pixel under sample `i`, `j` of a quad; negative off the view, where the query counts no
/// pixel either.
fn pixel(quad: Quad, i: u32, j: u32) -> vec2<i32> {
    let uv = (vec2<f32>(f32(i), f32(j)) + 0.5) / f32(GRID) * 2.0 - 1.0;
    let clip = quad.centre + quad.right * uv.x + quad.up * uv.y;
    if clip.w <= 0.0 {
        return vec2<i32>(-1);
    }
    let ndc = clip.xy / clip.w;
    if any(abs(ndc) >= vec2<f32>(1.0)) {
        return vec2<i32>(-1);
    }
    let at = vec2<f32>(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5);
    return vec2<i32>(measure.viewport.xy + at * measure.viewport.zw);
}

@compute @workgroup_size(1)
fn single() {
    for (var body = 0u; body < 2u; body++) {
        // A body not asked about keeps its last answer (`0x9abe3d`).
        if measure.wanted[body] == 0u {
            continue;
        }
        var open = 0u;
        for (var i = 0u; i < GRID; i++) {
            for (var j = 0u; j < GRID; j++) {
                let at = pixel(measure.quads[body], i, j);
                if at.x >= 0 && textureLoad(depth, at, 0) <= 0.0 {
                    open++;
                }
            }
        }
        shares[body] = f32(open) / f32(GRID * GRID);
    }
}

@compute @workgroup_size(1)
fn multi() {
    let samples = textureNumSamples(depth_ms);
    for (var body = 0u; body < 2u; body++) {
        if measure.wanted[body] == 0u {
            continue;
        }
        var open = 0u;
        for (var i = 0u; i < GRID; i++) {
            for (var j = 0u; j < GRID; j++) {
                let at = pixel(measure.quads[body], i, j);
                if at.x < 0 {
                    continue;
                }
                for (var s = 0u; s < samples; s++) {
                    if textureLoad(depth_ms, at, i32(s)) <= 0.0 {
                        open++;
                    }
                }
            }
        }
        shares[body] = f32(open) / f32(GRID * GRID * samples);
    }
}
