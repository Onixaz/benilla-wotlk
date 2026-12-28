//! The render types every model source (M2 batches, WMO groups) produces, one per render batch.

use super::key_anim::SeqLoops;
use super::mat_anim::{AlphaAnim, RgbAnim};
use super::tex_anim::UvAnim;

/// How a submesh blends: the model's blend mode mapped to the renderer's alpha handling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelBlend {
    Opaque,
    AlphaTest,
    /// Alpha-blended or additive.
    Blend,
    /// `out = src·dst` (GL `DST_COLOR/ZERO`: M2 mode 5 → device blend 4; WMO MOMT mode 4). The
    /// equation reads no alpha, so these batches cannot alpha-fade.
    Mod,
    /// `out = 2·src·dst` (GL `DST_COLOR/SRC_COLOR`; M2 mode 6 → device blend 5; WMO mode 5),
    /// neutral at mid-grey: the ARMORREFLECT sheen. No alpha either.
    Mod2x,
}

/// A character texture the client supplies at runtime (the record has a type, no filename):
/// - `Body` (type 1): the composited body atlas;
/// - `Hair` (type 6): CharSections `sectionType 3` `TextureName[0]` by hair style and colour;
/// - `Object` (type 2): the item's texture on a weapon or shield, the cape on a body;
/// - `SkinExtra` (type 8): CharSections `sectionType 0` `TextureName[1]` by skin colour,
///   uncomposited (fur).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CharSkinSlot {
    Body,
    Hair,
    Object,
    SkinExtra,
}

/// How a billboard bone tracks the camera (M2 bone flags); a cylindrical kind keeps one axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillboardKind {
    /// Spherical (`0x08`): faces the camera fully (glow cards, coronae).
    Spherical,
    /// Cylindrical lock-X (`0x10`): keeps the bone's X axis (chains, ropes).
    LockX,
    /// Cylindrical lock-Y (`0x20`).
    LockY,
    /// Cylindrical lock-Z (`0x40`): stays upright, turning to the viewer (the questgiver `?`).
    LockZ,
}

impl BillboardKind {
    /// The kind a bone's flags author; `0x08` wins over a lock bit, as the palette dispatch orders.
    pub fn from_bone_flags(bits: u32) -> Option<Self> {
        if bits & 0x08 != 0 {
            Some(Self::Spherical)
        } else if bits & 0x10 != 0 {
            Some(Self::LockX)
        } else if bits & 0x20 != 0 {
            Some(Self::LockY)
        } else if bits & 0x40 != 0 {
            Some(Self::LockZ)
        } else {
            None
        }
    }
}

/// Bone flags `0x1/0x2/0x4`, ignore parent translate/scale/rotate: for a non-root bone with
/// `flags & 7` the reference rebuilds the parent matrix from the model root, pivot kept, then
/// billboards as usual. Legs: `0x1`, `0x2`, `0x4` alone and `0x4` with `0x2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParentArm {
    /// `0x1`: the frame sits at the model root's origin, not the animated parent's pivot.
    pub ignore_translate: bool,
    pub basis: ParentBasis,
}

/// The `flags & 0x6` leg: the parent's basis vectors (the reference's row K is our column K).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParentBasis {
    /// `flags & 6 == 0`: the parent's basis as-is.
    Keep,
    /// `flags & 6 == 2`, ignore parent scale: each basis vector normalized.
    UnitNormalize,
    /// `flags & 6 == 4`, ignore parent rotation: root directions, parent lengths.
    RootDirection,
    /// `flags & 6 == 6`: the root's basis. Every player mount's rider seat is this or
    /// [`Self::RootDirection`], so the saddle never rotates.
    RootBasis,
}

impl ParentArm {
    /// The arm a bone's flags author; `None` goes straight to the billboard selector.
    pub fn from_bone_flags(bits: u32) -> Option<Self> {
        if bits & 0x7 == 0 {
            return None;
        }
        Some(Self {
            ignore_translate: bits & 0x1 != 0,
            basis: match bits & 0x6 {
                0x2 => ParentBasis::UnitNormalize,
                0x4 => ParentBasis::RootDirection,
                0x6 => ParentBasis::RootBasis,
                _ => ParentBasis::Keep,
            },
        })
    }
}

