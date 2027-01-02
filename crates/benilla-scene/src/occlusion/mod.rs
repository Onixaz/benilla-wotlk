//! The scene render's two CPU occlusion queries: the occluder volumes (`0x007cce00`) and the
//! occlusion buffer (`0x0078fc40`, its box overload `0x0078fdc0`).
//!
//! Both are built once per frame ahead of the scene cull (`0x0079a870` clears the buffer and its
//! mask at `0x0079a94b`-`0x0079a96d` and adds the world occluders at `0x0079a974`; the sort-table
//! cull `0x0079a790` builds the volumes at `0x0079a7a5` and fills the buffer per distance bucket
//! from its terrain chunks and occluder segments in `0x00793760`). The object cull of a bucket
//! precedes that bucket's fill (`0x79a806` before `0x79a836`), so the buffer keeps the heights
//! each bucket's cull reads. The volumes are the clip planes
//! `0x007cd4e0` builds from the 62 static polygons (`0x007cd850`), filtered by the map id and the
//! camera frustum. The buffer is a 384-column skyline: terrain strips (`0x007cfb10` ->
//! `0x0078f6a0`) and occluder segments (`0x007cc880` -> `0x0078f900`) raise its heights; a sphere's
//! column span is occluded when its projected height is at or below every column (`0x0078fc40`).

mod data;

pub use data::{VolumeDef, WorldOccluderDef};

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use bevy::camera::primitives::Frustum;
use bevy::camera::Projection;
use bevy::math::{Affine3A, Mat4};
use bevy::prelude::*;

use benilla_assets::coords::{bevy_to_wow, wow_to_bevy};
use benilla_movement::terrain::{chunk_origin, grid, Chunk};

use crate::scene_list::{bucket, SceneRooms, SortView};
use benilla_assets::WmoModel;
use benilla_world::schedule::{SceneModels, SceneQueries, WorldLive, WorldWork};
use benilla_world::terrain_stream::{AreaOrder, FacetMap, TileChunks};
use benilla_world::view::{ViewDistance, WorldCamera};
use benilla_world::wmo_portal::{SortPortalView, WmoPortalInstance};
use benilla_world::world_map::CurrentMap;

/// The buffer's column count: `0x180` (the clamp at `0x0078fd62`).
const COLUMNS: usize = 384;
/// The buffer's column centre: `0xc0`.
const CENTER: i32 = 192;
/// The buffer's columns per unit of projected x: `0xa3f7e8`.
const BUFFER_SCALE: f32 = 64.0;
/// The rounding offset before the integer conversion: `0xadf454`.
const ROUND: f32 = 0.5;
/// The height the frame clears the buffer to: `0xc9742400` at `0x0079a95b`.
const EMPTY: f32 = -1_000_000.0;
/// The height a holed strip writes over an unmarked column: `0xa3f858`.
const HOLE_EMPTY: f32 = -1_000_001.0;
/// The least radius the buffer query accepts squared away: `0x9ea27c`.
const MIN_RADIUS: f32 = 2.3841858e-07;
/// The steepest camera direction the buffer supports: `0xa3f85c` / `0xa02a34`.
const CAM_VEC_LIMIT: f32 = 0.9;
/// The nearest depth the buffer query tests without flag `0x8`: `0x9f22ec`.
const QUERY_MIN_DEPTH: f32 = 50.0;
/// The projection depth a strip skips under: `0xa3f854`.
const STRIP_MIN_Z: f32 = 0.027_777_778;
/// A box within this much outside a frustum plane still counts as kept: `0x9839e0`.
const FRUSTUM_EPS: f32 = 0.019_444_443;
/// The least portal view depth that clips a volume to the view: `0x007cd4e0`.
const VIEW_CLIP_MIN_DEPTH: f32 = 0.000_001;
/// The plane clip tolerance: `0x9e8cd0`.
const CLIP_EPS: f32 = 0.000_1;
/// The split delta a segment skips interpolating at: `0x9ea558`.
const SPLIT_EPS: f32 = 0.000_01;
/// The least horizontal direction length squared for a clip view: `0x9e8cd0`.
const HORIZONTAL_MIN_SQ: f32 = 0.000_1;
/// One bucket's width in yards: `0xa3e554`.
pub(crate) const BUCKET_YARDS: f32 = 33.333_332;
/// The occlusion depth band's near edge, outdoors (`0x0079ab0b` stores it into `0x00cd8780`).
const OCCLUSION_NEAR_DEPTH: f32 = -10000.0;
/// The chunk grid corner vertices `0x7c3e70` picks among by the facing-near index.
const CORNER_VERTICES: [usize; 4] = [0, 8, 136, 144];
/// The eight box-corner selectors the box query walks (`0xadf3f4`-`0xadf434`).
const BOX_X: [u8; 8] = [0, 1, 1, 0, 0, 1, 1, 0];
const BOX_Y: [u8; 8] = [0, 0, 1, 1, 0, 0, 1, 1];
const BOX_Z: [u8; 8] = [0, 0, 0, 0, 1, 1, 1, 1];

/// Rounds as the x87 `fistp` does under the default control word: nearest, ties to even.
fn fint(x: f32) -> i32 {
    x.round_ties_even() as i32
}

fn wow(p: benilla_movement::math::Vec3) -> Vec3 {
    Vec3::new(p.x, p.y, p.z)
}

/// The reference's 4×4 matrix (row-major, input row by output column) with its vector multiply
/// (`0x004c21b0`), matrix product (`0x004c1f00`), translation (`0x004c1b30`) and look-at
/// (`0x006bfe60`).
#[derive(Clone, Copy, Debug)]
struct ClipMatrix {
    m: [[f32; 4]; 4],
}

impl Default for ClipMatrix {
    fn default() -> Self {
        Self::identity()
    }
}

impl ClipMatrix {
    fn identity() -> Self {
        Self {
            m: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }
    }

    /// A 3-vector against a 4×4 matrix (`0x004c21b0`): the three projected components, with the
    /// translation row included.
    fn transform(&self, v: Vec3) -> Vec3 {
        let m = &self.m;
        Vec3::new(
            m[0][0] * v.x + m[1][0] * v.y + m[2][0] * v.z + m[3][0],
            m[0][1] * v.x + m[1][1] * v.y + m[2][1] * v.z + m[3][1],
            m[0][2] * v.x + m[1][2] * v.y + m[2][2] * v.z + m[3][2],
        )
    }

    /// The matrix product (`0x004c1f00`), term order kept as the reference sums it.
    fn mul(l: &ClipMatrix, r: &ClipMatrix) -> ClipMatrix {
        let (l, r) = (&l.m, &r.m);
        let mut o = Self::identity();
        o.m[0][0] = r[2][0] * l[0][2] + l[0][1] * r[1][0] + l[0][3] * r[3][0] + l[0][0] * r[0][0];
        o.m[0][1] = r[2][1] * l[0][2] + l[0][1] * r[1][1] + r[0][1] * l[0][0] + r[3][1] * l[0][3];
        o.m[0][2] = l[0][1] * r[1][2] + l[0][3] * r[3][2] + r[0][2] * l[0][0] + l[0][2] * r[2][2];
        o.m[0][3] = r[2][3] * l[0][2] + r[0][3] * l[0][0] + l[0][1] * r[1][3] + r[3][3] * l[0][3];
        o.m[1][0] = l[1][1] * r[1][0] + r[2][0] * l[1][2] + l[1][3] * r[3][0] + l[1][0] * r[0][0];
        o.m[1][1] = l[1][1] * r[1][1] + r[2][1] * l[1][2] + r[3][1] * l[1][3] + l[1][0] * r[0][1];
        o.m[1][2] = r[3][2] * l[1][3] + l[1][2] * r[2][2] + l[1][1] * r[1][2] + l[1][0] * r[0][2];
        o.m[1][3] = l[1][1] * r[1][3] + r[3][3] * l[1][3] + r[2][3] * l[1][2] + l[1][0] * r[0][3];
        o.m[2][0] = l[2][1] * r[1][0] + r[2][0] * l[2][2] + l[2][3] * r[3][0] + l[2][0] * r[0][0];
        o.m[2][1] = l[2][1] * r[1][1] + r[3][1] * l[2][3] + r[2][1] * l[2][2] + l[2][0] * r[0][1];
        o.m[2][2] = l[2][3] * r[3][2] + l[2][2] * r[2][2] + l[2][1] * r[1][2] + l[2][0] * r[0][2];
        o.m[2][3] = l[2][1] * r[1][3] + r[3][3] * l[2][3] + r[2][3] * l[2][2] + l[2][0] * r[0][3];
        o.m[3][0] = l[3][1] * r[1][0] + r[2][0] * l[3][2] + l[3][3] * r[3][0] + l[3][0] * r[0][0];
        o.m[3][1] = l[3][1] * r[1][1] + r[3][1] * l[3][3] + r[2][1] * l[3][2] + l[3][0] * r[0][1];
        o.m[3][2] = l[3][3] * r[3][2] + l[3][2] * r[2][2] + l[3][1] * r[1][2] + l[3][0] * r[0][2];
        o.m[3][3] = l[3][1] * r[1][3] + r[3][3] * l[3][3] + r[2][3] * l[3][2] + l[3][0] * r[0][3];
        o
    }

    /// Translation (`0x004c1b30`): the translation row picks up the move in matrix space.
    fn translate(&mut self, move_: Vec3) {
        for j in 0..3 {
            self.m[3][j] +=
                self.m[2][j] * move_.z + self.m[1][j] * move_.y + self.m[0][j] * move_.x;
        }
    }

    /// The projection matrix `0x006bf370` builds for a perspective camera; the identity on an
    /// invalid parameter, as its early returns leave it.
    fn projection(fov_y: f32, aspect: f32, near: f32, far: f32) -> ClipMatrix {
        let mut dst = ClipMatrix::identity();
        use std::cmp::Ordering;
        let valid = matches!(fov_y.partial_cmp(&0.0), Some(Ordering::Greater))
            && matches!(
                fov_y.partial_cmp(&std::f32::consts::PI),
                Some(Ordering::Less)
            )
            && matches!(aspect.partial_cmp(&0.0), Some(Ordering::Greater))
            && matches!(near.partial_cmp(&far), Some(Ordering::Less));
        if !valid {
            return dst;
        }
        let half_height = (fov_y * 0.5).tan() * near;
        let half_width = half_height * aspect;
        dst.m[0][0] = near / half_width;
        dst.m[1][1] = near / half_height;
        dst.m[2][2] = (near + far) / (far - near);
        dst.m[3][2] = near * (far * -2.0) / (far - near);
        dst.m[2][3] = 1.0;
        dst.m[3][3] = 0.0;
        dst
    }

    /// The look-at view matrix `0x006bfe60` builds.
    fn look_at(eye: Vec3, center: Vec3, up: Vec3) -> ClipMatrix {
        let mut dst = ClipMatrix::identity();
        let zv = center - eye;
        if zv.length_squared() < 0.01 || up.length_squared() < 0.01 {
            return dst;
        }
        let zv = zv / zv.length();
        let xv = zv.cross(up);
        let xv = xv / xv.length();
        let yv = xv.cross(zv);
        let yv = yv / yv.length();
        dst.m[0][0] = xv.x;
        dst.m[0][1] = yv.x;
        dst.m[0][2] = zv.x;
        dst.m[1][0] = xv.y;
        dst.m[1][1] = yv.y;
        dst.m[1][2] = zv.y;
        dst.m[2][0] = xv.z;
        dst.m[2][1] = yv.z;
        dst.m[2][2] = zv.z;
        dst.translate(-eye);
        dst
    }
}

/// The three axes the look-at build `0x006bfe60` derives; identity on a degenerate direction, as
/// its early return leaves the identity matrix.
fn view_axes(forward: Vec3, up: Vec3) -> (Vec3, Vec3, Vec3) {
    if forward.length_squared() < 0.01 || up.length_squared() < 0.01 {
        return (Vec3::X, Vec3::Y, Vec3::Z);
    }
    let zv = forward / forward.length();
    let xv = zv.cross(up);
    let xv = xv / xv.length();
    let yv = xv.cross(zv);
    let yv = yv / yv.length();
    (xv, yv, zv)
}

/// A plane `n · p + d` in WoW axes.
#[derive(Clone, Copy, Debug, Default)]
struct Plane {
    n: Vec3,
    d: f32,
}

impl Plane {
    /// A plane through three points (`0x007912c0`): the unit normal of `(p1 - p0) x (p2 - p0)`,
    /// through `p0`.
    fn from3_pos(p0: Vec3, p1: Vec3, p2: Vec3) -> Plane {
        let ex = p2.x - p0.x;
        let ey = p2.y - p0.y;
        let ez = p2.z - p0.z;
        let fx = p1.x - p0.x;
        let fy = p1.y - p0.y;
        let fz = p1.z - p0.z;
        let nx = fy * ez - fz * ey;
        let ny = fz * ex - ez * fx;
        let nz = ey * fx - ex * fy;
        let scale = 1.0 / (nz * nz + ny * ny + nx * nx).sqrt();
        let n = Vec3::new(nx * scale, ny * scale, nz * scale);
        Plane {
            n,
            d: -(n.z * p0.z + n.x * p0.x + n.y * p0.y),
        }
    }
}

/// The camera's frustum (`0x00984240`, `0x00983e70`), six planes from its eight world corners.
#[derive(Clone, Copy, Debug)]
struct ClipFrustum {
    planes: [Plane; 6],
}

impl ClipFrustum {
    fn from_corners(c: &[Vec3; 8]) -> Self {
        let mut planes = [Plane::default(); 6];
        planes[0] = Plane::from3_pos(c[1], c[5], c[6]);
        planes[1] = Plane::from3_pos(c[0], c[7], c[4]);
        planes[2] = Plane::from3_pos(c[0], c[4], c[5]);
        planes[3] = Plane::from3_pos(c[3], c[6], c[7]);
        planes[4] = Plane::from3_pos(c[5], c[4], c[6]);
        let n = -planes[4].n;
        let p = c[2];
        planes[5] = Plane {
            n,
            d: -(n.z * p.z + n.y * p.y + n.x * p.x),
        };
        Self { planes }
    }

    /// The box frustum test (`0x009839e0`): true when the box lies outside, its support point
    /// below `-0.019444443` on a plane.
    fn culls_box(&self, lo: Vec3, hi: Vec3) -> bool {
        for p in &self.planes {
            let x = if p.n.x.is_sign_negative() { lo.x } else { hi.x };
            let y = if p.n.y.is_sign_negative() { lo.y } else { hi.y };
            let z = if p.n.z.is_sign_negative() { lo.z } else { hi.z };
            if z * p.n.z + y * p.n.y + x * p.n.x + p.d < -FRUSTUM_EPS {
                return true;
            }
        }
        false
    }
}

/// The frustum corners' chunk-coordinate rect (`0x79598d`-`0x795a42`).
#[derive(Clone, Copy, Debug)]
struct ChunkRect {
    min_x: i32,
    max_x: i32,
    min_y: i32,
    max_y: i32,
}

/// One frame's camera as the occlusion queries read it: eye and facing, the horizontal clip-buffer
/// view (`0xadf460`) and projection (`0xadf628`) matrices, the world frustum corners
/// (`0xcdb108`) and frustum.
pub struct OcclusionFrame {
    eye: Vec3,
    cam_vec: Vec3,
    dir_xy: Vec3,
    cam_plane_d: f32,
    cam_plane_xy_w: f32,
    proj: ClipMatrix,
    clip_matrix: ClipMatrix,
    frustum: ClipFrustum,
    /// The sort-table cull's frustum (`0x79a7d6` narrows the camera frustum to the portal-view
    /// rect indoors), and the Bevy-axis camera inputs its box test reads (`0x799df5`, `0x799e60`).
    sort_frustum: Frustum,
    clip_from_world: Mat4,
    eye_world: Vec3,
    forward_world: Vec3,
    chunk_rect: ChunkRect,
    map_id: u32,
    farclip: f32,
    portal_view_depth: f32,
    near_depth: f32,
}

