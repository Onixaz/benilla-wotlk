//! The `WowModelMaterial` build for every M2 and WMO instance: a `StandardMaterial` base for
//! texture, alpha and cull plus the `WowModelExt` shading, deduped so a shared look is one draw.

use benilla_formats::{ModelBlend, WmoBatchClass};
use bevy::asset::AssetId;
use bevy::mesh::MeshTag;
use bevy::prelude::*;
use bevy::render::render_resource::{Buffer, Face};

use benilla_assets::materials::{WowModelExt, WowModelMaterial, VANILLA_ALPHA_KEY_REF};

mod batch;
pub mod lazy;
pub mod park;
mod sort;

pub use batch::{
    BatchVariants, EntityUvLane, M2BatchMaterials, ModelMaterials, OffWorldBatch, SkyboxBatch,
};
pub use sort::{EffectKind, EffectSort, M2BatchSort, RanksUnder, SortOrigin};

/// Whether a batch alpha puts the batch in the transparent pass: the reference's test
/// (`0x821a20`) is `alpha < 0.99999`, so a fixed-point track sampled a hair under 1 stays opaque.
pub fn is_partial_alpha(alpha: f32) -> bool {
    alpha < 0.99999
}

/// Yards of transparent sort bias per authored batch step: a model's coplanar batches tie on one
/// mesh centre, and the reference keeps their authored order inside the instance's sort key. Under
/// [`benilla_formats::owner_last_rung`]'s 1-yd floor, over f32 noise at 500 yd.
pub(crate) const BATCH_ORDER_SORT_EPS: f32 = 1e-3;

/// The eps product's ceiling, since `depth_bias as i32` is a pipeline-key axis: under 1.0, and
/// under `FAR_KEY_PULL` for the far twins. Past index 899 batches tie.
pub(crate) const BATCH_ORDER_SORT_CAP: f32 = 0.9;

/// `WOW_NO_ALPHATEST=1`: every cutout batch draws opaque, in the static-gx bake too.
pub fn alphatest_disabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("WOW_NO_ALPHATEST").is_some())
}

/// `WOW_WMO_BIAS=0`: the WMO batch clip-z nudge off.
fn wmo_bias_off() -> bool {
    static OFF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OFF.get_or_init(|| matches!(std::env::var("WOW_WMO_BIAS").as_deref(), Ok("0")))
}

/// The material-dedup key: batches that agree on every field share one material.
#[derive(PartialEq, Eq, Hash)]
pub struct MatKey {
    /// The bound light buffer: the world, a portrait booth and char select each bind their own.
    light: bevy::render::render_resource::BufferId,
    texture: Option<AssetId<Image>>,
    blend: ModelBlend,
    two_sided: bool,
    is_wmo: bool,
    is_interior: bool,
    is_emissive: bool,
    is_additive: bool,
    fade_variant: bool,
    /// M2 render flag 0x10 (0x08 for `no_depth_test`), honoured by `specialize`.
    no_depth_write: bool,
    no_depth_test: bool,
    /// The batch's fog colour policy, packed into `clutter_fade.z` bits 4-6.
    fog_policy: benilla_formats::FogPolicy,
    /// The batch samples the generated sphere-map coordinate, not its vertex UVs.
    env_map: bool,
    /// The batch's shadow bits ([`shadow_markers`]).
    shadow: u32,
    /// The static terrain-shade selector, fixed per placement.
    shade: ShadeSel,
    /// Authored batch index + 1 (0 = unordered): the transparent sort bias of every batch, and for
    /// WMO the clip-z nudge too (MOBA batches draw in strict file order).
    batch_order: u16,
    /// The `Arc<UvAnim>` pointer, stable while its model is loaded: one material per UV loop.
    uv_anim: Option<usize>,
    /// [`uv_turn_key`]: a batch whose texture transform turns or scales owns its material, since
    /// the rows its rotation and scale write ride the material (`anim_slots.z`).
    uv_turn: Option<usize>,
    /// The `Arc<RgbAnim>` pointer, keyed like [`Self::uv_anim`]; `None` is a static vertex tint.
    rgb_anim: Option<usize>,
    /// The WMO batch's MOBA section: an interior group's INT and TRANS batches light differently.
    wmo_class: Option<WmoBatchClass>,
    /// The WMO MOMT SIDN night-glow colour, gamma RGB bytes.
    sidn: Option<[u8; 3]>,
    /// The WMO MOMT WINDOW flag: an interior-group batch on the brighter midpoint light.
    window: bool,
    /// The MOHD ambient of a WMO batch under its root's unified law (MOHD `0x2`).
    wmo_unified: Option<[u8; 3]>,
    /// A depth-prime twin ([`zfill_material`], the reference's `M2UseZFill` clone).
    zfill: bool,
    /// A WMO skybox batch ([`crate::skybox`]), with its own pipeline and sort rung.
    sky_depth: bool,
    /// The placement owning this material when its animated loop follows the instance's sequence
    /// (the BRM lava bubbles' flipbook); `None` for the shared material.
    instance: Option<Entity>,
    /// The combiner's shader code and stage flags ([`Stage2::lanes`]), its stage-1 texture, and
    /// its stage-1 transform's address.
    stage2: Option<Stage2Key>,
    /// The batch's constant alpha, as its bits.
    batch_alpha: u32,
}

/// [`MatKey::stage2`]: the shader code, stage flags, stage-1 texture and stage-1 transform address.
type Stage2Key = (u32, u32, Option<AssetId<Image>>, Option<usize>);

/// A batch's pixel combiner ([`benilla_formats::Combiner`]) and its loaded stage-1 texture.
#[derive(Clone, Copy)]
pub struct Stage2<'a> {
    pub combiner: &'a benilla_formats::Combiner,
    pub texture: Option<&'a Handle<Image>>,
}

impl<'a> Stage2<'a> {
    /// The stage of an authored batch, `None` where it draws the one-stage modulate.
    pub fn of(sub: &'a benilla_assets::ModelSubmesh) -> Option<Self> {
        Some(Self {
            combiner: sub.geometry.combiner.as_ref()?,
            texture: sub.texture2.as_ref(),
        })
    }

    /// `WowModelExt::combiner`'s `(x, y)`: the shader code + 1, and bit 0 stage 1 on the sphere
    /// map, bit 1 stage 0 on the second UV set.
    fn lanes(self) -> (u32, u32) {
        let c = self.combiner;
        (
            c.shader.code() + 1,
            u32::from(c.stage1_env) | (u32::from(c.stage0_t2) << 1),
        )
    }
}

/// The static terrain-shade selector in `sun_scale.x`, which the shader thresholds into the
/// reference's intensities (2.5 lit, 1.0 day/night, 0.5 shadowed; `[node+0xa4]`). Entities are
/// always [`ShadeSel::Lit`] and shade per instance by the `MeshTag` byte.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShadeSel {
    /// Entity M2s only: the 2.5 and its 3.3333/s chase live on the WENTITY light node
    /// (`[obj+0xe0]`), which [`crate::entity_shade`] ramps per instance into the `MeshTag` byte for
    /// units, players and GameObjects alike.
    Lit,
    /// Lit ground at 1.0: exterior WMO MODD props and ADT map doodads, never the 2.5 site; a map
    /// doodad's placement `[+0xa4]` is only ever 0.0, 0.5 or 1.0.
    Matte,
    /// The base sits on MCSH-shadowed terrain: the reference's dim 0.5.
    Shaded,
    /// An authored M2 light rig (the glue create booth): the probe in slot 0 of the material's own
    /// light buffer, plus the four nearest point lights; no sun or MCSH.
    Rig,
}

impl ShadeSel {
    /// The `sun_scale.x` value, matching `wow_model.wgsl`'s thresholds (1.5 rig, 0.85 lit,
    /// 0.5 matte, else shaded).
    pub fn selector(self) -> f32 {
        match self {
            ShadeSel::Lit => 1.0,
            ShadeSel::Matte => 0.6,
            ShadeSel::Shaded => 0.2,
            ShadeSel::Rig => 2.0,
        }
    }
}

/// A batch's constant alpha for its material ([`benilla_formats::AlphaAnim::material_alpha`]), 1
/// where it has none.
pub fn batch_alpha(anim: Option<&std::sync::Arc<benilla_formats::AlphaAnim>>) -> f32 {
    anim.and_then(|a| a.material_alpha()).unwrap_or(1.0)
}

/// The material key of a batch's texture-transform rotation and scale: the address of its rotation
/// loop, else of its scaling loop, both stable while the model is loaded and the batch's own.
/// `None` when the transform only translates.
pub fn uv_turn_key(sub: &benilla_assets::ModelSubmesh) -> Option<usize> {
    sub.uv_rot_seq
        .as_ref()
        .map(|r| std::sync::Arc::as_ptr(r) as usize)
        .or_else(|| {
            sub.uv_scale_seq
                .as_ref()
                .map(|s| std::sync::Arc::as_ptr(s) as usize)
        })
}

/// A material-dedup cache, one per model-spawning subsystem; entries expire by distance if swept.
pub type MaterialCache = benilla_assets::SpatialCache<MatKey, Handle<WowModelMaterial>>;

