//! Guest GLES2 texture calls. Dispatch and context activation stay in Renderer::gl_inner.
use super::*;

impl Renderer {
    pub(super) fn call_generate_mipmap(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let target = ctx.arg_u32(0)?;
        if self.host.es {
            self.preserve_native_errors()?;
        }
        invoke!(self, name, (target => u32), ());
        if self.host.es && self.accepted_image_call()? {
            self.generated_levels(target)?;
        }

        Ok(0)
    }

    pub(super) fn call_tex_image_2d(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (width, height, format, kind, address) = (
            ctx.arg_i32(3)?,
            ctx.arg_i32(4)?,
            ctx.arg_u32(6)?,
            ctx.arg_u32(7)?,
            ctx.arg_u32(8)?,
        );
        let Some(bytes) = texture_size(width, height, format, kind, self.unpack) else {
            return Ok(self.reject(0x0501));
        };
        let pixels = optional_bytes(ctx, address, bytes)?;
        let (target, level, internal, border) = (
            ctx.arg_u32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_i32(5)?,
        );
        let watch = self.edits.is_some() && target == TEXTURE_2D && level == 0;
        if self.host.es || watch {
            self.preserve_native_errors()?;
        }
        invoke!(self, name, (target => u32, level => i32, internal as i32 => i32, width => i32, height => i32,
                    border => i32, format => u32, kind => u32, data_pointer(&pixels) => *const c_void), ());
        if (self.host.es || watch) && self.accepted_image_call()? {
            if watch {
                self.static_image(
                    width,
                    height,
                    format,
                    if kind == UNSIGNED_BYTE {
                        pixels.as_deref()
                    } else {
                        None
                    },
                )?;
            }
            if self.host.es {
                let storage = match kind {
                    0x8363 => 0x8d62,
                    0x8033 => 0x8056,
                    0x8034 => 0x8057,
                    _ => internal,
                };
                self.defined_level(target, level, width, height, storage, None)?;
            }
        }

        Ok(0)
    }

    pub(super) fn call_tex_sub_image_2d(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (width, height, format, kind, address) = (
            ctx.arg_i32(4)?,
            ctx.arg_i32(5)?,
            ctx.arg_u32(6)?,
            ctx.arg_u32(7)?,
            ctx.arg_u32(8)?,
        );
        if width < 0 || height < 0 {
            return Ok(self.reject(0x0501));
        }
        let Some(bytes) = texture_size(width, height, format, kind, self.unpack) else {
            return Ok(self.reject(0x0500));
        };
        let pixels = if bytes == 0 {
            Vec::new()
        } else {
            ctx.read_mem(address, bytes as u32)?
        };
        let target = ctx.arg_u32(0)?;
        let watch = self.watch_write(target, width, height);
        if watch {
            self.preserve_native_errors()?;
        }
        invoke!(self, name, (target => u32, ctx.arg_i32(1)? => i32, ctx.arg_i32(2)? => i32, ctx.arg_i32(3)? => i32,
                    width => i32, height => i32, format => u32, kind => u32,
                    pixels.as_ptr().cast() => *const c_void), ());
        if watch && self.accepted_image_call()? {
            self.invalidate_image()?;
        }

        Ok(0)
    }

    pub(super) fn call_copy_texture(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (target, level, a, b, c, d, e, f) = (
            ctx.arg_u32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_i32(3)?,
            ctx.arg_i32(4)?,
            ctx.arg_i32(5)?,
            ctx.arg_i32(6)?,
            ctx.arg_i32(7)?,
        );
        let define = name == "glCopyTexImage2D";
        // A definition replaces storage even at size zero. A sub-copy can be empty.
        let watch = if define {
            self.edits.is_some() && target == TEXTURE_2D
        } else {
            self.watch_write(target, e, f)
        };
        if self.host.es || watch {
            self.preserve_native_errors()?;
        }
        self.with_logical_read_target(|renderer| {
            if define {
                invoke!(renderer, name, (target => u32, level => i32, a => u32, b => i32,
                            c => i32, d => i32, e => i32, f => i32), ());
            } else {
                invoke!(renderer, name, (target => u32, level => i32, a as i32 => i32, b => i32,
                            c => i32, d => i32, e => i32, f => i32), ());
            }
            Ok(())
        })?;
        if (self.host.es || watch) && self.accepted_image_call()? {
            if watch {
                self.invalidate_image()?;
            }
            if self.host.es && define {
                self.defined_level(target, level, d, e, a, None)?;
            }
        }

        Ok(0)
    }

