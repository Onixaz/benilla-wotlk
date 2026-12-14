//! What the map's facet query (`0x7a5f20`) reads from a model, built once at load: an M2's
//! collision header fields and a WMO's collision faces and BSP, in the movement layer's types.

use std::io::Cursor;
use std::sync::Arc;

use benilla_formats::{M2Model, WmoGroupInfo};
use benilla_movement::liquid::GroupLiquid;
use benilla_movement::math::{Bounds, Vec3};
use benilla_movement::{doodad, wmo};

fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn vec3s(b: &[u8]) -> Vec<Vec3> {
    b.as_chunks::<12>()
        .0
        .iter()
        .map(|c| Vec3::new(f32_at(c, 0), f32_at(c, 4), f32_at(c, 8)))
        .collect()
}

fn bounds(min: [f32; 3], max: [f32; 3]) -> Bounds {
    Bounds::new(
        Vec3::new(min[0], min[1], min[2]),
        Vec3::new(max[0], max[1], max[2]),
    )
}

/// An M2's collision as the query reads it: the header's box (`+0xa0`) and collision box
/// (`+0xbc`), the collision triangles (`+0xd8`), vertices (`+0xe0`) and normals (`+0xe8`).
pub fn m2_hull(m2: &M2Model) -> doodad::Model {
    let (h, rd) = (&m2.header, &m2.raw_data);
    doodad::Model {
        bounds: bounds(h.bounding_box_min, h.bounding_box_max),
        collision_box: bounds(h.collision_box_min, h.collision_box_max),
        vertices: vec3s(&rd.bounding_vertices),
        indices: rd
            .bounding_triangles
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect(),
        normals: vec3s(&rd.bounding_normals),
    }
}

/// A WMO group file's collision as the query reads it: the MOGP flags and box, MOVT, MOVI, the
/// MOPY flags, MOBN and MOBR, and its MLIQ as the group's read keeps it (`0x7d7c30`) under its
/// root's MOHD flags `root_flags`; `None` for a file that does not parse as a group.
pub fn wmo_group(bytes: &[u8], root_flags: u32) -> Option<wmo::Group> {
    let Ok(benilla_wmo::ParsedWmo::Group(g)) = benilla_wmo::parse_wmo(&mut Cursor::new(bytes))
    else {
        return None;
    };
    let v = |p: benilla_wmo::Vec3| Vec3::new(p.x, p.y, p.z);
    Some(wmo::Group {
        flags: g.flags,
        bounds: Bounds::new(v(g.bounds[0]), v(g.bounds[1])),
        vertices: g.vertex_positions.iter().map(|&p| v(p)).collect(),
        indices: g.vertex_indices,
        face_flags: g.material_info.iter().map(|m| m.flags).collect(),
        nodes: g
            .bsp_nodes
            .iter()
            .map(|n| wmo::BspNode {
                flags: n.flags,
                neg: n.neg_child as u16,
                pos: n.pos_child as u16,
                count: n.face_count,
                start: n.face_start,
                dist: n.plane_dist,
            })
            .collect(),
        refs: g.bsp_faces,
        liquid: g.liquid.as_ref().and_then(|l| {
            GroupLiquid::new(
                root_flags,
                g.flags,
                g.group_liquid,
                [l.xverts as i32, l.yverts as i32],
                [l.xtiles as i32, l.ytiles as i32],
                [l.base[0], l.base[1]],
                &l.heights,
                l.tile_flags.clone(),
            )
        }),
    })
}

/// A WMO root as the query reads it once read (`mapObj`): the MOHD box, the MOGI boxes and flags and each
/// group's collision, `None` for a group whose file is not there.
pub fn wmo_model(
    root_bytes: &[u8],
    infos: &[WmoGroupInfo],
    groups: Vec<Option<Arc<wmo::Group>>>,
) -> wmo::Model {
    let (lo, hi) = benilla_formats::wmo_root_bbox(root_bytes).unwrap_or_default();
    wmo::Model {
        bounds: bounds(lo, hi),
        group_bounds: infos
            .iter()
            .map(|g| bounds(g.bbox_min, g.bbox_max))
            .collect(),
        group_flags: infos.iter().map(|g| g.flags).collect(),
        loaded: true,
        groups,
    }
}
