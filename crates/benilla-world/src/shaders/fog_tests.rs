//! The world shaders' fog factor, per vertex and interpolated, as 12340's.
//!
//! Every world vertex program of 12340 writes the fog factor per vertex: the models' from c30,
//! which the fog setter builds from start, end and rate (`0x873210`, uploaded at `0x8733cb`),
//! `Terrain.bls` from c12, the liquids' from c4 and `rain.bls` from c0, each
//! `min(max(z·a + b, 0)^rate, 1)` into `result.fogcoord`; the pixel programs (`ARB_fog_linear`)
//! take it interpolated across the triangle. A draw that binds no program fogs through the D3D
//! device's linear vertex fog (`D3DRS_FOGVERTEXMODE` = linear at `0x6a3ab5`, range fog off), per
//! vertex as well. So a triangle that crosses the fog's start or end, and any triangle under a
//! rate other than 1, fogs by the interpolation of its corners' factors, not by the curve of the
//! interpolated depth.
//!
//! Each shader's own `vertex_fog` is folded by naga as constants at its corners' depths and
//! checked against that law; its fragment must take the factor as the interpolant and compute no
//! curve of its own; its vertex stage must write it on the vertex's own depth.

/// A shipped shader function's parameter names and body.
fn function(src: &str, name: &str) -> (Vec<String>, String) {
    let at = src
        .find(&format!("fn {name}("))
        .unwrap_or_else(|| panic!("fn {name}"));
    let open = at + name.len() + 4;
    let close = open + src[open..].find(')').expect("the parameters");
    let params = src[open..close]
        .split(',')
        .map(|p| p.split(':').next().unwrap().trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let start = close + src[close..].find("{\n").expect("the body") + 2;
    let body = src[start..start + src[start..].find("\n}").expect("closed")].to_string();
    (params, body)
}

/// The text of one entry point or function, from its `fn` to its closing brace at column 0.
fn stage<'a>(src: &'a str, head: &str) -> &'a str {
    let at = src.find(head).unwrap_or_else(|| panic!("{head}"));
    &src[at..at + src[at..].find("\n}").expect("closed")]
}

/// Inlines a shipped function's straight-line body as module-scope `const`s, its calls into the
/// shader's other functions inlined the same way, so naga folds the whole as constants at parse
/// time.
struct Fold<'a> {
    src: &'a str,
    bindings: &'a [(&'a str, String)],
    out: String,
    calls: usize,
}

impl Fold<'_> {
    /// Emits `name(args)`; returns the name of the constant that holds its result.
    fn call(&mut self, name: &str, args: &[String]) -> String {
        let (params, body) = function(self.src, name);
        assert_eq!(params.len(), args.len(), "{name}'s arguments");
        self.calls += 1;
        let prefix = format!("{name}{}_", self.calls);
        let mut scope: Vec<String> = params.clone();
        for (p, a) in params.iter().zip(args) {
            self.out += &format!("const {prefix}{p} = {a};\n");
        }
        let body: String = body
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for statement in body.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            assert!(
                !statement.starts_with("var ") && !statement.starts_with("if "),
                "{name} is no longer straight-line: `{statement}`"
            );
            if let Some(rest) = statement.strip_prefix("let ") {
                let (local, expr) = rest.split_once(" = ").expect("a let");
                let value = self.expr(expr, &prefix, &scope);
                self.out += &format!("const {prefix}{local} = {value};\n");
                scope.push(local.to_string());
            } else {
                let expr = statement.strip_prefix("return ").expect("a return");
                let value = self.expr(expr, &prefix, &scope);
                self.out += &format!("const {prefix}ret = {value};\n");
                return format!("{prefix}ret");
            }
        }
        panic!("{name} returns nothing");
    }

    /// One expression with its locals renamed, the bound uniforms replaced by their values, and
    /// its calls into the shader's own functions inlined.
    fn expr(&mut self, expr: &str, prefix: &str, scope: &[String]) -> String {
        let mut expr = expr.to_string();
        for (from, to) in self.bindings {
            expr = expr.replace(from, to);
        }
        let chars: Vec<char> = expr.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if !(c.is_ascii_alphanumeric() || c == '_') {
                out.push(c);
                i += 1;
                continue;
            }
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            let after_dot = start > 0 && chars[start - 1] == '.';
            let numeric = word.starts_with(|c: char| c.is_ascii_digit());
            if !numeric
                && !after_dot
                && chars.get(i) == Some(&'(')
                && self.src.contains(&format!("fn {word}("))
            {
                // A call into the shader's own code: split its arguments at depth 0.
                let mut depth = 0;
                let mut args = vec![String::new()];
                i += 1;
                loop {
                    let ch = chars[i];
                    i += 1;
                    match ch {
                        '(' => depth += 1,
                        ')' if depth == 0 => break,
                        ')' => depth -= 1,
                        ',' if depth == 0 => {
                            args.push(String::new());
                            continue;
                        }
                        _ => {}
                    }
                    args.last_mut().unwrap().push(ch);
                }
                let args: Vec<String> = args
                    .iter()
                    .map(|a| self.expr(a.trim(), prefix, scope))
                    .collect();
                out += &self.call(&word, &args);
            } else if !numeric && !after_dot && scope.contains(&word) {
                out += prefix;
                out += &word;
            } else {
                out += &word;
            }
        }
        out
    }
}