/// Build or fetch the deduped [`WowModelMaterial`] for one model batch. `fade_variant` marks the
/// blend twin every fade rides, built with the source blend, never `Blend`: the twin always blends
/// but its alpha test keys on the stored mode, so AlphaKey keeps its 224/255 cutout and Opaque has
/// none. `batch_alpha` is the batch's constant alpha ([`batch_alpha`]).
pub fn model_material(
    cache: &mut MaterialCache,
    materials: &mut Assets<WowModelMaterial>,
    texture: Option<Handle<Image>>,
    blend: ModelBlend,
    two_sided: bool,
    is_wmo: bool,
    is_interior: bool,
    is_emissive: bool,
    is_additive: bool,
    fade_variant: bool,
    no_depth_write: bool,
    no_depth_test: bool,
    fog_policy: benilla_formats::FogPolicy,
    env_map: bool,
    shadow: benilla_formats::ShadowRule,
    shade: ShadeSel,
    batch_order: u16,
    uv_anim: Option<&std::sync::Arc<benilla_formats::UvAnim>>,
    uv_turn: Option<usize>,
    rgb_anim: Option<&std::sync::Arc<benilla_formats::RgbAnim>>,
    wmo_class: Option<WmoBatchClass>,
    sidn: Option<[u8; 3]>,
    window: bool,
    wmo_unified: Option<[u8; 3]>,
    sky_depth: bool,
    light: &Buffer,
    instance: Option<Entity>,
    stage2: Option<Stage2<'_>>,
    batch_alpha: f32,
) -> Handle<WowModelMaterial> {
    let lanes = stage2.map(Stage2::lanes);
    let shadow = shadow_markers(shadow);
    let key = MatKey {
        light: light.id(),
        texture: texture.as_ref().map(Handle::id),
        blend,
        two_sided,
        is_wmo,
        is_interior,
        is_emissive,
        is_additive,
        fade_variant,
        no_depth_write,
        no_depth_test,
        fog_policy,
        env_map,
        shadow,
        shade,
        batch_order,
        uv_anim: uv_anim.map(|a| std::sync::Arc::as_ptr(a) as usize),
        uv_turn,
        rgb_anim: rgb_anim.map(|a| std::sync::Arc::as_ptr(a) as usize),
        wmo_class,
        sidn,
        window,
        wmo_unified,
        zfill: false,
        sky_depth,
        instance,
        stage2: stage2.zip(lanes).map(|(s, (code, flags))| {
            (
                code,
                flags,
                s.texture.map(Handle::id),
                s.combiner
                    .uv1
                    .as_ref()
                    .map(|u| u as *const benilla_formats::StageUv as usize),
            )
        }),
        batch_alpha: batch_alpha.to_bits(),
    };
    if let Some(h) = cache.fetch(&key) {
        return h;
    }
    // An additive batch is a (ONE, ONE) add of gamma-space premultiplied colour: the shader and
    // `specialize` must key on the same `clutter_fade.z` bit 2.
    let source_cutout = blend == ModelBlend::AlphaTest && !alphatest_disabled();
    let alpha_mode = if is_additive || fade_variant {
        // A fade twin always blends; its source blend only sets the cutout marker.
        AlphaMode::Blend
    } else {
        match blend {
            ModelBlend::Opaque => AlphaMode::Opaque,
            ModelBlend::AlphaTest if source_cutout => AlphaMode::Mask(VANILLA_ALPHA_KEY_REF),
            ModelBlend::AlphaTest => AlphaMode::Opaque,
            // Mod/Mod2x multiply what is drawn, so they need the scene under them; `specialize`
            // sets the multiply factors from the marker bits below.
            ModelBlend::Blend | ModelBlend::Mod | ModelBlend::Mod2x => AlphaMode::Blend,
        }
    };
    // Single-sided unless the M2's 0x04 flag is set.
    let cull_mode = if two_sided { None } else { Some(Face::Back) };
    // Transparent batches only: opaque passes never sort by it. Tying past index 899 is safe:
    // the eps matters only for same-centre stacks (M2 item overlays), and WMO batches sort by
    // their own centres. Skybox transparents take their own rung under the world's; its painted
    // cube faces draw opaque, as in the reference.
    let depth_bias = if !matches!(alpha_mode, AlphaMode::Blend) {
        0.0
    } else if sky_depth {
        skybox_sort_bias(batch_order)
    } else {
        (f32::from(batch_order) * BATCH_ORDER_SORT_EPS).min(BATCH_ORDER_SORT_CAP)
    };
    let base = match texture {
        Some(image) => StandardMaterial {
            base_color_texture: Some(image),
            alpha_mode,
            double_sided: two_sided,
            cull_mode,
            depth_bias,
            ..default()
        },
        // No texture: the reference disables the texture stage and draws the flat vertex colour, a
        // white modulate whose alpha test passes everywhere. Blend and cull still apply, so an
        // untextured fade twin keeps its alpha path.
        None => StandardMaterial {
            base_color: Color::WHITE,
            alpha_mode,
            double_sided: two_sided,
            cull_mode,
            depth_bias,
            ..default()
        },
    };
    let handle = lazy::defer(
        materials,
        WowModelMaterial {
            base,
            extension: WowModelExt {
                // x, y, w are the clutter fade (0 here); z packs the markers `specialize` keys on.
                clutter_fade: Vec4::new(
                    0.0,
                    0.0,
                    // Bits: 0 no depth write (M2 0x10), 1 no depth test (0x08), 2 additive, 3
                    // opaque intent (the shader pins alpha to 1.0: Metal has bound opaque draws
                    // with blending on when an extra camera exists), 4-6 fog policy, 7 Mod
                    // (DST_COLOR, ZERO) and 8 Mod2x (DST_COLOR, SRC_COLOR), exact because the
                    // framebuffer holds gamma as in the reference, 10 twin cutout (the source
                    // alpha-tests: 224/255 on the unfaded alpha; an Opaque source has no test), 12
                    // env map, 13 sky depth, 15 opaque fade (a faded single-stage Opaque batch
                    // takes its alpha from the primary colour alone, `0x836600`), 16-18 takes no
                    // shadow map, never casts, always casts, 19 cut as a caster though opaque
                    // ([`shadow_markers`]).
                    marker_word(
                        shadow
                            | u32::from(
                                u16::from(no_depth_write)
                                    | (u16::from(no_depth_test) << 1)
                                    | (u16::from(is_additive) << 2)
                                    | (u16::from(
                                        matches!(blend, ModelBlend::Opaque | ModelBlend::AlphaTest)
                                            && !fade_variant
                                            && !is_additive,
                                    ) << 3)
                                    | (u16::from(fog_policy as u8) << 4)
                                    | (u16::from(blend == ModelBlend::Mod) << 7)
                                    | (u16::from(blend == ModelBlend::Mod2x) << 8)
                                    | (u16::from(fade_variant && source_cutout)
                                        * TWIN_CUTOUT_MARKER)
                                    | (u16::from(env_map) * ENV_MAP_MARKER)
                                    | (u16::from(sky_depth) * SKY_DEPTH_MARKER)
                                    | (u16::from(opaque_fade_marker(
                                        blend,
                                        fade_variant,
                                        is_additive,
                                        stage2.is_some(),
                                    )) * OPAQUE_FADE_MARKER),
                            ),
                    ),
                    0.0,
                ),
                // x WMO (FFP N·L × MOCV), y fade variant, z WMO interior group (sun off), w unlit:
                // M2 UNLIT 0x01, or WMO UNLIT on an exterior group (the interior drawer ignores
                // it). M2 Mod/Mod2x are always unlit, and additive is lit unless 0x01 is set
                // (the per-blend-mode lit table `{1,1,1,1,1,0,0}`).
                model_flags: Vec4::new(
                    if is_wmo { 1.0 } else { 0.0 },
                    if fade_variant { 1.0 } else { 0.0 },
                    if is_interior { 1.0 } else { 0.0 },
                    if is_emissive
                        || (!is_wmo && matches!(blend, ModelBlend::Mod | ModelBlend::Mod2x))
                    {
                        1.0
                    } else {
                        0.0
                    },
                ),
                // x the shade selector. y the WMO batch order, uniform data, not a pipeline key:
                // the vertex stage scales clip z by (1 + y·2⁻²³), so a later coplanar batch wins in
                // any draw order, as in MOBA order. zw the UV-animation offset at t = 0, the seed
                // the per-frame table row is added to, before the rotation and scale of the affine
                // row (`anim_slots.z`) turn the result about (½, ½).
                sun_scale: {
                    let uv0 = uv_anim.map_or([0.0, 0.0], |a| a.sample(0.0));
                    // WMO only: M2 coplanar layers pass GreaterEqual at equal depth, and their
                    // order is the sort bias.
                    let order = if !is_wmo || wmo_bias_off() {
                        0.0
                    } else {
                        f32::from(batch_order)
                    };
                    Vec4::new(shade.selector(), order, uv0[0], uv0[1])
                },
                // xyz the animated M2Color tint's first key (white when static: the vertex colours
                // carry it). w the WMO interior class: INT batches draw unlit tex × MOCV and TRANS
                // batches lerp lit to baked by the MOCV alpha; exterior and M2 are 0.
                tint: {
                    let t0 = rgb_anim.map_or([1.0, 1.0, 1.0], |a| a.sample(0.0));
                    // The unified drawer lerps the TRANS batches of exterior groups too (`0x7a95de`).
                    let class_lane =
                        match (is_wmo && (is_interior || wmo_unified.is_some()), wmo_class) {
                            (true, Some(WmoBatchClass::Int)) => 1.0,
                            (true, Some(WmoBatchClass::Trans)) => 2.0,
                            _ => 0.0,
                        };
                    Vec4::new(t0[0], t0[1], t0[2], class_lane)
                },
                // xyz the SIDN emissive, ramped by the night fraction; w the WINDOW flag.
                sidn: {
                    let c = sidn.unwrap_or([0, 0, 0]);
                    Vec4::new(
                        f32::from(c[0]) / 255.0,
                        f32::from(c[1]) / 255.0,
                        f32::from(c[2]) / 255.0,
                        if window { 1.0 } else { 0.0 },
                    )
                },
                // Zero until a sampler registers this material and bakes its table slot in once.
                anim_slots: Vec4::ZERO,
                // xyz the MOHD ambient, w the unified law (MOHD 0x2).
                wmo_unified: wmo_unified.map_or(Vec4::ZERO, |c| {
                    Vec4::new(
                        f32::from(c[0]) / 255.0,
                        f32::from(c[1]) / 255.0,
                        f32::from(c[2]) / 255.0,
                        1.0,
                    )
                }),
                // z what the batch's constant alpha takes off, 0 = none.
                combiner: {
                    let (code, flags) = lanes.unwrap_or((0, 0));
                    Vec4::new(code as f32, flags as f32, 1.0 - batch_alpha, 0.0)
                },
                // xy stage 1's offset at t = 0, the seed its table row is added to.
                stage1: {
                    let uv1 =
                        stage2
                            .and_then(|s| s.combiner.uv1.as_ref())
                            .map_or([0.0, 0.0], |u| {
                                u.seq
                                    .as_ref()
                                    .and_then(|s| s.seq(None))
                                    .or(u.anim.as_deref())
                                    .map_or([0.0, 0.0], |a| a.sample(0.0))
                            });
                    Vec4::new(uv1[0], uv1[1], 0.0, 0.0)
                },
                texture2: stage2.and_then(|s| s.texture.cloned()),
                light_buf: light.clone(),
            },
        },
    );
    cache.insert(key, handle.clone());
    handle
}

/// `clutter_fade.z` marker bit 9: this material is a depth-prime twin ([`zfill_material`]).
pub(crate) const ZFILL_MARKER: u16 = 1 << 9;

/// `clutter_fade.z` marker bit 10: the twin's source alpha-tests, so the shader keeps the 224/255
/// cutout while blending. Never on an Opaque source: mode 0 has no alpha test.
pub(crate) const TWIN_CUTOUT_MARKER: u16 = 1 << 10;

/// `clutter_fade.z` marker bit 12: texture coordinates from the view-space reflection vector, the
/// reference's `texture_unit_lookup > 2` env stage; fragment-only, so not a `WowModelKey` axis.
pub(crate) const ENV_MAP_MARKER: u16 = 1 << 12;

/// `clutter_fade.z` marker bit 13: a WMO skybox batch, whose pipeline pins the far depth at the
/// vertex with no raster bias; a `WowModelKey` axis, so every other draw keeps its real depth.
pub(crate) const SKY_DEPTH_MARKER: u16 = 1 << 13;

