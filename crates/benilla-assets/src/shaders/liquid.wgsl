// Liquid shader, one arm per reference liquid renderer:
//   ADT MCLQ river/ocean: `ocean0_s.bls`, the depth swatch on stage 0 and
//     the animated sheet on stage 1; the only arm with a depth ramp.
//   WMO MLIQ water, split on `MOGP.flags & 0x48`: exterior
//     binds `MapObjExtWater0.bls`, interior is fixed-function and unlit.
//   Magma/slime, `vsLiquidMagma.bls` and `psLiquidMagma.bls`: the sheet times the vertex colour is
//     the opaque body.
//
// The ADT combine, `Shaders\Pixel\ocean0_s.bls` (0.25 is the program's own `PARAM`):
//   rgb   = primary·colorTex.rgb + detail.rgb + (secondary + 0.25)·detail.a
//   alpha = colorTex.a
// colorTex is the depth swatch off the zone's `Light.dbc` water bands (IntBand 16/17 river/lake,
// 14/15 ocean), rebuilt every frame; detail is the `lake_a` or
// `ocean_h` frame, near-black RGB and the ripple in alpha, which its authored mips fade with
// distance, so the sampler's mips and anisotropy matter; primary is the lit default white vertex
// (`glColorMaterial`); secondary is the sun sheen.
// The ADT water alpha is the swatch's own: the LUT texture binds only behind
//Which never holds one (its one store, is 0).
// Deviation: this is the `specular`/`pixelShaders` = 1 leg the reference install runs; both CVars
//Default to 0, where water has no program, no specular, a plain ADD
// combine and no blend. An active ARB program bypasses the texture environment.
//
// Culling is off for every kind: all four reference liquid passes disable GL_CULL_FACE. Water
// blends with depth write off; magma and slime are opaque and write depth. Output is raw gamma.

#import bevy_pbr::{
    mesh_functions,
    forward_io::Vertex,
    view_transformations::position_world_to_clip,
    mesh_view_bindings::{view, globals},
}

