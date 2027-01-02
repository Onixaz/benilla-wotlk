//! The render materials: the four world materials (terrain splat, M2/WMO model, WDL far band,
//! liquid surface) and the WGSL each one binds.
//!
//! The WGSL is embedded (`embedded://benilla_assets/shaders/…`), not served: a relative path would
//! resolve against the host binary's `AssetPlugin::file_path` and render nothing elsewhere.

use bevy::ecs::system::lifetimeless::SRes;
use bevy::ecs::system::SystemParamItem;
use bevy::image::Image;
use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::pbr::{
    ExtendedMaterial, Material, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline,
    MaterialPipeline, MaterialPipelineKey, MeshPipelineKey,
};
use bevy::prelude::*;
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::{
    binding_types::{sampler, storage_buffer_read_only_sized, texture_2d, uniform_buffer},
    AsBindGroup, AsBindGroupError, BindGroupLayout, BindGroupLayoutEntries, BindGroupLayoutEntry,
    BindingResources, BlendComponent, BlendFactor, BlendOperation, BlendState, Buffer,
    BufferInitDescriptor, BufferUsages, ColorWrites, CompareFunction, Face, FragmentState,
    OwnedBindingResource, RenderPipelineDescriptor, SamplerBindingType, ShaderStages, ShaderType,
    SpecializedMeshPipelineError, TextureSampleType, TextureViewDimension, UnpreparedBindGroup,
};
use bevy::render::renderer::RenderDevice;
use bevy::render::texture::{FallbackImage, GpuImage};
use bevy::shader::ShaderRef;

/// Compile the material WGSL files into the binary under `embedded://benilla_assets/shaders/…`. Call
/// after Bevy's `AssetPlugin`, whose registry this fills; [`crate::register_asset_loaders`] does.
pub fn register_shaders(app: &mut App) {
    bevy::asset::embedded_asset!(app, "shaders/terrain.wgsl");
    bevy::asset::embedded_asset!(app, "shaders/wow_model.wgsl");
    bevy::asset::embedded_asset!(app, "shaders/wdl.wgsl");
    bevy::asset::embedded_asset!(app, "shaders/liquid.wgsl");
    bevy::asset::embedded_asset!(app, "shaders/wow_model_shadow.wgsl");
    // An import library (`benilla_assets::wow_shadow`), so it must be loaded, not only served;
    // a headless app has no `Shader` assets and nothing to compile it into.
    if app
        .world()
        .contains_resource::<Assets<bevy::shader::Shader>>()
    {
        bevy::shader::load_shader_library!(app, "shaders/wow_shadow.wgsl");
    }
}

/// The WDL far-band shader's source, for the tests that live beside the renderer (`wdl.rs`).
pub const WDL_WGSL: &str = include_str!("shaders/wdl.wgsl");

/// Alpha-test reference for blend mode 1 (`Blend_AlphaKey`): 224 in the reference's per-blend-mode
/// table, `{0, 224, 1, 1, 1, 1, 1, 0, 0, 0, 0}`. Must stay in sync with `VANILLA_ALPHA_KEY` in
/// `shaders/wow_model.wgsl`.
pub const VANILLA_ALPHA_KEY_REF: f32 = 224.0 / 255.0;

/// `StandardMaterial` plus the per-tile layer-blend extension.
pub type TerrainMaterial = ExtendedMaterial<StandardMaterial, TerrainExtension>;

/// World models (doodads, WMOs, creatures, GameObjects) lit in gamma space like terrain, not by
/// PBR. Implements [`Material`] directly with 6 bindings (1 uniform buffer, 2 textures/samplers,
/// and the shared light storage buffer) instead of `StandardMaterial`'s 38. `base` stays a
/// [`StandardMaterial`] on the CPU side so existing builders and probes read `base_color`,
/// `base_color_texture`, `alpha_mode`, `cull_mode`, and `depth_bias` unchanged.
#[derive(Asset, Clone, TypePath)]
pub struct WowModelMaterial {
    pub base: StandardMaterial,
    pub extension: WowModelExt,
}

/// GPU uniform layout at `@binding(0)` for [`WowModelMaterial`]; must match `ModelParams` in
/// `wow_model.wgsl` and `wow_model_shadow.wgsl`.
#[derive(Clone, Copy, ShaderType)]
struct WowModelUniform {
    clutter_fade: Vec4,
    model_flags: Vec4,
    sun_scale: Vec4,
    tint: Vec4,
    sidn: Vec4,
    anim_slots: Vec4,
    wmo_unified: Vec4,
    combiner: Vec4,
    stage1: Vec4,
    base_color: Vec4,
    /// `x` = alpha-mask cutoff (`>= 0.0` when `AlphaMode::Mask`, `-1.0` otherwise),
    /// `y` = 1.0 when `base_color_texture` is bound, else 0.0.
    alpha_params: Vec4,
}

/// Pipeline-specialization key for [`WowModelExt`]: the depth and blend states Bevy's `AlphaMode`
/// cannot express. `clutter` (`clutter_fade.w`) is ground clutter, which fades opacity with
/// depth-write on, as the reference does. The M2 fade twin (`model_flags.y`) needs no axis of its
/// own: it keeps its batch's depth state ([`Self::writes_depth`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct WowModelKey {
    clutter: bool,
    /// Additive glow card (`clutter_fade.z` bit 2).
    additive: bool,
    /// M2 render flag 0x10, no depth write (`clutter_fade.z` bit 0).
    no_depth_write: bool,
    /// M2 render flag 0x08, no depth test (`clutter_fade.z` bit 1).
    no_depth_test: bool,
    /// The multiply blends, Mod and Mod2x (`clutter_fade.z` bits 7/8).
    modulate: bool,
    modulate2x: bool,
    /// The depth-prime twin (`clutter_fade.z` bit 9, `model_render::zfill_material`).
    zfill: bool,
    /// Far side of the water plane (`clutter_fade.z` bit 11).
    far_side: bool,
    /// The WMO-skybox lane (`clutter_fade.z` bit 13, `model_render::SKY_DEPTH_MARKER`), a key axis
    /// because only this model's depth is pinned.
    sky_depth: bool,
    /// An unlit M2 batch (`model_flags.w` set, `x` clear): `WOW_UNLIT_M2` compiles the lit path
    /// out, the fill cost of the glue scenes' blended sheets.
    unlit_m2: bool,
    /// The authored-rig lane (`sun_scale.x` ≥ 1.5, off-world models): `WOW_RIG_LANE` compiles out
    /// the world light and the shadow receive.
    rig: bool,
    /// The blend twin's re-applied cutout (`clutter_fade.z` bit 10).
    twin_cutout: bool,
    /// Cut in the shadow maps though drawn opaque (`clutter_fade.z` bit 19,
    /// `benilla_formats::ShadowRule::cutout`): the caster pipeline gets its fragment stage.
    caster_cutout: bool,
    /// The far-clip wall compiled out (`clutter_fade.z` bit 14): a twin for a part wholly inside
    /// `farclip`, where the wall cannot cut. A reachable `discard` turns off a tile GPU's
    /// hidden-surface removal for the whole draw.
    no_far_wall: bool,
    /// The UI model tile's cell scissor (`anim_slots.w`).
    ui_cell: bool,
    /// Face culling from `base.cull_mode` (`None` when `base.double_sided`).
    cull_mode: Option<Face>,
    /// Raster depth bias from `base.depth_bias` (zeroed on `far_side` / `sky_depth`).
    depth_bias: i32,
    // The WMO batch order is deliberately not a key axis (a pipeline per batch index stalls a
    // city's first sight): the file-order layering rides `sun_scale.y`.
}

