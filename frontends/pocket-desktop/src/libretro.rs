//! GL programs and intermediate images for a linear chain of Libretro passes.
use eframe::glow::{self, HasContext};
use pocket_library::shader_preset::{Parameter, Preset, Values};

fn link(gl: &glow::Context, source: &str, params: &[Parameter]) -> Result<glow::Program, String> {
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
    let vertex = format!("#define VERTEX 1\n#define PARAMETER_UNIFORM 1\n#define main pocketVertex\n#line 1\n{body}\n{adapter}");
    let fragment = format!("#define FRAGMENT 1\n#define PARAMETER_UNIFORM 1\n#line 1\n{source}\n");
    let program = crate::display_program::link_sources(gl, &vertex, &fragment)?;
    if let Err(e) = check_inputs(gl, program, params) {
        unsafe {
            gl.delete_program(program);
        }
        return Err(e);
    }
    Ok(program)
}

// Validate the linked interface, including uniforms hidden behind macros.
fn check_inputs(gl: &glow::Context, p: glow::Program, params: &[Parameter]) -> Result<(), String> {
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
                ("u_windowDepth", glow::SAMPLER_2D, 1) => (),
                ("u_windowDepth", _, _) => return Err("Expected sampler2D u_windowDepth".into()),
                (
                    "OrigInputSize" | "OrigTextureSize" | "InputSize" | "TextureSize"
                    | "OutputSize" | "u_origin" | "u_dx" | "u_dy",
                    glow::FLOAT_VEC2,
                    1,
                ) => (),
                (id, glow::FLOAT, 1) if params.iter().any(|p| p.id == id) => (),
                ("FrameDirection" | "FrameCount", glow::INT, 1) => (),
                _ => return Err(format!("Unsupported uniform: {}", u.name)),
            }
        }
        if !texture {
            return Err("Missing Texture sampler".into());
        }
    }
    Ok(())
}

struct Stage {
    program: glow::Program,
    linear: bool,
    scale: u32,
    viewport: [bool; 2],
    frame_count: Option<glow::UniformLocation>,
    parameters: Vec<(glow::UniformLocation, usize)>,
    sizes: [Option<glow::UniformLocation>; 5],
    transform: [Option<glow::UniformLocation>; 3],
}

struct Target {
    texture: glow::Texture,
    framebuffer: glow::Framebuffer,
    size: [u32; 2],
}

impl Target {
    unsafe fn new(gl: &glow::Context, size: [u32; 2]) -> Result<Self, String> {
        let texture = gl.create_texture()?;
        let framebuffer = gl.create_framebuffer().map_err(|error| {
            gl.delete_texture(texture);
            error
        })?;
        let target = Self {
            texture,
            framebuffer,
            size,
        };
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            size[0] as i32,
            size[1] as i32,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            None,
        );
        filter(gl, glow::LINEAR);
        for key in [glow::TEXTURE_WRAP_S, glow::TEXTURE_WRAP_T] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, key, glow::CLAMP_TO_EDGE as i32);
        }
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(framebuffer));
        gl.framebuffer_texture_2d(
            glow::DRAW_FRAMEBUFFER,
            glow::COLOR_ATTACHMENT0,
            glow::TEXTURE_2D,
            Some(texture),
            0,
        );
        let status = gl.check_framebuffer_status(glow::DRAW_FRAMEBUFFER);
        if gl.get_error() != glow::NO_ERROR || status != glow::FRAMEBUFFER_COMPLETE {
            target.release(gl);
            return Err("Cannot allocate intermediate RGBA8 image".into());
        }
        Ok(target)
    }
    unsafe fn release(self, gl: &glow::Context) {
        gl.delete_framebuffer(self.framebuffer);
        gl.delete_texture(self.texture);
    }
}

unsafe fn filter(gl: &glow::Context, mode: u32) {
    for key in [glow::TEXTURE_MIN_FILTER, glow::TEXTURE_MAG_FILTER] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, key, mode as i32);
    }
}