@group(#{MATERIAL_BIND_GROUP}) @binding(100) var frames: texture_2d_array<f32>;
@group(#{MATERIAL_BIND_GROUP}) @binding(101) var frames_samp: sampler;

struct LiquidParams {
    // x = fullbright (magma/slime); y = ocean swatch; z = interior fog; w = sun-sheen shininess.
    kind: vec4<f32>,
    // x = renderer (`LiquidPath`): 0 = ADT MCLQ, 1 = WMO exterior, 2 = WMO interior; yzw reserved.
    path: vec4<f32>,
    // x, z = seconds the sheet takes to slide by one repeat in u, in v (magma/slime only, 0 =
    // still); y = frame count; w = clock enable (0 on a deterministic run).
    anim: vec4<f32>,
};
@group(#{MATERIAL_BIND_GROUP}) @binding(102) var<uniform> w: LiquidParams;

// The prefix of the shared global light (`lighting::global_light`); it must match row for row.
struct WowLight {
    light_ambient: vec4<f32>,      // 0  rgb = ambient; w = the character ambient (unread)
    light_diffuse: vec4<f32>,      // 1  rgb = sun diffuse; w = clamp flag
    light_sun: vec4<f32>,          // 2  xyz = sun travel direction (to-light = −xyz)
    light_spec: vec4<f32>,         // 3  rgb = row-9 specular colour; w = terrain shininess, unread
    fog_color: vec4<f32>,          // 4  rgb = scene fog (block 1, gamma 0..1); w = enable (>0.5)
    fog_params: vec4<f32>,         // 5  x = start yd; y = end yd; w = the farclip wall
    _unused: array<vec4<f32>, 6>,  // 6-11
    _shadow_mode: vec4<f32>,       // 12
    water_river: array<vec4<f32>, 2>, // 13-14 river/lake shallow, deep (IntBand 16/17); w = alpha
    water_ocean: array<vec4<f32>, 2>, // 15-16 ocean shallow, deep (IntBand 14/15); w = alpha
    _grade: vec4<f32>,             // 17
    wmo_fog_color: vec4<f32>,      // 18 rgb = interior fog (block 2); w = enable
    wmo_fog_params: vec4<f32>,     // 19 x = start yd; y = end yd
    point_count: vec4<f32>,        // 20 z = the scene fog's rate, w = the interior fog's
};
@group(#{MATERIAL_BIND_GROUP}) @binding(90) var<storage, read> wow_light: WowLight;

struct LiquidVsOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) world_position: vec4<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) depth: f32,
    // The sun sheen, per vertex and interpolated, as the reference's fixed-function stage does.
    @location(4) secondary_vtx: vec3<f32>,
    // An interior pool's `MOMT.diffColor`, as its reference vertex carries; white elsewhere.
    @location(5) vcolor: vec4<f32>,
    // `MeshTag` bit 30: the room's per-frame interior-fog gate, as in the reference.
    @location(6) @interpolate(flat) room_fog: u32,
    // The fog factor ([`vertex_fog`]), per vertex as the liquid programs write `result.fogcoord`
    // and the fixed-function arm's vertex fog computes it, then interpolated.
    @location(7) fog: f32,
}

// Sun sheen (`secondary`): the Blinn highlight `light_spec.rgb · (N·H)^shininess`.
fn sun_sheen(world_normal: vec3<f32>, world_pos: vec3<f32>) -> vec3<f32> {
    let n = normalize(world_normal);
    let to_light = -normalize(wow_light.light_sun.xyz);
    // Local viewer, per vertex: the reference sets `GL_LIGHT_MODEL_LOCAL_VIEWER = 1`.
    let to_view = normalize(view.world_position.xyz - world_pos);
    let half_v = normalize(to_light + to_view);
    let ndoth = max(dot(n, half_v), 0.0);
    // No `N·L > 0` specular gate: the sun stays between +20° and +37° (the day-night sun
    // direction), so N·L on the flat up normal is always > 0. Shininess is water's own (6.0) and
    // material specular is white (`SetRenderState(3, 0xffffffff)`). The reference's specular light
    // colour (the light object's `+0x48` to `glLightfv(GL_SPECULAR)`) is not pinned; row 9 stands
    // in for it.
    return wow_light.light_spec.rgb * pow(ndoth, max(w.kind.w, 1.0));
}

fn anim_time() -> f32 {
    return w.anim.w * globals.time;
}

// The 24 fps flip, 30 frames over 1.25 s, floored to a whole frame.
fn frame_layer() -> i32 {
    return i32(floor(anim_time() * 24.0) % max(w.anim.y, 1.0));
}

// How far a sheet that slides by one repeat in `seconds` has slid (`0x8a34b0`).
fn slide(seconds: f32) -> f32 {
    if (seconds <= 0.0) {
        return 0.0;
    }
    return fract(anim_time() / seconds);
}

fn apply_scroll(uv: vec2<f32>) -> vec2<f32> {
    // Added after the vertex's own coordinates, as `vsLiquidMagma.bls` adds the matrix's
    // translation. The reference's phase is the machine's uptime, so only the direction and the
    // period match. REPEAT wrapping hides the reset.
    return uv + vec2<f32>(slide(w.anim.x), slide(w.anim.z));
}

// The reference's fog curve, as every world vertex program computes it from its fog constants
// (`vsLiquidWater.bls` and `vsLiquidMagma.bls` c4; the models' c30, which the fog setter builds
// from start, end and rate at `0x873210` and uploads at `0x8733cb`): the linear factor
// `(end - z) / (end - start)` clamped to [0, 1], raised to the rate (row 20; 0 reads as 1).
fn fog_curve(span: vec2<f32>, rate: f32, eye_z: f32) -> f32 {
    let linear = clamp((span.y - eye_z) / max(span.y - span.x, 0.001), 0.0, 1.0);
    let r = select(1.0, rate, rate > 0.0);
    return select(pow(linear, r), linear, r == 1.0);
}

// Planar eye-Z fog in gamma space through `fog_curve`, as terrain.wgsl; GL_FOG defaults on and
// no liquid pass turns it off. Block 1 (`+0x70/74/78`) is the scene fog; block 2
// (`+0x80/84/88`) is the interior haze, eased toward the MFOG or zone target over about 4 s
//. Only the WMO geometry pass and the WMO liquid pass
//Submit block 2, under the room gate: `w.kind.z` is its
// static half (`MOGI & 0x48`), `room_fog` the per-frame half. The factor is the vertex stage's,
// interpolated (`in.fog`, [`vertex_fog`]); the colour is the same gate's block.
fn apply_fog(rgb: vec3<f32>, factor: f32, room_fog: u32) -> vec3<f32> {
    let room = w.kind.z > 0.5 && room_fog != 0u;
    let fog_color = select(wow_light.fog_color, wow_light.wmo_fog_color, room);
    if (fog_color.w <= 0.5) {
        return rgb;
    }
    return mix(fog_color.xyz, rgb, factor);
}

// One vertex's fog factor at planar eye depth `eye_z`: block 2 under the room gate (`room`), else
// block 1, each by its rate. The interior WMO water arm (`fixed_function`) has no vertex program
// there: the device's linear vertex fog (`D3DRS_FOGVERTEXMODE` = linear, range fog off, set at
// `0x6a3ab5`) takes it, so it stays linear, per vertex too. Magma's program raises it by the rate
// in a building too. Every liquid writes its factor per vertex and fogs by its interpolation, so
// a quad crossing the fog's start or end, or under a rate other than 1, fogs by its corners'
// factors, not by the curve of the interpolated depth.
fn vertex_fog(room: bool, fixed_function: bool, eye_z: f32) -> f32 {
    let span = select(wow_light.fog_params.xy, wow_light.wmo_fog_params.xy, room);
    let own_rate = select(wow_light.point_count.z, wow_light.point_count.w, room);
    let rate = select(own_rate, 1.0, fixed_function);
    return fog_curve(span, rate, eye_z);
}

@vertex
fn vertex(in: Vertex) -> LiquidVsOut {
    var out: LiquidVsOut;
    let world_from_local = mesh_functions::get_world_from_local(in.instance_index);
    out.world_position =
        mesh_functions::mesh_position_local_to_world(world_from_local, vec4<f32>(in.position, 1.0));
    out.clip_position = position_world_to_clip(out.world_position.xyz);
    out.world_normal = mesh_functions::mesh_normal_local_to_world(in.normal, in.instance_index);
    out.uv = in.uv;
#ifdef VERTEX_COLORS
    out.vcolor = in.color;
#else
    out.vcolor = vec4<f32>(1.0);
#endif
    // Depth coordinate V (0..1) in UV1.x: the swatch row on ADT water, the alpha ramp on WMO.
    out.depth = in.uv_b.x;
    out.secondary_vtx = sun_sheen(out.world_normal, out.world_position.xyz);
    // ADT surfaces carry no `MeshTag`, so they take the scene fog.
    out.room_fog = mesh_functions::get_tag(in.instance_index) & 0x40000000u;
    out.fog = vertex_fog(
        w.kind.z > 0.5 && out.room_fog != 0u,
        w.kind.z > 0.5 && w.kind.x < 0.5,
        -(view.view_from_world * vec4<f32>(out.world_position.xyz, 1.0)).z,
    );
    return out;
}

// ── The ADT depth swatch ─────────────────────────────────────────────────────────────────────
//
//Fills an 8×64 texture, each row the same across its 8 columns, with an exact
// byte-space integer accumulator, `row(i) = c0 + floor(i * (c1 - c0) / 64)` for i = 0..63, so
// row 63 stops short of the deep endpoint. On the ocean (selector 0) the last row's HSV value is
// scaled by 0.9, which `floor(0.9 * byte)` reproduces within 1/255,
// and its alpha is forced to 255. Sampling is LINEAR, no mip, clamped
// (flags `0x201`), so V maps to texel `V*64 - 0.5` and the ocean darkening ramps over the last
// 1/64 of V. The WMO arms use the 256-entry ramp instead, which a plain lerp
// reproduces.
fn swatch_row(shallow: vec4<f32>, deep: vec4<f32>, i: f32, ocean: bool) -> vec4<f32> {
    // RGB endpoints are bytes already, so they round back exactly; alpha
    // endpoints are `LightParams` floats the reference quantizes with `floor(v*255)`.
    let c0 = vec4<f32>(round(shallow.rgb * 255.0), floor(shallow.w * 255.0));
    let c1 = vec4<f32>(round(deep.rgb * 255.0), floor(deep.w * 255.0));
    let row = c0 + floor(i * (c1 - c0) / 64.0);
    if ocean && i >= 63.0 {
        return vec4<f32>(floor(row.rgb * 0.9), 255.0) / 255.0;
    }
    return row / 255.0;
}

/// The swatch sampled at depth coord `v`, LINEAR across the two rows it falls between.
fn swatch_at(shallow: vec4<f32>, deep: vec4<f32>, v: f32, ocean: bool) -> vec4<f32> {
    let t = clamp(v * 64.0 - 0.5, 0.0, 63.0);
    let i0 = floor(t);
    return mix(
        swatch_row(shallow, deep, i0, ocean),
        swatch_row(shallow, deep, min(i0 + 1.0, 63.0), ocean),
        t - i0,
    );
}

@fragment
fn fragment(in: LiquidVsOut) -> @location(0) vec4<f32> {
    // The far-clip wall, as terrain and models: discard beyond `fog_params.w` (0 disables it).
    if (wow_light.fog_params.w > 0.0) {
        let clip_z = -(view.view_from_world * vec4<f32>(in.world_position.xyz, 1.0)).z;
        if (clip_z > wow_light.fog_params.w) {
            discard;
        }
    }

    // The animated frame; `view.mip_bias` is the render-scale LOD compensation, 0 at native.
    let detail = textureSampleBias(
        frames,
        frames_samp,
        apply_scroll(in.uv),
        frame_layer(),
        view.mip_bias,
    );

    // Magma/slime: the sheet times the vertex colour is the opaque body, unlit but fogged. The colour
    // is an interior pool's `MOMT.diffColor` (`0x793f15`), white in an exterior group and on terrain
    // (`0x7ce448`).
    if (w.kind.x > 0.5) {
        let body = in.vcolor.rgb * detail.rgb;
        return vec4<f32>(apply_fog(body, in.fog, in.room_fog), 1.0);
    }

    // V, from the authored depth byte CPU-side: clamp(byte/42) on river/lake (LUT,
    //Saturating near 5 yd), clamp(byte/255) on ocean (LUT,
    //), both built. One V indexes colour and alpha alike.
    let depth = clamp(in.depth, 0.0, 1.0);
    var shallow = wow_light.water_river[0];
    var deep = wow_light.water_river[1];
    if (w.kind.y > 0.5) {
        shallow = wow_light.water_ocean[0];
        deep = wow_light.water_ocean[1];
    }
    // ---- The WMO water arms: opacity is the per-vertex authored byte through the zone's linear
    // alpha ramp, carried in `in.depth`.
    let vtx_alpha = mix(shallow.w, deep.w, depth);
    if (w.path.x > 1.5) {
        // ---- WMO interior: fixed-function whatever the CVars,
        // lighting off (`0x0e = 0`), fog on (`0x0f = 1`), combine preset `(0x1f, 3)`:
        //     rgb = clamp(Cf + Ct)      alpha = clamp(Af + At)
        // Cf is the pool's raw `MOMT.diffColor`; the vertex has no normal, so no sun and no sheen.
        // Preset 3 is `GL_ADD` through `GL_COMBINE` on both channels (`COMBINE_ALPHA` at
        //), so the ripple adds to the pool's opacity rather than multiplying it.
        let body = clamp(in.vcolor.rgb + detail.rgb, vec3<f32>(0.0), vec3<f32>(1.0));
        return vec4<f32>(
            apply_fog(body, in.fog, in.room_fog),
            clamp(vtx_alpha + detail.a, 0.0, 1.0),
        );
    }
    if (w.path.x > 0.5) {
        // ---- WMO exterior: `Shaders\Pixel\MapObjExtWater0.bls`,
        // the shader leg of the gate:
        //     rgb = primary.rgb + detail.rgb + secondary·detail.a      alpha = primary.a
        // No `+0.25`, which is the ADT program's own. Lighting is on (`0x0e` never set), so
        // primary = band · clamp(ambient + diffuse·max(N·L, 0)), the band one flat colour for
        // every nibble: the deep river row, `LightIntBand` sub-17 (`water_river[1]`), an immediate
        // in the reference's code. A day-night slot is not a sub: the reference moves sub-8 out to
        // `+0x4c`, so the kernel's slot 16 is sub-17.
        let n_ext = normalize(in.world_normal);
        let to_light_ext = -normalize(wow_light.light_sun.xyz);
        let primary_ext = clamp(
            wow_light.light_ambient.rgb + wow_light.light_diffuse.rgb
                * max(dot(n_ext, to_light_ext), 0.0),
            vec3<f32>(0.0),
            vec3<f32>(1.0),
        ) * deep.rgb;
        let rgb_ext = primary_ext + detail.rgb + in.secondary_vtx * detail.a;
        // Alpha is `fragment.color.primary` alone: the bound program bypasses the texture
        // environment, so the interior arm's `+ At` does not apply.
        return vec4<f32>(apply_fog(rgb_ext, in.fog, in.room_fog), vtx_alpha);
    }

    // The ADT arm. `primary`: the lit white vertex.
    let n = normalize(in.world_normal);
    let to_light = -normalize(wow_light.light_sun.xyz);
    let ndotl = max(dot(n, to_light), 0.0);
    let primary = clamp(
        wow_light.light_ambient.rgb + wow_light.light_diffuse.rgb * ndotl,
        vec3<f32>(0.0),
        vec3<f32>(1.0),
    );

    let secondary = in.secondary_vtx;

    // colorTex: the stage-0 depth swatch.
    let swatch = swatch_at(shallow, deep, depth, w.kind.y > 0.5);

    // The `ocean0_s.bls` combine.
    var rgb = primary * swatch.rgb + detail.rgb + (secondary + vec3<f32>(0.25)) * detail.a;

    // `colorTex.a`, over the same V as the colour: deeper water is more opaque.
    let alpha = swatch.w;

    rgb = apply_fog(rgb, in.fog, in.room_fog);

    // Raw gamma out; alpha blends in gamma space like the reference's bytes.
    return vec4<f32>(rgb, alpha);
}