/// The light's fog rows as a draw sees them: the scene fog (`fog_params.xy`, rate
/// `point_count.z`) and the interior fog (`wmo_fog_params.xy`, rate `point_count.w`).
#[derive(Clone, Copy)]
struct Fogs {
    scene: [f32; 2],
    scene_rate: f32,
    room: [f32; 2],
    room_rate: f32,
}

impl Fogs {
    fn bindings(self) -> Vec<(&'static str, String)> {
        let v2 = |s: [f32; 2]| format!("vec2<f32>({:?}, {:?})", s[0], s[1]);
        vec![
            ("wow_light.fog_params.xy", v2(self.scene)),
            ("wow_light.wmo_fog_params.xy", v2(self.room)),
            ("wow_light.point_count.z", format!("{:?}", self.scene_rate)),
            ("wow_light.point_count.w", format!("{:?}", self.room_rate)),
        ]
    }
}

/// 12340's per-vertex law, as the programs write it:
/// `min(max((end − z)/(end − start), 0)^rate, 1)`.
fn law(span: [f32; 2], rate: f64, z: f64) -> f64 {
    let linear = (f64::from(span[1]) - z) / f64::from(span[1] - span[0]);
    linear.max(0.0).powf(rate).min(1.0)
}

/// Whether the shipped `vertex_fog` of `src` returns `want` for `args` (the eye depth passed as
/// `{z}`) under `fogs`, to 1e-5: one entry per lane of its result, `None` for a lane not read.
fn vertex_fog_is(src: &str, args: &[&str], z: f64, fogs: Fogs, want: &[Option<f64>]) -> bool {
    let bindings = fogs.bindings();
    let mut fold = Fold {
        src,
        bindings: &bindings,
        out: String::new(),
        calls: 0,
    };
    let args: Vec<String> = args
        .iter()
        .map(|a| a.replace("{z}", &format!("{z:?}")))
        .collect();
    let got = fold.call("vertex_fog", &args);
    let module = fold.out;
    assert!(
        !module.contains("wow_light"),
        "a binding left unbound:\n{module}"
    );
    let lanes = ["x", "y", "z", "w"];
    let test = |negate: bool| {
        let all: Vec<String> = want
            .iter()
            .enumerate()
            .filter_map(|(i, &w)| {
                let lane = if want.len() == 1 {
                    String::new()
                } else {
                    format!(".{}", lanes[i])
                };
                w.map(|w| format!("abs({got}{lane} - {:?}) < 1e-5", w as f32))
            })
            .collect();
        let all = all.join(" && ");
        let all = if negate { format!("!({all})") } else { all };
        wgpu::naga::front::wgsl::parse_str(&format!("{module}const_assert {all};\n")).is_ok()
    };
    let (yes, no) = (test(false), test(true));
    assert!(yes != no, "not a constant any more:\n{module}");
    yes
}

