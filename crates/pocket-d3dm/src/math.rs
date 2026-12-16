//! Left-handed transforms, stored as row-major D3D matrices for row vectors.
use crate::Error;
pub type Matrix = [f32; 16];
pub type Vector = [f32; 3];

pub const IDENTITY: Matrix = pocket_gles::IDENTITY;
pub fn translation(offset: Vector) -> Matrix {
    let mut m = IDENTITY;
    m[12..15].copy_from_slice(&offset);
    m
}
pub fn multiply(left: &Matrix, right: &Matrix) -> Matrix {
    // The column-major renderer reads the same bytes as transposed matrices.
    pocket_gles::matrix::multiply(right, left)
}

pub fn inverse(m: Matrix) -> Result<Matrix, Error> {
    // Gauss-Jordan elimination with partial pivoting.
    let mut rows = [[0f64; 8]; 4];
    for (i, row) in rows.iter_mut().enumerate() {
        for j in 0..4 {
            row[j] = f64::from(m[i * 4 + j]);
        }
        row[i + 4] = 1.;
    }
    for i in 0..4 {
        let mut pivot = i;
        for j in i + 1..4 {
            if rows[j][i].abs() > rows[pivot][i].abs() {
                pivot = j;
            }
        }
        rows.swap(i, pivot);
        let divisor = rows[i][i];
        if divisor == 0. || !divisor.is_finite() {
            return Err(Error::InvalidCall);
        }
        for x in &mut rows[i] {
            *x /= divisor;
        }
        let normalized = rows[i];
        for (j, row) in rows.iter_mut().enumerate() {
            if j == i {
                continue;
            }
            let factor = row[i];
            for (x, y) in row.iter_mut().zip(normalized) {
                *x -= factor * y;
            }
        }
    }
    let result: Matrix = std::array::from_fn(|i| rows[i / 4][4 + i % 4] as f32);
    finite(result)
}

fn finite(matrix: Matrix) -> Result<Matrix, Error> {
    matrix
        .iter()
        .all(|n| n.is_finite())
        .then_some(matrix)
        .ok_or(Error::InvalidCall)
}

pub fn rotation_y(angle: f32) -> Matrix {
    let (s, c) = angle.sin_cos();
    [c, 0., -s, 0., 0., 1., 0., 0., s, 0., c, 0., 0., 0., 0., 1.]
}

fn dot(a: Vector, b: Vector) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross([a, b, c]: Vector, [x, y, z]: Vector) -> Vector {
    [b * z - c * y, c * x - a * z, a * y - b * x]
}
pub(crate) fn unit(v: Vector) -> Result<Vector, Error> {
    // Squaring finite f32 components can overflow or underflow before normalization.
    let length = v
        .into_iter()
        .map(|x| f64::from(x).powi(2))
        .sum::<f64>()
        .sqrt();
    if !length.is_finite() || length == 0. {
        return Err(Error::InvalidCall);
    }
    Ok(v.map(|x| (f64::from(x) / length) as f32))
}

pub fn rotation_axis(axis: Vector, angle: f32) -> Result<Matrix, Error> {
    let [x, y, z] = unit(axis)?;
    if !angle.is_finite() {
        return Err(Error::InvalidCall);
    }
    let (s, c) = angle.sin_cos();
    let t = 1. - c;
    Ok([
        t * x * x + c,
        t * x * y + s * z,
        t * x * z - s * y,
        0.,
        t * x * y - s * z,
        t * y * y + c,
        t * y * z + s * x,
        0.,
        t * x * z + s * y,
        t * y * z - s * x,
        t * z * z + c,
        0.,
        0.,
        0.,
        0.,
        1.,
    ])
}

