//! The 4×4 matrix steps a placed model is built and turned with: the axis rotations, the product,
//! the scale, a point through the matrix and a box through it.

use crate::math::{Bounds, Matrix, Vec3};
use crate::x87::{fsincos, store};

/// The identity.
pub const IDENTITY: Matrix = Matrix {
    rows: [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ],
};

/// A rotation about z by `angle` radians (`0x4c3290`): rows `(c, s, 0)`, `(−s, c, 0)`, `z`.
pub fn z_turn(angle: f32) -> Matrix {
    let (s, c) = fsincos(angle);
    let mut m = IDENTITY;
    m.rows[0][0] = c;
    m.rows[0][1] = s;
    m.rows[1][0] = -s;
    m.rows[1][1] = c;
    m
}

/// A rotation about y by `angle` radians (`0x4c3220`): rows `(c, 0, −s)`, `y`, `(s, 0, c)`.
pub fn y_turn(angle: f32) -> Matrix {
    let (s, c) = fsincos(angle);
    let mut m = IDENTITY;
    m.rows[0][0] = c;
    m.rows[0][2] = -s;
    m.rows[2][0] = s;
    m.rows[2][2] = c;
    m
}

/// A rotation about x by `angle` radians (`0x4c31b0`): rows `x`, `(0, c, s)`, `(0, −s, c)`.
pub fn x_turn(angle: f32) -> Matrix {
    let (s, c) = fsincos(angle);
    let mut m = IDENTITY;
    m.rows[1][1] = c;
    m.rows[1][2] = s;
    m.rows[2][1] = -s;
    m.rows[2][2] = c;
    m
}

/// The order `0x4c1f00` sums each element's four products in, by the `k` of `a[i][k]·b[k][j]`.
const PRODUCT_ORDER: [[[usize; 4]; 4]; 4] = [
    [[2, 1, 3, 0], [2, 1, 0, 3], [1, 3, 0, 2], [2, 0, 1, 3]],
    [[1, 2, 3, 0], [1, 2, 3, 0], [3, 2, 1, 0], [1, 3, 2, 0]],
    [[1, 2, 3, 0], [1, 3, 2, 0], [3, 2, 1, 0], [1, 3, 2, 0]],
    [[1, 2, 3, 0], [1, 3, 2, 0], [3, 2, 1, 0], [1, 3, 2, 0]],
];

/// The product `a·b` (`0x4c1f00`), each element's sum in the binary's order.
pub fn mul(a: &Matrix, b: &Matrix) -> Matrix {
    let mut out = Matrix::default();
    for (i, row) in out.rows.iter_mut().enumerate() {
        for (j, slot) in row.iter_mut().enumerate() {
            let term = |k: usize| f64::from(a.rows[i][k]) * f64::from(b.rows[k][j]);
            let [k0, k1, k2, k3] = PRODUCT_ORDER[i][j];
            *slot = store(((term(k0) + term(k1)) + term(k2)) + term(k3));
        }
    }
    out
}

/// Turns `m` about z: `z_turn(angle)·m` (`0x4c3380`).
pub fn turn_z(m: &mut Matrix, angle: f32) {
    *m = mul(&z_turn(angle), m);
}

/// Turns `m` about y: `y_turn(angle)·m` (`0x4c3340`).
pub fn turn_y(m: &mut Matrix, angle: f32) {
    *m = mul(&y_turn(angle), m);
}

/// Turns `m` about x: `x_turn(angle)·m` (`0x4c3300`).
pub fn turn_x(m: &mut Matrix, angle: f32) {
    *m = mul(&x_turn(angle), m);
}

/// Scales the upper 3×3 of `m` by `s` (`0x4c1bf0`).
pub fn resize(m: &mut Matrix, s: f32) {
    for row in &mut m.rows[..3] {
        for v in &mut row[..3] {
            *v = store(f64::from(*v) * f64::from(s));
        }
    }
}

