//! Registry-selected native class factories. Loading, callbacks and exceptional
//! cleanup use the existing VFS/loader and checkpointable WinCE guest frames.
use crate::{
    coredll,
    guest_callbacks::{self, Frame, WINCE},
    CallCtx, WinCeDispatcher,
};
use pocket_cpu::Prot;
use pocket_kernel::{
    com::{Apartment, Reference, Scope, MAX_SCOPES},
    registry::RegistryValue,
    DispatchOutcome, KernelError,
};
const INVALID: u32 = 0x80070057;
const MEMORY: u32 = 0x8007000e;
const UNEXPECTED: u32 = 0x8000ffff;
const CLASS: u32 = 0x80040154;
pub(crate) const UNWIND: &str = "__PocketHLE_COM_ReleaseScopes";
const FACTORY: [u8; 16] = [1, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
pub(crate) const IID_UNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];

// QueryInterface clears a writable output even when the IID is invalid.
// Each object still owns its reference count and publication order.
pub(crate) fn query_arguments(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<(u32, Vec<u8>)>, KernelError> {
    let iid = ctx.arg_u32(1)?;
    let out = ctx.arg_u32(2)?;
    if !access(ctx, out, 4, Prot::WRITE)? {
        return Ok(None);
    }
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    if !access(ctx, iid, 16, Prot::READ)? {
        return Ok(None);
    }
    Ok(Some((out, ctx.cpu.read_mem(iid, 16)?)))
}

// Guest-owned objects store [vtable, owner, interface index] at each head.
// Validate the owner allocation before inspecting its type tag.
pub(crate) fn interface_owner(
    ctx: &mut CallCtx<'_>,
    this: u32,
    heads: &[u32],
    bytes: u32,
    magic: u32,
) -> Result<Option<(u32, usize)>, KernelError> {
    if !access(ctx, this, 12, Prot::READ)? {
        return Ok(None);
    }
    let root = ctx.cpu.read_u32_le(this + 4)?;
    let kind = ctx.cpu.read_u32_le(this + 8)? as usize;
    if kind >= heads.len()
        || root.checked_add(heads[kind]) != Some(this)
        || ctx.kernel.heap.msize(root) != Some(bytes)
        || !access(ctx, root, bytes, Prot::READ | Prot::WRITE)?
        || ctx.cpu.read_u32_le(root)? != magic
    {
        return Ok(None);
    }
    Ok(Some((root, kind)))
}

fn ret(v: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(v))
}
pub(crate) fn register(d: &mut WinCeDispatcher) {
    for (name, f) in [
        ("CoInitialize", initialize as crate::Handler),
        ("CoInitializeEx", initialize),
        ("OleInitialize", initialize),
        ("CoUninitialize", uninitialize),
        ("OleUninitialize", uninitialize),
        ("CoGetClassObject", get_class),
        ("CoFreeUnusedLibraries", free_unused_libraries),
        ("OleRun", run),
    ] {
        d.register_handler("ole32.dll", name, f);
    }
    d.register_handler("coredll.dll", UNWIND, unwind);
}

fn free_unused_libraries(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let active = active(ctx)?;
    if !active
        && (ctx.kernel.com.native.servers.is_empty() || !ctx.kernel.com.native.scopes.is_empty())
    {
        return ret(0);
    }
    let frame = if active {
        enter(ctx)?
    } else {
        let Some((frame, _)) = begin(ctx, 4)? else {
            return ret(0);
        };
        frame
    };
    match sweep_unused_servers(ctx, &frame) {
        Ok(Some(outcome)) => Ok(outcome),
        Ok(None) => finish(ctx, frame, 0),
        Err(error) => {
            finish(ctx, frame, 0)?;
            Err(error)
        }
    }
}

