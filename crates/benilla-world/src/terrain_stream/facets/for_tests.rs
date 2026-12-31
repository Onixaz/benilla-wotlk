//! Faces and water put straight into a map, in Bevy coordinates, for the tests of this crate and of
//! those above.

use std::sync::Arc;

use benilla_assets::coords::bevy_to_wow;
use benilla_movement::liquid::GroupLiquid;
use benilla_movement::math::{Bounds, Vec3};
use benilla_movement::wmo::{BspNode, Group, Model, PlacedWmo, Placement};

use super::FacetMap;

/// A liquid tile's side (yd).
const TILE: f32 = 100.0 / 24.0;

fn to_wow(p: bevy::math::Vec3) -> Vec3 {
    let [x, y, z] = bevy_to_wow(p);
    Vec3::new(x, y, z)
}

/// The box round `points`, a little past them.
fn round(points: &[Vec3]) -> Bounds {
    const ROOM: f32 = 0.5;
    let fold = |pick: fn(f32, f32) -> f32, from: f32, room: f32| {
        let p = points.iter().fold([from; 3], |m, p| {
            [pick(m[0], p.x), pick(m[1], p.y), pick(m[2], p.z)]
        });
        Vec3::new(p[0] + room, p[1] + room, p[2] + room)
    };
    Bounds::new(
        fold(f32::min, f32::INFINITY, -ROOM),
        fold(f32::max, f32::NEG_INFINITY, ROOM),
    )
}

/// The model of a building that is `faces`, each of the MOPY `flags`, in one group.
fn building_of(faces: &[[bevy::math::Vec3; 3]], flags: u8) -> Model {
    let vertices: Vec<Vec3> = faces.iter().flatten().map(|&p| to_wow(p)).collect();
    let bounds = round(&vertices);
    let count = faces.len() as u16;
    one_group(Group {
        flags: 0x8,
        bounds,
        indices: (0..count * 3).collect(),
        face_flags: vec![flags; faces.len()],
        face_materials: vec![0; faces.len()],
        nodes: vec![BspNode {
            flags: 4,
            neg: 0xffff,
            pos: 0xffff,
            count,
            ..Default::default()
        }],
        refs: (0..count).collect(),
        vertices,
        ..Default::default()
    })
}

fn one_group(group: Group) -> Model {
    Model {
        bounds: group.bounds,
        group_bounds: vec![group.bounds],
        group_flags: vec![0x8],
        ground_types: vec![0],
        loaded: true,
        groups: vec![Some(Arc::new(group))],
        ..Default::default()
    }
}

impl FacetMap {
    /// Puts a building of `faces` into the map, each of the MOPY `flags` (`0x20` for a plain one).
    pub fn add_faces(&mut self, faces: &[[bevy::math::Vec3; 3]], flags: u8) {
        self.add_model(building_of(faces, flags));
    }

    /// Puts a level floor `half` wide each way round `at` into the map, as two plain faces.
    pub fn add_floor(&mut self, at: bevy::math::Vec3, half: f32) {
        let corner = |x: f32, z: f32| at + bevy::math::Vec3::new(x * half, 0.0, z * half);
        let [a, b, c, d] = [
            corner(-1.0, -1.0),
            corner(1.0, -1.0),
            corner(1.0, 1.0),
            corner(-1.0, 1.0),
        ];
        self.add_faces(&[[a, c, b], [a, d, c]], 0x20);
    }

    /// Puts the six sides of a box from `lo` to `hi` into the map, as plain faces.
    pub fn add_box(&mut self, lo: bevy::math::Vec3, hi: bevy::math::Vec3) {
        let corner = |i: usize| {
            let on = |bit: usize, lo: f32, hi: f32| if i & bit == 0 { lo } else { hi };
            bevy::math::Vec3::new(on(1, lo.x, hi.x), on(2, lo.y, hi.y), on(4, lo.z, hi.z))
        };
        let sides = [
            [0, 1, 3, 2],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 3, 7, 6],
            [0, 2, 6, 4],
            [1, 3, 7, 5],
        ];
        let faces: Vec<_> = sides
            .iter()
            .flat_map(|&[a, b, c, d]| [[a, b, c], [a, c, d]])
            .map(|face| face.map(corner))
            .collect();
        self.add_faces(&faces, 0x20);
    }

    /// Puts level water into the map, `tiles` liquid tiles wide each way round `at`.
    pub fn add_water(&mut self, at: bevy::math::Vec3, tiles: i32) {
        let half = tiles as f32 * TILE * 0.5;
        let centre = to_wow(at);
        let corner = [centre.x - half, centre.y - half];
        let width = tiles + 1;
        let vertices: Vec<Vec3> = (0..width * width)
            .map(|i| {
                Vec3::new(
                    corner[0] + (i % width) as f32 * TILE,
                    corner[1] + (i / width) as f32 * TILE,
                    centre.z,
                )
            })
            .collect();
        self.add_model(one_group(Group {
            flags: 0x1008,
            bounds: round(&vertices),
            liquid: Some(GroupLiquid {
                kind: 13,
                width,
                tiles: [tiles; 2],
                corner,
                vertices,
                tile_flags: vec![0; (tiles * tiles) as usize],
            }),
            ..Default::default()
        }));
    }

    /// Places `model` where its own space is the world's.
    fn add_model(&mut self, model: Model) {
        let mut def = PlacedWmo::new(&Placement::default(), Vec3::new(0.0, 0.0, 0.0));
        for i in 0..4 {
            def.matrix.rows[i] = [0.0; 4];
            def.matrix.rows[i][i] = 1.0;
        }
        def.inverse = def.matrix;
        def.unique_id = self.defs.len() as u32 + 1;
        def.prepare(Arc::new(model));
        self.push_def(def);
    }
}
