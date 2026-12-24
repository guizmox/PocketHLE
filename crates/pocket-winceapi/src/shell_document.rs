//! Shell document views delegate rendering and binding to the original document
//! server. Object storage is guest-owned, including interface references, so the
//! normal ARM/heap archive and COM continuations also cover suspended calls.
use crate::{guest_callbacks::Frame, native_com as com, CallCtx, WinCeDispatcher};
use pocket_cpu::{regs::ArmReg, Prot};
use pocket_kernel::{DispatchOutcome, KernelError};

pub(crate) const CLASS: [u8; 16] = [
    0x40, 0xbc, 0xe4, 0xe7, 0x6a, 0xe7, 0xce, 0x11, 0xa9, 0xbb, 0, 0xaa, 0, 0x4a, 0xe8, 0x37,
];
const UNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const DELEGATE: [u8; 16] = [
    0x80, 0xba, 0xd8, 0xad, 0x2b, 0, 0xd0, 0x11, 0x8f, 0x0f, 0, 0xc0, 0x4f, 0xd7, 0xd0, 0x62,
];
const INTERNET_ROOT: [u8; 22] = [
    20, 0, 0x1f, 0, 0x80, 0x53, 0x1c, 0x87, 0xa0, 0x42, 0x69, 0x10, 0xa2, 0xea, 8, 0, 0x2b, 0x30,
    0x30, 0x9d, 0, 0,
];
const FOLDER: [u8; 16] = [0xe6, 0x14, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const PERSIST: [u8; 16] = [0xea, 0x14, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const VIEW: [u8; 16] = [0xe3, 0x14, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const OLE: [u8; 16] = [0x12, 1, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const CLIENT: [u8; 16] = [0x18, 1, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const BROWSER_SERVICE: [u8; 16] = [
    0x52, 0x3b, 0xba, 2, 0x47, 5, 0xd1, 0x11, 0xb8, 0x33, 0, 0xc0, 0x4f, 0xc9, 0xb3, 0x1f,
];
const PLACE: [u8; 16] = [0x19, 1, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const WINDOW: [u8; 16] = [0x14, 1, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const FRAME: [u8; 16] = [0x16, 1, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const UI_WINDOW: [u8; 16] = [0x15, 1, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const HOST_UI: [u8; 16] = [
    0xc0, 0x23, 0x3f, 0xbd, 0x3e, 0xd4, 0xcf, 0x11, 0x89, 0x3b, 0, 0xaa, 0, 0xbd, 0xce, 0x1a,
];
const HTML: [u8; 16] = [
    0x20, 0x69, 0x33, 0x25, 0xf9, 3, 0xcf, 0x11, 0x8f, 0xd0, 0, 0xaa, 0, 0x68, 0x6f, 0x13,
];
const DOCUMENT: [u8; 16] = [
    0xc5, 0xbc, 0x22, 0xb7, 0x68, 0x4e, 0x1b, 0x10, 0xa2, 0xbc, 0, 0xaa, 0, 0x40, 0x47, 0x70,
];
const MONIKER: [u8; 16] = [
    0xc9, 0xc9, 0xea, 0x79, 0xf9, 0xba, 0xce, 0x11, 0x8c, 0x82, 0, 0xaa, 0, 0x4b, 0xa9, 0x0b,
];
const PROVIDER: [u8; 16] = [
    0xc1, 0x40, 0x51, 0x6d, 0x36, 0x74, 0xce, 0x11, 0x80, 0x34, 0, 0xaa, 0, 0x60, 9, 0xfa,
];
const HLINK: [u8; 16] = [
    0xc5, 0xc9, 0xea, 0x79, 0xf9, 0xba, 0xce, 0x11, 0x8c, 0x82, 0, 0xaa, 0, 0x4b, 0xa9, 0x0b,
];
const HLINK_TARGET: [u8; 16] = [
    0xc4, 0xc9, 0xea, 0x79, 0xf9, 0xba, 0xce, 0x11, 0x8c, 0x82, 0, 0xaa, 0, 0x4b, 0xa9, 0x0b,
];
const NAVIGATION_LOCATION: u32 = 65536 + 128;
const NAVIGATION_BYTES: u32 = NAVIGATION_LOCATION + 65536;
const COMMAND: [u8; 16] = [
    0xcb, 0xbc, 0x22, 0xb7, 0x68, 0x4e, 0x1b, 0x10, 0xa2, 0xbc, 0, 0xaa, 0, 0x40, 0x47, 0x70,
];
const CGID_MSHTML: [u8; 16] = [
    0x00, 0xa9, 0x4b, 0xde, 0xca, 0x59, 0xcf, 0x11, 0x95, 0x92, 0x44, 0x45, 0x53, 0x54, 0, 0,
];
const IDM_PARSECOMPLETE: u32 = 2315;
const OLECMDID_SETDOWNLOADSTATE: u32 = 29;
const SET_NAVIGATE_STATE: u32 = 14; // IBrowserService::SetNavigateState
const BNS_NORMAL: u32 = 0;
const DOWNLOAD_COMMAND_RETURN: u32 = 102;
const DOWNLOAD_BROWSER_SERVICE_RETURN: u32 = 103;
const DOWNLOAD_NAVIGATE_STATE_RETURN: u32 = 104;
const POINTER: u32 = 0x80004003;
const INVALID: u32 = 0x80070057;
const UNEXPECTED: u32 = 0x8000ffff;
const NO_INTERFACE: u32 = 0x80004002;
const NOT_IMPLEMENTED: u32 = 0x80004001;
const MEMORY: u32 = 0x8007000e;
const MAGIC: u32 = 0x444f4301;
const BYTES: u32 = 1024;
const HEADS: [u32; 11] = [128, 140, 152, 164, 176, 188, 200, 212, 224, 236, 248];
const COMMAND_KIND: usize = 10;
const COMMAND_TABLE: u32 = 864;
const HOST_UI_KIND: usize = 7;
const TABLES: [u32; 10] = [320, 384, 416, 496, 528, 576, 648, 720, 800, 824];
const COUNTS: [usize; 10] = [13, 5, 16, 4, 9, 15, 15, 18, 4, 8];
const NAMES: [&str; 10] = [
    "folder", "persist", "view", "delegate", "client", "site", "frame", "host", "provider", "hlink",
];
const REFERENCES: [u32; 7] = [16, 20, 24, 28, 32, 72, 92];
fn ret(v: u32) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(v))
}
fn word(ctx: &mut CallCtx<'_>, p: u32) -> Result<u32, KernelError> {
    Ok(ctx.cpu.read_u32_le(p)?)
}
fn put(ctx: &mut CallCtx<'_>, p: u32, v: u32) -> Result<(), KernelError> {
    Ok(ctx.cpu.write_mem(p, &v.to_le_bytes())?)
}
fn alloc(ctx: &mut CallCtx<'_>, n: u32) -> Result<u32, KernelError> {
    Ok(match crate::coredll::do_alloc(ctx, n)? {
        DispatchOutcome::ReturnedR0(p) => p,
        _ => 0,
    })
}
fn iface(iid: &[u8], host: bool) -> Option<usize> {
    if iid == UNKNOWN {
        return Some(if host { 4 } else { 0 });
    }
    if iid == WINDOW {
        return Some(if host { 5 } else { 2 });
    }
    if host {
        [
            (CLIENT, 4),
            (PLACE, 5),
            (FRAME, 6),
            (UI_WINDOW, 6),
            (HOST_UI, 7),
            (PROVIDER, 8),
            (HLINK, 9),
            (COMMAND, COMMAND_KIND),
        ]
        .into_iter()
        .find_map(|(id, k)| (iid == id).then_some(k))
    } else {
        let persist_base = [0x0c, 1, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
        [
            (FOLDER, 0),
            (PERSIST, 1),
            (persist_base, 1),
            (VIEW, 2),
            (DELEGATE, 3),
        ]
        .into_iter()
        .find_map(|(id, k)| (iid == id).then_some(k))
    }
}

pub(crate) fn register(d: &mut WinCeDispatcher) {
    for (kind, count) in NAMES.into_iter().zip(COUNTS) {
        for slot in 0..count {
            d.register_handler("ole32.dll", &format!("docobj_{kind}_{slot}"), dispatch);
        }
    }
}
pub(crate) fn create(
    ctx: &mut CallCtx<'_>,
    iid: &[u8],
    out: u32,
) -> Result<DispatchOutcome, KernelError> {
    if !com::access(ctx, out, 4, Prot::WRITE)? {
        return ret(POINTER);
    }
    put(ctx, out, 0)?;
    let Some(kind) = iface(iid, false) else {
        return ret(NO_INTERFACE);
    };
    let root = alloc(ctx, BYTES)?;
    if root == 0 {
        return ret(MEMORY);
    }
    let result = (|| -> Result<(), KernelError> {
        put(ctx, root, MAGIC)?;
        put(ctx, root + 4, 1)?;
        put(ctx, root + 60, 1)?;
        let exports = ctx
            .kernel
            .dynamic_exports
            .get(&pocket_kernel::OLE32_MODULE_HANDLE)
            .ok_or_else(|| KernelError::Dispatch("OLE export owner missing".into()))?;
        let addresses = NAMES
            .into_iter()
            .zip(COUNTS)
            .map(|(name, count)| {
                (0..count)
                    .map(|slot| {
                        exports
                            .get(&format!("docobj_{name}_{slot}"))
                            .copied()
                            .ok_or_else(|| {
                                KernelError::Dispatch("Document view export missing".into())
                            })
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .collect::<Result<Vec<_>, _>>()?;
        for k in 0..TABLES.len() {
            put(ctx, root + HEADS[k], root + TABLES[k])?;
            put(ctx, root + HEADS[k] + 4, root)?;
            put(ctx, root + HEADS[k] + 8, k as u32)?;
            for slot in 0..COUNTS[k] {
                let target = addresses[k][slot];
                put(ctx, root + TABLES[k] + slot as u32 * 4, target)?;
            }
        }
        put(ctx, out, root + HEADS[kind])
    })();
    if let Err(e) = result {
        ctx.kernel.heap.free(root);
        return Err(e);
    }
    ret(0)
}
fn root(ctx: &mut CallCtx<'_>, this: u32) -> Result<Option<(u32, usize)>, KernelError> {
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
fn add(ctx: &mut CallCtx<'_>, r: u32) -> Result<Option<u32>, KernelError> {
    let n = word(ctx, r + 4)?;
    let Some(n) = n.checked_add(1).filter(|_| n != 0) else {
        return Ok(None);
    };
    put(ctx, r + 4, n)?;
    Ok(Some(n))
}
// Internet URL PIDLs use an 8-byte SHITEMID header followed by bounded UTF-16.
// Namespace-prefix items are skipped; unsupported representations fail rather
// than interpreting arbitrary guest bytes as a host path.
fn url(ctx: &mut CallCtx<'_>, mut p: u32) -> Result<Option<Vec<u8>>, KernelError> {
    let mut total = 0u32;
    for _ in 0..256 {
        if !com::access(ctx, p, 2, Prot::READ)? {
            return Ok(None);
        }
        let n = u16::from_le_bytes(ctx.cpu.read_mem(p, 2)?.try_into().unwrap()) as u32;
        if n == 0 {
            return Ok(None);
        }
        total = match total.checked_add(n) {
            Some(n) if n <= 65536 => n,
            _ => return Ok(None),
        };
        if n < 4 || !com::access(ctx, p, n, Prot::READ)? {
            return Ok(None);
        }
        let b = ctx.cpu.read_mem(p, n)?;
        if matches!(&b[2..4], [0x61, 0x80] | [0x61, 3]) {
            let (start, end) = if b[3] == 3 {
                if n < 6 {
                    return Ok(None);
                }
                (6, 6 + usize::from(u16::from_le_bytes([b[4], b[5]])))
            } else {
                (8, b.len())
            };
            if end > b.len() || end < start + 2 || (end - start) % 2 != 0 {
                return Ok(None);
            }
            let words: Vec<_> = b[start..end]
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect();
            let Some(end) = words.iter().position(|v| *v == 0) else {
                return Ok(None);
            };
            let Some(text) = String::from_utf16(&words[..end]).ok() else {
                return Ok(None);
            };
            if text.is_empty() || !text.contains(':') {
                return Ok(None);
            }
            return Ok(Some(
                words[..=end].iter().flat_map(|u| u.to_le_bytes()).collect(),
            ));
        }
        p = match p.checked_add(n) {
            Some(p) => p,
            None => return Ok(None),
        };
    }
    Ok(None)
}
fn query_interface(
    ctx: &mut CallCtx<'_>,
    r: u32,
    kind: usize,
) -> Result<DispatchOutcome, KernelError> {
    let (iid, out) = (ctx.arg_u32(1)?, ctx.arg_u32(2)?);
    if !com::access(ctx, out, 4, Prot::WRITE)? {
        return ret(POINTER);
    }
    put(ctx, out, 0)?;
    if !com::access(ctx, iid, 16, Prot::READ)? {
        return ret(POINTER);
    }
    let guid = ctx.cpu.read_mem(iid, 16)?;
    let Some(k) = iface(&guid, kind >= 4) else {
        return ret(NO_INTERFACE);
    };
    if k == COMMAND_KIND {
        // Reuse the slot thunks already installed in saved processes.
        // Initialize the interface when first requested by a document.
        put(ctx, r + HEADS[k], r + COMMAND_TABLE)?;
        put(ctx, r + HEADS[k] + 4, r)?;
        put(ctx, r + HEADS[k] + 8, k as u32)?;
        for slot in 0..5 {
            let target = word(ctx, r + TABLES[HOST_UI_KIND] + slot * 4)?;
            put(ctx, r + COMMAND_TABLE + slot * 4, target)?;
        }
    }
    if add(ctx, r)?.is_none() {
        return ret(UNEXPECTED);
    }
    put(ctx, out, r + HEADS[k])?;
    ret(0)
}

fn dispatch(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if com::active(ctx)? {
        return resume(ctx);
    }
    let this = ctx.arg_u32(0)?;
    let Some((r, kind)) = root(ctx, this)? else {
        return ret(POINTER);
    };
    let name = crate::import_name(ctx.thunk);
    let slot = name
        .rsplit('_')
        .next()
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(usize::MAX);
    if slot == 0 {
        return query_interface(ctx, r, kind);
    }
    if slot == 1 {
        return ret(add(ctx, r)?.unwrap_or(0));
    }
    if slot == 2 {
        let n = word(ctx, r + 4)?.saturating_sub(1);
        put(ctx, r + 4, n)?;
        return if n == 0 {
            cleanup(ctx, r, true)
        } else {
            ret(n)
        };
    }
    if word(ctx, r + 4)? == 0 {
        return ret(UNEXPECTED);
    }
    log::debug!("Shell document interface={kind} slot={slot}");
    match (kind, slot) {
        (COMMAND_KIND, 3) => query_forward(ctx, r, 32, &COMMAND, 3, 4),
        (COMMAND_KIND, 4) => exec_host_command(ctx, r),
        (8, 3) => query_forward(ctx, r, 24, &PROVIDER, slot as u32, 3),
        (9, 5) => navigate(ctx, r),
        (9, 3..=7) => query_forward(
            ctx,
            r,
            32,
            &HLINK,
            slot as u32,
            match slot {
                3 | 4 => 1,
                5 | 7 => 4,
                6 => 5,
                _ => unreachable!(),
            },
        ),
        (4, 3..=8) => {
            let count = match slot {
                4 => 3,
                5 | 7 => 1,
                _ => 0,
            };
            let mut args = Vec::new();
            for i in 1..=count {
                args.push(ctx.arg_u32(i)?);
            }
            forward(ctx, r, 24, slot as u32, &args)
        }
        (3, 3) => {
            if word(ctx, r + 56)? != 0 {
                return ret(UNEXPECTED);
            }
            let allocator = ctx.arg_u32(1)?;
            if com::method(ctx, allocator, 2)?.is_none() {
                return ret(POINTER);
            }
            set_reference(ctx, r, 72, allocator, true)
        }
        (7, _) => dispatch_host_ui(ctx, r, slot),
        (5, _) => dispatch_in_place(ctx, r, slot),
        (6, _) => dispatch_frame(ctx, r, slot),
        (0, _) => dispatch_folder(ctx, r, slot),
        (1, _) => dispatch_persist(ctx, r, slot),
        (2, _) => dispatch_view(ctx, r, slot),
        _ => ret(NOT_IMPLEMENTED),
    }
}

fn dispatch_host_ui(
    ctx: &mut CallCtx<'_>,
    r: u32,
    slot: usize,
) -> Result<DispatchOutcome, KernelError> {
    match slot {
        4 => {
            let p = ctx.arg_u32(1)?;
            if !com::access(ctx, p, 20, Prot::READ | Prot::WRITE)? || word(ctx, p)? < 20 {
                return ret(POINTER);
            }
            put(ctx, p + 4, 4)?;
            put(ctx, p + 8, 0)?;
            put(ctx, p + 12, 0)?;
            put(ctx, p + 16, 0)?;
            ret(0)
        }
        5 => {
            let active = ctx.arg_u32(2)?;
            set_reference(ctx, r, 92, active, false)
        }
        6 => set_reference(ctx, r, 92, 0, false),
        8 => {
            let enable = ctx.arg_u32(1)?;
            forward(ctx, r, 32, 9, &[enable])
        }
        3 | 12 => ret(1),
        13..=17 => {
            let out = ctx.arg_u32(match slot {
                13 | 15 => 1,
                14 | 17 => 2,
                16 => 3,
                _ => unreachable!(),
            })?;
            if !com::access(ctx, out, 4, Prot::WRITE)? {
                return ret(POINTER);
            }
            put(ctx, out, 0)?;
            ret(1)
        }
        _ => ret(NOT_IMPLEMENTED),
    }
}

fn dispatch_in_place(
    ctx: &mut CallCtx<'_>,
    r: u32,
    slot: usize,
) -> Result<DispatchOutcome, KernelError> {
    match slot {
        3 => {
            let out = ctx.arg_u32(1)?;
            forward(ctx, r, 32, 3, &[out])
        }
        8 => window_context(ctx, r),
        5 => {
            let hwnd = word(ctx, r + 104)?;
            ret(
                if crate::coredll::window_exists(ctx.kernel, hwnd) && word(ctx, r + 112)? == 0 {
                    0
                } else {
                    UNEXPECTED
                },
            )
        }
        6 | 7 | 10 | 11 => {
            let old = word(ctx, r + 116)?;
            let flags = match slot {
                6 => old | 2,
                7 => old | 1,
                10 => old & !1,
                11 => old & !3,
                _ => unreachable!(),
            };
            put(ctx, r + 116, flags)?;
            ret(0)
        }
        14 => {
            let rect = ctx.arg_u32(1)?;
            if !com::access(ctx, rect, 16, Prot::READ)? {
                return ret(POINTER);
            }
            let bytes = ctx.cpu.read_mem(rect, 16)?;
            ctx.cpu.write_mem(r + 40, &bytes)?;
            forward(ctx, r, 20, 6, &[r + 40])
        }
        4 | 9 => {
            let count = match slot {
                4 | 10 => 1,
                9 => 2,
                _ => 0,
            };
            let mut args = Vec::new();
            for i in 1..=count {
                args.push(ctx.arg_u32(i)?);
            }
            forward(ctx, r, 28, slot as u32, &args)
        }
        _ => ret(NOT_IMPLEMENTED),
    }
}

fn dispatch_frame(
    ctx: &mut CallCtx<'_>,
    r: u32,
    slot: usize,
) -> Result<DispatchOutcome, KernelError> {
    match slot {
        3 | 4 => {
            let arg = ctx.arg_u32(1)?;
            forward(ctx, r, 32, slot as u32, &[arg])
        }
        5 => {
            let out = ctx.arg_u32(1)?;
            if !com::access(ctx, out, 16, Prot::WRITE)? {
                return ret(POINTER);
            }
            let rect = ctx.cpu.read_mem(r + 40, 16)?;
            ctx.cpu.write_mem(out, &rect)?;
            ret(0)
        }
        6 | 7 => {
            let border = ctx.arg_u32(1)?;
            if border == 0 && slot == 7 {
                return ret(0);
            }
            if !com::access(ctx, border, 16, Prot::READ)? {
                return ret(POINTER);
            }
            ret(if ctx.cpu.read_mem(border, 16)?.iter().all(|v| *v == 0) {
                0
            } else {
                0x800401a1
            })
        }
        8 => {
            let obj = ctx.arg_u32(1)?;
            set_reference(ctx, r, 92, obj, false)
        }
        9..=14 => {
            let (target, count) = match slot {
                9 => (5, 2),
                10 => (6, 3),
                11 => (7, 1),
                12 => (8, 1),
                13 => (9, 1),
                14 => (10, 2),
                _ => unreachable!(),
            };
            let mut args = Vec::new();
            for i in 1..=count {
                args.push(ctx.arg_u32(i)?);
            }
            forward(ctx, r, 32, target, &args)
        }
        _ => ret(NOT_IMPLEMENTED),
    }
}

fn dispatch_folder(
    ctx: &mut CallCtx<'_>,
    r: u32,
    slot: usize,
) -> Result<DispatchOutcome, KernelError> {
    match slot {
        3 => parse_display_name(ctx, r),
        5 => {
            let (pidl, iid, out) = (ctx.arg_u32(1)?, ctx.arg_u32(3)?, ctx.arg_u32(4)?);
            if !com::access(ctx, iid, 16, Prot::READ)? || !com::access(ctx, out, 4, Prot::WRITE)? {
                return ret(POINTER);
            }
            put(ctx, out, 0)?;
            let Some(bytes) = url(ctx, pidl)? else {
                return ret(INVALID);
            };
            let iid = ctx.cpu.read_mem(iid, 16)?;
            let created = create(ctx, &iid, out)?;
            if created != DispatchOutcome::ReturnedR0(0) {
                return Ok(created);
            }
            let object = word(ctx, out)?;
            let leaf = word(ctx, object + 4)?;
            let p = alloc(ctx, bytes.len() as u32)?;
            if p == 0 {
                ctx.kernel.heap.free(leaf);
                put(ctx, out, 0)?;
                return ret(MEMORY);
            }
            if let Err(e) = ctx.cpu.write_mem(p, &bytes) {
                ctx.kernel.heap.free(p);
                ctx.kernel.heap.free(leaf);
                put(ctx, out, 0)?;
                return Err(e.into());
            }
            put(ctx, leaf + 8, p)?;
            put(ctx, leaf + 12, bytes.len() as u32)?;
            put(ctx, leaf + 84, 1)?;
            ret(0)
        }
        8 => {
            let (iid, out) = (ctx.arg_u32(2)?, ctx.arg_u32(3)?);
            if !com::access(ctx, out, 4, Prot::WRITE)? {
                return ret(POINTER);
            }
            put(ctx, out, 0)?;
            if !com::access(ctx, iid, 16, Prot::READ)? {
                return ret(POINTER);
            }
            if ctx.cpu.read_mem(iid, 16)? != VIEW {
                return ret(NO_INTERFACE);
            }
            if add(ctx, r)?.is_none() {
                return ret(UNEXPECTED);
            }
            put(ctx, out, r + HEADS[2])?;
            ret(0)
        }
        9 => {
            let out = ctx.arg_u32(3)?;
            if !com::access(ctx, out, 4, Prot::READ | Prot::WRITE)? {
                return ret(POINTER);
            }
            let flags = word(ctx, out)?;
            put(ctx, out, flags & 0x08000000)?;
            ret(0)
        }
        11 => {
            let out = ctx.arg_u32(3)?;
            if !com::access(ctx, out, 8, Prot::WRITE)? {
                return ret(POINTER);
            }
            let pidl = ctx.arg_u32(1)?;
            let bytes = if pidl != 0 {
                match url(ctx, pidl)? {
                    Some(bytes) => bytes,
                    None => return ret(INVALID),
                }
            } else {
                let (p, n) = (word(ctx, r + 8)?, word(ctx, r + 12)?);
                if p == 0 || n > 65536 {
                    return ret(UNEXPECTED);
                }
                ctx.cpu.read_mem(p, n)?
            };
            let n = bytes.len() as u32;
            let copy = alloc(ctx, n)?;
            if copy == 0 {
                return ret(MEMORY);
            }
            if let Err(e) = ctx.cpu.write_mem(copy, &bytes) {
                ctx.kernel.heap.free(copy);
                return Err(e.into());
            }
            put(ctx, out, 0)?;
            put(ctx, out + 4, copy)?;
            ret(0)
        }
        _ => ret(NOT_IMPLEMENTED),
    }
}

fn dispatch_persist(
    ctx: &mut CallCtx<'_>,
    r: u32,
    slot: usize,
) -> Result<DispatchOutcome, KernelError> {
    match slot {
        3 => {
            let out = ctx.arg_u32(1)?;
            if !com::access(ctx, out, 16, Prot::WRITE)? {
                return ret(POINTER);
            }
            ctx.cpu.write_mem(out, &CLASS)?;
            ret(0)
        }
        4 => {
            if word(ctx, r + 56)? != 0 || word(ctx, r + 16)? != 0 {
                return ret(UNEXPECTED);
            }
            let pidl = ctx.arg_u32(1)?;
            let Some(bytes) = url(ctx, pidl)? else {
                if com::access(ctx, pidl, 22, Prot::READ)?
                    && ctx.cpu.read_mem(pidl, 22)? == INTERNET_ROOT
                {
                    put(ctx, r + 84, 1)?;
                    return ret(0);
                }
                return ret(INVALID);
            };
            let p = alloc(ctx, bytes.len() as u32)?;
            if p == 0 {
                return ret(MEMORY);
            }
            if let Err(e) = ctx.cpu.write_mem(p, &bytes) {
                ctx.kernel.heap.free(p);
                return Err(e.into());
            }
            let old = word(ctx, r + 8)?;
            put(ctx, r + 8, p)?;
            put(ctx, r + 12, bytes.len() as u32)?;
            put(ctx, r + 84, 1)?;
            if old != 0 {
                ctx.kernel.heap.free(old);
            }
            ret(0)
        }
        _ => ret(NOT_IMPLEMENTED),
    }
}

fn dispatch_view(
    ctx: &mut CallCtx<'_>,
    r: u32,
    slot: usize,
) -> Result<DispatchOutcome, KernelError> {
    match slot {
        3 => {
            let out = ctx.arg_u32(1)?;
            if !com::access(ctx, out, 4, Prot::WRITE)? {
                return ret(POINTER);
            }
            let hwnd = word(ctx, r + 36)?;
            put(ctx, out, hwnd)?;
            ret(if hwnd == 0 { 0x80004005 } else { 0 })
        }
        5 => {
            if word(ctx, r + 116)? & 1 == 0 || word(ctx, r + 92)? == 0 {
                return ret(1);
            }
            let msg = ctx.arg_u32(1)?;
            forward(ctx, r, 92, 5, &[msg])
        }
        6 => {
            let enabled = ctx.arg_u32(1)?;
            forward(ctx, r, 32, 9, &[enabled])
        }
        7 => {
            let active = u32::from(ctx.arg_u32(1)? != 0);
            forward(ctx, r, 20, 10, &[active])
        }
        8 => query_call(ctx, r, 16, &COMMAND, 4, &[0, 22, 2, 0, 0], 0),
        9 => initialize(ctx, r),
        10 => cleanup(ctx, r, false),
        11 => {
            let out = ctx.arg_u32(1)?;
            if !com::access(ctx, out, 8, Prot::WRITE)? {
                return ret(POINTER);
            }
            let settings = ctx.cpu.read_mem(r + 60, 8)?;
            ctx.cpu.write_mem(out, &settings)?;
            ret(0)
        }
        15 => {
            let (iid, out) = (ctx.arg_u32(2)?, ctx.arg_u32(3)?);
            if !com::access(ctx, iid, 16, Prot::READ)? || !com::access(ctx, out, 4, Prot::WRITE)? {
                return ret(POINTER);
            }
            forward(ctx, r, 16, 0, &[iid, out])
        }
        _ => ret(NOT_IMPLEMENTED),
    }
}

fn navigate(ctx: &mut CallCtx<'_>, r: u32) -> Result<DispatchOutcome, KernelError> {
    let flags = ctx.arg_u32(1)?;
    let link = ctx.arg_u32(4)?;
    let binding = ctx.arg_u32(2)?;
    let browser = word(ctx, r + 32)?;
    if link == 0 || browser == 0 {
        return ret(POINTER);
    }
    let Some((f, t)) = com::begin(ctx, NAVIGATION_BYTES)? else {
        return ret(MEMORY);
    };
    f.set(ctx, 0, r)?;
    f.set(ctx, 1, t)?;
    f.set(ctx, 8, flags)?;
    if add(ctx, r)?.is_none() {
        return com::finish(ctx, f, UNEXPECTED);
    }
    f.set(ctx, 5, 1)?;
    put(ctx, t, link)?;
    put(ctx, t + 4, browser)?;
    put(ctx, t + 20, binding)?;
    call(ctx, &f, 87, browser, 1, &[])
}
fn navigate_target(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    t: u32,
    r: u32,
    code: u32,
) -> Result<DispatchOutcome, KernelError> {
    let target = word(ctx, t + 8)?;
    let location = word(ctx, t + 12)?;
    let parsed = (|| -> Result<Option<(String, Option<String>)>, KernelError> {
        if code & 0x80000000 != 0 {
            return Ok(None);
        }
        let base = word(ctx, r + 8)?;
        let Some(text) =
            crate::guest_memory::text(ctx, if target == 0 { base } else { target }, 32700)?
        else {
            return Ok(None);
        };
        let fragment = if location != 0 {
            let Some(fragment) = crate::guest_memory::text(ctx, location, 32700)? else {
                return Ok(None);
            };
            (!fragment.is_empty()).then_some(fragment)
        } else {
            None
        };
        Ok(Some((text, fragment)))
    })();
    // IHlink transfers both task-allocated strings to its caller. Release them
    // before navigation re-enters the browser and can destroy the current view.
    for p in [target, location] {
        if p != 0 && p != t + 128 && !ctx.kernel.owns_system_block(p) {
            crate::coredll::do_free(ctx, p);
        }
    }
    let Some((text, fragment)) = parsed? else {
        return finish(
            ctx,
            f,
            if code & 0x80000000 != 0 {
                code
            } else {
                INVALID
            },
        );
    };
    if let Some(fragment) = fragment {
        // IHlink supplies the target moniker and its in-document location
        // separately. Preserve both; only the target document interprets the
        // location, which need not be a URI fragment or query component.
        let bytes: Vec<_> = fragment
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        ctx.cpu.write_mem(t + NAVIGATION_LOCATION, &bytes)?;
        f.set(ctx, 9, 1)?;
    }
    navigate_url(ctx, f, t, &text)
}
/// A scheme ends at the first colon and must precede all path/query delimiters.
pub(crate) fn url_scheme(text: &str) -> Option<&str> {
    let (scheme, _) = text.split_once(':')?;
    if scheme.len() > 128
        || !scheme.as_bytes().first()?.is_ascii_alphabetic()
        || !scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    {
        return None;
    }
    Some(scheme)
}
fn navigate_url(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    t: u32,
    text: &str,
) -> Result<DispatchOutcome, KernelError> {
    let Some(pidl) = url_pidl(text) else {
        return finish(ctx, f, INVALID);
    };
    ctx.cpu.write_mem(t + 64, &pidl)?;
    let browser = word(ctx, t + 4)?;
    let flags = if f.get(ctx, 8)? & 2 != 0 { 2 } else { 1 };
    call(ctx, &f, 92, browser, 11, &[t + 64, flags])
}

/// The Internet namespace's bounded, absolute PIDL representation. Both shell
/// hyperlink and WebBrowser URI navigation use this representation, preserving
/// the registered protocol's document provider rather than a filesystem view.
pub(crate) fn url_pidl(text: &str) -> Option<Vec<u8>> {
    let bytes: Vec<_> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    let scheme = url_scheme(text)?;
    let size = bytes
        .len()
        .checked_add(7 + scheme.len())
        .filter(|&n| n <= u16::MAX as usize)?;
    let mut pidl = vec![0u8; 20 + size + 2];
    pidl[..20].copy_from_slice(&INTERNET_ROOT[..20]);
    pidl[20..22].copy_from_slice(&(size as u16).to_le_bytes());
    pidl[22..24].copy_from_slice(&[0x61, 3]);
    pidl[24..26].copy_from_slice(&(bytes.len() as u16).to_le_bytes());
    pidl[26..26 + bytes.len()].copy_from_slice(&bytes);
    pidl[26 + bytes.len()..26 + bytes.len() + scheme.len()].copy_from_slice(scheme.as_bytes());
    Some(pidl)
}

fn exec_host_command(ctx: &mut CallCtx<'_>, r: u32) -> Result<DispatchOutcome, KernelError> {
    let group = ctx.arg_u32(1)?;
    let command = ctx.arg_u32(2)?;
    if command == IDM_PARSECOMPLETE && group != 0 {
        if !com::access(ctx, group, 16, Prot::READ)? {
            return ret(POINTER);
        }
        if ctx.cpu.read_mem(group, 16)? == CGID_MSHTML {
            // The first paint can precede asynchronous parsing. Invalidate the
            // hosted view at parse completion and let USER deliver WM_PAINT.
            if word(ctx, r + 112)? == 0 {
                let hwnd = word(ctx, r + 36)?;
                crate::coredll::queue_window_paint(ctx.kernel, hwnd);
            }
            return ret(0);
        }
    }
    let input = ctx.arg_u32(4)?;
    let completion_phase =
        if group == 0 && command == OLECMDID_SETDOWNLOADSTATE && download_finished(ctx, input)? {
            DOWNLOAD_COMMAND_RETURN
        } else {
            0
        };
    let args = [group, command, ctx.arg_u32(3)?, input, ctx.arg_u32(5)?];
    query_call(ctx, r, 32, &COMMAND, 4, &args, completion_phase)
}

fn download_finished(ctx: &mut CallCtx<'_>, input: u32) -> Result<bool, KernelError> {
    if !com::access(ctx, input, 12, Prot::READ)? {
        return Ok(false);
    }
    let kind = word(ctx, input)? as u16;
    let value = word(ctx, input + 8)?;
    Ok(match kind {
        3 => value == 0,         // VT_I4, used by the CE browser.
        11 => value as u16 == 0, // VT_BOOL
        _ => false,
    })
}

fn same_live_document(ctx: &mut CallCtx<'_>, r: u32, document: u32) -> Result<bool, KernelError> {
    Ok(document != 0 && word(ctx, r + 112)? == 0 && word(ctx, r + 16)? == document)
}

fn query_forward(
    ctx: &mut CallCtx<'_>,
    r: u32,
    offset: u32,
    iid: &[u8; 16],
    slot: u32,
    count: u8,
) -> Result<DispatchOutcome, KernelError> {
    let mut args = Vec::new();
    for i in 1..=count {
        args.push(ctx.arg_u32(i)?);
    }
    query_call(ctx, r, offset, iid, slot, &args, 0)
}
fn query_call(
    ctx: &mut CallCtx<'_>,
    r: u32,
    offset: u32,
    iid: &[u8; 16],
    slot: u32,
    args: &[u32],
    completion_phase: u32,
) -> Result<DispatchOutcome, KernelError> {
    let source = word(ctx, r + offset)?;
    if source == 0 {
        return ret(UNEXPECTED);
    }
    let count = args.len() as u32;
    let Some((f, t)) = com::begin(ctx, 96)? else {
        return ret(MEMORY);
    };
    f.set(ctx, 0, r)?;
    f.set(ctx, 1, t)?;
    f.set(ctx, 8, slot)?;
    f.set(ctx, 9, u32::from(count))?;
    f.set(ctx, 18, completion_phase)?;
    if completion_phase == DOWNLOAD_COMMAND_RETURN {
        let document = word(ctx, r + 16)?;
        f.set(ctx, 19, document)?;
    }
    if add(ctx, r)?.is_none() {
        return com::finish(ctx, f, UNEXPECTED);
    }
    f.set(ctx, 5, 1)?;
    put(ctx, t, source)?;
    ctx.cpu.write_mem(t + 16, iid)?;
    for (i, &v) in args.iter().enumerate() {
        put(ctx, t + 32 + i as u32 * 4, v)?;
    }
    call(ctx, &f, 84, source, 1, &[])
}

fn set_reference(
    ctx: &mut CallCtx<'_>,
    r: u32,
    offset: u32,
    value: u32,
    exclusive: bool,
) -> Result<DispatchOutcome, KernelError> {
    if word(ctx, r + 112)? != 0 {
        if offset == 92 && value == 0 {
            put(ctx, r + 92, 0)?;
            return ret(0);
        }
        return ret(0x800401fd);
    }
    let Some((f, t)) = com::begin(ctx, 32)? else {
        return ret(MEMORY);
    };
    f.set(ctx, 0, r)?;
    f.set(ctx, 1, t)?;
    f.set(ctx, 12, offset)?;
    if add(ctx, r)?.is_none() {
        return com::finish(ctx, f, UNEXPECTED);
    }
    f.set(ctx, 5, 1)?;
    if exclusive {
        f.set(ctx, 6, 1)?;
        put(ctx, r + 56, 1)?;
    }
    put(ctx, t, value)?;
    if value == 0 {
        return replace_reference(ctx, f);
    }
    call(ctx, &f, 75, value, 1, &[])
}
fn replace_reference(ctx: &mut CallCtx<'_>, f: Frame) -> Result<DispatchOutcome, KernelError> {
    let r = f.get(ctx, 0)?;
    let t = f.get(ctx, 1)?;
    let offset = f.get(ctx, 12)?;
    let value = word(ctx, t)?;
    if value != 0 {
        com::own(ctx, &f, value)?;
    }
    let old = word(ctx, r + offset)?;
    if old != 0 {
        com::own(ctx, &f, old)?;
    }
    put(ctx, r + offset, value)?;
    if value != 0 {
        com::scope(ctx, &f)?.references.remove(0);
    }
    finish(ctx, f, 0)
}
fn window_context(ctx: &mut CallCtx<'_>, r: u32) -> Result<DispatchOutcome, KernelError> {
    if word(ctx, r + 112)? != 0 {
        return ret(0x800401fd);
    }
    let args = (1..=5)
        .map(|i| ctx.arg_u32(i))
        .collect::<Result<Vec<_>, _>>()?;
    for (p, n) in args.iter().zip([4, 4, 16, 16, 20]) {
        if !com::access(ctx, *p, n, Prot::READ | Prot::WRITE)? {
            return ret(POINTER);
        }
    }
    let info = ctx.cpu.read_mem(args[4], 20)?;
    let site = word(ctx, r + 28)?;
    if site == 0 {
        return ret(UNEXPECTED);
    }
    let Some((f, t)) = com::begin(ctx, 128)? else {
        return ret(MEMORY);
    };
    f.set(ctx, 0, r)?;
    f.set(ctx, 1, t)?;
    for (i, p) in args.into_iter().enumerate() {
        f.set(ctx, 8 + i as u32, p)?;
    }
    if add(ctx, r)?.is_none() {
        return com::finish(ctx, f, UNEXPECTED);
    }
    f.set(ctx, 5, 1)?;
    ctx.cpu.write_mem(t + 40, &info)?;
    call(ctx, &f, 77, site, 8, &[t, t + 4, t + 8, t + 24, t + 40])
}
fn context_return(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    code: u32,
) -> Result<DispatchOutcome, KernelError> {
    if code & 0x80000000 != 0 {
        return finish(ctx, f, code);
    }
    let t = f.get(ctx, 1)?;
    let frame = word(ctx, t)?;
    let doc = word(ctx, t + 4)?;
    if frame != 0 {
        com::own(ctx, &f, frame)?;
    }
    if doc != 0 {
        com::own(ctx, &f, doc)?;
    }
    if frame != 0 {
        return com::release_one(ctx, &f, 0, 79);
    }
    publish_context(ctx, f)
}
fn publish_context(ctx: &mut CallCtx<'_>, f: Frame) -> Result<DispatchOutcome, KernelError> {
    let t = f.get(ctx, 1)?;
    let r = f.get(ctx, 0)?;
    for (i, n) in [4, 4, 16, 16, 20].into_iter().enumerate() {
        let p = f.get(ctx, 8 + i as u32)?;
        if !com::access(ctx, p, n, Prot::WRITE)? {
            return finish(ctx, f, POINTER);
        }
    }
    let rect = ctx.cpu.read_mem(r + 40, 16)?;
    let mut info = ctx.cpu.read_mem(t + 40, 20)?;
    info[8..12].copy_from_slice(&word(ctx, r + 104)?.to_le_bytes());
    let doc = word(ctx, t + 4)?;
    if add(ctx, r)?.is_none() {
        return finish(ctx, f, UNEXPECTED);
    }
    let out = f.get(ctx, 8)?;
    put(ctx, out, r + HEADS[6])?;
    let out = f.get(ctx, 9)?;
    put(ctx, out, doc)?;
    for i in [10, 11] {
        let out = f.get(ctx, i)?;
        ctx.cpu.write_mem(out, &rect)?;
    }
    let out = f.get(ctx, 12)?;
    ctx.cpu.write_mem(out, &info)?;
    com::scope(ctx, &f)?.references.clear();
    finish(ctx, f, 0)
}
fn parse_display_name(ctx: &mut CallCtx<'_>, r: u32) -> Result<DispatchOutcome, KernelError> {
    let text = ctx.arg_u32(3)?;
    let (eaten, out, attrs) = (ctx.arg_u32(4)?, ctx.arg_u32(5)?, ctx.arg_u32(6)?);
    if !com::access(ctx, out, 4, Prot::WRITE)?
        || eaten != 0 && !com::access(ctx, eaten, 4, Prot::WRITE)?
        || attrs != 0 && !com::access(ctx, attrs, 4, Prot::READ | Prot::WRITE)?
    {
        return ret(POINTER);
    }
    put(ctx, out, 0)?;
    let Some(text) = crate::guest_memory::text(ctx, text, 32700)? else {
        return ret(POINTER);
    };
    if url_scheme(&text).is_none() {
        return ret(INVALID);
    }
    let bytes: Vec<_> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    let allocator = word(ctx, r + 72)?;
    if allocator == 0 {
        return ret(UNEXPECTED);
    }
    let Some((f, t)) = com::begin(ctx, 128 + bytes.len() as u32)? else {
        return ret(MEMORY);
    };
    f.set(ctx, 0, r)?;
    f.set(ctx, 1, t)?;
    f.set(ctx, 8, out)?;
    f.set(ctx, 9, eaten)?;
    f.set(ctx, 10, attrs)?;
    f.set(ctx, 11, bytes.len() as u32)?;
    if add(ctx, r)?.is_none() {
        return com::finish(ctx, f, UNEXPECTED);
    }
    f.set(ctx, 5, 1)?;
    ctx.cpu.write_mem(t + 128, &bytes)?;
    call(ctx, &f, 76, allocator, 3, &[bytes.len() as u32])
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
        .ok_or_else(|| KernelError::Dispatch("Document server interface was invalidated".into()))?;
    let mut all = vec![object];
    all.extend_from_slice(args);
    f.call_args(ctx, phase, target, &all)
}
fn finish(ctx: &mut CallCtx<'_>, f: Frame, code: u32) -> Result<DispatchOutcome, KernelError> {
    f.set(ctx, 3, code)?;
    let failed_doc = f.get(ctx, 7)?;
    if code & 0x80000000 != 0 && failed_doc != 0 {
        f.set(ctx, 7, 0)?;
        f.set(ctx, 13, failed_doc)?;
        let r = f.get(ctx, 0)?;
        let view = word(ctx, r + 20)?;
        if view != 0 {
            f.set(ctx, 17, view)?;
            return call(ctx, &f, 94, view, 10, &[0]);
        }
        return call(ctx, &f, 81, failed_doc, 6, &[1]);
    }
    // Initialization publishes borrowed interfaces for reentrant site calls.
    // Their leases stay in the shared frame until successful publication.
    if f.get(ctx, 14)? != 0 && code & 0x80000000 != 0 {
        let r = f.get(ctx, 0)?;
        for offset in [16, 20, 24, 28, 32, 36] {
            put(ctx, r + offset, 0)?;
        }
    }
    if f.get(ctx, 15)? != 0 {
        let r = f.get(ctx, 0)?;
        for offset in REFERENCES {
            put(ctx, r + offset, 0)?;
        }
        put(ctx, r + 36, 0)?;
    }
    if !com::scope(ctx, &f)?.references.is_empty() {
        return com::release_one(ctx, &f, 0, 90);
    }
    let r = f.get(ctx, 0)?;
    if f.get(ctx, 5)? != 0 {
        f.set(ctx, 5, 0)?;
        let refs = word(ctx, r + 4)?.saturating_sub(1);
        put(ctx, r + 4, refs)?;
        if refs == 0 {
            f.set(ctx, 4, 1)?;
            f.set(ctx, 15, 1)?;
            put(ctx, r + 112, 1)?;
            return teardown(ctx, f, r);
        }
    }
    let destroy = f.get(ctx, 4)? != 0;
    if f.get(ctx, 6)? != 0 || destroy {
        put(ctx, r + 56, 0)?;
        put(ctx, r + 112, 0)?;
    }
    if destroy {
        let p = word(ctx, r + 8)?;
        if p != 0 {
            ctx.kernel.heap.free(p);
        }
        ctx.kernel.heap.free(r);
    }
    com::finish(ctx, f, code)
}
fn take_references(ctx: &mut CallCtx<'_>, f: &Frame, r: u32) -> Result<Option<u32>, KernelError> {
    let doc = word(ctx, r + 16)?;
    for offset in REFERENCES {
        let p = word(ctx, r + offset)?;
        if p != 0 {
            com::own(ctx, f, p)?;
        }
    }
    Ok((doc != 0).then_some(doc))
}
fn teardown(ctx: &mut CallCtx<'_>, f: Frame, r: u32) -> Result<DispatchOutcome, KernelError> {
    let doc = take_references(ctx, &f, r)?;
    f.set(ctx, 13, doc.unwrap_or(0))?;
    let view = word(ctx, r + 20)?;
    f.set(ctx, 17, view)?;
    if view != 0 {
        return call(ctx, &f, 94, view, 10, &[0]);
    }
    if let Some(doc) = doc {
        return call(ctx, &f, 80, doc, 6, &[1]);
    }
    let code = f.get(ctx, 3)?;
    finish(ctx, f, code)
}

fn cleanup(ctx: &mut CallCtx<'_>, r: u32, destroy: bool) -> Result<DispatchOutcome, KernelError> {
    if word(ctx, r + 56)? != 0 {
        return ret(UNEXPECTED);
    }
    let Some((f, _)) = com::begin(ctx, 256)? else {
        return ret(MEMORY);
    };
    f.set(ctx, 0, r)?;
    f.set(ctx, 4, u32::from(destroy))?;
    f.set(ctx, 15, 1)?;
    put(ctx, r + 112, 1)?;
    f.set(ctx, 6, 1)?;
    put(ctx, r + 56, 1)?;
    if !destroy {
        if add(ctx, r)?.is_none() {
            return com::finish(ctx, f, UNEXPECTED);
        }
        f.set(ctx, 5, 1)?;
    }
    teardown(ctx, f, r)
}
fn forward(
    ctx: &mut CallCtx<'_>,
    r: u32,
    offset: u32,
    slot: u32,
    args: &[u32],
) -> Result<DispatchOutcome, KernelError> {
    let object = word(ctx, r + offset)?;
    if object == 0 {
        return ret(UNEXPECTED);
    }
    let Some((f, temp)) = com::begin(ctx, 32)? else {
        return ret(MEMORY);
    };
    f.set(ctx, 0, r)?;
    if add(ctx, r)?.is_none() {
        return com::finish(ctx, f, UNEXPECTED);
    }
    f.set(ctx, 5, 1)?;
    if slot == 0 {
        f.set(ctx, 8, args[1])?;
        f.set(ctx, 1, temp)?;
        return call(ctx, &f, 71, object, slot, &[args[0], temp]);
    }
    call(ctx, &f, 70, object, slot, args)
}
fn initialize(ctx: &mut CallCtx<'_>, r: u32) -> Result<DispatchOutcome, KernelError> {
    if word(ctx, r + 56)? != 0 || word(ctx, r + 16)? != 0 || word(ctx, r + 8)? == 0 {
        return ret(UNEXPECTED);
    }
    let (settings, browser, rect, out) = (
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
        ctx.arg_u32(4)?,
        ctx.arg_u32(5)?,
    );
    if !com::access(ctx, rect, 16, Prot::READ)?
        || !com::access(ctx, out, 4, Prot::WRITE)?
        || !com::access(ctx, settings, 8, Prot::READ)?
    {
        return ret(POINTER);
    }
    put(ctx, out, 0)?;
    let Some((f, temp)) = com::begin(ctx, 256)? else {
        return ret(MEMORY);
    };
    f.set(ctx, 0, r)?;
    f.set(ctx, 1, temp)?;
    f.set(ctx, 2, out)?;
    f.set(ctx, 14, 1)?;
    if add(ctx, r)?.is_none() {
        return com::finish(ctx, f, UNEXPECTED);
    }
    f.set(ctx, 5, 1)?;
    f.set(ctx, 6, 1)?;
    put(ctx, r + 56, 1)?;
    let rect = ctx.cpu.read_mem(rect, 16)?;
    let settings = ctx.cpu.read_mem(settings, 8)?;
    ctx.cpu.write_mem(r + 40, &rect)?;
    ctx.cpu.write_mem(r + 60, &settings)?;
    put(ctx, temp, browser)?;
    call(ctx, &f, 1, browser, 1, &[])
}
fn resume(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let f = com::enter(ctx)?;
    let phase = f.phase(ctx)?;
    let code = ctx.cpu.read_reg(ArmReg::R0)?;
    let r = f.get(ctx, 0)?;
    let t = f.get(ctx, 1)?;
    log::debug!("Shell document continuation phase={phase} result={code:#010x}");
    match phase {
        99 => resume_active_view(ctx, f, code, t),
        100 => resume_hyperlink(ctx, f, code, t),
        101 | 86 | 70 => finish(ctx, f, code),
        94..=96 => resume_close_view(ctx, f, phase, code),
        87 => {
            let browser = word(ctx, t + 4)?;
            com::own(ctx, &f, browser)?;
            let link = word(ctx, t)?;
            call(ctx, &f, 88, link, 1, &[])
        }
        88 => {
            let link = word(ctx, t)?;
            com::own(ctx, &f, link)?;
            call(ctx, &f, 91, link, 6, &[1, t + 16, t + 12])
        }
        91 => resume_location(ctx, f, code, t),
        93 => navigate_target(ctx, f, t, r, code),
        92 => {
            log::debug!("Shell document BrowseObject result={code:#x}");
            if code & 0x80000000 != 0 || f.get(ctx, 9)? == 0 {
                return finish(ctx, f, code);
            }
            let browser = word(ctx, t + 4)?;
            put(ctx, t + 16, 0)?;
            call(ctx, &f, 99, browser, 15, &[t + 16])
        }
        84 => {
            let source = word(ctx, t)?;
            com::own(ctx, &f, source)?;
            call(ctx, &f, 85, source, 0, &[t + 16, t + 4])
        }
        85 => resume_query(ctx, f, code, t),
        DOWNLOAD_COMMAND_RETURN => resume_download_command(ctx, f, code, r, t),
        DOWNLOAD_BROWSER_SERVICE_RETURN => resume_download_service(ctx, f, code, r, t),
        DOWNLOAD_NAVIGATE_STATE_RETURN | 90 | 82 | 78 => {
            let result = f.get(ctx, 3)?;
            finish(ctx, f, result)
        }
        80 | 81 => {
            let doc = f.get(ctx, 13)?;
            call(ctx, &f, 82, doc, 3, &[0])
        }
        75 => replace_reference(ctx, f),
        76 => resume_allocation(ctx, f, code, r, t),
        77 => context_return(ctx, f, code),
        79 => publish_context(ctx, f),
        71 => resume_binding(ctx, f, code, t),
        _ if code & 0x80000000 != 0 => finish(ctx, f, code),
        _ => resume_initialization(ctx, f, phase, code, r, t),
    }
}

fn resume_active_view(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    code: u32,
    t: u32,
) -> Result<DispatchOutcome, KernelError> {
    log::debug!("Shell document active view result={code:#x}");
    let view = word(ctx, t + 16)?;
    if view != 0 {
        com::own(ctx, &f, view)?;
    }
    if code & 0x80000000 != 0 {
        return finish(ctx, f, code);
    }
    if view == 0 {
        return finish(ctx, f, POINTER);
    }
    ctx.cpu.write_mem(t + 64, &HLINK_TARGET)?;
    put(ctx, t + 24, 0)?;
    return call(ctx, &f, 100, view, 15, &[0, t + 64, t + 24]);
}

fn resume_hyperlink(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    code: u32,
    t: u32,
) -> Result<DispatchOutcome, KernelError> {
    log::debug!("Shell document hyperlink target result={code:#x}");
    let target = word(ctx, t + 24)?;
    if target != 0 {
        com::own(ctx, &f, target)?;
    }
    if code & 0x80000000 != 0 {
        return finish(ctx, f, code);
    }
    if target == 0 {
        return finish(ctx, f, POINTER);
    }
    let flags = f.get(ctx, 8)?;
    return call(ctx, &f, 101, target, 5, &[flags, t + NAVIGATION_LOCATION]);
}

fn resume_close_view(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    phase: u32,
    code: u32,
) -> Result<DispatchOutcome, KernelError> {
    if code & 0x80000000 != 0 && f.get(ctx, 3)? & 0x80000000 == 0 {
        f.set(ctx, 3, code)?;
    }
    let view = f.get(ctx, 17)?;
    if phase == 94 {
        return call(ctx, &f, 95, view, 9, &[0]);
    }
    if phase == 95 {
        return call(ctx, &f, 96, view, 3, &[0]);
    }
    let doc = f.get(ctx, 13)?;
    if doc != 0 {
        return call(ctx, &f, 80, doc, 6, &[1]);
    }
    let result = f.get(ctx, 3)?;
    return finish(ctx, f, result);
}

fn resume_location(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    code: u32,
    t: u32,
) -> Result<DispatchOutcome, KernelError> {
    let location = word(ctx, t + 12)?;
    let text = if location == 0 {
        Ok(Some(String::new()))
    } else {
        crate::guest_memory::text(ctx, location, 32700)
    };
    if location != 0 && !ctx.kernel.owns_system_block(location) {
        crate::coredll::do_free(ctx, location);
    }
    put(ctx, t + 12, 0)?;
    if code & 0x80000000 != 0 {
        return finish(ctx, f, code);
    }
    let Some(text) = text? else {
        return finish(ctx, f, POINTER);
    };
    let bytes: Vec<_> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    ctx.cpu.write_mem(t + 128, &bytes)?;
    put(ctx, t + 12, t + 128)?;
    let moniker = word(ctx, t + 16)?;
    com::own(ctx, &f, moniker)?;
    let binding = word(ctx, t + 20)?;
    return call(ctx, &f, 93, moniker, 20, &[binding, 0, t + 8]);
}

fn resume_query(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    code: u32,
    t: u32,
) -> Result<DispatchOutcome, KernelError> {
    if code & 0x80000000 != 0 {
        return finish(ctx, f, code);
    }
    let object = word(ctx, t + 4)?;
    com::own(ctx, &f, object)?;
    let slot = f.get(ctx, 8)?;
    let count = f.get(ctx, 9)?;
    let mut args = Vec::new();
    for i in 0..count {
        args.push(word(ctx, t + 32 + i * 4)?);
    }
    let completion_phase = f.get(ctx, 18)?;
    return call(
        ctx,
        &f,
        if completion_phase == 0 {
            86
        } else {
            completion_phase
        },
        object,
        slot,
        &args,
    );
}

fn resume_download_command(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    code: u32,
    r: u32,
    t: u32,
) -> Result<DispatchOutcome, KernelError> {
    let document = f.get(ctx, 19)?;
    if code & 0x80000000 != 0 || !same_live_document(ctx, r, document)? {
        return finish(ctx, f, code);
    }
    let browser = word(ctx, r + 32)?;
    let Some(target) = com::method(ctx, browser, 0)? else {
        return finish(ctx, f, code);
    };
    // The shell tracks downloads and navigation separately. The document
    // site bridges the hosted document's completion to its browser.
    f.set(ctx, 3, code)?;
    ctx.cpu.write_mem(t + 16, &BROWSER_SERVICE)?;
    put(ctx, t + 8, 0)?;
    return f.call_args(
        ctx,
        DOWNLOAD_BROWSER_SERVICE_RETURN,
        target,
        &[browser, t + 16, t + 8],
    );
}

fn resume_download_service(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    code: u32,
    r: u32,
    t: u32,
) -> Result<DispatchOutcome, KernelError> {
    let result = f.get(ctx, 3)?;
    if code & 0x80000000 != 0 {
        return finish(ctx, f, result);
    }
    let service = word(ctx, t + 8)?;
    if service == 0 {
        return finish(ctx, f, result);
    }
    com::own(ctx, &f, service)?;
    let document = f.get(ctx, 19)?;
    if !same_live_document(ctx, r, document)? {
        return finish(ctx, f, result);
    }
    let Some(target) = com::method(ctx, service, SET_NAVIGATE_STATE)? else {
        return finish(ctx, f, result);
    };
    return f.call_args(
        ctx,
        DOWNLOAD_NAVIGATE_STATE_RETURN,
        target,
        &[service, BNS_NORMAL],
    );
}

fn resume_allocation(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    code: u32,
    r: u32,
    t: u32,
) -> Result<DispatchOutcome, KernelError> {
    if code == 0 {
        return finish(ctx, f, MEMORY);
    }
    let n = f.get(ctx, 11)?;
    let out = f.get(ctx, 8)?;
    let eaten = f.get(ctx, 9)?;
    let attrs = f.get(ctx, 10)?;
    let good = com::access(ctx, code, n + 6, Prot::READ | Prot::WRITE)?
        && com::access(ctx, out, 4, Prot::WRITE)?
        && (eaten == 0 || com::access(ctx, eaten, 4, Prot::WRITE)?)
        && (attrs == 0 || com::access(ctx, attrs, 4, Prot::READ | Prot::WRITE)?);
    if !good {
        f.set(ctx, 3, POINTER)?;
        let allocator = word(ctx, r + 72)?;
        return call(ctx, &f, 78, allocator, 5, &[code]);
    }
    let bytes = ctx.cpu.read_mem(t + 128, n)?;
    ctx.cpu.write_mem(code + 6, &bytes)?;
    if eaten != 0 {
        put(ctx, eaten, n / 2 - 1)?;
    }
    if attrs != 0 {
        let mask = word(ctx, attrs)?;
        put(ctx, attrs, mask & 0x08000000)?;
    }
    put(ctx, out, code)?;
    return finish(ctx, f, 0);
}

fn resume_binding(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    code: u32,
    t: u32,
) -> Result<DispatchOutcome, KernelError> {
    if code & 0x80000000 != 0 {
        return finish(ctx, f, code);
    }
    let value = word(ctx, t)?;
    com::own(ctx, &f, value)?;
    let out = f.get(ctx, 8)?;
    if !com::access(ctx, out, 4, Prot::WRITE)? {
        return finish(ctx, f, POINTER);
    }
    put(ctx, out, value)?;
    com::scope(ctx, &f)?.references.clear();
    return finish(ctx, f, 0);
}

fn resume_initialization(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    phase: u32,
    code: u32,
    r: u32,
    t: u32,
) -> Result<DispatchOutcome, KernelError> {
    match phase {
        1 => {
            let b = word(ctx, t)?;
            com::own(ctx, &f, b)?;
            put(ctx, r + 32, b)?;
            return call(ctx, &f, 20, b, 3, &[t + 64]);
        }
        20 => {
            let hwnd = word(ctx, t + 64)?;
            put(ctx, r + 104, hwnd)?;
            let b = word(ctx, t)?;
            ctx.cpu.write_mem(t + 128, &BROWSER_SERVICE)?;
            call(ctx, &f, 2, b, 0, &[t + 128, t + 4])
        }
        2 => {
            let p = word(ctx, t + 4)?;
            com::own(ctx, &f, p)?;
            call(ctx, &f, 3, p, 3, &[t + 12])
        }
        3 => {
            let p = word(ctx, t + 12)?;
            com::own(ctx, &f, p)?;
            put(ctx, r + 28, p)?;
            ctx.cpu.write_mem(t + 128, &CLIENT)?;
            call(ctx, &f, 4, p, 0, &[t + 128, t + 8])
        }
        4 => {
            let p = word(ctx, t + 8)?;
            com::own(ctx, &f, p)?;
            put(ctx, r + 24, p)?;
            ctx.cpu.write_mem(t + 128, &HTML)?;
            ctx.cpu.write_mem(t + 144, &OLE)?;
            let target =
                ctx.kernel.dynamic_exports[&pocket_kernel::OLE32_MODULE_HANDLE]["CoCreateInstance"];
            f.call_args(ctx, 5, target, &[t + 128, 0, 1, t + 144, t + 16])
        }
        5 => {
            let p = word(ctx, t + 16)?;
            com::own(ctx, &f, p)?;
            f.set(ctx, 7, p)?;
            put(ctx, r + 16, p)?;
            let site = r + HEADS[4];
            call(ctx, &f, 6, p, 3, &[site])
        }
        6 => {
            ctx.cpu.write_mem(t + 128, &DOCUMENT)?;
            let p = word(ctx, t + 16)?;
            call(ctx, &f, 7, p, 0, &[t + 128, t + 20])
        }
        7 => {
            let p = word(ctx, t + 20)?;
            com::own(ctx, &f, p)?;
            let site = r + HEADS[5];
            call(ctx, &f, 8, p, 3, &[site, 0, 0, t + 24])
        }
        8 => {
            let p = word(ctx, t + 24)?;
            com::own(ctx, &f, p)?;
            put(ctx, r + 20, p)?;
            call(ctx, &f, 9, p, 6, &[r + 40])
        }
        9 => {
            let p = word(ctx, t + 24)?;
            call(ctx, &f, 10, p, 9, &[1])
        }
        10 => {
            let p = word(ctx, t + 24)?;
            call(ctx, &f, 11, p, 10, &[1])
        }
        11 => {
            ctx.cpu.write_mem(t + 128, &WINDOW)?;
            let p = word(ctx, t + 24)?;
            call(ctx, &f, 12, p, 0, &[t + 128, t + 28])
        }
        12 => {
            let p = word(ctx, t + 28)?;
            com::own(ctx, &f, p)?;
            call(ctx, &f, 13, p, 3, &[t + 32])
        }
        13 => {
            let hwnd = word(ctx, t + 32)?;
            // Loading may call the client site before returning.
            put(ctx, r + 36, hwnd)?;
            // Module pins use the same process-owned native COM server table.
            if let Some(&base) = ctx.kernel.com.native.servers.get("urlmon.dll") {
                put(ctx, t + 36, base)?;
                return bind_url(ctx, f, t, r);
            }
            if ctx.kernel.com.native.servers.len() >= 4096 {
                return finish(ctx, f, MEMORY);
            }
            ctx.cpu.write_mem(
                t + 128,
                &"urlmon.dll"
                    .encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )?;
            f.call_service(ctx, 14, "LoadLibraryW", &[t + 128])
        }
        14 => {
            if code == 0 {
                return finish(ctx, f, 0x8007007e);
            }
            // Loading may reenter the broker. Balance a redundant load or an
            // exhausted process table before ending this continuation.
            if let Some(&base) = ctx.kernel.com.native.servers.get("urlmon.dll") {
                put(ctx, t + 36, base)?;
                return f.call_service(ctx, 97, "FreeLibrary", &[code]);
            }
            if ctx.kernel.com.native.servers.len() >= 4096 {
                return f.call_service(ctx, 98, "FreeLibrary", &[code]);
            }
            ctx.kernel
                .com
                .native
                .servers
                .insert("urlmon.dll".into(), code);
            put(ctx, t + 36, code)?;
            bind_url(ctx, f, t, r)
        }
        97 => bind_url(ctx, f, t, r),
        98 => finish(ctx, f, MEMORY),
        15 => {
            let p = word(ctx, t + 40)?;
            com::own(ctx, &f, p)?;
            let target =
                ctx.kernel.dynamic_exports[&pocket_kernel::OLE32_MODULE_HANDLE]["CreateBindCtx"];
            f.call_args(ctx, 16, target, &[0, t + 44])
        }
        16 => {
            let p = word(ctx, t + 44)?;
            com::own(ctx, &f, p)?;
            ctx.cpu.write_mem(t + 128, &MONIKER)?;
            let doc = word(ctx, t + 16)?;
            call(ctx, &f, 17, doc, 0, &[t + 128, t + 48])
        }
        17 => {
            let p = word(ctx, t + 48)?;
            com::own(ctx, &f, p)?;
            let (moniker, binding) = (word(ctx, t + 40)?, word(ctx, t + 44)?);
            call(ctx, &f, 18, p, 5, &[0, moniker, binding, 0])
        }
        18 => {
            if word(ctx, r + 4)? <= 1 {
                return finish(ctx, f, UNEXPECTED);
            }
            let out = f.get(ctx, 2)?;
            if !com::access(ctx, out, 4, Prot::WRITE)? {
                return finish(ctx, f, POINTER);
            }
            let hwnd = word(ctx, t + 32)?;
            if hwnd == 0 {
                return finish(ctx, f, 0x80004005);
            }
            for (dst, src) in [(16, 16), (20, 24), (24, 8), (28, 12), (32, 0)] {
                let p = word(ctx, t + src)?;
                put(ctx, r + dst, p)?;
                let s = com::scope(ctx, &f)?;
                let i = s
                    .references
                    .iter()
                    .position(|v| v.object == p)
                    .ok_or_else(|| {
                        KernelError::Dispatch("Document reference lease missing".into())
                    })?;
                s.references.remove(i);
            }
            put(ctx, r + 36, hwnd)?;
            put(ctx, out, hwnd)?;
            finish(ctx, f, 0)
        }
        _ => Err(KernelError::Dispatch(
            "Invalid document view continuation".into(),
        )),
    }
}

fn bind_url(
    ctx: &mut CallCtx<'_>,
    f: Frame,
    t: u32,
    r: u32,
) -> Result<DispatchOutcome, KernelError> {
    let base = word(ctx, t + 36)?;
    let Some(target) = ctx
        .kernel
        .dynamic_exports
        .get(&base)
        .and_then(|e| e.get("CreateURLMoniker"))
        .copied()
    else {
        return finish(ctx, f, 0x8007007f);
    };
    let url = word(ctx, r + 8)?;
    log::debug!(
        "Shell document binding URL {:?}",
        crate::guest_memory::text(ctx, url, 32700)?
    );
    f.call_args(ctx, 15, target, &[0, url, t + 40])
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    use pocket_cpu::Cpu;
    use pocket_kernel::Thunk;

    #[test]
    fn download_completion_resets_only_the_live_document_and_releases_com_leases() {
        use crate::mfc::tests::{drive_with, framework_setup};

        const ROOT: u32 = 0x2000;
        const BROWSER: u32 = 0x2500;
        const TARGET: u32 = 0x2700;
        const SERVICE: u32 = 0x2900;
        fn exec(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
            if com::active(ctx)? {
                return resume(ctx);
            }
            exec_host_command(ctx, ROOT)
        }

        for (kind, value, result, retire, completed) in [
            (3, 0, 0, false, true),
            (11, 0xff00_0000, 0, false, true),
            (3, 1, 0, false, false),
            (3, 0, NO_INTERFACE, false, false),
            (3, 0, 0, true, false),
        ] {
            let (mut cpu, mut kernel, mut dispatcher) = framework_setup();
            cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::EXEC)
                .unwrap();
            for (address, value) in [
                (ROOT + 4, 1),
                (ROOT + 16, 0x2400),
                (ROOT + 32, BROWSER),
                (BROWSER, 0x2600),
                (TARGET, 0x2800),
                (SERVICE, 0x2a00),
                (0x2600, 0x6000), // QueryInterface
                (0x2604, 0x6100), // AddRef
                (0x2608, 0x6200), // Release
                (0x2808, 0x6200),
                (0x2810, 0x6300), // IOleCommandTarget::Exec
                (0x2a08, 0x6200),
                (0x2a00 + SET_NAVIGATE_STATE * 4, 0x6400),
                (0x3000, kind),
                (0x3008, value),
                (0x4000, 0x3000),
            ] {
                cpu.write_mem(address, &value.to_le_bytes()).unwrap();
            }
            cpu.write_reg(ArmReg::R2, OLECMDID_SETDOWNLOADSTATE)
                .unwrap();
            dispatcher.register_handler("coredll.dll", "__test_document_download", exec);
            let initial = kernel.heap.free_bytes();
            let mut reset = false;
            let mut released = Vec::new();
            let returned = drive_with(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                Thunk {
                    thunk_va: 0x70000000,
                    iat_va: 0,
                    dll: "coredll.dll".into(),
                    binding: pocket_pe::ImportBinding::Name("__test_document_download".into()),
                    friendly_name: None,
                },
                40,
                |pc, cpu, _, _| match pc {
                    0x6000 => {
                        let iid = cpu.read_reg(ArmReg::R1).unwrap();
                        let out = cpu.read_reg(ArmReg::R2).unwrap();
                        let interface = match cpu.read_mem(iid, 16).unwrap().as_slice() {
                            id if id == COMMAND => TARGET,
                            id if id == BROWSER_SERVICE => {
                                if retire {
                                    cpu.write_mem(ROOT + 16, &0u32.to_le_bytes()).unwrap();
                                }
                                SERVICE
                            }
                            id => panic!("unexpected interface {id:x?}"),
                        };
                        cpu.write_mem(out, &interface.to_le_bytes()).unwrap();
                        0
                    }
                    0x6100 => 2,
                    0x6200 => {
                        released.push(cpu.read_reg(ArmReg::R0).unwrap());
                        0
                    }
                    0x6300 => {
                        assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), OLECMDID_SETDOWNLOADSTATE);
                        result
                    }
                    0x6400 => {
                        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), SERVICE);
                        assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), BNS_NORMAL);
                        reset = true;
                        0
                    }
                    _ => panic!("unexpected callback {pc:#x}"),
                },
            );
            assert_eq!(returned, result);
            assert_eq!(reset, completed);
            released.sort_unstable();
            let expected = if completed || retire {
                vec![BROWSER, TARGET, SERVICE]
            } else {
                vec![BROWSER, TARGET]
            };
            assert_eq!(released, expected);
            assert_eq!(kernel.heap.free_bytes(), initial);
            assert!(kernel.com.native.scopes.is_empty());
        }
    }

    fn start_navigation(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
        if com::active(ctx)? {
            return resume(ctx);
        }
        let (f, t) = com::begin(ctx, NAVIGATION_BYTES)?.unwrap();
        f.set(ctx, 0, 0x2000)?;
        f.set(ctx, 1, t)?;
        put(ctx, t + 4, 0x2500)?;
        let location = alloc(ctx, 64)?;
        let fragment: Vec<_> = "chapter"
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        ctx.cpu.write_mem(location, &fragment)?;
        put(ctx, t + 12, location)?;
        navigate_target(ctx, f, t, 0x2000, 0)
    }

    #[test]
    fn navigation_binds_moniker_then_delegates_location_and_releases_every_lease() {
        use crate::mfc::tests::{drive_with, framework_setup};
        for (view_result, target_result, navigation_result, expected) in [
            (0, 0, 0, 0),
            (0x80004001, 0, 0, 0x80004001),
            (0, NO_INTERFACE, 0, NO_INTERFACE),
            (0, 0, INVALID, INVALID),
        ] {
            let (mut cpu, mut kernel, mut dispatcher) = framework_setup();
            cpu.map_region(0x50010000, 0x70000, Prot::READ | Prot::WRITE)
                .unwrap();
            kernel.heap = pocket_kernel::Heap::new(0x50000000, 0x80000);
            cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::EXEC)
                .unwrap();
            cpu.write_mem(0x2008, &0x3000u32.to_le_bytes()).unwrap();
            for (object, table) in [(0x2500u32, 0x2600u32), (0x2700, 0x2800), (0x2900, 0x2a00)] {
                cpu.write_mem(object, &table.to_le_bytes()).unwrap();
                cpu.write_mem(table + 2 * 4, &0x6400u32.to_le_bytes())
                    .unwrap();
            }
            for (table, slot, code) in [
                (0x2600, 11, 0x6000u32),
                (0x2600, 15, 0x6100),
                (0x2800, 15, 0x6200),
                (0x2a00, 5, 0x6300),
            ] {
                cpu.write_mem(table + slot * 4, &code.to_le_bytes())
                    .unwrap();
            }
            let base: Vec<_> = "custom:manual.htm?chapter"
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            cpu.write_mem(0x3000, &base).unwrap();
            dispatcher.register_handler(
                "coredll.dll",
                "__test_document_navigation",
                start_navigation,
            );
            let initial = kernel.heap.free_bytes();
            let mut navigated = false;
            let mut released = Vec::new();
            let result = drive_with(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                Thunk {
                    thunk_va: 0x70000000,
                    iat_va: 0,
                    dll: "coredll.dll".into(),
                    binding: pocket_pe::ImportBinding::Name("__test_document_navigation".into()),
                    friendly_name: None,
                },
                40,
                |pc, cpu, _, _| match pc {
                    0x6000 => {
                        let pidl = cpu.read_reg(ArmReg::R1).unwrap();
                        assert_eq!(cpu.read_mem(pidl + 26, base.len() as u32).unwrap(), base);
                        0
                    }
                    0x6100 => {
                        if view_result == 0 {
                            let out = cpu.read_reg(ArmReg::R1).unwrap();
                            cpu.write_mem(out, &0x2700u32.to_le_bytes()).unwrap();
                        }
                        view_result
                    }
                    0x6200 => {
                        assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 0);
                        let iid = cpu.read_reg(ArmReg::R2).unwrap();
                        assert_eq!(cpu.read_mem(iid, 16).unwrap(), HLINK_TARGET);
                        if target_result == 0 {
                            let out = cpu.read_reg(ArmReg::R3).unwrap();
                            cpu.write_mem(out, &0x2900u32.to_le_bytes()).unwrap();
                        }
                        target_result
                    }
                    0x6300 => {
                        let location = cpu.read_reg(ArmReg::R2).unwrap();
                        let text: Vec<_> = "chapter"
                            .encode_utf16()
                            .chain([0])
                            .flat_map(u16::to_le_bytes)
                            .collect();
                        assert_eq!(cpu.read_mem(location, text.len() as u32).unwrap(), text);
                        navigated = true;
                        navigation_result
                    }
                    0x6400 => {
                        released.push(cpu.read_reg(ArmReg::R0).unwrap());
                        0
                    }
                    _ => panic!("unexpected callback {pc:#x}"),
                },
            );
            assert_eq!(result, expected);
            assert_eq!(navigated, view_result == 0 && target_result == 0);
            released.sort_unstable();
            let expected_releases = if view_result != 0 {
                vec![]
            } else if target_result != 0 {
                vec![0x2700]
            } else {
                vec![0x2700, 0x2900]
            };
            assert_eq!(released, expected_releases);
            assert_eq!(kernel.heap.free_bytes(), initial);
            assert!(kernel.com.native.scopes.is_empty());
            assert_eq!(cpu.read_reg(ArmReg::Sp).unwrap(), 0x4000);
        }
    }

    #[test]
    fn schemes_do_not_confuse_relative_query_colons_with_absolute_urls() {
        for (url, scheme) in [
            ("help:soltr.htm?playing_the_game", Some("help")),
            ("https://example.test/a#b", Some("https")),
            ("custom+v1.2-x:topic", Some("custom+v1.2-x")),
            ("?topic=chapter:one", None),
            ("relative/path:topic", None),
            ("#chapter:one", None),
            ("1bad:topic", None),
            (":topic", None),
            ("", None),
        ] {
            assert_eq!(url_scheme(url), scheme, "{url}");
        }
        assert_eq!(url_scheme(&format!("{}:topic", "a".repeat(129))), None);
    }
}