impl From<&WowModelMaterial> for WowModelKey {
    fn from(m: &WowModelMaterial) -> Self {
        let e = &m.extension;
        let markers = e.clutter_fade.z as u32;
        Self {
            clutter: e.clutter_fade.w > 0.5,
            additive: markers & 4 != 0,
            no_depth_write: markers & 1 != 0,
            no_depth_test: markers & 2 != 0,
            modulate: markers & 0x80 != 0,
            modulate2x: markers & 0x100 != 0,
            zfill: markers & 0x200 != 0,
            far_side: markers & 0x800 != 0,
            sky_depth: markers & 0x2000 != 0,
            unlit_m2: e.model_flags.w > 0.5 && e.model_flags.x < 0.5,
            rig: e.sun_scale.x >= 1.5,
            twin_cutout: markers & 0x400 != 0,
            caster_cutout: markers & 0x80000 != 0,
            no_far_wall: markers & 0x4000 != 0,
            ui_cell: e.anim_slots.w > 0.5,
            cull_mode: if m.base.double_sided {
                None
            } else {
                m.base.cull_mode
            },
            depth_bias: m.base.depth_bias as i32,
        }
    }
}

impl WowModelKey {
    /// Whether the draw writes depth: the batch's flag 0x10 alone decides, whatever the blend and
    /// while the batch fades too (`0x820044`-`0x82004c`). The depth prime always writes.
    pub fn writes_depth(&self) -> bool {
        self.zfill || !self.no_depth_write
    }
}

/// The model material's WoW-specific fields (packed into [`WowModelUniform`] at binding 0).
#[derive(Clone)]
pub struct WowModelExt {
    /// Clutter fade: `x`, `y` = full-opacity and fully-faded view depth (yd; the ~70 yd horizon),
    /// `w` = clutter; `z` = the batch marker bits. Off clutter, `x` and `y` are a batch's own
    /// waterline word where it has no rig slot, its near side and height, or zero.
    pub clutter_fade: Vec4,
    /// `x` = WMO, `y` = the fade blend twin, `z` = interior, `w` = unlit fullbright.
    pub model_flags: Vec4,
    /// `x` = the terrain-shade selector, `y` = the WMO batch order (the clip-z layering nudge),
    /// `zw` = the UV-animation offset.
    pub sun_scale: Vec4,
    /// `xyz` = the M2Color tint of a batch whose colour track animates, identity otherwise; `w` =
    /// the WMO interior batch class: `0` exterior, `1` INT, `2` TRANS.
    pub tint: Vec4,
    /// WMO glass, `0` on M2: `xyz` = the MOMT SIDN night emissive, `w` = the MOMT WINDOW flag, the
    /// brighter interior light (ambient +16/255).
    pub sidn: Vec4,
    /// Rows of the shared light buffer's `matanim` region, `0` = identity: `x` = UV scroll, `y` =
    /// tint, `z` = the texture-transform affine, `w` = the UI tile's cell clip.
    pub anim_slots: Vec4,
    /// A WMO batch under its root's MOHD `0x2`, the unified drawer (`0x7a9380`): `xyz` = the MOHD
    /// ambient, `w` = 1; zero elsewhere.
    pub wmo_unified: Vec4,
    /// An M2 batch's pixel combiner (`benilla_formats::Combiner`): `x` = its shader code + 1, `0`
    /// for the one-stage modulate; `y` = bit 0 stage 1 on the sphere map, bit 1 stage 0 on the
    /// second UV set; `z` = 1 less the batch's constant alpha.
    pub combiner: Vec4,
    /// The combiner's stage-1 texture transform: `xy` = its offset at `t = 0`, `zw` = its
    /// `matanim` rows, UV scroll and affine, `0` = identity.
    pub stage1: Vec4,
    /// The combiner's stage-1 texture; the fallback white where none.
    pub texture2: Option<Handle<Image>>,
    /// The shared global light (`lighting::global_light`), updated in place once a frame; the
    /// vertex stage reads its point-light table, since Bevy's clusterable lights are fragment-only.
    pub light_buf: Buffer,
}

impl AsBindGroup for WowModelMaterial {
    type Data = WowModelKey;
    type Param = (SRes<RenderAssets<GpuImage>>, SRes<FallbackImage>);

