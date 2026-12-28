//! Windows Mobile 5 COM adapter. Objects and renderer lifetime follow the
//! suspended graphics session. Guest addresses never enter pocket-d3dm.
mod abi;
mod device;
mod extra;
mod resource;
mod snapshot;
mod state;
mod targets;
mod transfer;
use crate::{CallCtx, WinCeDispatcher};
use device::Display;
use pocket_d3dm::{Device, Error, MAX_STAGES};
use pocket_kernel::{DispatchOutcome, KernelError, D3DM_COM_HANDLE};
use resource::Resource;
pub use snapshot::{capture, restore_snapshot, Snapshot};
use std::{cell::RefCell, collections::HashMap};

// A page-in failure belongs to the session, not the COM caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failure {
    Hresult(u32),
    ImageOutOfMemory(u32),
    SharedState(&'static str),
}
use Failure::Hresult;
const INVALID: Failure = Hresult(0x8d3d_086c);
const UNAVAILABLE: Failure = Hresult(0x8d3d_086a);
const OOM: Failure = Hresult(0x8007_000e);
type Result<T> = std::result::Result<T, Failure>;

impl From<pocket_cpu::CpuError> for Failure {
    fn from(error: pocket_cpu::CpuError) -> Self {
        match error {
            pocket_cpu::CpuError::ImageOutOfMemory { va } => Self::ImageOutOfMemory(va),
            _ => INVALID,
        }
    }
}

impl From<KernelError> for Failure {
    fn from(error: KernelError) -> Self {
        match error {
            KernelError::Cpu(error) => error.into(),
            KernelError::SharedState(reason) => Self::SharedState(reason),
            _ => INVALID,
        }
    }
}

impl Failure {
    fn dispatch(self) -> std::result::Result<DispatchOutcome, KernelError> {
        match self {
            Hresult(hr) => Ok(DispatchOutcome::ReturnedR0(hr)),
            Self::ImageOutOfMemory(va) => Err(pocket_cpu::CpuError::ImageOutOfMemory { va }.into()),
            Self::SharedState(reason) => Err(KernelError::SharedState(reason)),
        }
    }
}