/// `clutter_fade.z` marker bit 15: a single-stage `ModelBlend::Opaque` fade twin. Blend 0 forces
/// stage 0 to op 0 (`0x836980`), whose program samples only the texture's rgb and passes the
/// primary alpha (`0x836600`, alpha-op table `0xaf59e8`); faded, the batch blends as Alpha
/// (`0x81fe90`, table `0xa453b0`), so the fragment outputs `obj_fade` alone. Fragment-only, not a
/// `WowModelKey` axis.
pub(crate) const OPAQUE_FADE_MARKER: u16 = 1 << 15;

/// `clutter_fade.z` marker bit 16: the batch takes no shadow map ([`shadow_markers`]).
pub(crate) const UNSHADED_MARKER: u32 = 1 << 16;

/// `clutter_fade.z` marker bits 17 and 18: the batch never casts, or casts whatever its blend
/// ([`benilla_formats::ShadowCast`]), read by `wow_model_shadow.wgsl`.
pub(crate) const NEVER_CASTS_MARKER: u32 = 1 << 17;
pub(crate) const ALWAYS_CASTS_MARKER: u32 = 1 << 18;

/// `clutter_fade.z` marker bit 19: the batch is cut in the shadow maps though it draws opaque
/// ([`benilla_formats::ShadowRule::cutout`]), a `WowModelKey` axis that gives its caster pipeline
/// the fragment stage.
pub(crate) const CASTER_CUTOUT_MARKER: u32 = 1 << 19;

/// The `clutter_fade.z` word as the material holds it: exact in an `f32` up to bit 23.
pub(crate) fn marker_word(bits: u32) -> f32 {
    debug_assert!(bits < 1 << 24);
    bits as f32
}

/// A batch's shadow bits in `clutter_fade.z`. A lit batch takes the maps, an additive one like an
/// opaque one, unless render flag `0x100` says not (`0x81f28f`); the shader reads whether it is lit.
/// A multiply batch takes none: it draws unlit, and the light set-up that binds the maps skips it
/// (`0x873d0d`).
fn shadow_markers(rule: benilla_formats::ShadowRule) -> u32 {
    (u32::from(rule.unshaded) * UNSHADED_MARKER)
        | (u32::from(rule.cutout) * CASTER_CUTOUT_MARKER)
        | match rule.cast {
            benilla_formats::ShadowCast::ByBlend => 0,
            benilla_formats::ShadowCast::Never => NEVER_CASTS_MARKER,
            benilla_formats::ShadowCast::Always => ALWAYS_CASTS_MARKER,
        }
}

/// Whether a material carries [`OPAQUE_FADE_MARKER`]: single-stage `ModelBlend::Opaque` fade twin,
/// not additive, with no two-stage combiner.
#[inline]
pub(crate) fn opaque_fade_marker(
    blend: ModelBlend,
    fade_variant: bool,
    is_additive: bool,
    has_combiner: bool,
) -> bool {
    blend == ModelBlend::Opaque && fade_variant && !is_additive && !has_combiner
}

/// [`BATCH_ORDER_SORT_EPS`] for the skybox lane: one f32 ulp at the −6e4 rung (2⁻⁸), since 1e-3
/// would round away there. Every sky batch shares the camera's translation (the bones are baked into
/// the mesh), so the sort adds one view-z to every bias and adjacent steps never tie or swap.
pub(crate) const SKYBOX_ORDER_EPS: f32 = 0.003_906_25;

/// The skybox band's ceiling within a rung: with [`FAR_KEY_PULL`] every batch of a rung lands on
/// one pipeline-key integer. It ties past index 250; the largest sky, `ShadowmoonIllidan.m2`, has
/// 143 batches.
pub(crate) const SKYBOX_ORDER_CAP: f32 = 0.98;

/// The batch-order field's stride per sky rung ([`skybox_order`]): above any sky's batch count.
pub(crate) const SKYBOX_RUNG_STRIDE: u16 = 256;

/// A sky batch's order key: the draw rung (blend slot 0 to 2, then the override sky,
/// [`crate::skybox::SKY_RUNGS`]) and the authored batch order + 1, in one `u16` so the material
/// cache keys rungs apart.
pub fn skybox_order(rung: usize, batch_order: u16) -> u16 {
    let rung = u16::try_from(rung).unwrap_or(u16::MAX / SKYBOX_RUNG_STRIDE);
    rung.saturating_mul(SKYBOX_RUNG_STRIDE)
        .saturating_add(batch_order.min(SKYBOX_RUNG_STRIDE - 1))
}

/// A batch's slot in the skybox band: its rung's pipeline-key integer plus its batch order, so each
/// sky draws whole before the next, as the sky render does (`0x7f09b0`).
fn skybox_sort_bias(order: u16) -> f32 {
    let rung = f32::from(order / SKYBOX_RUNG_STRIDE);
    let batch = order % SKYBOX_RUNG_STRIDE;
    crate::sky_order::WMO_SKYBOX_BIAS + rung - FAR_KEY_PULL
        + (f32::from(batch) * SKYBOX_ORDER_EPS).min(SKYBOX_ORDER_CAP)
}

/// The depth-prime twin's sort bias in yards (negative draws earlier), past the spread of one
/// model's part centres so all its twins draw before any colour part, as the reference's one sort
/// key per instance with twins first does (`cmd+0x14 = model+0x84`). 8 yd covers humanoids and
/// mounts; a taller model can keep some self-overlap, and a transparent sorting within 8 yd behind
/// a fading body draws after its prime and clips where the body covers it. As a raster depth bias
/// it is ~2⁻²⁰ relative, away from the eye.
pub(crate) const ZFILL_SORT_BIAS: f32 = -8.0;

/// Build or fetch the depth-prime twin for one fadeable entity batch, the reference's `M2UseZFill`
/// clone: while a model is translucent, a colour-masked, z-writing copy of each depth-writing batch
/// draws first, so only its nearest surface blends. `cutout` marks an AlphaKey source, whose twin
/// keeps its alpha test as the reference's does (mode 0 has none); it must match what the colour
/// pass discards, or the holes get depth walls. Colour-only inputs are canonical, so twins dedupe.
pub fn zfill_material(
    cache: &mut MaterialCache,
    materials: &mut Assets<WowModelMaterial>,
    texture: Option<Handle<Image>>,
    two_sided: bool,
    cutout: bool,
    light: &Buffer,
) -> Handle<WowModelMaterial> {
    let key = MatKey {
        light: light.id(),
        texture: texture.as_ref().map(Handle::id),
        blend: if cutout {
            ModelBlend::AlphaTest
        } else {
            ModelBlend::Blend
        },
        two_sided,
        is_wmo: false,
        is_interior: false,
        is_emissive: false,
        is_additive: false,
        fade_variant: cutout,
        no_depth_write: false,
        no_depth_test: false,
        fog_policy: benilla_formats::FogPolicy::Scene,
        env_map: false,
        shadow: 0,
        shade: ShadeSel::Lit,
        batch_order: 0,
        uv_anim: None,
        uv_turn: None,
        rgb_anim: None,
        wmo_class: None,
        sidn: None,
        window: false,
        wmo_unified: None,
        zfill: true,
        // No skybox batch has a twin: the sky writes no depth.
        sky_depth: false,
        instance: None,
        stage2: None,
        batch_alpha: 1.0f32.to_bits(),
    };
    if let Some(h) = cache.fetch(&key) {
        return h;
    }
    let cull_mode = if two_sided { None } else { Some(Face::Back) };
    let base = StandardMaterial {
        base_color_texture: texture,
        // Blend for the transparent pass's sort; `specialize` turns blend and colour writes off.
        alpha_mode: AlphaMode::Blend,
        depth_bias: ZFILL_SORT_BIAS,
        double_sided: two_sided,
        cull_mode,
        ..default()
    };
    let handle = lazy::defer(
        materials,
        WowModelMaterial {
            base,
            extension: WowModelExt {
                clutter_fade: Vec4::new(
                    0.0,
                    0.0,
                    f32::from(ZFILL_MARKER | if cutout { TWIN_CUTOUT_MARKER } else { 0 }),
                    0.0,
                ),
                // `y` stays 0: the zfill pipeline forces its own depth write.
                model_flags: Vec4::ZERO,
                sun_scale: Vec4::new(ShadeSel::Lit.selector(), 0.0, 0.0, 0.0),
                tint: Vec4::new(1.0, 1.0, 1.0, 0.0),
                sidn: Vec4::ZERO,
                anim_slots: Vec4::ZERO,
                wmo_unified: Vec4::ZERO,
                // Depth only: the cutout reads stage 0's alpha.
                combiner: Vec4::ZERO,
                stage1: Vec4::ZERO,
                texture2: None,
                light_buf: light.clone(),
            },
        },
    );
    cache.insert(key, handle.clone());
    handle
}

/// `clutter_fade.z` marker bit 11: a far-side-of-water twin, whose −4e4 sort rung `specialize`
/// keeps out of the raster depth bias (a 0.5% pull that clips coplanar sheen layers).
pub(crate) const FAR_SIDE_MARKER: u16 = 1 << 11;

/// A transparent material's far-side twin, one water rung down so the water paints over it; the
/// app's pipeline warm pass builds through this too, so their keys cannot drift.
pub fn far_twin_of(near: &WowModelMaterial) -> WowModelMaterial {
    let mut far = near.clone();
    far.base.depth_bias = far_sort_bias(far.base.depth_bias);
    far.extension.clutter_fade.z = far_markers(far.extension.clutter_fade.z);
    far
}

/// The pull on every far-side sort slot, so every `near` in `[0, 0.99]` truncates to one
/// pipeline-key integer; a uniform shift, so nothing reorders.
const FAR_KEY_PULL: f32 = 0.99;

/// The twin's sort slot: one water rung under the source's, less [`FAR_KEY_PULL`].
fn far_sort_bias(near: f32) -> f32 {
    near + crate::sky_order::FAR_SIDE_BIAS - FAR_KEY_PULL
}

/// The twin's `clutter_fade.z` word: [`FAR_SIDE_MARKER`] added, every other marker kept.
fn far_markers(z: f32) -> f32 {
    marker_word(z as u32 | u32::from(FAR_SIDE_MARKER))
}

/// The live far twins, by near id and back. The handles are strong: a pair lives until
/// [`classify_water_side`]'s sweep finds no batch carrying its near identity.
#[derive(Resource, Default)]
pub struct FarSideTwins {
    to_far:
        bevy::platform::collections::HashMap<AssetId<WowModelMaterial>, Handle<WowModelMaterial>>,
    to_near:
        bevy::platform::collections::HashMap<AssetId<WowModelMaterial>, Handle<WowModelMaterial>>,
    /// The copies that hold a waterline of their own ([`waterline_copy_of`]), by source and word,
    /// and each one's source.
    to_waterline: bevy::platform::collections::HashMap<WaterlineKey, Handle<WowModelMaterial>>,
    from_waterline:
        bevy::platform::collections::HashMap<AssetId<WowModelMaterial>, Handle<WowModelMaterial>>,
}

/// A source material and the waterline word's bits.
type WaterlineKey = (AssetId<WowModelMaterial>, [u32; 2]);

fn waterline_key(
    source: AssetId<WowModelMaterial>,
    word: crate::straddle::ClipWord,
) -> WaterlineKey {
    (source, word.map(f32::to_bits))
}

