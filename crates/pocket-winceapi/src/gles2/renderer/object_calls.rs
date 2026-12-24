//! Guest GLES2 object calls. Dispatch and context activation stay in Renderer::gl_inner.
use super::*;

impl Renderer {
    pub(super) fn call_is_object(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let id = ctx.arg_u32(0)?;
        let objects = match name {
            "glIsBuffer" => &self.guest_buffers,
            "glIsFramebuffer" => &self.guest_framebuffers,
            "glIsRenderbuffer" => &self.guest_renderbuffers,
            _ => &self.guest_textures,
        };
        if !objects.contains(&id) {
            return Ok(0);
        }
        Ok(u32::from(invoke!(self, name, (id => u32), u8)))
    }

    pub(super) fn call_get_string(&mut self, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let value = match ctx.arg_u32(0)? {
            0x1f00 => "PocketHLE",
            0x1f01 => "Adreno 200 (PocketHLE)",
            0x1f02 => "OpenGL ES 2.0 PocketHLE",
            0x1f03 => "",
            0x8b8c => "OpenGL ES GLSL ES 1.00",
            _ => {
                self.reject(0x0500);
                return Ok(0);
            }
        };
        ctx.intern_string(value)
    }

    pub(super) fn call_link_program(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let program = ctx.arg_u32(0)?;
        let mut current = 0;
        invoke!(self, "glGetIntegerv", (0x8b8d => u32, &mut current => *mut i32), ());
        let before = if current as u32 == program
            && program != 0
            && invoke!(self, "glIsProgram", (program => u32), u8) != 0
        {
            let mut linked = 0;
            invoke!(self, "glGetProgramiv", (program => u32, 0x8b82 => u32, &mut linked => *mut i32), ());
            if linked != 0 {
                for _ in 0..16 {
                    let pending = invoke!(self, "glGetError", (), u32);
                    if pending == 0 {
                        break;
                    }
                    self.reject(pending);
                }
                Some(checkpoint::ProgramInterface::capture(self, program)?)
            } else {
                self.failed_program
                    .as_ref()
                    .filter(|(name, _)| *name == program)
                    .map(|(_, value)| value.clone())
            }
        } else {
            None
        };
        invoke!(self, name, (program => u32), ());
        self.remember_linked_program(program)?;
        if let Some(before) = before {
            let mut linked = 0;
            invoke!(self, "glGetProgramiv", (program => u32, 0x8b82 => u32, &mut linked => *mut i32), ());
            self.failed_program = (linked == 0).then_some((program, before));
        }

        Ok(0)
    }

    pub(super) fn call_active_texture(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let unit = ctx.arg_u32(0)?;
        if unit.wrapping_sub(GL_TEXTURE0) >= self.texture_units {
            return Ok(self.reject(0x0500));
        }
        if self.active_texture != unit {
            invoke!(self, name, (unit => u32), ());
            self.active_texture = unit;
        }

        Ok(0)
    }

    pub(super) fn call_toggle_attribute(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let index = ctx.arg_u32(0)?;
        if index >= self.max_attributes {
            return Ok(self.reject(0x0501));
        }
        let changed = if name == "glEnableVertexAttribArray" {
            self.enabled_attributes.insert(index)
        } else {
            self.enabled_attributes.remove(&index)
        };
        if changed {
            invoke!(self, name, (index => u32), ());
        }

        Ok(0)
    }

    pub(super) fn call_program_lifetime(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let program = ctx.arg_u32(0)?;
        invoke!(self, name, (program => u32), ());
        if name == "glDeleteProgram" {
            self.deleted_programs.insert(program);
        } else if !self.uniform_locations.is_empty() {
            // A rejected UseProgram must not redirect later uniforms.
            // Query only after relocation, never on the ordinary path.
            let mut current = 0;
            invoke!(self, "glGetIntegerv", (0x8b8d => u32, &mut current => *mut i32), ());
            self.uniform_program = current as u32;
        }
        if let Some(failed) = self.failed_program.as_ref().map(|(name, _)| *name) {
            let mut current = 0;
            invoke!(self, "glGetIntegerv", (0x8b8d => u32, &mut current => *mut i32), ());
            if current as u32 != failed {
                self.failed_program = None;
            }
        }
        self.reap_shader_sources()?;

        Ok(0)
    }