/// A bone scale track on a global sequence, the pulse a glow card rides (the lamppost's
/// `0.86..1.04` over 1333 ms), sampled at the scene clock less the instance's attach time, mod the
/// duration.
#[derive(Debug, Clone)]
pub struct BoneScaleAnim {
    pub duration_ms: u32,
    /// Linear interpolation between keys (`interp != 0`); `false` steps.
    pub interp: bool,
    /// `(timestamp_ms, scale_xyz)`, time-ascending.
    pub keys: Vec<(u32, [f32; 3])>,
}

impl BoneScaleAnim {
    /// The scale at `time_ms` mod the duration, by the key search and its linear leg.
    pub fn sample(&self, time_ms: u32) -> [f32; 3] {
        let n = self.keys.len();
        if n == 0 {
            return [1.0; 3];
        }
        let t = time_ms % self.duration_ms.max(1);
        if t <= self.keys[0].0 {
            return self.keys[0].1;
        }
        let mut k = 0;
        while k + 1 < n && self.keys[k + 1].0 <= t {
            k += 1;
        }
        if !self.interp || k + 1 >= n {
            return self.keys[k].1; // step, or clamp past the final key
        }
        let (t0, v0) = self.keys[k];
        let (t1, v1) = self.keys[k + 1];
        let frac = if t1 > t0 {
            (t - t0) as f32 / (t1 - t0) as f32
        } else {
            0.0
        };
        [
            v0[0] + (v1[0] - v0[0]) * frac,
            v0[1] + (v1[1] - v0[1]) * frac,
            v0[2] + (v1[2] - v0[2]) * frac,
        ]
    }
}

/// A batch on an M2 billboard bone, turned to the camera about `pivot` (WoW model space).
#[derive(Debug, Clone)]
pub struct Billboard {
    pub pivot: [f32; 3],
    /// The joint the card rides on an animated host (a swinging lamp).
    pub bone: u16,
    pub kind: BillboardKind,
    pub scale_anim: Option<BoneScaleAnim>,
    /// Translation loops `(anim id, band keys)`: anim 0 the questgiver bob, 190 its raised form
    /// under an overhead name. Only the marker spawn site arms them.
    pub seq_translations: Vec<(u16, BoneScaleAnim)>,
}

/// A WMO group batch's MOBA section (the TRANS, INT, EXT runs of MOGP `+0x28/+0x2a/+0x2c`). In an
/// interior group INT draws unlit `tex × MOCV`, TRANS lerps by MOCV alpha from the lit surface to
/// that bake, and EXT is lit as outdoors, as captures of the reference show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WmoBatchClass {
    Trans,
    Int,
    Ext,
}

/// The fog colour of the batch state setter (table `0x811fc4`): the scene's, black for Add, white
/// for Mod, grey for Mod2x, off under render flag 0x02. Discriminants are the shader encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FogPolicy {
    #[default]
    Scene = 0,
    Black = 1,
    White = 2,
    Grey = 3,
    Off = 4,
}

