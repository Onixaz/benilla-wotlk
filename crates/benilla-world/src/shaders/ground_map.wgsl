// The ground map: overlapping additive ground quads summed top-down in one small texture, which
// the effect lane then lays over the terrain in one draw (`ground_map.rs`).

@group(0) @binding(0) var sheet_texture: texture_2d<f32>;
@group(0) @binding(1) var sheet_sampler: sampler;

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec4<f32>,
    @location(2) @interpolate(flat) slab: vec2<f32>,
};

@vertex
fn vertex(
    @location(0) pos: vec2<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) slab: vec2<f32>,
) -> VertexOutput {
    var out: VertexOutput;
    // `pos` is the map's own uv, its v down.
    out.clip_position = vec4<f32>(pos.x * 2.0 - 1.0, 1.0 - pos.y * 2.0, 0.0, 1.0);
    out.uv = uv;
    out.color = color;
    out.slab = slab;
    return out;
}

struct FragmentOutput {
    // `(rgb·a, a)`, the additive blend's own premultiply.
    @location(0) sum: vec4<f32>,
    // The alpha-weighted height and slab half-height, for the fade the final draw applies.
    @location(1) slab: vec2<f32>,
};

@fragment
fn fragment(in: VertexOutput) -> FragmentOutput {
    let c = textureSample(sheet_texture, sheet_sampler, in.uv) * in.color;
    var out: FragmentOutput;
    out.sum = vec4<f32>(c.rgb * c.a, c.a);
    out.slab = in.slab * c.a;
    return out;
}
