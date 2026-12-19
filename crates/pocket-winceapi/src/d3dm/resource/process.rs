//! Unlit XYZ to XYZRHW conversion. Keep clip flags and the destination
//! unchanged when a layout cannot be represented by the shared vertex stream.
use super::*;
use pocket_gles::matrix::{multiply, transform};

impl Session {
    pub(in crate::d3dm) fn process_vertices(
        &mut self,
        c: &mut CallCtx,
        a: [u32; 8],
    ) -> Result<u32> {
        let d = self.display.as_mut().ok_or(INVALID)?;
        let src = self.resources.get(&d.stream).ok_or(INVALID)?;
        let dst = self.resources.get(&a[3]).ok_or(INVALID)?;
        require(
            src.ty == 6 && dst.ty == 6 && !src.locked && !dst.locked && a[4] <= 1 && a[2] != 0,
        )?;
        if src.transformed()
            || !dst.transformed()
            || src.format & 56 != 0
            || d.device.lighting
            || a[4] == 0 && src.format & !7 != dst.format & !7
        {
            return Err(UNAVAILABLE);
        }
        let count = a[2];
        require(
            a[0].checked_add(count)
                .is_some_and(|n| n <= src.len / src.stride)
                && a[1]
                    .checked_add(count)
                    .is_some_and(|n| n <= dst.len / dst.stride),
        )?;
        let input = src.read_bytes(c, a[0] * src.stride, count * src.stride)?;
        let mut output = dst.read_bytes(c, 0, dst.len)?;
        let m = multiply(
            &d.device.projection,
            &multiply(&d.device.view, &d.device.world),
        );
        let (w, h) = self
            .targets
            .colors
            .get(&self.targets.color)
            .map_or(d.device.size(), |t| (t.target.width, t.target.height));
        let mut clip = self.extra.clip;
        for (row, out) in input
            .chunks_exact(src.stride as usize)
            .zip(output[(a[1] * dst.stride) as usize..].chunks_exact_mut(dst.stride as usize))
        {
            let mut v = [1.; 4];
            for (p, bytes) in v[..3].iter_mut().zip(row.chunks_exact(4)) {
                let word = u32::from_le_bytes(bytes.try_into().map_err(|_| INVALID)?);
                *p = if src.format & 7 == 1 {
                    state::fixed(word)
                } else {
                    f32::from_bits(word)
                };
            }
            let [x, y, z, q] = transform(&m, v);
            if q != 1. {
                return Err(UNAVAILABLE);
            }
            let flags = [x < -q, x > q, y > q, y < -q, z < 0., z > q]
                .into_iter()
                .enumerate()
                .fold(0, |bits, (n, b)| bits | ((b as u32) << n));
            clip[0] |= flags;
            clip[1] &= flags;
            for (v, bytes) in [(x + 1.) * 0.5 * w as f32, (1. - y) * 0.5 * h as f32, z, 1.]
                .into_iter()
                .zip(out.chunks_exact_mut(4))
            {
                require(v.is_finite())?;
                let word = if dst.format & 7 == 2 {
                    require((-32768.0..32768.0).contains(&v))?;
                    (v * 65536.).round() as i32 as u32
                } else {
                    v.to_bits()
                };
                bytes.copy_from_slice(&word.to_le_bytes());
            }
            if a[4] == 0 {
                out[16..].copy_from_slice(&row[12..])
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