impl OcclusionFrame {
    /// The frame of the world camera at `camera` through `projection` with `farclip`, on `map_id`.
    /// `None` outside a perspective projection or with parameters the projection rejects.
    pub fn new(
        camera: &GlobalTransform,
        projection: &Projection,
        farclip: f32,
        map_id: u32,
    ) -> Option<Self> {
        let Projection::Perspective(p) = projection else {
            return None;
        };
        let proj = ClipMatrix::projection(p.fov, p.aspect_ratio, p.near, farclip);
        use std::cmp::Ordering;
        let valid = matches!(p.fov.partial_cmp(&0.0), Some(Ordering::Greater))
            && matches!(
                p.fov.partial_cmp(&std::f32::consts::PI),
                Some(Ordering::Less)
            )
            && matches!(p.aspect_ratio.partial_cmp(&0.0), Some(Ordering::Greater))
            && matches!(p.near.partial_cmp(&farclip), Some(Ordering::Less));
        if !valid {
            return None;
        }
        let fwd_b: Vec3 = *camera.forward();
        let cam_vec = Vec3::from(bevy_to_wow(fwd_b)).normalize_or_zero();
        let eye = Vec3::from(bevy_to_wow(camera.translation()));
        let up_b: Vec3 = *camera.up();
        let up = Vec3::from(bevy_to_wow(up_b));
        let horizontal = Vec3::new(cam_vec.x, cam_vec.y, 0.0);
        let len_sq = horizontal.y * horizontal.y + horizontal.x * horizontal.x;
        let horizontal_dir = len_sq > HORIZONTAL_MIN_SQ;
        let dir_xy = if horizontal_dir {
            let inv = 1.0 / len_sq.sqrt();
            Vec3::new(horizontal.x * inv, horizontal.y * inv, 0.0)
        } else {
            horizontal
        };
        let cam_plane_d = -(eye.x * cam_vec.x + eye.y * cam_vec.y + cam_vec.z * eye.z);
        let cam_plane_xy_w = -(dir_xy.x * eye.x + dir_xy.y * eye.y + dir_xy.z * eye.z);
        // The scene update (`0x795400`) builds the clip buffer's own horizontal look-at.
        let clip_matrix = if horizontal_dir {
            let mut look = ClipMatrix::look_at(Vec3::ZERO, dir_xy, Vec3::Z);
            look.translate(-eye);
            ClipMatrix::mul(&look, &proj)
        } else {
            ClipMatrix::identity()
        };
        // The world corners `0x006bf6d0` derives from the camera's view and the projection.
        let (xv, yv, zv) = view_axes(cam_vec, up);
        let near_w = -proj.m[3][2] / (proj.m[2][2] + 1.0);
        let far_w = -proj.m[3][2] / (proj.m[2][2] - 1.0);
        let a0 = proj.m[0][0];
        let b1 = proj.m[1][1];
        let signs = [(-1.0f32, -1.0f32), (-1.0, 1.0), (1.0, 1.0), (1.0, -1.0)];
        let mut corners = [Vec3::ZERO; 8];
        for (w, base) in [(near_w, 0usize), (far_w, 4usize)] {
            for (j, &(sx, sy)) in signs.iter().enumerate() {
                corners[base + j] = eye + xv * (sx * w / a0) + yv * (sy * w / b1) + zv * w;
            }
        }
        let (mut bx0, mut by0) = (f32::MAX, f32::MAX);
        let (mut bx1, mut by1) = (-f32::MAX, -f32::MAX);
        for c in &corners {
            if bx0 > c.x {
                bx0 = c.x;
            }
            if by0 > c.y {
                by0 = c.y;
            }
            if bx1 < c.x {
                bx1 = c.x;
            }
            if by1 < c.y {
                by1 = c.y;
            }
        }
        let coord = |v: f32| {
            let t = -(v - benilla_movement::terrain::MAP_ORIGIN) * 0.03;
            (t - 0.5).round_ties_even() as i32
        };
        let chunk_rect = ChunkRect {
            min_x: coord(by1),
            max_x: coord(by0),
            min_y: coord(bx1),
            max_y: coord(bx0),
        };
        let clip_from_world = projection.get_clip_from_view() * camera.to_matrix().inverse();
        Some(Self {
            eye,
            cam_vec,
            dir_xy,
            cam_plane_d,
            cam_plane_xy_w,
            proj,
            clip_matrix,
            frustum: ClipFrustum::from_corners(&corners),
            sort_frustum: Frustum::from_clip_from_world(&clip_from_world),
            clip_from_world,
            eye_world: camera.translation(),
            forward_world: camera.forward().into(),
            chunk_rect,
            map_id,
            farclip,
            portal_view_depth: 0.0,
            near_depth: OCCLUSION_NEAR_DEPTH,
        })
    }

    /// The camera eye in WoW axes.
    pub fn eye(&self) -> Vec3 {
        self.eye
    }

    /// Applies the sort-table cull's portal view (`0x0079a979`): the view depth the volume add
    /// clips at (`0x007cd55f`, `0x00adf59c`) and the near bound the terrain fill's first loop tests
    /// (`0x0079aa44`-`0x0079aa50` into `0x00cd8780`, or `-10000` outdoors at `0x0079ab0b`).
    pub fn set_sort_portal(&mut self, sort: &SortPortalView) {
        self.portal_view_depth = sort.view_depth;
        self.near_depth = if sort.inside && sort.view_depth >= 0.0 {
            sort.view_depth + BUCKET_YARDS
        } else {
            OCCLUSION_NEAR_DEPTH
        };
        // The sort-table cull's frustum: the camera frustum, narrowed indoors to the merged
        // portal-view rect as `SceneCull::of_camera_with_sort` builds it (`0x790af0`).
        self.sort_frustum = Frustum::from_clip_from_world(&self.clip_from_world);
        if let Some(narrowed) =
            crate::exterior_cull::narrowed_to_portal(&self.clip_from_world, sort)
        {
            self.sort_frustum = narrowed;
        }
    }

    /// Whether the sort-table cull's frustum keeps a WoW-axis box (`0x9839e0` at `0x799df5` and
    /// `0x799e60`): the camera frustum, narrowed to the portal-view rect indoors (`0x79a7d6`).
    fn sort_keeps_box(&self, lo: Vec3, hi: Vec3) -> bool {
        crate::scene_list::keeps_wow_box(
            &self.sort_frustum,
            self.eye_world,
            self.forward_world,
            self.farclip,
            lo,
            hi,
        )
    }

    /// Whether the chunk's 4x4 block overlaps the frustum corners' chunk rect (`0x7d6ccc` ->
    /// `0x7d6690`).
    fn block_in_frustum_rect(&self, chunk_x: u32, chunk_y: u32) -> bool {
        let r = self.chunk_rect;
        let (min_x, min_y) = ((chunk_x & !3) as i32, (chunk_y & !3) as i32);
        min_x <= r.max_x && min_y <= r.max_y && min_x + 3 >= r.min_x && min_y + 3 >= r.min_y
    }

    /// Whether any 4x4 block of the 16x16 tile at `(base_x, base_y)` can overlap the frustum
    /// corners' chunk rect (`0x7d6ccc` -> `0x7d6690`).
    fn tile_in_frustum_rect(&self, base_x: u32, base_y: u32) -> bool {
        let r = self.chunk_rect;
        let (lo_x, lo_y) = (base_x as i32, base_y as i32);
        lo_x <= r.max_x && lo_y <= r.max_y && lo_x + 15 >= r.min_x && lo_y + 15 >= r.min_y
    }

    /// The facing-near corner index (`0x795a5c`-`0x795a9e`): 2 when the camera faces +x, plus 1
    /// when it faces +y.
    fn near_corner_index(&self) -> u8 {
        let mut i = 0;
        if self.cam_vec.x > 0.0 {
            i = 2;
        }
        if self.cam_vec.y > 0.0 {
            i += 1;
        }
        i
    }

    /// The facing-far (opposite) corner index (`0x795a9e`-`0x795ac8`, `0x00cd8f3c`): 2 when the
    /// camera faces −x, plus 1 when it faces −y; the hole-free chunk fill bucket (`0x799eff`).
    fn far_corner_index(&self) -> u8 {
        let mut i = 0;
        if self.cam_vec.x < 0.0 {
            i = 2;
        }
        if self.cam_vec.y < 0.0 {
            i += 1;
        }
        i
    }

    /// The distance bucket of a chunk corner vertex `vertex` offset from `origin`, at height `z`:
    /// the horizontal facing plane `0x795400` builds (`0xcd8f90`, its z component 0 at `0x795616`)
    /// and `0x792d80` / `0x792df0` bucket the chunk and its liquids with (`0x7c3f1a`, `0x7c5c28`).
    fn corner_bucket(&self, origin: Vec3, vertex: usize, z: f32) -> Option<u8> {
        let (dx, dy) = grid(vertex);
        let point = Vec3::new(origin.x + dx, origin.y + dy, z);
        let distance = point.y * self.dir_xy.y
            + point.z * self.dir_xy.z
            + point.x * self.dir_xy.x
            + self.cam_plane_xy_w;
        bucket(distance)
    }

    /// The nearest corner of a WoW box to the camera plane (`0x00790650`).
    fn nearest_corner(&self, lo: Vec3, hi: Vec3) -> Vec3 {
        Vec3::new(
            if self.cam_vec.x >= 0.0 { lo.x } else { hi.x },
            if self.cam_vec.y >= 0.0 { lo.y } else { hi.y },
            if self.cam_vec.z >= 0.0 { lo.z } else { hi.z },
        )
    }
}

struct ClipVolume {
    plane_start: u32,
    plane_count: u32,
}

/// The occlusion volume list (planes at `0x00d2dcd8`, volumes at `0x00d2dce8`).
#[derive(Default)]
pub struct OcclusionVolumes {
    planes: Vec<Plane>,
    volumes: Vec<ClipVolume>,
}

impl OcclusionVolumes {
    /// Empties both lists, as `0x007cd910` and `0x007cd850`'s head do.
    pub fn clear(&mut self) {
        self.planes.clear();
        self.volumes.clear();
    }

    /// The volume count (`0x00d2dcec`).
    pub fn len(&self) -> usize {
        self.volumes.len()
    }

    /// Whether the list is empty.
    pub fn is_empty(&self) -> bool {
        self.volumes.is_empty()
    }

    /// The plane count (`0x00d2dce4`).
    pub fn plane_count(&self) -> usize {
        self.planes.len()
    }

    /// The volume-list build (`0x007cd850`) from the static table (`0x00af0040`) with its
    /// flagged-only filter off: clears both lists, builds a frustum from the frame's corners, and
    /// adds each matching map's volume whose bounds it keeps.
    pub fn build(&mut self, frame: &OcclusionFrame) {
        self.build_from(frame, &data::VOLUMES);
    }

    /// The volume-list build (`0x007cd850`) over an explicit table of volume definitions.
    pub fn build_from(&mut self, frame: &OcclusionFrame, volumes: &[VolumeDef]) {
        self.clear();
        for def in volumes {
            if def.map_id != frame.map_id {
                continue;
            }
            let (lo, hi) = bounds_of(def.verts);
            if frame.frustum.culls_box(lo, hi) {
                continue;
            }
            self.add_volume(
                frame.eye,
                def.verts,
                def.flags & 1 == 0,
                frame.cam_vec,
                frame.portal_view_depth,
            );
        }
    }

    /// The volume add (`0x007cd4e0`): the planes of the pyramid from `eye` through the polygon's
    /// edges, a cap across its first three vertices, and the signed orientation that keeps the
    /// side away from the eye inside.
    pub fn add_volume(
        &mut self,
        eye: Vec3,
        verts: &[[f32; 3]],
        clip_to_view: bool,
        cam_vec: Vec3,
        portal_view_depth: f32,
    ) {
        let count = verts.len();
        let mut point_buf = [Vec3::ZERO; 16];
        let mut large_points = Vec::new();
        let points: &[Vec3] = if count <= point_buf.len() {
            for (dst, v) in point_buf.iter_mut().zip(verts) {
                *dst = Vec3::new(v[0], v[1], v[2]);
            }
            &point_buf[..count]
        } else {
            large_points.extend(verts.iter().map(|v| Vec3::new(v[0], v[1], v[2])));
            &large_points
        };
        let plane_start = self.planes.len() as u32;
        let mut plane_count = 0u32;
        if clip_to_view && portal_view_depth > VIEW_CLIP_MIN_DEPTH {
            let depth = portal_view_depth;
            let d = -((depth * cam_vec.z + eye.z) * cam_vec.z
                + cam_vec.y * (cam_vec.y * depth + eye.y)
                + cam_vec.x * (cam_vec.x * depth + eye.x));
            let mut out_buf = [Vec3::ZERO; 32];
            let mut large_out = Vec::new();
            let out: &mut [Vec3] = if count <= 16 {
                &mut out_buf[..]
            } else {
                large_out.resize(2 * count, Vec3::ZERO);
                &mut large_out[..]
            };
            let clipped = clip_to_plane(points, cam_vec, d, CLIP_EPS, true, out);
            if clipped <= 2 {
                return;
            }
            for i in 0..clipped {
                let a = out[i];
                let b = out[(i + 1) % clipped];
                let to_eye = eye - a;
                let edge = b - a;
                let mut n = Vec3::new(
                    edge.y * to_eye.z - edge.z * to_eye.y,
                    edge.z * to_eye.x - edge.x * to_eye.z,
                    edge.x * to_eye.y - to_eye.x * edge.y,
                );
                let len_sq = n.y * n.y + n.z * n.z + n.x * n.x;
                if len_sq > CLIP_EPS {
                    let inv = 1.0 / len_sq.sqrt();
                    n = Vec3::new(n.x * inv, n.y * inv, n.z * inv);
                    let pd = -(n.y * a.y + n.z * a.z + n.x * a.x);
                    self.planes.push(Plane { n, d: pd });
                    plane_count += 1;
                }
            }
        } else {
            if count == 0 {
                return;
            }
            for i in 0..count {
                let p = Plane::from3_pos(points[i], points[(i + 1) % count], eye);
                self.planes.push(p);
                plane_count += 1;
            }
        }
        if plane_count == 0 {
            return;
        }
        let cap = Plane::from3_pos(points[0], points[1], points[2]);
        self.planes.push(cap);
        plane_count += 1;
        if cap.n.z * eye.z + cap.n.y * eye.y + eye.x * cap.n.x + cap.d < 0.0 {
            let start = plane_start as usize;
            for p in &mut self.planes[start..start + plane_count as usize] {
                p.d = -p.d;
                p.n = -p.n;
            }
        }
        self.volumes.push(ClipVolume {
            plane_start,
            plane_count,
        });
    }

    /// The volume query on a sphere (`0x007cce00`): true when a volume's every plane keeps the
    /// sphere on its inner side (`n · c + d + r <= 0`); an empty list occludes nothing.
    pub fn query(&self, center: Vec3, radius: f32) -> bool {
        if self.volumes.is_empty() {
            return false;
        }
        for v in &self.volumes {
            let planes =
                &self.planes[v.plane_start as usize..(v.plane_start + v.plane_count) as usize];
            let mut j = 0;
            while j < planes.len() {
                let p = &planes[j];
                let value = p.n.z * center.z + p.n.y * center.y + p.n.x * center.x + p.d;
                if value + radius > 0.0 {
                    break;
                }
                j += 1;
            }
            if j == planes.len() {
                return true;
            }
        }
        false
    }

    /// The volume query on a polygon in WoW axes (`0x007ccfa0`): true when a volume's every plane
    /// keeps every vertex on its inner side (`n · p + d <= 0`); an empty list occludes nothing.
    pub fn query_polygon(&self, verts: &[Vec3]) -> bool {
        self.volumes.iter().any(|v| {
            let planes =
                &self.planes[v.plane_start as usize..(v.plane_start + v.plane_count) as usize];
            planes
                .iter()
                .all(|p| verts.iter().all(|&at| p.n.dot(at) + p.d <= 0.0))
        })
    }
}

/// Vertex bounds alone; `0x7ccd20` min/maxes from the zero boxes at `0x00af0048`, keeping the origin (12340 bug, `docs/deviations/bugs.md`).
fn bounds_of(verts: &[[f32; 3]]) -> (Vec3, Vec3) {
    let mut lo = Vec3::splat(f32::MAX);
    let mut hi = Vec3::splat(-f32::MAX);
    for v in verts {
        let p = Vec3::new(v[0], v[1], v[2]);
        if lo.x > p.x {
            lo.x = p.x;
        }
        if lo.y > p.y {
            lo.y = p.y;
        }
        if lo.z > p.z {
            lo.z = p.z;
        }
        if hi.x < p.x {
            hi.x = p.x;
        }
        if hi.y < p.y {
            hi.y = p.y;
        }
        if hi.z < p.z {
            hi.z = p.z;
        }
    }
    (lo, hi)
}

/// Polygon clipping to a plane (`0x007f9650`): keeps sides 1 (dist > eps) and 0, clips edges to
/// side 2.
fn clip_to_plane(
    verts: &[Vec3],
    plane_n: Vec3,
    plane_d: f32,
    eps: f32,
    keep_coplanar: bool,
    out: &mut [Vec3],
) -> usize {
    let count = verts.len();
    let mut dist_buf = [0f32; 17];
    let mut side_buf = [0u8; 17];
    let mut dist_vec = Vec::new();
    let mut side_vec = Vec::new();
    let (dist, side): (&mut [f32], &mut [u8]) = if count <= 16 {
        (&mut dist_buf[..], &mut side_buf[..])
    } else {
        dist_vec.resize(count + 1, 0.0);
        side_vec.resize(count + 1, 0);
        (&mut dist_vec[..], &mut side_vec[..])
    };
    let mut side_count = [0u32; 3];
    for i in 0..count {
        let p = verts[i];
        let d = p.z * plane_n.z + p.x * plane_n.x + p.y * plane_n.y + plane_d;
        dist[i] = d;
        side[i] = if d > eps {
            1
        } else if -eps <= d {
            0
        } else {
            2
        };
        side_count[side[i] as usize] += 1;
    }
    dist[count] = dist[0];
    side[count] = side[0];
    if side_count[1] == 0 {
        if side_count[2] != 0 {
            return 0;
        } else if keep_coplanar {
            out[..count].copy_from_slice(verts);
            return count;
        }
        return 0;
    }
    if side_count[2] == 0 {
        out[..count].copy_from_slice(verts);
        return count;
    }
    let mut out_count = 0usize;
    for i in 0..count {
        let s = side[i];
        if s == 0 {
            out[out_count] = verts[i];
            out_count += 1;
            continue;
        }
        if s == 1 {
            out[out_count] = verts[i];
            out_count += 1;
        }
        let next = side[i + 1];
        if next == 0 || next == s {
            continue;
        }
        let t = dist[i] / (dist[i] - dist[i + 1]);
        let a = verts[i];
        let b = verts[(i + 1) % count];
        out[out_count] = Vec3::new(
            (b.x - a.x) * t + a.x,
            (b.y - a.y) * t + a.y,
            t * (b.z - a.z) + a.z,
        );
        out_count += 1;
    }
    out_count
}

/// What the frame's buffer build did, for the trace line.
#[derive(Default, Clone, Copy, Debug)]
struct BufferStats {
    chunks_walked: u32,
    chunk_clips: u32,
    occluder_clips: u32,
}

/// One map chunk the frame's chunk cull put in the render-chunk list (`0x799e80`-`0x799ee2`):
/// its chunk box, stored terrain box and sphere and both buffer queries kept it, and it has holes
/// left (`holes != 0xffff`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderChunk {
    pub chunk_x: u32,
    pub chunk_y: u32,
}

