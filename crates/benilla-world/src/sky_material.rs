//! Unified sky-pass [`Material`]: gradient dome, celestial discs/glares, star patches, and the
//! procedural cloud dome behind one `MaterialPlugin` and one 3-binding bind group.

use bevy::mesh::MeshVertexBufferLayoutRef;
use bevy::pbr::{MaterialPipeline, MaterialPipelineKey};
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
};
use bevy::shader::{ShaderDefVal, ShaderRef};

use crate::sky_order::{sky_pipeline_state, SKY_VERTEX_SHADER};

/// Which fragment branch [`SkyPassMaterial`] specializes for.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum SkyPassMode {
    /// The `Light.dbc` elevation gradient dome (`crate::sky`).
    #[default]
    Gradient,
    /// Sun/moon discs and additive lens-flare glares (`crate::sun`).
    Celestial,
    /// Night-sky star patches (`crate::sun`).
    Star,
    /// The procedural cloud dome (`crate::clouds`).
    Cloud,
}

/// Specialization key for [`SkyPassMaterial`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SkyPassKey {
    pub mode: SkyPassMode,
}

impl From<&SkyPassMaterial> for SkyPassKey {
    fn from(material: &SkyPassMaterial) -> Self {
        Self {
            mode: material.mode,
        }
    }
}

/// Packed GPU uniforms for [`SkyPassMaterial`] (`@binding(0)` in `sky_pass.wgsl`).
#[derive(Clone, Copy, Debug, PartialEq, ShaderType)]
pub struct SkyPassParams {
    pub base_color: Vec4,
    pub fade: Vec4,
    pub span: Vec4,
    pub sky0: Vec4,
    pub sky1: Vec4,
    pub sky2: Vec4,
    pub sky3: Vec4,
    pub sky4: Vec4,
    pub fog: Vec4,
    pub warp: Vec4,
}

impl Default for SkyPassParams {
    fn default() -> Self {
        Self {
            base_color: Vec4::ONE,
            fade: Vec4::ZERO,
            span: Vec4::ZERO,
            sky0: Vec4::ZERO,
            sky1: Vec4::ZERO,
            sky2: Vec4::ZERO,
            sky3: Vec4::ZERO,
            sky4: Vec4::ZERO,
            fog: Vec4::ZERO,
            warp: Vec4::ZERO,
        }
    }
}

/// Single direct [`Material`] backing all four sky-pass layers (gradient dome, celestial
/// discs/glares, stars, clouds). All four draw unlit, double-sided, depth-write off, through
/// [`SKY_VERTEX_SHADER`] with zero raster depth bias.
#[derive(Asset, AsBindGroup, Clone, TypePath, Debug)]
#[bind_group_data(SkyPassKey)]
pub struct SkyPassMaterial {
    pub mode: SkyPassMode,
    pub alpha_mode: AlphaMode,
    pub depth_bias: f32,
    #[uniform(0)]
    pub params: SkyPassParams,
    #[texture(1)]
    #[sampler(2)]
    pub texture: Option<Handle<Image>>,
}

impl SkyPassMaterial {
    /// Convert a Bevy `Color` to the linear RGBA `Vec4` expected by `sky_pass.wgsl`.
    #[inline]
    pub fn linear_color(color: Color) -> Vec4 {
        Vec4::from(color.to_linear().to_f32_array())
    }
}

impl Default for SkyPassMaterial {
    fn default() -> Self {
        Self {
            mode: SkyPassMode::Gradient,
            alpha_mode: AlphaMode::Opaque,
            depth_bias: 0.0,
            params: SkyPassParams::default(),
            texture: None,
        }
    }
}

impl Material for SkyPassMaterial {
    fn vertex_shader() -> ShaderRef {
        SKY_VERTEX_SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        "embedded://benilla_world/shaders/sky_pass.wgsl".into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        self.alpha_mode
    }

    fn depth_bias(&self) -> f32 {
        self.depth_bias
    }

    fn enable_prepass() -> bool {
        false
    }

    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = None;
        if let Some(ds) = descriptor.depth_stencil.as_mut() {
            ds.depth_write_enabled = false;
        }
        sky_pipeline_state(descriptor);
        let def = match key.bind_group_data.mode {
            SkyPassMode::Gradient => "SKY_PASS_GRADIENT",
            SkyPassMode::Celestial => "SKY_PASS_CELESTIAL",
            SkyPassMode::Star => "SKY_PASS_STAR",
            SkyPassMode::Cloud => "SKY_PASS_CLOUD",
        };
        if let Some(fragment) = descriptor.fragment.as_mut() {
            fragment.shader_defs.push(ShaderDefVal::from(def));
        }
        Ok(())
    }
}
