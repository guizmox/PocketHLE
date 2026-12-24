//! Guest GLES2 query calls. Dispatch and context activation stay in Renderer::gl_inner.
use super::*;

impl Renderer {
    pub(super) fn call_read_pixels(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (x, y, width, height) = (
            ctx.arg_i32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_i32(2)?,
            ctx.arg_i32(3)?,
        );
        let (format, kind, address) = (ctx.arg_u32(4)?, ctx.arg_u32(5)?, ctx.arg_u32(6)?);
        if width < 0 || height < 0 {
            return Ok(self.reject(0x0501));
        }
        let Some(bytes) = texture_size(width, height, format, kind, self.pack) else {
            return Ok(self.reject(0x0500));
        };
        if bytes == 0 {
            return Ok(0);
        }
        address
            .checked_add(bytes as u32 - 1)
            .ok_or_else(|| error("GLES2 readback address overflow"))?;
        let row = texture_size(width, 1, format, kind, 1).unwrap();
        let stride = (row + self.pack - 1) & !(self.pack - 1);
        let mut pixels = vec![0u8; bytes];
        // Preserve an earlier GL error while detecting a failed read.
        let previous = invoke!(self, "glGetError", (), u32);
        if previous != 0 {
            self.reject(previous);
        }
        self.with_logical_read_target(|renderer| {
            invoke!(renderer, name, (x => i32, y => i32, width => i32, height => i32,
                        format => u32, kind => u32, pixels.as_mut_ptr().cast() => *mut c_void), ());
            Ok(())
        })?;
        let read_error = invoke!(self, "glGetError", (), u32);
        if read_error != 0 {
            return Ok(self.reject(read_error));
        }
        if stride == row {
            ctx.write_mem(address, &pixels)?;
        } else {
            for (index, data) in pixels.chunks(stride).enumerate() {
                let start = address + (index * stride) as u32;
                ctx.write_mem(start, &data[..row])?;
            }
        }

        Ok(0)
    }

    pub(super) fn call_query_state(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (parameter, address) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
        let boolean = name == "glGetBooleanv";
        let float = name == "glGetFloatv";
        if self.scale > 1 && matches!(parameter, 0x0ba2 | 0x0c10) {
            let rect = if parameter == 0x0ba2 {
                self.viewport
            } else {
                self.scissor
            };
            if boolean {
                ctx.write_mem(address, &rect.map(|n| u8::from(n != 0)))?;
            } else {
                write_words(
                    ctx,
                    address,
                    &rect.map(|n| {
                        if float {
                            (n as f32).to_bits()
                        } else {
                            n as u32
                        }
                    }),
                )?;
            }
            return Ok(0);
        }
        let count = match parameter {
            0x0ba2 | 0x0c10 | 0x0c22 | 0x0c23 | 0x8005 => 4,
            0x0b70 | 0x0d3a | 0x846d | 0x846e => 2,
            0x8df8 => return Ok(0), // Shader binary formats: none.
            0x8869 | 0x8b9a | 0x8b9b | 0x8ca6 | 0x8df9 | 0x8dfa => {
                let value = match parameter {
                    0x8869 => self.max_attributes,
                    0x8b9a => UNSIGNED_BYTE,
                    0x8b9b => RGBA,
                    0x8ca6 => ctx.guest_name(Kind::Framebuffer, self.framebuffer),
                    0x8dfa => 1, // Source shaders are compiled on either host API.
                    _ => 0,      // Shader binaries are not exposed.
                };
                if boolean {
                    ctx.write_mem(address, &[u8::from(value != 0)])?;
                } else if float {
                    ctx.write_mem(address, &(value as f32).to_le_bytes())?;
                } else {
                    ctx.write_mem(address, &value.to_le_bytes())?;
                }
                return Ok(0);
            }
            0x86a3 => self.native_compressed_formats.len(),
            // Scalar ES2 queries.
            0x0b21
            | 0x0b44
            | 0x0b45
            | 0x0b46
            | 0x0b71
            | 0x0b72
            | 0x0b73
            | 0x0b74
            | 0x0b90..=0x0b98
            | 0x8009
            | 0x8037..=0x8038
            | 0x80c8..=0x80cb
            | 0x8192
            | 0x883d
            | 0x8800..=0x8803
            | 0x8ca3..=0x8ca5
            | 0x0bd0
            | 0x0be2
            | 0x0c11
            | 0x0cf5
            | 0x0d05
            | 0x0d33
            | 0x0d50..=0x0d57
            | 0x2a00
            | 0x8069
            | 0x809e
            | 0x80a0
            | 0x80a8..=0x80ab
            | 0x84e0
            | 0x84e8
            | 0x8514
            | 0x851c
            | 0x86a2
            | 0x8894
            | 0x8895
            | 0x8b49..=0x8b4d
            | 0x8b8d
            | 0x8ca7
            | 0x8dfb..=0x8dfd => 1,
            _ => return Ok(self.reject(0x0500)),
        };
        if count != 0 && boolean {
            let mut values = vec![0u8; count];
            invoke!(self, name, (parameter => u32, values.as_mut_ptr() => *mut u8), ());
            ctx.write_mem(address, &values)?;
        } else if count != 0 {
            let mut values = vec![0u32; count];
            if float {
                invoke!(self, name, (parameter => u32, values.as_mut_ptr().cast() => *mut f32), ());
            } else {
                invoke!(self, name, (parameter => u32, values.as_mut_ptr().cast() => *mut i32), ());
            }
            let object = match parameter {
                0x8069 | 0x8514 => Some(Kind::Texture),
                0x8894 | 0x8895 => Some(Kind::Buffer),
                0x8b8d => Some(Kind::Program),
                0x8ca7 => Some(Kind::Renderbuffer),
                _ => None,
            };
            if let Some(kind) = object.filter(|_| ctx.remapped()) {
                values[0] = translate_query_name(ctx, kind, values[0], float);
            }
            write_words(ctx, address, &values)?;
        }

        Ok(0)
    }