/// The rotation of the unit quaternion `(x, y, z, w)` (`0x4c1c40`), each element stored as the
/// binary builds it from the doubled components.
pub fn quaternion(q: [f32; 4]) -> Matrix {
    let f = f64::from;
    let [x, y, z, w] = q.map(f);
    let k = 2.0;
    let (x2, y2, z2) = (x * k, y * k, k * z);
    let (wx, wy, wz) = (w * x2, w * y2, w * z2);
    let xx = x2 * x;
    let xy = x * y2;
    let xz = f(store(x * z2));
    let yy = y2 * y;
    let yz = f(store(y * z2));
    let zz = z2 * z;
    let zz_stored = f(store(zz));
    let mut m = IDENTITY;
    m.rows[0][0] = store(1.0 - (zz + yy));
    m.rows[0][1] = store(xy + wz);
    m.rows[0][2] = store(xz - wy);
    m.rows[1][0] = store(xy - wz);
    m.rows[1][1] = store(1.0 - (zz_stored + xx));
    m.rows[1][2] = store(yz + wx);
    m.rows[2][0] = store(xz + wy);
    m.rows[2][1] = store(yz - wx);
    m.rows[2][2] = store(1.0 - (xx + yy));
    m
}

/// Turns `m` by the quaternion `q`: `quaternion(q)·m` (`0x4c33c0`).
pub fn rotate(m: &mut Matrix, q: [f32; 4]) {
    *m = mul(&quaternion(q), m);
}

/// Moves `m` by `p` in its own frame: the translation row becomes `p` through `m` (`0x4c1b30`).
pub fn translate(m: &mut Matrix, p: Vec3) {
    let t = transform(p, m);
    m.rows[3][0] = t.x;
    m.rows[3][1] = t.y;
    m.rows[3][2] = t.z;
}

/// The inverse of a rotation and translation (`0x4c2fc0`): the 3×3 transposed, the translation
/// turned back through it, each sum in the binary's order.
pub fn affine_inverse(m: &Matrix) -> Matrix {
    let a = |i: usize, j: usize| f64::from(m.rows[i][j]);
    let (tx, ty, tz) = (-a(3, 0), -a(3, 1), -a(3, 2));
    let mut out = IDENTITY;
    for i in 0..3 {
        for j in 0..3 {
            out.rows[i][j] = m.rows[j][i];
        }
    }
    out.rows[3][0] = store(a(0, 0) * tx + (a(0, 1) * ty + a(0, 2) * tz));
    out.rows[3][1] = store(a(1, 0) * tx + (a(1, 2) * tz + ty * a(1, 1)));
    out.rows[3][2] = store((tz * a(2, 2) + ty * a(2, 1)) + tx * a(2, 0));
    out
}

/// The inverse of any affine matrix (`0x4c2f90`), `None` for one that flattens space.
pub fn inverse(m: &Matrix) -> Option<Matrix> {
    let a = |i: usize, j: usize| f64::from(m.rows[i][j]);
    // The cofactor of `a[i][j]`, its rows and columns taken in turn so its sign comes with it.
    let cofactor = |i: usize, j: usize| {
        let ([i1, i2], [j1, j2]) = ([(i + 1) % 3, (i + 2) % 3], [(j + 1) % 3, (j + 2) % 3]);
        a(i1, j1) * a(i2, j2) - a(i1, j2) * a(i2, j1)
    };
    let det = (0..3).map(|j| a(0, j) * cofactor(0, j)).sum::<f64>();
    if det == 0.0 || !det.is_finite() {
        return None;
    }
    let e = |i: usize, j: usize| cofactor(j, i) / det;
    let mut out = IDENTITY;
    for j in 0..3 {
        for i in 0..3 {
            out.rows[i][j] = store(e(i, j));
        }
        out.rows[3][j] = store(-(0..3).map(|k| a(3, k) * e(k, j)).sum::<f64>());
    }
    Some(out)
}

/// A point through the matrix, `p·M` (`0x4c21b0`).
pub fn transform(p: Vec3, m: &Matrix) -> Vec3 {
    let r = |i: usize, j: usize| f64::from(m.rows[i][j]);
    let (x, y, z) = (f64::from(p.x), f64::from(p.y), f64::from(p.z));
    let axis = |j: usize| store(((r(2, j) * z + r(1, j) * y) + x * r(0, j)) + r(3, j));
    Vec3::new(axis(0), axis(1), axis(2))
}