    fn label() -> &'static str {
        "wow_model_material"
    }

    fn bind_group_data(&self) -> Self::Data {
        WowModelKey::from(self)
    }

    fn unprepared_bind_group(
        &self,
        _layout: &BindGroupLayout,
        render_device: &RenderDevice,
        (images, fallback): &mut SystemParamItem<'_, '_, Self::Param>,
        _force_no_bindless: bool,
    ) -> Result<UnpreparedBindGroup, AsBindGroupError> {
        let base_tex = match &self.base.base_color_texture {
            Some(handle) => images
                .get(handle)
                .ok_or(AsBindGroupError::RetryNextUpdate)?,
            None => &fallback.d2,
        };
        let tex2 = match &self.extension.texture2 {
            Some(handle) => images
                .get(handle)
                .ok_or(AsBindGroupError::RetryNextUpdate)?,
            None => &fallback.d2,
        };
        let alpha_cutoff = match self.base.alpha_mode {
            AlphaMode::Mask(c) => c,
            _ => -1.0,
        };
        let uniform = WowModelUniform {
            clutter_fade: self.extension.clutter_fade,
            model_flags: self.extension.model_flags,
            sun_scale: self.extension.sun_scale,
            tint: self.extension.tint,
            sidn: self.extension.sidn,
            anim_slots: self.extension.anim_slots,
            wmo_unified: self.extension.wmo_unified,
            combiner: self.extension.combiner,
            stage1: self.extension.stage1,
            base_color: self.base.base_color.to_linear().to_vec4(),
            alpha_params: Vec4::new(
                alpha_cutoff,
                if self.base.base_color_texture.is_some() {
                    1.0
                } else {
                    0.0
                },
                0.0,
                0.0,
            ),
        };
        let mut enc = bevy::render::render_resource::encase::UniformBuffer::new(Vec::new());
        enc.write(&uniform).expect("encode WowModelUniform");
        let uniform_buf = render_device.create_buffer_with_data(&BufferInitDescriptor {
            label: Some("wow_model_uniform"),
            contents: enc.as_ref(),
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        });
        Ok(UnpreparedBindGroup {
            bindings: BindingResources(vec![
                (0, OwnedBindingResource::Buffer(uniform_buf)),
                (
                    1,
                    OwnedBindingResource::TextureView(
                        TextureViewDimension::D2,
                        base_tex.texture_view.clone(),
                    ),
                ),
                (
                    2,
                    OwnedBindingResource::Sampler(
                        SamplerBindingType::Filtering,
                        base_tex.sampler.clone(),
                    ),
                ),
                (
                    3,
                    OwnedBindingResource::TextureView(
                        TextureViewDimension::D2,
                        tex2.texture_view.clone(),
                    ),
                ),
                (
                    4,
                    OwnedBindingResource::Sampler(
                        SamplerBindingType::Filtering,
                        tex2.sampler.clone(),
                    ),
                ),
                (
                    5,
                    OwnedBindingResource::Buffer(self.extension.light_buf.clone()),
                ),
            ]),
        })
    }

    fn bind_group_layout_entries(
        _render_device: &RenderDevice,
        _force_no_bindless: bool,
    ) -> Vec<BindGroupLayoutEntry> {
        BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer::<WowModelUniform>(false).visibility(ShaderStages::VERTEX_FRAGMENT),
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                storage_buffer_read_only_sized(false, None)
                    .visibility(ShaderStages::VERTEX_FRAGMENT),
            ),
        )
        .to_vec()
    }
}

impl Material for WowModelMaterial {
    /// Bevy's mesh vertex plus the point-light term, per vertex like the reference's FFP.
    fn vertex_shader() -> ShaderRef {
        "embedded://benilla_assets/shaders/wow_model.wgsl".into()
    }

    fn fragment_shader() -> ShaderRef {
        "embedded://benilla_assets/shaders/wow_model.wgsl".into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        self.base.alpha_mode
    }

    fn depth_bias(&self) -> f32 {
        self.base.depth_bias
    }

    /// The shadow-map caster pass, the world's only prepass: skinned, and gated as the reference
    /// gathers casters.
    fn prepass_vertex_shader() -> ShaderRef {
        "embedded://benilla_assets/shaders/wow_model_shadow.wgsl".into()
    }

    fn prepass_fragment_shader() -> ShaderRef {
        "embedded://benilla_assets/shaders/wow_model_shadow.wgsl".into()
    }