fn sweep_unused_servers(
    ctx: &mut CallCtx<'_>,
    frame: &Frame,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let phase = frame.phase(ctx)?;
    let previous = frame.get(ctx, 0)?;
    if phase == 1
        && ctx.arg_u32(0)? == 0
        && ctx.kernel.com.native.scopes.len() == 1
        && ctx
            .kernel
            .loaded_modules()
            .iter()
            .any(|m| m.base == previous && m.refcount != 0)
    {
        // Keep ambiguous aliases cached. FreeLibrary retires one reference
        // and preserves the loader's independently owned references.
        let mut keys = ctx
            .kernel
            .com
            .native
            .servers
            .iter()
            .filter(|&(_, &base)| base == previous);
        let unique = keys
            .next()
            .filter(|_| keys.next().is_none())
            .map(|(key, _)| key.clone());
        if let Some(key) = unique {
            let outcome = frame.call_service(ctx, 2, "FreeLibrary", &[previous])?;
            ctx.kernel.com.native.servers.remove(&key);
            return Ok(Some(outcome));
        }
    }
    let candidates: Vec<_> = ctx
        .kernel
        .com
        .native
        .servers
        .values()
        .copied()
        .filter(|&base| base > previous)
        .filter_map(|base| {
            let exports = ctx.kernel.dynamic_exports.get(&base)?;
            // Some URL binding modules share the cache as ordinary libraries.
            exports.get("DllGetClassObject")?;
            let &method = exports.get("DllCanUnloadNow")?;
            Some((base, method))
        })
        .collect();
    let mut next = None;
    for (base, method) in candidates {
        if next.is_none_or(|(selected, _)| base < selected)
            && access(ctx, method & !1, 2, Prot::EXEC)?
        {
            next = Some((base, method));
        }
    }
    if let Some((base, method)) = next {
        frame.set(ctx, 0, base)?;
        return frame.call_args(ctx, 1, method, &[]).map(Some);
    }
    Ok(None)
}
pub(crate) use crate::guest_memory::access;
fn initialize(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.arg_u32(0)? != 0 {
        return ret(INVALID);
    }
    let thunk = ctx.thunk;
    let name = crate::import_name(thunk);
    if !ctx
        .kernel
        .com
        .native
        .apartments
        .contains_key(&ctx.kernel.current_thread)
        && ctx.kernel.com.native.apartments.len() >= 4096
    {
        return ret(MEMORY);
    }
    let ole = name == "OleInitialize";
    let flags = if name == "CoInitializeEx" {
        ctx.arg_u32(1)?
    } else {
        2
    };
    if flags & !0xe != 0 {
        return ret(INVALID);
    }
    let model = flags & 2;
    let a = ctx
        .kernel
        .com
        .native
        .apartments
        .entry(ctx.kernel.current_thread)
        .or_insert(Apartment {
            model,
            count: 0,
            ole: 0,
        });
    if a.model != model {
        return ret(0x80010106);
    }
    let Some(count) = a.count.checked_add(1) else {
        return ret(MEMORY);
    };
    let nested = a.count != 0;
    a.count = count;
    if ole {
        a.ole += 1;
    }
    ret(u32::from(nested))
}
fn uninitialize(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx
        .kernel
        .com
        .native
        .apartments
        .get(&ctx.kernel.current_thread)
        .is_some_and(|a| a.count == 1)
    {
        if let Some(outcome) = crate::ole_error::clear_current(ctx)? {
            return Ok(outcome);
        }
    }

    let ole = crate::import_name(ctx.thunk) == "OleUninitialize";
    if let Some(a) = ctx
        .kernel
        .com
        .native
        .apartments
        .get_mut(&ctx.kernel.current_thread)
    {
        if !ole || a.ole != 0 {
            if ole {
                a.ole -= 1;
            }
            a.count = a.count.saturating_sub(1);
            a.ole = a.ole.min(a.count);
        }
        if a.count == 0 {
            ctx.kernel
                .com
                .native
                .apartments
                .remove(&ctx.kernel.current_thread);
        }
    }
    ret(0)
}
pub(crate) fn method(
    ctx: &mut CallCtx<'_>,
    object: u32,
    slot: u32,
) -> Result<Option<u32>, KernelError> {
    if !access(ctx, object, 4, Prot::READ)? {
        return Ok(None);
    }
    let table = ctx.cpu.read_u32_le(object)?;
    if table == 0 {
        return Ok(None);
    }
    let Some(entry) = slot.checked_mul(4).and_then(|n| table.checked_add(n)) else {
        return Ok(None);
    };
    if !access(ctx, entry, 4, Prot::READ)? {
        return Ok(None);
    }
    let code = ctx.cpu.read_u32_le(entry)?;
    if !access(ctx, code & !1, 2, Prot::EXEC)? {
        return Ok(None);
    }
    Ok(Some(code))
}
pub(crate) fn enter(ctx: &mut CallCtx<'_>) -> Result<Frame, KernelError> {
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    Frame::enter(ctx, WINCE, owner)
}
pub(crate) fn active(ctx: &mut CallCtx<'_>) -> Result<bool, KernelError> {
    Frame::pending(ctx, WINCE)
}
pub(crate) fn scope<'a>(ctx: &'a mut CallCtx<'_>, f: &Frame) -> Result<&'a mut Scope, KernelError> {
    ctx.kernel
        .com
        .native
        .scopes
        .get_mut(&f.address)
        .ok_or_else(|| KernelError::Dispatch("native COM scope missing".into()))
}
pub(crate) fn finish(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    code: u32,
) -> Result<DispatchOutcome, KernelError> {
    let id = f.address;
    let result = f.finish(ctx, code)?;
    ctx.kernel.com.native.scopes.remove(&id);
    Ok(result)
}
pub(crate) fn own(ctx: &mut CallCtx<'_>, f: &Frame, object: u32) -> Result<(), KernelError> {
    let release = method(ctx, object, 2)?.ok_or_else(|| {
        KernelError::Dispatch("native COM object has no valid IUnknown::Release".into())
    })?;
    let s = scope(ctx, f)?;
    if s.references.len() >= 128 {
        return Err(KernelError::Dispatch(
            "native COM reference quota exceeded".into(),
        ));
    }
    s.references.push(Reference { object, release });
    Ok(())
}
pub(crate) fn release_one(
    ctx: &mut CallCtx<'_>,
    f: &Frame,
    index: usize,
    phase: u32,
) -> Result<DispatchOutcome, KernelError> {
    let r = scope(ctx, f)?.references.remove(index);
    if !access(ctx, r.release & !1, 2, Prot::EXEC)? {
        return Err(KernelError::Dispatch(
            "native COM Release code was unmapped".into(),
        ));
    }
    f.call_args(ctx, phase, r.release, &[r.object])
}
fn complete(ctx: &mut CallCtx<'_>, f: Frame) -> Result<DispatchOutcome, KernelError> {
    let out = f.get(ctx, 0)?;
    let mut result = f.get(ctx, 3)?;
    let value = f.get(ctx, 4)?;
    if !access(ctx, out, 4, Prot::WRITE)? {
        result = INVALID;
        f.set(ctx, 3, result)?;
        if !scope(ctx, &f)?.references.is_empty() {
            return release_one(ctx, &f, 0, 6);
        }
        return finish(ctx, f, result);
    }
    ctx.cpu.write_mem(
        out,
        &(if result & 0x80000000 == 0 { value } else { 0 }).to_le_bytes(),
    )?;
    // Publication transfers the successful interface reference to the caller.
    scope(ctx, &f)?.references.clear();
    finish(ctx, f, result)
}
pub(crate) fn registered(ctx: &CallCtx<'_>, guid: &[u8]) -> Option<String> {
    let key = format!(
        r"HKCR\CLSID\{}\InprocServer32",
        crate::ole_guid::guid_string(guid)
    );
    let value = ctx
        .kernel
        .registry
        .value(&key, "")
        .or_else(|| ctx.kernel.registry.value(&key, "default"));
    log::debug!("Native COM registration {key}: {value:?}");
    match value {
        Some(RegistryValue::Sz(s)) if !s.trim().is_empty() => {
            Some(s.trim().trim_matches('"').to_owned())
        }
        _ => None,
    }
}
fn get_class(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    match activate(ctx, false)? {
        Some(o) => Ok(o),
        None => ret(CLASS),
    }
}
pub(crate) fn activate(
    ctx: &mut CallCtx<'_>,
    create: bool,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if active(ctx)? {
        return advance(ctx).map(Some);
    }
    let (clsid, iid, out) = (ctx.arg_u32(0)?, ctx.arg_u32(3)?, ctx.arg_u32(4)?);
    if !access(ctx, clsid, 16, Prot::READ)?
        || !access(ctx, iid, 16, Prot::READ)?
        || !access(ctx, out, 4, Prot::WRITE)?
    {
        return ret(INVALID).map(Some);
    }
    let clsid = ctx.cpu.read_mem(clsid, 16)?;
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    let Some(server) = registered(ctx, &clsid) else {
        return Ok(None);
    };
    let context = ctx.arg_u32(if create { 2 } else { 1 })?;
    // CLSCTX is a set of permitted locations. An available in-process
    // DLL is valid when a caller also permits a handler, local or remote server;
    // this does not implement out-of-process activation.
    if context & 1 == 0 || context & !0x17 != 0 {
        return ret(0x80004001).map(Some);
    }
    let outer = ctx.arg_u32(if create { 1 } else { 2 })?;
    if outer != 0
        && (!create
            || method(ctx, outer, 0)?.is_none()
            || method(ctx, outer, 1)?.is_none()
            || method(ctx, outer, 2)?.is_none())
    {
        return ret(INVALID).map(Some);
    }
    if ctx.kernel.com.native.scopes.len() >= MAX_SCOPES {
        return ret(MEMORY).map(Some);
    }
    let iid = ctx.cpu.read_mem(iid, 16)?;
    let path: Vec<_> = server
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    if path.len() > 65536 || server.len() > 65536 || server.contains('\0') {
        return ret(INVALID).map(Some);
    }
    let Some((f, temporary)) = begin(ctx, 64 + path.len() as u32)? else {
        return ret(MEMORY).map(Some);
    };
    ctx.cpu.write_mem(temporary, &clsid)?;
    ctx.cpu.write_mem(temporary + 16, &iid)?;
    ctx.cpu.write_mem(temporary + 32, &FACTORY)?;
    ctx.cpu.write_mem(temporary + 64, &path)?;
    f.set(ctx, 0, out)?;
    f.set(ctx, 1, temporary)?;
    f.set(ctx, 2, u32::from(create))?;
    let cached = ctx
        .kernel
        .com
        .native
        .servers
        .get(&server.to_ascii_lowercase())
        .copied();
    if cached.is_none() && ctx.kernel.com.native.servers.len() >= 4096 {
        return finish(ctx, f, MEMORY).map(Some);
    }
    let result = if let Some(base) = cached {
        loaded(ctx, f, base, false)?
    } else {
        f.call_service(ctx, 1, "LoadLibraryW", &[temporary + 64])?
    };
    Ok(Some(result))
}
fn loaded(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    base: u32,
    acquired: bool,
) -> Result<DispatchOutcome, KernelError> {
    if base == 0 {
        let e = ctx
            .kernel
            .recorded_error(ctx.kernel.current_thread)
            .filter(|error| *error != 0)
            .unwrap_or(126);
        return finish(ctx, f, 0x80070000 | (e & 0xffff));
    }
    let address = ctx
        .kernel
        .dynamic_exports
        .get(&base)
        .and_then(|e| e.get("DllGetClassObject"))
        .copied();
    let native = ctx
        .kernel
        .loaded_modules()
        .iter()
        .any(|m| m.handle == base && m.attached);
    if !native || address.is_none() {
        if acquired {
            f.set(ctx, 3, CLASS)?;
            return f.call_service(ctx, 7, "FreeLibrary", &[base]);
        }
        return finish(ctx, f, CLASS);
    }
    let temp = f.get(ctx, 1)?;
    let server = coredll::read_wstr(ctx, temp + 64, 32768)?;
    let server = String::from_utf16_lossy(&server);
    ctx.kernel
        .com
        .native
        .servers
        .insert(server.to_ascii_lowercase(), base);
    let target = address.unwrap();
    if !access(ctx, target & !1, 2, Prot::EXEC)? {
        return Err(KernelError::Dispatch(
            "native DllGetClassObject is not executable".into(),
        ));
    }
    let iid = if f.get(ctx, 2)? != 0 {
        temp + 32
    } else {
        temp + 16
    };
    f.call_args(ctx, 2, target, &[temp, iid, temp + 48])
}
fn advance(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let f = enter(ctx)?;
    let temp = f.get(ctx, 1)?;
    let phase = f.phase(ctx)?;
    match phase {
        1 => {
            let base = ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::R0)?;
            loaded(ctx, f, base, true)
        }
        2 => {
            let code = ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::R0)?;
            let object = ctx.cpu.read_u32_le(temp + 48)?;
            if code & 0x80000000 != 0 {
                return finish(ctx, f, code);
            }
            if object == 0 {
                return finish(ctx, f, UNEXPECTED);
            }
            own(ctx, &f, object)?;
            if f.get(ctx, 2)? == 0 {
                f.set(ctx, 3, code)?;
                f.set(ctx, 4, object)?;
                return complete(ctx, f);
            }
            let target = method(ctx, object, 3)?;
            if let Some(target) = target {
                let outer = f.arg(ctx, 1)?;
                f.call_args(ctx, 3, target, &[object, outer, temp + 16, temp + 52])
            } else {
                f.set(ctx, 3, UNEXPECTED)?;
                release_one(ctx, &f, 0, 4)
            }
        }
        3 => {
            let mut code = ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::R0)?;
            let object = ctx.cpu.read_u32_le(temp + 52)?;
            if code & 0x80000000 == 0 {
                if object == 0 {
                    code = UNEXPECTED;
                } else {
                    own(ctx, &f, object)?;
                }
            }
            f.set(ctx, 3, code)?;
            f.set(ctx, 4, if code & 0x80000000 == 0 { object } else { 0 })?;
            release_one(ctx, &f, 0, 4)
        }
        4 | 6 => complete(ctx, f),
        7 => {
            let code = f.get(ctx, 3)?;
            finish(ctx, f, code)
        }
        _ => Err(KernelError::Dispatch(
            "invalid native COM activation stage".into(),
        )),
    }
}
pub(crate) fn pending(ctx: &CallCtx<'_>, sp: u32) -> bool {
    ctx.kernel
        .com
        .native
        .scopes
        .values()
        .any(|s| s.thread == ctx.kernel.current_thread && s.sp <= sp && !s.references.is_empty())
}
pub(crate) fn unwind(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let f = enter(ctx)?;
    let target = f.arg(ctx, 0)?;
    let selected = ctx
        .kernel
        .com
        .native
        .scopes
        .iter()
        .filter(|(_, s)| {
            s.thread == ctx.kernel.current_thread && s.sp <= target && !s.references.is_empty()
        })
        .min_by_key(|(_, s)| s.sp)
        .map(|(&id, _)| id);
    let Some(id) = selected else {
        return f.finish(ctx, 0);
    };
    let r = ctx
        .kernel
        .com
        .native
        .scopes
        .get_mut(&id)
        .unwrap()
        .references
        .pop()
        .unwrap();
    if !access(ctx, r.release & !1, 2, Prot::EXEC)? {
        return Err(KernelError::Dispatch(
            "native COM exceptional Release code is unmapped".into(),
        ));
    }
    f.call_args(ctx, 1, r.release, &[r.object])
}
pub(crate) fn retire_scopes(ctx: &mut CallCtx<'_>, sp: u32) -> Result<(), KernelError> {
    if pending(ctx, sp) {
        return Err(KernelError::Dispatch(
            "native COM exceptional cleanup is pending".into(),
        ));
    }
    let thread = ctx.kernel.current_thread;
    ctx.kernel
        .com
        .native
        .scopes
        .retain(|_, s| s.thread != thread || s.sp > sp);
    Ok(())
}