    pub(super) fn call_compressed_tex_sub_image_2d(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (target, level, x, y, width, height, format, size, address) = (
            ctx.arg_u32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_i32(2)?,
            ctx.arg_i32(3)?,
            ctx.arg_i32(4)?,
            ctx.arg_i32(5)?,
            ctx.arg_u32(6)?,
            ctx.arg_i32(7)?,
            ctx.arg_u32(8)?,
        );
        if !self.native_compressed_formats.contains(&(format as i32)) {
            return Ok(self.reject(0x0500));
        }
        if size < 0 || width < 0 || height < 0 {
            return Ok(self.reject(0x0501));
        }
        let bytes = transfer_size(size, 1)?;
        let data = if bytes == 0 {
            Vec::new()
        } else {
            ctx.read_mem(address, bytes as u32)?
        };
        let watch = self.watch_write(target, width, height);
        if self.host.es || watch {
            self.preserve_native_errors()?;
        }
        invoke!(self, name, (target => u32, level => i32, x => i32, y => i32, width => i32, height => i32,
                    format => u32, size => i32, data.as_ptr().cast() => *const c_void), ());
        if (self.host.es || watch) && self.accepted_image_call()? {
            if watch {
                self.invalidate_image()?;
            }
            if self.host.es {
                self.updated_blocks(target, level, [x, y, width, height], &data)?;
            }
        }

        Ok(0)
    }

    pub(super) fn call_compressed_tex_image_2d(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (target, level, format, width, height, border, size, address) = (
            ctx.arg_u32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_i32(3)?,
            ctx.arg_i32(4)?,
            ctx.arg_i32(5)?,
            ctx.arg_i32(6)?,
            ctx.arg_u32(7)?,
        );
        let pixels = optional_bytes(ctx, address, transfer_size(size, 1)?)?;
        let watch = self.edits.is_some() && target == TEXTURE_2D && level == 0;
        if self.host.es || watch {
            self.preserve_native_errors()?;
        }
        use pocket_gles::{
            GL_ATC_RGBA_EXPLICIT_ALPHA_AMD, GL_ATC_RGBA_INTERPOLATED_ALPHA_AMD, GL_ATC_RGB_AMD,
        };
        let stored_format = if matches!(
            format,
            GL_ATC_RGB_AMD | GL_ATC_RGBA_EXPLICIT_ALPHA_AMD | GL_ATC_RGBA_INTERPOLATED_ALPHA_AMD
        ) && !self.native_compressed_formats.contains(&(format as i32))
        {
            let Some(bytes) = texture_size(width, height, RGBA, UNSIGNED_BYTE, 1) else {
                return Ok(self.reject(0x0501));
            };
            if bytes == 0 {
                return Ok(self.reject(0x0501));
            }
            let Some(decoded) = pixels.as_deref().and_then(|pixels| {
                pocket_gles::texture::decode_compressed_to_rgba(
                    pixels,
                    width as u32,
                    height as u32,
                    format,
                )
            }) else {
                return Ok(self.reject(0x0501));
            };

            invoke!(self, "glPixelStorei", (0x0cf5 => u32, 1 => i32), ());
            invoke!(self, "glTexImage2D", (target => u32, level => i32, RGBA as i32 => i32,
                        width => i32, height => i32, border => i32, RGBA => u32, UNSIGNED_BYTE => u32,
                        decoded.as_ptr().cast() => *const c_void), ());
            let align = self.unpack as i32;
            invoke!(self, "glPixelStorei", (0x0cf5 => u32, align => i32), ());
            RGBA
        } else {
            invoke!(self, name, (target => u32, level => i32, format => u32, width => i32, height => i32,
                        border => i32, size => i32, data_pointer(&pixels) => *const c_void), ());
            format
        };
        if (self.host.es || watch) && self.accepted_image_call()? {
            if watch {
                self.static_image(width, height, format, pixels.as_deref())?;
            }
            if self.host.es {
                let blocks = if stored_format == format {
                    pixels
                } else {
                    None
                };
                self.defined_level(target, level, width, height, stored_format, blocks)?;
            }
        }

        Ok(0)
    }
}