    /// The reference writes depth for every M2 batch, transparent ones too, and tests `LEQUAL`,
    /// unless render flag 0x10 (no write) or 0x08 (no test) clears it.
    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        // No world camera runs a prepass, so a prepass pipeline is a shadow map's.
        if key.mesh_key.contains(MeshPipelineKey::DEPTH_PREPASS) {
            return specialize_shadow_caster(descriptor, layout, key.bind_group_data.caster_cutout);
        }
        // Face culling matching `StandardMaterial::specialize` (respecting `INVERT_CULLING`).
        descriptor.primitive.cull_mode = match (
            key.bind_group_data.cull_mode,
            key.mesh_key.contains(MeshPipelineKey::INVERT_CULLING),
        ) {
            (Some(Face::Front), false) | (Some(Face::Back), true) => Some(Face::Front),
            (Some(Face::Back), false) | (Some(Face::Front), true) => Some(Face::Back),
            (None, _) => None,
        };
        if let Some(ds) = descriptor.depth_stencil.as_mut() {
            ds.bias.constant = key.bind_group_data.depth_bias;
        }
        // `WOW_RIG_SKIN` skins from the shared buffer's palette. The base layout lacks our joint
        // attributes: rebuild it with Bevy's conditionals (mesh.rs, locations 0-5) plus 10/11.
        if layout.0.contains(crate::ATTRIBUTE_WOW_JOINT_INDEX) {
            descriptor.vertex.shader_defs.push("WOW_RIG_SKIN".into());
            let mut attrs = Vec::with_capacity(7);
            for (attr, loc) in [
                (Mesh::ATTRIBUTE_POSITION, 0),
                (Mesh::ATTRIBUTE_NORMAL, 1),
                (Mesh::ATTRIBUTE_UV_0, 2),
                (Mesh::ATTRIBUTE_UV_1, 3),
                (Mesh::ATTRIBUTE_TANGENT, 4),
                (Mesh::ATTRIBUTE_COLOR, 5),
            ] {
                if layout.0.contains(attr) {
                    attrs.push(attr.at_shader_location(loc));
                }
            }
            attrs.push(crate::ATTRIBUTE_WOW_JOINT_INDEX.at_shader_location(10));
            attrs.push(crate::ATTRIBUTE_WOW_JOINT_WEIGHT.at_shader_location(11));
            descriptor.vertex.buffers = vec![layout.0.get_layout(&attrs)?];
        }
        // A merged blob computes the doodad fade per vertex from its fade sphere; same rebuild,
        // and merged blobs never skin.
        if layout.0.contains(crate::ATTRIBUTE_WOW_FADE_SPHERE) {
            descriptor.vertex.shader_defs.push("WOW_MERGED_FADE".into());
            if let Some(fragment) = descriptor.fragment.as_mut() {
                fragment.shader_defs.push("WOW_MERGED_FADE".into());
            }
            let mut attrs = Vec::with_capacity(6);
            for (attr, loc) in [
                (Mesh::ATTRIBUTE_POSITION, 0),
                (Mesh::ATTRIBUTE_NORMAL, 1),
                (Mesh::ATTRIBUTE_UV_0, 2),
                (Mesh::ATTRIBUTE_UV_1, 3),
                (Mesh::ATTRIBUTE_TANGENT, 4),
                (Mesh::ATTRIBUTE_COLOR, 5),
            ] {
                if layout.0.contains(attr) {
                    attrs.push(attr.at_shader_location(loc));
                }
            }
            attrs.push(crate::ATTRIBUTE_WOW_FADE_SPHERE.at_shader_location(12));
            // An interior-prop blob's baked probe slot replaces the per-entity MeshTag payload.
            if layout.0.contains(crate::ATTRIBUTE_WOW_MERGED_SLOT) {
                descriptor.vertex.shader_defs.push("WOW_MERGED_SLOT".into());
                if let Some(fragment) = descriptor.fragment.as_mut() {
                    fragment.shader_defs.push("WOW_MERGED_SLOT".into());
                }
                attrs.push(crate::ATTRIBUTE_WOW_MERGED_SLOT.at_shader_location(13));
            }
            descriptor.vertex.buffers = vec![layout.0.get_layout(&attrs)?];
        }
        // A WMO Composite batch carries its per-vertex layer blend; WMO batches never skin or
        // merge, so the rebuild is Bevy's conditionals plus location 14.
        if layout.0.contains(crate::ATTRIBUTE_WOW_LAYER_BLEND) {
            descriptor.vertex.shader_defs.push("WOW_LAYER_BLEND".into());
            if let Some(fragment) = descriptor.fragment.as_mut() {
                fragment.shader_defs.push("WOW_LAYER_BLEND".into());
            }
            let mut attrs = Vec::with_capacity(7);
            for (attr, loc) in [
                (Mesh::ATTRIBUTE_POSITION, 0),
                (Mesh::ATTRIBUTE_NORMAL, 1),
                (Mesh::ATTRIBUTE_UV_0, 2),
                (Mesh::ATTRIBUTE_UV_1, 3),
                (Mesh::ATTRIBUTE_TANGENT, 4),
                (Mesh::ATTRIBUTE_COLOR, 5),
            ] {
                if layout.0.contains(attr) {
                    attrs.push(attr.at_shader_location(loc));
                }
            }
            attrs.push(crate::ATTRIBUTE_WOW_LAYER_BLEND.at_shader_location(14));
            descriptor.vertex.buffers = vec![layout.0.get_layout(&attrs)?];
        }
        if let Some(ds) = descriptor.depth_stencil.as_mut() {
            ds.depth_write_enabled = key.bind_group_data.writes_depth();
            if key.bind_group_data.no_depth_test {
                ds.depth_compare = CompareFunction::Always;
            }
        }
        // A sort bias is not a raster bias: the base `StandardMaterial::specialize` also packs it
        // into `depth_stencil.bias.constant`, where the far side's −4e4 would clip coplanar layers.
        if key.bind_group_data.far_side {
            if let Some(ds) = descriptor.depth_stencil.as_mut() {
                ds.bias.constant = 0;
            }
        }
        // The skybox pins clip z to 0, reverse-Z far, in the vertex stage; its bias is sort-only.
        if key.bind_group_data.sky_depth {
            descriptor.vertex.shader_defs.push("WOW_SKY_DEPTH".into());
            if let Some(fragment) = descriptor.fragment.as_mut() {
                fragment.shader_defs.push("WOW_SKY_DEPTH".into());
            }
            if let Some(ds) = descriptor.depth_stencil.as_mut() {
                ds.bias.constant = 0;
            }
        }
        if let Some(fragment) = descriptor.fragment.as_mut() {
            if key.bind_group_data.unlit_m2 {
                fragment.shader_defs.push("WOW_UNLIT_M2".into());
            }
            if key.bind_group_data.rig {
                fragment.shader_defs.push("WOW_RIG_LANE".into());
            }
        }
        if key.bind_group_data.clutter {
            // Clutter blends in the alpha-mask pass, as the reference does, so the ~70 yd ramp
            // fades opacity; the shader keeps the 128/255 discard.
            if let Some(target) = descriptor
                .fragment
                .as_mut()
                .and_then(|f| f.targets.get_mut(0))
                .and_then(|t| t.as_mut())
            {
                target.blend = Some(BlendState::ALPHA_BLENDING);
            }
        }
        if key.bind_group_data.additive {
            // A pure (ONE, ONE) add: the shader weights by alpha in gamma space, where a `SrcAlpha`
            // factor or `AlphaMode::Add` would weight after linearising and fatten soft edges.
            if let Some(target) = descriptor
                .fragment
                .as_mut()
                .and_then(|f| f.targets.get_mut(0))
                .and_then(|t| t.as_mut())
            {
                target.blend = Some(BlendState {
                    color: BlendComponent {
                        src_factor: BlendFactor::One,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    },
                    alpha: BlendComponent {
                        src_factor: BlendFactor::Zero,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    },
                });
            }
        }
        if key.bind_group_data.zfill {
            // The reference's `M2UseZFill` pre-pass: depth only, so a translucent model shows one
            // blended layer. The colour is masked and `WOW_ZFILL` ends the fragment at its
            // discards, so the prime pays for no lighting or fog.
            if let Some(frag) = descriptor.fragment.as_mut() {
                frag.shader_defs.push("WOW_ZFILL".into());
                if let Some(target) = frag.targets.get_mut(0).and_then(|t| t.as_mut()) {
                    target.blend = None;
                    target.write_mask = ColorWrites::empty();
                }
            }
        }
        // The waterline clip (`benilla_world::straddle`) keys on the blend pass: no new pipelines.
        // Off-world (the rig lane) has no water plane; its light buffer's clip rows stay zero.
        if !key.bind_group_data.rig
            && key
                .mesh_key
                .intersection(MeshPipelineKey::BLEND_RESERVED_BITS)
                == MeshPipelineKey::BLEND_ALPHA
        {
            if let Some(fragment) = descriptor.fragment.as_mut() {
                fragment.shader_defs.push("WOW_WATER_CLIP".into());
            }
        }
        let key = &key.bind_group_data;
        // Each `discard` the batch can reach, and only those: one compiled in costs the draw its
        // hidden-surface removal on a tile GPU even where it never fires.
        if let Some(fragment) = descriptor.fragment.as_mut() {
            for (on, def) in [
                // The rig lane's wall is inert (`LightBlob::fog_span`).
                (!key.no_far_wall && !key.rig, "WOW_FAR_WALL"),
                (key.twin_cutout, "WOW_TWIN_CUTOUT"),
                (key.ui_cell, "WOW_UI_CELL"),
            ] {
                if on {
                    fragment.shader_defs.push(def.into());
                }
            }
        }
        if key.modulate || key.modulate2x {
            // Mod (M2 mode 5, WMO 4) is `DST_COLOR/ZERO`, Mod2x (M2 6, WMO 5)
            // `DST_COLOR/SRC_COLOR`; on a gamma framebuffer this is the reference's byte math.
            if let Some(target) = descriptor
                .fragment
                .as_mut()
                .and_then(|f| f.targets.get_mut(0))
                .and_then(|t| t.as_mut())
            {
                target.blend = Some(BlendState {
                    color: BlendComponent {
                        src_factor: BlendFactor::Dst,
                        dst_factor: if key.modulate2x {
                            BlendFactor::Src
                        } else {
                            BlendFactor::Zero
                        },
                        operation: BlendOperation::Add,
                    },
                    alpha: BlendComponent {
                        src_factor: BlendFactor::Zero,
                        dst_factor: BlendFactor::One,
                        operation: BlendOperation::Add,
                    },
                });
            }
        }
        Ok(())
    }
}