    pub(super) fn call_bind_texture(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (target, texture) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
        if self.private_texture(texture) {
            return Ok(self.reject(0x0502));
        }
        invoke!(self, name, (target => u32, texture => u32), ());
        if target == TEXTURE_2D {
            if let Some(edits) = &mut self.edits {
                edits.bind(self.active_texture, texture);
            }
        }
        if texture != 0 && matches!(target, TEXTURE_2D | 0x8513) {
            self.guest_textures.insert(texture);
        }

        Ok(0)
    }

    pub(super) fn call_bind_renderbuffer(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (target, buffer) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
        if buffer == self.window_depth_stencil {
            return Ok(self.reject(0x0502));
        }
        invoke!(self, name, (target => u32, buffer => u32), ());
        if target == RENDERBUFFER && buffer != 0 {
            self.guest_renderbuffers.insert(buffer);
        }

        Ok(0)
    }

    pub(super) fn call_bind_buffer(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (target, buffer) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
        if !matches!(target, ARRAY_BUFFER | ELEMENT_BUFFER) {
            return Ok(self.reject(0x0500));
        }
        if buffer != 0 && !self.guest_buffers.contains(&buffer) {
            return Ok(self.reject(0x0502));
        }
        let previous = if target == ARRAY_BUFFER {
            self.array
        } else {
            self.elements
        };
        if previous != buffer {
            invoke!(self, name, (target => u32, buffer => u32), ());
            if target == ARRAY_BUFFER {
                self.array = buffer;
            } else {
                self.elements = buffer;
            }
        }

        Ok(0)
    }

    pub(super) fn call_bind_framebuffer(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (target, framebuffer) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
        if target != FRAMEBUFFER {
            return Ok(self.reject(0x0500));
        }
        if framebuffer == self.default_fbo || (framebuffer != 0 && framebuffer == self.logical_fbo)
        {
            return Ok(self.reject(0x0502));
        }
        let changes_scale = self.scale > 1 && ((self.framebuffer == 0) != (framebuffer == 0));
        self.framebuffer = framebuffer;
        if framebuffer != 0 {
            self.guest_framebuffers.insert(framebuffer);
        }
        let default_fbo = self.default_fbo;
        invoke!(self, name, (target => u32, if framebuffer == 0 { default_fbo } else { framebuffer } => u32), ());
        if changes_scale {
            self.apply_window_rects()?;
        }

        Ok(0)
    }

    pub(super) fn call_viewport_or_scissor(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let rect = [
            ctx.arg_i32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_i32(2)?,
            ctx.arg_i32(3)?,
        ];
        if rect[2] < 0 || rect[3] < 0 {
            return Ok(self.reject(0x0501));
        }
        self.set_rect(name, rect)?;
        if name == "glViewport" {
            self.viewport = rect;
        } else {
            self.scissor = rect;
        }

        Ok(0)
    }

