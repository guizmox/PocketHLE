//! Shared sample positions, subpixel projection and RGBA resolve for GLES and D3DM.
use crate::{raster::RenderTarget, Matrix4};

/// D3DM offsets from the pixel centre in top-left display coordinates.
pub fn offsets(count: usize) -> Option<&'static [[f32; 2]]> {
    match count {
        2 => Some(&[[-0.25, -0.25], [0.25, 0.25]]),
        4 => Some(&[
            [-0.125, -0.375],
            [0.375, -0.125],
            [-0.375, 0.125],
            [0.125, 0.375],
        ]),
        _ => None,
    }
}

/// PowerVR uses a regular 2×1 or 2×2 grid in the same display coordinates.
pub fn grid_offsets(count: usize) -> Option<&'static [[f32; 2]]> {
    match count {
        2 => Some(&[[-0.25, 0.], [0.25, 0.]]),
        4 => Some(&[[-0.25, -0.25], [0.25, -0.25], [-0.25, 0.25], [0.25, 0.25]]),
        _ => None,
    }
}

/// Shift clip coordinates by a fraction of a viewport pixel before dividing by W.
pub fn shift_projection(projection: &mut Matrix4, (width, height): (u32, u32), [dx, dy]: [f32; 2]) {
    for column in projection.chunks_exact_mut(4) {
        shift_position(column, (width, height), [dx, dy]);
    }
}

pub(crate) fn shift_position(pos: &mut [f32], (width, height): (u32, u32), [dx, dy]: [f32; 2]) {
    if width != 0 && height != 0 {
        pos[0] -= 2. * dx * pos[3] / width as f32;
        pos[1] += 2. * dy * pos[3] / height as f32;
    }
}

/// D3DM can extend a reserved vector directly, without zeroing a frame first.
pub fn resolved_channels(
    planes: &[RenderTarget],
) -> Option<impl ExactSizeIterator<Item = u8> + '_> {
    let count = match planes.len() {
        2 | 4 => planes.len() as u16,
        _ => return None,
    };
    let first = &planes[0];
    let len = first.color.len();
    if planes
        .iter()
        .any(|p| p.width != first.width || p.height != first.height || p.color.len() != len)
    {
        return None;
    }
    Some((0..len).map(move |i| {
        let sum = planes.iter().map(|p| u16::from(p.color[i])).sum::<u16>();
        ((sum + count / 2) / count) as u8
    }))
}

/// Resolve into an existing RGBA buffer. Invalid inputs leave it untouched.
pub fn resolve(planes: &[RenderTarget], out: &mut [u8]) -> bool {
    let Some(channels) = resolved_channels(planes).filter(|c| c.len() == out.len()) else {
        return false;
    };
    for (dst, value) in out.iter_mut().zip(channels) {
        *dst = value;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_grids_keep_distinct_positions_from_d3dm() {
        assert_eq!(grid_offsets(2).unwrap(), &[[-0.25, 0.], [0.25, 0.]]);
        let grid = grid_offsets(4).unwrap();
        for (row, y) in grid.chunks_exact(2).zip([-0.25, 0.25]) {
            assert_eq!(row, &[[-0.25, y], [0.25, y]]);
        }
        for count in [2, 4] {
            assert_ne!(grid_offsets(count), offsets(count));
            assert_eq!(grid_offsets(count).unwrap().len(), count);
        }
        assert!(grid_offsets(3).is_none());
    }

    #[test]
    fn sample_shift_uses_clip_w_and_skips_empty_viewports() {
        let mut projection = crate::IDENTITY;
        projection[3] = 2.;
        let saved = projection;
        let offset = offsets(2).unwrap()[1];
        for size in [(0, 4), (8, 0)] {
            shift_projection(&mut projection, size, offset);
            assert_eq!(projection, saved);
        }
        shift_projection(&mut projection, (8, 4), offset);
        assert_eq!(&projection[..4], &[0.875, 0.25, 0., 2.]);
        assert_eq!(&projection[12..], &[-0.0625, 0.125, 0., 1.]);
    }

    #[test]
    fn resolve_rounds_each_channel_once_and_rejects_mismatched_planes() {
        let mut planes = [0, 1, 0, 0].map(|v| {
            let mut plane = RenderTarget::color_only(1, 1, false);
            plane.color.copy_from_slice(&[v, 255, 255 - v, 127]);
            plane
        });
        let mut out = [0; 4];
        assert!(resolve(&planes[..2], &mut out));
        assert_eq!(out, [1, 255, 255, 127]);
        assert!(resolve(&planes, &mut out));
        assert_eq!(out, [0, 255, 255, 127]);
        assert!(!resolve(&planes[..3], &mut out));
        assert!(!resolve(&planes, &mut out[..3]));
        planes[1].color.pop();
        assert!(!resolve(&planes, &mut out));
        assert_eq!(out, [0, 255, 255, 127]);
    }
}
