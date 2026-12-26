//! The camera's near-plane trace (`0x6059e0`): how far in towards its pivot the eye has to come
//! for nothing solid to stand between the near plane and the pivot.

use crate::map::{self, MapData};
use crate::math::{Bounds, Facet, Vec3};

/// The kinds a camera's query asks for: every doodad, the buildings' camera faces, the terrain and
/// the game objects (`0x605e11`).
pub const SOLID: u32 = 0x10_0171;
/// The liquid kind `cameraWaterCollision` adds (`0x605e08`).
pub const WATER: u32 = 0x2_0000;
/// How much wider than the near plane the box is that solids are met with (`0xa1ea74`).
const SOLID_SCALE: f32 = 1.75;
/// The least reach past the near plane a trace is made for (`0xa1e34c`).
const LEAST_REACH: f32 = 0.001;

/// The near plane: its distance from the eye and half its height and width there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NearPlane {
    pub distance: f32,
    pub half_height: f32,
    pub half_width: f32,
}

/// The arm from `pivot` to `eye`, `arm` long, cut short so that the near plane at its end, carried
/// to the pivot, meets nothing (`0x6059e0`); `None` where it is clear. Water, with `water`, is met by
/// the near plane itself and solids by one [`SOLID_SCALE`] times its size.
pub fn near_plane_trace(
    map: &dyn MapData,
    eye: Vec3,
    pivot: Vec3,
    arm: f32,
    plane: &NearPlane,
    water: bool,
) -> Option<f32> {
    let reach = arm - plane.distance;
    if reach < LEAST_REACH {
        return Some(0.0);
    }
    let to = sub(pivot, eye);
    let length = dot(to, to);
    if length < LEAST_REACH {
        return None;
    }
    let forward = scaled(to, 1.0 / length.sqrt());
    let mut met = None;
    if water {
        met = Swept::new(eye, forward, reach, plane, 1.0).meet(map, WATER, met);
    }
    met = Swept::new(eye, forward, reach, plane, SOLID_SCALE).meet(map, SOLID, met);
    met.map(|part| (arm - part * reach).max(0.0))
}

/// The near plane's rectangle carried along the arm to the pivot (`0x5ff670`): a corner of it and
/// the three edges from there, the arm's last.
struct Swept {
    corner: Vec3,
    edges: [Vec3; 3],
}

impl Swept {
    fn new(eye: Vec3, forward: Vec3, reach: f32, plane: &NearPlane, scale: f32) -> Self {
        // `0x605a95`-`0x605b1c`: the rectangle's upright is the arm crossed with the map's x axis,
        // or with its y axis for an arm along x. So it is rolled about the arm against the picture:
        // upright only for an arm along y. 12340 does this; the arm's length depends on it.
        let mut up = Vec3::new(0.0, forward.z, -forward.y);
        if dot(up, up) < LEAST_REACH {
            up = Vec3::new(-forward.z, 0.0, forward.x);
        }
        let up = scaled(up, 1.0 / dot(up, up).sqrt());
        let side = cross(forward, up);
        let (h, w) = (plane.half_height * scale, plane.half_width * scale);
        let at = |f: f32, u: f32, s: f32| {
            add(
                scaled(forward, f),
                add(scaled(up, u * h), scaled(side, s * w)),
            )
        };
        Self {
            corner: add(eye, at(plane.distance, -1.0, -1.0)),
            edges: [
                scaled(side, 2.0 * w),
                scaled(up, 2.0 * h),
                scaled(forward, reach),
            ],
        }
    }

    /// The box about it (`0x984930`).
    fn bounds(&self) -> Bounds {
        let mut b = Bounds::new(self.corner, self.corner);
        for i in 1..8 {
            let mut p = self.corner;
            for (k, &e) in self.edges.iter().enumerate() {
                if i >> k & 1 != 0 {
                    p = add(p, e);
                }
            }
            b = b.union(&Bounds::new(p, p));
        }
        b
    }

    /// The part of the way to the pivot, from the near plane, at which the last of what is met
    /// lies, or `met` if that is further (`0x6057b0`).
    fn meet(&self, map: &dyn MapData, flags: u32, met: Option<f32>) -> Option<f32> {
        FACETS.with_borrow_mut(|facets| {
            map::camera_facets(map, &self.bounds(), flags, facets);
            // `0x791640`: the frame the box is the unit cube in; its edges stand square.
            let axes = self.edges.map(|e| scaled(e, 1.0 / dot(e, e)));
            facets.iter().fold(met, |met, f| {
                let part = furthest(f.v.map(|v| {
                    let p = sub(v, self.corner);
                    axes.map(|a| dot(p, a))
                }));
                match (met, part) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                }
            })
        })
    }
}