/// The model lane's shadow-map caster pipeline: `wow_model_shadow.wgsl`'s vertex locations (the
/// main pass's position, UV and joints), no culling and no raster bias, as the reference renders
/// its casters (`0x7bbc50`: culling off). Bevy gives an opaque material's caster no fragment stage;
/// `caster_cutout` adds the alpha test's ([`WowModelKey::caster_cutout`]).
fn specialize_shadow_caster(
    descriptor: &mut RenderPipelineDescriptor,
    layout: &MeshVertexBufferLayoutRef,
    caster_cutout: bool,
) -> Result<(), SpecializedMeshPipelineError> {
    let mut attrs = Vec::with_capacity(4);
    for (attr, loc) in [
        (Mesh::ATTRIBUTE_POSITION, 0),
        (Mesh::ATTRIBUTE_UV_0, 2),
        (crate::ATTRIBUTE_WOW_JOINT_INDEX, 10),
        (crate::ATTRIBUTE_WOW_JOINT_WEIGHT, 11),
    ] {
        if layout.0.contains(attr) {
            attrs.push(attr.at_shader_location(loc));
        }
    }
    if layout.0.contains(crate::ATTRIBUTE_WOW_JOINT_INDEX) {
        descriptor.vertex.shader_defs.push("WOW_RIG_SKIN".into());
    }
    descriptor.vertex.buffers = vec![layout.0.get_layout(&attrs)?];
    descriptor.primitive.cull_mode = None;
    if let Some(ds) = descriptor.depth_stencil.as_mut() {
        ds.bias.constant = 0;
        ds.bias.slope_scale = 0.0;
    }
    if caster_cutout && descriptor.fragment.is_none() {
        descriptor.fragment = Some(FragmentState {
            shader: descriptor.vertex.shader.clone(),
            shader_defs: descriptor.vertex.shader_defs.clone(),
            targets: Vec::new(),
            ..default()
        });
    }
    Ok(())
}

/// Distant low-detail terrain (WDL), the horizon hills beyond the streamed tiles: opaque white
/// geometry under the scene fog colour at the hull pass's own start 0 and end 1.0.
pub type WdlMaterial = ExtendedMaterial<StandardMaterial, WdlExt>;

/// WDL has no per-material input: its whole colour is the scene fog, off the shared global light.
#[derive(Asset, AsBindGroup, Clone, TypePath)]
pub struct WdlExt {
    /// The shared global light, rows 4/5 only (scene fog colour, farclip wall).
    #[storage(90, read_only, buffer)]
    pub light_buf: Buffer,
}

impl MaterialExtension for WdlExt {
    fn vertex_shader() -> ShaderRef {
        "embedded://benilla_assets/shaders/wdl.wgsl".into()
    }
    fn fragment_shader() -> ShaderRef {
        "embedded://benilla_assets/shaders/wdl.wgsl".into()
    }
    /// The horizon hills cast nothing: the reference's caster query walks the loaded chunks and
    /// map objects only (`0x7bd200`).
    fn enable_shadows() -> bool {
        false
    }
}

/// Liquid surfaces, one `liquid.wgsl` arm per reference liquid renderer: ADT MCLQ (the
/// `ocean0_s.bls` combine), WMO exterior and interior water, and magma and slime.
pub type LiquidMaterial = ExtendedMaterial<StandardMaterial, LiquidExt>;

/// Liquid inputs: the animated frames and the per-material lanes; all light comes off the shared
/// global light. The `Vec4` uniforms pack into binding 102, in the WGSL struct's field order.
#[derive(Asset, AsBindGroup, Clone, TypePath)]
pub struct LiquidExt {
    /// The kind's animated frames (`lake_a`, `fast_a`, `ocean_h`): RGB near-black, alpha ripple.
    #[texture(100, dimension = "2d_array", visibility(fragment))]
    #[sampler(101, visibility(fragment))]
    pub frames: Handle<Image>,
    /// Which lanes of the shared light this surface reads:
    /// - `x` = fullbright (magma, slime): the sheet times the vertex colour is the opaque body.
    /// - `y` = ocean: rows 15/16 (`Light.dbc` IntBand 14/15), else rows 13/14 (IntBand 16/17).
    /// - `z` = a WMO interior group's liquid, fogged with the interior block (rows 18/19): the
    ///   reference gates its fog on the same as the group's geometry.
    /// - `w` = the sun-sheen shininess (`lighting::WATER_SHININESS`).
    #[uniform(102)]
    pub kind: Vec4,
    /// `x` = the renderer (`liquid::surface::LiquidPath`): `0` ADT MCLQ, `1` WMO exterior, `2` WMO
    /// interior.
    #[uniform(102)]
    pub path: Vec4,
    /// `x`, `z` = the seconds a magma or slime sheet takes to slide by one repeat across (u) and
    /// along (v), 0 to stand still; `y` = frame count; `w` = clock enable.
    #[uniform(102)]
    pub anim: Vec4,
    /// The shared global light, read in both stages (the vertex stage evaluates the sun sheen).
    #[storage(90, read_only, buffer, visibility(vertex, fragment))]
    pub light_buf: Buffer,
}

impl MaterialExtension for LiquidExt {
    fn vertex_shader() -> ShaderRef {
        "embedded://benilla_assets/shaders/liquid.wgsl".into()
    }
    fn fragment_shader() -> ShaderRef {
        "embedded://benilla_assets/shaders/liquid.wgsl".into()
    }
    /// Water casts no shadow: no liquid is among the reference's casters (`0x7bd200`).
    fn enable_shadows() -> bool {
        false
    }

    /// `sky_order::WATER_BIAS` (−2e4) is a sort rung, kept out of the rasterizer: as a depth-bias
    /// constant it would move the waterline, by an amount that doubles at every float exponent
    /// boundary, so neighbouring triangles' shorelines would disagree.
    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        if let Some(ds) = descriptor.depth_stencil.as_mut() {
            ds.bias.constant = 0;
        }
        Ok(())
    }
}

