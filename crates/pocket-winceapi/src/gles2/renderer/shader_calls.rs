//! Guest GLES2 shader calls. Dispatch and context activation stay in Renderer::gl_inner.
use super::*;

impl Renderer {
    pub(super) fn call_shader_source(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (shader, count, strings, lengths) = (
            ctx.arg_u32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        );
        let count = usize::try_from(count)
            .ok()
            .filter(|&n| n <= 256)
            .ok_or_else(|| error("Invalid shader source count"))?;
        let pointers = read_words(ctx, strings, count)?;
        let sizes = (lengths != 0)
            .then(|| read_words(ctx, lengths, count))
            .transpose()?;
        let mut source = Vec::new();
        for (index, &address) in pointers.iter().enumerate() {
            let size = sizes.as_ref().map_or(-1, |sizes| sizes[index] as i32);
            if size >= 0 {
                if size as usize > 1024 * 1024 - source.len() {
                    return Err(error("Shader source exceeds 1 MiB"));
                }
                source.extend(ctx.read_mem(address, size as u32)?);
            } else {
                source.extend(ctx.read_string(address, 1024 * 1024)?);
            }
            if source.len() > 1024 * 1024 {
                return Err(error("Shader source exceeds 1 MiB"));
            }
        }
        if !self.host.es && invoke!(self, "glIsShader", (shader => u32), u8) != 0 {
            let adapted = desktop_shader(&source);
            let pointer = adapted.as_ptr().cast();
            let length = adapted.len() as i32;
            invoke!(self, name, (shader => u32, 1 => i32, &pointer => *const *const c_char, &length => *const i32), ());
            self.desktop_shader_sources.insert(shader, source);
        } else {
            let pointer = source.as_ptr().cast();
            let length = source.len() as i32;
            invoke!(self, name, (shader => u32, 1 => i32, &pointer => *const *const c_char, &length => *const i32), ());
        }

        Ok(0)
    }

    pub(super) fn call_get_shader_precision_format(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (shader, precision, range_out, precision_out) = (
            ctx.arg_u32(0)?,
            ctx.arg_u32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        );
        if !matches!(shader, 0x8b30 | 0x8b31) || !matches!(precision, 0x8df0..=0x8df5) {
            return Ok(self.reject(0x0500));
        }
        let (mut range, mut bits) = if precision <= 0x8df2 {
            ([127i32, 127], 23i32)
        } else {
            ([31i32, 30], 0i32)
        };
        if self.host.es {
            invoke!(self, name, (shader => u32, precision => u32, range.as_mut_ptr() => *mut i32, &mut bits => *mut i32), ());
        }
        write_words(ctx, range_out, &range.map(|n| n as u32))?;
        ctx.write_mem(precision_out, &bits.to_le_bytes())?;

        Ok(0)
    }

    pub(super) fn call_get_shader_source(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (shader, capacity, length_out, source_out) = (
            ctx.arg_u32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        );
        if capacity < 0 {
            return Ok(self.reject(0x0501));
        }
        let mut length = 0i32;
        if self.host.es {
            let mut source = vec![0u8; transfer_size(capacity, 1)?];
            invoke!(self, name, (shader => u32, capacity => i32, &mut length => *mut i32,
                        source.as_mut_ptr().cast() => *mut c_char), ());
            if capacity > 0 {
                ctx.write_mem(
                    source_out,
                    &source[..length.clamp(0, capacity - 1) as usize + 1],
                )?;
            }
        } else {
            if invoke!(self, "glIsShader", (shader => u32), u8) == 0 {
                return Ok(self.reject(0x0501));
            }
            if capacity > 0 {
                let source = self
                    .desktop_shader_sources
                    .get(&shader)
                    .map_or(&[][..], Vec::as_slice);
                let source = &source[..source.len().min((capacity - 1) as usize)];
                length = source.len() as i32;
                ctx.write_mem(source_out, source)?;
                let terminator = source_out
                    .checked_add(length as u32)
                    .ok_or_else(|| error("Guest shader source address overflow"))?;
                ctx.write_mem(terminator, &[0])?;
            }
        }
        if length_out != 0 {
            ctx.write_mem(length_out, &length.to_le_bytes())?;
        }

        Ok(0)
    }

    pub(super) fn call_active_variable(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (program, index, capacity, length_out, size_out, type_out, name_out) = (
            ctx.arg_u32(0)?,
            ctx.arg_u32(1)?,
            ctx.arg_i32(2)?,
            ctx.arg_u32(3)?,
            ctx.arg_u32(4)?,
            ctx.arg_u32(5)?,
            ctx.arg_u32(6)?,
        );
        if capacity < 0 {
            return Ok(self.reject(0x0501));
        }
        let mut symbol = vec![0u8; transfer_size(capacity, 1)?];
        let (mut length, mut size, mut kind) = (0i32, 0i32, 0u32);
        invoke!(self, name, (program => u32, index => u32, capacity => i32, &mut length => *mut i32,
                    &mut size => *mut i32, &mut kind => *mut u32, symbol.as_mut_ptr().cast() => *mut c_char), ());
        if kind != 0 {
            if length_out != 0 {
                ctx.write_mem(length_out, &length.to_le_bytes())?;
            }
            ctx.write_mem(size_out, &size.to_le_bytes())?;
            ctx.write_mem(type_out, &kind.to_le_bytes())?;
            if capacity > 0 {
                ctx.write_mem(
                    name_out,
                    &symbol[..length.clamp(0, capacity - 1) as usize + 1],
                )?;
            }
        }

        Ok(0)
    }