/// `source` clipped at `word`: the straddle split of a batch with no rig slot, whose word no table
/// row holds. It rides the clutter lane's fade depths, unread off clutter.
fn waterline_copy_of(
    source: &WowModelMaterial,
    word: crate::straddle::ClipWord,
) -> WowModelMaterial {
    let mut copy = source.clone();
    copy.extension.clutter_fade.x = word[1];
    copy.extension.clutter_fade.y = word[0];
    copy
}

/// On a straddling batch with no rig slot: the waterline its material holds. The Visibility
/// authority composes it into its pick, as it does [`FarSideOfWater`].
#[derive(Component, Clone, Copy, PartialEq)]
#[component(storage = "SparseSet")]
pub struct WaterlineClip(crate::straddle::ClipWord);

impl FarSideTwins {
    /// The live far twin of `near`; a miss means it is not built yet, and the caller keeps `near`.
    pub fn far_of(&self, near: &Handle<WowModelMaterial>) -> Option<&Handle<WowModelMaterial>> {
        self.to_far.get(&near.id())
    }

    /// The near identity of a far twin or a waterline copy, for the mat-anim registry, which keys
    /// by near id.
    pub(crate) fn near_of(
        &self,
        id: AssetId<WowModelMaterial>,
    ) -> Option<AssetId<WowModelMaterial>> {
        let near = self.to_near.get(&id).map(Handle::id);
        self.from_waterline
            .get(&near.unwrap_or(id))
            .map(Handle::id)
            .or(near)
    }

    /// The live copy of `source` that holds `clip`'s waterline; a miss means it is not built yet.
    pub fn waterline_of(
        &self,
        source: &Handle<WowModelMaterial>,
        clip: &WaterlineClip,
    ) -> Option<&Handle<WowModelMaterial>> {
        self.to_waterline.get(&waterline_key(source.id(), clip.0))
    }
}

/// The handle a material owner writes: its pick, or the pick's far twin on a [`FarSideOfWater`]
/// entity, so every writer agrees on one handle per frame. An opaque pick has no twin and stands.
pub fn far_resolved<'a>(
    want: &'a Handle<WowModelMaterial>,
    far: bool,
    twins: &'a FarSideTwins,
) -> &'a Handle<WowModelMaterial> {
    if far {
        twins.far_of(want).unwrap_or(want)
    } else {
        want
    }
}

/// This batch draws on the eye's far side of the water plane; for a `DoodadFade` holder the
/// Visibility authority composes it into its own pick.
#[derive(Component)]
pub struct FarSideOfWater;

/// How long the twin GC may wait for a full walk after a part despawns: it bounds an orphaned
/// pair's life while walking's steady despawns cost ~0.5 full walks/s.
const GC_DEADLINE_SECS: f32 = 2.0;

/// Swap each transparent M2 batch onto or off its far-side twin: the reference draws a model's
/// transparents on the eye's far side before the water pass, split per model, and every batch
/// carries its model's transform. An instance inside the `±r` band draws on both sides, clipped at
/// the waterline (`M2UseClipPlanes`, [`crate::straddle`]), and so does a batch with no rig slot (a
/// placed doodad's) by its own bound, which clips to the same pixels; WMO translucents never
/// classify. Only
/// changed batches re-classify; the eye crossing the surface or surfaces streaming walk them all.
#[allow(clippy::type_complexity)]
pub(crate) fn classify_water_side(
    interleave: crate::particles::WaterInterleave,
    mut twins: ResMut<FarSideTwins>,
    mut materials: ResMut<Assets<WowModelMaterial>>,
    mut near_edits: MessageReader<AssetEvent<WowModelMaterial>>,
    mut commands: Commands,
    // A ParamSet: the `Changed` query would conflict with the walk's `&mut`.
    mut set: ParamSet<(
        Query<
            Entity,
            (
                With<GlobalTransform>,
                Changed<MeshMaterial3d<WowModelMaterial>>,
                Without<park::ParkedMesh>,
            ),
        >,
        Query<
            (
                Entity,
                &GlobalTransform,
                Option<&bevy::camera::visibility::RenderLayers>,
                &mut MeshMaterial3d<WowModelMaterial>,
                Has<crate::model_fade::DoodadFade>,
                Has<FarSideOfWater>,
                Option<&MeshTag>,
                Has<crate::straddle::StraddlesWater>,
                Option<&bevy::camera::primitives::Aabb>,
                Has<crate::model_fade::FadeMaterials>,
                Option<&WaterlineClip>,
            ),
            // A straddle twin is the classification's output, never its input.
            Without<crate::straddle::StraddleTwinOf>,
        >,
    )>,
    moved: Query<
        Entity,
        (
            With<MeshMaterial3d<WowModelMaterial>>,
            Without<crate::billboard::BillboardCard>,
            // A parked part is undrawn; its unpark re-classifies it below.
            Without<park::ParkedMesh>,
            Or<(
                Changed<GlobalTransform>,
                Changed<bevy::camera::visibility::RenderLayers>,
            )>,
        ),
    >,
    cards: CardMoves,
    reclaimed: Query<Entity, Changed<crate::wmo_portal::UnitWmoRoom>>,
    // An instance entering or leaving its water band re-classifies its whole subtree.
    rebanded: Query<Entity, Changed<crate::straddle::ModelWaterBand>>,
    clips: Res<crate::straddle::WaterClips>,
    children: Query<&Children>,
    // A batch losing its material (the twin GC's trigger), and a part unparked this frame.
    (mut removed, mut unparked): (
        RemovedComponents<MeshMaterial3d<WowModelMaterial>>,
        RemovedComponents<park::ParkedMesh>,
    ),
    time: Res<bevy::time::Time>,
    mut eye_was_submerged: Local<Option<bool>>,
    mut gc_due: Local<Option<f32>>,
) {
    // Mirror a near-asset edit into its live twin. Animation needs none (the twin's clone shares
    // the table slot), and twin writes touch only far ids, so this cannot feed back.
    let edited: Vec<AssetId<WowModelMaterial>> = near_edits
        .read()
        .filter_map(|ev| match ev {
            AssetEvent::Modified { id }
                if twins.to_far.contains_key(id)
                    || twins.to_waterline.keys().any(|(source, _)| source == id) =>
            {
                Some(*id)
            }
            _ => None,
        })
        .collect();
    for id in edited {
        if let Some(near) = materials.get(id).cloned() {
            // A copy's own far twin follows by the event this write sends.
            for ((source, word), copy) in &twins.to_waterline {
                if *source == id {
                    materials
                        .insert(
                            copy.id(),
                            waterline_copy_of(&near, word.map(f32::from_bits)),
                        )
                        .expect("a waterline copy's slot is strongly held");
                }
            }
        }
        if let (Some(near), Some(far)) = (materials.get(id).cloned(), twins.to_far.get(&id)) {
            let far = far.id();
            // Cannot fail: `to_far` holds the twin's strong handle.
            materials
                .insert(far, far_twin_of(&near))
                .expect("far twin slot is strongly held");
        }
    }
    let eye = interleave.eye_submerged();
    let now = time.elapsed_secs();
    // `last()` drains the reader (`next()` would re-arm next frame), and the earliest despawn
    // holds the deadline, so a steady stream cannot push the GC out forever.
    if removed.read().last().is_some() {
        gc_due.get_or_insert(now + GC_DEADLINE_SECS);
    }
    let full = *eye_was_submerged != Some(eye)
        || interleave.surfaces_changed()
        || gc_due.is_some_and(|due| now >= due);
    *eye_was_submerged = Some(eye);
    if full {
        // Any full walk runs the GC's mark, which satisfies a pending deadline.
        *gc_due = None;
    }

    if full {
        let mut used: std::collections::HashSet<AssetId<WowModelMaterial>> =
            std::collections::HashSet::new();
        for item in set.p1().iter_mut() {
            classify_part(
                &interleave,
                &clips,
                &mut twins,
                &mut materials,
                &mut commands,
                Some(&mut used),
                item,
            );
        }
        // Drop pairs whose near identity no live batch carries; a respawn rebuilds its pair lazily.
        if !twins.to_far.is_empty() {
            let stale: Vec<AssetId<WowModelMaterial>> = twins
                .to_far
                .keys()
                .filter(|k| !used.contains(*k))
                .copied()
                .collect();
            for k in stale {
                if let Some(f) = twins.to_far.remove(&k) {
                    twins.to_near.remove(&f.id());
                }
            }
        }
        if twins.to_waterline.values().any(|h| !used.contains(&h.id())) {
            let twins = &mut *twins;
            twins.to_waterline.retain(|_, h| {
                let live = used.contains(&h.id());
                if !live {
                    twins.from_waterline.remove(&h.id());
                }
                live
            });
        }
    } else {
        // Only the changed set; an entity dirty on two legs classifies twice, the second a no-op.
        let handle_dirty: Vec<Entity> = set.p0().iter().chain(unparked.read()).collect();
        let moved_cards: Vec<Entity> = cards.moved();
        let mut parts = set.p1();
        for e in moved.iter().chain(moved_cards).chain(handle_dirty) {
            if let Ok(item) = parts.get_mut(e) {
                classify_part(
                    &interleave,
                    &clips,
                    &mut twins,
                    &mut materials,
                    &mut commands,
                    None,
                    item,
                );
            }
        }
        // A changed room claim or straddle band re-classifies the holder's subtree: both live on
        // the unit root, above its batches, and a claim can change with the unit standing still.
        let mut stack: Vec<Entity> = reclaimed.iter().chain(rebanded.iter()).collect();
        while let Some(e) = stack.pop() {
            if let Ok(ch) = children.get(e) {
                stack.extend(ch.iter());
            }
            if let Ok(item) = parts.get_mut(e) {
                classify_part(
                    &interleave,
                    &clips,
                    &mut twins,
                    &mut materials,
                    &mut commands,
                    None,
                    item,
                );
            }
        }
    }
}

/// One candidate batch for [`classify_part`]: entity, transform, layers, handle, whether the
/// Visibility authority owns the handle, marked far, tag (the straddle slot), marked straddling,
/// bound, whether a fade can write the handle, and the waterline its material holds.
type PartItem<'a> = (
    Entity,
    &'a GlobalTransform,
    Option<&'a bevy::camera::visibility::RenderLayers>,
    Mut<'a, MeshMaterial3d<WowModelMaterial>>,
    bool,
    bool,
    Option<&'a MeshTag>,
    bool,
    Option<&'a bevy::camera::primitives::Aabb>,
    bool,
    Option<&'a WaterlineClip>,
);

