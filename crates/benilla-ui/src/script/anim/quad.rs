//! What a tick's animations do to a region's drawn quad. 12340 restores a texture's four corners
//! each tick (`0x483460`) and each apply moves them where the ones before it left them.

use super::OriginPoint;
use crate::layout::Rect;

/// One apply's effect on a quad, in UI units: the offsets take no effective scale.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Move {
    /// `0x481740` (texture), `0x482720` (FontString).
    Translate(f32, f32),
    /// `0x48ba80`: every corner turned counter-clockwise about the origin.
    Rotate { origin: OriginPoint, radians: f32 },
    /// `0x48bb80`: every corner moved this share of its way to the origin, on each axis.
    Scale {
        origin: OriginPoint,
        shrink: (f32, f32),
    },
}

/// The corners as top left, top right, bottom right, bottom left, y up.
pub(crate) type Corners = [[f32; 2]; 4];

/// The squared length, in layout units, an offset or an edge has to pass (`0x9ea27c`).
pub(crate) const NEAR_ZERO: f32 = 2.384_185_8e-7;

/// The same for an origin's offset (`0x9ea624`).
const NEAR_ZERO_ORIGIN: f32 = 1.192_092_9e-7;

/// The origin (`0x48b890`): one of the nine points of the quad as it stands, plus the offset turned
/// with the bottom edge. `unit` is the UI units in a layout unit: an offset under about half a UI
/// unit is left out (`0x48b9ca`), and an edge as short is not made unit length (`0x48ba14`).
fn origin_of(q: &Corners, origin: OriginPoint, unit: f32) -> [f32; 2] {
    let [tl, tr, br, bl] = *q;
    let mid = |a: [f32; 2], b: [f32; 2]| [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
    let [x, y] = match origin.point {
        "TOPLEFT" => tl,
        "TOP" => mid(tl, tr),
        "TOPRIGHT" => tr,
        "LEFT" => mid(tl, bl),
        "RIGHT" => mid(br, tr),
        "BOTTOMLEFT" => bl,
        "BOTTOM" => mid(br, bl),
        "BOTTOMRIGHT" => br,
        _ => mid(tl, br),
    };
    let (ox, oy) = (origin.x / unit, origin.y / unit);
    if oy * oy + ox * ox <= NEAR_ZERO_ORIGIN {
        return [x, y];
    }
    let (dx, dy) = ((br[0] - bl[0]) / unit, (br[1] - bl[1]) / unit);
    let len2 = dy * dy + dx * dx;
    let len = if len2 > NEAR_ZERO { len2.sqrt() } else { 1.0 };
    let (ux, uy) = (dx / len, dy / len);
    [
        x + origin.x * ux - origin.y * uy,
        y + origin.x * uy + origin.y * ux,
    ]
}

/// `rect` after `moves`, in order. A result that is still an upright rect comes back as one, with no
/// corners; otherwise the rect is `rect` itself and the corners say where it draws. A FontString
/// (`text`) only translates: its rotate and scale slots are a bare return (`0x47add0`). `unit` as in
/// [`origin_of`].
pub(crate) fn moved(rect: Rect, moves: &[Move], text: bool, unit: f32) -> (Rect, Option<Corners>) {
    let mut q: Corners = [
        [rect.left, rect.top],
        [rect.right, rect.top],
        [rect.right, rect.bottom],
        [rect.left, rect.bottom],
    ];
    for m in moves {
        match *m {
            Move::Translate(x, y) => q = q.map(|p| [p[0] + x, p[1] + y]),
            Move::Rotate { origin, radians } if !text => {
                let o = origin_of(&q, origin, unit);
                let (sin, cos) = radians.sin_cos();
                q = q.map(|p| {
                    let (dx, dy) = (p[0] - o[0], p[1] - o[1]);
                    [o[0] + dx * cos - dy * sin, o[1] + dx * sin + dy * cos]
                });
            }
            Move::Scale { origin, shrink } if !text => {
                let o = origin_of(&q, origin, unit);
                q = q.map(|p| {
                    [
                        p[0] + (o[0] - p[0]) * shrink.0,
                        p[1] + (o[1] - p[1]) * shrink.1,
                    ]
                });
            }
            Move::Rotate { .. } | Move::Scale { .. } => {}
        }
    }
    let [tl, tr, br, bl] = q;
    let upright = tl[1] == tr[1]
        && bl[1] == br[1]
        && tl[0] == bl[0]
        && tr[0] == br[0]
        && tl[0] <= tr[0]
        && bl[1] <= tl[1];
    if upright {
        (Rect::new(bl[1], bl[0], tr[1], tr[0]), None)
    } else {
        (rect, Some(q))
    }
}
