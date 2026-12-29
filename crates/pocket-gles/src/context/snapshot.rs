//! Fixed-function state without a native renderer or attached EGL surface.
use super::*;
use crate::combiner_program::ProgramObjectSnapshot;
use crate::texture::TextureSnapshot;
use std::collections::BTreeMap;

#[derive(serde::Serialize, serde::Deserialize)]
pub struct ContextSnapshot {
    attributes: attrib::Stacks,
    es11: es11::Es11State,
    gpu_requested: bool,
    internal_resolution: u8,
    matrix_mode: MatrixMode,
    modelview: MatrixStack,
    palette_matrices: [MatrixStack; 32],
    palette_index: usize,
    projection: MatrixStack,
    texture_matrix: [MatrixStack; MAX_TEXTURE_UNITS],
    current_color: [f32; 4],
    current_texcoord: [f32; 4],
    current_normal: [f32; 3],
    lighting: crate::lighting::LightingState,
    vertex_array: ArrayPointer,
    point_size_array: ArrayPointer,
    color_array: ArrayPointer,
    normal_array: ArrayPointer,
    client_active_texture: u32,
    active_texture: u32,
    texture_units: [TextureUnitState; MAX_TEXTURE_UNITS],
    bound_texture: u32,
    next_texture_name: u32,
    buffers: HashMap<u32, Buffer>,
    array_buffer: u32,
    element_array_buffer: u32,
    next_buffer_name: u32,
    names: sharing::ObjectNames,
    external_references: ObjectReferences,
    state: PipelineState,
    clear_color: [f32; 4],
    clear_depth: f32,
    driver: GlesDriver,
    cull_enabled: bool,
    scissor_enabled: bool,
    scissor_box: Option<(i32, i32, i32, i32)>,
    cull_mode: CullMode,
    error: u32,
    textures: BTreeMap<u32, TextureSnapshot>,
    combiner_programs: ProgramObjectSnapshot,
}

/// Payload for an EGL window, pixmap or pbuffer. The software cache is
/// preserved for the software path. Native attachments remain authoritative
/// on hardware and include depth at the original render resolution.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct SurfaceSnapshot {
    width: u32,
    height: u32,
    rgb565: bool,
    color: Vec<u8>,
    depth: Vec<f32>,
    native: Option<crate::gpu::SurfaceImage>,
    failed: bool,
}

/// Keep the extra attachments in the EGL section only. Managed GLES
/// and D3DM serialize the original single-target payload independently.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct EglSurfaceSnapshot {
    surface: SurfaceSnapshot,
    samples: SavedSamples,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum SavedSamples {
    Software(SamplePlanes),
    Native(Vec<crate::gpu::SurfaceImage>),
}

impl EglSurfaceSnapshot {
    pub fn requires_native_renderer(&self) -> bool {
        self.surface.requires_native_renderer()
    }

    pub fn discard_native_attachment(&mut self) {
        self.surface.native = None;
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.surface.width, self.surface.height)
    }

    pub fn sample_count(&self) -> u32 {
        match &self.samples {
            SavedSamples::Software(s) => s.planes.len() as u32,
            SavedSamples::Native(s) => s.len() as u32,
        }
    }

    fn capture(
        target: &RenderTarget,
        samples: &SamplePlanes,
        renderer: Option<&crate::gpu::Renderer>,
        failed: bool,
    ) -> Result<Self, String> {
        let frame = renderer
            .map(|gpu| gpu.capture_native_surface())
            .transpose()?;
        let (native, samples) = match frame {
            Some(f) if f.sample_count() != 0 => (Some(f.primary), SavedSamples::Native(f.samples)),
            other => (
                other.map(|f| f.primary),
                SavedSamples::Software(samples.clone()),
            ),
        };
        Ok(Self {
            surface: SurfaceSnapshot {
                width: target.width,
                height: target.height,
                rgb565: target.rgb565,
                color: target.color.clone(),
                depth: target.depth.clone(),
                native,
                failed,
            },
            samples,
        })
    }

    pub fn restore_for_driver(
        self,
        render_policy: u8,
        driver: GlesDriver,
    ) -> Result<SurfaceBuffers, String> {
        let count = self.sample_count() as usize;
        let s = self.surface;
        let pixels = (s.width as usize)
            .checked_mul(s.height as usize)
            .ok_or("saved surface dimensions overflow")?;
        if pixels.checked_mul(4) != Some(s.color.len())
            || (!s.depth.is_empty() && s.depth.len() != pixels)
            || (count != 0
                && (driver != GlesDriver::Intel2700G
                    || !s.rgb565
                    || s.depth.len() != pixels
                    || !SamplePlanes::valid_size(s.width, s.height, count)))
        {
            return Err("invalid saved EGL surface geometry".into());
        }
        let (samples, native_samples) = match self.samples {
            SavedSamples::Software(samples) => {
                if (count == 0 && samples.dirty)
                    || samples.planes.iter().any(|p| {
                        p.width != s.width
                            || p.height != s.height
                            || !p.rgb565
                            || p.stencil.is_some()
                            || p.color.len() != s.color.len()
                            || p.depth.len() != pixels
                            || p.depth.iter().any(|z| !(0.0..=1.0).contains(z))
                    })
                {
                    return Err("invalid saved EGL sample planes".into());
                }
                (samples, Vec::new())
            }
            SavedSamples::Native(planes) => {
                if count == 0 || s.native.is_none() {
                    return Err("missing native sample attachments".into());
                }
                // Native images are authoritative. Rebuild the CPU cache on first read.
                (
                    SamplePlanes {
                        planes: vec![RenderTarget::with_format(s.width, s.height, true); count],
                        dirty: true,
                    },
                    planes,
                )
            }
        };
        let gpu = s
            .native
            .map(|primary| {
                crate::gpu::NativeSurfaceSnapshot {
                    primary,
                    samples: native_samples,
                }
                .build_renderer(
                    s.width,
                    s.height,
                    samples.scale(render_policy),
                    driver,
                )
            })
            .transpose()?;
        Ok(SurfaceBuffers {
            target: RenderTarget {
                width: s.width,
                height: s.height,
                rgb565: s.rgb565,
                color: s.color,
                depth: s.depth,
                stencil: None,
            },
            samples,
            gpu,
            failed: s.failed,
        })
    }
}