    pub(super) fn call_texture_parameter(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (target, pname, address) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
        if !matches!(target, TEXTURE_2D | 0x8513) || !matches!(pname, 0x2800..=0x2803) {
            return Ok(self.reject(0x0500));
        }
        match name {
            "glTexParameterfv" => {
                let value = f32::from_bits(ctx.read_u32_le(address)?);
                invoke!(self, name, (target => u32, pname => u32, &value => *const f32), ());
                self.sampler_changed(target);
            }
            "glTexParameteriv" => {
                let value = ctx.read_u32_le(address)? as i32;
                invoke!(self, name, (target => u32, pname => u32, &value => *const i32), ());
                self.sampler_changed(target);
            }
            "glGetTexParameterfv" => {
                let mut value = 0.0f32;
                invoke!(self, name, (target => u32, pname => u32, &mut value => *mut f32), ());
                ctx.write_mem(address, &value.to_le_bytes())?;
            }
            _ => {
                let mut value = 0i32;
                invoke!(self, name, (target => u32, pname => u32, &mut value => *mut i32), ());
                ctx.write_mem(address, &value.to_le_bytes())?;
            }
        }

        Ok(0)
    }

    pub(super) fn call_pixel_storei(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (parameter, alignment) = (ctx.arg_u32(0)?, ctx.arg_i32(1)?);
        if !matches!(alignment, 1 | 2 | 4 | 8) {
            return Ok(self.reject(0x0501));
        }
        match parameter {
            0x0d05 => self.pack = alignment as usize,
            0x0cf5 => self.unpack = alignment as usize,
            _ => return Ok(self.reject(0x0500)),
        }
        invoke!(self, name, (parameter => u32, alignment => i32), ());

        Ok(0)
    }

    pub(super) fn call_get_framebuffer_attachment_parameteriv(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (target, attachment, pname, address) = (
            ctx.arg_u32(0)?,
            ctx.arg_u32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        );
        if target != FRAMEBUFFER
            || !matches!(attachment, 0x8ce0 | 0x8d00 | 0x8d20)
            || !matches!(pname, 0x8cd0..=0x8cd3)
        {
            return Ok(self.reject(0x0500));
        }
        if self.framebuffer == 0 {
            return Ok(self.reject(0x0502));
        }
        let mut value = -1i32;
        invoke!(self, name, (target => u32, attachment => u32, pname => u32, &mut value => *mut i32), ());
        if value >= 0 {
            if pname == 0x8cd1
                && self
                    .retained
                    .attachments
                    .contains_key(&(self.framebuffer, attachment))
            {
                let id = self.retained.attachments[&(self.framebuffer, attachment)];
                value = self.retained.images[&id].guest as i32;
            } else if pname == 0x8cd1 && ctx.remapped() {
                let mut object_type = 0;
                invoke!(self, name, (target => u32, attachment => u32, 0x8cd0 => u32, &mut object_type => *mut i32), ());
                value = ctx.guest_name(
                    if object_type == RENDERBUFFER as i32 {
                        Kind::Renderbuffer
                    } else {
                        Kind::Texture
                    },
                    value as u32,
                ) as i32;
            }
            ctx.write_mem(address, &value.to_le_bytes())?;
        }

        Ok(0)
    }

    pub(super) fn call_get_renderbuffer_parameteriv(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (target, pname, address) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
        if target != RENDERBUFFER || !matches!(pname, 0x8d42..=0x8d44 | 0x8d50..=0x8d55) {
            return Ok(self.reject(0x0500));
        }
        let mut value = -1i32;
        invoke!(self, name, (target => u32, pname => u32, &mut value => *mut i32), ());
        if value >= 0 {
            ctx.write_mem(address, &value.to_le_bytes())?;
        }

        Ok(0)
    }

    pub(super) fn call_framebuffer_texture_2d(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        if self.framebuffer == 0 {
            return Ok(self.reject(0x0502));
        }
        let (target, point, face, texture, level) = (
            ctx.arg_u32(0)?,
            ctx.arg_u32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
            ctx.arg_i32(4)?,
        );
        if self.private_texture(texture) {
            return Ok(self.reject(0x0502));
        }
        let tracked = self
            .retained
            .attachments
            .contains_key(&(self.framebuffer, point));
        let watch = tracked || self.edits.is_some();
        if watch {
            self.preserve_native_errors()?;
        }
        invoke!(self, name, (target => u32, point => u32, face => u32, texture => u32, level => i32), ());
        if watch && self.accepted_image_call()? {
            self.render_target(texture)?;
            if tracked {
                self.attachment_changed(point)?;
            }
        }

        Ok(0)
    }