    /// Relinked programs may have different host locations after restore.
    pub(super) fn set_uniform(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let Some(uniform_location) = self.uniform_host(self.uniform_program, ctx.arg_i32(0)?)
        else {
            return Ok(self.reject(0x0502));
        };
        match name {
            "glUniform1i" => {
                invoke!(self,name,(uniform_location => i32, ctx.arg_i32(1)? => i32),())
            }
            "glUniform2i" => {
                invoke!(self,name,(uniform_location => i32, ctx.arg_i32(1)? => i32, ctx.arg_i32(2)? => i32),())
            }
            "glUniform3i" => {
                invoke!(self,name,(uniform_location => i32, ctx.arg_i32(1)? => i32, ctx.arg_i32(2)? => i32, ctx.arg_i32(3)? => i32),())
            }
            "glUniform4i" => {
                invoke!(self,name,(uniform_location => i32, ctx.arg_i32(1)? => i32, ctx.arg_i32(2)? => i32, ctx.arg_i32(3)? => i32, ctx.arg_i32(4)? => i32),())
            }
            "glUniform1f" => {
                invoke!(self,name,(uniform_location => i32, f32::from_bits(ctx.arg_u32(1)?) => f32),())
            }
            "glUniform2f" => {
                invoke!(self,name,(uniform_location => i32, f32::from_bits(ctx.arg_u32(1)?) => f32, f32::from_bits(ctx.arg_u32(2)?) => f32),())
            }
            "glUniform3f" => {
                invoke!(self,name,(uniform_location => i32, f32::from_bits(ctx.arg_u32(1)?) => f32, f32::from_bits(ctx.arg_u32(2)?) => f32, f32::from_bits(ctx.arg_u32(3)?) => f32),())
            }
            "glUniform4f" => {
                invoke!(self,name,(uniform_location => i32, f32::from_bits(ctx.arg_u32(1)?) => f32, f32::from_bits(ctx.arg_u32(2)?) => f32, f32::from_bits(ctx.arg_u32(3)?) => f32, f32::from_bits(ctx.arg_u32(4)?) => f32),())
            }
            "glUniform1fv" | "glUniform2fv" | "glUniform3fv" | "glUniform4fv" | "glUniform1iv"
            | "glUniform2iv" | "glUniform3iv" | "glUniform4iv" => {
                return self.call_uniform_vector(name, ctx, uniform_location)
            }
            "glUniformMatrix2fv" | "glUniformMatrix3fv" | "glUniformMatrix4fv" => {
                return self.call_uniform_matrix(name, ctx, uniform_location)
            }
            _ => {
                log::warn!("Unsupported guest GLES2 call {name}");
                return Ok(self.reject(0x0502));
            }
        }
        Ok(0)
    }
    pub(super) fn call_uniform_vector(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
        uniform_location: i32,
    ) -> Result<u32> {
        let (location, count, address) = (uniform_location, ctx.arg_i32(1)?, ctx.arg_u32(2)?);
        let components = match name {
            "glUniform2fv" | "glUniform2iv" => 2,
            "glUniform3fv" | "glUniform3iv" => 3,
            "glUniform4fv" | "glUniform4iv" => 4,
            _ => 1,
        };
        let values = read_words(ctx, address, transfer_size(count, components * 4)? / 4)?;
        if name.ends_with("iv") {
            invoke!(self, name, (location => i32, count => i32, values.as_ptr().cast() => *const i32), ());
        } else {
            invoke!(self, name, (location => i32, count => i32, values.as_ptr().cast() => *const f32), ());
        }

        Ok(0)
    }

    pub(super) fn call_uniform_matrix(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
        uniform_location: i32,
    ) -> Result<u32> {
        let (location, count, transpose, address) = (
            uniform_location,
            ctx.arg_i32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        );
        let components = match name {
            "glUniformMatrix2fv" => 4,
            "glUniformMatrix3fv" => 9,
            _ => 16,
        };
        let values = read_words(ctx, address, transfer_size(count, components * 4)? / 4)?;
        invoke!(self, name, (location => i32, count => i32, transpose as u8 => u8, values.as_ptr().cast() => *const f32), ());

        Ok(0)
    }
}
