//! Faces and water put straight into a map, in Bevy coordinates, for the tests of this crate and of
//! those above.

use std::sync::Arc;

use benilla_assets::coords::{bevy_rotation_to_wow, bevy_to_wow};
use benilla_assets::WmoModel;
use benilla_movement::doodad;
use benilla_movement::liquid::GroupLiquid;
use benilla_movement::math::{Bounds, Vec3};
use benilla_movement::object::object_matrix;
use benilla_movement::wmo::{BspNode, Group, Model, PlacedWmo, Placement};
use bevy::transform::components::Transform;

use super::{FacetMap, FacetModels, FacetWmoObject};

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

/// The model of level water, `tiles` liquid tiles wide each way round `at`.
fn water_of(at: bevy::math::Vec3, tiles: i32) -> Model {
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
    one_group(Group {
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
    })
}

/// The two faces of a level square `half` wide each way round `at`, facing up.
fn square(at: bevy::math::Vec3, half: f32) -> [[bevy::math::Vec3; 3]; 2] {
    let corner = |x: f32, z: f32| at + bevy::math::Vec3::new(x * half, 0.0, z * half);
    let [a, b, c, d] = [
        corner(-1.0, -1.0),
        corner(1.0, -1.0),
        corner(1.0, 1.0),
        corner(-1.0, 1.0),
    ];
    [[a, c, b], [a, d, c]]
}

/// The one model that [`FacetMap::put_model`] stands somewhere.
struct Only(WmoModel);

impl FacetModels for Only {
    fn m2(&self, _: &str) -> Option<Arc<doodad::Model>> {
        None
    }

    fn wmo(&self, _: &str) -> Option<&WmoModel> {
        Some(&self.0)
    }
}

impl FacetMap {
    /// Puts a building of `faces` into the map, each of the MOPY `flags` (`0x20` for a plain one).
    pub fn add_faces(&mut self, faces: &[[bevy::math::Vec3; 3]], flags: u8) {
        self.add_model(building_of(faces, flags));
    }

    /// Puts a level floor `half` wide each way round `at` into the map, as two plain faces.
    pub fn add_floor(&mut self, at: bevy::math::Vec3, half: f32) {
        self.add_faces(&square(at, half), 0x20);
    }

    /// Stands the game object `guid` at `pose`, `shown` or hidden, its model a deck `half` wide each
    /// way that faces up; one that stands already moves there.
    pub fn put_deck(&mut self, guid: u64, half: f32, pose: Transform, shown: bool) {
        self.put_object(guid, &square(bevy::math::Vec3::ZERO, half), pose, shown);
    }

    /// Stands the game object `guid` at `pose`, `shown` or hidden, its model of plain `faces` in its
    /// own space; one that stands already moves there.
    pub fn put_object(
        &mut self,
        guid: u64,
        faces: &[[bevy::math::Vec3; 3]],
        pose: Transform,
        shown: bool,
    ) {
        self.put_model(
            guid,
            format!("{faces:?}"),
            building_of(faces, 0x20),
            pose,
            shown,
        );
    }

    /// Stands the game object `guid` at `pose`, its model level water `tiles` liquid tiles wide each
    /// way round its origin; one that stands already moves there.
    pub fn put_pool(&mut self, guid: u64, tiles: i32, pose: Transform) {
        let model = water_of(bevy::math::Vec3::ZERO, tiles);
        self.put_model(guid, format!("pool {tiles}"), model, pose, true);
    }

    fn put_model(&mut self, guid: u64, name: String, model: Model, pose: Transform, shown: bool) {
        let mut objects = self.wmo_objects_without(guid);
        objects.push(FacetWmoObject {
            guid,
            part: 0,
            model: name,
            matrix: object_matrix(
                to_wow(pose.translation),
                bevy_rotation_to_wow(pose.rotation),
                1.0,
            ),
            id: guid,
            hidden: !shown,
            solid: shown,
            moved: true,
        });
        let model = WmoModel {
            movement: Some(Arc::new(model)),
            ..Default::default()
        };
        self.set_wmo_objects(&objects, &Only(model));
    }

    /// Takes the game object `guid` away.
    pub fn take_object(&mut self, guid: u64) {
        let objects = self.wmo_objects_without(guid);
        self.set_wmo_objects(&objects, &Only(WmoModel::default()));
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
        self.add_model(water_of(at, tiles));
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
        self.ground_revision = super::next_list_revision();
    }
}