    pub(super) fn call_read_uniform(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (program, location, out) = (ctx.arg_u32(0)?, ctx.arg_i32(1)?, ctx.arg_u32(2)?);
        let Some(location) = self.uniform_host(program, location) else {
            return Ok(self.reject(0x0502));
        };
        // ES2 writes one uniform element, with up to 16 components.
        // Different initial bit patterns identify the written prefix even
        // when a legitimate value matches one of the patterns.
        let mut values = [0u32; 16];
        let mut check = [u32::MAX; 16];
        for storage in [&mut values, &mut check] {
            if name == "glGetUniformfv" {
                invoke!(self, name, (program => u32, location => i32, storage.as_mut_ptr().cast() => *mut f32), ());
            } else {
                invoke!(self, name, (program => u32, location => i32, storage.as_mut_ptr().cast() => *mut i32), ());
            }
        }
        let count = values
            .iter()
            .zip(check)
            .take_while(|(a, b)| **a == *b)
            .count();
        write_words(ctx, out, &values[..count])?;

        Ok(0)
    }

    pub(super) fn call_program_or_shader_parameter(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let mut value = 0i32;
        let (object, pname, out) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
        if name == "glGetShaderiv"
            && pname == 0x8b88
            && !self.host.es
            && invoke!(self, "glIsShader", (object => u32), u8) != 0
        {
            value = self
                .desktop_shader_sources
                .get(&object)
                .map_or(0, |source| source.len() as i32 + 1);
        } else {
            invoke!(self, name, (object => u32, pname => u32, &mut value => *mut i32), ());
        }
        ctx.write_mem(out, &value.to_le_bytes())?;

        Ok(0)
    }

    pub(super) fn call_info_log(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (object, size, length_out, log_out) = (
            ctx.arg_u32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        );
        let mut log = vec![0u8; transfer_size(size, 1)?];
        let mut length = 0i32;
        invoke!(self, name, (object => u32, size => i32, &mut length => *mut i32, log.as_mut_ptr().cast() => *mut c_char), ());
        if length_out != 0 {
            ctx.write_mem(length_out, &length.to_le_bytes())?;
        }
        if size > 0 {
            let len = (length.max(0) as usize + 1).min(log.len());
            ctx.write_mem(log_out, &log[..len])?;
        }

        Ok(0)
    }

    pub(super) fn call_variable_location(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let object = ctx.arg_u32(0)?;
        let bind = name == "glBindAttribLocation";
        let address = ctx.arg_u32(if bind { 2 } else { 1 })?;
        let symbol = CString::new(ctx.read_string(address, 4096)?)
            .map_err(|_| error("Invalid shader symbol"))?;
        if bind {
            let index = ctx.arg_u32(1)?;
            self.preserve_native_errors()?;
            invoke!(self, name, (object => u32, index => u32, symbol.as_ptr() => *const c_char), ());
            if self.accepted_image_call()? {
                self.attribute_bindings
                    .entry(object)
                    .or_default()
                    .insert(symbol.as_bytes().to_vec(), index);
            }
        } else {
            let location =
                invoke!(self, name, (object => u32, symbol.as_ptr() => *const c_char), i32);
            let location = if name == "glGetUniformLocation" {
                self.uniform_guest(object, location)
                    .ok_or_else(|| error("restored program has an untracked uniform location"))?
            } else {
                location
            };
            return Ok(location as u32);
        }

        Ok(0)
    }

    pub(super) fn call_get_attached_shaders(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (program, capacity, count_out, shaders_out) = (
            ctx.arg_u32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        );
        if capacity < 0 {
            return Ok(self.reject(0x0501));
        }
        let mut shaders = vec![0u32; transfer_size(capacity, 4)? / 4];
        let mut count = 0i32;
        invoke!(self, name, (program => u32, capacity => i32, &mut count => *mut i32, shaders.as_mut_ptr() => *mut u32), ());
        if count_out != 0 {
            ctx.write_mem(count_out, &count.to_le_bytes())?;
        }
        let count = count.clamp(0, capacity) as usize;
        if count != 0 {
            for shader in &mut shaders[..count] {
                *shader = ctx.guest_name(Kind::Shader, *shader);
            }
            write_words(ctx, shaders_out, &shaders[..count])?;
        }

        Ok(0)
    }
}