/// The fog the triangles are laid in, 100 to 300 yd.
const SPAN: [f32; 2] = [100.0, 300.0];
/// Triangles that cross the fog's start, cross its end, and lie inside it, their corners' depths
/// as fractions of the way from the start to the end, read at a pixel that weights its corners
/// [`WEIGHTS`].
const TRIANGLES: [(&str, [f64; 3]); 3] = [
    ("across the start", [-0.2, 0.2, 0.2]),
    ("across the end", [0.8, 1.2, 1.2]),
    ("inside", [0.25, 0.75, 0.75]),
];
const WEIGHTS: [f64; 3] = [0.5, 0.25, 0.25];

/// The [`TRIANGLES`]' corner depths in `span`.
fn corners(span: [f32; 2], fractions: [f64; 3]) -> [f64; 3] {
    fractions.map(|t| f64::from(span[0]) + t * f64::from(span[1] - span[0]))
}

/// For each triangle in `span` and each of `rates`, the shader's own factor at each corner
/// (`factor(z, rate, want)` true when the shipped function gives 12340's `want` there), and that
/// the pixel's interpolated factor is not the curve of its interpolated depth wherever 12340's is
/// not: every triangle that crosses the start or end, and every one at a rate other than 1.
fn pin_triangles(
    what: &str,
    span: [f32; 2],
    rates: &[f64],
    mut factor: impl FnMut(f64, f64, f64) -> bool,
) {
    for &rate in rates {
        for (name, fractions) in TRIANGLES {
            let corners = corners(span, fractions);
            let at_corners = corners.map(|z| law(span, rate, z));
            for (z, want) in corners.iter().zip(at_corners) {
                assert!(
                    factor(*z, rate, want),
                    "{what}, {name}, rate {rate}: not {want} at {z} yd"
                );
            }
            let pixel: f64 = at_corners.iter().zip(WEIGHTS).map(|(f, w)| f * w).sum();
            let depth: f64 = corners.iter().zip(WEIGHTS).map(|(z, w)| z * w).sum();
            let per_pixel = law(span, rate, depth);
            let differs = (pixel - per_pixel).abs() > 2.0 / 255.0;
            assert_eq!(
                differs,
                rate != 1.0 || name != "inside",
                "{what}, {name}, rate {rate}: {pixel} at the pixel against {per_pixel} per pixel"
            );
        }
    }
}

/// A fragment that takes its factors from the interpolant and computes no curve of its own.
fn fragment_takes_the_interpolant(what: &str, fragment: &str, reads: &[&str]) {
    for read in reads {
        assert!(
            fragment.contains(read),
            "{what}: the fragment no longer reads `{read}`"
        );
    }
    for curve in [
        "fog_curve(",
        "vertex_fog(",
        "effect_fog(",
        "rain_fog(",
        "eye_z) /",
    ] {
        assert!(
            !fragment.contains(curve),
            "{what}: the fragment fogs by `{curve}` again"
        );
    }
}

/// A shader's text, read where it is used so that an undo run's edit of the file reaches it.
fn crlf(src: &str) -> String {
    src.replace('\r', "")
}

/// The scene fog at `rate` over [`SPAN`], an interior fog of its own.
fn scene_at(rate: f64) -> Fogs {
    Fogs {
        scene: SPAN,
        scene_rate: rate as f32,
        room: [10.0, 40.0],
        room_rate: 3.0,
    }
}

/// The interior fog at `rate` over [`SPAN`], a scene fog of its own.
fn room_at(rate: f64) -> Fogs {
    Fogs {
        scene: [500.0, 700.0],
        scene_rate: 1.5,
        room: SPAN,
        room_rate: rate as f32,
    }
}