/// Gives each parked batch the model walk left to the draws its mesh for this frame's fill, the draw
/// reading the flag and the alpha as it draws (`0x821c7f`, `0x821ea3`-`0x821efd`), on the side of
/// the water it stands on, which [`classify_water_side`] passes over while it is parked.
#[allow(clippy::type_complexity)] // `PartItem`'s query
pub fn take_up_shown(
    mut shown: ResMut<crate::scene_draw::ShownParts>,
    interleave: crate::particles::WaterInterleave,
    clips: Res<crate::straddle::WaterClips>,
    mut twins: ResMut<FarSideTwins>,
    mut materials: ResMut<Assets<WowModelMaterial>>,
    mut commands: Commands,
    mut parts: Query<
        (
            Entity,
            &GlobalTransform,
            Option<&bevy::camera::visibility::RenderLayers>,
            &mut MeshMaterial3d<WowModelMaterial>,
            Has<crate::model_fade::DoodadFade>,
            Has<FarSideOfWater>,
            Option<&MeshTag>,
            Has<crate::straddle::StraddlesWater>,
            Option<&bevy::camera::primitives::Aabb>,
            Has<crate::model_fade::FadeMaterials>,
            Option<&WaterlineClip>,
        ),
        Without<crate::straddle::StraddleTwinOf>,
    >,
) {
    for batch in shown.unparked() {
        if let Ok(item) = parts.get_mut(batch) {
            classify_part(
                &interleave,
                &clips,
                &mut twins,
                &mut materials,
                &mut commands,
                None,
                item,
            );
        }
        commands.entity(batch).queue_silenced(park::take_up_mesh);
    }
}

/// The billboard cards [`classify_water_side`] re-classifies: a card moves with its owner
/// (`BillboardCard::re_place`, a card write) or along its own translation track; its scale pulse
/// changes the transform without moving it, and re-classifies nothing.
#[derive(bevy::ecs::system::SystemParam)]
#[allow(clippy::type_complexity)] // the two card queries, commented inline
pub(crate) struct CardMoves<'w, 's> {
    changed: Query<
        'w,
        's,
        (Entity, &'static crate::billboard::BillboardCard),
        (
            With<MeshMaterial3d<WowModelMaterial>>,
            Without<park::ParkedMesh>,
            Or<(
                Changed<crate::billboard::BillboardCard>,
                Changed<GlobalTransform>,
                Changed<bevy::camera::visibility::RenderLayers>,
            )>,
        ),
    >,
    replaced: Query<
        'w,
        's,
        (),
        (
            With<crate::billboard::BillboardCard>,
            Or<(
                Changed<crate::billboard::BillboardCard>,
                Changed<bevy::camera::visibility::RenderLayers>,
            )>,
        ),
    >,
}

impl CardMoves<'_, '_> {
    /// The cards that moved this frame.
    fn moved(&self) -> Vec<Entity> {
        self.changed
            .iter()
            .filter(|(e, card)| card.tracks_translation() || self.replaced.contains(*e))
            .map(|(e, _)| e)
            .collect()
    }
}

/// Classify one batch. `used` collects the live near identities for the twin GC's mark; the
/// reactive path passes `None`.
fn classify_part(
    interleave: &crate::particles::WaterInterleave,
    clips: &crate::straddle::WaterClips,
    // The `ResMut` itself: a read through `&mut FarSideTwins` would mark it changed, and the
    // Visibility authority re-walks every part on that mark.
    twins: &mut ResMut<FarSideTwins>,
    materials: &mut Assets<WowModelMaterial>,
    commands: &mut Commands,
    used: Option<&mut std::collections::HashSet<AssetId<WowModelMaterial>>>,
    (entity, gt, layers, mut mat, authority_owned, marked, tag, straddling, bound, fades, clip): PartItem<'_>,
) {
    use bevy::camera::visibility::RenderLayers;
    // A booth-layered batch has its own camera and scene, with no world water.
    if layers.is_some_and(|l| !l.intersects(&RenderLayers::default())) {
        return;
    }
    let cur = mat.0.id();
    // A batch with no rig slot has no row to hold its waterline: its own bound decides, and its
    // material holds the word. One a fade writes keeps its slot's word or none.
    let slotless =
        bound.filter(|_| !fades && tag.is_none_or(|t| crate::mesh_tag::rig_of(t.0) == 0));
    let sphere = slotless.map(|b| {
        (
            gt.transform_point(Vec3::from(b.center)),
            gt.affine().matrix3.x_axis.length() * Vec3::from(b.half_extents).length(),
        )
    });
    let point = sphere.map_or(gt.translation(), |(centre, _)| centre);
    // The dry fast path for the reactive walk: a near-side part that does not straddle, over no
    // loaded surface and under a dry eye, stays near whatever its material, so none of the
    // verdict below can move.
    if used.is_none()
        && !interleave.eye_submerged()
        && !marked
        && !straddling
        && !tag.is_some_and(|t| clips.straddles(crate::mesh_tag::rig_of(t.0)))
        && !twins.to_near.contains_key(&cur)
        && interleave.dry_at(point)
    {
        return;
    }
    let (near, swapped) = match twins.to_near.get(&cur) {
        Some(n) => (n.clone(), true),
        None => (mat.0.clone(), false),
    };
    // The batch's own material, under a waterline copy it draws now.
    let near = twins
        .from_waterline
        .get(&near.id())
        .cloned()
        .unwrap_or(near);
    // The current verdict: the marker, or the handle for the batches this system swaps itself.
    let far_now = marked || swapped;
    let qualifies = match materials.get(near.id()) {
        Some(m) => {
            matches!(m.base.alpha_mode, AlphaMode::Blend)
                && m.extension.model_flags.x <= 0.5
                // A WMO skybox sits at the eye and the far depth, on no side of the water plane.
                && (m.extension.clutter_fade.z as u32) & u32::from(SKY_DEPTH_MARKER) == 0
        }
        None => false,
    };
    if !qualifies {
        // A part back on its opaque cutout has no side until it blends again.
        if marked {
            commands.entity(entity).remove::<FarSideOfWater>();
        }
        if straddling {
            commands
                .entity(entity)
                .remove::<crate::straddle::StraddlesWater>();
        }
        if clip.is_some() {
            commands.entity(entity).remove::<WaterlineClip>();
        }
        return;
    }
    // The waterline word of a batch with no slot, in the band its bound's sphere spans.
    let word = sphere.and_then(|(centre, r)| {
        let d = crate::particles::water_height(interleave, Some(entity), centre)?;
        let near_side = if interleave.eye_submerged() {
            -1.0
        } else {
            1.0
        };
        crate::straddle::straddles(d, r, straddling).then_some([centre.y - d, near_side])
    });
    let source = near;
    let near = match word {
        Some(word) => waterline_copy(twins, materials, &source, word),
        None => source.clone(),
    };
    if clip.map(|c| c.0) != word {
        match word {
            Some(word) => commands.entity(entity).insert(WaterlineClip(word)),
            None => commands.entity(entity).remove::<WaterlineClip>(),
        };
    }
    if let Some(used) = used {
        used.insert(source.id());
        used.insert(near.id());
    }
    // A straddler keeps its near identity, clipped to the eye's half, and `sync_straddle_twins`
    // hangs its far twin beside it; the verdict is the word the clip itself reads.
    let straddles =
        word.is_some() || tag.is_some_and(|t| clips.straddles(crate::mesh_tag::rig_of(t.0)));
    if straddles != straddling {
        trace_side(
            if straddles { "straddle" } else { "unstraddle" },
            entity,
            gt,
        );
        if straddles {
            commands
                .entity(entity)
                .insert(crate::straddle::StraddlesWater);
        } else {
            commands
                .entity(entity)
                .remove::<crate::straddle::StraddlesWater>();
        }
    }
    if straddles {
        // Built here, where the store is writable; the twin sync only reads the map.
        far_twin(twins, materials, &near);
    }
    let far = !straddles && crate::particles::far_side_of_water(interleave, Some(entity), point);
    if far == far_now {
        // On or off a waterline copy, on the near side.
        if !far && !authority_owned && mat.0 != near {
            mat.0 = near;
        }
        return;
    }
    trace_side(if far { "far-side" } else { "near-side" }, entity, gt);
    if far {
        // Built for an authority-owned batch too: its owner's pick resolves through the map.
        let far_h = far_twin(twins, materials, &near);
        commands.entity(entity).insert(FarSideOfWater);
        if !authority_owned {
            mat.0 = far_h;
        }
    } else {
        commands.entity(entity).remove::<FarSideOfWater>();
        if !authority_owned {
            mat.0 = near;
        }
    }
}

/// The copy of `source` that holds `word`, built on first ask; `source` must be live, as
/// `qualifies` proved.
fn waterline_copy(
    twins: &mut ResMut<FarSideTwins>,
    materials: &mut Assets<WowModelMaterial>,
    source: &Handle<WowModelMaterial>,
    word: crate::straddle::ClipWord,
) -> Handle<WowModelMaterial> {
    let key = waterline_key(source.id(), word);
    if let Some(h) = twins.to_waterline.get(&key) {
        return h.clone();
    }
    let copy = waterline_copy_of(materials.get(source.id()).unwrap(), word);
    let h = materials.add(copy);
    twins.to_waterline.insert(key, h.clone());
    twins.from_waterline.insert(h.id(), source.clone());
    h
}

/// The far twin of `near`, built on first ask; `near` must be live, as `qualifies` proved.
fn far_twin(
    twins: &mut ResMut<FarSideTwins>,
    materials: &mut Assets<WowModelMaterial>,
    near: &Handle<WowModelMaterial>,
) -> Handle<WowModelMaterial> {
    if let Some(h) = twins.to_far.get(&near.id()) {
        return h.clone();
    }
    let twin = far_twin_of(materials.get(near.id()).unwrap());
    let h = materials.add(twin);
    twins.to_far.insert(near.id(), h.clone());
    twins.to_near.insert(h.id(), near.clone());
    h
}

/// `WOW_MOVE_TRACE_TAGS=fx`: one line per side transition of one batch.
fn trace_side(what: &str, entity: Entity, gt: &GlobalTransform) {
    if !benilla_assets::trace::enabled() {
        return;
    }
    let p = gt.translation();
    benilla_assets::trace::line(
        "fx",
        &format!(
            "{what} mesh e={entity} at=[{:.1},{:.1},{:.1}]",
            p.x, p.y, p.z
        ),
    );
}

/// Replace the fog-policy bits (4-6) of a packed `clutter_fade.z` word, keeping every other
/// marker; the mask lives beside the packer so no caller masks the word by hand.
pub fn replace_fog_policy(z: f32, policy: benilla_formats::FogPolicy) -> f32 {
    marker_word((z as u32 & !(7 << 4)) | ((policy as u32) << 4))
}

/// The model-render lane's registrations.
pub fn plugin(app: &mut App) {
    sort::plugin(app);
    app.init_resource::<crate::scene_draw::ShownParts>();
    app.init_resource::<crate::ext_shadow::EntityCasts>();
    // The scene render's animate (`0x821a20` at `0x79ac13`): before the visibility authority, so
    // its pick sees this frame's side, after the fade resolve, and after the batch's sampled
    // colour alpha so the authority skips on this frame's composed product (`0x821ea3`-`0x821efd`),
    // a walk over models already posed (`0x821b4e`), so both stand where the animate put the batch.
    // The self feather composes the same marker and can lag one frame as the eye crosses the
    // surface; the liquid verdict is decided in the world update ahead of it.
    app.configure_sets(
        PostUpdate,
        ModelVisSet
            .in_set(crate::schedule::ModelAlphaSet)
            .after(crate::schedule::ModelAlphaComposeSet)
            .after(bevy::transform::TransformSystems::Propagate)
            .before(crate::schedule::SceneStep::Pose),
    )
    .configure_sets(
        PostUpdate,
        crate::schedule::ModelAlphaComposeSet
            .in_set(crate::schedule::ModelAlphaSet)
            .after(crate::doodad_anim::sample_mat_anim)
            .before(crate::rig_anim::PosePost),
    );
    app.init_resource::<FarSideTwins>();
    // The model-`Visibility` authority (`benilla-scene::model_visibility::apply_model_visibility`)
    // runs in `ModelVisAuthority` between `classify_water_side` and `take_up_shown`.
    app.configure_sets(
        PostUpdate,
        crate::schedule::ModelVisAuthority.in_set(ModelVisSet),
    )
    .add_systems(
        PostUpdate,
        (
            classify_water_side.before(crate::schedule::ModelVisAuthority),
            take_up_shown.after(crate::schedule::ModelVisAuthority),
        )
            .in_set(ModelVisSet),
    );
    // The material dedup cache and its evictors: by distance, and whole on a cross-map transition.
    app.init_resource::<ModelMaterials>().add_systems(
        Update,
        // A cache's upkeep, no 12340 counterpart: the whole-map drop, then the distance sweep.
        (evict_model_materials, scope_model_materials)
            .chain()
            .in_set(crate::schedule::WorldWork::Update),
    );
    // A material becomes an asset the frame something visible binds it, after the scene animate's
    // batch-alpha writers that can move a part onto its blend twin (`ModelAlphaSet`): before the
    // store publishes its queued `Added` event and before the views' fill moves what it
    // reads, so a twin first bound in the animate draws on that frame.
    app.add_systems(
        PostUpdate,
        lazy::realize_bound
            // Model streaming, no 12340 counterpart: the realized material is the one the
            // scene's draws bind.
            .in_set(crate::schedule::WorldWork::Scene)
            .after(crate::schedule::ModelAlphaSet)
            .before(bevy::asset::AssetEventSystems)
            .before(crate::scene_draw::ViewFill),
    );
    // A long-hidden streamed part puts its `Mesh3d` down, and one its body's cull keeps again takes
    // it up for this frame's walk and draw.
    if park::enabled() {
        app.add_systems(
            PostUpdate,
            park::park_hidden_parts
                // Between the scene's culls, which the time advance follows, and the animate's
                // batch walk (`0x81c9c0` at `0x79ac08`, `0x821a20` at `0x79ac13`).
                .in_set(crate::schedule::WorldWork::Scene)
                .after(crate::schedule::SceneModels)
                .after(bevy::app::AnimationSystems)
                .before(crate::schedule::ModelAlphaSet)
                .before(crate::doodad_anim::sample_mat_anim),
        );
    }
}

/// Expire the material dedup by distance.
fn scope_model_materials(mut scope: crate::art_scope::ArtScope, mut mats: ResMut<ModelMaterials>) {
    scope.apply(&mut mats.0, crate::art_scope::ArtSlot::ModelMats);
}

/// Drop the material dedup whole on a cross-map transition; entries rebuild on demand.
fn evict_model_materials(
    mut changes: MessageReader<crate::world_map::MapChange>,
    mut mats: ResMut<ModelMaterials>,
) {
    if changes.is_empty() {
        return;
    }
    changes.clear();
    info!("model materials evicted: {}", mats.0.len());
    mats.0.clear();
}

/// The index of a [`ModelKind`] in the panel's toggles and per-kind counts.
pub fn kind_index(kind: ModelKind) -> usize {
    match kind {
        ModelKind::Doodad => 0,
        ModelKind::Wmo => 1,
        ModelKind::Creature => 2,
        ModelKind::GameObject => 3,
    }
}

/// The index of a [`ModelBlend`] layer, as [`kind_index`] is for kinds.
pub fn blend_index(b: ModelBlend) -> usize {
    match b {
        ModelBlend::Opaque => 0,
        ModelBlend::AlphaTest => 1,
        ModelBlend::Blend => 2,
        ModelBlend::Mod => 3,
        ModelBlend::Mod2x => 4,
    }
}

/// The world-model subsystem a spawned submesh belongs to, which the panel's toggles scope by.
#[derive(Component, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ModelKind {
    Doodad,
    Wmo,
    Creature,
    GameObject,
}