pub fn look_at_lh(eye: Vector, target: Vector, up: Vector) -> Result<Matrix, Error> {
    let z = unit(std::array::from_fn(|i| target[i] - eye[i]))?;
    let x = unit(cross(up, z))?;
    let y = cross(z, x);
    finite([
        x[0],
        y[0],
        z[0],
        0.,
        x[1],
        y[1],
        z[1],
        0.,
        x[2],
        y[2],
        z[2],
        0.,
        -dot(x, eye),
        -dot(y, eye),
        -dot(z, eye),
        1.,
    ])
}
pub fn perspective_fov_lh(fov: f32, aspect: f32, near: f32, far: f32) -> Result<Matrix, Error> {
    if !(fov > 0.
        && fov < std::f32::consts::PI
        && aspect > 0.
        && aspect.is_finite()
        && near > 0.
        && far > near
        && far.is_finite())
    {
        return Err(Error::InvalidCall);
    }
    let y = (0.5 * fov).tan().recip();
    let z = far / (far - near);
    finite([
        y / aspect,
        0.,
        0.,
        0.,
        0.,
        y,
        0.,
        0.,
        0.,
        0.,
        z,
        1.,
        0.,
        0.,
        -near * z,
        0.,
    ])
}

// Reinterpreting the rows as GLES columns transposes each transform.
// D3D clips at 0 <= z <= w, GLES at -w <= z <= w.
pub(crate) fn gl_projection(mut p: Matrix) -> Result<Matrix, Error> {
    for row in p.chunks_exact_mut(4) {
        row[2] = (2. * f64::from(row[2]) - f64::from(row[3])) as f32;
    }
    finite(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_gles::matrix::transform;
    #[test]
    fn composition_uses_row_vectors_and_inverse_restores_identity() {
        let t = translation([1., 2., 3.]);
        let m = multiply(&rotation_y(std::f32::consts::FRAC_PI_2), &t);
        assert_eq!(&m[12..15], &[1., 2., 3.]);
        let product = multiply(&m, &inverse(m).unwrap());
        for (a, b) in product.iter().zip(IDENTITY) {
            assert!((a - b).abs() < 1e-5);
        }
        assert!(inverse([0.; 16]).is_err());
    }
    #[test]
    fn extreme_inputs_do_not_leak_non_finite_transforms() {
        for x in [1e-30, 1e30] {
            assert_eq!(unit([x, 0., 0.]).unwrap(), [1., 0., 0.]);
        }
        assert!(perspective_fov_lh(f32::from_bits(1), 1., 1., 10.).is_err());
        assert!(perspective_fov_lh(1., 1., 2e38, 3e38).is_err());
        let mut projection = IDENTITY;
        projection[10] = f32::MAX;
        assert!(gl_projection(projection).is_err());
        projection[11] = f32::MAX;
        assert_eq!(gl_projection(projection).unwrap()[10], f32::MAX);
    }
    #[test]
    fn near_and_far_map_to_opposite_clip_planes() {
        let p = gl_projection(perspective_fov_lh(1., 1., 1., 10.).unwrap()).unwrap();
        for (z, want) in [(1., -1.), (10., 1.)] {
            let [_, _, depth, w] = transform(&p, [0., 0., z, 1.]);
            assert!((depth / w - want).abs() < 1e-5);
        }
        assert!(perspective_fov_lh(1., 1., 1., 1.).is_err());
        assert!(look_at_lh([0.; 3], [0.; 3], [0., 1., 0.]).is_err());
    }
    #[test]
    fn positive_rotation_moves_x_toward_negative_z() {
        assert_eq!(rotation_axis([0., 2., 0.], 1.).unwrap(), rotation_y(1.));
        assert!(rotation_axis([0.; 3], 1.).is_err());
        assert!(rotation_axis([1., 0., 0.], f32::INFINITY).is_err());
        let v = transform(&rotation_y(std::f32::consts::FRAC_PI_2), [1., 0., 0., 1.]);
        assert!(v[0].abs() < 1e-6 && (v[2] + 1.).abs() < 1e-6);
    }
}