/// Per-tile terrain splat, one material per ADT tile: each merged-mesh vertex carries its chunk's
/// four layer indices and flags (`COLOR`) and alpha layer (`UV1.x`), so a tile is one draw.
///
/// One repeating sampler (105) serves every array, to stay under Metal's 16 fragment samplers;
/// `terrain.wgsl` insets the alpha UVs by half a texel so they do not wrap at a chunk edge.
#[derive(Asset, AsBindGroup, Clone, TypePath)]
#[bind_group_data(TerrainKey)]
pub struct TerrainExtension {
    #[texture(100, dimension = "2d_array", visibility(fragment))]
    #[sampler(105, visibility(fragment))]
    pub layer_array: Handle<Image>,
    #[texture(104, dimension = "2d_array", visibility(fragment))]
    pub alpha_array: Handle<Image>,
    /// Per-chunk MCSH shadow maps (`R` = shadowed); `UV1.y` is the layer, `-1` for none.
    #[texture(110, dimension = "2d_array", visibility(fragment))]
    pub shadow_array: Handle<Image>,
    /// The reflection base layers' cubes; `COLOR.x = -1 - index` selects one.
    #[texture(111, dimension = "cube_array", visibility(fragment))]
    pub env_cubes: Handle<Image>,

    // Binding 106's uniforms, in the field order of the WGSL `TerrainParams`.
    /// `x` = texture tiling factor (repeats per chunk); `y` = 1 on a big-alpha map, where the
    /// layers blend as a weighted sum; `z` = 1 on a tile with a reflection base layer; `w` = 1 on
    /// one with a layer that slides or takes no light.
    #[uniform(106)]
    pub params: Vec4,

    /// The shared global light, rows 0-5 (light, fog, farclip).
    #[storage(90, read_only, buffer)]
    pub light_buf: Buffer,

    /// The far-clip wall compiled out ([`TerrainKey`]).
    pub no_far_wall: bool,
}

/// Pipeline-specialization key for [`TerrainExtension`].
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct TerrainKey {
    /// The far-clip wall compiled out: the twin for a cell wholly inside `farclip`, as
    /// [`WowModelKey`]'s.
    no_far_wall: bool,
}

impl From<&TerrainExtension> for TerrainKey {
    fn from(e: &TerrainExtension) -> Self {
        Self {
            no_far_wall: e.no_far_wall,
        }
    }
}

impl MaterialExtension for TerrainExtension {
    // The sun specular is per vertex.
    fn vertex_shader() -> ShaderRef {
        "embedded://benilla_assets/shaders/terrain.wgsl".into()
    }
    fn fragment_shader() -> ShaderRef {
        "embedded://benilla_assets/shaders/terrain.wgsl".into()
    }

    /// Terrain casts no shadow-map shadow: the reference's caster pass draws map-object groups and
    /// M2 batches alone (`0x7bbc50`), and its terrain query gathers a chunk's doodads, never the
    /// chunk (`0x7bcf20`). Its own shade is the baked MCSH map.
    fn enable_shadows() -> bool {
        false
    }

