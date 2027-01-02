//! The shared effect stream: one CPU vertex stream every dynamic-effect family writes each frame,
//! and the draw records slicing it. A writer calls [`EffectQuads::begin`], pushes world-space
//! vertices (whole quads in perimeter order, or a triangle list) and commits one draw for the
//! range; the render half rebases them camera-relative for upload (absolute f32 shears thin
//! geometry far from the origin) and sorts by [`EffectDraw::anchor`] view z plus the rung.

use std::ops::Range;

use benilla_formats::{ModelBlend, ParticleBlend};
use bevy::asset::AssetId;
use bevy::prelude::*;
use bevy::render::render_resource::Buffer;

/// One vertex of the lane: world-space in the stream, so instruments read world coordinates,
/// except on a [`EffectDrawSpec::cam_relative`] draw.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct EffectVertex {
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    /// Raw authored gamma-space RGBA; alpha is the blend weight, never encoded.
    pub color: [f32; 4],
}

/// The lane's blends: [`ParticleBlend`]'s six, the multiplicative pair of decals and rain, and the
/// spell beams' two.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum EffectBlend {
    /// `(SRC_ALPHA, ONE)`, as premultiplied alpha after the shader's gamma `rgb·a` fold.
    Add,
    /// Standard alpha blending.
    Alpha,
    /// [`EffectBlend::Alpha`] with depth write on: a beam row's blend mode 2 (`0x9aad37`).
    AlphaDepthWrite,
    /// `src·dst + dst` as `(Dst, One)`, the render state's blend mode 6: a beam row's.
    ModAdd,
    /// No blend, depth write on, drawn in the transparent bracket at the owner rung.
    Opaque,
    /// Blend mode 1: [`EffectBlend::Opaque`]'s state plus an alpha test discarding below 224/255
    /// (`VANILLA_ALPHA_KEY_REF`, the mesh cutouts' ref; see [`ParticleBlend::AlphaKey`]).
    AlphaKey,
    /// `dst · lerp(1, src, α)`, bevy's `AlphaMode::Multiply` state: `ModelBlend::Mod` at α = 1.
    Multiply,
    /// The unit blob shadow's: [`EffectBlend::Multiply`]'s state over its own two texture stages
    /// (`BLEND_SHADOW` in `wow_effect.wgsl`). The vertex colour is no colour here: `r` is the height
    /// in the shadow's box, 0 at its bottom and 1 at its top, and `a` the unit's alpha.
    Shadow,
    /// `2·src·dst` as `(Dst, Src)`: rain's state.
    Mod2x,
    /// The M2 Mod of particles and ribbons, device blend 4: `src·dst` as `(Dst, Zero)`, which reads
    /// no alpha, behind an alpha test at 1/255: a particle's from its material's blend
    /// (`0x81ff88`), a ribbon's from its device blend (`0x873ee0`, table `0xad8b7c`), applied as
    /// `glAlphaFunc(GL_GEQUAL)` (`0x69cfa4`). So a texel of alpha 0 leaves what is behind it, and
    /// any other draws at full strength. No depth write.
    ModKeyed,
    /// The M2 Mod2x of particles and ribbons, device blend 5: [`EffectBlend::Mod2x`]'s
    /// `(Dst, Src)` behind [`EffectBlend::ModKeyed`]'s alpha test.
    Mod2xKeyed,
}

impl EffectBlend {
    /// A render-state blend mode through the device's tables (`0x9aad73`).
    fn from_gx(mode: u8) -> Self {
        match mode {
            0 => Self::Opaque,
            1 => Self::AlphaKey,
            2 => Self::AlphaDepthWrite,
            3 => Self::Add,
            // `(DESTCOLOR, ZERO)`, drawn as the M2 `Mod` mapping is.
            4 => Self::Multiply,
            5 => Self::Mod2x,
            6 => Self::ModAdd,
            // Modes 7-11 ship on no row.
            _ => Self::Add,
        }
    }
}

impl From<ParticleBlend> for EffectBlend {
    fn from(blend: ParticleBlend) -> Self {
        match blend {
            ParticleBlend::Add => EffectBlend::Add,
            ParticleBlend::Alpha => EffectBlend::Alpha,
            ParticleBlend::AlphaKey => EffectBlend::AlphaKey,
            ParticleBlend::Opaque => EffectBlend::Opaque,
            ParticleBlend::Mod => EffectBlend::ModKeyed,
            ParticleBlend::Mod2x => EffectBlend::Mod2xKeyed,
        }
    }
}