/// The per-chunk terrain box and sphere the chunk cull (`0x799d40`) and the fill (`0x793760`)
/// read from the facet map's stored values (`0x7c5220`).
struct StoredChunk {
    box_: (Vec3, Vec3),
    center: Vec3,
    radius: f32,
}

/// One resident chunk queued in a distance bucket.
#[derive(Clone, Copy)]
struct BufferedChunk {
    chunk_x: u32,
    chunk_y: u32,
    dist_to_camera: f32,
    /// A hole-free chunk's occlusion fill bucket: its opposite corner's facing-plane distance
    /// (`0x799eff`-`0x799f5e`), `None` when 64 or more (not linked, `0x799f4c`).
    free_fill: Option<u8>,
}

/// The occlusion buffer (heights at `0xcd8938`, mask at `0xcd87b8`) and the matrices its
/// projection reads (`0xadf460`, `0xadf628`).
pub struct OcclusionBuffer {
    heights: [f32; COLUMNS],
    /// The per-state height snapshots, materialized on the first query that reads the state: a
    /// state holds the heights after the fills of buckets below its first bucket (`0x79a806`
    /// culls a bucket's drawables before `0x79a836` fills it); buckets with no fill between them
    /// share a state.
    snapshots: Vec<OnceLock<[f32; COLUMNS]>>,
    /// Each distance bucket's state index into `snapshots`: buckets with no fill between them
    /// share the previous state.
    bucket_snapshot: [u8; 64],
    /// Each state's first bucket (`bucket_snapshot[b] == k` for buckets from here on).
    state_first_bucket: [u8; 64],
    /// How many states this frame's fills made.
    state_count: u8,
    /// Every column change a fill made, `(column, height)` in fill order.
    changes: Vec<(u16, f32)>,
    /// Where bucket `b`'s fill changes start in `changes` (`b = 64`: the end).
    bucket_change_start: [u32; 65],
    mask: [u8; COLUMNS],
    clip_matrix: ClipMatrix,
    proj_matrix: ClipMatrix,
    cam_vec: Vec3,
    culling: bool,
    strip: [Vec3; 9],
    bucket_w: [f32; 64],
    chunk_buckets: [Vec<BufferedChunk>; 64],
    /// Hole-free chunks scheduled to fill at their opposite corner's bucket (`0x799f54`).
    free_fills: [Vec<BufferedChunk>; 64],
    /// Holed chunks kept in the bucket being culled, filled in that bucket's own update.
    holed_kept: Vec<BufferedChunk>,
    occluder_buckets: [Vec<(Vec3, Vec3)>; 64],
    /// Each chunk the cull kept past its first three tests, with the bucket it was culled in
    /// (`bit` value bucket + 1), indexed by `chunk_y * 1024 + chunk_x`; `0` when not kept.
    kept_chunks: Vec<u16>,
    /// The `kept_chunks` entries set this frame, to clear without a whole-array fill.
    touched_kept: Vec<u32>,
    /// Each chunk the gather walk placed in a bucket this frame, bucket + 1, indexed by
    /// `chunk_y * 1024 + chunk_x`; `0` when not gathered (`0x7c3e70` -> `0x792d80`).
    gathered_chunks: Vec<u8>,
    /// The `gathered_chunks` entries set this frame, to clear without a whole-array fill.
    touched_gathered: Vec<u32>,
    /// Each chunk whose ADT liquid layers `0x7c5b20` bucketed this frame (`0x792df0`), bucket + 1,
    /// indexed by `chunk_y * 1024 + chunk_x`; `0` when not bucketed.
    liquid_chunks: Vec<u8>,
    /// The `liquid_chunks` entries set this frame, to clear without a whole-array fill.
    touched_liquid: Vec<u32>,
    /// The chunks linked into this frame's render-chunk list (`0x799ee2`).
    render_chunks: Vec<RenderChunk>,
    stats: BufferStats,
}

impl Default for OcclusionBuffer {
    fn default() -> Self {
        Self {
            heights: [EMPTY; COLUMNS],
            snapshots: (0..64).map(|_| OnceLock::new()).collect(),
            bucket_snapshot: [0; 64],
            state_first_bucket: [0; 64],
            state_count: 1,
            changes: Vec::new(),
            bucket_change_start: [0; 65],
            mask: [0; COLUMNS],
            clip_matrix: ClipMatrix::identity(),
            proj_matrix: ClipMatrix::identity(),
            cam_vec: Vec3::ZERO,
            culling: true,
            strip: [Vec3::ZERO; 9],
            bucket_w: [0.0; 64],
            chunk_buckets: std::array::from_fn(|_| Vec::new()),
            free_fills: std::array::from_fn(|_| Vec::new()),
            holed_kept: Vec::new(),
            occluder_buckets: std::array::from_fn(|_| Vec::new()),
            kept_chunks: Vec::new(),
            touched_kept: Vec::new(),
            gathered_chunks: Vec::new(),
            touched_gathered: Vec::new(),
            liquid_chunks: Vec::new(),
            touched_liquid: Vec::new(),
            render_chunks: Vec::new(),
            stats: BufferStats::default(),
        }
    }
}

/// The base chunk index `(x, y)` of the tile's 4x4 block `block` (`0..16`) in the area walk's
/// quadtree order (`0x7b4df0`).
fn chunk_block_base(block: u32) -> (u32, u32) {
    fn inv(q: u32) -> (u32, u32) {
        match q {
            0 => (0, 0),
            1 => (0, 1),
            2 => (1, 1),
            _ => (1, 0),
        }
    }
    let (y0, x0) = inv(block / 4);
    let (y1, x1) = inv(block % 4);
    ((x0 << 3) | (x1 << 2), (y0 << 3) | (y1 << 2))
}

/// The chunk's stored terrain box (`+0x8c`) and sphere (`+0x3c`/`+0x48`), built with the chunk
/// (`0x7c5220`) from its tile; the box is before any listed doodad raises `+0x4c`.
fn stored_chunk(tile: &TileChunks, chunk_x: u32, chunk_y: u32) -> Option<StoredChunk> {
    let terrain = tile.terrain(chunk_x, chunk_y)?;
    Some(StoredChunk {
        box_: (wow(terrain.bounds.min), wow(terrain.bounds.max)),
        center: wow(terrain.center),
        radius: terrain.radius,
    })
}

fn occluder_bounds(def: &WorldOccluderDef) -> (Vec3, Vec3) {
    let mut lo = Vec3::splat(f32::MAX);
    let mut hi = Vec3::splat(-f32::MAX);
    for v in def.verts {
        let p = Vec3::new(v[0], v[1], v[2]);
        if lo.x > p.x {
            lo.x = p.x;
        }
        if lo.y > p.y {
            lo.y = p.y;
        }
        if hi.x < p.x {
            hi.x = p.x;
        }
        if hi.y < p.y {
            hi.y = p.y;
        }
        if hi.z < p.z {
            hi.z = p.z;
        }
        let bottom = p.z + def.depth;
        if bottom < lo.z {
            lo.z = bottom;
        }
    }
    (lo, hi)
}

impl OcclusionBuffer {
    /// Clears the buffer and its mask and resets the bucket scratch and the chunk cull's verdicts.
    fn reset(&mut self) {
        self.heights.fill(EMPTY);
        for slot in &mut self.snapshots {
            slot.take();
        }
        self.bucket_snapshot = [0; 64];
        self.state_first_bucket = [0; 64];
        self.state_count = 1;
        self.changes.clear();
        self.bucket_change_start = [0; 65];
        self.mask.fill(0);
        self.clip_matrix = ClipMatrix::identity();
        self.proj_matrix = ClipMatrix::identity();
        self.cam_vec = Vec3::ZERO;
        self.culling = false;
        for b in &mut self.chunk_buckets {
            b.clear();
        }
        for b in &mut self.free_fills {
            b.clear();
        }
        self.holed_kept.clear();
        for b in &mut self.occluder_buckets {
            b.clear();
        }
        for idx in self.touched_kept.drain(..) {
            if let Some(slot) = self.kept_chunks.get_mut(idx as usize) {
                *slot = 0;
            }
        }
        for idx in self.touched_gathered.drain(..) {
            if let Some(slot) = self.gathered_chunks.get_mut(idx as usize) {
                *slot = 0;
            }
        }
        for idx in self.touched_liquid.drain(..) {
            if let Some(slot) = self.liquid_chunks.get_mut(idx as usize) {
                *slot = 0;
            }
        }
        self.render_chunks.clear();
        self.stats = BufferStats::default();
    }

    /// Clears the buffer back to its frame start (`0x0079a94b`-`0x0079a96d`).
    pub fn clear(&mut self) {
        self.reset();
    }

    /// The chunks the gather walk (`0x7c3e70`) kept this frame.
    pub fn chunks_walked(&self) -> u32 {
        self.stats.chunks_walked
    }

    /// The chunk strips clipped this frame.
    pub fn chunk_clips(&self) -> u32 {
        self.stats.chunk_clips
    }

    /// The occluder pieces clipped this frame.
    pub fn occluder_clips(&self) -> u32 {
        self.stats.occluder_clips
    }

    /// How many distinct height snapshots were materialized this frame.
    pub fn snapshot_count(&self) -> u32 {
        self.snapshots
            .iter()
            .filter(|slot| slot.get().is_some())
            .count() as u32
    }

    /// The bucket the chunk cull kept map chunk `(chunk_x, chunk_y)` in this frame: its box
    /// (`0x799df5`), stored sphere (`0x799e06`) and box buffer query (`0x799e18`) all passed.
    pub fn kept_chunk_bucket(&self, chunk_x: u32, chunk_y: u32) -> Option<u8> {
        if chunk_x >= 1024 || chunk_y >= 1024 || self.kept_chunks.is_empty() {
            return None;
        }
        let slot = self.kept_chunks[(chunk_y * 1024 + chunk_x) as usize];
        (slot != 0).then(|| (slot & 0xff) as u8 - 1)
    }

    /// The fade class the chunk cull gave a kept chunk's doodads (`0x78fb60` at `0x799e32`), from
    /// the chunk's distance along the camera's facing.
    pub fn kept_chunk_level(&self, chunk_x: u32, chunk_y: u32) -> usize {
        if chunk_x >= 1024 || chunk_y >= 1024 || self.kept_chunks.is_empty() {
            return 0;
        }
        usize::from(self.kept_chunks[(chunk_y * 1024 + chunk_x) as usize] >> 8)
    }

    /// The bucket the chunk walk's terrain gather placed map chunk `(chunk_x, chunk_y)` in this
    /// frame, if any (`0x7c3e70` -> `0x792d80`): the terrain box passed `0x7c3e7e` and the chunk
    /// was linked into that bucket's chunk list (`0x792de6`); a chunk whose terrain box was
    /// frustum-culled has none even when its liquid was bucketed (`0x7c5b20`).
    pub fn gathered_chunk_bucket(&self, chunk_x: u32, chunk_y: u32) -> Option<u8> {
        if chunk_x >= 1024 || chunk_y >= 1024 || self.gathered_chunks.is_empty() {
            return None;
        }
        let slot = self.gathered_chunks[(chunk_y * 1024 + chunk_x) as usize];
        (slot != 0).then(|| slot - 1)
    }

    /// The bucket `0x7c5b20` (`0x7d6ce1`) put map chunk `(chunk_x, chunk_y)`'s ADT liquids in this
    /// frame, if any (`0x792df0`): the layer passed the layer-box frustum test (`0x7c5bdf`) and
    /// was linked into that bucket's liquid list (`0x792e56`); `None` when the chunk has no
    /// liquid, its liquid bounds failed `0x7c5b3d`, or every layer box failed.
    pub fn liquid_chunk_bucket(&self, chunk_x: u32, chunk_y: u32) -> Option<u8> {
        if chunk_x >= 1024 || chunk_y >= 1024 || self.liquid_chunks.is_empty() {
            return None;
        }
        let slot = self.liquid_chunks[(chunk_y * 1024 + chunk_x) as usize];
        (slot != 0).then(|| slot - 1)
    }

    /// The map chunks in this frame's render-chunk list (`0x799ee2`).
    pub fn render_chunks(&self) -> &[RenderChunk] {
        &self.render_chunks
    }

    /// Builds the frame's buffer: clears the heights and mask, queues the antiportal group
    /// segments (`0x007b6459`) then the world occluders (`0x007cc810`), walks the resident
    /// terrain chunks (`0x007c3e70` / `0x00792d80`) and fills the buckets in the scene cull's
    /// order (`0x00799d40`, `0x00793760`), keeping the heights each bucket's object cull reads
    /// before that bucket fills.
    pub fn build_with_world(
        &mut self,
        frame: &OcclusionFrame,
        volumes: &OcclusionVolumes,
        facets: Option<&FacetMap>,
        areas: Option<&AreaOrder>,
        culling: bool,
        wmo_occluders: impl IntoIterator<Item = (Vec3, Vec3)>,
        world_occluders: &[WorldOccluderDef],
    ) {
        self.reset();
        self.clip_matrix = frame.clip_matrix;
        self.proj_matrix = frame.proj;
        self.cam_vec = frame.cam_vec;
        self.culling = culling;
        let dir = frame.dir_xy;
        let eye = frame.eye;
        let mut dist = 0.0f32;
        for i in 0..64 {
            let px = dir.x * dist + eye.x;
            let py = dir.y * dist + eye.y;
            let pz = dir.z * dist + eye.z;
            self.bucket_w[i] = -(px * dir.x + pz * dir.z + py * dir.y);
            dist += BUCKET_YARDS;
        }
        for (a, b) in wmo_occluders {
            add_occluder_segment(&mut self.occluder_buckets, &self.bucket_w, frame, a, b);
        }
        self.add_world_occluders(world_occluders, frame);
        if let Some(map) = facets {
            if let Some(areas) = areas {
                for (tx, ty) in areas.tiles() {
                    self.gather_tile(frame, map, tx, ty);
                }
            } else {
                for (tx, ty) in map.tile_keys() {
                    self.gather_tile(frame, map, tx, ty);
                }
                let mut pending: Vec<(u32, u32)> = map.pending_tile_keys().collect();
                pending.sort_unstable();
                for (tx, ty) in pending {
                    self.gather_tile(frame, map, tx, ty);
                }
            }
        }
        // The cull of this bucket's drawables (`0x79a7f0`-`0x79a830`) runs before this bucket's
        // fill (`0x793760` at `0x79a836`); a query reads the heights as of before its fill. Each
        // fill that changes a column starts a new state; no heights are copied here, a state is
        // materialized only when a query reads it.
        let mut state = 0u8;
        for bucket in 0..64usize {
            self.bucket_snapshot[bucket] = state;
            self.bucket_change_start[bucket] = self.changes.len() as u32;
            self.cull_chunks(bucket, frame, volumes, facets);
            if culling {
                self.fill_bucket(bucket, frame, facets);
            } else {
                self.free_fills[bucket].clear();
                self.holed_kept.clear();
            }
            if self.changes.len() as u32 != self.bucket_change_start[bucket] && bucket + 1 < 64 {
                state += 1;
                self.state_first_bucket[usize::from(state)] = (bucket + 1) as u8;
            }
        }
        self.bucket_change_start[64] = self.changes.len() as u32;
        self.state_count = state + 1;
    }

    /// The heights bucket `bucket`'s cull reads: its state's snapshot, built on first use by
    /// copying the nearest materialized earlier state and applying the fills between them.
    fn bucket_heights(&self, bucket: u8) -> Option<&[f32; COLUMNS]> {
        let &state = self.bucket_snapshot.get(usize::from(bucket))?;
        if state >= self.state_count {
            return None;
        }
        let slot = self.snapshots.get(usize::from(state))?;
        Some(slot.get_or_init(|| self.materialize_state(state)))
    }

    /// State `state`'s heights: the nearest earlier materialized state, or the empty buffer, with
    /// every fill from that state's first bucket up to this state's applied.
    fn materialize_state(&self, state: u8) -> [f32; COLUMNS] {
        let mut heights = [EMPTY; COLUMNS];
        let mut from = 0usize;
        for j in (0..usize::from(state)).rev() {
            if let Some(previous) = self.snapshots[j].get() {
                heights = *previous;
                from = usize::from(self.state_first_bucket[j]);
                break;
            }
        }
        let to = usize::from(self.state_first_bucket[usize::from(state)]);
        let start = self.bucket_change_start[from] as usize;
        let end = self.bucket_change_start[to] as usize;
        for &(column, height) in &self.changes[start..end] {
            heights[usize::from(column)] = height;
        }
        heights
    }

    fn add_world_occluders(
        &mut self,
        world_occluders: &[WorldOccluderDef],
        frame: &OcclusionFrame,
    ) {
        for def in world_occluders {
            if def.map_id != frame.map_id {
                continue;
            }
            let (lo, hi) = occluder_bounds(def);
            if frame.frustum.culls_box(lo, hi) {
                continue;
            }
            for pair in def.verts.as_chunks::<2>().0 {
                let a = Vec3::new(pair[0][0], pair[0][1], pair[0][2]);
                let b = Vec3::new(pair[1][0], pair[1][1], pair[1][2]);
                add_occluder_segment(&mut self.occluder_buckets, &self.bucket_w, frame, a, b);
            }
        }
    }