/// M2s and WMOs on the entity lane (`wow_model.wgsl`), every permutation: x the batch's own fog,
/// the scene's or under tag bit 30 the interior's, each by its rate; y the scene fog, which a
/// unified TRANS batch's lit pass takes beside its ambient pass's own.
#[test]
fn a_model_fogs_by_its_corners_factors() {
    let src = crlf(include_str!(
        "../../../benilla-assets/src/shaders/wow_model.wgsl"
    ));
    pin_triangles("an outdoor model", SPAN, &[1.0, 2.0], |z, rate, want| {
        let fogs = scene_at(rate);
        vertex_fog_is(&src, &["false", "{z}"], z, fogs, &[Some(want), Some(want)])
    });
    pin_triangles(
        "a model under the interior fog",
        SPAN,
        &[1.0, 2.0],
        |z, rate, want| {
            let fogs = room_at(rate);
            let scene = law(fogs.scene, f64::from(fogs.scene_rate), z);
            vertex_fog_is(&src, &["true", "{z}"], z, fogs, &[Some(want), Some(scene)])
        },
    );
    let vertex = stage(&src, "fn vertex(vertex: WowVertex)");
    assert!(vertex.contains(
        "    out.fog = vertex_fog(\n        \
         (mesh_functions::get_tag(vertex.instance_index) & 0x40000000u) != 0u,\n        \
         -(view_rot * p_cam).z,\n    );"
    ));
    let fragment = stage(&src, "fn fragment(in: WowVsOut)");
    fragment_takes_the_interpolant(
        "a model",
        fragment,
        &["let factor = in.fog.x;", "let lit_factor = in.fog.y;"],
    );
}

/// The retained static lane (`static_gx.wgsl`): as the entity lane, the interior triple by record
/// bit 14.
#[test]
fn a_static_item_fogs_by_its_corners_factors() {
    let src = crlf(include_str!(
        "../../../benilla-scene/src/shaders/static_gx.wgsl"
    ));
    pin_triangles(
        "an outdoor static item",
        SPAN,
        &[1.0, 2.0],
        |z, rate, want| {
            let fogs = scene_at(rate);
            vertex_fog_is(&src, &["false", "{z}"], z, fogs, &[Some(want), Some(want)])
        },
    );
    pin_triangles(
        "a static item under the interior fog",
        SPAN,
        &[1.0, 2.0],
        |z, rate, want| {
            let fogs = room_at(rate);
            let scene = law(fogs.scene, f64::from(fogs.scene_rate), z);
            vertex_fog_is(&src, &["true", "{z}"], z, fogs, &[Some(want), Some(scene)])
        },
    );
    let vertex = stage(&src, "fn vertex(v: GxVertex)");
    assert!(vertex.contains("out.fog = vertex_fog((rec.w & 16384u) != 0u, -view_pos.z);"));
    // The exiled item's collapsed corners write one too.
    assert_eq!(vertex.matches("out.fog = ").count(), 2);
    let fragment = stage(&src, "fn fragment(in: GxVsOut)");
    fragment_takes_the_interpolant(
        "a static item",
        fragment,
        &["let factor = in.fog.x;", "let lit_factor = in.fog.y;"],
    );
}

/// Terrain (`terrain.wgsl`): the scene fog by its rate, `Terrain.bls`'s `result.fogcoord`.
#[test]
fn the_ground_fogs_by_its_corners_factors() {
    let src = crlf(include_str!(
        "../../../benilla-assets/src/shaders/terrain.wgsl"
    ));
    pin_triangles("the ground", SPAN, &[1.0, 2.0], |z, rate, want| {
        vertex_fog_is(&src, &["{z}"], z, scene_at(rate), &[Some(want)])
    });
    let vertex = stage(&src, "fn vertex(in: TerrainVertex)");
    assert!(vertex.contains("out.fog = vertex_fog(out.world_position.w);"));
    let fragment = stage(&src, "fn fragment(in: TerrainVsOut)");
    fragment_takes_the_interpolant("the ground", fragment, &["let factor = in.fog;"]);
}

