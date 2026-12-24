//! A WMO's portals as a ray that looks for a floor meets them (`0x7af520`).

use crate::math::Vec3;

/// A ray this near parallel to a portal's plane, by the cosine, crosses it only through [`SNAP`]
/// (`0xa41d28`).
pub const PARALLEL: f32 = 1.0e-4;
/// A ray that starts this near a portal's plane, in yards, crosses it at its start (`0x9e3004`).
pub const SNAP: f32 = 0.1;

/// A portal: its plane (MOPT, `n·p + d`) and its corners (MOPV).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Portal {
    pub plane: [f32; 4],
    pub corners: Vec<[f32; 3]>,
}

/// A WMO root's portals (`mapObj+0x138`) and the groups' references to them (MOPR, `+0x13c`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Portals {
    pub all: Vec<Portal>,
    pub refs: Vec<PortalRef>,
}

/// One reference: a portal out of the group that holds it, and the group behind it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PortalRef {
    pub portal: u16,
    pub group: u16,
}

impl Portal {
    /// How far from `from` along the unit vector `dir` the portal is crossed (`0x982fb0`), then
    /// tested against its outline (`0x9830d0`).
    pub fn crossing(&self, from: Vec3, dir: Vec3) -> Option<f32> {
        let [nx, ny, nz, d] = self.plane;
        let off = nx * from.x + ny * from.y + nz * from.z + d;
        let toward = nx * dir.x + ny * dir.y + nz * dir.z;
        let at = if off.abs() < SNAP {
            0.0
        } else if toward.abs() < PARALLEL {
            return None;
        } else {
            -off / toward
        };
        let p = [
            from.x + dir.x * at,
            from.y + dir.y * at,
            from.z + dir.z * at,
        ];
        (at >= 0.0 && holds(&self.corners, self.plane, p)).then_some(at)
    }
}

/// Whether a portal's outline holds a point on or near its plane (`0x9830d0`).
pub fn holds(corners: &[[f32; 3]], plane: [f32; 4], p: [f32; 3]) -> bool {
    let (u, v) = dominant_axes(plane);
    in_polygon(corners.iter().map(|q| (q[u], q[v])), (p[u], p[v]))
}

/// The two axes a plane is projected on: all but its normal's largest component.
pub fn dominant_axes(plane: [f32; 4]) -> (usize, usize) {
    let [nx, ny, nz, _] = plane;
    if nx.abs() >= ny.abs() && nx.abs() >= nz.abs() {
        (1, 2)
    } else if ny.abs() >= nz.abs() {
        (0, 2)
    } else {
        (0, 1)
    }
}

/// Even-odd point in polygon on projected corners.
pub fn in_polygon(pts: impl Iterator<Item = (f32, f32)> + Clone, p: (f32, f32)) -> bool {
    let mut inside = false;
    let mut prev = pts.clone().last();
    for cur in pts {
        if let Some(pr) = prev {
            if (cur.1 > p.1) != (pr.1 > p.1)
                && p.0 < (pr.0 - cur.0) * (p.1 - cur.1) / (pr.1 - cur.1) + cur.0
            {
                inside = !inside;
            }
        }
        prev = Some(cur);
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ray_crosses_a_portal_in_its_outline_and_ahead() {
        let level = Portal {
            plane: [0.0, 0.0, -1.0, 2.0],
            corners: vec![
                [-1.0, -1.0, 2.0],
                [1.0, -1.0, 2.0],
                [1.0, 1.0, 2.0],
                [-1.0, 1.0, 2.0],
            ],
        };
        let down = Vec3::new(0.0, 0.0, -1.0);
        let from = |x, z| level.crossing(Vec3::new(x, 0.5, z), down);
        assert_eq!(from(0.5, 5.0), Some(3.0));
        assert_eq!(from(1.5, 5.0), None, "beside it");
        assert_eq!(from(0.5, 1.0), None, "behind");
        assert_eq!(from(0.5, 1.95), Some(0.0), "at it");
        let along = Vec3::new(1.0, 0.0, 0.0);
        let level_ray = |z| level.crossing(Vec3::new(0.5, 0.5, z), along);
        assert_eq!((level_ray(2.05), level_ray(2.2)), (Some(0.0), None));
    }
}
