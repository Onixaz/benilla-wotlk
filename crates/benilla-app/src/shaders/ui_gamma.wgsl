// The UI lane's last pass: the display-gamma ramp over the byte the reference's RAMDAC would read.
// A plain swapchain view stores the result as it is; an sRGB one (`SRGB_OUT`) converts on write,
// which `srgb_to_linear` undoes to the exact byte.
// Alpha is coverage and passes through.

#import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput

@group(0) @binding(0) var screen_texture: texture_2d<f32>;
@group(0) @binding(1) var screen_sampler: sampler;
// `.x` = the `gamma` CVar; the rest is padding (a uniform is 16-byte aligned).
@group(0) @binding(2) var<uniform> ramp: vec4<f32>;

// sRGB to linear (IEC 61966-2-1), the exact inverse of `ui_quad.wgsl`'s `linear_to_srgb`.
fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let higher = pow((max(c, vec3<f32>(0.0)) + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    let lower = c / 12.92;
    return select(higher, lower, c <= vec3<f32>(0.04045));
}

@fragment
fn fs_decode(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let ui = textureSample(screen_texture, screen_sampler, in.uv);
    var rgb = ui.rgb;
    // The reference's hardware ramp `pow(i / 255, gamma)`. The branch keeps gamma 1
    // an exact identity and the floor guards `log2(0)` inside `pow`.
    if (ramp.x != 1.0) {
        rgb = pow(max(rgb, vec3<f32>(1e-6)), vec3<f32>(ramp.x));
    }
#ifdef SRGB_OUT
    rgb = srgb_to_linear(rgb);
#endif
    return vec4<f32>(rgb, ui.a);
}