impl EffectBlend {
    /// The ground-fx mapping of a part's blend: `model_render`'s, with `additive` apart because M2
    /// modes 3 and 4 fold into [`ModelBlend::Blend`]. Deviation: `AlphaTest` maps to `Alpha`,
    /// because flat `Spells\` quads are blend batches and a cutout would bite a soft decal's fade;
    /// and the part draws unlit, as no lit ground-fx part is known.
    pub fn from_model(blend: ModelBlend, additive: bool) -> Self {
        if additive {
            // The material path's additive: the shader premultiplies `rgb·α` and returns α = 0.
            return EffectBlend::Add;
        }
        match blend {
            ModelBlend::Opaque => EffectBlend::Opaque,
            ModelBlend::AlphaTest | ModelBlend::Blend => EffectBlend::Alpha,
            ModelBlend::Mod => EffectBlend::Multiply,
            ModelBlend::Mod2x => EffectBlend::Mod2x,
        }
    }
}

/// How a draw's vertex range is indexed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EffectTopology {
    /// Whole quads: 4 perimeter-order corners each, indexed `[b, b+1, b+2, b, b+2, b+3]`.
    Quads,
    /// A plain triangle list: identity indices (the decal projector's fans, rain's splashes).
    Tris,
    /// Particles expanded on the GPU: the range counts [`GpuParticle`] instances in
    /// [`EffectQuads::particles`], drawn instanced over [`EffectDraw::particle_verts`].
    Particles,
    /// A triangle list that lays a ground map ([`EffectDraw::map`]) over the terrain: `uv` is the
    /// map's, `color.x` the height the map's own heights are measured from.
    GroundMap,
    /// Rain's falling drops, each expanded on the GPU to its triangle: the range counts [`Streak`]
    /// instances in [`EffectQuads::streaks`].
    Streaks,
}

/// One falling raindrop as the GPU expansion reads it, in world space.
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct Streak {
    pub pos: [f32; 3],
    pub vel: [f32; 3],
}

/// What every [`Streak`] of a frame shares.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct StreakShape {
    /// Turns the tail alone, never the base.
    pub tilt: Quat,
    pub half_width: f32,
    pub tail: f32,
}

/// Which vertex-id range (`0..6` head, `6..12` tail, `0..12` both) a GPU-expanded particle draw
/// invokes per instance; head-only and tail-only pools skip the unused quad on the GPU.
pub(crate) fn particle_vert_range(flags: u32) -> Range<u32> {
    let head = flags & GPU_DRAWS_HEAD != 0;
    let tail = flags & GPU_DRAWS_TAIL != 0;
    match (head, tail) {
        (true, false) => 0..6,
        (false, true) => 6..12,
        (true, true) => 0..12,
        (false, false) => 0..0,
    }
}

/// One live particle as the GPU expansion reads it: what `expand_quads` reads of a
/// [`super::Particle`], stored frame, with its pool's row in [`EffectQuads::pools`].
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct GpuParticle {
    pub pos: [f32; 3],
    pub age: f32,
    pub vel: [f32; 3],
    pub life: f32,
    pub size_mul: [f32; 2],
    pub base_spin: f32,
    pub spin: f32,
    pub phase: u32,
    pub cell: u32,
    pub pool: u32,
    pub _pad: u32,
}

/// One pool's expansion constants: its over-life tracks (at most [`GPU_TRACK_KEYS`] keys each),
/// the stored-frame-to-world matrix, the quad bases and the frame terms `expand_quads` reads.
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct GpuPool {
    /// Rows of the affine `stored → world` map: the ride frame in world mode, the placement times
    /// the WoW-to-Bevy axes in model mode; its linear part carries a tail's velocity.
    pub mat: [[f32; 4]; 3],
    /// The head quad's bases (the XY plane's, or the camera's); camera right/up come from `View`.
    pub base_r: [f32; 4],
    pub base_u: [f32; 4],
    pub color_t: [f32; 4],
    /// RGB, authored 0..255.
    pub color_v: [[f32; 4]; 4],
    pub alpha_t: [f32; 4],
    pub alpha_v: [f32; 4],
    pub scale_t: [f32; 4],
    /// Keys 0 and 1 in the first row (`xy`, `zw`), 2 and 3 in the second.
    pub scale_v: [[f32; 4]; 2],
    pub head_t: [f32; 4],
    pub head_v: [f32; 4],
    pub tail_t: [f32; 4],
    pub tail_v: [f32; 4],
    /// Key counts: colour, alpha, scale, head cell (0 is unkeyed; for the head, the particle's
    /// own cell).
    pub counts: [u32; 4],
    /// Tail-cell key count, flags ([`GPU_DRAWS_HEAD`] …), atlas columns and rows.
    pub counts2: [u32; 4],
    /// Model alpha, size factor, twinkle speed, twinkle percent.
    pub params: [f32; 4],
    /// Twinkle min and max, tail time.
    pub params2: [f32; 4],
    /// The committed light's RGB, folded when `w` is 1.
    pub light: [f32; 4],
}