    fn gather_tile(&mut self, frame: &OcclusionFrame, map: &FacetMap, tile_x: u32, tile_y: u32) {
        let base_x = tile_x * 16;
        let base_y = tile_y * 16;
        if !frame.tile_in_frustum_rect(base_x, base_y) {
            return;
        }
        let Some(tile) = map.tile_chunks(tile_x, tile_y) else {
            return;
        };
        let near_vertex = CORNER_VERTICES[usize::from(frame.near_corner_index() & 3)];
        let far_vertex = CORNER_VERTICES[usize::from(frame.far_corner_index() & 3)];
        for block in 0..16u32 {
            let (bx, by) = chunk_block_base(block);
            if !frame.block_in_frustum_rect(base_x + bx, base_y + by) {
                continue;
            }
            // Outside a plane as a whole, so each box and liquid layer below would fail that same
            // plane and link nothing.
            if tile
                .block(base_x + bx, base_y + by)
                .is_none_or(|b| frame.frustum.culls_box(wow(b.min), wow(b.max)))
            {
                continue;
            }
            for leaf in 0..16u32 {
                let cx = base_x + bx + (leaf & 3);
                let cy = base_y + by + (leaf >> 2);
                let Some(terrain) = tile.terrain(cx, cy) else {
                    continue;
                };
                let Some(chunk) = tile.geometry(cx, cy) else {
                    continue;
                };
                // Both calls of the area chunk walk (`0x7d6cda`, `0x7d6ce1`) run on every chunk
                // that passed the frustum rect (`0x7d6ccc` -> `0x7d6690`): `0x7c5b20` buckets the
                // liquids from their own frustum tests, whatever `0x7c3e70` answers for the
                // terrain box (`0x7c3e7e`).
                self.bucket_liquids(frame, chunk, terrain.bounds, near_vertex, cx, cy);
                let Some(bbox) = tile.chunk_box(cx, cy) else {
                    continue;
                };
                let (lo, hi) = (
                    Vec3::new(bbox.min.x, bbox.min.y, bbox.min.z),
                    Vec3::new(bbox.max.x, bbox.max.y, bbox.max.z),
                );
                if frame.frustum.culls_box(lo, hi) {
                    continue;
                }
                self.stats.chunks_walked += 1;
                let nearest = frame.nearest_corner(lo, hi);
                let dist_to_camera = frame.cam_vec.z * nearest.z
                    + frame.cam_vec.y * nearest.y
                    + frame.cam_vec.x * nearest.x
                    + frame.cam_plane_d;
                let origin = wow(chunk_origin(chunk));
                let Some(chunk_bucket) =
                    frame.corner_bucket(origin, near_vertex, chunk.z + chunk.heights[near_vertex])
                else {
                    continue;
                };
                // A hole-free chunk links its occlusion fill to its opposite corner's bucket
                // (`0x799eff`-`0x799f5e`); 64 or more is not linked (`0x799f4c`).
                let free_fill = if chunk.holes == 0 {
                    frame.corner_bucket(origin, far_vertex, chunk.z + chunk.heights[far_vertex])
                } else {
                    None
                };
                self.chunk_buckets[chunk_bucket as usize].push(BufferedChunk {
                    chunk_x: cx,
                    chunk_y: cy,
                    dist_to_camera,
                    free_fill,
                });
                self.mark_gathered(chunk_bucket, cx, cy);
            }
        }
    }

    /// The liquid bucketing of `0x7c5b20` (`0x7d6ce1`): returns on empty liquid bounds
    /// (`0x7c5b29`-`0x7c5b36`) or when the chunk's liquid bounds (`+0x64`, the chunk square from
    /// the lowest layer height `+0x28` to the highest `+0x2c`, `0x7c5530`) fail the frustum
    /// (`0x7c5b3d`), then frustum-tests each layer box (`0x7c5bdf`, `0x7cde80`) and links the
    /// layer into its bucket (`0x792df0` at `0x7c5c28`) from the near-corner vertex `0xcd8f38`
    /// (`0x7c5b4d`) with the camera height clamped to the layer's stored height range
    /// (`0x7c5bec`-`0x7c5c23`).
    fn bucket_liquids(
        &mut self,
        frame: &OcclusionFrame,
        chunk: &Chunk,
        terrain_box: benilla_movement::math::Bounds,
        near_vertex: usize,
        chunk_x: u32,
        chunk_y: u32,
    ) {
        if chunk.liquids.is_empty() {
            return;
        }
        let (mut zlo, mut zhi) = (f32::MAX, -f32::MAX);
        for l in &chunk.liquids {
            zlo = zlo.min(l.min_height);
            zhi = zhi.max(l.max_height);
        }
        let (min, max) = (terrain_box.min, terrain_box.max);
        let bounds_lo = Vec3::new(min.x, min.y, zlo);
        let bounds_hi = Vec3::new(max.x, max.y, zhi);
        if frame.frustum.culls_box(bounds_lo, bounds_hi) {
            return;
        }
        let origin = wow(chunk_origin(chunk));
        let cam_z = frame.eye.z;
        for l in &chunk.liquids {
            let lo = Vec3::new(min.x, min.y, l.min_height);
            let hi = Vec3::new(max.x, max.y, l.max_height);
            if frame.frustum.culls_box(lo, hi) {
                continue;
            }
            let z = if cam_z < l.min_height {
                l.min_height
            } else if cam_z > l.max_height {
                l.max_height
            } else {
                cam_z
            };
            let Some(bucket) = frame.corner_bucket(origin, near_vertex, z) else {
                continue;
            };
            self.mark_liquid(bucket, chunk_x, chunk_y);
        }
    }

    /// Records the bucket `0x7c3e70` placed map chunk `(chunk_x, chunk_y)` in via `0x792d80`:
    /// `0x792de6` links the chunk to the bucket list's tail and nothing is popped. `0x7c5b20`
    /// buckets the chunk's liquids separately (`0x792df0`, tail link `0x792e56`) from the same
    /// near-corner vertex (`0xcd8f38`), whatever this terrain-box frustum test answered.
    fn mark_gathered(&mut self, bucket: u8, chunk_x: u32, chunk_y: u32) {
        if chunk_x >= 1024 || chunk_y >= 1024 {
            return;
        }
        if self.gathered_chunks.is_empty() {
            self.gathered_chunks = vec![0; 1024 * 1024];
        }
        let idx = chunk_y * 1024 + chunk_x;
        if self.gathered_chunks[idx as usize] == 0 {
            self.touched_gathered.push(idx);
        }
        self.gathered_chunks[idx as usize] = bucket + 1;
    }

    /// Records the bucket `0x7c5b20` linked map chunk `(chunk_x, chunk_y)`'s liquid layers into
    /// (`0x792df0` at `0x7c5c28`): its tail link `0x792e56` leaves every layer in that bucket's
    /// list.
    fn mark_liquid(&mut self, bucket: u8, chunk_x: u32, chunk_y: u32) {
        if chunk_x >= 1024 || chunk_y >= 1024 {
            return;
        }
        if self.liquid_chunks.is_empty() {
            self.liquid_chunks = vec![0; 1024 * 1024];
        }
        let idx = chunk_y * 1024 + chunk_x;
        if self.liquid_chunks[idx as usize] == 0 {
            self.touched_liquid.push(idx);
        }
        self.liquid_chunks[idx as usize] = bucket + 1;
    }

    /// Records the chunk cull's keep of map chunk `(chunk_x, chunk_y)` at `bucket`: the terrain
    /// chunk cull (`0x799d40`) walks the gathered bucket lists, and its keep is what the
    /// exterior-doodad cull (`0x799980`) reads.
    /// `level` is the class it gives them ([`benilla_world::model_fade::cull_level`]).
    fn mark_kept(&mut self, bucket: u8, level: usize, chunk_x: u32, chunk_y: u32) {
        if chunk_x >= 1024 || chunk_y >= 1024 {
            return;
        }
        if self.kept_chunks.is_empty() {
            self.kept_chunks = vec![0; 1024 * 1024];
        }
        let idx = chunk_y * 1024 + chunk_x;
        if self.kept_chunks[idx as usize] == 0 {
            self.touched_kept.push(idx);
        }
        self.kept_chunks[idx as usize] = u16::from(bucket + 1) | (level as u16) << 8;
    }

    /// The terrain chunk cull (`0x799d40`) of the bucket's map chunks: the chunk box against the
    /// sort-table frustum (`0x799df5`), the stored terrain sphere against the volumes (`0x799e06`)
    /// and the chunk box against the buffer (`0x799e18`); then the stored terrain box against the
    /// frustum (`0x799e60`) and buffer (`0x799e70`); a kept chunk with holes left links into the
    /// render-chunk list (`0x799e80`-`0x799ee2`), and with culling on and a bucket before the last
    /// (`0x799d5a`-`0x799d65`) into the bucket's fill lists (`0x799ef3`-`0x799f5e`).
    fn cull_chunks(
        &mut self,
        bucket: usize,
        frame: &OcclusionFrame,
        volumes: &OcclusionVolumes,
        facets: Option<&FacetMap>,
    ) {
        let Some(map) = facets else {
            return;
        };
        let occlude = self.culling && bucket < 63;
        let count = self.chunk_buckets[bucket].len();
        let mut cached_tile: Option<(u32, u32, _)> = None;
        for idx in 0..count {
            let key = self.chunk_buckets[bucket][idx];
            let (tx, ty) = (key.chunk_x >> 4, key.chunk_y >> 4);
            let tile = match cached_tile {
                Some((cx, cy, tile)) if cx == tx && cy == ty => tile,
                _ => {
                    let Some(tile) = map.tile_chunks(tx, ty) else {
                        continue;
                    };
                    cached_tile = Some((tx, ty, tile));
                    tile
                }
            };
            let Some(bbox) = tile.chunk_box(key.chunk_x, key.chunk_y) else {
                continue;
            };
            let (lo, hi) = (wow(bbox.min), wow(bbox.max));
            if !frame.sort_keeps_box(lo, hi) {
                continue;
            }
            let Some(terrain) = stored_chunk(&tile, key.chunk_x, key.chunk_y) else {
                continue;
            };
            if volumes.query(terrain.center, terrain.radius) {
                continue;
            }
            if self.query_box(lo, hi, 0) {
                continue;
            }
            let level = benilla_world::model_fade::cull_level(key.dist_to_camera);
            self.mark_kept(bucket as u8, level, key.chunk_x, key.chunk_y);
            let (lo2, hi2) = terrain.box_;
            if !frame.sort_keeps_box(lo2, hi2) {
                continue;
            }
            if self.query_box(lo2, hi2, 0) {
                continue;
            }
            let Some(chunk) = tile.geometry(key.chunk_x, key.chunk_y) else {
                continue;
            };
            if chunk.holes != 0xffff {
                self.render_chunks.push(RenderChunk {
                    chunk_x: key.chunk_x,
                    chunk_y: key.chunk_y,
                });
            }
            if occlude {
                if chunk.holes != 0 {
                    self.holed_kept.push(key);
                } else if let Some(fill) = key.free_fill {
                    self.free_fills[fill as usize].push(key);
                }
            }
        }
    }

    /// The occlusion update (`0x793760`) of one bucket: its hole-free chunks linked by an earlier
    /// or this bucket's chunk cull, clipped only inside the occlusion depth band with this frame's
    /// near bound (`0x793800` reads `0x00cd8780`); its holed chunks, clipped unconditionally; then
    /// its occluder segments (`0x0078f900`).
    fn fill_bucket(&mut self, bucket: usize, frame: &OcclusionFrame, facets: Option<&FacetMap>) {
        // `0x79a8e0`-`0x79a8ec` sets the far occlusion depth to farclip - 33.333332.
        let far_depth = frame.farclip - BUCKET_YARDS;
        if let Some(map) = facets {
            let mut cached_tile: Option<(u32, u32, _)> = None;
            for i in 0..self.free_fills[bucket].len() {
                let key = self.free_fills[bucket][i];
                if !(far_depth > key.dist_to_camera && frame.near_depth < key.dist_to_camera) {
                    continue;
                }
                let (tx, ty) = (key.chunk_x >> 4, key.chunk_y >> 4);
                let tile = match cached_tile {
                    Some((cx, cy, tile)) if cx == tx && cy == ty => tile,
                    _ => {
                        let Some(tile) = map.tile_chunks(tx, ty) else {
                            continue;
                        };
                        cached_tile = Some((tx, ty, tile));
                        tile
                    }
                };
                let Some(chunk) = tile.geometry(key.chunk_x, key.chunk_y) else {
                    continue;
                };
                self.clip_chunk(frame, chunk);
            }
            for i in 0..self.holed_kept.len() {
                let key = self.holed_kept[i];
                let (tx, ty) = (key.chunk_x >> 4, key.chunk_y >> 4);
                let tile = match cached_tile {
                    Some((cx, cy, tile)) if cx == tx && cy == ty => tile,
                    _ => {
                        let Some(tile) = map.tile_chunks(tx, ty) else {
                            continue;
                        };
                        cached_tile = Some((tx, ty, tile));
                        tile
                    }
                };
                let Some(chunk) = tile.geometry(key.chunk_x, key.chunk_y) else {
                    continue;
                };
                self.clip_chunk(frame, chunk);
            }
        }
        self.free_fills[bucket].clear();
        self.holed_kept.clear();
        let count = self.occluder_buckets[bucket].len();
        for i in 0..count {
            let (a, b) = self.occluder_buckets[bucket][i];
            self.update_buffer(&[a, b], 1);
        }
    }

    /// A chunk's buffer clip (`0x007cfb10`): the two camera-facing edge strips of the chunk.
    fn clip_chunk(&mut self, frame: &OcclusionFrame, chunk: &Chunk) {
        let mut indices = [0usize; 9];
        let base = if frame.cam_vec.x < 0.0 { 136 } else { 0 };
        for (i, idx) in indices.iter_mut().enumerate() {
            *idx = base + i;
        }
        self.update_buffer_chunk(frame, chunk, &indices);
        let base = if frame.cam_vec.y < 0.0 { 8 } else { 0 };
        for (i, idx) in indices.iter_mut().enumerate() {
            *idx = base + 17 * i;
        }
        self.update_buffer_chunk(frame, chunk, &indices);
    }

    /// The strip update (`0x0078f6a0`): projects the strip through the clip matrix (`0xadf460`)
    /// and raises (or, with holes, clears) the columns it spans.
    fn update_buffer_chunk(&mut self, frame: &OcclusionFrame, chunk: &Chunk, indices: &[usize; 9]) {
        if frame.cam_vec.z < -CAM_VEC_LIMIT || frame.cam_vec.z > CAM_VEC_LIMIT {
            return;
        }
        let origin = chunk_origin(chunk);
        for (i, &v) in indices.iter().enumerate() {
            let (dx, dy) = grid(v);
            let p = Vec3::new(origin.x + dx, origin.y + dy, chunk.heights[v] + origin.z);
            let q = self.clip_matrix.transform(p);
            let inv = 1.0 / q.z;
            self.strip[i] = Vec3::new(q.x * inv, q.y * inv, q.z);
        }
        let strip = self.strip;
        if chunk.holes != 0 {
            for i in 0..8 {
                let x0 = fint(strip[i].x * BUFFER_SCALE - ROUND) + CENTER;
                let x1 = fint(strip[i + 1].x * BUFFER_SCALE - ROUND) + CENTER;
                let (mut x0, mut x1) = if x1 < x0 { (x1, x0) } else { (x0, x1) };
                if x0 < 0 {
                    x0 = 0;
                }
                if x1 >= COLUMNS as i32 {
                    x1 = COLUMNS as i32 - 1;
                }
                if x0 <= x1 {
                    let start = x0 as usize;
                    let end = x1 as usize;
                    for (offset, (m, h)) in self.mask[start..=end]
                        .iter()
                        .zip(&mut self.heights[start..=end])
                        .enumerate()
                    {
                        if *m & 1 == 0 && *h != HOLE_EMPTY {
                            *h = HOLE_EMPTY;
                            self.changes.push(((start + offset) as u16, HOLE_EMPTY));
                        }
                    }
                }
            }
            self.stats.chunk_clips += 1;
            return;
        }
        for i in 0..8 {
            let p0 = strip[i];
            let p1 = strip[i + 1];
            if p0.z < STRIP_MIN_Z || p1.z < STRIP_MIN_Z {
                continue;
            }
            let height = if p1.y <= p0.y { p1.y } else { p0.y };
            let x0 = fint(p0.x * BUFFER_SCALE - ROUND) + CENTER;
            let x1 = fint(p1.x * BUFFER_SCALE - ROUND) + CENTER;
            let (mut x0, mut x1) = if x1 < x0 { (x1, x0) } else { (x0, x1) };
            if x0 < 0 {
                x0 = 0;
            }
            if x1 >= COLUMNS as i32 {
                x1 = COLUMNS as i32 - 1;
            }
            if x0 <= x1 {
                let start = x0 as usize;
                let end = x1 as usize;
                for (offset, h) in self.heights[start..=end].iter_mut().enumerate() {
                    if height > *h {
                        *h = height;
                        self.changes.push(((start + offset) as u16, height));
                    }
                }
            }
        }
        self.stats.chunk_clips += 1;
    }

    /// The segment update (`0x0078f900`): projects an occluder segment and raises its columns,
    /// marking the span `flags & 1`.
    fn update_buffer(&mut self, points: &[Vec3], flags: u8) {
        if self.skips_queries() {
            return;
        }
        if points.is_empty() {
            return;
        }
        let mut proj = [Vec3::ZERO; 2];
        for (i, p) in points.iter().take(2).enumerate() {
            let mut q = self.clip_matrix.transform(*p);
            let inv = 1.0 / q.z;
            if inv > 0.0 {
                q.x *= inv;
                q.y *= inv;
            }
            proj[i] = q;
        }
        for i in 0..points.len().min(2) - 1 {
            let p0 = proj[i];
            let p1 = proj[i + 1];
            if p0.z < STRIP_MIN_Z || p1.z < STRIP_MIN_Z {
                continue;
            }
            let height = if p1.y <= p0.y { p1.y } else { p0.y };
            let x0 = fint(p0.x * BUFFER_SCALE - ROUND) + CENTER;
            let x1 = fint(p1.x * BUFFER_SCALE - ROUND) + CENTER;
            let (mut x0, mut x1) = if x1 < x0 { (x1, x0) } else { (x0, x1) };
            if x0 < 0 {
                x0 = 0;
            }
            if x1 >= COLUMNS as i32 {
                x1 = COLUMNS as i32 - 1;
            }
            if flags & 1 != 0 {
                if x0 <= x1 {
                    let mut x = x0;
                    while x <= x1 {
                        self.mask[x as usize] = 1;
                        x += 1;
                    }
                    let mut x = x0;
                    while x <= x1 {
                        if height > self.heights[x as usize] {
                            self.heights[x as usize] = height;
                            self.changes.push((x as u16, height));
                        }
                        x += 1;
                    }
                }
            } else {
                let mut x = x0;
                while x <= x1 {
                    if height > self.heights[x as usize] {
                        self.heights[x as usize] = height;
                        self.changes.push((x as u16, height));
                    }
                    x += 1;
                }
            }
        }
        self.stats.occluder_clips += 1;
    }