    /// A vertex-colour map's cells carry MCCV: appended to whichever layout the pass built, at
    /// location 14, which only `terrain.wgsl`'s `TERRAIN_MCCV` path reads.
    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        if let Some(fragment) = descriptor.fragment.as_mut() {
            if !key.bind_group_data.no_far_wall {
                fragment.shader_defs.push("WOW_FAR_WALL".into());
            }
        }
        if layout.0.contains(crate::adt::ATTRIBUTE_TERRAIN_MCCV) {
            descriptor.vertex.shader_defs.push("TERRAIN_MCCV".into());
            let mccv = layout
                .0
                .get_layout(&[crate::adt::ATTRIBUTE_TERRAIN_MCCV.at_shader_location(14)])?;
            if let Some(buffer) = descriptor.vertex.buffers.first_mut() {
                buffer.attributes.extend(mccv.attributes);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    /// The caster pass reads the material uniforms and the skin palette through wow_model.wgsl's
    /// own struct blocks: a drift in either would skin shadows from the wrong rows.
    #[test]
    fn the_shadow_caster_mirrors_the_model_structs() {
        let model = include_str!("shaders/wow_model.wgsl");
        let shadow = include_str!("shaders/wow_model_shadow.wgsl");
        for head in ["struct ModelParams {", "struct WowLight {"] {
            let block = |src: &str| {
                let at = src.find(head).expect("struct present");
                let end = at + src[at..].find("\n};").expect("struct closed");
                // A checkout may hold either line ending.
                src[at..end].replace('\r', "")
            };
            assert_eq!(
                block(model),
                block(shadow),
                "{head} differs between wow_model.wgsl and wow_model_shadow.wgsl"
            );
        }
    }

    /// The retained static pass and the material path choose and sum a model's lamps with one
    /// function, copied since naga_oil cannot import it with its bindings.
    #[test]
    fn the_static_pass_sums_the_model_lamps_as_the_material_path() {
        let model = include_str!("shaders/wow_model.wgsl");
        let gx = include_str!("../../benilla-scene/src/shaders/static_gx.wgsl");
        for name in ["fn lamp_in_cells(", "fn point_light_sum("] {
            let body = |src: &str| {
                let at = src.find(name).expect("in both");
                let end = at + src[at..].find("\n}").expect("closed");
                src[at..end].replace('\r', "")
            };
            assert_eq!(body(model), body(gx));
        }
    }

    /// A model keeps the four nearest lamps of its cells (`0x834fa9`) and clutter three (`0x8354e2`),
    /// in both passes.
    #[test]
    fn a_model_takes_four_lamps_of_its_cells_and_clutter_three() {
        let model = include_str!("shaders/wow_model.wgsl");
        let gx = include_str!("../../benilla-scene/src/shaders/static_gx.wgsl");
        assert!(model.contains("var slots = 4u;"));
        assert!(model.contains("lamp_in_cells(pos_range.xyz, anchor), slots == 4u"));
        let clutter = &model[model
            .find("if (m.clutter_fade.w > 0.5) {")
            .expect("clutter")..];
        assert!(clutter[..clutter.find('}').expect("closed")].contains("slots = 3u;"));
        assert!(gx.contains("point_light_sum(world, v.normal, v.anchor, 4u)"));
    }

    /// Mode 0 draws no light, and every receive leaves its colour untouched then: the term is 1
    /// before any map is sampled.
    #[test]
    fn the_shadow_receive_is_inert_without_the_light() {
        let src = include_str!("shaders/wow_shadow.wgsl");
        for name in ["fn terrain_term", "fn model_term"] {
            let term = &src[src.find(name).expect("the term")..];
            let first_sample = term.find("map_coord(").expect("reads the dynamic map");
            let gate = term
                .find("if (!shadow_maps_on()) {")
                .expect("gated on the light");
            assert!(
                gate < first_sample,
                "the light gate must come before any sampling"
            );
        }
        let model = include_str!("shaders/wow_model.wgsl");
        assert!(
            model.contains("if (shadow < 1.0) {"),
            "the model receive multiplies only in shadow"
        );
        let terrain = include_str!("shaders/terrain.wgsl");
        assert!(terrain.contains("shadow_lit = wow_shadow::terrain_term("));
    }

    /// `Terrain1.bls` lights each layer's texture before it blends them, leaves out the light of a
    /// layer with MCLY `0x80` alone, and takes the shadow, the sheen and the fog after the blend, on
    /// every layer. A cube's lookup takes no slide.
    #[test]
    fn a_ground_layer_is_lit_before_the_blend_and_shadowed_after() {
        let src = include_str!("shaders/terrain.wgsl").replace('\r', "");
        let light = "return select(primary, vec3<f32>(1.0), (flags & LAYER_UNLIT) != 0);";
        assert!(src.contains(light));
        assert!(src.contains("const LAYER_SLIDES: i32 = 0x40;"));
        assert!(src.contains("const LAYER_UNLIT: i32 = 0x80;"));
        assert!(src.contains("texel.rgb * layer_light(flags, primary), texel.a)"));
        assert!(src.contains("env0.rgb * layer_light(flags.x, primary), env0.a)"));
        assert!(src.contains("splat_samp, in.env_dir, max(-li.x - 1, 0)"));
        // Both blends, three layers over the base.
        let fragment = &src[src.find("fn fragment(").expect("the fragment stage")..];
        for (index, flags) in [
            ("li.y", "flags.y"),
            ("li.z", "flags.z"),
            ("li.w", "flags.w"),
        ] {
            let call = format!("layer_texel({index}, {flags}, tiled, ddx, ddy, primary)");
            assert_eq!(fragment.matches(&call).count(), 2, "{call}");
        }
        let order = [
            "layer_texel(li.w, flags.w,",
            "let lit = texel.rgb;",
            "let diffuse_term = lit * (0.3 * shadow_lit + 0.7);",
            "clamp(diffuse_term + spec_term,",
            "let factor = in.fog;",
        ]
        .map(|step| fragment.rfind(step).expect(step));
        assert!(order.is_sorted(), "{order:?}");
        assert!(!fragment.contains("* primary"), "the light is taken once");
    }

    /// The sky depth law for the WMO skybox, the one sky element on the model lane.
    #[test]
    fn the_sky_lane_pins_the_far_depth_at_the_vertex() {
        let src = include_str!("shaders/wow_model.wgsl");
        // The pin, matched behind its ifdef: ungated, every model draw sits at the far plane.
        let pin = src
            .find("#ifdef WOW_SKY_DEPTH")
            .expect("the sky-depth branch is gone");
        let branch = &src[pin..src[pin..].find("#endif").map_or(src.len(), |e| pin + e)];
        assert!(
            branch.contains("out.position.z = 0.0;"),
            "the model lane's sky branch no longer pins the far depth at the vertex — a WMO \
             skybox's shell radius is deciding occlusion again (benilla_world::sky_order, \"The \
             depth law\")"
        );
        assert!(
            !src.contains("@builtin(frag_depth)"),
            "the model lane writes a fragment depth again — the sky pin is the vertex stage's, \
             and a fragment write costs every draw on this lane its early-Z"
        );
    }

    /// The WGSL carries the reference's swatch row arithmetic, and a Rust mirror of it reproduces
    /// the row fill on `Light.dbc` id 4, map 0, t = 1440, ocean `LightIntBand` 14 to 15.
    #[test]
    fn liquid_swatch_reproduces_the_reference_row_ramp() {
        let src = include_str!("shaders/liquid.wgsl");
        // The row accumulator `c0 + floor(i*(c1 - c0)/64)`, not a lerp to the deep endpoint.
        assert!(
            src.contains("let row = c0 + floor(i * (c1 - c0) / 64.0);"),
            "the swatch stopped building its rows the way does: a plain lerp to the \
             deep endpoint runs a 64th of a ramp that does not exist"
        );
        // The ocean-only tail: floor(0.9*byte) on the last row, alpha forced opaque.
        assert!(
            src.contains("if ocean && i >= 63.0 {")
                && src.contains("vec4<f32>(floor(row.rgb * 0.9), 255.0)"),
            "the ocean's last-row darkening is gone — ~80% of the world's ocean vertices sample \
             that row, so this is the open sea's colour"
        );
        // Linear sampling across the two rows V falls between, at texel `V*64 - 0.5`.
        assert!(
            src.contains("let t = clamp(v * 64.0 - 0.5, 0.0, 63.0);"),
            "the swatch stopped sampling as an 8x64 LINEAR/CLAMP texture — the ocean darkening \
             would step instead of ramping across the final 1/64 of V"
        );

        /// `row(i)` for one channel, `swatch_row`'s byte arithmetic.
        fn row(c0: i32, c1: i32, i: i32) -> i32 {
            c0 + (i * (c1 - c0)).div_euclid(64)
        }
        /// The ocean tail's colour half.
        fn tail(b: i32) -> i32 {
            (f64::from(b) * 0.9).floor() as i32
        }

        // Ocean shallow (sub-14) 0x00457b63 and deep (sub-15) 0x000b2228, as R/G/B.
        let (shallow, deep) = ([69, 123, 99], [11, 34, 40]);
        let at = |i| [0, 1, 2].map(|k| row(shallow[k], deep[k], i));

        // Row 63 is one short of the endpoint on G: the ramp never arrives.
        assert_eq!(at(63), [11, 35, 40], "row 63 before the ocean tail");
        assert_ne!(
            at(63)[1],
            deep[1],
            "the ramp must NOT reach the deep endpoint"
        );
        assert_eq!(
            at(62),
            [12, 36, 41],
            "row 62, the other half of the last blend"
        );
        assert_eq!(
            at(63).map(tail),
            [9, 31, 36],
            "row 63 after the ocean tail (HSV V *= 0.9, which is floor(0.9*byte) per channel)"
        );
        // The tail and the shortfall are deep-end only.
        assert_eq!(at(0), shallow, "row 0 is the shallow endpoint verbatim");
    }

    /// 12340's magma material (`0x8a6090`): the sheet times the vertex colour (`psLiquidMagma.bls`),
    /// slid along both axes, and fogged by the program's own rate (`vsLiquidMagma.bls`) in a building
    /// too. Water keeps its colours, and the linear fog of its interior arm.
    #[test]
    fn magma_multiplies_its_vertex_colour_slides_and_fogs_by_the_rate() {
        let src = include_str!("shaders/liquid.wgsl").replace('\r', "");
        let arm = &src[src.find("if (w.kind.x > 0.5) {").expect("the magma arm")..];
        let arm = &arm[..arm.find("\n    }").expect("closed")];
        assert!(arm.contains("let body = in.vcolor.rgb * detail.rgb;"));
        assert!(arm.contains("apply_fog(body, in.fog, in.room_fog), 1.0)"));
        assert!(src.contains("return uv + vec2<f32>(slide(w.anim.x), slide(w.anim.z));"));
        // The vertex fog's rate: 1 on the fixed-function interior water arm, never on magma.
        assert!(src.contains("let rate = select(own_rate, 1.0, fixed_function);"));
        assert!(src.contains("        w.kind.z > 0.5 && w.kind.x < 0.5,\n"));
    }

    /// A unified TRANS batch's two passes keep their own fogs (`0x7a9380`): the lit pass the scene
    /// fog (`0x7a9656`), the ambient pass the group's (`0x7a96ea`), never black (`0x7a9877` is the
    /// fixed-function fallback). Fogging the sum toward `MOCV.a × fog` sank a dark-MOCV surface to
    /// black with distance.
    #[test]
    fn a_unified_trans_batch_fogs_each_pass_with_its_own_fog() {
        let src = include_str!("shaders/wow_model.wgsl");
        assert!(
            !src.contains("fog_weight"),
            "the fog is weighted by MOCV.a again"
        );
        assert!(src.contains("mix(fog_rgb, pass_amb, factor)"));
        assert!(src.contains("mix(wow_light.fog_color.xyz, pass_lit, lit_factor)"));
    }

    /// A TRANS batch's two passes blend by SRC_ALPHA/ZERO and INV_SRC_ALPHA/ONE (blends 9 and 7,
    /// `0x7a9680`, `0x7a9740`, `0x7accd1`, `0x7ace1e`), with the pixel shader's alpha: MOCV.a, times
    /// the effect's where the batch names one. A batch without one is an opaque material's, whose
    /// texel alpha never counts (`0x7a94e4`-`0x7a94f3`, `0x7acb5c`-`0x7acb6e`).
    #[test]
    fn a_trans_batch_weights_its_passes_by_its_effects_alpha() {
        let src = include_str!("shaders/wow_model.wgsl");
        assert!(src.contains("let pass_a = select(1.0, base.a, combined);"));
        assert!(src.contains("case 84u: { e.texel = t0; }"));
        assert!(src.contains("trans_w = mocv.a * pass_a;"), "unified");
        assert!(
            src.contains("lit_rgb = mix(baked_pass, lit_rgb, pass_a);")
                && src.contains("baked = baked_pass * (1.0 - trans_a * pass_a);"),
            "classic"
        );
    }

    /// The caster gate (`0x834660`) reads the batch's whole alpha, the constant its material holds
    /// included: `BF2_OilSlick_02`, at 0.2, casts nothing.
    #[test]
    fn a_constant_alpha_reaches_the_shadow_gate() {
        let src = include_str!("shaders/wow_model_shadow.wgsl");
        assert!(src.contains("return fade * (1.0 - m.combiner.z) >= CASTER_ALPHA_MIN;"));
    }

    /// `Combiners_Mod` leaves alpha out of its colour and blends 5 and 6 read none, so a multiply
    /// batch fades with nothing: it draws whole until it is culled.
    #[test]
    fn a_multiply_batch_keeps_its_strength_until_the_cull() {
        let src = include_str!("shaders/wow_model.wgsl");
        let at = src
            .find("// Mod (bit 7) and Mod2x (bit 8) read no source alpha")
            .expect("the multiply note");
        let end = src[at..].find("out.color = ").expect("the output");
        let tail = &src[at..at + end];
        assert!(
            !tail.contains("obj_fade") && !tail.contains("mix("),
            "the instance alpha weakens a multiply batch again: {tail}"
        );
    }

    /// `ValkierWingBlack.blp` is mauve around the feathers, at alpha 0: 12340's alpha test drops
    /// those texels, so a multiply batch draws them as its blend's identity.
    #[test]
    fn a_multiply_batch_skips_its_clear_texels() {
        let src = include_str!("shaders/wow_model.wgsl");
        let test = "if ((is_mod || is_mod2x) && !is_wmo && faded_alpha < MULTIPLY_ALPHA_REF) {";
        let at = src.find(test).expect("the alpha test");
        assert!(src[at + test.len()..]
            .trim_start()
            .starts_with("out_rgb = select(vec3<f32>(1.0), vec3<f32>(0.5), is_mod2x);"));
        let at = src
            .find("const MULTIPLY_ALPHA_REF: f32 = ")
            .expect("the reference");
        let value = &src[at..][..src[at..].find(';').expect("closed")];
        let value: f32 = value.rsplit(' ').next().unwrap().parse().expect("a float");
        assert!(0.5 / 255.0 < value && value <= 1.0 / 255.0, "{value}");
    }

    /// A model's highlight is emission, which its batch colour doesn't multiply (`0x8201e6`-
    /// `0x82033f`): a black batch under the mouse shows its texture in the highlight's colour, and a
    /// lit one's colour goes in ahead of the one clamp. Mod and Mod2x take neither (`0x820229`-
    /// `0x820237`).
    #[test]
    fn a_black_batch_still_shows_the_highlight() {
        let src = include_str!("shaders/wow_model.wgsl").replace('\r', "");
        assert!(src.contains("return tex * clamp(unlit_sum, vec3<f32>(0.0), vec3<f32>(1.0));"));
        assert!(
            !src.contains("wow_m2_unlit(base"),
            "the unlit texel comes out of the coloured one again, which is 0 on a black batch"
        );
        let law = "return clamp(lit_model * c28 + highlight, vec3<f32>(0.0), vec3<f32>(1.0));";
        let (vertex, fragment) = src.split_at(src.find("fn fragment(").expect("the fragment"));
        assert!(vertex.contains(law));
        let at = vertex.find("var c28 = inst_tint;").expect("the colour");
        let colour = &vertex[at..vertex.find(law).unwrap()];
        for part in ["if (highlighted) {", "vc.rgb", "m.tint.rgb", "matanim"] {
            assert!(colour.contains(part), "{part}: {colour}");
        }
        assert!(fragment
            .contains("if (highlighted && !is_wmo) {\n        lit_rgb = m2_tex * in.lit_primary;"));
        assert!(fragment.contains("rgb = base.rgb * select(1.0, 0.5, is_mod2x);"));
    }
}