thread_local! {
    /// The query's triangles, reused.
    static FACETS: std::cell::RefCell<Vec<Facet>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The greatest third coordinate of the part of a triangle inside the unit cube (`0x791380`); `None`
/// for a triangle wholly outside it.
fn furthest(triangle: [[f32; 3]; 3]) -> Option<f32> {
    // As many as `0x791380` keeps: half as many again a side is the most a cut leaves, 28 of 3.
    let (mut from, mut to) = ([[0.0f32; 3]; 32], [[0.0f32; 3]; 32]);
    from[..3].copy_from_slice(&triangle);
    let mut n = 3;
    for side in 0..6 {
        let inside = |p: &[f32; 3]| match side % 2 {
            0 => p[side / 2],
            _ => 1.0 - p[side / 2],
        };
        let mut kept = 0;
        for i in 0..n {
            let (a, b) = (from[(i + n - 1) % n], from[i]);
            let (da, db) = (inside(&a), inside(&b));
            if (da < 0.0) != (db < 0.0) {
                let t = da / (da - db);
                to[kept] = std::array::from_fn(|k| (b[k] - a[k]) * t + a[k]);
                kept += 1;
            }
            if db >= 0.0 {
                to[kept] = b;
                kept += 1;
            }
        }
        if kept == 0 {
            return None;
        }
        n = kept;
        std::mem::swap(&mut from, &mut to);
    }
    // `0x6059b0`: from 0 up, so a touch at the near plane itself is met there.
    Some(from[..n].iter().fold(0.0, |far, p| f32::max(far, p[2])))
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z)
}

fn scaled(a: Vec3, k: f32) -> Vec3 {
    Vec3::new(a.x * k, a.y * k, a.z * k)
}

