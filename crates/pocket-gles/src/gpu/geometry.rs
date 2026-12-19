//! Native geometry lives in one renderer. The last client releases its lease
//! without calling GL. Only the owning context retires the native name.
use super::{Renderer, GL_ARRAY_BUFFER, GL_ELEMENT_ARRAY_BUFFER};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Weak,
};

const MAX_BYTES: usize = 64 * 1024 * 1024;
const MAX_OBJECTS: usize = 1024;

#[derive(Debug)]
struct Lease {
    owner: Weak<AtomicBool>,
    name: u32,
    size: usize,
    target: u32,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade() {
            owner.store(true, Ordering::Release);
        }
    }
}

#[derive(Debug, Clone)]
pub struct VideoBuffer(Arc<Lease>);

impl VideoBuffer {
    pub(crate) fn orphaned(&self) -> bool {
        self.0.owner.strong_count() == 0
    }

    pub(crate) fn matches_store(&self, target: u32, size: usize) -> bool {
        self.0.target == target && self.0.size == size
    }
}

#[derive(Default)]
pub(super) struct Geometry {
    retired: Arc<AtomicBool>,
    objects: Vec<(u32, usize, Weak<Lease>)>,
    bytes: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Binding {
    pub name: u32,
    pub size: usize,
    pub offset: usize,
}

impl Renderer {
    pub(super) fn retire_geometry(&mut self, all: bool) {
        let pool = &mut self.geometry;
        if !all && !pool.retired.swap(false, Ordering::AcqRel) {
            return;
        }
        pool.objects.retain(|(name, size, lease)| {
            if !all && lease.strong_count() != 0 {
                return true;
            }
            // A recycled GL name must never reuse the previous attribute pointers.
            if self.stream_buffer == *name {
                self.stream_layout = None;
            }
            unsafe {
                (self.gl.DeleteBuffers)(1, name);
            }
            pool.bytes -= size;
            false
        });
    }

    pub(crate) fn geometry_binding(&self, buffer: &VideoBuffer, target: u32) -> Option<Binding> {
        let lease = &buffer.0;
        (lease.target == target && lease.owner.as_ptr() == Arc::as_ptr(&self.geometry.retired))
            .then_some(Binding {
                name: lease.name,
                size: lease.size,
                offset: 0,
            })
    }

    pub(crate) fn allocate_geometry(
        &mut self,
        target: u32,
        size: usize,
        data: Option<&[u8]>,
    ) -> Result<VideoBuffer, String> {
        if size == 0
            || size > MAX_BYTES
            || !matches!(target, GL_ARRAY_BUFFER | GL_ELEMENT_ARRAY_BUFFER)
            || data.is_some_and(|bytes| bytes.len() != size)
        {
            return Err("invalid geometry allocation".into());
        }
        self.host.make_current()?;
        self.retire_geometry(false);
        if self.geometry.objects.len() >= MAX_OBJECTS || self.geometry.bytes > MAX_BYTES - size {
            return Err("geometry budget exhausted".into());
        }
        self.geometry
            .objects
            .try_reserve(1)
            .map_err(|_| "geometry allocation failed")?;
        let mut name = 0;
        unsafe {
            (self.gl.GenBuffers)(1, &mut name);
            if name == 0 {
                self.check()?;
                return Err("no geometry buffer name".into());
            }
            let result = self.write_geometry(target, name, size, data);
            if let Err(e) = result {
                (self.gl.DeleteBuffers)(1, &name);
                return Err(e);
            }
        }
        let lease = Arc::new(Lease {
            owner: Arc::downgrade(&self.geometry.retired),
            name,
            size,
            target,
        });
        self.geometry
            .objects
            .push((name, size, Arc::downgrade(&lease)));
        self.geometry.bytes += size;
        Ok(VideoBuffer(lease))
    }

    // Only whole validated stores are published. Retain the previous store
    // when the driver rejects a replacement.
    pub(crate) fn replace_geometry(
        &mut self,
        buffer: &VideoBuffer,
        target: u32,
        bytes: &[u8],
    ) -> Result<(), String> {
        let binding = self
            .geometry_binding(buffer, target)
            .filter(|b| b.size == bytes.len())
            .ok_or("geometry owner or size mismatch")?;
        self.host.make_current()?;
        unsafe { self.write_geometry(target, binding.name, binding.size, Some(bytes)) }
    }

    unsafe fn write_geometry(
        &self,
        target: u32,
        name: u32,
        size: usize,
        data: Option<&[u8]>,
    ) -> Result<(), String> {
        (self.gl.BindBuffer)(target, name);
        self.check()?;
        (self.gl.BufferData)(
            target,
            size as isize,
            data.map_or(std::ptr::null(), |b| b.as_ptr().cast()),
            crate::GL_STATIC_DRAW,
        );
        self.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires host GL"]
    fn native_geometry_is_scoped_bounded_and_reclaimed() {
        let mut renderer = Renderer::new(8, 8).unwrap();
        assert!(renderer
            .allocate_geometry(GL_ARRAY_BUFFER, MAX_BYTES + 1, None)
            .is_err());
        let buffer = renderer
            .allocate_geometry(GL_ARRAY_BUFFER, 8, Some(&[1; 8]))
            .unwrap();
        assert!(renderer
            .replace_geometry(&buffer, GL_ARRAY_BUFFER, &[1; 4])
            .is_err());
        assert!(renderer
            .geometry_binding(&buffer, GL_ELEMENT_ARRAY_BUFFER)
            .is_none());
        assert!(renderer
            .allocate_geometry(GL_ARRAY_BUFFER, MAX_BYTES, None)
            .is_err());
        let copy = buffer.clone();
        drop(buffer);
        renderer.retire_geometry(false);
        assert_eq!(renderer.geometry.bytes, 8);
        drop(copy);
        let next = renderer
            .allocate_geometry(GL_ELEMENT_ARRAY_BUFFER, 2, None)
            .unwrap();
        assert_eq!(renderer.geometry.bytes, 2);
        assert_eq!(renderer.geometry.objects.len(), 1);
        drop(renderer);
        let mut replacement = Renderer::new(8, 8).unwrap();
        assert!(replacement
            .replace_geometry(&next, GL_ELEMENT_ARRAY_BUFFER, &[0; 2])
            .is_err());
        assert!(replacement.geometry.objects.is_empty());
    }
}