fn status(e: Error) -> Failure {
    match e {
        Error::InvalidCall => INVALID,
        Error::OutOfMemory | Error::WorkLimit => OOM,
        Error::Unsupported => UNAVAILABLE,
        Error::Renderer => Hresult(0x8d3d_0827),
    }
}
fn require(ok: bool) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(INVALID)
    }
}
fn write(c: &mut CallCtx, p: u32, data: &[u32]) -> Result<()> {
    require(p != 0 && p.checked_add(data.len() as u32 * 4).is_some())?;
    c.cpu
        .check_guest_access(p, data.len() as u32 * 4, pocket_cpu::Prot::WRITE)?;
    let mut bytes = [0; 256];
    for (dst, x) in bytes.chunks_exact_mut(4).zip(data) {
        dst.copy_from_slice(&x.to_le_bytes());
    }
    c.cpu
        .write_mem(p, bytes.get(..data.len() * 4).ok_or(INVALID)?)
        .map_err(Into::into)
}
fn read<const N: usize>(c: &mut CallCtx, p: u32) -> Result<[u32; N]> {
    require(p != 0 && p.checked_add(N as u32 * 4).is_some())?;
    c.cpu
        .check_guest_access(p, N as u32 * 4, pocket_cpu::Prot::READ)?;
    let mut out = [0; N];
    for (i, v) in out.iter_mut().enumerate() {
        *v = c.cpu.read_u32_le(p + i as u32 * 4)?;
    }
    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Kind {
    Factory,
    Device,
    Vertex,
    Index,
    Texture,
    Surface,
    SwapChain,
}
impl Kind {
    fn methods(self) -> &'static [(&'static str, u8)] {
        match self {
            Self::Factory => &abi::FACTORY,
            Self::Device => &abi::DEVICE,
            Self::Vertex => &abi::VERTEXBUFFER,
            Self::Index => &abi::INDEXBUFFER,
            Self::Texture => &abi::TEXTURE,
            Self::Surface => &abi::SURFACE,
            Self::SwapChain => &abi::SWAPCHAIN,
        }
    }
    fn accepts(self, id: [u8; 16]) -> bool {
        let own = match self {
            Self::Factory => abi::FACTORY_IID,
            Self::Device => abi::DEVICE_IID,
            Self::Vertex => abi::VERTEXBUFFER_IID,
            Self::Index => abi::INDEXBUFFER_IID,
            Self::Texture => abi::TEXTURE_IID,
            Self::Surface => abi::SURFACE_IID,
            Self::SwapChain => abi::SWAPCHAIN_IID,
        };
        id == own
            || id == [0, 0, 0, 0, 0, 0, 0, 0, 192, 0, 0, 0, 0, 0, 0, 70]
            || (self == Self::Texture && id == abi::BASETEXTURE_IID)
            || (matches!(self, Self::Texture | Self::Vertex | Self::Index)
                && id == abi::RESOURCE_IID)
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Object {
    kind: Kind,
    refs: u32,
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Session {
    targets: targets::Targets,
    objects: HashMap<u32, Object>,
    resources: HashMap<u32, Resource>,
    surfaces: HashMap<u32, (u32, u32)>,
    display: Option<Display>,
    #[serde(skip)]
    extra: extra::Extra,
}
thread_local! {static SESSION:RefCell<Session>=RefCell::default();}
pub(crate) fn take() -> Session {
    SESSION.take()
}
pub(crate) fn restore(saved: Session) {
    SESSION.set(saved);
}
pub(super) fn register(d: &mut WinCeDispatcher) {
    d.register_handler("d3dm.dll", "Direct3DMobileCreate", create);
    for kind in [
        Kind::Factory,
        Kind::Device,
        Kind::Vertex,
        Kind::Index,
        Kind::Texture,
        Kind::Surface,
        Kind::SwapChain,
    ] {
        for &(name, _) in kind.methods() {
            d.register_handler("d3dm.com", name, invoke);
        }
    }
}
fn create(c: &mut CallCtx) -> std::result::Result<DispatchOutcome, KernelError> {
    let ptr = if c.arg_u32(0)? == 120 {
        match SESSION.with_borrow_mut(|s| s.allocate(c, Kind::Factory, 0)) {
            Err(Hresult(_)) => 0,
            Ok(ptr) => ptr,
            Err(error) => return error.dispatch(),
        }
    } else {
        0
    };
    Ok(DispatchOutcome::ReturnedR0(ptr))
}
fn invoke(c: &mut CallCtx) -> std::result::Result<DispatchOutcome, KernelError> {
    let name = crate::import_name(c.thunk);
    let this = c.arg_u32(0)?;
    let arity = SESSION.with_borrow(|s| {
        s.objects
            .get(&this)?
            .kind
            .methods()
            .iter()
            .find(|(n, _)| *n == name)
            .map(|p| p.1)
    });
    let Some(count) = arity else {
        return INVALID.dispatch();
    };
    let mut args = [0; 8];
    for (i, x) in args.iter_mut().take(count as usize).enumerate() {
        *x = match c.arg_u32(i as u8 + 1) {
            Ok(value) => value,
            Err(error) => return Failure::from(error).dispatch(),
        };
    }
    if name == "Present" {
        if args[2..4] != [0, 0] {
            return UNAVAILABLE.dispatch();
        }
        // Native D3DM draws enter the same queue as GLES 1.x draws.
        #[cfg(feature = "experimental-gpu-timing")]
        if let (Some(end), false) = crate::gles::timing::sync_timing() {
            if let Some(wait) = crate::coredll::wait_display_until(c, end)? {
                return Ok(wait);
            }
        }
        if let Some(wait) = crate::ddraw::wait_display(c, None)? {
            return Ok(wait);
        }
    }
    let ret = match SESSION.with_borrow_mut(|s| s.call(c, this, &name, args)) {
        Ok(value) => value,
        Err(error) => return error.dispatch(),
    };
    if name == "Present" && ret == 0 {
        crate::gles::finish_window_present(c)?;
    }
    Ok(DispatchOutcome::ReturnedR0(ret))
}
impl Session {
    // A single guest allocation owns the object, its vtable and optional lock storage.
    fn allocate(&mut self, c: &mut CallCtx, kind: Kind, len: u32) -> Result<u32> {
        if self.objects.len() >= 1024 {
            return Err(OOM);
        }
        let methods = kind.methods();
        let exports = c
            .kernel
            .dynamic_exports
            .get(&D3DM_COM_HANDLE)
            .ok_or(UNAVAILABLE)?;
        let mut words = [0; 64];
        for (i, (name, _)) in methods.iter().enumerate() {
            words[i + 1] = *exports.get(*name).ok_or(UNAVAILABLE)?;
        }
        let head = (methods.len() + 1) as u32 * 4;
        let p = c
            .kernel
            .heap
            .alloc(head.checked_add(len).ok_or(OOM)?)
            .ok_or(OOM)?;
        words[0] = p + 4;
        let result = write(c, p, &words[..=methods.len()]).and_then(|_| {
            let zeros = [0; 4096];
            for i in (0..len).step_by(4096) {
                c.cpu
                    .write_mem(p + head + i, &zeros[..(len - i).min(4096) as usize])?;
            }
            Ok(())
        });
        if let Err(e) = result {
            c.kernel.heap.free(p);
            return Err(e);
        }
        self.objects.insert(p, Object { kind, refs: 1 });
        Ok(p)
    }
    fn publish(&mut self, c: &mut CallCtx, kind: Kind, len: u32, out: u32) -> Result<u32> {
        let ptr = self.allocate(c, kind, len)?;
        if let Err(e) = write(c, out, &[ptr]) {
            self.remove(c, ptr);
            return Err(e);
        }
        Ok(ptr)
    }
    fn remove(&mut self, c: &mut CallCtx, id: u32) {
        if self.targets.contains(id) {
            if let Some(d) = self.display.as_mut() {
                self.targets.samples.remove(&mut d.device, id);
            }
        }
        self.targets.remove(id);
        self.extra.clean.remove(&id);
        self.extra.images.remove(&id);
        self.extra.copy_swap.remove(&id);
        if let Some(r) = self.resources.remove(&id) {
            if let (Some(t), Some(d)) = (r.texture, self.display.as_mut()) {
                let _ = d.device.release_texture(t);
            }
        }
        if self.objects.remove(&id).is_some() {
            c.kernel.heap.free(id);
        }
    }
    // Bindings keep storage alive, but cannot form a reference cycle with the device.
    fn collect(&mut self, c: &mut CallCtx, id: u32) {
        if id == 0 || self.objects.get(&id).is_none_or(|o| o.refs != 0) {
            return;
        }
        if self.objects[&id].kind == Kind::Factory {
            self.remove(c, id);
            return;
        }
        let Some(d) = self.display.as_ref() else {
            return;
        };
        let dev = d.id;
        if self.objects[&dev].refs == 0
            && self.objects.iter().all(|(&key, o)| {
                if o.kind == Kind::Factory {
                    return true;
                }
                let internal = if o.kind == Kind::Texture {
                    self.surfaces
                        .values()
                        .filter(|(parent, _)| *parent == key)
                        .count() as u32
                } else {
                    0
                };
                o.refs == internal
            })
        {
            while let Some(&key) = self.surfaces.keys().next() {
                if let Some((parent, _)) = self.surfaces.remove(&key) {
                    if let Some(r) = self.resources.get_mut(&parent) {
                        r.close_dc(c);
                    }
                }
                self.remove(c, key);
            }
            while let Some(&key) = self.resources.keys().next() {
                self.remove(c, key);
            }
            while let Some((&key, _)) = self.objects.iter().find(|(_, o)| o.kind == Kind::Surface) {
                self.remove(c, key);
            }
            self.targets = Default::default();
            self.extra = Default::default();
            self.remove(c, dev);
            if let Some(d) = self.display.take() {
                self.release(c, d.factory);
            }
            return;
        }
        if id == dev || d.bound(id) || self.targets.active(id) {
            return;
        }
        self.remove(c, id);
        if let Some(back) = self.extra.chains.remove(&id) {
            self.release(c, back);
            return;
        }
        if let Some((parent, level)) = self.surfaces.remove(&id) {
            if let Some(r) = self.resources.get_mut(&parent) {
                if r.locked_level == level {
                    r.close_dc(c);
                }
            }
            self.release(c, parent);
        }
    }
    fn release(&mut self, c: &mut CallCtx, id: u32) -> u32 {
        let Some(obj) = self.objects.get_mut(&id) else {
            return 0;
        };
        obj.refs = obj.refs.saturating_sub(1);
        let n = obj.refs;
        if n == 0 {
            self.collect(c, id);
        } else if obj.kind == Kind::Texture {
            // The bound surface may now hold the last reference to the
            // texture. Recheck the device even if the texture count is nonzero.
            if let Some(dev) = self.display.as_ref().map(|d| d.id) {
                self.collect(c, dev);
            }
        }
        n
    }
    fn add_ref(&mut self, id: u32) -> Result<u32> {
        let o = self.objects.get_mut(&id).ok_or(INVALID)?;
        o.refs = o.refs.checked_add(1).ok_or(OOM)?;
        Ok(o.refs)
    }
    fn return_ref(&mut self, c: &mut CallCtx, p: u32, id: u32) -> Result<u32> {
        write(c, p, &[id])?;
        if id != 0 {
            self.add_ref(id)?;
        }
        Ok(0)
    }
    fn call(&mut self, c: &mut CallCtx, id: u32, name: &str, a: [u32; 8]) -> Result<u32> {
        let kind = self.objects.get(&id).ok_or(INVALID)?.kind;
        match name {
            "QueryInterface" => {
                write(c, a[1], &[0])?;
                let mut iid = [0; 16];
                require(a[0] != 0)?;
                c.cpu.read_mem_into(a[0], &mut iid)?;
                if !kind.accepts(iid) {
                    return Err(Hresult(0x8000_4002));
                }
                self.return_ref(c, a[1], id)
            }
            "Release" => Ok(self.release(c, id)),
            "AddRef" => self.add_ref(id),
            _ => match kind {
                Kind::SwapChain => self.chain_call(c, id, name, a),
                Kind::Factory => self.factory(c, id, name, a),
                Kind::Device => self.device_call(c, name, a),
                Kind::Surface if !self.surfaces.contains_key(&id) => {
                    self.target_surface(c, id, name, a)
                }
                Kind::Surface => self.surface_call(c, id, name, a),
                Kind::Texture if name == "GetSurfaceLevel" => self.surface(c, id, a[0], a[1]),
                _ => self.resource_call(c, id, name, a),
            },
        }
    }
}

#[cfg(test)]
mod tests;
