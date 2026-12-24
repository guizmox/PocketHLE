//! Guest GLES2 vertex calls. Dispatch and context activation stay in Renderer::gl_inner.
use super::*;

impl Renderer {
    pub(super) fn call_buffer_data(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (target, size, address, usage) = (
            ctx.arg_u32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        );
        let bytes = transfer_size(size, 1)?;
        let data = optional_bytes(ctx, address, bytes)?;
        invoke!(self, name, (target => u32, size as isize => isize, data_pointer(&data) => *const c_void, usage => u32), ());
        let index = if target == ELEMENT_BUFFER {
            self.elements
        } else if target == ARRAY_BUFFER && self.index_data.contains_key(&self.array) {
            self.array
        } else {
            0
        };
        if index != 0 {
            self.index_data
                .insert(index, data.unwrap_or_else(|| vec![0; bytes]));
        }

        Ok(0)
    }

    pub(super) fn call_get_buffer_parameteriv(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (target, pname, out) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
        let bound = match target {
            ARRAY_BUFFER => self.array,
            ELEMENT_BUFFER => self.elements,
            _ => return Ok(self.reject(0x0500)),
        };
        if !matches!(pname, 0x8764 | 0x8765) {
            return Ok(self.reject(0x0500));
        }
        if bound == 0 {
            return Ok(self.reject(0x0502));
        }
        let mut value = 0i32;
        invoke!(self, name, (target => u32, pname => u32, &mut value => *mut i32), ());
        ctx.write_mem(out, &value.to_le_bytes())?;

        Ok(0)
    }

    pub(super) fn call_buffer_sub_data(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (target, offset, size, address) = (
            ctx.arg_u32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_i32(2)?,
            ctx.arg_u32(3)?,
        );
        let bytes = transfer_size(size, 1)?;
        let data = ctx.read_mem(address, bytes as u32)?;
        invoke!(self, name, (target => u32, offset as isize => isize, size as isize => isize, data.as_ptr().cast() => *const c_void), ());
        let index = if target == ELEMENT_BUFFER {
            self.elements
        } else {
            self.array
        };
        if let Some(shadow) = self.index_data.get_mut(&index) {
            if let Some(dest) = usize::try_from(offset).ok().and_then(|start| {
                start
                    .checked_add(bytes)
                    .and_then(|end| shadow.get_mut(start..end))
            }) {
                dest.copy_from_slice(&data);
            }
        }

        Ok(0)
    }

    pub(super) fn call_vertex_scalar(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let index = ctx.arg_u32(0)?;
        let components = match name {
            "glVertexAttrib1f" => 1,
            "glVertexAttrib2f" => 2,
            "glVertexAttrib3f" => 3,
            "glVertexAttrib4f" => 4,
            _ => return Ok(self.reject(0x0502)),
        };
        let mut values = [0., 0., 0., 1.];
        for (i, value) in values[..components].iter_mut().enumerate() {
            *value = f32::from_bits(ctx.arg_u32((i + 1) as u8)?);
        }
        if index == 0 {
            self.attribute_zero = values;
        }
        let [x, y, z, w] = values;
        match components {
            1 => invoke!(self,name,(index=>u32,x=>f32),()),
            2 => invoke!(self,name,(index=>u32,x=>f32,y=>f32),()),
            3 => invoke!(self,name,(index=>u32,x=>f32,y=>f32,z=>f32),()),
            _ => invoke!(self,name,(index=>u32,x=>f32,y=>f32,z=>f32,w=>f32),()),
        }
        Ok(0)
    }

    pub(super) fn call_vertex_vector(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (index, address) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?);
        if index >= self.max_attributes {
            return Ok(self.reject(0x0501));
        }
        let components = match name {
            "glVertexAttrib2fv" => 2,
            "glVertexAttrib3fv" => 3,
            "glVertexAttrib4fv" => 4,
            _ => 1,
        };
        let values = read_words(ctx, address, components)?;
        if index == 0 {
            self.attribute_zero = [0., 0., 0., 1.];
            for (out, &value) in self.attribute_zero.iter_mut().zip(&values) {
                *out = f32::from_bits(value);
            }
        }
        invoke!(self, name, (index => u32, values.as_ptr().cast() => *const f32), ());