/// One render batch: self-contained geometry and its material.
#[derive(Debug, Clone)]
pub struct RenderSubmesh {
    pub positions: Vec<[f32; 3]>,
    /// Authored normals: WoW lights foliage by these soft normals, where flat ones light crossed
    /// canopies harshly. Empty if the source has none, and the renderer computes them.
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    /// `None` for an unfilled creature skin slot ([`Self::skin_slot`]).
    pub texture: Option<String>,
    /// `Monster1/2/3` as `Some(0/1/2)`, for a skin-less load to fill at spawn.
    pub skin_slot: Option<u8>,
    /// The `skinSectionId` (`group*100 + variant`) the character compositor shows geosets by.
    pub geoset_id: u16,
    pub char_slot: Option<CharSkinSlot>,
    pub blend: ModelBlend,
    /// Address mode from the texture record (`0x1` repeat U, `0x2` repeat V, else clamp): a cutout
    /// card's margin must clamp to its transparent border, not wrap into the opaque middle. WMO
    /// always repeats.
    pub wrap_x: bool,
    pub wrap_y: bool,
    /// M2 material flag `0x04` or MOMT UNCULLED `0x04`; without it the reference culls back faces.
    pub two_sided: bool,
    /// Per-vertex skin: 4 global M2 bone indices, used as joint indices; empty for WMO.
    pub joints: Vec<[u16; 4]>,
    /// Summing to 1, parallel to [`Self::joints`].
    pub weights: Vec<[f32; 4]>,
    /// Per-vertex colour. WMO: the MOCV bake, modulating light outdoors and being the light
    /// indoors ([`Self::interior`]), its alpha lighting data on interior TRANS/INT batches and 1
    /// elsewhere. M2: the constant M2Color tint. Empty is untinted.
    pub vertex_colors: Vec<[f32; 4]>,
    /// A WMO interior-group batch: with neither exterior bit of `groupFlags & 0x48`, lit by its
    /// MOCV with the sun off. The combine is matched to captures; its gx layer is untraced.
    pub interior: bool,
    /// Unlit: M2 material flag `0x01`, or MOMT `0x01` on exterior WMO batches only; the interior
    /// drawer ignores it and lights by section, the exterior one per material.
    pub emissive: bool,
    /// Texture type 14, filled by `Model:ReplaceIconTexture`, as on the bag buttons' item-push card
    /// `ForcedBackpackItem.m2`.
    pub icon_slot: bool,
    /// MOMT SIDN (`0x10`) colour, RGB gamma bytes: the windows' night glow. The reference scales it
    /// by the night fraction (ramping 20:30→21:30 and 06:00→07:00) into the GL emission inside the
    /// lit sum, `tex × (lit + sidn·night)`, so lit batches only.
    pub sidn: Option<[u8; 3]>,
    /// MOMT WINDOW (`0x20`): the interior drawer lights the batch by the midpoint of the Direct and
    /// Ambient bands (ambient +16/255), per batch.
    pub window: bool,
    /// A WMO batch under its root's MOHD `0x2`, the unified drawer (`0x7a9380`): the MOHD ambient
    /// (RGB bytes) its interior light is, its [`Self::vertex_colors`] light added rather than a
    /// multiplier. `None` on the 1.12-derived law and on M2.
    pub wmo_unified: Option<[u8; 3]>,
    /// A WMO batch's group sphere in WMO model space, WoW axes: `[x, y, z, radius]`, the centre and
    /// half-diagonal of the group's MOGI box (`0x7ae670`). The reference gathers the M2 point lights
    /// for each drawn group around it (`0x7964a0`); `None` on M2.
    pub wmo_sphere: Option<[f32; 4]>,
    /// M2 blend mode 3 or 4 (glow cards); alpha-blended instead, the background mutes the hue.
    pub additive: bool,
    /// M2 render flag `0x10`; without it the reference writes depth for every batch.
    pub no_depth_write: bool,
    /// M2 render flag `0x08`: drawn over everything.
    pub no_depth_test: bool,
    pub fog_policy: FogPolicy,
    pub billboard: Option<Billboard>,
    /// Geometry on a billboard bone the card split refused: the reference blends it per vertex, so
    /// only a skinned draw bends it.
    pub welded_billboard: bool,
    /// Time-varying colour-alpha and transparency-weight loops ([`mat_anim`](super::mat_anim)),
    /// multiplied into the render alpha as the reference combines them.
    pub alpha_anim: Option<AlphaAnim>,
    /// The texture transform's translation loop ([`tex_anim`](super::tex_anim)), raw `(x, y)`.
    pub uv_anim: Option<UvAnim>,
    /// The UV loop per file sequence slot, only when the slots disagree (BRM's lava bubbles key
    /// their flipbook in variation 1, leaving slot 0 a dead hold).
    pub uv_seq: Option<SeqLoops<[f32; 2]>>,
    /// The texture transform's rotation per slot, which every lane draws, on slot 0 where the
    /// material is shared (the placed rune crystal, the Coilfang lights) and on the slot playing
    /// where it is an instance's own (the UI model tiles, the cooldown sweep).
    pub uv_rot_seq: Option<SeqLoops<[f32; 4]>>,
    /// The scaling loop per slot, as [`Self::uv_rot_seq`].
    pub uv_scale_seq: Option<SeqLoops<[f32; 2]>>,
    /// The tint of an M2Color with more than one colour, as slot 0 plays it ([`mat_anim`](super::mat_anim)), carried on the material; the
    /// static vertex tint is then skipped so the two never double-apply.
    pub rgb_anim: Option<RgbAnim>,
    /// The tint counterpart of [`Self::uv_seq`].
    pub rgb_seq: Option<SeqLoops<[f32; 3]>>,
    pub wmo_batch: Option<WmoBatchClass>,
    /// The M2 skin section drawn. Two batches on one section rasterize the same triangles (a sheen
    /// over its base); the reference draws both from one vertex array under LEQUAL, the later
    /// winning exactly, so consolidators refuse a section they cannot take whole.
    pub section: Option<u16>,
    /// Stage 0's texture coordinates generated as a view-space sphere map, not read from
    /// [`Self::uvs`] (`texture_unit_lookup[texCoordSet] > 2`; `Diffuse_Env`). Such a mesh parks
    /// its UVs at one point (`GnomeSubwayGlass.m2`).
    pub env_map: bool,
    /// The batch's pixel combiner where it is not the one-stage modulate every other batch draws
    /// with ([`Combiner`]).
    pub combiner: Option<Combiner>,
    /// The second UV set (`T2`), per vertex like [`Self::uvs`]; empty unless [`Self::combiner`]
    /// reads it.
    pub uvs2: Vec<[f32; 2]>,
    /// The Composite effect's per-vertex blend between its textures, the second MOCV's alpha;
    /// empty elsewhere.
    pub layer_blend: Vec<f32>,
    /// The M2 batch's transparent sort key ([`BatchSort`]); `None` on WMO.
    pub sort: Option<BatchSort>,
    /// The batch's part in the shadow maps; the default on WMO.
    pub shadow: ShadowRule,
    /// The mouse trace's doodad test takes this batch (`0x81daf0`, mode 1): material layer 0, batch
    /// flag `0x08` clear, and an opaque material or one flagged `0x20`. M2 only.
    pub hit_test: bool,
    /// The mouse trace skips this batch in every mode (`0x81daf0`): a material layer above 0, or
    /// batch flag `0x08`. An entity pick's modes 0 and 4 apply no blend filter, so this, not
    /// [`Self::hit_test`], is all a GameObject's or unit's part is judged by. M2 only.
    pub hit_skip: bool,
    /// The reference's transparent pick's base-material term: the batch draws in the transparent
    /// pass at every alpha when the material its layer count below its own (`0x821f32`-`0x821f47`)
    /// blends above AlphaKey (`0x821f4c`-`0x821f68`).
    pub always_transparent: bool,
}