/// IRunnableObject is optional. A successful query lends one interface until
/// Run has completed; exceptional exits use the activation cleanup path too.
fn run(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const RUNNABLE: [u8; 16] = [0x26, 1, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
    if active(ctx)? {
        let f = enter(ctx)?;
        match f.phase(ctx)? {
            1 => {
                let code = ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::R0)?;
                if code & 0x80000000 != 0 {
                    return finish(ctx, f, 0);
                }
                let temp = f.get(ctx, 0)?;
                let object = ctx.cpu.read_u32_le(temp + 16)?;
                if object == 0 {
                    return finish(ctx, f, UNEXPECTED);
                }
                own(ctx, &f, object)?;
                if let Some(target) = method(ctx, object, 4)? {
                    return f.call_args(ctx, 2, target, &[object, 0]);
                }
                f.set(ctx, 1, UNEXPECTED)?;
                release_one(ctx, &f, 0, 3)
            }
            2 => {
                let code = ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::R0)?;
                f.set(ctx, 1, code)?;
                release_one(ctx, &f, 0, 3)
            }
            3 => {
                let code = f.get(ctx, 1)?;
                finish(ctx, f, code)
            }
            _ => Err(KernelError::Dispatch("invalid OleRun stage".into())),
        }
    } else {
        let object = ctx.arg_u32(0)?;
        let Some(target) = method(ctx, object, 0)? else {
            return ret(0x80004003);
        };
        let Some((f, temp)) = begin(ctx, 20)? else {
            return ret(MEMORY);
        };
        ctx.cpu.write_mem(temp, &RUNNABLE)?;
        f.set(ctx, 0, temp)?;
        f.call_args(ctx, 1, target, &[object, temp, temp + 16])
    }
}
/// A shared WinCE frame owns its temporary allocation. Host metadata holds only
/// reference leases so all clients share normal, thread and exception teardown.
pub(crate) fn begin(
    ctx: &mut CallCtx<'_>,
    bytes: u32,
) -> Result<Option<(Frame, u32)>, KernelError> {
    if ctx.kernel.com.native.scopes.len() >= MAX_SCOPES {
        return Ok(None);
    }
    let f = enter(ctx)?;
    let temporary = match coredll::do_alloc(ctx, bytes)? {
        DispatchOutcome::ReturnedR0(p) if p != 0 => p,
        _ => {
            f.finish(ctx, 0)?;
            return Ok(None);
        }
    };
    f.own(ctx, temporary)?;
    let sp = ctx.cpu.read_reg(pocket_cpu::regs::ArmReg::Sp)?;
    ctx.kernel.com.native.scopes.insert(
        f.address,
        Scope {
            thread: ctx.kernel.current_thread,
            sp,
            temporary,
            references: Vec::new(),
        },
    );
    Ok(Some((f, temporary)))
}