/// The most keys a track may have for the GPU expansion; a longer one expands on the CPU.
pub const GPU_TRACK_KEYS: usize = 4;
pub const GPU_DRAWS_HEAD: u32 = 1;
pub const GPU_DRAWS_TAIL: u32 = 2;
pub const GPU_ROTATES: u32 = 4;
pub const GPU_RANDOM_SPIN_SIGN: u32 = 8;
pub const GPU_TAIL_CLAMPS: u32 = 16;

/// One draw's fog: its colour policy and its curve, one canonical row of the shader's params
/// uniform ([`Self::params_row`]).
///
/// The policies of an M2 material (particles, ribbons, ground effects, a missile's) take its
/// model's curve, the scene rate included: the reference sets their fog with the model's light in
/// the M2 material state (`0x81fb10` → `0x873210`, rate `[light+0xb4]` into c30.z), and the
/// `Particle` effects' programs (`CDiffuse_T1`, `Color_T1`) raise the factor to it, as every model
/// batch's do.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum EffectFog {
    /// No fog (params.x = 0): file flag 0x8, the decals and foam.
    Off,
    /// The scene fog (params.x = 1): Alpha and Opaque blends.
    Scene,
    /// Toward black (params.x = 2), for Add blends, from M2's per-blend fog table.
    Black,
    /// Toward white (params.x = 3), the table's Mod policy: Mod particles, trails and ground decals.
    White,
    /// Toward grey 0.5 (params.x = 4), the table's Mod2x policy: Mod2x particles, trails and ground
    /// decals.
    Grey,
    /// Rain's forced grey fog (params.y = 1, zw 70..75), its Mod2x distance fade.
    Rain,
    /// The scene fog without the rate (params.x = 1, z = 0): the underwater drift cloud, which the
    /// reference draws with no effect bound (`0x79ca70`), so no program raises its factor.
    FixedScene,
}

impl EffectFog {
    /// The policy for one particle or ribbon def.
    pub fn for_blend(flags: u32, blend: ParticleBlend) -> Self {
        if flags & 0x8 != 0 {
            EffectFog::Off
        } else {
            // The batch state's per-blend table (`0xa45390`, read at `0x81fb7b`).
            match blend {
                ParticleBlend::Opaque | ParticleBlend::AlphaKey | ParticleBlend::Alpha => {
                    EffectFog::Scene
                }
                ParticleBlend::Add => EffectFog::Black,
                ParticleBlend::Mod => EffectFog::White,
                ParticleBlend::Mod2x => EffectFog::Grey,
            }
        }
    }

    /// The fog policy a model material packs in `clutter_fade.z` bits 4..7.
    pub fn from_model_policy(policy: u32) -> Self {
        match policy {
            1 => EffectFog::Black,
            2 => EffectFog::White,
            3 => EffectFog::Grey,
            4 => EffectFog::Off,
            _ => EffectFog::Scene,
        }
    }

    /// The slot index into the render-world params uniform (one canonical `vec4` per policy).
    pub fn slot(self) -> u32 {
        match self {
            EffectFog::Off => 0,
            EffectFog::Scene => 1,
            EffectFog::Black => 2,
            EffectFog::White => 3,
            EffectFog::Grey => 4,
            EffectFog::Rain => 5,
            EffectFog::FixedScene => 6,
        }
    }

    /// Every policy, in [`Self::slot`] order.
    pub(crate) const ALL: [EffectFog; 7] = [
        EffectFog::Off,
        EffectFog::Scene,
        EffectFog::Black,
        EffectFog::White,
        EffectFog::Grey,
        EffectFog::Rain,
        EffectFog::FixedScene,
    ];

    /// The shader's params row: `x` the colour policy (0 off, 1 scene, 2 black, 3 white, 4 grey);
    /// `y` rain's forced fog with `zw` its start and end; otherwise `z` 1 for the M2 effect's curve,
    /// `factor^rate` with the scene rate (shared-light row 20), and 0 for the linear factor.
    pub(crate) fn params_row(self) -> Vec4 {
        match self {
            EffectFog::Off => Vec4::ZERO,
            EffectFog::Scene => Vec4::new(1.0, 0.0, 1.0, 0.0),
            EffectFog::Black => Vec4::new(2.0, 0.0, 1.0, 0.0),
            EffectFog::White => Vec4::new(3.0, 0.0, 1.0, 0.0),
            EffectFog::Grey => Vec4::new(4.0, 0.0, 1.0, 0.0),
            EffectFog::Rain => Vec4::new(
                0.0,
                1.0,
                crate::weather::RAIN_FOG_START,
                crate::weather::RAIN_FOG_END,
            ),
            EffectFog::FixedScene => Vec4::new(1.0, 0.0, 0.0, 0.0),
        }
    }
}