/// Whether a batch enters the shadow maps (`0x834660`), given an alpha of at least 0.55.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ShadowCast {
    /// An opaque or alpha-key batch casts and any other does not.
    #[default]
    ByBlend,
    /// It casts nothing: M2 render flag `0x40`, a material layer above 0, or a projected batch
    /// (batch flag `0x4`).
    Never,
    /// It casts whatever its blend, a blended one cut out like an alpha-key one: M2 render flag
    /// `0x80`.
    Always,
}

/// How a batch meets the world's shadow maps.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ShadowRule {
    pub cast: ShadowCast,
    /// Takes none, though lit: M2 render flag `0x100` (`0x81f28f`), on fog sheets and clouds.
    pub unshaded: bool,
    /// The model has an animated bone, whether this batch hangs on one or not: a bone that turns to
    /// the camera or holds a track (bone flags `0x2f8`, counted at load, `0x83ced0`).
    pub moves: bool,
    /// The model's authored bounding-sphere radius, before the placement's scale.
    pub radius: f32,
    /// It casts cut by its texture's alpha key though it draws opaque: a WMO TRANS batch of an
    /// alpha-key material. The map-object caster (`0x7ab760`) draws every batch of a casting group
    /// and keys its alpha reference on the MOMT blend alone (`0x7ab96f`), not on the TRANS draw's
    /// two passes. Never on M2.
    pub cutout: bool,
}