    /// Culling off or the camera pitched past the limit: the segment update and both queries return at once (`0x78f900`, `0x78fc40`, `0x78fdc0`).
    fn skips_queries(&self) -> bool {
        !self.culling || self.cam_vec.z < -CAM_VEC_LIMIT || self.cam_vec.z > CAM_VEC_LIMIT
    }

    /// The sphere buffer query (`0x0078fc40`) on the frame's finished heights: true when the
    /// sphere's projected column span lies at or below every buffer height.
    pub fn query(&self, center: Vec3, radius: f32, flags: u8) -> bool {
        self.query_with_heights(center, radius, flags, &self.heights)
    }

    /// The sphere buffer query (`0x0078fc40`) on the heights the buffer held when distance
    /// `bucket`'s object cull ran: the buckets below it filled (`0x79a806` before `0x79a836`).
    pub fn query_in_bucket(&self, center: Vec3, radius: f32, flags: u8, bucket: u8) -> bool {
        if self.skips_queries() || radius.abs() < MIN_RADIUS {
            return false;
        }
        let Some(heights) = self.bucket_heights(bucket) else {
            return false;
        };
        self.query_with_heights(center, radius, flags, heights)
    }

    fn query_with_heights(
        &self,
        center: Vec3,
        radius: f32,
        flags: u8,
        heights: &[f32; COLUMNS],
    ) -> bool {
        if self.skips_queries() || radius.abs() < MIN_RADIUS {
            return false;
        }
        let mut view = self.clip_matrix.transform(center);
        let mut extent = self.proj_matrix.transform(Vec3::new(radius, radius, 0.0));
        if flags & 0x8 == 0 && view.z < QUERY_MIN_DEPTH {
            return false;
        }
        let inv_z = 1.0 / view.z;
        view.x *= inv_z;
        extent.x *= inv_z;
        extent.y *= inv_z;
        view.y = extent.x + inv_z * view.y;
        let first = fint((view.x - extent.y) * BUFFER_SCALE - ROUND) + CENTER;
        let last = fint((extent.y + view.x) * BUFFER_SCALE - ROUND) + 193;
        if first >= COLUMNS as i32 || last < 0 {
            return false;
        }
        let first = first.max(0);
        let last = last.min(COLUMNS as i32 - 1);
        if first > last {
            return true;
        }
        for i in first..=last {
            if view.y > heights[i as usize] {
                return false;
            }
        }
        true
    }

    /// The box buffer query (`0x0078fdc0`): true when the box's projected column span lies at or
    /// below every buffer height.
    pub fn query_box(&self, lo: Vec3, hi: Vec3, flags: u8) -> bool {
        self.query_box_with_heights(lo, hi, flags, &self.heights)
    }

    /// The box buffer query (`0x0078fdc0`) on the heights distance `bucket`'s cull reads: the
    /// buckets below it filled (`0x79a806` before `0x79a836`).
    pub fn query_box_in_bucket(&self, lo: Vec3, hi: Vec3, flags: u8, bucket: u8) -> bool {
        if self.skips_queries() {
            return false;
        }
        let Some(heights) = self.bucket_heights(bucket) else {
            return false;
        };
        self.query_box_with_heights(lo, hi, flags, heights)
    }

    fn query_box_with_heights(
        &self,
        lo: Vec3,
        hi: Vec3,
        flags: u8,
        heights: &[f32; COLUMNS],
    ) -> bool {
        if self.skips_queries() {
            return false;
        }
        let mut min_x = f32::MAX;
        let mut max_x = -f32::MAX;
        let mut max_y = -f32::MAX;
        for i in 0..8 {
            let c = Vec3::new(
                if BOX_X[i] == 0 { lo.x } else { hi.x },
                if BOX_Y[i] == 0 { lo.y } else { hi.y },
                if BOX_Z[i] == 0 { lo.z } else { hi.z },
            );
            let corner = self.clip_matrix.transform(c);
            if flags & 0x8 == 0 && corner.z < QUERY_MIN_DEPTH {
                return false;
            }
            let scale = 1.0 / corner.z;
            let x = corner.x * scale;
            let y = scale * corner.y;
            if min_x > x {
                min_x = x;
            }
            if max_x < x {
                max_x = x;
            }
            if max_y < y {
                max_y = y;
            }
        }
        let first = fint(min_x * BUFFER_SCALE - ROUND) + CENTER;
        let last = fint(max_x * BUFFER_SCALE - ROUND) + 193;
        if first >= COLUMNS as i32 || last < 0 {
            return false;
        }
        let first = first.max(0);
        let last = last.min(COLUMNS as i32 - 1);
        if first > last {
            return true;
        }
        for i in first..=last {
            if max_y > heights[i as usize] {
                return false;
            }
        }
        true
    }
}

/// The occluder add (`0x007927e0`): splits a segment at the bucket planes and queues each piece
/// in its bucket.
fn add_occluder_segment(
    buckets: &mut [Vec<(Vec3, Vec3)>; 64],
    bucket_w: &[f32; 64],
    frame: &OcclusionFrame,
    a: Vec3,
    b: Vec3,
) {
    if frame.cam_vec.z < -CAM_VEC_LIMIT || frame.cam_vec.z > CAM_VEC_LIMIT {
        return;
    }
    let n = frame.dir_xy;
    let d = frame.cam_plane_xy_w;
    let dist_a = n.x * a.x + n.z * a.z + n.y * a.y + d;
    let dist_b = d + n.x * b.x + n.z * b.z + n.y * b.y;
    if dist_a < 0.1 && dist_b < 0.1 {
        return;
    }
    let bucket_a = fint(dist_a * 0.03 - ROUND);
    let bucket_b = fint(dist_b * 0.03 - ROUND);
    if bucket_a >= 64 && bucket_b >= 64 {
        return;
    }
    let (mut near, mut far) = (a, b);
    let (mut first, mut last) = (bucket_a, bucket_b);
    if bucket_a > bucket_b {
        near = b;
        far = a;
        first = bucket_b;
        last = bucket_a;
    }
    if bucket_a != bucket_b {
        if first < 0 {
            first = 0;
        }
        if last >= 64 {
            last = 63;
        }
        if first < last {
            for i in first..last {
                let w = bucket_w[(i + 1) as usize];
                let far_dist = n.y * far.y + n.z * far.z + n.x * far.x + w;
                let near_dist = n.x * near.x + n.y * near.y + n.z * near.z + w;
                let delta = far_dist - near_dist;
                let point = if delta <= SPLIT_EPS {
                    far
                } else {
                    let t = far_dist / delta;
                    Vec3::new(
                        far.x + (near.x - far.x) * t,
                        far.y + (near.y - far.y) * t,
                        far.z + t * (near.z - far.z),
                    )
                };
                buckets[i as usize].push((near, point));
                near = point;
            }
            first = last;
        }
    }
    buckets[first as usize].push((near, far));
}

/// A WMO model-space WoW point of an antiportal group through its placement to world WoW axes
/// (`0x004c21b0` transforms the group endpoints by the def matrix at `0x007b643e`/`0x007b644c`).
pub fn wmo_occluder_world_point(world_from_local: &Affine3A, p: [f32; 3]) -> Vec3 {
    Vec3::from(bevy_to_wow(
        world_from_local.transform_point3(wow_to_bevy(p)),
    ))
}

/// Map obj def flag set once the def's map obj root is read and prepared (`0x7b5d13`).
pub const DEF_PREPARED: u8 = 0x80;
/// Map obj def flag `0x20`, set by `0x783a60` when a dynamic def's render is disabled.
pub const DEF_DISABLED: u8 = 0x20;

/// Whether the map obj def walk `0x7b6110` queues a group's occluders: `0x7b63d5` add-to-scene,
/// `0x7b63e5` prepared `0x80`, `0x7b63ed` group loaded, `0x7b63f6` not disabled `0x20`.
pub fn def_walk_queues_occluders(add_to_scene: bool, def_flags: u8, group_loaded: bool) -> bool {
    add_to_scene && def_flags & DEF_PREPARED != 0 && def_flags & DEF_DISABLED == 0 && group_loaded
}

/// Queues one group's occluder segments through the def's matrix when the map obj def walk
/// `0x7b6110` reaches its `0x7927e0` call; each segment's endpoints go through the def matrix
/// (`0x7b643e`, `0x7b644c`).
pub fn queue_group_occluders(
    add_to_scene: bool,
    def_flags: u8,
    group_loaded: bool,
    world_from_local: &Affine3A,
    segments: &[([f32; 3], [f32; 3])],
    mut add: impl FnMut(Vec3, Vec3),
) {
    if !def_walk_queues_occluders(add_to_scene, def_flags, group_loaded) {
        return;
    }
    for &(a, b) in segments {
        add(
            wmo_occluder_world_point(world_from_local, a),
            wmo_occluder_world_point(world_from_local, b),
        );
    }
}

/// Whether the scene cull's occlusion buffer is enabled: the world's enable word (`0x00cd774c`)
/// bit `0x20`, toggled by the `showCull` console command (`0x0077f650`).
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldCulling(pub bool);

impl Default for WorldCulling {
    fn default() -> Self {
        Self(true)
    }
}

/// Whether the far horizon's low-detail areas are drawn: the world's enable word (`0x00cd774c`)
/// bit `0x4000000`, set at boot (`0x00780f5b`) and toggled by the `showLowDetail` console
/// command (`0x0077f820`); clear, the horizon cull returns early (`0x00791989`).
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldLowDetail(pub bool);

impl Default for WorldLowDetail {
    fn default() -> Self {
        Self(true)
    }
}

/// The frame's two CPU occlusion queries, built once before the scene cull and read by it.
#[derive(Resource)]
pub struct OcclusionQueries {
    volumes: OcclusionVolumes,
    buffer: OcclusionBuffer,
    /// The static tables the builds read: 12340's data-section lists by default.
    volumes_table: &'static [VolumeDef],
    world_table: &'static [WorldOccluderDef],
    queries: AtomicU32,
    volume_hits: AtomicU32,
    buffer_hits: AtomicU32,
    /// The chunk walk ran since the last [`Self::clear`].
    walked: bool,
}

impl Default for OcclusionQueries {
    fn default() -> Self {
        Self {
            volumes: OcclusionVolumes::default(),
            buffer: OcclusionBuffer::default(),
            volumes_table: &data::VOLUMES,
            world_table: &data::WORLD_OCCLUDERS,
            queries: AtomicU32::new(0),
            volume_hits: AtomicU32::new(0),
            buffer_hits: AtomicU32::new(0),
            walked: false,
        }
    }
}

impl OcclusionQueries {
    /// Empties the volumes, resets the buffer and clears the work counts, for a frame with no
    /// camera or a cleared sort table (`0x79aa67`).
    pub fn clear(&mut self) {
        self.volumes.clear();
        self.buffer.clear();
        self.reset_counts();
        self.walked = false;
    }

    /// Whether this frame's chunk walk built the render-chunk list (`0x799d40`).
    pub fn walked(&self) -> bool {
        self.walked
    }

    /// Selects the static tables the builds read; the 12340 data-section tables stay the default.
    pub fn set_tables(
        &mut self,
        volumes: &'static [VolumeDef],
        world_occluders: &'static [WorldOccluderDef],
    ) {
        self.volumes_table = volumes;
        self.world_table = world_occluders;
    }

    /// Builds this frame's volumes (`0x007cd850`) and buffer (`0x0079a94b`-`0x0079a974`,
    /// `0x007cfb10`, `0x00793760`).
    pub fn build(
        &mut self,
        frame: &OcclusionFrame,
        facets: Option<&FacetMap>,
        areas: Option<&AreaOrder>,
        culling: bool,
    ) {
        self.build_volumes(frame);
        self.build_buffer(frame, facets, areas, culling);
    }

    /// Builds the frame's volume list into `out`, for the portal walk ahead of the frame's build.
    pub fn volumes_into(&self, frame: &OcclusionFrame, out: &mut OcclusionVolumes) {
        out.build_from(frame, self.volumes_table);
    }

    /// Builds only the volume list.
    pub fn build_volumes(&mut self, frame: &OcclusionFrame) {
        self.volumes.build_from(frame, self.volumes_table);
    }

    /// Builds only the buffer list, against the volumes already built this frame.
    pub fn build_buffer(
        &mut self,
        frame: &OcclusionFrame,
        facets: Option<&FacetMap>,
        areas: Option<&AreaOrder>,
        culling: bool,
    ) {
        self.build_buffer_with_occluders(frame, facets, areas, culling, core::iter::empty());
    }

    /// Builds only the buffer list with the antiportal groups' world-space occluder segments
    /// queued ahead of the world occluders (`0x007b6459`, `0x0079a974`).
    #[allow(clippy::too_many_arguments)] // one frame build's inputs
    pub fn build_buffer_with_occluders(
        &mut self,
        frame: &OcclusionFrame,
        facets: Option<&FacetMap>,
        areas: Option<&AreaOrder>,
        culling: bool,
        wmo_occluders: impl IntoIterator<Item = (Vec3, Vec3)>,
    ) {
        self.walked = true;
        self.buffer.build_with_world(
            frame,
            &self.volumes,
            facets,
            areas,
            culling,
            wmo_occluders,
            self.world_table,
        );
    }

    /// The volume count (`0x00d2dcec`).
    pub fn volume_count(&self) -> usize {
        self.volumes.len()
    }

    /// The plane count (`0x00d2dce4`).
    pub fn plane_count(&self) -> usize {
        self.volumes.plane_count()
    }

    /// The chunk strips clipped this frame.
    pub fn chunk_clips(&self) -> u32 {
        self.buffer.chunk_clips()
    }

    /// The occluder pieces clipped this frame.
    pub fn occluder_clips(&self) -> u32 {
        self.buffer.occluder_clips()
    }

    /// How many chunks the gather walk kept this frame.
    pub fn chunks_walked(&self) -> u32 {
        self.buffer.chunks_walked()
    }

    /// How many distinct height snapshots were materialized this frame.
    pub fn snapshot_count(&self) -> u32 {
        self.buffer.snapshot_count()
    }

    /// The bucket the terrain chunk cull kept map chunk `(chunk_x, chunk_y)` in this frame, if
    /// any (`0x799df5`, `0x799e06`, `0x799e18`): what the exterior-doodad cull (`0x799980`) reads.
    pub fn chunk_kept_bucket(&self, chunk_x: u32, chunk_y: u32) -> Option<u8> {
        self.buffer.kept_chunk_bucket(chunk_x, chunk_y)
    }

    /// The fade class a chunk kept this frame gives its doodads (`0x799e32`).
    pub fn chunk_kept_level(&self, chunk_x: u32, chunk_y: u32) -> usize {
        self.buffer.kept_chunk_level(chunk_x, chunk_y)
    }

    /// The map chunks the terrain chunk cull kept this frame, as `y * 1024 + x`: the ones whose
    /// MCRF lists the exterior-doodad cull walks (`0x799e3f`).
    pub fn kept_chunks(&self) -> &[u32] {
        &self.buffer.touched_kept
    }

    /// The map chunks in this frame's render-chunk list (`0x799ee2`).
    pub fn render_chunks(&self) -> &[RenderChunk] {
        self.buffer.render_chunks()
    }

    /// The distance bucket the chunk walk's terrain gather (`0x7c3e70` -> `0x792d80`) placed map
    /// chunk `(chunk_x, chunk_y)` in this frame, if any; `0x7c5b20` buckets the chunk's liquids
    /// separately (`liquid_chunk_bucket`).
    pub fn gathered_chunk_bucket(&self, chunk_x: u32, chunk_y: u32) -> Option<u8> {
        self.buffer.gathered_chunk_bucket(chunk_x, chunk_y)
    }

    /// The distance bucket `0x7c5b20` put map chunk `(chunk_x, chunk_y)`'s ADT liquid layers in
    /// this frame, if any (`0x792df0`): the liquid cull reads the heights of that bucket.
    pub fn liquid_chunk_bucket(&self, chunk_x: u32, chunk_y: u32) -> Option<u8> {
        self.buffer.liquid_chunk_bucket(chunk_x, chunk_y)
    }

    /// The volume query (`0x007cce00`) on a WoW-space sphere.
    pub fn volumes_occlude(&self, center: Vec3, radius: f32) -> bool {
        self.queries.fetch_add(1, Ordering::Relaxed);
        let hit = self.volumes.query(center, radius);
        if hit {
            self.volume_hits.fetch_add(1, Ordering::Relaxed);
        }
        hit
    }

    /// The buffer query (`0x0078fc40`) on the frame's finished heights.
    pub fn buffer_occludes(&self, center: Vec3, radius: f32) -> bool {
        self.count_buffer_query(|| self.buffer.query(center, radius, 0))
    }

    /// The buffer query (`0x0078fc40`) on the heights distance `bucket`'s object cull reads.
    pub fn buffer_occludes_in_bucket(&self, center: Vec3, radius: f32, bucket: u8) -> bool {
        self.buffer_sphere_occludes_in_bucket(center, radius, 0, bucket)
    }