/// Where one draw's light comes from. The reference builds an `M2Material` from each emitter
/// record, so a particle is lit like a submesh, by its model's own light node.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum EffectLighting {
    /// Unlit: every family but M2 emitters, and the emitters that set the file's unlit bit 0x1.
    #[default]
    None,
    /// The scene's light, per view in the shader against world up (a booth's buffer overrides
    /// it): a lit emitter outdoors, mostly `World\` environment sheets.
    Scene,
    /// The model's own committed light in a WMO room, never the sun; one normal per quad makes it
    /// one RGB, already folded into the vertex colours.
    Committed,
}

/// A per-emitter `WowLight` buffer read in place of the world's; the glue-scene booths set it.
#[derive(Component, Clone)]
pub struct EffectLightOverride(pub Buffer);

/// One draw of the lane: a vertex range, its texture, blend and fog, and its sort point.
pub struct EffectDraw {
    /// The main-world camera whose view draws this (the world's, or a booth's).
    pub cam: Entity,
    pub(crate) texture: AssetId<Image>,
    pub(crate) blend: EffectBlend,
    pub(crate) topology: EffectTopology,
    pub(crate) fog: EffectFog,
    /// The shader applies the scene's light: [`EffectLighting::Scene`] alone, a pipeline-key axis.
    pub lit: bool,
    /// The sort point: the emitter anchor, ribbon head node or decal centre.
    pub(crate) anchor: Vec3,
    /// The rung added to the view-space sort distance (`sky_order`: positive draws later).
    pub(crate) bias: f32,
    /// The place in the owning model's transparent order, which then decides over [`Self::anchor`].
    pub(crate) sort: Option<crate::model_render::EffectSort>,
    /// The rasterizer depth-bias constant, nonzero only for coplanar draws, which then skip the
    /// rebase for the world meshes' own `clip_from_world`, so the tie it settles is like for like.
    pub(crate) raster_bias: i32,
    pub(crate) raster_slope: f32,
    pub(crate) cam_relative: bool,
    pub(crate) no_depth_test: bool,
    /// Vertex range in [`EffectQuads::verts`] (a multiple of 4 for quads, 3 for tris), or
    /// particle range in [`EffectQuads::particles`] for [`EffectTopology::Particles`], or drop
    /// range in [`EffectQuads::streaks`] for [`EffectTopology::Streaks`].
    pub range: Range<u32>,
    /// Per-instance vertex-id range (`0..6`, `6..12`, or `0..12`) for [`EffectTopology::Particles`].
    pub(crate) particle_verts: Range<u32>,
    /// The ground map an [`EffectTopology::GroundMap`] draw samples, in [`EffectQuads::maps`].
    pub(crate) map: u32,
    /// The producing entity, the item's identity in the phase (`item.entity.1`).
    pub main_entity: Entity,
    /// [`EffectLightOverride`]'s buffer; `None` is the world's.
    pub(crate) light: Option<Buffer>,
    pub(crate) clip: Option<Vec4>,
}

/// The frame's stream: cleared by [`begin_effect_frame`], filled by the families, extracted.
#[derive(Resource)]
pub struct EffectQuads {
    pub verts: Vec<EffectVertex>,
    pub draws: Vec<EffectDraw>,
    /// The GPU-expanded pools and their particles ([`EffectTopology::Particles`]).
    pub pools: Vec<GpuPool>,
    pub particles: Vec<GpuParticle>,
    /// The GPU-expanded raindrops ([`EffectTopology::Streaks`]) and their shape.
    pub streaks: Vec<Streak>,
    pub streak_shape: StreakShape,
    /// This frame's ground maps, each a run of [`Self::map_verts`].
    pub(crate) maps: Vec<GroundMapDraw>,
    pub(crate) map_verts: Vec<MapVertex>,
    /// Has [`begin_effect_frame`] run this frame? A commit before it would be erased, so
    /// [`Self::commit`] asserts it in debug builds: every writer needs
    /// `.after(begin_effect_frame)`. [`clear_effect_frame_flag`] resets it in `Last`.
    cleared_this_frame: bool,
}

impl Default for EffectQuads {
    fn default() -> Self {
        Self {
            verts: Vec::new(),
            draws: Vec::new(),
            pools: Vec::new(),
            particles: Vec::new(),
            streaks: Vec::new(),
            streak_shape: StreakShape::default(),
            maps: Vec::new(),
            map_verts: Vec::new(),
            // True, so a fixture with no clear can commit; the app's `Last` reset arms the check.
            cleared_this_frame: true,
        }
    }
}

/// A ground map's side in texels.
pub(crate) const MAP_TEXELS: u32 = 512;