/// An M2 batch's place in the transparent order. The scene animate (`0x821a20`) fills each
/// element's depths and the transparent sort (`0x81ef30`) orders by them: sort depth farther first,
/// then the priority plane, then the element depth farther first, then the material layer and the
/// batch index.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct BatchSort {
    /// Global flag `0x10`: every batch's sort depth is the model's, so the plane decides within
    /// it. Without it a batch sorts by its own section depth.
    pub model_depth: bool,
    /// The priority plane (texUnit `+0x01`), lower first.
    pub priority_plane: i8,
    /// The section's sort centre (`+0x20`), model space, carried by its centre bone.
    pub center: [f32; 3],
    /// The pivot [`Self::center`] turns about with the view, on a spherical billboard bone: its
    /// model X then points at the eye, so a centre ahead of the pivot sorts nearer from anywhere.
    pub billboard_pivot: Option<[f32; 3]>,
    /// The section's sort radius (`+0x2c`), the push along the view ray.
    pub radius: f32,
    /// Batch flags `& 3`: 1 pushes the centre toward the eye, 2 away, 0 not at all.
    pub push: u8,
    /// The material layer (texUnit `+0x0c`), lower first.
    pub material_layer: u16,
    /// The skin batch index, the last key.
    pub index: u16,
    /// The batch's base material is opaque or alpha-key, [`RenderSubmesh::always_transparent`]
    /// clear: at full alpha the batch draws in the opaque list, whatever its own blend
    /// (`0x821f32`-`0x821f68`).
    pub over_solid: bool,
    /// Batch flag `0x4`, a projected batch: drawn through the scene's projection callback, which
    /// `projectedTextures` gates (element type 1 in the scene animate, `0x821a20`).
    pub projected: bool,
}

/// A 3.3.5a M2 batch's pixel shader, as the effect lookup names it (`0x836600`, `0x836c90`): each
/// texture stage's op, named as `Combiners_<op0>[_<op1>]`, or one of the specialized layered
/// shaders.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CombinerShader {
    /// One stage: `Opaque`, `Mod`, `Add` or `Mod2x` (`Decal` and `Fade` are not built).
    One(CombinerOp),
    /// Two stages, each texel combined by its op.
    Two(CombinerOp, CombinerOp),
    /// `0x8001`, `Combiners_Opaque_Mod2xNA_Alpha`: an opaque base and its env layer.
    OpaqueMod2xNaAlpha,
    /// `0x8002`, `Combiners_Opaque_AddAlpha`.
    OpaqueAddAlpha,
    /// `0x8003`, `Combiners_Opaque_AddAlpha_Alpha`.
    OpaqueAddAlphaAlpha,
    /// A WMO batch's MOMT effect where it is not Diffuse ([`WmoEffect`]).
    Wmo(WmoEffect),
}

/// The MapObj effects whose pixel program is not `MapObjDiffuse`'s `2·P·tex`, alpha `P.a·tex.a`
/// (`shaders\Pixel\*\MapObj*.bls`). Stage 1, where there is one, is MOMT texture 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WmoEffect {
    /// Specular, Metal and Opaque (MOMT shaders 1, 2, 4), and 3, 5, 6 naming no texture 2:
    /// `2·P·tex` with alpha `P.a` alone, the texture's dropped. Specular and Metal's vertex
    /// program writes a highlight to the secondary colour, which none of the pixel programs reads.
    Opaque,
    /// Env (3): `2·P·tex0 + tex0.a·tex1`, stage 1 on the view-space reflection
    /// (`MapObjDiffuse_T1_Refl`); alpha `P.a`.
    Env,
    /// EnvMetal (5): `2·P·tex0 + tex0.rgb·tex0.a·tex1`, stage 1 as Env's; alpha `P.a`.
    EnvMetal,
    /// Composite (6, the unified drawer's alone): `2·P·lerp(tex1, tex0, w)`, alpha
    /// `P.a·lerp(tex1, tex0, w).a`, `w` the second MOCV's alpha and stage 1 on the second MOTV
    /// (`MapObjUDiffuse_Comp`, `MapObjComposite`).
    Composite,
    /// Diffuse named outright, for a TRANS batch of a material that is not opaque: its alpha,
    /// `P.a·tex.a`, weights the two passes. An opaque material's is `P.a` alone, as 12340 draws a
    /// Diffuse texture with alpha by Opaque there (`0x7a94e4`-`0x7a94f3`, `0x7acb5c`-`0x7acb6e`).
    Diffuse,
}