    /// The buffer box query (`0x0078fdc0`) on the finishing buffer.
    pub fn buffer_box_occludes(&self, lo: Vec3, hi: Vec3, flags: u8) -> bool {
        self.count_buffer_query(|| self.buffer.query_box(lo, hi, flags))
    }

    /// The buffer box query (`0x0078fdc0`) on the heights distance `bucket`'s cull reads.
    pub fn buffer_box_occludes_in_bucket(&self, lo: Vec3, hi: Vec3, flags: u8, bucket: u8) -> bool {
        self.count_buffer_query(|| self.buffer.query_box_in_bucket(lo, hi, flags, bucket))
    }

    fn count_buffer_query(&self, query: impl FnOnce() -> bool) -> bool {
        self.queries.fetch_add(1, Ordering::Relaxed);
        let hit = query();
        if hit {
            self.buffer_hits.fetch_add(1, Ordering::Relaxed);
        }
        hit
    }

    /// Whether a WoW-space sphere is occluded: the volumes query then the buffer query
    /// (`0x79311c`, `0x793135`) on the finished heights, short-circuiting as the cull does.
    pub fn occludes(&self, center: Vec3, radius: f32) -> bool {
        self.occludes_by(center, radius, || self.buffer.query(center, radius, 0))
    }

    /// Whether a WoW-space sphere is occluded at distance `bucket`: the volumes query (`0x79311c`)
    /// then the buffer query with the sphere's radius (`0x793135`) against the heights that
    /// bucket's object cull reads before the bucket fills (`0x79a806`, `0x79a836`).
    pub fn occludes_in_bucket(&self, center: Vec3, radius: f32, bucket: u8) -> bool {
        self.occludes_by(center, radius, || {
            self.buffer.query_in_bucket(center, radius, 0, bucket)
        })
    }

    /// Whether a WoW-space sphere is occluded by the buffer alone at distance `bucket` with
    /// `flags` (`0x799a18`, `0x7988a1` pass `0x10`): the exterior doodads skip the volumes query.
    pub fn buffer_sphere_occludes_in_bucket(
        &self,
        center: Vec3,
        radius: f32,
        flags: u8,
        bucket: u8,
    ) -> bool {
        self.count_buffer_query(|| self.buffer.query_in_bucket(center, radius, flags, bucket))
    }

    fn occludes_by(&self, center: Vec3, radius: f32, buffer_query: impl FnOnce() -> bool) -> bool {
        self.volumes_occlude(center, radius) || self.count_buffer_query(buffer_query)
    }

    /// The query work counts since the frame's build started: `(queries, volume hits, buffer
    /// hits)`, one per query asked (`0x7cce00`, `0x78fc40`, `0x78fdc0`); the combined sphere occlude
    /// counts the volume query and the buffer query separately (`0x79311c`, then `0x793135`).
    pub fn query_counts(&self) -> (u32, u32, u32) {
        (
            self.queries.load(Ordering::Relaxed),
            self.volume_hits.load(Ordering::Relaxed),
            self.buffer_hits.load(Ordering::Relaxed),
        )
    }

    /// Resets the query work counters at the frame's build.
    pub fn reset_counts(&mut self) {
        self.queries.store(0, Ordering::Relaxed);
        self.volume_hits.store(0, Ordering::Relaxed);
        self.buffer_hits.store(0, Ordering::Relaxed);
    }
}

/// Builds this frame's occlusion volumes and occlusion buffer ahead of the scene cull, as the
/// reference's scene render does: the occluder volumes (`0x007cd850` at `0x0079a7a5`) and the
/// occlusion buffer (`0x0079a94b`-`0x0079a974`, filled per bucket at `0x00793760`).
#[allow(clippy::too_many_arguments)] // one Bevy system's full input set
pub fn build_occlusion_queries(
    camera: Query<(&GlobalTransform, &Projection), With<WorldCamera>>,
    live: Res<WorldLive>,
    view: Res<ViewDistance>,
    map: Option<Res<CurrentMap>>,
    rooms: SceneRooms,
    culling: Res<WorldCulling>,
    sort_portal: Res<SortPortalView>,
    wmos: Res<Assets<WmoModel>>,
    instances: Query<(Entity, &WmoPortalInstance)>,
    mut queries: ResMut<OcclusionQueries>,
) {
    // Only the world render runs the scene cull (`0x79a790` at `0x79aa56`/`0x79ab22`): a glue
    // screen builds nothing and clears the queries.
    if !live.0 || !sort_portal.cull_runs() {
        // Indoors with no exterior portal view the render clears the sort table (`0x79aa67`)
        // and never builds the volumes or fills the buffer.
        queries.clear();
        return;
    }
    let Ok((camera_tf, projection)) = camera.single() else {
        queries.clear();
        return;
    };
    let map_id = map.as_deref().map_or(0, |m| m.0);
    let Some(mut frame) = OcclusionFrame::new(camera_tf, projection, view.farclip, map_id) else {
        queries.clear();
        return;
    };
    frame.set_sort_portal(&sort_portal);
    // The resident areas ranked nearest first from the area of interest (`0x7b5950`), as the
    // chunk-lane ties read them.
    let sort_view = SortView::of_camera(camera_tf);
    let areas = rooms.area_order(&sort_view);
    queries.reset_counts();
    queries.build_volumes(&frame);
    // The map obj def walk `0x7b6110` runs in the render's scene-add pass (`0x7b63d5`) once a
    // def is prepared (`0x7b63e5`, its root read at `0x7b5d13`) and its group loaded
    // (`0x7b63ed`, `0x7d8411`); a static placement's def is never disabled (`0x7b63f6`).
    let wmo_segments = instances.iter().flat_map(|(_, inst)| {
        let model = wmos.get(&inst.handle);
        let def_flags = if model.is_some() { DEF_PREPARED } else { 0 };
        let matrix = inst.world_from_local;
        model.into_iter().flat_map(move |model| {
            model
                .group_occluder_segments
                .iter()
                .enumerate()
                .filter(move |(g, _)| {
                    let loaded = model.group_loaded.get(*g).copied().unwrap_or(false);
                    def_walk_queues_occluders(true, def_flags, loaded)
                })
                .flat_map(move |(_, segments)| {
                    segments.iter().map(move |&(a, b)| {
                        (
                            wmo_occluder_world_point(&matrix, a),
                            wmo_occluder_world_point(&matrix, b),
                        )
                    })
                })
        })
    });
    queries.build_buffer_with_occluders(&frame, rooms.map(), Some(&areas), culling.0, wmo_segments);
}

/// `WOW_OCCLUSION_STATS=1`: a line a frame of the occlusion build's counts, which the dev build
/// registers when the variable is set.
#[cfg(feature = "dev")]
pub(crate) fn stats_systems(app: &mut App) {
    app.add_systems(PostUpdate, trace_occlusion_stats.in_set(WorldWork::Render));
}

/// Logs the frame's occlusion build counts after the scene cull: the snapshots counted are the
/// height states the cull's queries materialized.
#[cfg(feature = "dev")]
fn trace_occlusion_stats(queries: Res<OcclusionQueries>, live: Res<WorldLive>) {
    if !live.0 {
        return;
    }
    info!(
        "occlusion: volumes {} ({} planes), {} chunks walked, {} chunk clips, {} occluder clips, {} snapshots",
        queries.volume_count(),
        queries.plane_count(),
        queries.chunks_walked(),
        queries.chunk_clips(),
        queries.occluder_clips(),
        queries.snapshot_count(),
    );
}

/// Registers the occlusion queries' resources and per-frame builder ahead of the scene cull.
pub(crate) fn plugin(app: &mut App) {
    app.init_resource::<WorldCulling>()
        .init_resource::<WorldLowDetail>()
        .init_resource::<OcclusionQueries>()
        .init_resource::<SortPortalView>()
        .add_systems(
            PostUpdate,
            build_occlusion_queries
                .in_set(WorldWork::Scene)
                .in_set(SceneQueries)
                .after(SceneModels)
                // The world render sets the viewport (`0x681f60` at `0x4f905a`) before the scene (`0x4f909f`).
                .after(bevy::camera::CameraUpdateSystems)
                .before(bevy::app::AnimationSystems)
                .before(benilla_world::doodad_anim::DoodadGateSet)
                .before(crate::scene_cull::SceneCullSet),
        );
}