/// One corner of a ground quad drawn into a ground map.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct MapVertex {
    /// The map's uv.
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    /// The quad's height from the map's, and its slab's half-height.
    pub slab: [f32; 2],
}

/// One ground map to fill: the quads' texture and their run of [`EffectQuads::map_verts`].
pub(crate) struct GroundMapDraw {
    pub texture: AssetId<Image>,
    pub range: Range<u32>,
}

/// Everything about one draw but its vertex range, as `commit_quads` and `commit_tris` take it.
#[derive(Clone)]
pub struct EffectDrawSpec {
    pub cam: Entity,
    pub texture: AssetId<Image>,
    pub blend: EffectBlend,
    pub fog: EffectFog,
    /// The light the colour meets. The scene term is `clamp(ambient + diffuse·max(N·L, 0))` with N
    /// world up: the reference uploads one normal per draw, world +Z.
    pub lighting: EffectLighting,
    pub anchor: Vec3,
    pub bias: f32,
    /// The place in the owning model's transparent order; `None` sorts at the anchor.
    pub sort: Option<crate::model_render::EffectSort>,
    pub raster_bias: i32,
    /// The rasterizer depth-bias slope scale. The reference uses none: its one slope term
    /// (`glPolygonOffset` factor `0xc0800000` = −4.0) is in the GL arm, never built.
    pub raster_slope: f32,
    /// The producer wrote camera-relative vertices, so the upload rebase skips this draw: the
    /// snow flake's sub-centimetre geometry, which absolute f32 world coordinates cannot hold.
    /// [`Self::anchor`] stays absolute.
    pub cam_relative: bool,
    /// Depth compare `Always`: the weapon swing trail, whose callback turns the depth test off
    /// (render state `0x10` = 0) so the swinger's shoulder never eats the arc.
    pub no_depth_test: bool,
    pub main_entity: Entity,
    pub light: Option<Buffer>,
    /// A target-pixel clip rect `(min.x, min.y, max.x, max.y)`; `None` is the whole target. UI
    /// model tiles share one atlas where the reference gives each `<Model>` its own viewport, so
    /// the fragment discards outside the pane's cell.
    pub clip: Option<Vec4>,
}

impl EffectQuads {
    /// Withdraws this frame's draws whose producer `gone` names, as for a frame scene's model that
    /// left its frame's walk after its effects stepped this frame; their vertices stay unread.
    pub fn retract(&mut self, gone: impl Fn(Entity) -> bool) {
        self.draws.retain(|d| !gone(d.main_entity));
    }

    /// Open a draw: remember where its vertices start.
    pub fn begin(&self) -> u32 {
        self.verts.len() as u32
    }

    /// Close a quad draw over everything pushed since `begin`; an empty range commits nothing.
    pub fn commit_quads(&mut self, start: u32, spec: EffectDrawSpec) {
        debug_assert_eq!((self.verts.len() as u32 - start) % 4, 0, "whole quads only");
        self.commit(start, EffectTopology::Quads, spec);
    }

    /// Close a triangle-list draw over everything pushed since `begin`.
    pub fn commit_tris(&mut self, start: u32, spec: EffectDrawSpec) {
        debug_assert_eq!(
            (self.verts.len() as u32 - start) % 3,
            0,
            "whole triangles only"
        );
        self.commit(start, EffectTopology::Tris, spec);
    }

    /// Close a ground-map draw over everything pushed since `begin`, over the last pushed map.
    pub(crate) fn commit_ground_map(&mut self, start: u32, spec: EffectDrawSpec) {
        let drawn = self.draws.len();
        self.commit(start, EffectTopology::GroundMap, spec);
        if let Some(draw) = self.draws.get_mut(drawn) {
            draw.map = self.maps.len() as u32 - 1;
        }
    }

    /// Push one pool and its particles for the GPU expansion and close their draw; an empty pool
    /// commits nothing.
    pub fn commit_particles(
        &mut self,
        pool: GpuPool,
        particles: &[GpuParticle],
        spec: EffectDrawSpec,
    ) {
        if particles.is_empty() {
            return;
        }
        let index = self.pools.len() as u32;
        let first = self.particles.len() as u32;
        self.particles
            .extend(particles.iter().map(|p| GpuParticle { pool: index, ..*p }));
        let end = self.particles.len() as u32;
        let vert_range = particle_vert_range(pool.counts2[1]);
        self.pools.push(pool);
        self.push_draw(first..end, vert_range, EffectTopology::Particles, spec);
    }

    /// Push raindrops for the GPU expansion and close their draw; none commits nothing.
    pub fn commit_streaks(
        &mut self,
        drops: impl IntoIterator<Item = Streak>,
        spec: EffectDrawSpec,
    ) {
        debug_assert!(
            self.cleared_this_frame,
            "effect-stream write before `begin_effect_frame`: this draw is about to be erased."
        );
        let start = self.streaks.len() as u32;
        self.streaks.extend(drops);
        let end = self.streaks.len() as u32;
        if end > start {
            self.push_draw(start..end, 0..0, EffectTopology::Streaks, spec);
        }
    }