/// A model root whose projected batches draw whatever `projectedTextures` says: the reference's
/// model flag `0x4`, set on a spell effect, missile or dynamic object whose spell carries attribute
/// ExE `0x40000000` (set as each one's model loads). GameObject models carry it always, here by
/// their [`ModelKind`].
#[derive(Component)]
// Sparse: a few effect roots carry it, and a column would split their tables.
#[component(storage = "SparseSet")]
pub struct ForcedProjection;

/// A spawned model submesh's subsystem and blend layer, which the panel toggles on.
#[derive(Component, Clone, Copy)]
#[require(crate::scene_list::SceneKept)]
#[component(on_add = crate::scene_draw::part_lands)]
pub struct ModelPart {
    pub kind: ModelKind,
    pub blend: ModelBlend,
}

/// A base model's batch, not an attached model's: its unit root and the model flag `0x4000` the
/// unit pre-animate copies `UNIT_FIELD_FLAGS_2` bit `0x2` into (`0x73e3e1`-`0x73e3fe`), which the
/// scene's draw walk tests to skip the model's batches (`0x821c7f`-`0x821c86`).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct BaseModelPart {
    /// The unit root whose `UNIT_FIELD_FLAGS_2` drives the flag.
    pub unit: Entity,
    /// The model flag `0x4000`: the visibility authority skips the batch.
    pub hidden: bool,
}

/// The unit visibility check's result (`0x730f30`): the base model's flag `0x4000` is set and no
/// attached model shows (`0x730fa4`-`0x730fd9`), keeping the unit out of the model list
/// (`0x4f8d57`-`0x4f8e32`, the hit test) and its base model out of the particle list
/// (`0x4f8e7e`-`0x4f8e8c`, `0x828f05`). With a mount model the handoff writes the world model's
/// bits from that result (`0x731027`-`0x731082`) and clears hidden (`0x73106a`, `0x731085`).
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[component(storage = "SparseSet")]
pub struct UnitModelHidden {
    /// Out of the model list (`0x4f8d57`-`0x4f8e32`).
    pub hidden: bool,
    /// The world model's particle-list bit is clear (`0x828f05`).
    pub particles_off: bool,
}