/// A texture stage's op, the shader word's 3-bit field (`0xaf5a08`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CombinerOp {
    Opaque,
    Mod,
    Add,
    Mod2x,
    /// `Mod2xNA`: a two-stage op 6, `Mod2x` on colour that keeps the alpha.
    Mod2xNa,
    /// `AddNA`: a two-stage op 7, `Add` on colour that keeps the alpha.
    AddNa,
}

/// The combiner of a batch whose effect is not the one-stage modulate: its shader, the second
/// texture and where each stage reads its coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct Combiner {
    pub shader: CombinerShader,
    /// Stage 1's texture, `None` for one stage or an unfilled skin slot.
    pub texture2: Option<String>,
    /// Stage 1's creature skin slot (`0/1/2` for `Monster1/2/3`), filled at spawn like
    /// [`RenderSubmesh::skin_slot`]: each stage fetches its texture from the instance's filled
    /// texture array (`0x81f450`).
    pub skin_slot2: Option<u8>,
    /// Stage 1's address mode from its texture record's flags.
    pub wrap2: (bool, bool),
    /// Stage 0 reads the second UV set (`Diffuse_T2`).
    pub stage0_t2: bool,
    /// Stage 1 reads the generated sphere map (`Diffuse_T1_Env`), else [`RenderSubmesh::uvs2`]: the
    /// second UV set (`Diffuse_T1_T2`), or the first over a sphere-mapped stage 0
    /// (`Diffuse_Env_T2`).
    pub stage1_env: bool,
    /// Stage 1's texture transform, `None` where it holds still or reads the sphere map.
    pub uv1: Option<StageUv>,
}

/// A combiner's stage-1 texture transform, `textureTransformCombos[combo + 1]` as the render's
/// texture setup (`0x81f450`) reads it per stage, baked in stage 0's channels: the translation as
/// one loop or per sequence slot, the rotation and scaling per slot. A stage on the sphere map
/// takes the sphere-map texture matrix instead, which the vertex program replaces.
#[derive(Debug, Clone, PartialEq)]
pub struct StageUv {
    pub anim: Option<std::sync::Arc<UvAnim>>,
    pub seq: Option<std::sync::Arc<SeqLoops<[f32; 2]>>>,
    pub rot_seq: Option<std::sync::Arc<SeqLoops<[f32; 4]>>>,
    pub scale_seq: Option<std::sync::Arc<SeqLoops<[f32; 2]>>>,
}

impl CombinerShader {
    /// The code `wow_model.wgsl` decodes: one stage `op0`, two stages `8 + 8·op0 + op1`, the
    /// layered shaders 64-66; each op by [`CombinerOp::code`].
    pub fn code(self) -> u32 {
        match self {
            CombinerShader::One(a) => a.code(),
            CombinerShader::Two(a, b) => 8 + 8 * a.code() + b.code(),
            CombinerShader::OpaqueMod2xNaAlpha => 64,
            CombinerShader::OpaqueAddAlpha => 65,
            CombinerShader::OpaqueAddAlphaAlpha => 66,
            CombinerShader::Wmo(WmoEffect::Opaque) => 80,
            CombinerShader::Wmo(WmoEffect::Env) => 81,
            CombinerShader::Wmo(WmoEffect::EnvMetal) => 82,
            CombinerShader::Wmo(WmoEffect::Composite) => 83,
            CombinerShader::Wmo(WmoEffect::Diffuse) => 84,
        }
    }

    /// Whether the shader samples a second texture.
    pub fn two_stages(self) -> bool {
        !matches!(
            self,
            CombinerShader::One(_) | CombinerShader::Wmo(WmoEffect::Opaque | WmoEffect::Diffuse)
        )
    }
}

