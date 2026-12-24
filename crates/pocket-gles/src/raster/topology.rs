//! Primitive order shared by clipping, software rasterization and GPU packing.
use crate::consts::*;

/// Visit complete primitives, keeping the provoking vertex last even when
/// reversing odd triangles in a strip. False denotes an unsupported mode.
pub(crate) fn visit<T: Copy>(mode: u32, vertices: &[T], mut emit: impl FnMut(&[T])) -> bool {
    match mode {
        GL_POINTS => {
            for v in vertices {
                emit(std::slice::from_ref(v));
            }
        }
        GL_LINES => {
            for line in vertices.chunks_exact(2) {
                emit(line);
            }
        }
        GL_LINE_STRIP | GL_LINE_LOOP => {
            for line in vertices.windows(2) {
                emit(line);
            }
            if mode == GL_LINE_LOOP && vertices.len() > 1 {
                emit(&[vertices[vertices.len() - 1], vertices[0]]);
            }
        }
        GL_TRIANGLES => {
            for triangle in vertices.chunks_exact(3) {
                emit(triangle);
            }
        }
        GL_TRIANGLE_STRIP => {
            for (i, v) in vertices.windows(3).enumerate() {
                if i % 2 == 0 {
                    emit(v);
                } else {
                    emit(&[v[1], v[0], v[2]]);
                }
            }
        }
        GL_TRIANGLE_FAN => {
            for i in 2..vertices.len() {
                emit(&[vertices[0], vertices[i - 1], vertices[i]]);
            }
        }
        _ => return false,
    }
    true
}
#[cfg(test)]
mod tests {
    use super::*;
    fn order(mode: u32, n: u8) -> Vec<Vec<u8>> {
        let mut result = Vec::new();
        assert!(visit(mode, &(0..n).collect::<Vec<_>>(), |p| result
            .push(p.to_vec())));
        result
    }
    #[test]
    fn strips_preserve_winding_and_provoking_vertex() {
        assert_eq!(
            order(GL_TRIANGLE_STRIP, 5),
            [[0, 1, 2], [2, 1, 3], [2, 3, 4]]
        );
        assert_eq!(order(GL_TRIANGLE_FAN, 5), [[0, 1, 2], [0, 2, 3], [0, 3, 4]]);
        assert_eq!(order(GL_TRIANGLES, 5), [[0, 1, 2]]);
    }
    #[test]
    fn loop_closure_and_incomplete_primitives() {
        assert!(order(GL_LINE_LOOP, 1).is_empty());
        assert_eq!(order(GL_LINE_LOOP, 3), [[0, 1], [1, 2], [2, 0]]);
        assert_eq!(order(GL_LINE_STRIP, 3), [[0, 1], [1, 2]]);
        assert_eq!(order(GL_LINES, 3), [[0, 1]]);
        assert_eq!(order(GL_POINTS, 2), [[0], [1]]);
        assert!(!visit(u32::MAX, &[1, 2, 3], |_| panic!()));
    }
}