impl SurfaceSnapshot {
    pub fn requires_native_renderer(&self) -> bool {
        self.native.is_some()
    }

    pub fn restore(self, render_policy: u8) -> Result<SurfaceBuffers, String> {
        self.restore_for_driver(render_policy, GlesDriver::Generic)
    }

    pub fn restore_for_driver(
        self,
        render_policy: u8,
        driver: GlesDriver,
    ) -> Result<SurfaceBuffers, String> {
        EglSurfaceSnapshot {
            surface: self,
            samples: SavedSamples::Software(SamplePlanes::default()),
        }
        .restore_for_driver(render_policy, driver)
    }
}

impl SurfaceBuffers {
    pub fn capture_egl_snapshot(&self) -> Result<EglSurfaceSnapshot, String> {
        EglSurfaceSnapshot::capture(&self.target, &self.samples, self.gpu.as_ref(), self.failed)
    }
}

impl Context {
    pub fn capture_egl_surface(&self) -> Result<EglSurfaceSnapshot, String> {
        EglSurfaceSnapshot::capture(
            &self.target,
            &self.samples,
            self.gpu.as_ref(),
            self.gpu_failed,
        )
    }

    pub fn capture_surface(&self) -> Result<SurfaceSnapshot, String> {
        if self.sample_count() != 0 {
            return Err("multisample surfaces require an EGL snapshot".into());
        }
        Ok(self.capture_egl_surface()?.surface)
    }

    /// Capture state independently of the draw surface. EGL owns that surface
    /// and must capture it separately, including the native depth attachment.
    pub fn capture_state(
        &self,
        reader: &mut Option<crate::gpu::SharedReadback>,
    ) -> Result<ContextSnapshot, String> {
        let textures = self
            .textures
            .iter()
            .map(|(&id, texture)| {
                texture
                    .capture_snapshot(reader)
                    .map(|texture| (id, texture))
            })
            .collect::<Result<_, _>>()?;

        Ok(ContextSnapshot {
            attributes: self.attributes.clone(),
            es11: self.es11.clone(),
            gpu_requested: self.gpu_requested,
            internal_resolution: self.internal_resolution,
            matrix_mode: self.matrix_mode,
            modelview: self.modelview.clone(),
            palette_matrices: self.palette_matrices.clone(),
            palette_index: self.palette_index,
            projection: self.projection.clone(),
            texture_matrix: self.texture_matrix.clone(),
            current_color: self.current_color,
            current_texcoord: self.current_texcoord,
            current_normal: self.current_normal,
            lighting: self.lighting,
            vertex_array: self.vertex_array,
            point_size_array: self.point_size_array,
            color_array: self.color_array,
            normal_array: self.normal_array,
            client_active_texture: self.client_active_texture,
            active_texture: self.active_texture,
            texture_units: self.texture_units,
            bound_texture: self.bound_texture,
            next_texture_name: self.next_texture_name,
            buffers: self.buffers.clone(),
            array_buffer: self.array_buffer,
            element_array_buffer: self.element_array_buffer,
            next_buffer_name: self.next_buffer_name,
            names: self.names.clone(),
            external_references: self.external_references.clone(),
            state: self.state.clone(),
            clear_color: self.clear_color,
            clear_depth: self.clear_depth,
            driver: self.driver,
            cull_enabled: self.cull_enabled,
            scissor_enabled: self.scissor_enabled,
            scissor_box: self.scissor_box,
            cull_mode: self.cull_mode,
            error: self.error,
            textures,
            combiner_programs: self.combiner_programs.capture_snapshot(),
        })
    }
}

