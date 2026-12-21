//! Single-pass GLSL presets. Keep document parsing independent of the current context.
use eframe::glow::{self, HasContext};
use std::path::Path;

pub const MAX_SOURCE: usize = 65536;

#[derive(Debug)]
pub struct Preset {
    pub source: String,
    pub linear: bool,
}

impl Preset {
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        let text = std::str::from_utf8(bytes).map_err(|_| "Expected UTF-8 preset")?;
        let mut keys = std::collections::HashSet::new();
        let mut source = None;
        let mut linear = true;
        for line in text.trim_start_matches('\u{feff}').lines().map(str::trim) {
            if line.is_empty()
                || line.starts_with("//")
                || (line.starts_with('#')
                    && !line
                        .trim_start_matches('#')
                        .trim_start()
                        .starts_with("reference"))
            {
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .ok_or("Invalid preset line or reference")?;
            let key = key.trim();
            if !keys.insert(key) {
                return Err(format!("Duplicate preset key: {key}"));
            }
            let value = value.trim();
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(value);
            match (key, value) {
                ("shaders", "1")
                | ("wrap_mode0", "clamp_to_edge")
                | ("mipmap_input0", "false")
                | ("scale_type0", "viewport") => (),
                ("shader0", v) => source = Some(v),
                ("filter_linear0", "true" | "false") => linear = value == "true",
                ("shaders", _) => return Err("Only one pass is supported".into()),
                _ => return Err(format!("Unsupported preset option: {key}={value}")),
            }
        }
        let source = source.ok_or("Missing shader0")?;
        if !keys.contains("shaders")
            || source.len() > 240
            || !source.to_ascii_lowercase().ends_with(".glsl")
            || source.split('/').any(|s| {
                s.is_empty()
                    || s == "."
                    || s == ".."
                    || s.ends_with([' ', '.'])
                    || !s
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b" ._-".contains(&c))
            })
        {
            return Err("Expected shaders=1 and a local relative .glsl path".into());
        }
        Ok(Self {
            source: source.into(),
            linear,
        })
    }

    pub fn resolve(&self, path: &Path) -> Result<std::path::PathBuf, String> {
        let mut file = path.parent().ok_or("Missing preset directory")?.to_owned();
        for part in self.source.split('/') {
            file.push(part);
            if file.is_symlink() {
                return Err("Linked shader paths are unsupported".into());
            }
        }
        Ok(file)
    }
}

// Older packs contain non-UTF-8 comment bytes. Preserve the original file on disk.
pub fn code(bytes: &[u8]) -> Result<String, String> {
    let decoded = String::from_utf8_lossy(bytes);
    let s = decoded.trim_start_matches('\u{feff}');
    let s = s
        .strip_prefix("#version 130\n")
        .or_else(|| s.strip_prefix("#version 130\r\n"))
        .unwrap_or(s);
    if s.contains('\0')
        || !s.contains("VERTEX")
        || !s.contains("FRAGMENT")
        || !s.contains("COMPAT_ATTRIBUTE vec4 VertexCoord;")
        || !s.contains("COMPAT_ATTRIBUTE vec4 TexCoord;")
        || s.lines()
            .filter_map(|l| l.trim_start().strip_prefix('#'))
            .any(|d| {
                ["include", "extension", "version"]
                    .iter()
                    .any(|key| d.trim_start().starts_with(key))
            })
    {
        return Err(
            "Expected combined Libretro GLSL without includes, extensions or version".into(),
        );
    }
    Ok(s.to_owned())
}