/// Why the streamer left this submesh on the entity path, one static label per batch for the
/// census (`VIS_CENSUS … why …`); absent on units, GameObjects and everything the app spawns.
#[derive(Component, Clone, Copy)]
// Sparse: only the census reads it, and a column would split the parts' tables by spawn path.
#[component(storage = "SparseSet")]
pub struct EntityPathWhy(pub &'static str);

/// The model-`Visibility` authority's set: the batch-alpha writers compose before it, and it
/// skips a batch below the reference's full-alpha floor (`0x821ef0`-`0x821efd`).
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ModelVisSet;

#[cfg(test)]
pub(crate) mod tests {
    /// The parked parts sit apart in tables of their own, so the per-part passes that skip them
    /// filter whole tables (`Without<ParkedMesh>`).
    #[test]
    fn parked_parts_are_tabled_apart() {
        use bevy::ecs::component::{Component, StorageType};
        assert!(matches!(
            <super::park::ParkedMesh as Component>::STORAGE_TYPE,
            StorageType::Table
        ));
    }

    /// The markers toggled at runtime, or read only by the census, live outside the tables: as
    /// table columns each would split its family's tables, and every query pays per table.
    #[test]
    fn toggled_markers_are_sparse_sets() {
        use bevy::ecs::component::{Component, StorageType};
        for (name, storage) in [
            (
                "AnimParked",
                <crate::rig_anim::AnimParked as Component>::STORAGE_TYPE,
            ),
            (
                "RigStarved",
                <crate::rig_palette::RigStarved as Component>::STORAGE_TYPE,
            ),
            (
                "EntityPathWhy",
                <super::EntityPathWhy as Component>::STORAGE_TYPE,
            ),
            (
                "ForcedProjection",
                <super::ForcedProjection as Component>::STORAGE_TYPE,
            ),
            (
                "UnitAppearFade",
                <crate::model_fade::UnitAppearFade as Component>::STORAGE_TYPE,
            ),
        ] {
            assert_eq!(storage, StorageType::SparseSet, "{name}");
        }
    }

    use super::replace_fog_policy;
    use benilla_formats::FogPolicy;

    /// A store whose ids no other test's store hands out: built materials park in one table for the
    /// whole process, by id ([`super::lazy`]), so a test that reads its own back must not share them.
    pub(crate) fn materials_with_own_ids(
    ) -> bevy::prelude::Assets<benilla_assets::materials::WowModelMaterial> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static STORES: AtomicUsize = AtomicUsize::new(1);
        let materials = bevy::prelude::Assets::default();
        for _ in 0..STORES.fetch_add(1, Ordering::Relaxed) * 4096 {
            materials.reserve_handle();
        }
        materials
    }

    /// `Mage_DeepFreeze.M2`'s ice is opaque with flag 0x10: 12340 writes no depth for it while it
    /// fades either (`0x820047`), and the depth prime alone writes whatever its batch.
    #[test]
    fn a_fade_twin_keeps_its_batchs_depth_write() {
        use benilla_assets::materials::{WowModelKey, WowModelMaterial};
        use benilla_formats::{FogPolicy, ModelBlend};
        use bevy::prelude::Assets;
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let light: bevy::render::render_resource::Buffer = device
            .create_buffer(&wgpu::BufferDescriptor {
                label: Some("fade-twin-test"),
                size: 64,
                usage: wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
            .into();
        let mut cache = super::MaterialCache::default();
        let mut materials = materials_with_own_ids();
        let writes = |materials: &Assets<WowModelMaterial>, h: &super::Handle<WowModelMaterial>| {
            super::lazy::with_material(materials, h.id(), |m| WowModelKey::from(m).writes_depth())
                .expect("built")
        };
        for blend in [ModelBlend::Opaque, ModelBlend::AlphaTest] {
            for no_depth_write in [false, true] {
                for fade in [false, true] {
                    let h = super::model_material(
                        &mut cache,
                        &mut materials,
                        None,
                        blend,
                        false,
                        false,
                        false,
                        false,
                        false,
                        fade,
                        no_depth_write,
                        false,
                        FogPolicy::Scene,
                        false,
                        benilla_formats::ShadowRule::default(),
                        super::ShadeSel::Lit,
                        0,
                        None,
                        None, // no turning or scaling texture transform
                        None,
                        None,
                        None,
                        false,
                        None,
                        false,
                        &light,
                        None,
                        None,
                        1.0,
                    );
                    assert_eq!(
                        writes(&materials, &h),
                        !no_depth_write,
                        "{blend:?} flagged {no_depth_write} fading {fade}"
                    );
                }
            }
        }
        let prime = super::zfill_material(&mut cache, &mut materials, None, false, false, &light);
        assert!(writes(&materials, &prime));
    }

    /// A batch whose texture transform turns or scales owns its material: its rotation row is
    /// wired into the material (`anim_slots.z`), so a still batch that shared it would turn too,
    /// and a second turning batch would lose its own. The key is the batch's own loop.
    #[test]
    fn a_turning_batch_shares_its_material_only_with_its_own_turn() {
        use benilla_formats::{FogPolicy, ModelBlend};
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let light: bevy::render::render_resource::Buffer = device
            .create_buffer(&wgpu::BufferDescriptor {
                label: Some("turn-key-test"),
                size: 64,
                usage: wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
            .into();
        let mut cache = super::MaterialCache::default();
        let mut materials = materials_with_own_ids();
        let mut build = |uv_turn: Option<usize>| {
            super::model_material(
                &mut cache,
                &mut materials,
                None,
                ModelBlend::Opaque,
                false,
                false,
                false,
                false,
                false,
                false,
                false,
                false,
                FogPolicy::Scene,
                false,
                benilla_formats::ShadowRule::default(),
                super::ShadeSel::Lit,
                1,
                None,
                uv_turn,
                None,
                None,
                None,
                false,
                None,
                false,
                &light,
                None,
                None,
                1.0,
            )
        };
        let still = build(None);
        let turning = build(Some(0x1000));
        let other = build(Some(0x2000));
        assert_ne!(
            still.id(),
            turning.id(),
            "a still batch keeps a material of its own"
        );
        assert_ne!(turning.id(), other.id(), "and so does each turn");
        assert_eq!(
            build(Some(0x1000)).id(),
            turning.id(),
            "the same turn shares"
        );
        assert_eq!(build(None).id(), still.id());
    }

    /// [`super::uv_turn_key`] is the rotation loop's address, else the scaling loop's.
    #[test]
    fn the_turn_key_names_the_batchs_own_loops() {
        let mut sub = crate::model_forms::tests::sub(3);
        assert_eq!(
            super::uv_turn_key(&sub),
            None,
            "a transform that only translates"
        );
        let scale = std::sync::Arc::new(
            benilla_formats::SeqLoops::new(vec![Some(benilla_formats::UvAnim {
                period: 1.0,
                step: false,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, [1.0, 1.0]), (1.0, [2.0, 2.0])],
            })])
            .expect("one slot"),
        );
        sub.uv_scale_seq = Some(scale.clone());
        assert_eq!(
            super::uv_turn_key(&sub),
            Some(std::sync::Arc::as_ptr(&scale) as usize)
        );
        let rot = std::sync::Arc::new(
            benilla_formats::SeqLoops::new(vec![Some(benilla_formats::KeyAnim {
                period: 1.0,
                step: false,
                wrap: true,
                gseq: false,
                keys: vec![(0.0, [0.0, 0.0, 0.0, 1.0]), (1.0, [0.0, 0.0, 1.0, 0.0])],
            })])
            .expect("one slot"),
        );
        sub.uv_rot_seq = Some(rot.clone());
        assert_eq!(
            super::uv_turn_key(&sub),
            Some(std::sync::Arc::as_ptr(&rot) as usize)
        );
    }

    #[test]
    fn replace_fog_policy_preserves_pipeline_markers() {
        // Every marker bit (0-3, 7-8) set, fog policy Grey (3) in bits 4-6.
        let z = f32::from(0b1_1000_1111u16 | (3 << 4));
        let out = replace_fog_policy(z, FogPolicy::Off) as u16;
        assert_eq!(out & 0b1_1000_1111, 0b1_1000_1111, "markers preserved");
        assert_eq!((out >> 4) & 7, FogPolicy::Off as u16, "fog swapped");
        // No stray bits invented.
        let out2 = replace_fog_policy(f32::from(0u16), FogPolicy::Grey) as u16;
        assert_eq!(out2, (FogPolicy::Grey as u16) << 4);
    }

    /// Too small and coplanar layers strobe; too large and effects interleave into their owner.
    #[test]
    fn batch_order_sort_eps_sits_between_f32_noise_and_the_effect_rung() {
        // The capped product is the deepest any batch can bias; WMO roots index past 2000.
        let deepest =
            (super::BATCH_ORDER_SORT_EPS * f32::from(u16::MAX)).min(super::BATCH_ORDER_SORT_CAP);
        assert!(
            deepest < benilla_formats::owner_last_rung(0.0),
            "a model's last batch must still sort before its own effects' rung"
        );
        let far_noise = 500.0_f32 * f32::EPSILON;
        assert!(
            super::BATCH_ORDER_SORT_EPS > 8.0 * far_noise,
            "one order step must dominate f32 noise on a far sort distance"
        );
        // The pipeline key truncates the whole band to 0 for any u16 index.
        assert_eq!(deepest as i32, 0);
        const {
            assert!(super::BATCH_ORDER_SORT_CAP < 1.0);
            // A capped batch's far twin still truncates onto the far band's one key integer.
            assert!(super::BATCH_ORDER_SORT_CAP < super::FAR_KEY_PULL);
        }
        assert_eq!(
            super::far_sort_bias(super::BATCH_ORDER_SORT_CAP) as i32,
            super::far_sort_bias(0.0) as i32,
            "the far band stays one pipeline key across the whole capped eps range"
        );
    }

    #[test]
    fn the_skybox_band_orders_its_batches_on_one_pipeline_key_per_rung() {
        // `ShadowmoonIllidan.m2` is 143 batches, the largest sky; `order` is the index + 1.
        let rung_band = |rung: usize| -> Vec<f32> {
            (0..=143u16)
                .map(|b| super::skybox_sort_bias(super::skybox_order(rung, b)))
                .collect()
        };

        for rung in 0..crate::skybox::SKY_RUNGS {
            let band = rung_band(rung);
            // 1. Strictly increasing: at −6e4 the ordinary 1e-3 eps would round onto one f32.
            for pair in band.windows(2) {
                assert!(
                    pair[1] > pair[0],
                    "rung {rung}: skybox batch order does not resolve at the rung's magnitude: \
                     {pair:?} — SKYBOX_ORDER_EPS is under the f32 ulp there"
                );
            }
            // 2. One pipeline key per rung (`depth_bias as i32` is a key axis), for any batch
            //    order: the cap holds it.
            let key = band[0] as i32;
            for order in [0u16, 1, 21, 143, 250, 255, 1000, u16::MAX] {
                assert_eq!(
                    super::skybox_sort_bias(super::skybox_order(rung, order)) as i32,
                    key,
                    "rung {rung}, batch order {order} mints a second skybox pipeline"
                );
            }
        }
        // The sky render's order (`0x7f09b0`): every batch of a rung before any of the next.
        for rung in 1..crate::skybox::SKY_RUNGS {
            assert!(rung_band(rung)[0] > *rung_band(rung - 1).last().unwrap());
        }
        let band = rung_band(crate::skybox::SKY_RUNGS - 1);

        // 3. Under every world transparent, even with the skybox's shell radius (~94 yd for
        //    Caverns of Time) on its rung and a world draw at the far plane.
        const FAR_PLANE: f32 = 3000.0;
        const SHELL: f32 = 128.0;
        let deepest_world = crate::sky_order::FAR_SIDE_BIAS - FAR_PLANE - super::FAR_KEY_PULL;
        assert!(
            band.last().unwrap() + SHELL < deepest_world,
            "a skybox can sort in front of a world transparent — the painted sky would paint \
             over it (sky_order::WMO_SKYBOX_BIAS)"
        );

        // 4. The rung stays within ten times the world band: margin, not drift.
        const {
            assert!(crate::sky_order::WMO_SKYBOX_BIAS > 10.0 * crate::sky_order::FAR_SIDE_BIAS);
        }
    }

    /// A reclassify that only reads leaves the twin map unmarked: the Visibility authority re-walks
    /// every part (~28k in Dalaran) on its mark.
    #[test]
    fn a_dry_reclassify_leaves_the_twin_map_unmarked() {
        use bevy::asset::AssetPlugin;
        use bevy::prelude::*;
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<super::WowModelMaterial>()
            .init_resource::<super::FarSideTwins>()
            .init_resource::<crate::liquid::WaterIndex>()
            .init_resource::<crate::liquid::Underwater>()
            .init_resource::<crate::straddle::WaterClips>()
            .add_systems(Update, super::classify_water_side);
        let handle = app
            .world()
            .resource::<Assets<super::WowModelMaterial>>()
            .reserve_handle();
        let part = app
            .world_mut()
            .spawn((GlobalTransform::default(), MeshMaterial3d(handle)))
            .id();
        app.update();
        let settled = app
            .world()
            .resource_ref::<super::FarSideTwins>()
            .last_changed();
        for _ in 0..3 {
            // The part moves every frame, so the reactive walk classifies it.
            app.world_mut()
                .get_mut::<GlobalTransform>(part)
                .unwrap()
                .set_changed();
            app.update();
        }
        assert_eq!(
            app.world()
                .resource_ref::<super::FarSideTwins>()
                .last_changed(),
            settled,
            "a read-only classify marked the twin map changed"
        );
    }

    /// A dead sea monster's fin: a see-through batch with no rig slot, across its water plane, draws
    /// on both sides of the water, each copy with the waterline and its own half (`0x821d6a`-
    /// `0x821da9`); wholly on one side it draws there alone, on its own material.
    #[test]
    fn a_batch_with_no_rig_slot_splits_at_the_waterline() {
        use bevy::asset::AssetPlugin;
        use bevy::camera::primitives::Aabb;
        use bevy::prelude::*;
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let light: bevy::render::render_resource::Buffer = device
            .create_buffer(&wgpu::BufferDescriptor {
                label: Some("waterline-test"),
                size: 64,
                usage: wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
            .into();
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<super::WowModelMaterial>()
            .init_resource::<super::FarSideTwins>()
            .init_resource::<crate::liquid::WaterIndex>()
            .init_resource::<crate::liquid::Underwater>()
            .init_resource::<crate::straddle::WaterClips>()
            .add_systems(
                Update,
                (
                    crate::liquid::maintain_water_index,
                    super::classify_water_side,
                )
                    .chain(),
            );
        app.world_mut().spawn(crate::liquid::WaterChunkInfo::new(
            crate::liquid::LiquidSource::AdtChunk,
            benilla_formats::LiquidKind::Still,
            [2, 2],
            [[-50.0, -50.0], [50.0, -50.0], [-50.0, 50.0], [50.0, 50.0]]
                .map(|[x, y]| [x, y, 7.0])
                .to_vec(),
            vec![true],
        ));
        let own = {
            let mut materials = app
                .world_mut()
                .resource_mut::<Assets<super::WowModelMaterial>>();
            // Any blended material will do; the depth prime has the fewest inputs.
            let own = super::zfill_material(
                &mut super::MaterialCache::default(),
                &mut materials,
                None,
                false,
                false,
                &light,
            );
            super::lazy::realize(&mut materials, own.id());
            own
        };
        // The model's origin stays under the surface; the batch's bound is what moves.
        let part = app
            .world_mut()
            .spawn((
                GlobalTransform::IDENTITY,
                MeshMaterial3d(own.clone()),
                bevy::mesh::MeshTag(0),
                Aabb::from_min_max(Vec3::new(-1.0, 6.0, -1.0), Vec3::new(1.0, 9.0, 1.0)),
            ))
            .id();
        let see = |app: &mut App, low: f32| {
            let b = Aabb::from_min_max(Vec3::new(-1.0, low, -1.0), Vec3::new(1.0, low + 3.0, 1.0));
            app.world_mut().entity_mut(part).insert(b);
            app.world_mut()
                .get_mut::<GlobalTransform>(part)
                .unwrap()
                .set_changed();
            app.update();
            let e = app.world().entity(part);
            let drawn = e
                .get::<MeshMaterial3d<super::WowModelMaterial>>()
                .unwrap()
                .0
                .clone();
            (
                drawn,
                e.contains::<crate::straddle::StraddlesWater>(),
                e.contains::<super::FarSideOfWater>(),
            )
        };
        let (drawn, split, far) = see(&mut app, 6.0);
        assert!(split && !far, "across the plane: both lists");
        assert_ne!(drawn, own);
        let twins = app.world().resource::<super::FarSideTwins>();
        let materials = app.world().resource::<Assets<super::WowModelMaterial>>();
        let word = |h: &Handle<super::WowModelMaterial>| {
            let f = materials.get(h).expect("live").extension.clutter_fade;
            (f.x, f.y, f.z as u16 & super::FAR_SIDE_MARKER != 0)
        };
        assert_eq!(word(&drawn), (1.0, 7.0, false), "the near half, above");
        let far_half = twins.far_of(&drawn).expect("built");
        assert_eq!(word(far_half), (1.0, 7.0, true), "the far half, below");
        assert_eq!(twins.near_of(far_half.id()), Some(own.id()));
        assert_eq!(twins.near_of(drawn.id()), Some(own.id()));

        assert_eq!(see(&mut app, 20.0), (own.clone(), false, false), "above");
        let (drawn, split, far) = see(&mut app, -20.0);
        assert!(!split && far, "below: the far list alone");
        let twins = app.world().resource::<super::FarSideTwins>();
        assert_eq!(twins.far_of(&own), Some(&drawn));
    }

    #[test]
    fn far_twin_keeps_the_source_identity_one_rung_down() {
        assert_eq!(
            super::far_sort_bias(super::ZFILL_SORT_BIAS),
            crate::sky_order::FAR_SIDE_BIAS + super::ZFILL_SORT_BIAS - super::FAR_KEY_PULL,
            "one rung down from wherever the source sat (less the key-collapse pull)"
        );
        assert!(
            super::far_sort_bias(super::ZFILL_SORT_BIAS)
                < super::far_sort_bias(super::BATCH_ORDER_SORT_EPS * 512.0),
            "a far zfill twin still primes before its model's far colour batches"
        );
        // The whole batch-eps band truncates to one pipeline-key integer; the zfill twin keeps
        // its own one bracket down.
        assert_eq!(
            super::far_sort_bias(0.0) as i32,
            super::far_sort_bias(super::BATCH_ORDER_SORT_EPS * 512.0) as i32,
            "batch-order far twins may never mint a second pipeline"
        );
        const {
            assert!(super::FAR_KEY_PULL > super::BATCH_ORDER_SORT_EPS * 512.0);
        }
        assert_eq!(
            super::far_sort_bias(super::ZFILL_SORT_BIAS) as i32,
            crate::sky_order::FAR_SIDE_BIAS as i32 + super::ZFILL_SORT_BIAS as i32,
            "the zfill far key stays put — the pull is sub-integer"
        );
        let far = u32::from(super::FAR_SIDE_MARKER);
        let src = u32::from(super::ZFILL_MARKER | super::TWIN_CUTOUT_MARKER | (3 << 4))
            | super::UNSHADED_MARKER;
        let z = super::far_markers(super::marker_word(src)) as u32;
        assert_ne!(z & far, 0, "the sort-only pipeline bit");
        assert_eq!(z & !far, src, "every other marker preserved");
        // The marker word stays f32-exact with every bit up to `ALWAYS_CASTS_MARKER` set.
        let all = (super::ALWAYS_CASTS_MARKER << 1) - 1;
        assert_eq!(super::marker_word(all) as u32, all);
        assert_eq!(
            super::replace_fog_policy(super::marker_word(all), benilla_formats::FogPolicy::Off)
                as u32
                | 7 << 4,
            all,
            "relighting for off-world booths preserves the markers past the fog policy"
        );
    }

    /// A lit batch takes the shadow maps, an additive one too, unless flagged `0x100`
    /// (`0x81f282`-`0x81f2b5`); an unlit one and a multiply one take none. The shader reads the
    /// marker and the unlit flag together.
    #[test]
    fn a_batch_takes_shadow_by_its_flags_and_not_for_adding() {
        use super::{ModelBlend, ShadeSel, UNSHADED_MARKER};
        use benilla_formats::ShadowRule;
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let light: bevy::render::render_resource::Buffer = device
            .create_buffer(&wgpu::BufferDescriptor {
                label: Some("shadow-marker-test"),
                size: 64,
                usage: wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
            .into();
        let mut cache = super::MaterialCache::default();
        let mut materials = materials_with_own_ids();
        for (blend, additive, lit) in [
            (ModelBlend::Opaque, false, true),
            (ModelBlend::AlphaTest, false, true),
            (ModelBlend::Blend, false, true),
            (ModelBlend::Blend, true, true),
            (ModelBlend::Mod, false, false),
            (ModelBlend::Mod2x, false, false),
        ] {
            for fade in [false, true] {
                for (unlit, unshaded) in [(false, false), (true, false), (false, true)] {
                    let h = super::model_material(
                        &mut cache,
                        &mut materials,
                        None,
                        blend,
                        false,
                        false,
                        false,
                        unlit,
                        additive,
                        fade,
                        false,
                        false,
                        FogPolicy::Scene,
                        false,
                        ShadowRule {
                            unshaded,
                            ..Default::default()
                        },
                        ShadeSel::Lit,
                        0,
                        None,
                        None, // no turning or scaling texture transform
                        None,
                        None,
                        None,
                        false,
                        None,
                        false,
                        &light,
                        None,
                        None,
                        1.0,
                    );
                    let takes = super::lazy::with_material(&materials, h.id(), |m| {
                        m.extension.model_flags.w < 0.5
                            && m.extension.clutter_fade.z as u32 & UNSHADED_MARKER == 0
                    })
                    .expect("built");
                    assert_eq!(
                        takes,
                        lit && !unlit && !unshaded,
                        "{blend:?} additive {additive} fading {fade} unlit {unlit}"
                    );
                }
            }
        }
        let shader = include_str!("../../benilla-assets/src/shaders/wow_model.wgsl");
        assert!(shader.contains(&format!(
            "if (!is_emissive && (u32(m.clutter_fade.z) & {UNSHADED_MARKER}u) == 0u) {{"
        )));
    }

    /// A WMO TRANS batch of an alpha-key material draws opaque but casts cut by its key (the
    /// map-object caster keys each batch on its MOMT blend, `0x7ab96f`): its material carries
    /// marker bit 19, its pipeline key differs from the plain opaque one's (the caster's fragment
    /// stage), and the caster shader tests the bit.
    #[test]
    fn an_opaque_batch_cut_as_a_caster_carries_its_marker() {
        use super::{ModelBlend, ShadeSel, CASTER_CUTOUT_MARKER};
        use benilla_assets::materials::WowModelKey;
        use benilla_formats::ShadowRule;
        let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
        let light: bevy::render::render_resource::Buffer = device
            .create_buffer(&wgpu::BufferDescriptor {
                label: Some("caster-cutout-test"),
                size: 64,
                usage: wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
            .into();
        let mut cache = super::MaterialCache::default();
        let mut materials = materials_with_own_ids();
        let mut built = |cutout: bool| {
            let h = super::model_material(
                &mut cache,
                &mut materials,
                None,
                ModelBlend::Opaque,
                false,
                true,
                false,
                false,
                false,
                false,
                false,
                false,
                FogPolicy::Scene,
                false,
                ShadowRule {
                    cutout,
                    ..Default::default()
                },
                ShadeSel::Lit,
                0,
                None,
                None,
                None,
                Some(benilla_formats::WmoBatchClass::Trans),
                None,
                false,
                Some([0, 0, 0]),
                false,
                &light,
                None,
                None,
                1.0,
            );
            super::lazy::with_material(&materials, h.id(), |m| {
                (
                    m.extension.clutter_fade.z as u32 & CASTER_CUTOUT_MARKER != 0,
                    WowModelKey::from(m),
                )
            })
            .expect("built")
        };
        let (cut, cut_key) = built(true);
        let (plain, plain_key) = built(false);
        assert!(cut && !plain, "only the caster cutout carries bit 19");
        assert!(
            cut_key != plain_key,
            "the caster cutout is a pipeline key axis"
        );
        assert_eq!(CASTER_CUTOUT_MARKER, 524288);
        let shader = include_str!("../../benilla-assets/src/shaders/wow_model_shadow.wgsl");
        assert!(shader.contains("const CASTER_CUTOUT: u32 = 524288u;"));
        assert!(shader.contains("let cutout = (markers & (1024u | CASTER_CUTOUT)) != 0u"));
    }

    /// Only a single-stage `ModelBlend::Opaque` fade twin carries the marker (`0x836600`): a steady
    /// batch is opaque anyway, a combiner resolves its own alpha, and AlphaTest and Blend keep
    /// `tex0.a × fade` (`Combiners_Mod`). The shader tests the same bit.
    #[test]
    fn opaque_fade_marker_marks_only_single_stage_opaque_fade_twins() {
        use super::{opaque_fade_marker, ModelBlend, OPAQUE_FADE_MARKER};
        assert!(opaque_fade_marker(ModelBlend::Opaque, true, false, false));
        assert!(!opaque_fade_marker(ModelBlend::Opaque, false, false, false));
        assert!(!opaque_fade_marker(ModelBlend::Opaque, true, false, true));
        assert!(!opaque_fade_marker(
            ModelBlend::AlphaTest,
            true,
            false,
            false
        ));
        assert!(!opaque_fade_marker(ModelBlend::Blend, true, false, false));
        let shader = include_str!("../../benilla-assets/src/shaders/wow_model.wgsl");
        let literal = format!("u32(m.clutter_fade.z) & {}u", OPAQUE_FADE_MARKER);
        assert!(
            shader.contains(&literal),
            "wow_model.wgsl must test the marker as `{literal}`"
        );
    }
}
