//! The native WebBrowser retains its UI, events and document engine. Its
//! controlling IUnknown supplies registry-selected URI document navigation.
//! Aggregation, including the cached inner interface's balanced references,
//! follows the [COM aggregation rules](https://learn.microsoft.com/en-us/windows/win32/com/aggregation).
use crate::{guest_callbacks::Frame, native_com as com, CallCtx, WinCeDispatcher};
use pocket_cpu::{regs::ArmReg, Prot};
use pocket_kernel::{registry::RegistryValue, DispatchOutcome, KernelError};

const CLASS: [u8; 16] = [
    0x61, 0xf9, 0x56, 0x88, 0x0a, 0x34, 0xd0, 0x11, 0xa9, 0x6b, 0, 0xc0, 0x4f, 0xd7, 5, 0xa2,
];
const UNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const FACTORY: [u8; 16] = [1, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const BROWSER: [u8; 16] = [
    0x61, 0x16, 0x0c, 0xd3, 0xaf, 0xcd, 0xd0, 0x11, 0x8a, 0x3e, 0, 0xc0, 0x4f, 0xc9, 0xe2, 0x6e,
];
const BROWSER_APP: [u8; 16] = [5, 0xdf, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const BROWSER_V1: [u8; 16] = [
    0xc1, 0x2a, 0xb2, 0xea, 0xc1, 0x30, 0xcf, 0x11, 0xa7, 0xeb, 0, 0, 0xc0, 0x5b, 0xae, 0x0b,
];
const DISPATCH: [u8; 16] = [0, 4, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const SHELL_BROWSER: [u8; 16] = [0xe2, 0x14, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const SERVICE_PROVIDER: [u8; 16] = [
    0xc1, 0x40, 0x51, 0x6d, 0x36, 0x74, 0xce, 0x11, 0x80, 0x34, 0, 0xaa, 0, 0x60, 9, 0xfa,
];
const TOP_LEVEL_BROWSER: [u8; 16] = [
    0x40, 0xbe, 0x96, 0x4c, 0x5c, 0x91, 0xcf, 0x11, 0x99, 0xd3, 0, 0xaa, 0, 0x4a, 0xe8, 0x37,
];
const POINTER: u32 = 0x80004003;
const MEMORY: u32 = 0x8007000e;
const DISCONNECTED: u32 = 0x800401fd;
const UNEXPECTED: u32 = 0x8000ffff;
const NO_AGGREGATION: u32 = 0x80040110;
const MAGIC: u32 = 0x57424301;
const FRAME_MARKER: u32 = 40;
const BYTES: u32 = 512;
const HEADS: [u32; 2] = [64, 80];
const TABLES: [u32; 2] = [128, 144];
const COUNTS: [usize; 2] = [3, 71];
const CREATE: u32 = 1;
const QUERY: u32 = 2;
const FORWARD: u32 = 3;
const DESTROY: u32 = 4;
const NAVIGATE: u32 = 5;

fn ret(value: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(value))
}
fn word(ctx: &mut CallCtx<'_>, at: u32) -> Result<u32, KernelError> {
    Ok(ctx.cpu.read_u32_le(at)?)
}
fn put(ctx: &mut CallCtx<'_>, at: u32, value: u32) -> Result<(), KernelError> {
    Ok(ctx.cpu.write_mem(at, &value.to_le_bytes())?)
}
fn add(ctx: &mut CallCtx<'_>, root: u32) -> Result<u32, KernelError> {
    let count = word(ctx, root + 4)?;
    let next = count
        .checked_add(1)
        .filter(|_| count != 0)
        .ok_or_else(|| KernelError::Dispatch("Invalid WebBrowser reference count".into()))?;
    put(ctx, root + 4, next)?;
    Ok(next)
}
fn owned_kind(iid: &[u8]) -> Option<usize> {
    if iid == UNKNOWN {
        Some(0)
    } else if [BROWSER, BROWSER_APP, BROWSER_V1, DISPATCH]
        .iter()
        .any(|id| iid == id)
    {
        Some(1)
    } else {
        None
    }
}
pub(crate) fn register(d: &mut WinCeDispatcher) {
    for (kind, count) in COUNTS.into_iter().enumerate() {
        for slot in 0..count {
            d.register_handler("ole32.dll", &format!("webbrowser_{kind}_{slot}"), dispatch);
        }
    }
}
pub(crate) fn pending(ctx: &mut CallCtx<'_>) -> Result<bool, KernelError> {
    if !com::active(ctx)? {
        return Ok(false);
    }
    Ok(com::enter(ctx)?.get(ctx, FRAME_MARKER)? == MAGIC)
}
fn start(
    ctx: &mut CallCtx<'_>,
    root: u32,
    operation: u32,
    bytes: u32,
    pin: bool,
) -> Result<Option<(Frame, u32)>, KernelError> {
    let Some((f, t)) = com::begin(ctx, bytes)? else {
        return Ok(None);
    };
    f.set(ctx, FRAME_MARKER, MAGIC)?;
    f.set(ctx, 0, root)?;
    f.set(ctx, 1, t)?;
    f.set(ctx, 3, operation)?;
    if pin {
        add(ctx, root)?;
        com::own(ctx, &f, root + HEADS[0])?;
    }
    Ok(Some((f, t)))
}
fn call(
    ctx: &mut CallCtx<'_>,
    f: &Frame,
    phase: u32,
    object: u32,
    slot: u32,
    args: &[u32],
) -> Result<DispatchOutcome, KernelError> {
    let target = com::method(ctx, object, slot)?
        .ok_or_else(|| KernelError::Dispatch("WebBrowser interface was invalidated".into()))?;
    let mut all = vec![object];
    all.extend_from_slice(args);
    f.call_args(ctx, phase, target, &all)
}
fn disown(ctx: &mut CallCtx<'_>, f: &Frame, object: u32) -> Result<(), KernelError> {
    let s = com::scope(ctx, f)?;
    let index = s
        .references
        .iter()
        .rposition(|r| r.object == object)
        .ok_or_else(|| KernelError::Dispatch("WebBrowser interface lease missing".into()))?;
    s.references.remove(index);
    Ok(())
}
fn finish(ctx: &mut CallCtx<'_>, f: Frame, result: u32) -> Result<DispatchOutcome, KernelError> {
    f.set(ctx, 2, result)?;
    // The controlling-IUnknown pin was acquired first. Release it last so
    // reentrant interface destruction cannot retire the outer object early.
    let count = com::scope(ctx, &f)?.references.len();
    if count != 0 {
        return com::release_one(ctx, &f, count - 1, 90);
    }
    com::finish(ctx, f, result)
}
fn allocate(ctx: &mut CallCtx<'_>) -> Result<u32, KernelError> {
    let DispatchOutcome::ReturnedR0(root) = crate::coredll::do_alloc(ctx, BYTES)? else {
        return Ok(0);
    };
    if root == 0 {
        return Ok(0);
    }
    let result = (|| -> Result<(), KernelError> {
        ctx.cpu.write_mem(root, &[0; BYTES as usize])?;
        put(ctx, root, MAGIC)?;
        put(ctx, root + 4, 1)?;
        for (kind, count) in COUNTS.into_iter().enumerate() {
            let head = root + HEADS[kind];
            let table = root + TABLES[kind];
            put(ctx, head, table)?;
            put(ctx, head + 4, root)?;
            put(ctx, head + 8, kind as u32)?;
            for slot in 0..count {
                let name = format!("webbrowser_{kind}_{slot}");
                let target = ctx
                    .kernel
                    .dynamic_exports
                    .get(&pocket_kernel::OLE32_MODULE_HANDLE)
                    .and_then(|e| e.get(&name))
                    .copied()
                    .ok_or_else(|| {
                        KernelError::Dispatch("WebBrowser method export missing".into())
                    })?;
                put(ctx, table + slot as u32 * 4, target)?;
            }
        }
        Ok(())
    })();
    if let Err(e) = result {
        ctx.kernel.heap.free(root);
        return Err(e);
    }
    Ok(root)
}
pub(crate) fn try_create(
    ctx: &mut CallCtx<'_>,
    clsid: &[u8],
    iid: &[u8],
    out: u32,
) -> Result<Option<DispatchOutcome>, KernelError> {
    if clsid != CLASS || com::registered(ctx, clsid).is_none() {
        return Ok(None);
    }
    if !com::access(ctx, out, 4, Prot::WRITE)? {
        return ret(POINTER).map(Some);
    }
    put(ctx, out, 0)?;
    let root = allocate(ctx)?;
    if root == 0 {
        return ret(MEMORY).map(Some);
    }
    let Some((f, t)) = start(ctx, root, CREATE, 128, false)? else {
        ctx.kernel.heap.free(root);
        return ret(MEMORY).map(Some);
    };
    com::own(ctx, &f, root + HEADS[0])?;
    f.set(ctx, 4, out)?;
    ctx.cpu.write_mem(t + 32, &CLASS)?;
    ctx.cpu.write_mem(t + 48, &FACTORY)?;
    ctx.cpu.write_mem(t + 64, iid)?;
    ctx.cpu.write_mem(t + 80, &UNKNOWN)?;
    ctx.cpu.write_mem(t + 96, &BROWSER)?;
    let context = f.arg(ctx, 2)?;
    let target =
        ctx.kernel.dynamic_exports[&pocket_kernel::OLE32_MODULE_HANDLE]["CoGetClassObject"];
    f.call_args(ctx, 1, target, &[t + 32, context, 0, t + 48, t])
        .map(Some)
}
fn object(ctx: &mut CallCtx<'_>, this: u32) -> Result<Option<(u32, usize)>, KernelError> {
    if !com::access(ctx, this, 12, Prot::READ)? {
        return Ok(None);
    }
    let root = word(ctx, this + 4)?;
    let kind = word(ctx, this + 8)? as usize;
    if kind >= HEADS.len()
        || root.checked_add(HEADS[kind]) != Some(this)
        || ctx.kernel.heap.msize(root) != Some(BYTES)
        || !com::access(ctx, root, BYTES, Prot::READ | Prot::WRITE)?
        || word(ctx, root)? != MAGIC
    {
        return Ok(None);
    }
    Ok(Some((root, kind)))
}
fn query(ctx: &mut CallCtx<'_>, root: u32) -> Result<DispatchOutcome, KernelError> {
    let (iid, out) = (ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    if !com::access(ctx, out, 4, Prot::WRITE)? {
        return ret(POINTER);
    }
    put(ctx, out, 0)?;
    if !com::access(ctx, iid, 16, Prot::READ)? {
        return ret(POINTER);
    }
    let bytes = ctx.cpu.read_mem(iid, 16)?;
    if let Some(kind) = owned_kind(&bytes) {
        add(ctx, root)?;
        put(ctx, out, root + HEADS[kind])?;
        return ret(0);
    }
    let inner = word(ctx, root + 8)?;
    if inner == 0 {
        return ret(0x80004002);
    }
    let Some((f, t)) = start(ctx, root, QUERY, 32, true)? else {
        return ret(MEMORY);
    };
    f.set(ctx, 4, out)?;
    ctx.cpu.write_mem(t + 16, &bytes)?;
    // Intentionally expose the native control's remaining interfaces. Their
    // delegating IUnknown returns this same controlling identity.
    call(ctx, &f, 10, inner, 0, &[t + 16, t])
}
fn release(ctx: &mut CallCtx<'_>, root: u32) -> Result<DispatchOutcome, KernelError> {
    let count = word(ctx, root + 4)?;
    if word(ctx, root + 16)? != 0 {
        let n = count.saturating_sub(1).max(1);
        put(ctx, root + 4, n)?;
        return ret(n);
    }
    if count > 1 {
        put(ctx, root + 4, count - 1)?;
        return ret(count - 1);
    }
    if count == 0 {
        return ret(0);
    }
    let Some((f, t)) = start(ctx, root, DESTROY, 16, false)? else {
        return Err(KernelError::Dispatch(
            "WebBrowser destruction continuation allocation failed".into(),
        ));
    };
    // Artificial destruction reference plus the reference required when
    // releasing the cached delegating inner interface (COM aggregation rule).
    put(ctx, root + 16, 1)?;
    let browser = word(ctx, root + 12)?;
    let inner = word(ctx, root + 8)?;
    put(ctx, t, inner)?;
    put(ctx, root + 8, 0)?;
    put(ctx, root + 12, 0)?;
    if browser != 0 {
        put(ctx, root + 4, 2)?;
        return call(ctx, &f, 40, browser, 2, &[]);
    }
    if inner != 0 {
        return call(ctx, &f, 41, inner, 2, &[]);
    }
    ctx.kernel.heap.free(root);
    com::finish(ctx, f, 0)
}
fn argument_count(slot: u32) -> Option<usize> {
    Some(match slot {
        3 => 1,
        4 => 3,
        5 => 5,
        6 => 8,
        7..=10 | 12 | 14 | 32 => 0,
        11 | 34 | 52 => 5,
        33 | 35 | 53 => 2,
        54 => 4,
        55 => 3,
        13 | 15..=31 | 36..=51 | 56..=70 => 1,
        _ => return None,
    })
}
fn bstr(ctx: &mut CallCtx<'_>, pointer: u32) -> Result<Option<String>, KernelError> {
    let Some(bytes) = crate::msxml::bstr_byte_length(ctx, pointer)? else {
        return Ok(None);
    };
    if bytes == 0 || bytes > 65400 || bytes % 2 != 0 {
        return Ok(None);
    }
    let data = ctx.cpu.read_mem(pointer, bytes)?;
    let units: Vec<_> = data
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    if units.contains(&0) {
        return Ok(None);
    }
    Ok(String::from_utf16(&units).ok())
}
fn empty_variant(
    ctx: &mut CallCtx<'_>,
    pointer: u32,
    parameter: usize,
) -> Result<bool, KernelError> {
    if pointer == 0 {
        return Ok(true);
    }
    if !com::access(ctx, pointer, 16, Prot::READ)? {
        return Ok(false);
    }
    let kind = word(ctx, pointer)? & 0xffff;
    Ok(match kind {
        0 | 1 => true,
        3 => parameter == 0 && word(ctx, pointer + 8)? == 0,
        10 => word(ctx, pointer + 8)? == 0x80020004,
        8 if matches!(parameter, 1 | 3) => {
            let p = word(ctx, pointer + 8)?;
            crate::msxml::bstr_byte_length(ctx, p)? == Some(0)
        }
        _ => false,
    })
}
fn navigation(
    ctx: &mut CallCtx<'_>,
    slot: u32,
    args: &[u32],
) -> Result<Option<(Vec<u8>, bool)>, KernelError> {
    if !matches!(slot, 11 | 52) {
        return Ok(None);
    }
    for (parameter, &p) in args[1..].iter().enumerate() {
        if !empty_variant(ctx, p, parameter)? {
            return Ok(None);
        }
    }
    let p = if slot == 11 {
        args[0]
    } else {
        if !com::access(ctx, args[0], 16, Prot::READ)? || word(ctx, args[0])? & 0xffff != 8 {
            return Ok(None);
        }
        word(ctx, args[0] + 8)?
    };
    let Some(text) = bstr(ctx, p)? else {
        log::debug!("WebBrowser navigation has no bounded URL BSTR");
        return Ok(None);
    };
    let Some(scheme) = crate::shell_document::url_scheme(&text) else {
        return Ok(None);
    };
    let Some(RegistryValue::Sz(provider)) = ctx
        .kernel
        .registry
        .value(&format!("HKCR\\{scheme}"), "ShellFolder")
    else {
        log::debug!("WebBrowser URI scheme {scheme:?} has no document provider");
        return Ok(None);
    };
    if crate::ole_guid::parse_guid(&provider.encode_utf16().collect::<Vec<_>>()).is_none() {
        return Ok(None);
    }
    log::debug!("WebBrowser URI provider for scheme {scheme:?}: {provider}");
    Ok(crate::shell_document::url_pidl(&text)
        .map(|pidl| (pidl, scheme.eq_ignore_ascii_case("file"))))
}
fn save_arguments(
    ctx: &mut CallCtx<'_>,
    f: &Frame,
    t: u32,
    slot: u32,
    args: &[u32],
) -> Result<(), KernelError> {
    f.set(ctx, 7, slot)?;
    f.set(ctx, 10, args.len() as u32)?;
    for (index, &argument) in args.iter().enumerate() {
        put(ctx, t + 32 + index as u32 * 4, argument)?;
    }
    Ok(())
}
fn forward_saved(ctx: &mut CallCtx<'_>, f: &Frame) -> Result<DispatchOutcome, KernelError> {
    let t = f.get(ctx, 1)?;
    let root = f.get(ctx, 0)?;
    let browser = word(ctx, root + 12)?;
    let slot = f.get(ctx, 7)?;
    let count = f.get(ctx, 10)?;
    if count > 8 {
        return Err(KernelError::Dispatch(
            "Invalid WebBrowser call argument count".into(),
        ));
    }
    let mut args = Vec::with_capacity(count as usize);
    for index in 0..count {
        args.push(word(ctx, t + 32 + index * 4)?);
    }
    call(ctx, f, 20, browser, slot, &args)
}
fn uri_browser(ctx: &mut CallCtx<'_>, f: &Frame) -> Result<DispatchOutcome, KernelError> {
    let t = f.get(ctx, 1)?;
    let root = f.get(ctx, 0)?;
    let inner = word(ctx, root + 8)?;
    call(ctx, f, 30, inner, 0, &[t + 128, t])
}
fn dispatch(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if pending(ctx)? {
        return resume(ctx);
    }
    let this = ctx.arg_u32(0)?;
    let Some((root, kind)) = object(ctx, this)? else {
        return ret(POINTER);
    };
    let slot = crate::import_name(ctx.thunk)
        .rsplit('_')
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(u32::MAX);
    if slot == 2 {
        return release(ctx, root);
    }
    if word(ctx, root + 16)? != 0 {
        return ret(DISCONNECTED);
    }
    if slot == 0 {
        return query(ctx, root);
    }
    if slot == 1 {
        return ret(add(ctx, root)?);
    }
    if kind != 1 {
        return ret(UNEXPECTED);
    }
    let Some(count) = argument_count(slot) else {
        return ret(UNEXPECTED);
    };
    log::debug!("WebBrowser delegated slot {slot}");
    let mut args = Vec::with_capacity(count);
    for i in 1..=count {
        args.push(ctx.arg_u32(i as u8)?)
    }
    let browser = word(ctx, root + 12)?;
    if browser == 0 {
        return ret(DISCONNECTED);
    }
    if slot == 6
        && com::access(ctx, args[1], 16, Prot::READ)?
        && ctx.cpu.read_mem(args[1], 16)? == [0; 16]
    {
        // Bind native type information to the controlling dual interface.
        // Native automation still owns coercion, argument errors and EXCEPINFO;
        // its vtable calls use this same Navigate/Navigate2 implementation.
        let Some((f, t)) = start(ctx, root, FORWARD, 256, true)? else {
            return ret(MEMORY);
        };
        save_arguments(ctx, &f, t, slot, &args)?;
        return call(ctx, &f, 60, browser, 4, &[0, args[2], t + 16]);
    }
    if let Some((pidl, file)) = navigation(ctx, slot, &args)? {
        let path_offset = (256 + pidl.len() as u32 + 3) & !3;
        let helper = if file {
            ctx.kernel
                .module_by_name("shlwapi.dll")
                .and_then(|module| ctx.kernel.dynamic_exports.get(&module.handle))
                .and_then(|exports| exports.get("PathCreateFromUrlW"))
                .copied()
        } else {
            None
        };
        if file && helper.is_none() {
            let Some((f, t)) = start(ctx, root, FORWARD, 128, true)? else {
                return ret(MEMORY);
            };
            save_arguments(ctx, &f, t, slot, &args)?;
            return forward_saved(ctx, &f);
        }
        let Some((f, t)) = start(
            ctx,
            root,
            NAVIGATE,
            path_offset + if file { 65536 } else { 0 },
            true,
        )?
        else {
            return ret(MEMORY);
        };
        save_arguments(ctx, &f, t, slot, &args)?;
        ctx.cpu.write_mem(t + 128, &SERVICE_PROVIDER)?;
        ctx.cpu.write_mem(t + 144, &TOP_LEVEL_BROWSER)?;
        ctx.cpu.write_mem(t + 160, &SHELL_BROWSER)?;
        ctx.cpu.write_mem(t + 256, &pidl)?;
        if let Some(helper) = helper {
            f.set(ctx, 6, path_offset)?;
            put(ctx, t + 96, 32768)?;
            return f.call_args(ctx, 50, helper, &[t + 282, t + path_offset, t + 96, 0]);
        }
        return uri_browser(ctx, &f);
    }
    let Some((f, _)) = start(ctx, root, FORWARD, 16, true)? else {
        return ret(MEMORY);
    };
    call(ctx, &f, 20, browser, slot, &args)
}
fn returned_interface(
    ctx: &mut CallCtx<'_>,
    f: &Frame,
    at: u32,
    code: u32,
) -> Result<Option<u32>, KernelError> {
    let p = word(ctx, at)?;
    if p != 0 {
        com::own(ctx, f, p)?;
    }
    Ok((code & 0x80000000 == 0 && p != 0).then_some(p))
}
fn publish(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    p: u32,
    lease: u32,
) -> Result<DispatchOutcome, KernelError> {
    let out = f.get(ctx, 4)?;
    if !com::access(ctx, out, 4, Prot::WRITE)? {
        return finish(ctx, f, POINTER);
    }
    put(ctx, out, p)?;
    disown(ctx, &f, lease)?;
    finish(ctx, f, 0)
}
pub(crate) fn resume(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let f = com::enter(ctx)?;
    let phase = f.phase(ctx)?;
    let root = f.get(ctx, 0)?;
    let t = f.get(ctx, 1)?;
    let code = ctx.cpu.read_reg(ArmReg::R0)?;
    log::debug!("WebBrowser continuation phase={phase} result={code:#010x}");
    if phase == 90 {
        let result = f.get(ctx, 2)?;
        return finish(ctx, f, result);
    }
    match phase {
        1 => {
            let Some(factory) = returned_interface(ctx, &f, t, code)? else {
                return finish(
                    ctx,
                    f,
                    if code & 0x80000000 != 0 {
                        code
                    } else {
                        POINTER
                    },
                );
            };
            call(ctx, &f, 2, factory, 3, &[root + HEADS[0], t + 80, t + 4])
        }
        2 => {
            let p = word(ctx, t + 4)?;
            if p != 0 {
                com::own(ctx, &f, p)?;
            }
            if code == NO_AGGREGATION && p == 0 {
                let factory = word(ctx, t)?;
                return call(ctx, &f, 5, factory, 3, &[0, t + 64, t + 12]);
            }
            if code & 0x80000000 != 0 || p == 0 {
                return finish(
                    ctx,
                    f,
                    if code & 0x80000000 != 0 {
                        code
                    } else {
                        POINTER
                    },
                );
            }
            call(ctx, &f, 3, p, 0, &[t + 96, t + 8])
        }
        3 => {
            let Some(browser) = returned_interface(ctx, &f, t + 8, code)? else {
                return finish(
                    ctx,
                    f,
                    if code & 0x80000000 != 0 {
                        code
                    } else {
                        POINTER
                    },
                );
            };
            let inner = word(ctx, t + 4)?;
            let refs = word(ctx, root + 4)?;
            if refs < 2 {
                return finish(ctx, f, UNEXPECTED);
            }
            put(ctx, root + 8, inner)?;
            put(ctx, root + 12, browser)?;
            disown(ctx, &f, browser)?;
            disown(ctx, &f, inner)?;
            // Cache the inner interface while balancing its delegating AddRef
            // against the controlling unknown, as required for aggregation.
            put(ctx, root + 4, refs - 1)?;
            let iid = ctx.cpu.read_mem(t + 64, 16)?;
            if let Some(kind) = owned_kind(&iid) {
                return publish(ctx, f, root + HEADS[kind], root + HEADS[0]);
            }
            call(ctx, &f, 4, inner, 0, &[t + 64, t + 12])
        }
        4 | 5 | 10 => {
            let at = if phase == 10 { t } else { t + 12 };
            let Some(p) = returned_interface(ctx, &f, at, code)? else {
                return finish(
                    ctx,
                    f,
                    if code & 0x80000000 != 0 {
                        code
                    } else {
                        POINTER
                    },
                );
            };
            publish(ctx, f, p, p)
        }
        20 | 31 | 61 => finish(ctx, f, code),
        50 => {
            if code & 0x80000000 != 0 {
                return forward_saved(ctx, &f);
            }
            let path = t + f.get(ctx, 6)?;
            let Some(path) = crate::guest_memory::text(ctx, path, 32768)? else {
                return finish(ctx, f, POINTER);
            };
            // Native URL decoding remains authoritative; the same VFS used by
            // CreateFile decides whether this denotes a regular file or folder.
            if ctx
                .kernel
                .vfs
                .attributes(&path)
                .map_or(true, |attributes| attributes & 0x10 != 0)
            {
                return forward_saved(ctx, &f);
            }
            uri_browser(ctx, &f)
        }
        60 => {
            let Some(info) = returned_interface(ctx, &f, t + 16, code)? else {
                return forward_saved(ctx, &f);
            };
            let args = [
                root + HEADS[1],
                word(ctx, t + 32)?,
                word(ctx, t + 44)?,
                word(ctx, t + 48)?,
                word(ctx, t + 52)?,
                word(ctx, t + 56)?,
                word(ctx, t + 60)?,
            ];
            call(ctx, &f, 61, info, 11, &args)
        }
        30 => {
            let Some(browser) = returned_interface(ctx, &f, t, code)? else {
                return forward_saved(ctx, &f);
            };
            call(ctx, &f, 32, browser, 3, &[t + 144, t + 160, t + 16])
        }
        32 => {
            let Some(browser) = returned_interface(ctx, &f, t + 16, code)? else {
                return forward_saved(ctx, &f);
            };
            call(ctx, &f, 31, browser, 11, &[t + 256, 1])
        }
        40 => {
            if word(ctx, root + 4)? != 1 {
                return Err(KernelError::Dispatch(
                    "Unbalanced aggregate WebBrowser destruction".into(),
                ));
            }
            let inner = word(ctx, t)?;
            if inner != 0 {
                return call(ctx, &f, 41, inner, 2, &[]);
            }
            ctx.kernel.heap.free(root);
            com::finish(ctx, f, 0)
        }
        41 => {
            ctx.kernel.heap.free(root);
            com::finish(ctx, f, 0)
        }
        _ => Err(KernelError::Dispatch(
            "Invalid WebBrowser continuation phase".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bluetooth::tests::call,
        mfc::tests::{drive_with, framework_setup},
    };
    use pocket_cpu::{stub::StubCpu, Cpu};
    use pocket_kernel::{KernelState, LoadedModule, Thunk};
    use pocket_pe::ImportBinding;
    fn entry(name: &str) -> Thunk {
        Thunk {
            thunk_va: 0x70000000,
            iat_va: 0,
            dll: "coredll.dll".into(),
            binding: ImportBinding::Name(name.into()),
            friendly_name: None,
        }
    }
    fn args(cpu: &mut dyn Cpu, values: &[u32]) {
        let sp = cpu.read_reg(ArmReg::Sp).unwrap();
        for (i, &value) in values.iter().enumerate() {
            if i < 4 {
                cpu.write_arg(i as u8, value).unwrap();
            } else {
                cpu.write_mem(sp + (i as u32 - 4) * 4, &value.to_le_bytes())
                    .unwrap();
            }
        }
    }
    fn fixture() -> (StubCpu, KernelState, WinCeDispatcher) {
        let (mut cpu, mut kernel, mut dispatcher) = framework_setup();
        cpu.map_region(0x6000, 0x1000, Prot::ALL).unwrap();
        cpu.map_region(0x71000000, 0x10000, Prot::READ | Prot::EXEC)
            .unwrap();
        // The common continuation test driver routes its synthetic exports
        // through one owner. Alias the actual handlers only in this fixture.
        let handlers: Vec<_> = dispatcher
            .by_name
            .iter()
            .filter(|((dll, _), _)| dll == "ole32.dll")
            .map(|((_, name), &handler)| (name.clone(), handler))
            .collect();
        let mut exports = std::collections::HashMap::new();
        for (index, (name, handler)) in handlers.into_iter().enumerate() {
            dispatcher.register_handler("coredll.dll", &name, handler);
            exports.insert(name, 0x71000000 + index as u32 * 0x20);
        }
        kernel
            .dynamic_exports
            .get_mut(&1)
            .unwrap()
            .extend(exports.clone());
        kernel
            .dynamic_exports
            .insert(pocket_kernel::OLE32_MODULE_HANDLE, exports);
        kernel.registry.set_value(
            &format!(
                r"HKCR\CLSID\{}\InprocServer32",
                crate::ole_guid::guid_string(&CLASS)
            ),
            "",
            RegistryValue::Sz("browser.dll".into()),
        );
        kernel
            .com
            .native
            .servers
            .insert("browser.dll".into(), 0x30000000);
        kernel
            .dynamic_exports
            .insert(0x30000000, [("DllGetClassObject".into(), 0x6000)].into());
        kernel.modules.push(LoadedModule {
            dependencies: vec![],
            attached: true,
            satellites: vec![],
            resident_regions: vec![],
            handle: 0x30000000,
            name: "browser.dll".into(),
            guest_path: r"\Windows\browser.dll".into(),
            base: 0x30000000,
            image_size: 4096,
            image_entry: 0,
            resources: vec![],
            refcount: 1,
        });
        for (object, table) in [(0x1100u32, 0x1200u32), (0x1300, 0x1400), (0x1500, 0x1600)] {
            cpu.write_mem(object, &table.to_le_bytes()).unwrap();
        }
        for (table, slot, target) in [
            (0x1200u32, 2u32, 0x6200u32),
            (0x1200, 3, 0x6300),
            (0x1400, 0, 0x6400),
            (0x1400, 2, 0x6500),
            (0x1600, 2, 0x6600),
            (0x1600, 34, 0x6700),
            (0x1600, 6, 0x6800),
            (0x1600, 4, 0x6900),
        ] {
            cpu.write_mem(table + slot * 4, &target.to_le_bytes())
                .unwrap();
        }
        (cpu, kernel, dispatcher)
    }
    fn native(pc: u32, cpu: &mut dyn Cpu, outer: &mut u32, nonaggregating: bool) -> u32 {
        match pc {
            0x6000 => {
                let out = cpu.read_reg(ArmReg::R2).unwrap();
                cpu.write_mem(out, &0x1100u32.to_le_bytes()).unwrap();
                0
            }
            0x6200 | 0x6500 => 0,
            0x6300 => {
                let owner = cpu.read_reg(ArmReg::R1).unwrap();
                if nonaggregating && owner != 0 {
                    return NO_AGGREGATION;
                }
                *outer = owner;
                let out = cpu.read_reg(ArmReg::R3).unwrap();
                let result: u32 = if owner == 0 { 0x1500 } else { 0x1300 };
                cpu.write_mem(out, &result.to_le_bytes()).unwrap();
                0
            }
            0x6400 => {
                let iid = cpu.read_reg(ArmReg::R1).unwrap();
                assert_eq!(cpu.read_mem(iid, 16).unwrap(), BROWSER);
                let out = cpu.read_reg(ArmReg::R2).unwrap();
                cpu.write_mem(out, &0x1500u32.to_le_bytes()).unwrap();
                let root = cpu.read_u32_le(*outer + 4).unwrap();
                let refs = cpu.read_u32_le(root + 4).unwrap();
                cpu.write_mem(root + 4, &(refs + 1).to_le_bytes()).unwrap();
                0
            }
            0x6600 => {
                let root = cpu.read_u32_le(*outer + 4).unwrap();
                let refs = cpu.read_u32_le(root + 4).unwrap();
                assert!(refs >= 2);
                cpu.write_mem(root + 4, &(refs - 1).to_le_bytes()).unwrap();
                refs - 1
            }
            0x6900 => 0x80004001,
            _ => panic!("unexpected native browser call {pc:#x}"),
        }
    }
    #[test]
    fn aggregation_has_one_identity_balanced_cache_and_releases_every_temporary() {
        let (mut cpu, mut kernel, mut dispatcher) = fixture();
        cpu.write_mem(0x2000, &CLASS).unwrap();
        cpu.write_mem(0x2020, &BROWSER).unwrap();
        cpu.write_mem(0x2040, &UNKNOWN).unwrap();
        let initial = kernel.heap.free_bytes();
        for _ in 0..16 {
            args(&mut cpu, &[0x2000, 0, 1, 0x2020, 0x2080]);
            let mut outer = 0;
            assert_eq!(
                drive_with(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    entry("CoCreateInstance"),
                    256,
                    |pc, cpu, _, _| native(pc, cpu, &mut outer, false)
                ),
                0
            );
            let browser = cpu.read_u32_le(0x2080).unwrap();
            let root = cpu.read_u32_le(browser + 4).unwrap();
            assert_eq!(cpu.read_u32_le(root + 4).unwrap(), 1);
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    "webbrowser_1_0",
                    &[browser, 0x2040, 0x2084]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_u32_le(0x2084).unwrap(), outer);
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    "webbrowser_0_2",
                    &[outer]
                ),
                DispatchOutcome::ReturnedR0(1)
            );
            let baseline = kernel.heap.free_bytes();
            args(&mut cpu, &[browser, 0x1234, 8, 0, 0x5678, 0]);
            let mut forwarded = false;
            assert_eq!(
                drive_with(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    entry("webbrowser_1_34"),
                    128,
                    |pc, cpu, _, _| {
                        if pc == 0x6700 {
                            assert_eq!(
                                cpu.read_args6().unwrap(),
                                [0x1500, 0x1234, 8, 0, 0x5678, 0]
                            );
                            forwarded = true;
                            0x80070057
                        } else {
                            native(pc, cpu, &mut outer, false)
                        }
                    }
                ),
                0x80070057
            );
            assert!(forwarded);
            assert_eq!(kernel.heap.free_bytes(), baseline);
            args(&mut cpu, &[outer]);
            assert_eq!(
                drive_with(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    entry("webbrowser_0_2"),
                    128,
                    |pc, cpu, _, _| native(pc, cpu, &mut outer, false)
                ),
                0
            );
            assert_eq!(kernel.heap.free_bytes(), initial);
            assert!(kernel.com.native.scopes.is_empty());
        }
    }
    #[test]
    fn automation_without_type_info_preserves_arguments_and_releases_leases() {
        let (mut cpu, mut kernel, mut dispatcher) = fixture();
        cpu.write_mem(0x2000, &CLASS).unwrap();
        cpu.write_mem(0x2020, &BROWSER).unwrap();
        let initial = kernel.heap.free_bytes();
        args(&mut cpu, &[0x2000, 0, 1, 0x2020, 0x2080]);
        let mut outer = 0;
        assert_eq!(
            drive_with(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                entry("CoCreateInstance"),
                256,
                |pc, cpu, _, _| native(pc, cpu, &mut outer, false)
            ),
            0
        );
        let browser = cpu.read_u32_le(0x2080).unwrap();
        let baseline = kernel.heap.free_bytes();
        cpu.write_mem(0x2100, &[0; 16]).unwrap();
        let original = [
            browser, 104, 0x2100, 1033, 1, 0x2200, 0x2300, 0x2400, 0x2500,
        ];
        args(&mut cpu, &original);
        let mut queried = false;
        let mut forwarded = false;
        assert_eq!(
            drive_with(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                entry("webbrowser_1_6"),
                256,
                |pc, cpu, _, _| {
                    if pc == 0x6900 {
                        assert_eq!(cpu.read_args6().unwrap()[..3], [0x1500, 0, 1033]);
                        queried = true;
                        0x80004001
                    } else if pc == 0x6800 {
                        let actual: Vec<_> = (0..9)
                            .map(|index| {
                                if index < 4 {
                                    cpu.read_reg(
                                        [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
                                            [index as usize],
                                    )
                                    .unwrap()
                                } else {
                                    let sp = cpu.read_reg(ArmReg::Sp).unwrap();
                                    cpu.read_u32_le(sp + (index - 4) * 4).unwrap()
                                }
                            })
                            .collect();
                        let mut expected = original;
                        expected[0] = 0x1500;
                        assert_eq!(actual, expected);
                        forwarded = true;
                        0x80020005
                    } else {
                        native(pc, cpu, &mut outer, false)
                    }
                }
            ),
            0x80020005
        );
        assert!(queried && forwarded);
        assert_eq!(kernel.heap.free_bytes(), baseline);
        args(&mut cpu, &[outer]);
        assert_eq!(
            drive_with(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                entry("webbrowser_0_2"),
                128,
                |pc, cpu, _, _| native(pc, cpu, &mut outer, false)
            ),
            0
        );
        assert_eq!(kernel.heap.free_bytes(), initial);
        assert!(kernel.com.native.scopes.is_empty());
    }
    #[test]
    fn nonaggregating_native_provider_keeps_its_own_interface_and_identity() {
        let (mut cpu, mut kernel, mut dispatcher) = fixture();
        cpu.write_mem(0x2000, &CLASS).unwrap();
        cpu.write_mem(0x2020, &BROWSER).unwrap();
        let initial = kernel.heap.free_bytes();
        args(&mut cpu, &[0x2000, 0, 1, 0x2020, 0x2080]);
        let mut outer = 0;
        assert_eq!(
            drive_with(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                entry("CoCreateInstance"),
                256,
                |pc, cpu, _, _| native(pc, cpu, &mut outer, true)
            ),
            0
        );
        assert_eq!(cpu.read_u32_le(0x2080).unwrap(), 0x1500);
        assert_eq!(kernel.heap.free_bytes(), initial);
        assert!(kernel.com.native.scopes.is_empty());
    }
}