/// One protected allocation contains the object pointer and immutable vtable.
/// Addresses come from this process' registered OLE exports, not host COM.
pub(crate) fn object(ctx: &mut CallCtx<'_>, methods: &[&str]) -> Result<Option<u32>, KernelError> {
    object_with_tail(ctx, methods, &[])
}

/// Keep optional private data in the same guest allocation as the vtable.
/// This preserves the first slot and makes snapshot and release ownership atomic.
pub(crate) fn object_with_tail(
    ctx: &mut CallCtx<'_>,
    methods: &[&str],
    tail: &[u8],
) -> Result<Option<u32>, KernelError> {
    let exports = ctx
        .kernel
        .dynamic_exports
        .get(&pocket_kernel::OLE32_MODULE_HANDLE)
        .ok_or_else(|| KernelError::Dispatch("OLE export owner missing".into()))?;
    let addresses = methods
        .iter()
        .map(|name| exports.get(*name).copied().filter(|p| *p != 0))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| KernelError::Dispatch("OLE vtable service missing".into()))?;
    let size = 4 + methods.len() as u32 * 4 + tail.len() as u32;
    let DispatchOutcome::ReturnedR0(p) = coredll::do_alloc(ctx, size)? else {
        return Ok(None);
    };
    if p == 0 {
        return Ok(None);
    }
    let mut bytes = Vec::with_capacity(size as usize);
    bytes.extend_from_slice(&(p + 4).to_le_bytes());
    for address in addresses {
        bytes.extend_from_slice(&address.to_le_bytes());
    }
    bytes.extend_from_slice(tail);
    if let Err(e) = ctx.cpu.write_mem(p, &bytes) {
        ctx.kernel.heap.free(p);
        return Err(e.into());
    }
    Ok(Some(p))
}

#[cfg(test)]
mod tests;