impl CombinerOp {
    /// The op's number in the shader word.
    pub fn code(self) -> u32 {
        match self {
            CombinerOp::Opaque => 0,
            CombinerOp::Mod => 1,
            CombinerOp::Add => 3,
            CombinerOp::Mod2x => 4,
            CombinerOp::Mod2xNa => 6,
            CombinerOp::AddNa => 7,
        }
    }
}

/// A flat ground-plane quad: four vertices on one horizontal plane at or just above z = 0 (hover
/// ≤ [`GROUND_HOVER_MAX`]), an axis-aligned XY rectangle wholly on one bone, as ground-ring spells
/// author them (Battle Shout's crescents). The fx lane (`ground_fx`) redraws them as projected
/// decals, which 12340 does for a batch with flag `0x4` alone ([`BatchSort::projected`]).
#[derive(Debug, Clone, Copy)]
pub struct GroundQuad {
    /// Posed through the joint's matrix × the bone's inverse bind pose, as a skinned vertex.
    pub bone: u16,
    /// WoW model space, in bilinear order: `(min_x, min_y)`, `(max_x, min_y)`, `(min_x, max_y)`,
    /// `(max_x, max_y)`.
    pub corners: [[f32; 3]; 4],
    pub uvs: [[f32; 2]; 4],
    /// The static M2Color tint, white when none: a decal redraws the quad from its corners, and
    /// spell ground art on neutral `GENERICGLOW*` radials has no other colour.
    pub tint: [f32; 3],
}

/// Vertices further than this from the quad's plane disqualify it; the art authors exact planes.
const GROUND_FLAT_EPS: f32 = 0.01;

/// The highest plane z still ground-plane: hovering discs sit at 0.014..0.518, and the next plane,
/// `GreaterHeal_Low_Base`'s mid-body glow at 1.389, must not drape.
const GROUND_HOVER_MAX: f32 = 1.0;

/// The empty batch, for test scaffolding: nothing authored, `Opaque`, repeat sampling.
impl Default for RenderSubmesh {
    fn default() -> Self {
        Self {
            positions: Vec::new(),
            normals: Vec::new(),
            uvs: Vec::new(),
            indices: Vec::new(),
            texture: None,
            skin_slot: None,
            geoset_id: 0,
            char_slot: None,
            blend: ModelBlend::Opaque,
            wrap_x: true,
            wrap_y: true,
            two_sided: false,
            joints: Vec::new(),
            weights: Vec::new(),
            vertex_colors: Vec::new(),
            interior: false,
            emissive: false,
            icon_slot: false,
            sidn: None,
            window: false,
            wmo_unified: None,
            wmo_sphere: None,
            additive: false,
            no_depth_write: false,
            no_depth_test: false,
            fog_policy: FogPolicy::Scene,
            billboard: None,
            welded_billboard: false,
            alpha_anim: None,
            uv_anim: None,
            uv_seq: None,
            uv_rot_seq: None,
            uv_scale_seq: None,
            rgb_anim: None,
            rgb_seq: None,
            wmo_batch: None,
            env_map: false,
            section: None,
            combiner: None,
            uvs2: Vec::new(),
            layer_blend: Vec::new(),
            sort: None,
            shadow: ShadowRule::default(),
            hit_test: false,
            hit_skip: false,
            always_transparent: false,
        }
    }
}

impl RenderSubmesh {
    /// A billboard card authored back to front: one plane with its normal in the −X half-space,
    /// away from the viewer the billboard arm aims bone-local +X at (M2 bones have no bind
    /// rotation, so bone-local is model space). The reference skins that normal unflipped through
    /// the same palette row. Deviation: consumers light such a card off the side it presents,
    /// because the reference's shading of it is inverted and follows the camera.
    pub fn billboard_card_faces_away(&self) -> bool {
        self.billboard.is_some() && self.plane_normal().is_some_and(|n| n[0] < -Self::EDGE_ON_X)
    }

    /// A normal with |x| under this is edge-on to the camera axis: no facing to decide.
    const EDGE_ON_X: f32 = 1e-3;

