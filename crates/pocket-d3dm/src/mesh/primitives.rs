//! Closed surfaces of revolution centered on the Z axis.
use super::{reserved, Error, Mesh, NORMAL};
use std::f32::consts::{PI, TAU};

struct Ring {
    z: f32,
    radius: f32,
    radial: f32,
    nz: f32,
}

impl Mesh {
    pub fn sphere(radius: f32, slices: usize, stacks: usize) -> Result<Self, Error> {
        if !radius.is_finite() || radius <= 0. || !(2..=256).contains(&stacks) {
            return Err(Error::InvalidCall);
        }
        let rings = (0..stacks + 1).map(|i| {
            let (radial, nz) = match i {
                0 => (0., -1.),
                _ if i == stacks => (0., 1.),
                _ => {
                    let (s, c) = (PI * (i as f32 / stacks as f32 - 0.5)).sin_cos();
                    (c, s)
                }
            };
            Ring {
                z: radius * nz,
                radius: radius * radial,
                radial,
                nz,
            }
        });
        Self::revolve(slices, rings, false)
    }

    pub fn cylinder(
        bottom: f32,
        top: f32,
        length: f32,
        slices: usize,
        stacks: usize,
    ) -> Result<Self, Error> {
        if ![bottom, top, length].iter().all(|n| n.is_finite())
            || bottom < 0.
            || top < 0.
            || bottom.max(top) == 0.
            || length <= 0.
            || !(1..=256).contains(&stacks)
        {
            return Err(Error::InvalidCall);
        }
        let slope = bottom - top;
        let scale = length.hypot(slope);
        if !scale.is_finite() {
            return Err(Error::InvalidCall);
        }
        let rings = (0..stacks + 1).map(|i| {
            let t = i as f32 / stacks as f32;
            Ring {
                z: length * (t - 0.5),
                radius: bottom * (1. - t) + top * t,
                radial: length / scale,
                nz: slope / scale,
            }
        });
        Self::revolve(slices, rings, true)
    }

    fn revolve(
        slices: usize,
        rings: impl ExactSizeIterator<Item = Ring>,
        caps: bool,
    ) -> Result<Self, Error> {
        if !(3..=128).contains(&slices) {
            return Err(Error::InvalidCall);
        }
        let mut vertices = reserved(((rings.len() + 2) * slices + 2) * 24)?;
        let mut indices = reserved(rings.len() * slices * 12)?;
        let mut triangle = |a: usize, b: usize, c: usize| {
            for i in [a, b, c] {
                indices.extend((i as u16).to_le_bytes());
            }
        };
        let last = rings.len() - 1;
        let mut previous = None;
        for (level, ring) in rings.enumerate() {
            let base = vertices.len() / 24;
            let mut emit = |radius: f32, radial: f32, nz: f32| {
                for j in 0..slices {
                    let (s, c) = (TAU * j as f32 / slices as f32).sin_cos();
                    for v in [radius * c, radius * s, ring.z, radial * c, radial * s, nz] {
                        vertices.extend(v.to_le_bytes());
                    }
                }
            };
            emit(ring.radius, ring.radial, ring.nz);
            if let Some((lower, solid)) = previous {
                for j in 0..slices {
                    let k = (j + 1) % slices;
                    if solid {
                        triangle(lower + j, lower + k, base + j);
                    }
                    if ring.radius > 0. {
                        triangle(base + j, lower + k, base + k);
                    }
                }
            }
            if caps && ring.radius > 0. && (level == 0 || level == last) {
                let nz = if level == 0 { -1f32 } else { 1. };
                emit(ring.radius, 0., nz);
                let center = base + 2 * slices;
                for v in [0., 0., ring.z, 0., 0., nz] {
                    vertices.extend(v.to_le_bytes());
                }
                for j in 0..slices {
                    let a = base + slices + j;
                    let b = base + slices + (j + 1) % slices;
                    if level == 0 {
                        triangle(center, b, a)
                    } else {
                        triangle(center, a, b)
                    }
                }
            }
            previous = Some((base, ring.radius > 0.));
        }
        let mut mesh = Self::new(indices.len() / 6, vertices.len() / 24, 0, NORMAL)?;
        mesh.set_vertices(vertices)?;
        mesh.set_indices(&indices)?;
        mesh.single_subset()?;
        Ok(mesh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn closed_primitives_have_no_boundary_or_collapsed_faces() {
        for (m, faces) in [
            (Mesh::sphere(1., 8, 8).unwrap(), 112),
            (Mesh::cylinder(0., 1., 2., 8, 8).unwrap(), 128),
            (Mesh::cylinder(1., 1., 2., 8, 1).unwrap(), 32),
        ] {
            assert_eq!(m.face_count(), faces);
            assert!(!m.adjacency(0.0001).unwrap().contains(&u32::MAX));
        }
        assert!(Mesh::sphere(f32::NAN, 8, 8).is_err());
        assert!(Mesh::cylinder(0., 0., 1., 8, 8).is_err());
    }
}
