//! A quad an animation turned or flipped: whatever its entry converted to, carried from the rect at
//! rest onto the drawn corners.

use bevy::prelude::*;

use super::cooldown::clipped_fan;
use crate::ui_host::pass::{UiQuad, UvRect};

/// Move `quads`, converted at `rest`, onto `corners` (TL, TR, BR, BL, screen px): the move is
/// affine, so a sub-quad keeps its place in the whole. A clip cuts the turned shape itself.
pub(super) fn turn(
    quads: Vec<UiQuad>,
    rest: Rect,
    corners: [Vec2; 4],
    clip: Option<Rect>,
    out: &mut Vec<UiQuad>,
) {
    let size = rest.size();
    if size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let [tl, tr, _, bl] = corners;
    let onto = |p: Vec2| {
        let at = (p - rest.min) / size;
        tl + (tr - tl) * at.x + (bl - tl) * at.y
    };
    for q in quads {
        let (min, max) = (q.rect.min, q.rect.max);
        let mut points = [min, Vec2::new(max.x, min.y), max, Vec2::new(min.x, max.y)];
        if q.rotation != 0.0 {
            let turn = Vec2::from_angle(q.rotation);
            let centre = q.rect.center();
            points = points.map(|p| centre + turn.rotate(p - centre));
        }
        // Each vertex carries its place in the quad (right, down), which its UV and colour follow.
        let places = [Vec2::ZERO, Vec2::X, Vec2::ONE, Vec2::Y];
        let poly: [Vec4; 4] = std::array::from_fn(|i| {
            let p = onto(points[i]);
            Vec4::new(p.x, p.y, places[i].x, places[i].y)
        });
        for piece in clipped_fan(&poly, clip) {
            out.push(UiQuad {
                uv: UvRect::from_corners(piece.map(|v| at_place(q.uv.corners, v))),
                gradient: q
                    .gradient
                    .as_deref()
                    .map(|g| Box::new(piece.map(|v| at_place(*g, v)))),
                clip: None,
                rotation: 0.0,
                corners: Some(piece.map(|v| v.truncate().truncate())),
                ..q.clone()
            });
        }
    }
}

/// The value at a vertex's place, from the four held at TL, TR, BR, BL.
fn at_place<const N: usize>([tl, tr, br, bl]: [[f32; N]; 4], v: Vec4) -> [f32; N] {
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    std::array::from_fn(|i| lerp(lerp(tl[i], tr[i], v.z), lerp(bl[i], br[i], v.z), v.w))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(rect: Rect) -> UiQuad {
        UiQuad { rect, ..default() }
    }

    /// A quarter turn counter-clockwise on screen: the left edge's top goes to the bottom left.
    fn quarter() -> [Vec2; 4] {
        [
            Vec2::new(0.0, 10.0),
            Vec2::new(0.0, 0.0),
            Vec2::new(10.0, 0.0),
            Vec2::new(10.0, 10.0),
        ]
    }

    #[test]
    fn a_turned_quad_draws_its_corners_and_a_sub_quad_keeps_its_place() {
        let rest = Rect::new(0.0, 0.0, 10.0, 10.0);
        let mut out = Vec::new();
        turn(vec![quad(rest)], rest, quarter(), None, &mut out);
        assert_eq!(out[0].corners, Some(quarter()));
        assert!(out[0].uv == UvRect::FULL);

        // The rest rect's left half lands on the lower half.
        let mut out = Vec::new();
        let half = Rect::new(0.0, 0.0, 5.0, 10.0);
        turn(vec![quad(half)], rest, quarter(), None, &mut out);
        let c = out[0].corners.unwrap();
        assert!(c.iter().all(|p| p.y >= 5.0), "{c:?}");
    }

    #[test]
    fn a_clip_cuts_the_turned_shape_and_its_uvs() {
        let rest = Rect::new(0.0, 0.0, 10.0, 10.0);
        let mut out = Vec::new();
        let clip = Rect::new(0.0, 0.0, 10.0, 5.0);
        turn(vec![quad(rest)], rest, quarter(), Some(clip), &mut out);
        for q in &out {
            for (p, uv) in q.corners.unwrap().into_iter().zip(q.uv.corners) {
                assert!(p.y <= 5.0 + 1e-4, "{p:?} escapes the clip");
                // On this turn screen y runs from u = 1 at the top to u = 0 at the bottom.
                assert!((uv[0] - (10.0 - p.y) / 10.0).abs() < 1e-4, "{p:?} {uv:?}");
            }
        }
        assert!(!out.is_empty());
    }
}