    /// The one plane every authored normal shares; `None` for 3-D geometry (the questgiver `?`),
    /// which has no single facing.
    pub fn plane_normal(&self) -> Option<[f32; 3]> {
        /// Cosine floor for "same plane", allowing for soft-averaged normals.
        const SAME_PLANE_COS: f32 = 0.999;
        let unit = |n: &[f32; 3]| {
            let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            (l > 1e-6).then(|| [n[0] / l, n[1] / l, n[2] / l])
        };
        let n0 = self.normals.first().and_then(unit)?;
        self.normals
            .iter()
            .all(|n| {
                unit(n).is_some_and(|n| n[0] * n0[0] + n[1] * n0[1] + n[2] * n0[2] > SAME_PLANE_COS)
            })
            .then_some(n0)
    }

    /// The flat ground-plane quad, strictly: other flat spell batches (Fist of Justice, the IceNuke
    /// impact) stay on the ordinary path.
    pub fn ground_quad(&self) -> Option<GroundQuad> {
        self.ground_quad_hover(GROUND_HOVER_MAX).map(|(q, _)| q)
    }

    /// [`Self::ground_quad`] under any hover ceiling, with the plane's z (for `groundscan`).
    pub fn ground_quad_hover(&self, max_hover: f32) -> Option<(GroundQuad, f32)> {
        if self.billboard.is_some()
            || self.positions.len() != 4
            || self.joints.len() != 4
            || self.weights.len() != 4
            || self.uvs.len() != 4
        {
            return None;
        }
        // One horizontal plane; the corners keep their authored z, as the decal drapes them anyway.
        let hover = self.positions.iter().map(|p| p[2]).sum::<f32>() / 4.0;
        if !(-GROUND_FLAT_EPS..=max_hover).contains(&hover)
            || self
                .positions
                .iter()
                .any(|p| (p[2] - hover).abs() > GROUND_FLAT_EPS)
        {
            return None;
        }
        // One bone, full weight, across all four vertices.
        let bone = self.joints[0][0];
        if self
            .joints
            .iter()
            .zip(&self.weights)
            .any(|(j, w)| j[0] != bone || w[0] < 0.999)
        {
            return None;
        }
        // An axis-aligned rectangle: every vertex on a corner of the XY bounding box.
        let (mut min, mut max) = ([f32::MAX; 2], [f32::MIN; 2]);
        for p in &self.positions {
            for a in 0..2 {
                min[a] = min[a].min(p[a]);
                max[a] = max[a].max(p[a]);
            }
        }
        let eps = [
            (max[0] - min[0]) * 1e-3 + 1e-6,
            (max[1] - min[1]) * 1e-3 + 1e-6,
        ];
        if max[0] - min[0] <= eps[0] || max[1] - min[1] <= eps[1] {
            return None; // degenerate (zero-area) quad
        }
        // Slot each vertex into its bilinear rect position; every slot must fill exactly once.
        let mut corners = [[0.0_f32; 3]; 4];
        let mut uvs = [[0.0_f32; 2]; 4];
        let mut filled = [false; 4];
        for (p, uv) in self.positions.iter().zip(&self.uvs) {
            let sx = if (p[0] - min[0]).abs() <= eps[0] {
                0
            } else if (p[0] - max[0]).abs() <= eps[0] {
                1
            } else {
                return None; // an x between the extremes: not a corner
            };
            let sy = if (p[1] - min[1]).abs() <= eps[1] {
                0
            } else if (p[1] - max[1]).abs() <= eps[1] {
                1
            } else {
                return None;
            };
            let slot = sy * 2 + sx;
            if filled[slot] {
                return None; // two vertices on one corner
            }
            filled[slot] = true;
            corners[slot] = *p;
            uvs[slot] = *uv;
        }
        // The constant M2Color off the vertex bake, which all four share; white when none.
        let tint = self
            .vertex_colors
            .first()
            .map_or([1.0; 3], |c| [c[0], c[1], c[2]]);
        Some((
            GroundQuad {
                bone,
                corners,
                uvs,
                tint,
            },
            hover,
        ))
    }
}