        Ok(0)
    }

    pub(super) fn call_vertex_attrib_pointer(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let args = ctx.args6()?;
        let (index, size, kind, normalized, stride, address) = (
            args[0],
            args[1] as i32,
            args[2],
            args[3] as u8,
            args[4] as i32,
            args[5],
        );
        let component = match kind {
            0x1400 | 0x1401 => 1,
            0x1402 | 0x1403 => 2,
            0x1406 | 0x140c => 4,
            _ => return Ok(self.reject(0x0500)),
        };
        if index >= self.max_attributes || !(1..=4).contains(&size) || stride < 0 {
            return Ok(self.reject(0x0501));
        }
        self.configured_attributes.insert(index);
        if self.array == 0 {
            self.client_attributes.insert(
                index,
                ClientAttribute {
                    address,
                    size,
                    kind,
                    normalized,
                    stride,
                    bytes_per_vertex: size as usize * component,
                },
            );
        } else {
            invoke!(self, name, (index => u32, size => i32, kind => u32, normalized => u8, stride => i32,
                        address as usize as *const c_void => *const c_void), ());
            self.client_attributes.remove(&index);
            // Keep its staging buffer available if this slot switches
            // back from a guest VBO to client memory.
        }

        Ok(0)
    }

    pub(super) fn call_get_vertex_attrib_pointerv(
        &mut self,
        name: &str,
        ctx: &mut GlIo<'_, '_>,
    ) -> Result<u32> {
        let (index, pname, out) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
        if index >= self.max_attributes {
            return Ok(self.reject(0x0501));
        }
        if pname != 0x8645 {
            return Ok(self.reject(0x0500));
        }
        let address = if let Some(attribute) = self.client_attributes.get(&index) {
            attribute.address
        } else {
            let mut pointer = std::ptr::null_mut();
            invoke!(self, name, (index => u32, pname => u32, &mut pointer => *mut *mut c_void), ());
            pointer as usize as u32
        };
        ctx.write_mem(out, &address.to_le_bytes())?;

        Ok(0)
    }

    pub(super) fn call_vertex_value(&mut self, name: &str, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (index, pname, out) = (ctx.arg_u32(0)?, ctx.arg_u32(1)?, ctx.arg_u32(2)?);
        if index >= self.max_attributes {
            return Ok(self.reject(0x0501));
        }
        if !matches!(pname, 0x8622..=0x8626 | 0x886a | 0x889f) {
            return Ok(self.reject(0x0500));
        }
        let float = name == "glGetVertexAttribfv";
        let client_value = self
            .client_attributes
            .get(&index)
            .and_then(|attribute| match pname {
                0x8623 => Some(attribute.size),
                0x8624 => Some(attribute.stride),
                0x8625 => Some(attribute.kind as i32),
                0x886a => Some(i32::from(attribute.normalized != 0)),
                0x889f => Some(0),
                _ => None,
            });
        if let Some(value) = client_value {
            let bits = if float {
                (value as f32).to_bits()
            } else {
                value as u32
            };
            ctx.write_mem(out, &bits.to_le_bytes())?;
        } else {
            let count = if pname == 0x8626 { 4 } else { 1 };
            let mut values = [0u32; 4];
            if float {
                invoke!(self, name, (index => u32, pname => u32, values.as_mut_ptr().cast() => *mut f32), ());
            } else {
                invoke!(self, name, (index => u32, pname => u32, values.as_mut_ptr().cast() => *mut i32), ());
            }
            if pname == 0x889f && ctx.remapped() {
                values[0] = translate_query_name(ctx, Kind::Buffer, values[0], float);
            }
            write_words(ctx, out, &values[..count])?;
        }

        Ok(0)
    }

    pub(super) fn call_draw_arrays(&mut self, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (mode, first, count) = (ctx.arg_u32(0)?, ctx.arg_i32(1)?, ctx.arg_i32(2)?);
        if !self
            .enabled_attributes
            .is_subset(&self.configured_attributes)
        {
            return Ok(self.reject(0x0502));
        }
        if count > 0 && first >= 0 {
            self.stage_attributes(ctx, first as usize + count as usize - 1)?;
        }
        self.edited_draw(|r| {
            invoke!(r,"glDrawArrays",(mode=>u32,first=>i32,count=>i32), ());
            Ok(())
        })?;

        Ok(0)
    }

    pub(super) fn call_draw_elements(&mut self, ctx: &mut GlIo<'_, '_>) -> Result<u32> {
        let (mode, count, kind, address) = (
            ctx.arg_u32(0)?,
            ctx.arg_i32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        );
        let component = match kind {
            0x1401 => 1,
            0x1403 => 2,
            0x1405 => 4,
            _ => return Ok(self.reject(0x0500)),
        };
        if count <= 0 {
            return Ok(if count == 0 { 0 } else { self.reject(0x0501) });
        }
        if !self
            .enabled_attributes
            .is_subset(&self.configured_attributes)
        {
            return Ok(self.reject(0x0502));
        }
        let bytes = transfer_size(count, component)?;
        let client = if self.elements == 0 {
            Some(ctx.read_mem(address, bytes as u32)?)
        } else {
            None
        };
        if self
            .client_attributes
            .keys()
            .any(|index| self.enabled_attributes.contains(index))
        {
            let data = if let Some(data) = client.as_deref() {
                data
            } else {
                let start = address as usize;
                let end = start
                    .checked_add(bytes)
                    .ok_or_else(|| error("GLES2 index offset overflow"))?;
                self.index_data
                    .get(&self.elements)
                    .and_then(|data| data.get(start..end))
                    .ok_or_else(|| {
                        error("GLES2 index buffer has no guest shadow for client attributes")
                    })?
            };
            let last = data
                .chunks_exact(component)
                .map(|index| {
                    let mut bytes = [0; 4];
                    bytes[..component].copy_from_slice(index);
                    u32::from_le_bytes(bytes) as usize
                })
                .max()
                .unwrap_or(0);
            self.stage_attributes(ctx, last)?;
        }
        if let Some(data) = client {
            let mut staging = std::mem::take(&mut self.client_indices);
            let upload = self.upload_client_buffer(ELEMENT_BUFFER, &mut staging, data);
            self.client_indices = staging;
            let draw = upload.and_then(|()| self.draw_elements(mode, count, kind, 0));
            invoke!(self, "glBindBuffer", (ELEMENT_BUFFER => u32, 0 => u32), ());
            draw?;
        } else {
            self.draw_elements(mode, count, kind, address)?;
        }

        Ok(0)
    }
}
