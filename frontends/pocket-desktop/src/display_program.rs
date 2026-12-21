//! Compile the full-screen display programs on the current desktop GL or ES context.
use eframe::glow::{self, HasContext};

const VERTEX: &str = include_str!("../../shared-assets/shaders/reconstruction.vert");

pub(crate) fn link(gl: &glow::Context, fragment: &str) -> Result<glow::Program, String> {
    link_sources(gl, VERTEX, fragment)
}

pub(crate) fn link_sources(
    gl: &glow::Context,
    vertex: &str,
    fragment: &str,
) -> Result<glow::Program, String> {
    let prefix = if gl.version().is_embedded {
        "#version 300 es\nprecision highp float;\nprecision highp int;\n"
    } else {
        "#version 140\n"
    };
    unsafe {
        let program = gl.create_program()?;
        let mut attached = Vec::with_capacity(2);
        let result = (|| {
            for (kind, source) in [
                (glow::VERTEX_SHADER, vertex),
                (glow::FRAGMENT_SHADER, fragment),
            ] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, &format!("{prefix}{source}"));
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    let error = gl.get_shader_info_log(shader);
                    gl.delete_shader(shader);
                    return Err(error);
                }
                gl.attach_shader(program, shader);
                attached.push(shader);
            }
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
            Ok(program)
        })();
        // Detaching a shader that failed compilation would raise GL_INVALID_OPERATION.
        for shader in attached {
            gl.detach_shader(program, shader);
            gl.delete_shader(shader);
        }
        if result.is_err() {
            gl.delete_program(program);
        }
        result
    }
}
