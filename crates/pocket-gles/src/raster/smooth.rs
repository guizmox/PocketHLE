//! ES 1.1 §§3.3–3.4. Clip the point center / line first, then expand in
//! window space. Both backends sample the same disk or oriented rectangle.
use super::{clip_distance, clip_line, PipelineState, Vertex};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coverage {
    pub(crate) center: [f32; 2],
    pub(crate) axis: [f32; 2],
    pub(crate) radius: f32,
    // Zero denotes a disk. Degenerate lines are discarded before expansion.
    pub(crate) half_length: f32,
}

impl Coverage {
    pub(super) fn fraction(self, x: f32, y: f32) -> f32 {
        let [u, v] = self.axis;
        let mut hits = 0;
        for j in 0..4 {
            for i in 0..4 {
                let dx = x - self.center[0] + (i as f32 - 1.5) * 0.25;
                let dy = y - self.center[1] + (j as f32 - 1.5) * 0.25;
                let inside = if self.half_length == 0. {
                    dx * dx + dy * dy < self.radius * self.radius
                } else {
                    (dx * u + dy * v).abs() < self.half_length
                        && (dy * u - dx * v).abs() < self.radius
                };
                hits += u32::from(inside);
            }
        }
        hits as f32 / 16.
    }
}

/// Emit one bounded strip per primitive. The two outer strips on a line
/// extend the end colors, UVs and depth without stretching interpolation.
pub(crate) fn draw<E>(
    state: &PipelineState,
    size: (u32, u32),
    points: bool,
    range: [f32; 2],
    vertices: &[Vertex],
    mut emit: impl FnMut(&PipelineState, &[Vertex]) -> Result<(), E>,
) -> Result<(), E> {
    let (x, y, w, h) = state.viewport;
    if w <= 0 || h <= 0 || size.0 == 0 || size.1 == 0 {
        return Ok(());
    }
    let position = |v: Vertex| {
        [
            x as f32 + (v.pos[0] / v.pos[3] + 1.) * w as f32 * 0.5,
            y as f32 + (v.pos[1] / v.pos[3] + 1.) * h as f32 * 0.5,
        ]
    };
    let mut pass = state.clone();
    pass.viewport = (0, 0, size.0 as i32, size.1 as i32);
    pass.cull = None;
    pass.polygon_offset = false;
    pass.two_sided_lighting = false;
    // Flat colors have already been applied to the original endpoints.
    pass.smooth_shading = true;
    for primitive in vertices.chunks_exact(if points { 1 } else { 2 }) {
        let [a, b] = if points {
            let v = primitive[0];
            if (0..6).any(|p| clip_distance(&v, p) < 0.) {
                continue;
            }
            [v, v]
        } else {
            let Some(line) = clip_line([primitive[0], primitive[1]]) else {
                continue;
            };
            line
        };
        if [a, b]
            .iter()
            .any(|v| v.pos[3] <= 0. || !v.pos.iter().all(|n| n.is_finite()))
        {
            continue;
        }
        let start = position(a);
        let end = position(b);
        let dx = end[0] - start[0];
        let dy = end[1] - start[1];
        let len = dx.hypot(dy);
        if !points && len == 0. {
            continue;
        }
        let [u, v] = if points {
            [1., 0.]
        } else {
            [dx / len, dy / len]
        };
        let width = if !points {
            state.line_width
        } else if a.point_width >= 0. {
            a.point_width
        } else {
            state.point_size
        };
        let radius = width.clamp(range[0], range[1]) * 0.5;
        pass.coverage = Some(Coverage {
            center: [start[0] + dx * 0.5, start[1] + dy * 0.5],
            axis: [u, v],
            radius,
            half_length: len * 0.5,
        });
        // One pixel of padding includes fragments whose center lies outside.
        let side = radius + 1.;
        let edge = |mut vertex: Vertex, p: [f32; 2], along: f32, across: f32| {
            let px = p[0] + u * along - v * across;
            let py = p[1] + v * along + u * across;
            vertex.pos[0] = (2. * px / size.0 as f32 - 1.) * vertex.pos[3];
            vertex.pos[1] = (2. * py / size.1 as f32 - 1.) * vertex.pos[3];
            vertex
        };
        if points {
            emit(
                &pass,
                &[
                    edge(a, start, -side, -side),
                    edge(a, start, -side, side),
                    edge(a, start, side, -side),
                    edge(a, start, side, side),
                ],
            )?;
        } else {
            emit(
                &pass,
                &[
                    edge(a, start, -1., -side),
                    edge(a, start, -1., side),
                    edge(a, start, 0., -side),
                    edge(a, start, 0., side),
                    edge(b, end, 0., -side),
                    edge(b, end, 0., side),
                    edge(b, end, 1., -side),
                    edge(b, end, 1., side),
                ],
            )?;
        }
    }
    Ok(())
}