    /// Reserve one GPU-expanded pool and its draw record ahead of a parallel pack into
    /// [`Self::particles`]; returns `(pool_index, first_particle)` for the pack pass.
    pub(crate) fn reserve_particle_draw(
        &mut self,
        pool: GpuPool,
        count: u32,
        first_particle: u32,
        spec: EffectDrawSpec,
    ) -> u32 {
        debug_assert!(
            self.cleared_this_frame,
            "effect-stream write before `begin_effect_frame`: this draw is about to be erased."
        );
        let index = self.pools.len() as u32;
        let vert_range = particle_vert_range(pool.counts2[1]);
        self.pools.push(pool);
        self.push_draw(
            first_particle..first_particle + count,
            vert_range,
            EffectTopology::Particles,
            spec,
        );
        index
    }

    /// Reserve an empty quad draw slot so a CPU-expanded pool keeps its walk-order position beside
    /// GPU-expanded pools; the caller fills in `range` once expanded.
    pub(crate) fn reserve_placeholder_draw(&mut self, spec: EffectDrawSpec) {
        debug_assert!(
            self.cleared_this_frame,
            "effect-stream write before `begin_effect_frame`: this draw is about to be erased."
        );
        self.push_draw(0..0, 0..0, EffectTopology::Quads, spec);
    }

    fn commit(&mut self, start: u32, topology: EffectTopology, spec: EffectDrawSpec) {
        debug_assert!(
            self.cleared_this_frame,
            "effect-stream write before `begin_effect_frame`: this draw is about to be erased. \
             The producing system needs `.after(crate::particles::buffer::begin_effect_frame)` \
             (see `EffectQuads::cleared_this_frame`)."
        );
        let end = self.verts.len() as u32;
        if end > start {
            self.push_draw(start..end, 0..0, topology, spec);
        }
    }

    fn push_draw(
        &mut self,
        range: Range<u32>,
        particle_verts: Range<u32>,
        topology: EffectTopology,
        spec: EffectDrawSpec,
    ) {
        self.draws.push(EffectDraw {
            cam: spec.cam,
            texture: spec.texture,
            blend: spec.blend,
            topology,
            fog: spec.fog,
            lit: spec.lighting == EffectLighting::Scene,
            anchor: spec.anchor,
            bias: spec.bias,
            sort: spec.sort,
            raster_bias: spec.raster_bias,
            raster_slope: spec.raster_slope,
            cam_relative: spec.cam_relative,
            no_depth_test: spec.no_depth_test,
            range,
            particle_verts,
            map: 0,
            main_entity: spec.main_entity,
            light: spec.light,
            clip: spec.clip,
        });
    }
}

/// Clear the stream for a new frame; every family's writer runs after it.
pub fn begin_effect_frame(mut quads: ResMut<EffectQuads>) {
    quads.verts.clear();
    quads.draws.clear();
    quads.pools.clear();
    quads.particles.clear();
    quads.streaks.clear();
    quads.maps.clear();
    quads.map_verts.clear();
    quads.cleared_this_frame = true;
}