/// Liquids (`liquid.wgsl`), every arm: the scene fog by its rate (ADT water, WMO exterior water,
/// magma and slime outdoors); the interior block under the room gate by its rate (magma in a
/// building); the fixed-function interior water arm linear, by either block.
#[test]
fn a_liquid_fogs_by_its_corners_factors() {
    let src = crlf(include_str!(
        "../../../benilla-assets/src/shaders/liquid.wgsl"
    ));
    pin_triangles(
        "water or magma outdoors",
        SPAN,
        &[1.0, 2.0],
        |z, rate, want| {
            vertex_fog_is(
                &src,
                &["false", "false", "{z}"],
                z,
                scene_at(rate),
                &[Some(want)],
            )
        },
    );
    pin_triangles("magma in a building", SPAN, &[1.0, 2.0], |z, rate, want| {
        vertex_fog_is(
            &src,
            &["true", "false", "{z}"],
            z,
            room_at(rate),
            &[Some(want)],
        )
    });
    // The fixed-function arm: linear under either block whatever its rate.
    for (room, fogs) in [("false", scene_at(2.0)), ("true", room_at(2.0))] {
        pin_triangles("interior water", SPAN, &[1.0], |z, _, want| {
            vertex_fog_is(&src, &[room, "true", "{z}"], z, fogs, &[Some(want)])
        });
    }
    let vertex = stage(&src, "fn vertex(in: Vertex)");
    assert!(vertex.contains(
        "    out.fog = vertex_fog(\n        w.kind.z > 0.5 && out.room_fog != 0u,\n        \
         w.kind.z > 0.5 && w.kind.x < 0.5,\n        \
         -(view.view_from_world * vec4<f32>(out.world_position.xyz, 1.0)).z,\n    );"
    ));
    let fragment = stage(&src, "fn fragment(in: LiquidVsOut)");
    assert_eq!(fragment.matches("apply_fog(").count(), 4, "every arm fogs");
    assert_eq!(fragment.matches(", in.fog, in.room_fog)").count(), 4);
    fragment_takes_the_interpolant("a liquid", fragment, &[]);
    let apply = stage(&src, "fn apply_fog(");
    fragment_takes_the_interpolant(
        "a liquid",
        apply,
        &["return mix(fog_color.xyz, rgb, factor);"],
    );
}

/// The effect lane (`wow_effect.wgsl`), its three vertex stages (the CPU-written quads, ribbons,
/// decals and ground maps, the GPU-expanded particles, and rain's GPU-expanded streaks): x an M2
/// effect's fog by its model's rate (`CDiffuse_T1`, `Color_T1`, `Diffuse_Proj_Proj`) or the drift
/// cloud's linear vertex fog; y rain's forced fog, linear over its own span, which `rain.bls`
/// writes per vertex too.
#[test]
fn an_effect_fogs_by_its_corners_factors() {
    use crate::particles::buffer::EffectFog;
    let src = crlf(include_str!("wow_effect.wgsl"));
    let row = |fog: EffectFog| {
        let r = fog.params_row();
        format!("vec4<f32>({:?}, {:?}, {:?}, {:?})", r.x, r.y, r.z, r.w)
    };
    for fog in [
        EffectFog::Scene,
        EffectFog::Black,
        EffectFog::White,
        EffectFog::Grey,
    ] {
        let fog = row(fog);
        pin_triangles("an M2 effect", SPAN, &[1.0, 2.0], |z, rate, want| {
            vertex_fog_is(
                &src,
                &[fog.as_str(), "{z}"],
                z,
                scene_at(rate),
                &[Some(want), None],
            )
        });
    }
    // The drift cloud: linear whatever the scene's rate.
    let drift = row(EffectFog::FixedScene);
    pin_triangles("the drift cloud", SPAN, &[1.0], |z, _, want| {
        vertex_fog_is(
            &src,
            &[drift.as_str(), "{z}"],
            z,
            scene_at(2.0),
            &[Some(want), None],
        )
    });
    let rain = EffectFog::Rain.params_row();
    let span = [rain.z, rain.w];
    let rain = row(EffectFog::Rain);
    pin_triangles("rain", span, &[1.0], |z, _, want| {
        vertex_fog_is(
            &src,
            &[rain.as_str(), "{z}"],
            z,
            scene_at(2.0),
            &[None, Some(want)],
        )
    });
    for head in [
        "fn vertex(\n    @builtin(vertex_index)",
        "fn vertex(@builtin(vertex_index) corner: u32, drop: Streak)",
        "fn vertex(v: Vertex)",
    ] {
        let vertex = stage(&src, head);
        assert!(
            vertex.contains("out.fog = vertex_fog(wow_params.fog, out.view_z);"),
            "{head}"
        );
    }
    let fragment = stage(&src, "fn fragment(in: VertexOutput)");
    fragment_takes_the_interpolant(
        "an effect",
        fragment,
        &["let factor = in.fog.x;", "let factor = in.fog.y;"],
    );
}
