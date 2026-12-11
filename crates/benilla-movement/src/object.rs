//! The game objects' share of the map's facet query (`0x7a5240`): the objects a chunk or a WMO
//! group lists, each answered through the object layer's callback (`0xce04b0`, the client's own
//! `0x4f6560`) with its model, world box and matrix, which the object builds from its position,
//! rotation and scale (`0x70cbe0`).

use std::sync::Arc;

use crate::doodad::{model_facets, overlaps, Model};
use crate::math::{Bounds, Facet, Matrix, Vec3};
use crate::matrix::{self, IDENTITY};
use crate::visited::Visited;

/// The query kinds a game object answers to.
pub const OBJECTS: u32 = 0xf0_0000;
/// An entity's static flag (`+0x7c`): it collides; the list's colliding entities come first.
const SOLID: u32 = 0x2;
/// An entity's static flag (`+0x7c`) that keeps it out of the query.
const SKIPPED: u32 = 0x4;

/// A game object as a chunk or group lists it (an entity of `chunk+0xdc`, `group+0x84`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Entity {
    /// The object's guid (`+0x98`).
    pub guid: u64,
    /// The word the callback gets beside the guid (`+0xa0`).
    pub param: u32,
    /// The static flags (`+0x7c`).
    pub flags: u32,
}

/// What the object layer answers for one object (`0x7a25a0`'s record).
#[derive(Clone, Debug)]
pub struct Collision {
    /// The id the object's facets carry: its guid, or its transport's.
    pub id: u64,
    /// The object's collision model.
    pub model: Arc<Model>,
    /// Its world box (`+0x4`).
    pub bounds: Bounds,
    /// Model space to world (`+0x20`).
    pub matrix: Matrix,
}

/// The object layer the map asks for an object's collision (the callback at `0xce04b0`).
pub trait ObjectLayer {
    /// The collision of the object `guid`, or `None` when the layer has no collidable object by
    /// that guid for a query of kinds `flags`.
    fn collision(&self, guid: u64, param: u32, flags: u32) -> Option<Collision>;
}

/// A game object's matrix (`0x70cbe0`): moved to its position, turned by its rotation and scaled.
pub fn object_matrix(position: Vec3, rotation: [f32; 4], scale: f32) -> Matrix {
    let mut m = IDENTITY;
    matrix::translate(&mut m, position);
    matrix::rotate(&mut m, rotation);
    matrix::resize(&mut m, scale);
    m
}

/// A game object's world box (`0x70cd11`): its model's collision box through its matrix.
pub fn object_bounds(m: &Matrix, model: &Model) -> Bounds {
    matrix::turned_box(m, &model.collision_box)
}

/// The listed objects' facets (`0x7a5240`): the list's colliding objects not met yet this query,
/// each one the layer answers for and whose box reaches the query adding its model's facets with
/// its id (`0x7a4b80`).
pub fn entity_facets(
    list: &[Arc<Entity>],
    layer: Option<&dyn ObjectLayer>,
    query: &Bounds,
    flags: u32,
    visited: &mut Visited,
    facets: &mut Vec<Facet>,
    ids: &mut Vec<u64>,
) {
    let Some(layer) = layer else { return };
    if flags & OBJECTS == 0 {
        return;
    }
    for e in list {
        if e.flags & SOLID == 0 {
            break;
        }
        if visited.has(Arc::as_ptr(e)) || e.flags & SKIPPED != 0 {
            continue;
        }
        if let Some(c) = layer.collision(e.guid, e.param, flags) {
            if overlaps(query, &c.bounds) {
                let start = facets.len();
                model_facets(&c.model, query, &c.matrix, facets);
                ids.resize(start, 0);
                ids.resize(facets.len(), c.id);
            }
        }
        visited.stamp(Arc::as_ptr(e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct One(Arc<Model>);

    impl ObjectLayer for One {
        fn collision(&self, guid: u64, _param: u32, _flags: u32) -> Option<Collision> {
            let m = object_matrix(Vec3::new(10.0, 0.0, 0.0), [0.0, 0.0, 0.0, 1.0], 2.0);
            Some(Collision {
                id: guid,
                bounds: object_bounds(&m, &self.0),
                matrix: m,
                model: self.0.clone(),
            })
        }
    }

    fn tri() -> Arc<Model> {
        Arc::new(Model {
            bounds: Bounds::default(),
            collision_box: Bounds::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(1.0, 1.0, 0.0)),
            vertices: vec![
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 1.0, 0.0),
            ],
            indices: vec![0, 1, 2],
            normals: vec![Vec3::new(0.0, 0.0, 1.0)],
        })
    }

    #[test]
    fn an_object_answers_once_with_its_guid() {
        let layer = One(tri());
        let e = Arc::new(Entity {
            guid: 0xf110_0000_0000_0007,
            param: 0,
            flags: SOLID,
        });
        let list = [e.clone(), e];
        let q = Bounds::new(Vec3::new(9.0, -1.0, -1.0), Vec3::new(13.0, 3.0, 1.0));
        let (mut f, mut ids) = (Vec::new(), Vec::new());
        let mut seen = Visited::default();
        entity_facets(
            &list,
            Some(&layer),
            &q,
            OBJECTS,
            &mut seen,
            &mut f,
            &mut ids,
        );
        assert_eq!(ids, vec![0xf110_0000_0000_0007]);
        assert_eq!(f[0].v[1], Vec3::new(12.0, 0.0, 0.0));
    }

    #[test]
    fn the_walk_stops_at_the_first_object_that_does_not_collide() {
        let layer = One(tri());
        let list = [
            Arc::new(Entity::default()),
            Arc::new(Entity {
                guid: 1,
                param: 0,
                flags: SOLID,
            }),
        ];
        let q = Bounds::new(Vec3::new(9.0, -1.0, -1.0), Vec3::new(13.0, 3.0, 1.0));
        let (mut f, mut ids) = (Vec::new(), Vec::new());
        let mut seen = Visited::default();
        entity_facets(
            &list,
            Some(&layer),
            &q,
            OBJECTS,
            &mut seen,
            &mut f,
            &mut ids,
        );
        assert!(f.is_empty());
    }
}
