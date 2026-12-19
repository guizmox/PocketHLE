//! CPU mirrors remain authoritative for validation, software draws and snapshots.
use super::*;
use crate::gpu::{geometry::Binding, VideoBuffer};

// A guest element buffer is promoted only after the vertex stream succeeds.
// Rebased streams cannot use the original bytes unless index zero maps to lo.
pub(super) enum Elements {
    Guest(usize),
    Native(Binding, u32),
}

impl Elements {
    pub(super) fn resolve(self, ctx: &mut Context, lo: u32) -> Option<Binding> {
        match self {
            Self::Guest(offset) if lo == 0 => {
                let mut binding =
                    ctx.static_store(ctx.element_array_buffer, GL_ELEMENT_ARRAY_BUFFER)?;
                binding.offset = offset;
                Some(binding)
            }
            Self::Native(binding, base) if base == lo => Some(binding),
            _ => None,
        }
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct IndexBuffer {
    indices: Vec<u16>,
    #[serde(skip)]
    video: Option<VideoBuffer>,
}

impl IndexBuffer {
    pub fn indices(&self) -> &[u16] {
        &self.indices
    }
}

impl Context {
    fn geometry_renderer(&mut self) -> Result<&mut crate::gpu::Renderer, String> {
        self.gpu
            .as_mut()
            .filter(|_| !self.gpu_failed)
            .ok_or_else(|| "no active renderer".into())
    }

    fn update_geometry(
        &mut self,
        buffer: &VideoBuffer,
        target: u32,
        bytes: &[u8],
    ) -> Result<(), String> {
        // Only a completed switch to software permits CPU-only commits.
        // Keep the reservation metadata to enforce the original store size.
        if self.gpu.is_none()
            && !self.gpu_unavailable()
            && buffer.orphaned()
            && buffer.matches_store(target, bytes.len())
        {
            return Ok(());
        }
        self.geometry_renderer()?
            .replace_geometry(buffer, target, bytes)
    }

    pub fn reserve_vertices(&mut self, size: usize) -> Result<VideoBuffer, String> {
        self.geometry_renderer()?
            .allocate_geometry(GL_ARRAY_BUFFER, size, None)
    }

    pub fn upload_vertices(&mut self, buffer: &VideoBuffer, bytes: &[u8]) -> Result<(), String> {
        self.update_geometry(buffer, GL_ARRAY_BUFFER, bytes)
    }

    pub fn reserve_indices(&mut self, count: usize) -> Result<IndexBuffer, String> {
        let size = count.checked_mul(2).ok_or("index size overflow")?;
        let video =
            self.geometry_renderer()?
                .allocate_geometry(GL_ELEMENT_ARRAY_BUFFER, size, None)?;
        Ok(IndexBuffer {
            indices: Vec::new(),
            video: Some(video),
        })
    }

    pub fn upload_indices(
        &mut self,
        buffer: &mut IndexBuffer,
        indices: Vec<u16>,
    ) -> Result<(), String> {
        if let Some(video) = &buffer.video {
            // SAFETY: u16 has no padding. The shared slice is valid throughout BufferData.
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    indices.as_ptr().cast(),
                    std::mem::size_of_val(indices.as_slice()),
                )
            };
            self.update_geometry(video, GL_ELEMENT_ARRAY_BUFFER, bytes)?;
        }
        buffer.indices = indices;
        Ok(())
    }

    pub fn draw_index_buffer(
        &mut self,
        mem: &mut dyn GuestMemory,
        mode: u32,
        buffer: &IndexBuffer,
        range: std::ops::Range<usize>,
        base: i32,
    ) {
        let Some(slice) = buffer.indices.get(range.clone()) else {
            self.set_error(GL_INVALID_VALUE);
            return;
        };
        if !self.validate_draw(mode, u32::try_from(slice.len()).unwrap_or(u32::MAX))
            || !self.vertex_source_ready()
        {
            return;
        }
        let store = buffer.video.as_ref().and_then(|v| {
            let mut binding = self
                .gpu
                .as_ref()?
                .geometry_binding(v, GL_ELEMENT_ARRAY_BUFFER)?;
            binding.offset = range.start.checked_mul(2)?;
            Some(Elements::Native(binding, u32::try_from(base).ok()?))
        });
        self.draw_indexed(
            mem,
            mode,
            slice
                .iter()
                .map(|&i| u32::from(i).wrapping_add_signed(base)),
            false,
            store,
        );
    }

    // Promote only if every attribute can reference this store directly.
    // Otherwise the ordinary stream repacks or converts the selected vertices.
    pub(super) fn static_vertices(
        &mut self,
        name: u32,
        arrays: &[ArrayPointer],
        lo: u32,
        hi: u32,
    ) -> Option<Binding> {
        let buffer = self.buffers.get(&name)?;
        if buffer.usage != GL_STATIC_DRAW || hi - lo >= 65536 {
            return None;
        }
        let fixed = self.gpu.as_ref()?.supports_fixed_vertices();
        for array in arrays {
            let width = array.component_bytes()?;
            if !array.pointer.is_multiple_of(width)
                || array.needs_conversion(width, fixed)
                || array.byte_span(lo, hi)?.end as usize > buffer.data.len()
            {
                return None;
            }
        }
        self.static_store(name, GL_ARRAY_BUFFER)
    }

    // Only immutable-between-writes static stores benefit. A failed promotion
    // leaves the ordinary streaming path available.
    pub(super) fn static_store(&mut self, name: u32, target: u32) -> Option<Binding> {
        let buffer = self.buffers.get_mut(&name)?;
        if buffer.usage != GL_STATIC_DRAW || buffer.data.is_empty() {
            return None;
        }
        let gpu = self.gpu.as_mut()?;
        if let Some(video) = &buffer.video {
            let binding = gpu.geometry_binding(video, target);
            // Shared objects may still be resident on a different live surface.
            if binding.is_some() || !video.orphaned() {
                return binding;
            }
            buffer.video = None;
        }
        let video = gpu
            .allocate_geometry(target, buffer.data.len(), Some(&buffer.data))
            .ok()?;
        let binding = gpu.geometry_binding(&video, target);
        buffer.video = Some(video);
        binding
    }
}