fn dimensions(
    size: [u32; 2],
    output: [u32; 2],
    scales: impl Iterator<Item = (u32, [bool; 2])>,
    limit: u32,
) -> Result<Vec<[u32; 2]>, String> {
    let mut previous = size;
    let mut remaining = 64 * 1024 * 1024u64;
    let mut sizes = Vec::new();
    for (scale, viewport) in scales {
        let next: [u32; 2] = std::array::from_fn(|axis| {
            let base = if viewport[axis] {
                output[axis]
            } else {
                previous[axis]
            };
            base.saturating_mul(scale)
        });
        if next.iter().any(|v| *v == 0 || *v > limit) {
            return Err("Shader texture exceeds GPU limit".into());
        }
        let bytes = 4 * u64::from(next[0]) * u64::from(next[1]);
        remaining = remaining
            .checked_sub(bytes)
            .ok_or("Shader targets exceed 64 MiB")?;
        sizes.push(next);
        previous = next;
    }
    Ok(sizes)
}

unsafe fn current_target(gl: &glow::Context) -> Option<glow::Framebuffer> {
    std::num::NonZeroU32::new(gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING) as u32)
        .map(glow::NativeFramebuffer)
}

#[derive(Default)]
pub struct Chain {
    pub needs_depth: bool,
    stages: Vec<Stage>,
    last_image: Option<u64>,
    frame_count: i32,
    targets: Vec<Target>,
    input: [u32; 2],
    viewport: [i32; 4],
    output: [u32; 2],
    params: Vec<Parameter>,
    pending_values: Option<Vec<f32>>,
}

impl Chain {
    pub fn new(
        gl: &glow::Context,
        preset: Preset,
        values: &Values,
        input: [u32; 2],
        rotated: bool,
    ) -> Result<Self, String> {
        let mut chain = Self {
            params: preset.parameters,
            ..Self::default()
        };
        chain.set_values(values);
        let result = (|| {
            for (i, pass) in preset.passes.iter().enumerate() {
                let program = link(gl, &pass.code, &chain.params)
                    .map_err(|e| format!("Pass {}: {e}", i + 1))?;
                let location = |key: &str| unsafe { gl.get_uniform_location(program, key) };
                let parameters = chain
                    .params
                    .iter()
                    .enumerate()
                    .filter_map(|(i, p)| location(&p.id).map(|l| (l, i)))
                    .collect();
                chain.stages.push(Stage {
                    program,
                    linear: pass.linear,
                    scale: pass.scale,
                    viewport: pass.viewport,
                    parameters,
                    frame_count: location("FrameCount"),
                    sizes: [
                        "OrigInputSize",
                        "OrigTextureSize",
                        "InputSize",
                        "TextureSize",
                        "OutputSize",
                    ]
                    .map(location),
                    transform: ["u_origin", "u_dx", "u_dy"].map(location),
                });
                unsafe {
                    gl.use_program(Some(program));
                    gl.uniform_1_i32(location("FrameDirection").as_ref(), 1);
                    if let Some(depth) = location("u_windowDepth") {
                        gl.uniform_1_i32(Some(&depth), 1);
                        chain.needs_depth = true;
                    }
                    gl.use_program(None);
                }
            }
            chain.resize(gl, input, rotated)
        })();
        if let Err(e) = result {
            chain.release(gl);
            return Err(e);
        }
        Ok(chain)
    }

    #[cfg(test)]
    pub fn target_sizes(&self) -> Vec<[u32; 2]> {
        self.targets.iter().map(|t| t.size).collect()
    }

    pub fn set_values(&mut self, values: &Values) {
        self.pending_values = Some(self.params.iter().map(|p| p.value(values)).collect());
    }