pub fn link(gl: &glow::Context, source: &str) -> Result<glow::Program, String> {
    let body = source
        .replace("COMPAT_ATTRIBUTE vec4 VertexCoord;", "vec4 VertexCoord;")
        .replace("COMPAT_ATTRIBUTE vec4 TexCoord;", "vec4 TexCoord;")
        .replace(
            "COMPAT_ATTRIBUTE vec4 COLOR;",
            "const vec4 COLOR = vec4(1.0);",
        )
        .replace(
            "uniform mat4 MVPMatrix;",
            "const mat4 MVPMatrix = mat4(1.0);",
        );
    let adapter = include_str!("../../shared-assets/shaders/libretro.vert");
    let vertex = format!("#define VERTEX 1\n#define main pocketVertex\n#line 1\n{body}\n{adapter}");
    let fragment = format!("#define FRAGMENT 1\n#line 1\n{source}\n");
    let program = crate::display_program::link_sources(gl, &vertex, &fragment)?;
    if let Err(e) = check_inputs(gl, program) {
        unsafe {
            gl.delete_program(program);
        }
        return Err(e);
    }
    Ok(program)
}

// Validate the linked interface, including uniforms hidden behind macros.
fn check_inputs(gl: &glow::Context, p: glow::Program) -> Result<(), String> {
    unsafe {
        for i in 0..gl.get_active_attributes(p) {
            let a = gl
                .get_active_attribute(p, i)
                .ok_or("Unknown vertex input")?;
            if a.name != "gl_VertexID" {
                return Err(format!("Unsupported attribute: {}", a.name));
            }
        }
        let mut texture = false;
        for i in 0..gl.get_active_uniforms(p) {
            let u = gl.get_active_uniform(p, i).ok_or("Unknown uniform")?;
            match (u.name.as_str(), u.utype, u.size) {
                ("Texture", glow::SAMPLER_2D, 1) => texture = true,
                (
                    "InputSize" | "TextureSize" | "OutputSize" | "u_origin" | "u_dx" | "u_dy",
                    glow::FLOAT_VEC2,
                    1,
                ) => (),
                ("FrameDirection", glow::INT, 1) => (),
                _ => return Err(format!("Unsupported uniform: {}", u.name)),
            }
        }
        if !texture {
            return Err("Missing Texture sampler".into());
        }
    }
    Ok(())
}

pub unsafe fn draw(
    gl: &glow::Context,
    p: glow::Program,
    size: [u32; 2],
    rotated: bool,
    linear: bool,
) {
    for name in ["InputSize", "TextureSize"] {
        gl.uniform_2_f32(
            gl.get_uniform_location(p, name).as_ref(),
            size[0] as f32,
            size[1] as f32,
        );
    }
    if let Some(location) = gl.get_uniform_location(p, "OutputSize") {
        let mut viewport = [0; 4];
        gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
        if rotated {
            viewport.swap(2, 3);
        }
        gl.uniform_2_f32(Some(&location), viewport[2] as f32, viewport[3] as f32);
    }
    gl.uniform_1_i32(gl.get_uniform_location(p, "FrameDirection").as_ref(), 1);
    // Texture defaults to unit zero. Both reconstruction and SMAA own linear textures.
    let filter = |mode| {
        for param in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, param, mode as i32);
        }
    };
    if !linear {
        filter(glow::NEAREST);
    }
    gl.draw_arrays(glow::TRIANGLES, 0, 3);
    if !linear {
        filter(glow::LINEAR);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_single_pass_only() {
        for value in [
            "../a.glsl",
            "/file.glsl",
            "C:/file.glsl",
            "dir\\file.glsl",
            "a.png",
            "a//b.glsl",
            "a/./b.glsl",
            "a/.. /b.glsl",
        ] {
            assert!(Preset::parse(format!("shaders=1\nshader0={value}").as_bytes()).is_err());
        }
        let good = "shaders = \"1\"\r\nshader0 = shaders/a.glsl\n";
        assert!(Preset::parse(good.as_bytes()).unwrap().linear);
        for extra in [
            "shaders=2",
            "shader1=b.glsl",
            "filter_linear0=on",
            "textures=LUT",
            "scale_type0=source",
            "feedback_pass=0",
            "#reference other.glslp",
            "parameters=brightness",
        ] {
            assert!(
                Preset::parse(format!("{good}{extra}").as_bytes()).is_err(),
                "{extra}"
            );
        }
    }
}