/// The box around `b` turned by `m` (`0x7f9430`, the sums by `0x7f9320`): from the translation,
/// each axis adds the smaller and the larger of the box's two products per input axis.
pub fn turned_box(m: &Matrix, b: &Bounds) -> Bounds {
    let t = m.rows[3];
    let mut min = [t[0], t[1], t[2]];
    let mut max = min;
    let lo = [b.min.x, b.min.y, b.min.z];
    let hi = [b.max.x, b.max.y, b.max.z];
    for j in 0..3 {
        for (k, (&l, &h)) in lo.iter().zip(&hi).enumerate() {
            let e = f64::from(m.rows[k][j]);
            let (p, q) = (f64::from(l) * e, f64::from(h) * e);
            // `0x7f9355`: the max-side product goes to the max unless it is strictly the larger;
            // a NaN takes the same path.
            let (small, large) = if q > p { (p, q) } else { (q, p) };
            min[j] = store(small + f64::from(min[j]));
            max[j] = store(large + f64::from(max[j]));
        }
    }
    Bounds::new(
        Vec3::new(min[0], min[1], min[2]),
        Vec3::new(max[0], max[1], max[2]),
    )
}

/// The box around `b` turned by the upper 3×3 of `m` alone (`0x7f93d0`), from a zero origin.
pub fn turned_box_3x3(m: &Matrix, b: &Bounds) -> Bounds {
    let mut r = *m;
    r.rows[3] = [0.0, 0.0, 0.0, 1.0];
    turned_box(&r, b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_inverse_undoes_a_placement() {
        let mut m = IDENTITY;
        m.rows[3] = [100.0, -50.0, 7.0, 1.0];
        turn_z(&mut m, 0.8);
        turn_x(&mut m, 0.3);
        let p = Vec3::new(3.0, 4.0, 5.0);
        let back = transform(transform(p, &m), &affine_inverse(&m));
        assert!((back.x - 3.0).abs() < 1e-4 && (back.y - 4.0).abs() < 1e-4);
        assert!((back.z - 5.0).abs() < 1e-4);
    }

    #[test]
    fn the_identity_quaternion_is_the_identity() {
        assert_eq!(quaternion([0.0, 0.0, 0.0, 1.0]), IDENTITY);
        let half = std::f32::consts::FRAC_1_SQRT_2;
        let m = quaternion([0.0, 0.0, half, half]);
        let p = transform(Vec3::new(1.0, 0.0, 0.0), &m);
        assert!(p.x.abs() < 1e-6 && (p.y - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_translation_moves_along_the_turned_axes() {
        let mut m = z_turn(std::f32::consts::FRAC_PI_2);
        translate(&mut m, Vec3::new(2.0, 0.0, 0.0));
        assert!(m.rows[3][0].abs() < 1e-6 && (m.rows[3][1] - 2.0).abs() < 1e-6);
    }

    #[test]
    fn a_quarter_turn_about_z_takes_x_to_y() {
        let m = z_turn(std::f32::consts::FRAC_PI_2);
        let p = transform(Vec3::new(1.0, 0.0, 0.0), &m);
        assert!((p.x).abs() < 1e-6 && (p.y - 1.0).abs() < 1e-6 && p.z == 0.0);
    }

    #[test]
    fn the_product_with_the_identity_is_the_matrix() {
        let mut m = y_turn(0.7);
        m.rows[3] = [5.0, -2.0, 3.5, 1.0];
        resize(&mut m, 1.25);
        assert_eq!(mul(&IDENTITY, &m), m);
        assert_eq!(mul(&m, &IDENTITY), m);
    }

    #[test]
    fn a_rotation_applied_to_a_matrix_turns_before_the_matrix() {
        let mut m = IDENTITY;
        m.rows[3] = [10.0, 0.0, 0.0, 1.0];
        turn_x(&mut m, std::f32::consts::PI);
        let p = transform(Vec3::new(0.0, 1.0, 0.0), &m);
        assert!((p.x - 10.0).abs() < 1e-6 && (p.y + 1.0).abs() < 1e-6 && p.z.abs() < 1e-6);
    }

    #[test]
    fn a_box_through_a_half_turn_keeps_min_below_max() {
        let mut m = z_turn(std::f32::consts::PI);
        m.rows[3] = [1.0, 2.0, 3.0, 1.0];
        let b = Bounds::new(Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 1.0, 4.0));
        let t = turned_box(&m, &b);
        assert!(t.min.x < t.max.x && t.min.y < t.max.y);
        assert!((t.min.x - -1.0).abs() < 1e-6 && (t.max.x - 1.0).abs() < 1e-6);
        assert_eq!((t.min.z, t.max.z), (3.0, 7.0));
    }
}