fn dot(a: Vec3, b: Vec3) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(
        a.y * b.z - a.z * b.y,
        a.z * b.x - a.x * b.z,
        a.x * b.y - a.y * b.x,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doodad::{Doodad, Model};
    use crate::liquid::ChunkLiquid;
    use crate::map::{Tile, TileData};
    use crate::matrix::IDENTITY;
    use crate::object::{Collision, Entity, ObjectLayer};
    use crate::terrain::Chunk;
    use crate::wmo::{self, PlacedWmo};
    use std::sync::Arc;

    /// A map of one chunk, its ground far below.
    struct OneChunk {
        chunk: Chunk,
        defs: Vec<Arc<PlacedWmo>>,
        object: Option<Arc<Model>>,
    }

    impl TileData for OneChunk {
        fn chunk(&self, row: u32, col: u32) -> Option<&Chunk> {
            (row == 0 && col == 0).then_some(&self.chunk)
        }
    }

    impl ObjectLayer for OneChunk {
        fn collision(&self, id: u64, _: u32, _: u32) -> Option<Collision> {
            let model = self.object.clone()?;
            Some(Collision {
                id,
                bounds: model.collision_box,
                model,
                matrix: IDENTITY,
            })
        }
    }

    impl MapData for OneChunk {
        fn wmo_only(&self) -> bool {
            false
        }
        fn tile(&self, row: u32, col: u32) -> Tile<'_> {
            match (row, col) {
                (32, 32) => Tile::Loaded(self),
                _ => Tile::Pending,
            }
        }
        fn map_objects(&self) -> &[Arc<PlacedWmo>] {
            &self.defs
        }
        fn objects(&self) -> Option<&dyn ObjectLayer> {
            Some(self)
        }
    }

    /// The chunk's middle, where every arm here starts.
    const AT: Vec3 = Vec3::new(-16.0, -16.0, 0.0);
    const NEAR: NearPlane = NearPlane {
        distance: 0.2,
        half_height: 0.08,
        half_width: 0.14,
    };

    fn open_ground() -> OneChunk {
        OneChunk {
            chunk: Chunk {
                row: 512,
                col: 512,
                z: -50.0,
                heights: [0.0; 145],
                holes: 0,
                impassable: false,
                doodads: Vec::new(),
                objects: Vec::new(),
                liquids: Vec::new(),
            },
            defs: Vec::new(),
            object: None,
        }
    }

    /// One triangle over [`AT`], as a model's collision.
    fn model(corners: [[f32; 3]; 3]) -> Arc<Model> {
        let v = corners.map(|[x, y, z]| Vec3::new(AT.x + x, AT.y + y, AT.z + z));
        let point = |p: Vec3| Bounds::new(p, p);
        let bounds = point(v[0]).union(&point(v[1])).union(&point(v[2]));
        Arc::new(Model {
            bounds,
            collision_box: bounds,
            vertices: v.to_vec(),
            indices: vec![0, 1, 2],
            normals: vec![Vec3::new(1.0, 0.0, 0.0)],
        })
    }

    fn doodad(corners: [[f32; 3]; 3]) -> Arc<Doodad> {
        Arc::new(Doodad::loaded(1, 0, IDENTITY, AT, model(corners)))
    }

    fn with(corners: [[f32; 3]; 3]) -> OneChunk {
        let mut map = open_ground();
        map.chunk.doodads.push(doodad(corners));
        map
    }

    /// An arm of `length` along `back` from [`AT`].
    fn arm(map: &OneChunk, back: [f32; 3], length: f32, water: bool) -> Option<f32> {
        let [x, y, z] = back;
        let k = length / (x * x + y * y + z * z).sqrt();
        let eye = Vec3::new(AT.x + x * k, AT.y + y * k, AT.z + z * k);
        near_plane_trace(map, eye, AT, length, &NEAR, water)
    }

    fn near(got: Option<f32>, want: f32) {
        assert!(
            got.is_some_and(|g| (g - want).abs() < 1e-4),
            "{got:?}, not {want}"
        );
    }

    const Y: [f32; 3] = [0.0, 1.0, 0.0];

    /// A thing beside the arm stops it where the widened near plane meets it, at the point nearest the
    /// pivot, and the near plane itself ends there.
    #[test]
    fn the_near_plane_ends_at_the_nearest_point_beside_the_arm() {
        // A blade 0.1 yd over the arm, from 2 to 3 yd out: over the near plane, in the wider box.
        let blade = |z: f32| with([[-1.0, 2.0, z], [1.0, 2.0, z], [0.0, 3.0, z]]);
        near(arm(&blade(0.1), Y, 5.0, false), 2.0 + NEAR.distance);
        assert_eq!(arm(&blade(0.15), Y, 5.0, false), None, "over the box");
        assert_eq!(arm(&open_ground(), Y, 5.0, false), None);
        // From behind it is met too.
        let turned = with([[1.0, 2.0, 0.1], [-1.0, 2.0, 0.1], [0.0, 3.0, 0.1]]);
        near(arm(&turned, Y, 5.0, false), 2.0 + NEAR.distance);
        // Behind the near plane there is nothing to meet, and an arm inside it is all the way in.
        assert_eq!(arm(&blade(0.1), Y, 2.0 + NEAR.distance - 0.01, false), None);
        assert_eq!(arm(&blade(0.1), Y, NEAR.distance, false), Some(0.0));
    }

    /// The box is rolled about the arm by the map's x axis (`0x605a95`): its long side lies level for
    /// an arm along y and stands up for one along x.
    #[test]
    fn the_box_is_rolled_by_the_map_s_axes() {
        // A post 0.2 yd beside the arm, and a bar as far over it.
        let beside_y = with([[0.2, 2.0, -1.0], [0.2, 2.0, 1.0], [0.2, 3.0, 0.0]]);
        let over_y = with([[-1.0, 2.0, 0.2], [1.0, 2.0, 0.2], [0.0, 3.0, 0.2]]);
        near(arm(&beside_y, Y, 5.0, false), 2.2);
        assert_eq!(arm(&over_y, Y, 5.0, false), None);
        // The same two about an arm along x, a hair off it so its roll comes off the x axis still.
        let x = [1.0, 0.0, 0.04];
        let beside_x = with([[2.0, 0.2, -1.0], [2.0, 0.2, 1.0], [3.0, 0.2, 0.0]]);
        let over_x = with([[2.0, -1.0, 0.28], [2.0, 1.0, 0.28], [3.0, 0.0, 0.32]]);
        assert_eq!(arm(&beside_x, x, 5.0, false), None);
        assert!(arm(&over_x, x, 5.0, false).is_some_and(|d| d < 2.3));
    }

    /// Water stops the near plane itself, not the wider box, and only where it is asked for.
    #[test]
    fn water_is_met_by_the_near_plane_itself() {
        let at = |z: f32| {
            let mut map = open_ground();
            let heights = [z; 81];
            let liquid = ChunkLiquid::mclq(&map.chunk, 1, &heights, [0; 64], 0.0, 0.0);
            map.chunk.liquids.push(liquid);
            map
        };
        let met = arm(&at(0.07), Y, 5.0, true);
        assert!(met.is_some_and(|d| d < 0.3), "to the pivot: {met:?}");
        assert_eq!(arm(&at(0.07), Y, 5.0, false), None);
        assert_eq!(arm(&at(0.1), Y, 5.0, true), None);
    }

    /// Only the ray meets a game object and a building's props: the box asks the ground, the map's own
    /// doodads and the buildings' faces, those with NOCAMCOLLIDE (`0x02`) aside.
    #[test]
    fn the_box_asks_no_game_object_and_no_prop() {
        let wall = [[-1.0, 2.0, 0.1], [1.0, 2.0, 0.1], [0.0, 3.0, 0.1]];
        let mut map = open_ground();
        map.object = Some(model(wall));
        map.chunk.objects.push(Arc::new(Entity {
            guid: 0xf110_0000_0000_0001,
            param: 0,
            flags: 0x2,
        }));
        assert_eq!(arm(&map, Y, 5.0, false), None, "a game object");

        let building = |face: u8, prop: bool| {
            let m = model(wall);
            let room = Bounds::new(
                Vec3::new(AT.x - 5.0, AT.y - 5.0, -5.0),
                Vec3::new(AT.x + 5.0, AT.y + 5.0, 5.0),
            );
            let group = wmo::Group {
                bounds: room,
                vertices: m.vertices.clone(),
                indices: m.indices.clone(),
                face_flags: vec![face],
                face_materials: vec![0],
                nodes: vec![wmo::BspNode {
                    flags: 4,
                    neg: 0xffff,
                    pos: 0xffff,
                    count: 1,
                    start: 0,
                    dist: 0.0,
                }],
                refs: vec![0],
                ..Default::default()
            };
            let mut def = PlacedWmo::new(&wmo::Placement::default(), Vec3::default());
            (def.matrix, def.inverse, def.bounds) = (IDENTITY, IDENTITY, room);
            def.prepare(Arc::new(wmo::Model {
                bounds: room,
                group_bounds: vec![room],
                group_flags: vec![0],
                loaded: true,
                groups: vec![Some(Arc::new(group))],
                ..Default::default()
            }));
            if prop {
                def.add_doodad(0, doodad(wall));
            }
            let mut map = open_ground();
            map.defs.push(Arc::new(def));
            map
        };
        near(arm(&building(0, false), Y, 5.0, false), 2.2);
        near(arm(&building(4, false), Y, 5.0, false), 2.2);
        assert_eq!(arm(&building(2, false), Y, 5.0, false), None);
        assert_eq!(arm(&building(2, true), Y, 5.0, false), None, "a prop");
    }

    /// The part of a triangle in the unit cube, cut on every side it leaves by.
    #[test]
    fn a_triangle_is_cut_to_the_box() {
        let far = |t| furthest(t);
        let inside = [[0.2, 0.2, 0.3], [0.8, 0.2, 0.7], [0.5, 0.8, 0.1]];
        assert_eq!(far(inside), Some(0.7));
        // Its furthest corner is outside, past x 1: the edge crosses there at z 0.5.
        let out = far([[0.0, 0.5, 0.0], [2.0, 0.5, 1.0], [0.0, 0.6, 0.0]]);
        assert!(out.is_some_and(|z| (z - 0.5).abs() < 1e-6), "{out:?}");
        // A wide one across the whole box, and one that only its bounds reach.
        let all = far([[-9.0, -9.0, 0.4], [9.0, -9.0, 0.4], [0.0, 9.0, 0.4]]);
        assert!(all.is_some_and(|z| (z - 0.4).abs() < 1e-5), "{all:?}");
        let corner = [[1.5, -0.4, 0.5], [1.5, 0.6, 0.5], [0.9, -0.4, 0.5]];
        assert_eq!(far(corner), None);
        assert_eq!(
            far([[0.1, 0.1, 1.1], [0.9, 0.1, 1.2], [0.5, 0.9, 1.3]]),
            None
        );
    }
}