/// Reset [`EffectQuads::cleared_this_frame`] in `Last`, after extraction.
pub fn clear_effect_frame_flag(mut quads: ResMut<EffectQuads>) {
    quads.cleared_this_frame = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blend mode 2 alone writes depth (`0x9aad37`); 3 is additive and 6 `(DESTCOLOR, ONE)`.
    #[test]
    fn the_row_blend_maps_through_the_device_tables() {
        assert_eq!(EffectBlend::from_gx(2), EffectBlend::AlphaDepthWrite);
        assert_eq!(EffectBlend::from_gx(3), EffectBlend::Add);
        assert_eq!(EffectBlend::from_gx(4), EffectBlend::Multiply);
        assert_eq!(EffectBlend::from_gx(5), EffectBlend::Mod2x);
        assert_eq!(EffectBlend::from_gx(6), EffectBlend::ModAdd);
    }

    /// The per-blend fog table (`0xa45390`), off under the file's flag 0x8 (`0x833e80`).
    #[test]
    fn each_m2_blend_fogs_toward_its_own_colour() {
        for (blend, want) in [
            (ParticleBlend::Opaque, EffectFog::Scene),
            (ParticleBlend::AlphaKey, EffectFog::Scene),
            (ParticleBlend::Alpha, EffectFog::Scene),
            (ParticleBlend::Add, EffectFog::Black),
            (ParticleBlend::Mod, EffectFog::White),
            (ParticleBlend::Mod2x, EffectFog::Grey),
        ] {
            assert_eq!(EffectFog::for_blend(0, blend), want, "{blend:?}");
            assert_eq!(
                EffectFog::for_blend(0x8, blend),
                EffectFog::Off,
                "{blend:?}"
            );
        }
    }

    /// Instanced GPU particle draws invoke only the active head/tail vertex span per particle.
    #[test]
    fn particle_vert_range_picks_only_the_active_quads() {
        assert_eq!(particle_vert_range(GPU_DRAWS_HEAD), 0..6);
        assert_eq!(particle_vert_range(GPU_DRAWS_TAIL), 6..12);
        assert_eq!(particle_vert_range(GPU_DRAWS_HEAD | GPU_DRAWS_TAIL), 0..12);
        assert_eq!(particle_vert_range(0), 0..0);
    }

    /// M2 modes 2 to 4 fold into `ModelBlend::Blend`; flat `Spells\` ground quads are mode 4.
    #[test]
    fn additive_wins_over_the_folded_blend_enum() {
        for blend in [
            ModelBlend::Opaque,
            ModelBlend::AlphaTest,
            ModelBlend::Blend,
            ModelBlend::Mod,
            ModelBlend::Mod2x,
        ] {
            assert_eq!(
                EffectBlend::from_model(blend, true),
                EffectBlend::Add,
                "{blend:?} + additive must reach the pure-add state, not {:?}",
                EffectBlend::from_model(blend, false),
            );
        }
    }

    /// `model_render`'s mapping, with `AlphaTest` folded to `Alpha`.
    #[test]
    fn non_additive_keeps_the_material_paths_law() {
        assert_eq!(
            EffectBlend::from_model(ModelBlend::Opaque, false),
            EffectBlend::Opaque
        );
        assert_eq!(
            EffectBlend::from_model(ModelBlend::AlphaTest, false),
            EffectBlend::Alpha
        );
        assert_eq!(
            EffectBlend::from_model(ModelBlend::Blend, false),
            EffectBlend::Alpha
        );
        assert_eq!(
            EffectBlend::from_model(ModelBlend::Mod, false),
            EffectBlend::Multiply
        );
        assert_eq!(
            EffectBlend::from_model(ModelBlend::Mod2x, false),
            EffectBlend::Mod2x
        );
    }

    /// A writer without `.after(begin_effect_frame)` runs first when the clear carries a
    /// dependency it lacks; the graph is `ParticlePlugin`'s clear and `EntitiesPlugin`'s beam.
    mod write_order {
        use super::*;

        #[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
        struct Place;

        fn joint_palette() {}
        fn finalize_rigs() {}
        fn face_billboards() {}

        fn writer(mut quads: ResMut<EffectQuads>) {
            let start = quads.begin();
            for _ in 0..4 {
                quads.verts.push(EffectVertex {
                    pos: [0.0; 3],
                    uv: [0.0; 2],
                    color: [1.0; 4],
                });
            }
            quads.commit_quads(
                start,
                EffectDrawSpec {
                    cam: Entity::PLACEHOLDER,
                    texture: AssetId::default(),
                    blend: EffectBlend::Add,
                    fog: EffectFog::Off,
                    lighting: EffectLighting::None,
                    anchor: Vec3::ZERO,
                    bias: 0.0,
                    sort: None,
                    raster_bias: 0,
                    raster_slope: 0.0,
                    cam_relative: false,
                    no_depth_test: false,
                    main_entity: Entity::PLACEHOLDER,
                    light: None,
                    clip: None,
                },
            );
        }

        /// `edged`: whether the writer declares `.after(begin_effect_frame)`.
        fn run(edged: bool) -> App {
            let mut app = App::new();
            app.init_resource::<EffectQuads>();
            app.add_systems(
                PostUpdate,
                (joint_palette, finalize_rigs, face_billboards)
                    .chain()
                    .in_set(Place),
            );
            let w = writer
                .in_set(Place)
                .after(joint_palette)
                .after(finalize_rigs);
            app.add_systems(
                PostUpdate,
                if edged {
                    w.after(begin_effect_frame)
                } else {
                    w
                },
            );
            app.add_systems(
                PostUpdate,
                begin_effect_frame
                    .in_set(Place)
                    .after(joint_palette)
                    .after(finalize_rigs)
                    // The dependency the writer lacks.
                    .after(face_billboards),
            );
            app.add_systems(Last, clear_effect_frame_flag);
            // Two frames: the check only bites after the first `Last` reset.
            app.update();
            app.update();
            app
        }

        /// With the edge, the writer's draw survives the frame and reaches extract.
        #[test]
        fn the_edge_keeps_the_draw() {
            let app = run(true);
            let quads = app.world().resource::<EffectQuads>();
            assert_eq!(quads.draws.len(), 1, "the draw must survive to extract");
            assert_eq!(quads.verts.len(), 4);
        }

        /// Without it, the write precedes the clear and the debug assert fires; a release build
        /// compiles the tripwire out, so the test is debug-only.
        #[cfg(debug_assertions)]
        #[test]
        #[should_panic(expected = "effect-stream write before `begin_effect_frame`")]
        fn without_the_edge_the_tripwire_names_it() {
            let _ = run(false);
        }
    }
}