    pub fn resize(
        &mut self,
        gl: &glow::Context,
        input: [u32; 2],
        rotated: bool,
    ) -> Result<(), String> {
        unsafe {
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut self.viewport);
        }
        let mut output = [self.viewport[2] as u32, self.viewport[3] as u32];
        if rotated {
            output.swap(0, 1);
        }
        if self.input == input && self.output == output {
            return Ok(());
        }
        self.output = output;
        if self.stages.len() > 1 {
            unsafe {
                let limit = gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE) as u32;
                let sizes = dimensions(
                    input,
                    output,
                    self.stages[..self.stages.len() - 1]
                        .iter()
                        .map(|s| (s.scale, s.viewport)),
                    limit,
                )?;
                if self
                    .targets
                    .iter()
                    .map(|t| t.size)
                    .eq(sizes.iter().copied())
                {
                    self.input = input;
                    return Ok(());
                }
                let saved = current_target(gl);
                for old in self.targets.drain(..) {
                    old.release(gl);
                }
                let result = sizes.into_iter().try_for_each(|size| {
                    Target::new(gl, size).map(|target| self.targets.push(target))
                });
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, saved);
                result?;
            }
        }
        self.input = input;
        Ok(())
    }

    pub unsafe fn draw(
        &mut self,
        gl: &glow::Context,
        mut texture: glow::Texture,
        uv: [f32; 6],
        image: Option<u64>,
    ) {
        // Each linked program retains its uniforms between draws. Apply changes to all passes once.
        let values = self.pending_values.take();
        // Count distinct game images, never UI repaints or intermediate passes.
        if self.last_image != image {
            if self.last_image.is_some() {
                self.frame_count = self.frame_count.wrapping_add(1) & i32::MAX;
            }
            self.last_image = image;
        }
        let viewport = self.viewport;
        let output = self.output;
        let mut input = self.input;
        if !self.targets.is_empty() {
            let saved = current_target(gl);
            let caps = [
                glow::SCISSOR_TEST,
                glow::BLEND,
                glow::DITHER,
                glow::DEPTH_TEST,
                glow::STENCIL_TEST,
                glow::CULL_FACE,
            ];
            let enabled = caps.map(|c| gl.is_enabled(c));
            let mut mask = [0; 4];
            gl.get_parameter_i32_slice(glow::COLOR_WRITEMASK, &mut mask);
            gl.color_mask(true, true, true, true);
            for cap in caps {
                gl.disable(cap);
            }
            for (stage, target) in self.stages.iter().zip(&self.targets) {
                gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(target.framebuffer));
                gl.viewport(0, 0, target.size[0] as i32, target.size[1] as i32);
                // Row zero is the first source row. Rotate only on the final draw.
                stage.draw(
                    gl,
                    texture,
                    [self.input, input, target.size],
                    [0., 1., 1., 0., 0., -1.],
                    values.as_deref(),
                    self.frame_count,
                );
                input = target.size;
                texture = target.texture;
            }
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, saved);
            gl.viewport(viewport[0], viewport[1], viewport[2], viewport[3]);
            gl.color_mask(mask[0] != 0, mask[1] != 0, mask[2] != 0, mask[3] != 0);
            for (cap, on) in caps.into_iter().zip(enabled) {
                if on {
                    gl.enable(cap);
                }
            }
        }
        self.stages.last().unwrap().draw(
            gl,
            texture,
            [self.input, input, output],
            uv,
            values.as_deref(),
            self.frame_count,
        );
    }

    pub fn release(self, gl: &glow::Context) {
        unsafe {
            for stage in self.stages {
                gl.delete_program(stage.program);
            }
            for target in self.targets {
                target.release(gl);
            }
        }
    }
}

impl Stage {
    unsafe fn draw(
        &self,
        gl: &glow::Context,
        texture: glow::Texture,
        [original, input, output]: [[u32; 2]; 3],
        uv: [f32; 6],
        values: Option<&[f32]>,
        frame_count: i32,
    ) {
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.use_program(Some(self.program));
        if let Some(loc) = &self.frame_count {
            gl.uniform_1_i32(Some(loc), frame_count);
        }
        for (loc, pair) in self.transform.iter().zip(uv.chunks_exact(2)) {
            gl.uniform_2_f32(loc.as_ref(), pair[0], pair[1]);
        }
        for (loc, size) in self
            .sizes
            .iter()
            .zip([original, original, input, input, output])
        {
            gl.uniform_2_f32(loc.as_ref(), size[0] as f32, size[1] as f32);
        }
        if let Some(values) = values {
            for (location, index) in &self.parameters {
                gl.uniform_1_f32(Some(location), values[*index]);
            }
        }
        if !self.linear {
            filter(gl, glow::NEAREST);
        }
        gl.draw_arrays(glow::TRIANGLES, 0, 3);
        if !self.linear {
            filter(gl, glow::LINEAR);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn intermediate_budget_is_aggregate_and_checks_each_axis() {
        assert_eq!(
            dimensions(
                [320, 240],
                [800, 600],
                [(2, [false; 2]), (1, [true, false])].into_iter(),
                4096
            )
            .unwrap(),
            [[640, 480], [800, 480]]
        );
        assert!(dimensions([4096, 4096], [1; 2], [(1, [false; 2]); 2].into_iter(), 8192).is_err());
        assert!(dimensions([4096, 1], [1; 2], [(2, [false; 2])].into_iter(), 4096).is_err());
    }
}
