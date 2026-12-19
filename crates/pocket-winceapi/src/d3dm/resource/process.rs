//! Transform in D3D clip space before the GL depth-range conversion. The
//! application can read the original XYZRHW layout through a buffer lock.
use super::*;
use pocket_gles::{
    lighting::normal_matrix,
    matrix::{multiply, transform},
};

fn number(word: &[u8], fixed: bool) -> Result<f32> {
    let bits = u32::from_le_bytes(word.try_into().map_err(|_| INVALID)?);
    let value = if fixed {
        state::fixed(bits)
    } else {
        f32::from_bits(bits)
    };
    require(value.is_finite())?;
    Ok(value)
}
fn encode(v: f32, fixed: bool) -> Result<[u8; 4]> {
    require(v.is_finite())?;
    if fixed {
        let n = (f64::from(v) * 65536.).round();
        require((i32::MIN as f64..=i32::MAX as f64).contains(&n))?;
        Ok((n as i32).to_le_bytes())
    } else {
        Ok(v.to_le_bytes())
    }
}
fn uv_start(format: u32, len: usize) -> usize {
    len - ((format as usize >> 8) & 7) * 8
}
fn uv_fixed(format: u32, index: usize) -> bool {
    format & (1 << (24 + 2 * index)) != 0
}

impl Session {
    pub(in crate::d3dm) fn process_vertices(
        &mut self,
        c: &mut CallCtx,
        a: [u32; 8],
    ) -> Result<u32> {
        let d = self.display.as_mut().ok_or(INVALID)?;
        let src = self.resources.get(&d.stream).ok_or(INVALID)?;
        let dst = self.resources.get(&a[3]).ok_or(INVALID)?;
        let count = a[2];
        require(
            src.ty == 6
                && dst.ty == 6
                && !src.locked
                && !dst.locked
                && a[4] <= 1
                && count != 0
                && !src.transformed()
                && dst.transformed()
                && a[0]
                    .checked_add(count)
                    .is_some_and(|n| n <= src.len / src.stride)
                && a[1]
                    .checked_add(count)
                    .is_some_and(|n| n <= dst.len / dst.stride),
        )?;
        let input = src.read_bytes(c, a[0] * src.stride, count * src.stride)?;
        let mut output = dst.read_bytes(c, 0, dst.len)?;
        let view = multiply(&d.device.view, &d.device.world);
        let normals = normal_matrix(&view);
        let projection = d.device.projection;
        let [left, top, w, h, near, far] = self.targets.viewport(&d.device);
        let (near, far) = (f32::from_bits(near), f32::from_bits(far));
        let mut clip = self.extra.clip;
        let lit = d.device.lighting && dst.format & 64 != 0;
        let light = if lit {
            Some(d.device.vertex_lighting().map_err(status)?)
        } else {
            None
        };
        let src_uv = uv_start(src.format, src.stride as usize);
        let dst_uv = uv_start(dst.format, dst.stride as usize);
        for (row, out) in input
            .chunks_exact(src.stride as usize)
            .zip(output[(a[1] * dst.stride) as usize..].chunks_exact_mut(dst.stride as usize))
        {
            let mut v = [1.; 4];
            for (p, bytes) in v[..3].iter_mut().zip(row.chunks_exact(4)) {
                *p = number(bytes, src.format & 7 == 1)?;
            }
            let eye = transform(&view, v);
            let [x, y, z, q] = transform(&projection, eye);
            require(q.is_finite() && q != 0.)?;
            let flags = [x < -q, x > q, y > q, y < -q, z < 0., z > q]
                .into_iter()
                .enumerate()
                .fold(0, |bits, (n, b)| bits | ((b as u32) << n));
            clip[0] |= flags;
            clip[1] &= flags;
            for (v, bytes) in [
                left as f32 + (x / q + 1.) * 0.5 * w as f32,
                top as f32 + (1. - y / q) * 0.5 * h as f32,
                near + (far - near) * z / q,
                q.recip(),
            ]
            .into_iter()
            .zip(out.chunks_exact_mut(4))
            {
                bytes.copy_from_slice(&encode(v, dst.format & 7 == 2)?);
            }
            if dst.format & 64 != 0 {
                if let Some(light) = light {
                    let mut n = [0., 0., 1.];
                    if src.format & 56 != 0 {
                        for (p, word) in n.iter_mut().zip(row[12..24].chunks_exact(4)) {
                            *p = number(word, src.format & 16 != 0)?;
                        }
                    }
                    let n = light.transform_normal(&normals, n);
                    let [r, g, b, a] = light
                        .shade(n, [eye[0], eye[1], eye[2]], [1.; 4])
                        .map(|v| (v.clamp(0., 1.) * 255.).round() as u8);
                    out[16..20].copy_from_slice(&[b, g, r, a]);
                } else if a[4] == 0 {
                    if src.format & 64 != 0 {
                        out[16..20].copy_from_slice(&row[src_uv - 4..src_uv]);
                    } else {
                        out[16..20].fill(255);
                    }
                }
            }
            if a[4] == 0 {
                for (i, pair) in out[dst_uv..].chunks_exact_mut(8).enumerate() {
                    if let Some(uv) = row.get(src_uv + i * 8..src_uv + i * 8 + 8) {
                        for (s, t) in uv.chunks_exact(4).zip(pair.chunks_exact_mut(4)) {
                            t.copy_from_slice(&encode(
                                number(s, uv_fixed(src.format, i))?,
                                uv_fixed(dst.format, i),
                            )?);
                        }
                    } else {
                        pair.fill(0)
                    }
                }
            }
        }
        let dst = self.resources.get_mut(&a[3]).ok_or(INVALID)?;
        let data = vertices(dst.format, output.clone(), d.device.size())?;
        c.cpu
            .check_guest_access(dst.data, dst.len, pocket_cpu::Prot::WRITE)
            .map_err(|_| INVALID)?;
        d.device
            .commit_vertices(&mut dst.vertices, data)
            .map_err(status)?;
        c.cpu.write_mem(dst.data, &output).map_err(|_| INVALID)?;
        self.extra.clip = clip;
        Ok(0)
    }
}