impl ContextSnapshot {
    /// Reconstruct guest state. The caller attaches the restored surface
    /// before making this context current.
    pub fn restore(self) -> Result<Context, String> {
        if self.palette_index >= self.palette_matrices.len()
            || self.active_texture as usize >= self.driver.texture_units()
            || self.client_active_texture as usize >= self.driver.coordinate_sets()
        {
            return Err("invalid saved GLES state index".into());
        }
        let programs = self
            .combiner_programs
            .restore(self.driver)
            .map_err(|_| "invalid saved combiner program")?;
        let mut context = Context::new_rgb565(1, 1);
        self.attributes.validate(self.driver)?;
        context.attributes = self.attributes;
        context.es11 = self.es11;
        context.gpu_requested = self.gpu_requested;
        context.internal_resolution = self.internal_resolution;
        context.matrix_mode = self.matrix_mode;
        context.modelview = self.modelview;
        context.palette_matrices = self.palette_matrices;
        context.palette_index = self.palette_index;
        context.projection = self.projection;
        context.texture_matrix = self.texture_matrix;
        context.current_color = self.current_color;
        context.current_texcoord = self.current_texcoord;
        context.current_normal = self.current_normal;
        context.lighting = self.lighting;
        context.vertex_array = self.vertex_array;
        context.point_size_array = self.point_size_array;
        context.color_array = self.color_array;
        context.normal_array = self.normal_array;
        context.client_active_texture = self.client_active_texture;
        context.active_texture = self.active_texture;
        context.texture_units = self.texture_units;
        context.bound_texture = self.bound_texture;
        context.next_texture_name = self.next_texture_name;
        context.buffers = self.buffers;
        context.array_buffer = self.array_buffer;
        context.element_array_buffer = self.element_array_buffer;
        context.next_buffer_name = self.next_buffer_name;
        context.names = self.names;
        context.external_references = self.external_references;
        context.state = self.state;
        context.clear_color = self.clear_color;
        context.clear_depth = self.clear_depth;
        context.driver = self.driver;
        context.cull_enabled = self.cull_enabled;
        context.scissor_enabled = self.scissor_enabled;
        context.scissor_box = self.scissor_box;
        context.cull_mode = self.cull_mode;
        context.error = self.error;
        context.combiner_programs = programs;
        context.textures = self
            .textures
            .into_iter()
            .map(|(id, texture)| texture.restore().map(|texture| (id, texture)))
            .collect::<Result<_, _>>()?;
        Ok(context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_state_restores_vbo_and_retains_deleted_texture_objects() {
        let mut context = Context::new_rgb565(4, 4);
        context.bind_buffer(GL_ARRAY_BUFFER, 18);
        context.buffer_data(GL_ARRAY_BUFFER, 4, Some(&[1, 2, 3, 4]), GL_STATIC_DRAW);
        context.vertex_array.buffer = context.array_buffer;
        context.bind_buffer(GL_ARRAY_BUFFER, 0);
        context.bind_texture(GL_TEXTURE_2D, 12);
        let id = context.bound_texture;
        context
            .textures
            .get_mut(&id)
            .unwrap()
            .set_level(0, 1, 1, vec![10, 20, 30, 255]);
        // Keep a local reference after a peer removes the guest-visible name.
        let refs = context.object_references();
        context.set_external_object_references(refs);
        context.delete_textures(&[12]);
        context.current_color = [1., 0.25, 0.5, 1.];
        assert!(context.modelview.push());
        let mut matrix = matrix::IDENTITY;
        matrix[12] = 2.;
        context.modelview.load(matrix);

        let bytes = serde_json::to_vec(&context.capture_state(&mut None).unwrap()).unwrap();
        let snapshot: ContextSnapshot = serde_json::from_slice(&bytes).unwrap();
        let mut restored = snapshot.restore().unwrap();
        assert_eq!(
            restored.buffers[&restored.vertex_array.buffer].data,
            [1, 2, 3, 4]
        );
        assert_eq!(restored.current_color, [1., 0.25, 0.5, 1.]);
        assert_eq!(restored.modelview.current(), &matrix);
        assert!(restored.modelview.pop());
        assert_eq!(restored.modelview.current(), &matrix::IDENTITY);
        assert_eq!(restored.textures[&id].rgba, [10, 20, 30, 255]);
        assert!(restored.texture_object_ids(&[12]).is_empty());
    }
}