/// Draw a batch of quads or triangles in the effect lane: the writer for everything but
/// particles, with the lane's defaults for what it does not set.
#[derive(bevy::ecs::system::SystemParam)]
pub struct WorldEffectDraw<'w> {
    quads: ResMut<'w, EffectQuads>,
}

impl<'w> WorldEffectDraw<'w> {
    /// Open a batch drawn through `cam` with `texture`; it commits when closed, if not empty.
    pub fn batch(&mut self, cam: Entity, texture: AssetId<Image>) -> EffectBatch<'_> {
        let start = self.quads.begin();
        EffectBatch {
            start,
            spec: EffectDrawSpec {
                cam,
                texture,
                blend: EffectBlend::Alpha,
                fog: EffectFog::Off,
                lighting: EffectLighting::None,
                anchor: Vec3::ZERO,
                bias: 0.0,
                sort: None,
                raster_bias: 0,
                raster_slope: 0.0,
                cam_relative: false,
                no_depth_test: false,
                main_entity: Entity::PLACEHOLDER,
                light: None,
                clip: None,
            },
            quads: &mut self.quads,
        }
    }
}

/// One open batch, pushed to and closed by its caller.
pub struct EffectBatch<'a> {
    quads: &'a mut EffectQuads,
    start: u32,
    spec: EffectDrawSpec,
}

impl EffectBatch<'_> {
    /// Additive: glows, rings, beams.
    pub fn additive(mut self) -> Self {
        self.spec.blend = EffectBlend::Add;
        self
    }

    /// `SRC_ALPHA / INV_SRC_ALPHA`, the default, for a reference alpha state (the swing trail's
    /// render state `0x07 = 2`).
    pub fn alpha(mut self) -> Self {
        self.spec.blend = EffectBlend::Alpha;
        self
    }

    /// Multiply into what is drawn by the blob shadow's stages; see [`EffectBlend::Shadow`].
    pub fn shadow(mut self) -> Self {
        self.spec.blend = EffectBlend::Shadow;
        self
    }

    /// A render-state blend mode (`0x9aad73`), as a beam row stores it.
    pub fn gx_blend(mut self, mode: u8) -> Self {
        self.spec.blend = EffectBlend::from_gx(mode);
        self
    }

    /// An explicit blend, for a lane whose authored data carries one.
    pub fn blend(mut self, blend: EffectBlend) -> Self {
        self.spec.blend = blend;
        self
    }

    /// An explicit fog policy; the default is [`EffectFog::Off`].
    pub fn fog(mut self, fog: EffectFog) -> Self {
        self.spec.fog = fog;
        self
    }

    /// The world point this batch sorts by.
    pub fn anchored(mut self, at: Vec3) -> Self {
        self.spec.anchor = at;
        self
    }

    /// The draw-order rung: sort bias and raster depth-bias constant (`crate::sky_order::Rung`).
    pub fn rung(mut self, sort: f32, raster: i32) -> Self {
        self.spec.bias = sort;
        self.spec.raster_bias = raster;
        self
    }

    /// Occluded by nothing; see [`EffectDrawSpec::no_depth_test`].
    pub fn over_everything(mut self) -> Self {
        self.spec.no_depth_test = true;
        self
    }

    /// The entity this draw belongs to, for the render world's per-item bookkeeping.
    pub fn owner(mut self, entity: Entity) -> Self {
        self.spec.main_entity = entity;
        self
    }

    /// Push vertices built elsewhere (the decal lanes project once and cache).
    pub fn vertices(&mut self, verts: &[EffectVertex]) {
        self.quads.verts.extend_from_slice(verts);
    }

    /// Push vertices from an iterator.
    pub fn extend(&mut self, verts: impl IntoIterator<Item = EffectVertex>) {
        self.quads.verts.extend(verts);
    }

    /// The vertex sink, for a producer that writes in place.
    pub fn verts_mut(&mut self) -> &mut Vec<EffectVertex> {
        &mut self.quads.verts
    }

    /// Close the batch as a triangle list.
    pub fn tris(self) {
        self.quads.commit_tris(self.start, self.spec);
    }

    /// Close it as quads.
    pub fn quads(self) {
        self.quads.commit_quads(self.start, self.spec);
    }
}