    pub(super) fn call_framebuffer_renderbuffer(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        if self.framebuffer == 0 {
            return Ok(self.reject(0x0502));
        }
        let (target, point, kind, buffer) = (
            ctx.arg_u32(0)?,
            ctx.arg_u32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        );
        let tracked = self
            .retained
            .attachments
            .contains_key(&(self.framebuffer, point));
        if tracked {
            self.preserve_native_errors()?;
        }
        invoke!(self, name, (target => u32, point => u32, kind => u32, buffer => u32), ());
        if tracked {
            let pending = invoke!(self, "glGetError", (), u32);
            if pending == 0 {
                self.attachment_changed(point)?;
            } else {
                self.reject(pending);
            }
        }

        Ok(0)
    }

    pub(super) fn call_generate_objects(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let count = ctx.arg_i32(0)?;
        let mut names = vec![0u32; transfer_size(count, 4)? / 4];
        invoke!(self, name, (count => i32, names.as_mut_ptr() => *mut u32), ());
        let out = ctx.arg_u32(1)?;
        let guest_names = ctx.generated(&names, Kind::generated(name).unwrap())?;
        write_words(ctx, out, &guest_names)?;
        let objects = match name {
            "glGenBuffers" => &mut self.guest_buffers,
            "glGenFramebuffers" => &mut self.guest_framebuffers,
            "glGenRenderbuffers" => &mut self.guest_renderbuffers,
            _ => &mut self.guest_textures,
        };
        objects.extend(names.into_iter().filter(|&id| id != 0));

        Ok(0)
    }

    pub(super) fn call_delete_objects(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let count = ctx.arg_i32(0)?;
        let address = ctx.arg_u32(1)?;
        let mut names = read_words(ctx, address, transfer_size(count, 4)? / 4)?;
        let kind = Kind::generated(name).unwrap();
        let mut deleted = Vec::new();
        for id in &mut names {
            let guest = *id;
            *id = ctx.remove_name(kind, *id);
            deleted.push((*id, guest));
        }
        if matches!(kind, Kind::Texture | Kind::Renderbuffer) {
            if let Err(error) = self.retain_deleted_images(kind, &deleted) {
                self.retained.failure = Some(error.to_string());
            }
        }
        let objects = match name {
            "glDeleteBuffers" => &mut self.guest_buffers,
            "glDeleteFramebuffers" => &mut self.guest_framebuffers,
            "glDeleteRenderbuffers" => &mut self.guest_renderbuffers,
            _ => &mut self.guest_textures,
        };
        names.retain(|id| objects.remove(id));
        invoke!(self, name, (names.len() as i32 => i32, names.as_ptr() => *const u32), ());
        if name == "glDeleteTextures" {
            for &id in &names {
                self.deleted_texture(id)?;
            }
            self.texture_levels
                .retain(|(texture, _, _), _| !names.contains(texture));
        }
        if name == "glDeleteBuffers" {
            for id in &names {
                self.index_data.remove(id);
            }
            if names.contains(&self.array) {
                self.array = 0;
            }
            if names.contains(&self.elements) {
                self.elements = 0;
            }
        }
        if name == "glDeleteFramebuffers" {
            self.retained
                .attachments
                .retain(|(framebuffer, _), _| !names.contains(framebuffer));
            self.collect_retained_images()?;
        }
        if name == "glDeleteFramebuffers" && names.contains(&self.framebuffer) {
            self.framebuffer = 0;
            let default_fbo = self.default_fbo;
            invoke!(self, "glBindFramebuffer", (FRAMEBUFFER => u32, default_fbo => u32), ());
            if self.scale > 1 {
                self.apply_window_rects()?;
            }
        }

        Ok(0)
    }
}