#[cfg(test)]
mod builder_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{
        camera_at, high_chunk_at, high_map, leak_verts, projection, tall_map, NoHull,
    };
    use benilla_assets::coords::wow_to_bevy;

    fn frame_at(eye: [f32; 3], look: [f32; 3], map_id: u32) -> OcclusionFrame {
        let camera = camera_at(eye, look);
        OcclusionFrame::new(
            &camera,
            &projection(std::f32::consts::FRAC_PI_2, 1.0, 0.1, 1000.0),
            1000.0,
            map_id,
        )
        .expect("a perspective frame")
    }

    /// An empty volume list answers nothing occluded, as `0x7cce12` returns before the walk.
    #[test]
    fn an_empty_volume_list_occludes_nothing() {
        let volumes = OcclusionVolumes::default();
        assert!(volumes.is_empty());
        assert!(!volumes.query(Vec3::new(10.0, 0.0, 0.0), 1.0));
    }

    /// The volume add (`0x7cd4e0`) builds the pyramid from the eye through a polygon's edges and
    /// its cap: a point beyond the cap inside the cone is occluded, the eye side and a point
    /// outside an edge plane are not.
    #[test]
    fn a_volume_occludes_its_pyramid_and_not_the_eye_side() {
        let mut volumes = OcclusionVolumes::default();
        let quad = [
            [20.0, -10.0, -10.0],
            [20.0, 10.0, -10.0],
            [20.0, 10.0, 10.0],
            [20.0, -10.0, 10.0],
        ];
        volumes.add_volume(Vec3::ZERO, &quad, false, Vec3::X, 0.0);
        assert_eq!(volumes.len(), 1);
        assert!(
            volumes.query(Vec3::new(30.0, 0.0, 0.0), 0.5),
            "beyond the cap"
        );
        assert!(
            !volumes.query(Vec3::new(10.0, 0.0, 0.0), 0.5),
            "between the eye and the cap"
        );
        assert!(
            !volumes.query(Vec3::new(30.0, 20.0, 0.0), 0.5),
            "outside the cone's edge plane"
        );
    }

    /// The plane clip (`0x7f9650`) keeps the side past the view plane and inserts the
    /// intersections on its edges.
    #[test]
    fn clipping_a_polygon_to_the_view_plane_keeps_the_far_side() {
        let poly = [
            Vec3::new(5.0, -1.0, 0.0),
            Vec3::new(20.0, -1.0, 0.0),
            Vec3::new(20.0, 1.0, 0.0),
            Vec3::new(5.0, 1.0, 0.0),
        ];
        let mut out = [Vec3::ZERO; 32];
        let n = clip_to_plane(&poly, Vec3::X, -10.0, CLIP_EPS, true, &mut out);
        assert_eq!(n, 4);
        assert!(out[..n]
            .iter()
            .all(|p| (p.x - 10.0).abs() < 1e-4 || (p.x - 20.0).abs() < 1e-4));
        assert!(out[..n].iter().any(|p| (p.x - 10.0).abs() < 1e-4));
    }

    /// The volume add's portal-view branch (`0x7cd4e0`) clips the polygon to the view plane at
    /// the portal depth and builds edge planes from the clipped outline.
    #[test]
    fn a_portal_clipped_volume_drops_the_cone_through_the_clipped_part() {
        let eye = Vec3::ZERO;
        let quad = [
            [5.0, -10.0, -10.0],
            [20.0, 10.0, -10.0],
            [20.0, 10.0, 10.0],
            [5.0, -10.0, 10.0],
        ];
        let mut whole = OcclusionVolumes::default();
        whole.add_volume(eye, &quad, false, Vec3::X, 10.0);
        let mut clipped = OcclusionVolumes::default();
        clipped.add_volume(eye, &quad, true, Vec3::X, 10.0);
        assert_eq!(whole.len(), 1);
        assert_eq!(clipped.len(), 1);
        let p = Vec3::new(30.0, -30.0, 0.0);
        assert!(whole.query(p, 0.0), "the unclipped cone reaches it");
        assert!(!clipped.query(p, 0.0), "the clipped cone does not");
        assert!(clipped.query(Vec3::new(30.0, 0.0, 0.0), 0.0));
    }

    /// The volume add (`0x7cd4e0`) has no vertex-count limit: a polygon of 24 vertices builds its
    /// pyramid unclipped and through the portal-view clip (`0x7cd5fd` allocates for twice the
    /// count), and a clipped outline past 16 vertices keeps all its edge planes.
    #[test]
    fn a_volume_with_more_than_16_vertices_builds_its_pyramid() {
        let ring: Vec<[f32; 3]> = (0..24)
            .map(|k| {
                let a = std::f32::consts::TAU * k as f32 / 24.0;
                [20.0, 10.0 * a.cos(), 10.0 * a.sin()]
            })
            .collect();
        let mut whole = OcclusionVolumes::default();
        whole.add_volume(Vec3::ZERO, &ring, false, Vec3::X, 0.0);
        assert_eq!(whole.len(), 1, "a 24-vertex polygon is added");
        assert!(
            whole.query(Vec3::new(30.0, 0.0, 0.0), 0.5),
            "beyond the cap"
        );
        assert!(!whole.query(Vec3::new(10.0, 0.0, 0.0), 0.5), "eye side");
        let crossing: Vec<[f32; 3]> = (0..24)
            .map(|k| {
                let a = std::f32::consts::TAU * k as f32 / 24.0;
                [15.0 + 7.0 * a.cos(), 15.0 * a.sin(), 5.0]
            })
            .collect();
        let mut clipped = OcclusionVolumes::default();
        clipped.add_volume(Vec3::ZERO, &crossing, true, Vec3::X, 10.0);
        assert_eq!(clipped.len(), 1, "the clipped 24-vertex outline is added");
        assert!(
            clipped.plane_count() > 16,
            "the clipped outline keeps its planes"
        );
    }

    fn set_tables(
        queries: &mut OcclusionQueries,
        volumes: Vec<VolumeDef>,
        world_occluders: Vec<WorldOccluderDef>,
    ) {
        queries.set_tables(
            Box::leak(volumes.into_boxed_slice()),
            Box::leak(world_occluders.into_boxed_slice()),
        );
    }

    fn empty_tables(queries: &mut OcclusionQueries) {
        set_tables(queries, Vec::new(), Vec::new());
    }

    /// A vertical quad wall at `x`, spanning y and z in [-10, 10].
    fn wall_volume(map_id: u32, x: f32) -> VolumeDef {
        VolumeDef {
            map_id,
            flags: 0,
            verts: leak_verts(&[
                [x, -10.0, -10.0],
                [x, -10.0, 10.0],
                [x, 10.0, 10.0],
                [x, 10.0, -10.0],
            ]),
        }
    }

    fn wall_tables(queries: &mut OcclusionQueries, map_id: u32) {
        set_tables(queries, vec![wall_volume(map_id, 0.0)], Vec::new());
    }

    /// A point `k` yd along the wall normal from the wall at x = 0.
    fn off_wall(k: f32) -> Vec3 {
        Vec3::new(-k, 0.0, 0.0)
    }

    /// The frame between the wall of `wall_tables` and `k` yd off it, looking along
    /// `dir` times its normal.
    fn wall_frame(k: f32, dir: f32, map_id: u32) -> OcclusionFrame {
        let eye = off_wall(k);
        frame_at(eye.to_array(), [-dir, 0.0, 0.0], map_id)
    }

    /// The volume-list build (`0x7cd850`) builds the map's static volumes through the camera's
    /// frustum (`0x7cd8d0` culls the bounds out of view), and none for a map with no volume.
    #[test]
    fn the_static_volumes_build_for_the_map_in_view() {
        let volumes = || {
            vec![
                wall_volume(571, 0.0),
                wall_volume(571, -100.0),
                wall_volume(0, 0.0),
            ]
        };
        let on_map = volumes().iter().filter(|d| d.map_id == 571).count();
        let camera = camera_at([-60.0, 0.0, 0.0], [1.0, 0.0, 0.0]);
        let proj = projection(std::f32::consts::FRAC_PI_2, 1.0, 0.1, 772.0);
        let frame = OcclusionFrame::new(&camera, &proj, 772.0, 571).expect("a perspective frame");
        let mut queries = OcclusionQueries::default();
        set_tables(&mut queries, volumes(), Vec::new());
        queries.build_volumes(&frame);
        assert!(queries.volume_count() > 0, "map 571's volumes are in view");
        assert!(
            queries.volume_count() < on_map,
            "the frustum culls map 571's volumes out of view"
        );
        assert!(queries.volumes_occlude(Vec3::new(10.0, 0.0, 0.0), 0.5));
        let other = OcclusionFrame::new(&camera, &proj, 772.0, 999).expect("a perspective frame");
        let mut none = OcclusionQueries::default();
        set_tables(&mut none, volumes(), Vec::new());
        none.build_volumes(&other);
        assert_eq!(none.volume_count(), 0);
        assert!(!none.volumes_occlude(Vec3::new(10.0, 0.0, 0.0), 0.5));
    }

    #[test]
    fn the_buffer_query_checks_its_limits() {
        let mut b = OcclusionBuffer::default();
        b.heights.fill(10.0);
        // Behind the 50 yd depth floor only flag 0x8 tests.
        assert!(!b.query(Vec3::new(0.0, 0.0, 40.0), 0.5, 0));
        assert!(b.query(Vec3::new(0.0, 0.0, 40.0), 0.5, 8));
        // A radius under 2^-22 is not tested.
        assert!(!b.query(Vec3::new(0.0, 0.0, 100.0), 0.0, 0));
        // Looking near straight up or down disables the buffer.
        b.cam_vec = Vec3::new(0.0, 0.0, 0.95);
        assert!(!b.query(Vec3::new(0.0, 0.0, 100.0), 0.5, 0));
        b.cam_vec = Vec3::ZERO;
        // At or below every column is occluded; above one column is not.
        assert!(b.query(Vec3::new(0.0, 0.0, 100.0), 0.5, 0));
        b.heights.fill(0.0);
        assert!(!b.query(Vec3::new(0.0, 0.0, 100.0), 0.5, 0));
        // The box overload shares the height test.
        b.heights.fill(10.0);
        assert!(b.query_box(Vec3::new(-1.0, -1.0, 100.0), Vec3::new(1.0, 1.0, 102.0), 0));
        b.heights.fill(0.0);
        assert!(!b.query_box(Vec3::new(-1.0, -1.0, 100.0), Vec3::new(1.0, 1.0, 102.0), 0));
    }

    /// A tile of hills with a lake layer in every third chunk, some deep under its terrain.
    fn hilly_map() -> FacetMap {
        let chunks: Vec<_> = (0..256u32)
            .map(|i| {
                let mut chunk = high_chunk_at(0, i & 0xf, i >> 4);
                chunk.base_z = ((i * 37) % 11) as f32 * 20.0 - 100.0;
                if i % 3 == 0 {
                    let level = chunk.base_z - ((i * 13) % 7) as f32 * 40.0;
                    chunk.liquid_grids = vec![benilla_formats::ChunkLiquidGrid {
                        kind: 1,
                        cells: None,
                        x_offset: 0,
                        y_offset: 0,
                        width: 8,
                        height: 8,
                        exists: vec![true; 64],
                        heights: vec![level; 81],
                        min_height: level,
                        max_height: level + 5.0,
                    }];
                }
                chunk
            })
            .collect();
        let mut map = FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &chunks, &[], &[], None, &NoHull);
        map
    }

    /// Passing over a block outside the frustum leaves the walk (`0x7d6bf0`) what testing each of
    /// its chunks and liquid layers leaves it, wherever the camera looks.
    #[test]
    fn a_block_passed_over_holds_nothing_the_walk_would_link() {
        let (map, mut each) = (hilly_map(), hilly_map());
        each.open_blocks();
        let linked = |map: &FacetMap, frame: &OcclusionFrame| {
            let mut buffer = OcclusionBuffer::default();
            buffer.gather_tile(frame, map, 31, 31);
            let chunks: Vec<_> = buffer
                .chunk_buckets
                .iter()
                .enumerate()
                .flat_map(|(b, l)| l.iter().map(move |c| (b, c.chunk_x, c.chunk_y)))
                .collect();
            let liquids: Vec<_> = buffer
                .touched_liquid
                .iter()
                .map(|&i| (i, buffer.liquid_chunks[i as usize]))
                .collect();
            (chunks, liquids)
        };
        let (mut chunks, mut liquids) = (0, 0);
        for turn in 0..48u32 {
            let (sin, cos) = (turn as f32 * 0.131).sin_cos();
            for pitch in [-1.2f32, -0.3, 0.0, 0.4] {
                let look = [cos * pitch.cos(), sin * pitch.cos(), pitch.sin()];
                let frame = frame_at([260.0, 270.0, 40.0], look, 571);
                let got = linked(&map, &frame);
                assert_eq!(got, linked(&each, &frame), "looking {look:?}");
                chunks += got.0.len();
                liquids += got.1.len();
            }
        }
        assert!(chunks > 0 && liquids > 0, "the walk linked both kinds");
        assert!(chunks < 48 * 4 * 256, "and the camera left some out");
    }

    /// A terrain chunk ahead of the camera fills the buffer (`0x7cfb10` -> `0x78f6a0`), occluding
    /// a low sphere behind it and not a high one; the buffer starts clear and a holed strip
    /// clears the columns it spans unless an occluder marked them.
    #[test]
    fn a_terrain_strip_fills_the_buffer_behind_it() {
        let frame = frame_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571);
        let low = Vec3::new(160.0, 116.0, 0.0);
        let high = Vec3::new(160.0, 116.0, 80.0);
        let mut empty = OcclusionQueries::default();
        empty_tables(&mut empty);
        empty.build(&frame, None, None, true);
        assert!(
            !empty.buffer_occludes(low, 0.5),
            "no terrain, nothing occluded"
        );
        let mut queries = OcclusionQueries::default();
        empty_tables(&mut queries);
        let map = high_map(0);
        queries.build(&frame, Some(&map), None, true);
        assert!(queries.chunk_clips() > 0, "the chunk strips were clipped");
        assert!(
            queries.buffer_occludes(low, 0.5),
            "the low sphere is behind the ridge"
        );
        assert!(
            !queries.buffer_occludes(high, 0.5),
            "the high sphere clears it"
        );
        let mut holed = OcclusionQueries::default();
        empty_tables(&mut holed);
        let map = high_map(1);
        holed.build(&frame, Some(&map), None, true);
        assert!(
            !holed.buffer_occludes(low, 0.5),
            "holes clear the strip's columns"
        );
    }

    /// The def walk `0x7b6110` queues a group's occluders only in the scene-add pass (`0x7b63d5`),
    /// for a prepared def (`0x7b63e5`), a loaded group (`0x7b63ed`) and a def not disabled
    /// (`0x7b63f6`), transforming each segment's endpoints through the def matrix (`0x7b643e`).
    #[test]
    fn the_def_walk_gates_the_occluder_queue() {
        let segments = [([1.0f32, 0.0, 2.0], [3.0, 0.0, 4.0])];
        let queue = |add_to_scene, def_flags, group_loaded, matrix: Affine3A| {
            let mut out = Vec::new();
            queue_group_occluders(
                add_to_scene,
                def_flags,
                group_loaded,
                &matrix,
                &segments,
                |a, b| out.push((a, b)),
            );
            out
        };
        let identity = Affine3A::IDENTITY;
        assert_eq!(
            queue(true, DEF_PREPARED, true, identity),
            vec![(Vec3::new(1.0, 0.0, 2.0), Vec3::new(3.0, 0.0, 4.0))],
            "a prepared loaded def in the scene-add pass queues its segment"
        );
        let moved = Affine3A::from_translation(wow_to_bevy([10.0, 0.0, 0.0]));
        assert_eq!(
            queue(true, DEF_PREPARED, true, moved),
            vec![(Vec3::new(11.0, 0.0, 2.0), Vec3::new(13.0, 0.0, 4.0))],
            "the def matrix places the segment"
        );
        assert!(
            queue(false, DEF_PREPARED, true, identity).is_empty(),
            "0x7b63d5 add-to-scene off"
        );
        assert!(
            queue(true, 0, true, identity).is_empty(),
            "0x7b63e5 prepared clear"
        );
        assert!(
            queue(true, DEF_PREPARED | DEF_DISABLED, true, identity).is_empty(),
            "0x7b63f6 disabled set"
        );
        assert!(
            queue(true, DEF_PREPARED, false, identity).is_empty(),
            "0x7b63ed group unloaded"
        );
    }

    /// The world occluders on map 571 (`0x7cc810`) split into buckets (`0x7927e0`) and fill the
    /// buffer (`0x78f900`), occluding a low sphere behind a wall segment.
    #[test]
    fn the_world_occluders_fill_the_buffer() {
        let frame = frame_at([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571);
        let mut queries = OcclusionQueries::default();
        set_tables(
            &mut queries,
            Vec::new(),
            vec![WorldOccluderDef {
                map_id: 571,
                depth: -10.0,
                verts: leak_verts(&[[60.0, -20.0, 5.0], [60.0, 20.0, 5.0]]),
            }],
        );
        queries.build(&frame, None, None, true);
        assert!(
            queries.occluder_clips() > 0,
            "the world segments were clipped"
        );
        let low = Vec3::new(70.0, 0.0, 0.0);
        let high = Vec3::new(70.0, 0.0, 20.0);
        assert!(queries.buffer_occludes(low, 0.5));
        assert!(!queries.buffer_occludes(high, 0.5));
        assert!(queries.buffer_box_occludes(low - Vec3::splat(0.5), low + Vec3::splat(0.5), 0));
        assert!(!queries.buffer_box_occludes(high - Vec3::splat(0.5), high + Vec3::splat(0.5), 0));
    }

    /// The object cull of distance bucket k reads the buffer before bucket k's fill (`0x793060`
    /// at `0x79a806` precedes `0x793760` at `0x79a836`): a hole-free ridge whose near corner is
    /// 150 yd off (bucket 4) and far corner 183 yd off (bucket 5) is linked by its far corner
    /// (`0x799eff`-`0x799f5e`), so a low sphere 110 yd off reads it as clear at buckets 3, 4 and
    /// 5, sees it at bucket 6, and the finished buffer holds it.
    #[test]
    fn the_object_cull_reads_the_buffer_as_of_its_bucket() {
        let frame = frame_at([-50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571);
        let map = high_map(0);
        let mut queries = OcclusionQueries::default();
        empty_tables(&mut queries);
        queries.build(&frame, Some(&map), None, true);
        assert!(queries.chunk_clips() > 0, "the ridge filled the buffer");
        let low = Vec3::new(60.0, 116.0, 0.0);
        assert!(
            queries.buffer_occludes(low, 0.5),
            "the finished buffer holds it"
        );
        for b in [3, 4, 5] {
            assert!(
                !queries.buffer_occludes_in_bucket(low, 0.5, b),
                "bucket {b} is culled before the ridge's far-corner bucket 5 fills"
            );
        }
        assert!(
            queries.buffer_occludes_in_bucket(low, 0.5, 6),
            "a bucket past the ridge's fill reads it"
        );
    }

    /// The buffer fill's chunk culls (`0x799df5`, `0x799e60`) test against the sort-table cull's
    /// frustum, narrowed indoors to the portal-view rect (`0x790af0` at `0x79a7d6`): a rect
    /// beside the ridge rejects the chunk the camera frustum keeps, so nothing fills the buffer.
    #[test]
    fn the_buffer_chunk_cull_uses_the_sort_portal_frustum() {
        let map = high_map(0);
        let mut outdoor = OcclusionQueries::default();
        empty_tables(&mut outdoor);
        outdoor.build(
            &frame_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571),
            Some(&map),
            None,
            true,
        );
        assert!(
            outdoor.chunk_clips() > 0,
            "the camera frustum keeps the ridge"
        );
        let mut frame = frame_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571);
        frame.set_sort_portal(&SortPortalView {
            inside: true,
            view_depth: 0.0,
            rect: [0.0, 0.0, 0.2, 1.0],
        });
        let mut indoor = OcclusionQueries::default();
        empty_tables(&mut indoor);
        indoor.build(&frame, Some(&map), None, true);
        assert_eq!(
            indoor.chunk_clips(),
            0,
            "the narrowed sort frustum rejects the ridge outside the portal rect"
        );
        assert!(
            !indoor.buffer_occludes(Vec3::new(160.0, 116.0, 0.0), 0.5),
            "an empty buffer occludes nothing"
        );
    }

    /// A chunk whose doodad raises its box top is rejected by the terrain-box cull
    /// (`0x799e60`) against the narrowed sort frustum, though its chunk box passes `0x799df5`.
    #[test]
    fn the_terrain_box_cull_uses_the_sort_portal_frustum() {
        let map = tall_map();
        let mut frame = frame_at([0.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571);
        // Screen y in [0.8, 1.0] (NDC y [0.6, 1.0]): the chunk box (z <= 90 over x 100..133)
        // reaches NDC y 0.9, the terrain box (z <= 50) only 0.5.
        frame.set_sort_portal(&SortPortalView {
            inside: true,
            view_depth: 0.0,
            rect: [0.0, 0.8, 1.0, 1.0],
        });
        let mut queries = OcclusionQueries::default();
        empty_tables(&mut queries);
        queries.build(&frame, Some(&map), None, true);
        assert_eq!(
            queries.chunk_clips(),
            0,
            "the terrain box falls outside the portal rect and fills nothing"
        );
    }

    /// The chunk volume query (`0x799e06`) takes the chunk's stored sphere (`0x799e02` at
    /// +0x3c/+0x48), which `0x7c5220` builds from the terrain box (`0x7c53c3`-`0x7c5434`) before
    /// doodads raise the chunk box (`0x7b4fa0` at +0x60): a tall doodad's raised sphere crosses
    /// the volume's cap while the terrain sphere stays inside, so the chunk is rejected and fills
    /// no columns.
    #[test]
    fn the_chunk_volume_cull_uses_the_terrain_sphere() {
        let frame = frame_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571);
        let map = tall_map();
        assert!(
            map.chunk_terrain_box(508, 508).is_some(),
            "the terrain box is stored with the chunk"
        );
        let terrain_center = wow(map.chunk_sphere(508, 508).expect("the stored sphere"));
        let terrain_radius = map
            .chunk_sphere_radius(508, 508)
            .expect("the stored sphere radius");
        let raised = map.chunk_box(508, 508).expect("the raised chunk box");
        let (rlo, rhi) = (wow(raised.min), wow(raised.max));
        let raised_center = (rlo + rhi) * 0.5;
        let raised_radius = (rhi - raised_center).length();
        // The volume's cap stands 40 yd ahead of the eye (x = 90) and is wide enough to hold both
        // spheres on its side planes.
        let mut queries = OcclusionQueries::default();
        set_tables(
            &mut queries,
            vec![VolumeDef {
                map_id: 571,
                flags: 0,
                verts: leak_verts(&[
                    [90.0, -200.0, -300.0],
                    [90.0, 432.0, -300.0],
                    [90.0, 432.0, 300.0],
                    [90.0, -200.0, 300.0],
                ]),
            }],
            Vec::new(),
        );
        queries.build(&frame, Some(&map), None, true);
        assert_eq!(queries.volume_count(), 1, "the volume is in view");
        assert!(
            queries.volumes_occlude(terrain_center, terrain_radius),
            "the terrain sphere is wholly past the cap"
        );
        assert!(
            !queries.volumes_occlude(raised_center, raised_radius),
            "the doodad-raised sphere crosses the cap"
        );
        assert_eq!(
            queries.chunk_clips(),
            0,
            "the terrain sphere rejects the chunk: nothing fills"
        );
        assert!(
            !queries.buffer_occludes(Vec3::new(160.0, 116.0, 0.0), 0.5),
            "the empty buffer occludes nothing"
        );
        let mut clear = OcclusionQueries::default();
        empty_tables(&mut clear);
        clear.build(&frame, Some(&map), None, true);
        assert!(
            clear.chunk_clips() > 0,
            "without the volume the tall chunk fills the buffer"
        );
        assert!(clear.buffer_occludes(Vec3::new(160.0, 116.0, 0.0), 0.5));
    }

    /// The volume-list build (`0x7cd850`) adds a volume only for the frame's map (`0x7cd8b6`) and
    /// only when the frustum keeps its bounds (`0x7cd8d0`); with none added the query returns
    /// before the walk (`0x7cce12`) and occludes nothing.
    #[test]
    fn the_volume_build_keeps_its_map_and_frustum_and_an_empty_list_occludes_nothing() {
        let behind = off_wall(40.0);
        let mut seen = OcclusionQueries::default();
        wall_tables(&mut seen, 0);
        seen.build(&wall_frame(-60.0, 1.0, 0), None, None, true);
        assert_eq!(seen.volume_count(), 1, "the map 0 wall in view is added");
        assert!(
            seen.volumes_occlude(behind, 1.0),
            "behind the wall is occluded"
        );
        let mut other_map = OcclusionQueries::default();
        wall_tables(&mut other_map, 0);
        other_map.build(&wall_frame(-60.0, 1.0, 1), None, None, true);
        assert_eq!(other_map.volume_count(), 0, "another map adds nothing");
        assert!(!other_map.volumes_occlude(behind, 1.0));
        let mut back = OcclusionQueries::default();
        wall_tables(&mut back, 0);
        back.build(&wall_frame(-200.0, 1.0, 0), None, None, true);
        assert_eq!(back.volume_count(), 1, "from 200 yd facing it, still added");
        let mut away = OcclusionQueries::default();
        wall_tables(&mut away, 0);
        away.build(&wall_frame(-200.0, -1.0, 0), None, None, true);
        assert_eq!(away.volume_count(), 0, "a wall behind the camera is culled");
        assert!(!away.volumes_occlude(behind, 1.0));
    }

    /// The volume query (`0x7cce00`) occludes a sphere only when every plane keeps it with its
    /// radius added (`n · c + d + r <= 0`): a sphere reaching back across the wall is not occluded.
    #[test]
    fn a_sphere_reaching_across_a_volume_plane_is_not_occluded() {
        let mut queries = OcclusionQueries::default();
        wall_tables(&mut queries, 0);
        queries.build(&wall_frame(-60.0, 1.0, 0), None, None, true);
        let behind = off_wall(10.0);
        assert!(
            queries.volumes_occlude(behind, 5.0),
            "fully behind the wall"
        );
        assert!(
            !queries.volumes_occlude(behind, 15.0),
            "a radius past the wall plane reaches the eye side"
        );
        assert!(
            queries.occludes(behind, 5.0),
            "the cull's query asks the volumes"
        );
    }

    /// The combined sphere occlude asks the volume query (`0x7cce00`) and, only when it misses,
    /// the buffer query (`0x78fc40`): each query asked counts once (`query_counts`).
    #[test]
    fn the_combined_occlude_counts_each_query_it_asks() {
        let mut queries = OcclusionQueries::default();
        wall_tables(&mut queries, 0);
        queries.build(&wall_frame(-60.0, 1.0, 0), None, None, true);
        queries.reset_counts();
        assert!(
            !queries.occludes(Vec3::new(30.0, 0.0, 0.0), 1.0),
            "between the eye and the wall: clear"
        );
        assert_eq!(
            queries.query_counts(),
            (2, 0, 0),
            "the volume query missed, so the buffer query was asked too"
        );
        queries.reset_counts();
        assert!(
            queries.occludes(off_wall(10.0), 1.0),
            "past the wall: the volume query hits"
        );
        assert_eq!(
            queries.query_counts(),
            (1, 1, 0),
            "a volume hit short-circuits before the buffer query"
        );
    }

    /// The volume add flips every plane when the eye is on the cap's inner side (`0x7cd7bd`,
    /// `0x7cd7e0`): from either side of the wall the far side is occluded and the eye side is not.
    #[test]
    fn a_volume_occludes_the_far_side_from_either_side_of_its_wall() {
        for (eye_k, dir) in [(-60.0, 1.0), (60.0, -1.0)] {
            let mut queries = OcclusionQueries::default();
            wall_tables(&mut queries, 0);
            queries.build(&wall_frame(eye_k, dir, 0), None, None, true);
            assert_eq!(queries.volume_count(), 1);
            let far = off_wall(-eye_k * 0.5);
            let near = off_wall(eye_k * 0.5);
            assert!(
                queries.volumes_occlude(far, 1.0),
                "eye at {eye_k}: past the wall"
            );
            assert!(
                !queries.volumes_occlude(near, 1.0),
                "eye at {eye_k}: between the eye and the wall"
            );
        }
    }

    /// The sphere buffer query (`0x78fc40`) tests nothing nearer than 50 yd without flag `0x8`
    /// (`0x78fce4`): a low sphere 45 yd off inside the ridge is not occluded, one 80 yd off behind
    /// it is.
    #[test]
    fn the_buffer_leaves_a_sphere_nearer_than_50_yards_unoccluded() {
        let frame = frame_at([80.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571);
        let map = high_map(0);
        let mut queries = OcclusionQueries::default();
        empty_tables(&mut queries);
        queries.build(&frame, Some(&map), None, true);
        assert!(queries.chunk_clips() > 0, "the ridge filled the buffer");
        assert!(
            !queries.buffer_occludes(Vec3::new(125.0, 116.0, 0.0), 0.5),
            "45 yd off: under the depth floor"
        );
        assert!(
            queries.buffer_occludes(Vec3::new(160.0, 116.0, 0.0), 0.5),
            "80 yd off: behind the ridge"
        );
        assert!(queries.occludes(Vec3::new(160.0, 116.0, 0.0), 0.5));
        assert!(!queries.occludes(Vec3::new(125.0, 116.0, 0.0), 0.5));
    }

    /// The buffer's chunk walk (`0x7c3e70` at the blocks `0x7d6ccc` keeps) visits only the chunks
    /// in the frustum: a chunk behind the camera is not gathered and raises nothing.
    #[test]
    fn a_chunk_the_chunk_walk_does_not_reach_does_not_raise_the_buffer() {
        let frame = frame_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571);
        let low = Vec3::new(160.0, 116.0, 0.0);
        let mut both = FacetMap::new(false, |_, _| true);
        both.insert_tile(
            31,
            31,
            &[high_chunk_at(0, 12, 12), high_chunk_at(0, 12, 15)],
            &[],
            &[],
            None,
            &NoHull,
        );
        let mut queries = OcclusionQueries::default();
        empty_tables(&mut queries);
        queries.build(&frame, Some(&both), None, true);
        assert_eq!(
            queries.chunks_walked(),
            1,
            "only the chunk ahead of the camera enters the walk"
        );
        assert_eq!(queries.chunk_clips(), 2, "only its two edge strips clip");
        assert!(queries.buffer_occludes(low, 0.5));
        let mut behind_only = FacetMap::new(false, |_, _| true);
        behind_only.insert_tile(31, 31, &[high_chunk_at(0, 12, 15)], &[], &[], None, &NoHull);
        let mut empty = OcclusionQueries::default();
        empty_tables(&mut empty);
        empty.build(&frame, Some(&behind_only), None, true);
        assert_eq!(empty.chunks_walked(), 0);
        assert_eq!(empty.chunk_clips(), 0);
        assert!(!empty.buffer_occludes(low, 0.5));
    }

    /// The build copies no heights for a bucket nothing queries: a state is materialized on the
    /// first query that reads it, shared by every later bucket of the same state, and a state no
    /// query reads is never copied.
    #[test]
    fn a_build_copies_no_snapshot_until_a_bucket_is_queried() {
        let frame = frame_at([-50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571);
        let map = high_map(0);
        let mut queries = OcclusionQueries::default();
        empty_tables(&mut queries);
        queries.build(&frame, Some(&map), None, true);
        assert_eq!(
            queries.snapshot_count(),
            0,
            "no bucket has been queried: the build copies no heights"
        );
        let low = Vec3::new(160.0, 116.0, 0.0);
        assert!(
            !queries.buffer_occludes_in_bucket(low, 0.5, 4),
            "bucket 4 is below the ridge's fill: empty heights"
        );
        assert_eq!(
            queries.snapshot_count(),
            1,
            "the empty state is copied once on its first query"
        );
        assert!(!queries.buffer_occludes_in_bucket(low, 0.5, 1));
        assert_eq!(
            queries.snapshot_count(),
            1,
            "bucket 1 shares bucket 4's empty state: no second copy"
        );
        assert!(
            queries.buffer_occludes_in_bucket(low, 0.5, 6),
            "bucket 6 reads the ridge's fill at bucket 5"
        );
        assert_eq!(
            queries.snapshot_count(),
            2,
            "the raised state is copied once on its first query"
        );
        assert!(queries.buffer_occludes_in_bucket(low, 0.5, 20));
        assert_eq!(
            queries.snapshot_count(),
            2,
            "bucket 20 shares bucket 6's raised state: no second copy"
        );
        // Culling off (`showCull`): a bucket query rejects before it reads any heights.
        queries.build(&frame, Some(&map), None, false);
        assert!(!queries.buffer_occludes_in_bucket(low, 0.5, 20));
        assert_eq!(
            queries.snapshot_count(),
            0,
            "no heights were read: nothing materialized"
        );
    }

    /// A bucket's heights are the fills of the buckets below it (`0x79a806` before `0x79a836`),
    /// shared by every bucket whose preceding fills changed no height: the ridge fills at bucket
    /// 5, so buckets 0..=5 share the empty state and buckets 6..=63 the raised one, and each
    /// state is copied only when a query reads it; a frame whose fills change nothing has one.
    #[test]
    fn a_bucket_with_no_new_fill_shares_the_previous_snapshot() {
        let frame = frame_at([-50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571);
        let map = high_map(0);
        let mut queries = OcclusionQueries::default();
        empty_tables(&mut queries);
        queries.build(&frame, Some(&map), None, true);
        {
            let buffer = &queries.buffer;
            for b in 1..=5u8 {
                assert_eq!(
                    buffer.bucket_snapshot[b as usize], buffer.bucket_snapshot[0],
                    "bucket {b} has no fill before it: it shares the empty state"
                );
            }
            for b in 7..64u8 {
                assert_eq!(
                    buffer.bucket_snapshot[b as usize], buffer.bucket_snapshot[6],
                    "bucket {b} has no fill between it and bucket 6: it shares the raised state"
                );
            }
            assert_ne!(
                buffer.bucket_snapshot[5], buffer.bucket_snapshot[6],
                "the ridge's fill at bucket 5 starts a new state for bucket 6"
            );
        }
        assert_eq!(queries.snapshot_count(), 0, "nothing copied before a query");
        let probe = Vec3::new(160.0, 116.0, 0.0);
        assert!(!queries.buffer_occludes_in_bucket(probe, 0.5, 2));
        assert!(queries.buffer_occludes_in_bucket(probe, 0.5, 8));
        assert_eq!(
            queries.snapshot_count(),
            2,
            "the empty and the raised heights"
        );
        assert!(!queries.buffer_occludes_in_bucket(probe, 0.5, 4));
        assert!(queries.buffer_occludes_in_bucket(probe, 0.5, 63));
        assert_eq!(
            queries.snapshot_count(),
            2,
            "buckets sharing a state copy nothing more"
        );
        // No terrain and no occluders: nothing changed any column, so every bucket shares one.
        queries.build(&frame, None, None, true);
        assert!(queries
            .buffer
            .bucket_snapshot
            .iter()
            .all(|&i| i == queries.buffer.bucket_snapshot[0]));
        assert_eq!(
            queries.snapshot_count(),
            0,
            "a new frame carries no snapshot from the last"
        );
        assert!(!queries.buffer_occludes_in_bucket(probe, 0.5, 20));
        assert_eq!(queries.snapshot_count(), 1, "no fill: one shared state");
    }

    /// A query at bucket `b` reads exactly the fills of buckets `< b`: two occluder segments fill
    /// buckets 3 and 5 (`0x7927e0`), the low wall at 3 and the high wall at 5; a sphere at z 10
    /// is clear of the low wall and occluded only from bucket 6 on, once the high wall's fill is
    /// in its snapshot.
    #[test]
    fn a_query_at_a_bucket_sees_exactly_the_fills_of_buckets_below_it() {
        let frame = frame_at([-50.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571);
        let mut queries = OcclusionQueries::default();
        set_tables(
            &mut queries,
            Vec::new(),
            vec![
                WorldOccluderDef {
                    map_id: 571,
                    depth: 0.0,
                    verts: leak_verts(&[[60.0, -100.0, 2.0], [60.0, 100.0, 2.0]]),
                },
                WorldOccluderDef {
                    map_id: 571,
                    depth: 0.0,
                    verts: leak_verts(&[[120.0, -100.0, 50.0], [120.0, 100.0, 50.0]]),
                },
            ],
        );
        queries.build(&frame, None, None, true);
        assert_eq!(queries.occluder_clips(), 2, "both segments fill the buffer");
        let sphere = Vec3::new(160.0, 0.0, 10.0);
        assert!(
            queries.buffer_occludes(sphere, 0.5),
            "the finished buffer holds the high wall"
        );
        for b in 0..=5u8 {
            assert!(
                !queries.buffer_occludes_in_bucket(sphere, 0.5, b),
                "bucket {b} is culled before the high wall's fill at bucket 5"
            );
        }
        for b in 6..=10u8 {
            assert!(
                queries.buffer_occludes_in_bucket(sphere, 0.5, b),
                "bucket {b} reads the high wall's fill at bucket 5"
            );
        }
        let idx = |b: usize| queries.buffer.bucket_snapshot[b];
        assert_eq!(idx(0), idx(3), "buckets 0..=3 share the empty snapshot");
        assert_eq!(
            idx(4),
            idx(5),
            "buckets 4..=5 share the low wall's snapshot"
        );
        assert_eq!(
            idx(6),
            idx(63),
            "buckets 6..=63 share the high wall's snapshot"
        );
        assert_ne!(idx(3), idx(4));
        assert_ne!(idx(5), idx(6));
        assert_eq!(queries.snapshot_count(), 3, "empty, low wall, high wall");
    }

    /// The terrain chunk cull (`0x799d40`) keeps the chunk past its box frustum (`0x799df5`), its
    /// stored sphere against the volumes (`0x799e06`) and its box against the buffer (`0x799e18`),
    /// lists it in the render-chunk list (`0x799e80`-`0x799ee2`) and links it into the fill lists
    /// (`0x799ef3`-`0x799f5e`); the buffer fill (`0x793760`) reads only those links.
    #[test]
    fn the_chunk_cull_lists_render_chunks_and_feeds_the_fill_only_from_its_kept_links() {
        let frame = frame_at([50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571);
        let map = high_map(0);
        let mut queries = OcclusionQueries::default();
        empty_tables(&mut queries);
        queries.build(&frame, Some(&map), None, true);
        assert_eq!(
            queries.chunk_kept_bucket(508, 508),
            Some(1),
            "the chunk is kept in bucket 1"
        );
        assert!(
            queries.render_chunks().contains(&RenderChunk {
                chunk_x: 508,
                chunk_y: 508
            }),
            "the kept chunk with holes left enters the render-chunk list"
        );
        assert!(queries.chunk_clips() > 0, "the kept chunk fills the buffer");
        // A chunk the first triple rejects is not kept and the fill never sees it.
        let mut rejected = OcclusionQueries::default();
        set_tables(
            &mut rejected,
            vec![VolumeDef {
                map_id: 571,
                flags: 0,
                verts: leak_verts(&[
                    [90.0, -200.0, -300.0],
                    [90.0, 432.0, -300.0],
                    [90.0, 432.0, 300.0],
                    [90.0, -200.0, 300.0],
                ]),
            }],
            Vec::new(),
        );
        rejected.build(&frame, Some(&tall_map()), None, true);
        assert_eq!(
            rejected.chunk_kept_bucket(508, 508),
            None,
            "the volume query rejects the chunk"
        );
        assert!(
            rejected.render_chunks().is_empty(),
            "a chunk the volumes reject is not in the render-chunk list"
        );
        assert_eq!(rejected.chunk_clips(), 0, "and the fill skips it");
        // A far flat chunk behind the ridge is rejected by the box buffer query (`0x799e18`) in
        // its own bucket's heights: not kept, not listed, and it fills nothing.
        let mut both = FacetMap::new(false, |_, _| true);
        let ridge = high_chunk_at(0, 12, 12);
        let mut far = high_chunk_at(0, 12, 10);
        far.mcvt = vec![0.0; 145];
        both.insert_tile(31, 31, &[ridge, far], &[], &[], None, &NoHull);
        let frame = frame_at([-50.0, 116.0, 0.0], [1.0, 0.0, 0.0], 571);
        let mut occluded = OcclusionQueries::default();
        empty_tables(&mut occluded);
        occluded.build(&frame, Some(&both), None, true);
        assert!(
            occluded.chunk_kept_bucket(508, 508).is_some(),
            "the near ridge is kept"
        );
        assert_eq!(
            occluded.chunk_kept_bucket(508, 506),
            None,
            "the far chunk behind the ridge is rejected by the box buffer query"
        );
        assert!(
            !occluded.render_chunks().iter().any(|c| c.chunk_y == 506),
            "the rejected far chunk is not in the render list"
        );
    }

    /// The chunk's stored terrain box (`chunk+0x8c`) and sphere (`chunk+0x3c`/`+0x48`) are built
    /// once with the chunk (`0x7c5220`) for both a loaded and a pending tile, the sphere from the
    /// terrain box before any doodad raises the chunk box.
    #[test]
    fn the_chunk_terrain_box_and_sphere_are_stored_at_build() {
        let mut chunk = high_chunk_at(0, 12, 12);
        chunk.mcvt = vec![0.0; 145];
        chunk.mcvt[0] = 2.0;
        chunk.mcvt[1] = 10.0;
        chunk.base_z = 5.0;
        let mut map = FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk.clone()], &[], &[], None, &NoHull);
        let geometry = map.chunk_geometry(508, 508).expect("the chunk geometry");
        let expected_box = benilla_movement::terrain::chunk_terrain_bounds(geometry);
        let (expected_center, expected_radius) = benilla_movement::terrain::chunk_sphere(geometry);
        let stored = map.chunk_terrain_box(508, 508).expect("stored terrain box");
        assert_eq!(stored.min.z, expected_box.min.z);
        assert_eq!(stored.max.z, expected_box.max.z);
        assert_eq!(
            stored.max.z, 15.0,
            "the top is base z plus the highest height"
        );
        let center = map.chunk_sphere(508, 508).expect("stored sphere centre");
        assert_eq!(
            (center.x, center.y, center.z),
            (expected_center.x, expected_center.y, expected_center.z)
        );
        assert_eq!(map.chunk_sphere_radius(508, 508), Some(expected_radius));
        let mut pending = FacetMap::new(false, |_, _| true);
        pending.set_pending_boxes(31, 31, &[chunk]);
        assert_eq!(
            pending
                .chunk_terrain_box(508, 508)
                .map(|b| (b.min.z, b.max.z)),
            Some((5.0, 15.0)),
            "a pending tile stores the same terrain box"
        );
        assert!(pending.chunk_sphere(508, 508).is_some());
    }

    /// The gather walk (`0x7c3e70` -> `0x792d80`) buckets each chunk by the facing-near corner
    /// vertex `0xcd8f38` indexes (`0x7c3ed4`) on the horizontal facing plane: the chunk at
    /// x 66.7..100 and y 0..33.3 is gathered in bucket 2, and a chunk behind the camera has none;
    /// `0x7c5b20` at `0x7d6ce1` buckets a chunk's liquid layers on their own liquid-bounds and
    /// layer-box tests, so a chunk with no liquid has no liquid bucket.
    #[test]
    fn the_gather_walk_reports_each_chunks_bucket_for_its_liquid_layers() {
        let frame = frame_at([-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], 571);
        let mut chunk = high_chunk_at(0, 15, 13);
        chunk.mcvt = vec![-50.0; 145];
        let mut map = FacetMap::new(false, |_, _| true);
        map.insert_tile(31, 31, &[chunk], &[], &[], None, &NoHull);
        let mut queries = OcclusionQueries::default();
        empty_tables(&mut queries);
        queries.build(&frame, Some(&map), None, true);
        assert_eq!(
            queries.gathered_chunk_bucket(511, 509),
            Some(2),
            "the chunk ahead at x 66.7..100 is gathered in bucket 2"
        );
        assert_eq!(
            queries.liquid_chunk_bucket(511, 509),
            None,
            "no liquid layers: 0x7c5b20 exits on the empty liquid bounds"
        );
        let mut behind = FacetMap::new(false, |_, _| true);
        behind.insert_tile(31, 32, &[high_chunk_at(0, 15, 1)], &[], &[], None, &NoHull);
        let mut empty = OcclusionQueries::default();
        empty_tables(&mut empty);
        empty.build(&frame, Some(&behind), None, true);
        assert_eq!(
            empty.gathered_chunk_bucket(511, 513),
            None,
            "a chunk behind the camera is not gathered into any bucket"
        );
    }
}
