//! Minimal OLE32 and Windows Media Player compatibility layer.

mod playback;

use crate::guest_memory::access;
use pocket_cpu::Prot;
use pocket_kernel::{DispatchOutcome, KernelError};

use crate::{coredll, CallCtx, WinCeDispatcher};

// IWMPPlayer inherits IWMPCore, which derives from IDispatch. Omitting
// the four automation slots makes close() look like get_playState(out).
const WMP_METHODS: &[&str] = &[
    "wmp_query_interface",
    "wmp_add_ref",
    "wmp_release",
    "wmp_get_type_info_count",
    "wmp_get_type_info",
    "wmp_get_ids_of_names",
    "wmp_invoke",
    "wmp_close",
    "wmp_get_url",
    "wmp_put_url",
    "wmp_get_open_state",
    "wmp_get_play_state",
    "wmp_get_controls",
    "wmp_get_settings",
    "wmp_get_current_media",
    "wmp_put_current_media",
    "wmp_get_media_collection",
    "wmp_get_playlist_collection",
    "wmp_get_version_info",
    "wmp_launch_url",
    "wmp_get_network",
    "wmp_get_current_playlist",
    "wmp_put_current_playlist",
    "wmp_get_cdrom_collection",
    "wmp_get_closed_caption",
    "wmp_get_is_online",
    "wmp_get_error",
    "wmp_get_status",
    "wmp_get_enabled",
    "wmp_put_enabled",
    "wmp_get_full_screen",
    "wmp_put_full_screen",
    "wmp_get_enable_context_menu",
    "wmp_put_enable_context_menu",
    "wmp_put_ui_mode",
    "wmp_get_ui_mode",
    "wmp_get_stretch_to_fit",
    "wmp_put_stretch_to_fit",
    "wmp_get_windowless_video",
    "wmp_put_windowless_video",
    "wmp_get_is_remote",
    "wmp_get_player_application",
];

const WMP_CHILD_METHOD: &str = "wmp_child_method";
const WMP_CHILD_SLOTS: usize = 64;

pub fn register(d: &mut WinCeDispatcher) {
    let dll = "ole32.dll";
    d.register_handler(dll, "CoTaskMemAlloc", co_task_mem_alloc);
    d.register_handler(dll, "CoTaskMemFree", co_task_mem_free);
    d.register_handler(dll, "CoTaskMemRealloc", co_task_mem_realloc);

    d.register_handler(dll, "CoCreateGuid", co_create_guid);

    d.register_handler(dll, "CoCreateInstance", co_create_instance);
    for &name in WMP_METHODS {
        d.register_handler(dll, name, wmp_method);
    }
    d.register_handler(dll, WMP_CHILD_METHOD, wmp_child_method);
    crate::directshow::register(d);
    d.register_handler(dll, "CoGetMalloc", co_get_malloc);
}

const E_NOTIMPL: u32 = 0x8000_4001;
const E_INVALIDARG: u32 = 0x8007_0057;

fn co_get_malloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let context = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    if !access(ctx, out, 4, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(E_POINTER));
    }
    // CoTaskMem* is available, but we have no guest IMalloc vtable.
    // Never let the caller dereference an unchanged output after S_OK.
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(if context == 1 {
        E_NOTIMPL
    } else {
        E_INVALIDARG
    }))
}

const CLSID_WMP: [u8; 16] = [
    0x52, 0x2a, 0xf5, 0x6b, 0x4a, 0x39, 0xd3, 0x11, 0xb1, 0x53, 0x00, 0xc0, 0x4f, 0x79, 0xfa, 0xa6,
];
const IID_WMP_PLAYER: [u8; 16] = [
    0x4f, 0x2a, 0xf5, 0x6b, 0x4a, 0x39, 0xd3, 0x11, 0xb1, 0x53, 0x00, 0xc0, 0x4f, 0x79, 0xfa, 0xa6,
];
const UNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const DISPATCH: [u8; 16] = [0, 4, 2, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const E_POINTER: u32 = 0x8000_4003;
const E_NOINTERFACE: u32 = 0x8000_4002;
const E_OUTOFMEMORY: u32 = 0x8007_000e;
const TAIL: u32 = 4 + WMP_CHILD_SLOTS as u32 * 4;
const PLAYER: u32 = u32::from_le_bytes(*b"WMP1");
const CHILD: u32 = u32::from_le_bytes(*b"WMC1");

fn publish(ctx: &mut CallCtx<'_>, out: u32, kind: u32) -> Result<DispatchOutcome, KernelError> {
    publish_owned(ctx, out, kind, 0)
}

fn publish_owned(
    ctx: &mut CallCtx<'_>,
    out: u32,
    kind: u32,
    owner: u32,
) -> Result<DispatchOutcome, KernelError> {
    if !access(ctx, out, 4, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(E_POINTER));
    }
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    // The compatibility children expose the common IDispatch prefix. Keep
    // all subsequent slots callable for games probing collection methods.
    let mut methods = [WMP_CHILD_METHOD; WMP_CHILD_SLOTS];
    let count = if kind == PLAYER { WMP_METHODS.len() } else { 7 };
    methods[..count].copy_from_slice(&WMP_METHODS[..count]);
    let tail = playback::tail(kind, owner, &mut methods);
    let Some(this) = crate::native_com::object_with_tail(ctx, &methods, &tail)? else {
        return Ok(DispatchOutcome::ReturnedR0(E_OUTOFMEMORY));
    };
    if let Err(e) = ctx.cpu.write_mem(out, &this.to_le_bytes()) {
        ctx.kernel.heap.free(this);
        return Err(e.into());
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn reference(ctx: &mut CallCtx<'_>, method: &str) -> Result<DispatchOutcome, KernelError> {
    let this = ctx.arg_u32(0)?;
    let query = method == "wmp_query_interface";
    let out = if query {
        let p = ctx.arg_u32(2)?;
        if !access(ctx, p, 4, Prot::WRITE)? {
            return Ok(DispatchOutcome::ReturnedR0(E_POINTER));
        }
        ctx.cpu.write_mem(p, &0u32.to_le_bytes())?;
        p
    } else {
        0
    };
    // Previous snapshots used a separate four-byte player and table. Never
    // read a counter past such an allocation or free its untracked table.
    let (kind, refs) = match ctx.kernel.heap.msize(this) {
        Some(4) => {
            let table = ctx.cpu.read_u32_le(this)?;
            if ctx.kernel.heap.msize(table) != Some(TAIL - 4) {
                return Ok(DispatchOutcome::ReturnedR0(E_POINTER));
            }
            (PLAYER, None)
        }
        Some(size) if size >= TAIL + 8 => {
            if ctx.cpu.read_u32_le(this)? != this + 4 {
                return Ok(DispatchOutcome::ReturnedR0(E_POINTER));
            }
            let tag = ctx.cpu.read_u32_le(this + TAIL)?;
            let n = ctx.cpu.read_u32_le(this + TAIL + 4)?;
            if !playback::valid_size(tag, size) || n == 0 {
                return Ok(DispatchOutcome::ReturnedR0(E_POINTER));
            }
            (tag, Some(n))
        }
        _ => return Ok(DispatchOutcome::ReturnedR0(E_POINTER)),
    };
    if query {
        let iid = ctx.arg_u32(1)?;
        if !access(ctx, iid, 16, Prot::READ)? {
            return Ok(DispatchOutcome::ReturnedR0(E_POINTER));
        }
        let id = ctx.cpu.read_mem(iid, 16)?;
        if id != UNKNOWN && id != DISPATCH && !(kind == PLAYER && id == IID_WMP_PLAYER) {
            return Ok(DispatchOutcome::ReturnedR0(E_NOINTERFACE));
        }
    }
    let mut count = 1;
    if let Some(n) = refs {
        count = if method == "wmp_release" {
            n - 1
        } else {
            let Some(next) = n.checked_add(1) else {
                return Ok(DispatchOutcome::ReturnedR0(E_OUTOFMEMORY));
            };
            next
        };
        if count == 0 {
            playback::dispose(ctx, this, kind)?;
        } else {
            ctx.cpu.write_mem(this + TAIL + 4, &count.to_le_bytes())?;
        }
    }
    if query {
        if let Err(e) = ctx.cpu.write_mem(out, &this.to_le_bytes()) {
            if let Some(n) = refs {
                ctx.cpu.write_mem(this + TAIL + 4, &n.to_le_bytes())?;
            }
            return Err(e.into());
        }
        count = 0;
    }
    Ok(DispatchOutcome::ReturnedR0(count))
}

fn co_create_instance(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if crate::web_browser::pending(ctx)? {
        return crate::web_browser::resume(ctx);
    }
    if crate::native_com::active(ctx)? {
        return crate::native_com::activate(ctx, true)?
            .ok_or_else(|| KernelError::Dispatch("native COM continuation lost".into()));
    }

    let clsid = ctx.arg_u32(0)?;
    let outer = ctx.arg_u32(1)?;
    let iid = ctx.arg_u32(3)?;
    let out = ctx.arg_u32(4)?;
    if !access(ctx, out, 4, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(E_POINTER));
    }
    if !access(ctx, clsid, 16, Prot::READ)? || !access(ctx, iid, 16, Prot::READ)? {
        ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
        return Ok(DispatchOutcome::ReturnedR0(E_POINTER));
    }
    if outer != 0 {
        ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
        return Ok(crate::native_com::activate(ctx, true)?
            .unwrap_or(DispatchOutcome::ReturnedR0(0x80040110)));
    }
    let clsid_bytes = ctx.cpu.read_mem(clsid, 16)?;
    let iid_bytes = ctx.cpu.read_mem(iid, 16)?;
    log::debug!("CoCreateInstance class={clsid_bytes:02x?} interface={iid_bytes:02x?}");
    if crate::directshow::is_class(&clsid_bytes) {
        return crate::directshow::create(ctx, &iid_bytes, out);
    }
    if clsid_bytes == crate::shell_document::CLASS
        && crate::native_com::registered(ctx, &clsid_bytes).is_none()
    {
        let context = ctx.arg_u32(2)?;
        if context & 1 == 0 || context & !0x17 != 0 {
            ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
            return Ok(DispatchOutcome::ReturnedR0(0x80004001));
        }
        return crate::shell_document::create(ctx, &iid_bytes, out);
    }
    if let Some(outcome) = crate::msxml::try_co_create(ctx, &clsid_bytes, &iid_bytes, out)? {
        return Ok(outcome);
    }
    if let Some(outcome) = crate::web_browser::try_create(ctx, &clsid_bytes, &iid_bytes, out)? {
        return Ok(outcome);
    }
    let base_interface = clsid_bytes == CLSID_WMP
        && (iid_bytes == UNKNOWN || iid_bytes == DISPATCH)
        && crate::native_com::registered(ctx, &clsid_bytes).is_none();
    if clsid_bytes != CLSID_WMP || (iid_bytes != IID_WMP_PLAYER && !base_interface) {
        if let Some(result) = crate::native_com::activate(ctx, true)? {
            return Ok(result);
        }
        ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
        return Ok(DispatchOutcome::ReturnedR0(0x8000_4002));
    }
    publish(ctx, out, PLAYER)
}

fn wmp_method(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let method = crate::import_name(ctx.thunk);
    if let Some(result) = playback::dispatch(ctx, &method)? {
        return Ok(result);
    }
    match method.as_ref() {
        "wmp_get_type_info" | "wmp_get_ids_of_names" | "wmp_invoke" => {
            Ok(DispatchOutcome::ReturnedR0(0x8000_4001))
        }
        "wmp_query_interface" | "wmp_add_ref" | "wmp_release" => reference(ctx, &method),
        "wmp_get_controls"
        | "wmp_get_settings"
        | "wmp_get_current_media"
        | "wmp_get_media_collection"
        | "wmp_get_playlist_collection"
        | "wmp_get_network"
        | "wmp_get_current_playlist"
        | "wmp_get_cdrom_collection"
        | "wmp_get_closed_caption"
        | "wmp_get_error"
        | "wmp_get_player_application" => {
            let out = ctx.arg_u32(1)?;
            publish(ctx, out, CHILD)
        }
        // A VARIANT_BOOL occupies just two bytes, including on 32-bit ARM.
        "wmp_get_is_online"
        | "wmp_get_enabled"
        | "wmp_get_full_screen"
        | "wmp_get_enable_context_menu"
        | "wmp_get_stretch_to_fit"
        | "wmp_get_windowless_video"
        | "wmp_get_is_remote" => zero_property(ctx, 2),
        "wmp_get_type_info_count"
        | "wmp_get_open_state"
        | "wmp_get_play_state"
        | "wmp_get_url"
        | "wmp_get_version_info"
        | "wmp_get_status"
        | "wmp_get_ui_mode" => zero_property(ctx, 4),
        _ => Ok(DispatchOutcome::ReturnedR0(0)),
    }
}

fn zero_property(ctx: &mut CallCtx<'_>, size: u32) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(1)?;
    if !access(ctx, out, size, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(E_POINTER));
    }
    ctx.cpu.write_mem(out, &[0; 4][..size as usize])?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn wmp_child_method(_ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn co_task_mem_alloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let size = ctx.arg_u32(0)?;
    coredll::do_alloc(ctx, size)
}

fn co_task_mem_free(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    if pointer != 0 && !ctx.kernel.owns_system_block(pointer) {
        coredll::do_free(ctx, pointer);
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn co_task_mem_realloc(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    coredll::do_realloc(ctx, pointer, size)
}

fn co_create_guid(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEED: AtomicU32 = AtomicU32::new(0xFEED_BABE);
    let p = ctx.arg_u32(0)?;
    if p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_0057));
    }
    let mut buf = [0u8; 16];
    for chunk in buf.chunks_mut(4) {
        let v = SEED.fetch_add(0x9E37_79B9, Ordering::Relaxed);
        chunk.copy_from_slice(&v.to_le_bytes());
    }
    ctx.cpu.write_mem(p, &buf)?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    use pocket_kernel::DispatchOutcome::ReturnedR0;

    fn fixture() -> (
        pocket_cpu::stub::StubCpu,
        pocket_kernel::KernelState,
        WinCeDispatcher,
    ) {
        let (mut cpu, mut k, d) = setup();
        cpu.map_region(0x50000000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        k.heap = pocket_kernel::Heap::new(0x50000000, 0x10000);
        k.dynamic_exports.insert(
            pocket_kernel::OLE32_MODULE_HANDLE,
            WMP_METHODS
                .iter()
                .copied()
                .chain([WMP_CHILD_METHOD])
                .enumerate()
                .map(|(i, name)| (name.to_string(), 0x6000 + i as u32 * 32))
                .collect(),
        );
        cpu.write_mem(0x1100, &CLSID_WMP).unwrap();
        cpu.write_mem(0x1200, &IID_WMP_PLAYER).unwrap();
        (cpu, k, d)
    }

    #[test]
    fn co_get_malloc_never_publishes_an_uninitialized_interface() {
        let (mut cpu, mut k, mut d) = fixture();
        let free = k.heap.free_bytes();
        for (context, out, expected) in [
            (1, 0x1300, E_NOTIMPL),
            (0, 0x1300, E_INVALIDARG),
            (1, 0, E_POINTER),
            (1, u32::MAX - 2, E_POINTER),
        ] {
            cpu.write_mem(0x1300, &[0xaa; 8]).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "ole32.dll",
                    "CoGetMalloc",
                    &[context, out]
                ),
                ReturnedR0(expected)
            );
            assert_eq!(
                cpu.read_u32_le(0x1300).unwrap(),
                if out == 0x1300 { 0 } else { 0xaaaa_aaaa }
            );
            assert_eq!(cpu.read_u32_le(0x1304).unwrap(), 0xaaaa_aaaa);
        }
        assert_eq!(k.heap.free_bytes(), free);
    }

    #[test]
    fn player_identity_and_children_have_independent_lifetimes() {
        let (mut cpu, mut k, mut d) = fixture();
        let free = k.heap.free_bytes();
        macro_rules! invoke {
            ($name:expr,$args:expr,$want:expr) => {
                assert_eq!(
                    call(&mut cpu, &mut k, &mut d, "ole32.dll", $name, &$args),
                    ReturnedR0($want)
                )
            };
        }
        invoke!("CoCreateInstance", [0x1100, 0, 1, 0x1200, 0x1300], 0);
        let player = cpu.read_u32_le(0x1300).unwrap();
        for iid in [UNKNOWN, DISPATCH, IID_WMP_PLAYER] {
            cpu.write_mem(0x1200, &iid).unwrap();
            invoke!("wmp_query_interface", [player, 0x1200, 0x1304], 0);
            assert_eq!(cpu.read_u32_le(0x1304).unwrap(), player);
            invoke!("wmp_release", [player], 1);
        }
        invoke!(
            "wmp_query_interface",
            [player, 0x1100, 0x1304],
            E_NOINTERFACE
        );
        assert_eq!(cpu.read_u32_le(0x1304).unwrap(), 0);
        invoke!("wmp_query_interface", [player, 0x1200, 0], E_POINTER);
        invoke!("wmp_add_ref", [player], 2);
        invoke!("wmp_release", [player], 1);
        cpu.write_mem(0x1400, &[0xAA; 4]).unwrap();
        invoke!("wmp_get_enabled", [player, 0x1400], 0);
        assert_eq!(cpu.read_u32_le(0x1400).unwrap(), 0xAAAA_0000);
        invoke!("wmp_get_type_info_count", [player, 0x1400], 0);
        assert_eq!(cpu.read_u32_le(0x1400).unwrap(), 0);
        invoke!("wmp_get_media_collection", [player, 0x1304], 0);
        let child = cpu.read_u32_le(0x1304).unwrap();
        let table = cpu.read_u32_le(child).unwrap();
        assert_eq!(cpu.read_u32_le(table + 8).unwrap(), 0x6040);
        invoke!(
            "wmp_query_interface",
            [child, 0x1200, 0x1304],
            E_NOINTERFACE
        );
        invoke!("wmp_get_playlist_collection", [player, 0x1308], 0);
        let playlist = cpu.read_u32_le(0x1308).unwrap();
        invoke!("wmp_child_method", [playlist, 0], 0);
        invoke!("wmp_release", [playlist], 0);
        invoke!("wmp_release", [player], 0);
        invoke!("wmp_child_method", [child, 100], 0);
        invoke!("wmp_release", [child], 0);
        assert_eq!(k.heap.free_bytes(), free);
    }

    #[test]
    fn activation_checks_guest_ranges_and_supports_base_interfaces() {
        let (mut cpu, mut k, mut d) = fixture();
        let free = k.heap.free_bytes();
        for (clsid, iid, out) in [
            (0x4fff, 0x1200, 0x1300),
            (0x1100, 0x4fff, 0x1300),
            (0x1100, 0x1200, 0x4fff),
        ] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "ole32.dll",
                    "CoCreateInstance",
                    &[clsid, 0, 1, iid, out]
                ),
                ReturnedR0(E_POINTER)
            );
        }
        for iid in [UNKNOWN, DISPATCH] {
            cpu.write_mem(0x1200, &iid).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "ole32.dll",
                    "CoCreateInstance",
                    &[0x1100, 0, 1, 0x1200, 0x1300]
                ),
                ReturnedR0(0)
            );
            let p = cpu.read_u32_le(0x1300).unwrap();
            assert_eq!(
                call(&mut cpu, &mut k, &mut d, "ole32.dll", "wmp_release", &[p]),
                ReturnedR0(0)
            );
        }
        assert_eq!(k.heap.free_bytes(), free);
    }

    #[test]
    fn failed_player_creation_clears_output_and_legacy_players_remain_borrowed() {
        let (mut cpu, mut k, mut d) = fixture();
        k.heap = pocket_kernel::Heap::new(0x50000000, 384);
        let table = k.heap.alloc(64 * 4).unwrap();
        let old = k.heap.alloc(4).unwrap();
        cpu.write_mem(old, &table.to_le_bytes()).unwrap();
        let free = k.heap.free_bytes();
        cpu.write_mem(0x1300, &[0xFF; 4]).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "ole32.dll",
                "CoCreateInstance",
                &[0x1100, 0, 1, 0x1200, 0x1300]
            ),
            ReturnedR0(E_OUTOFMEMORY)
        );
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 0);
        assert_eq!(
            call(&mut cpu, &mut k, &mut d, "ole32.dll", "wmp_release", &[old]),
            ReturnedR0(1)
        );
        assert_eq!(k.heap.free_bytes(), free);
        assert_eq!(k.heap.msize(old), Some(4));
    }

    #[test]
    fn player_methods_follow_the_automation_slots() {
        // ARM clients call through byte offsets in the IWMPPlayer vtable.
        for (offset, method) in [
            (0x1c, "wmp_close"),
            (0x24, "wmp_put_url"),
            (0x2c, "wmp_get_play_state"),
            (0x30, "wmp_get_controls"),
            (0x34, "wmp_get_settings"),
            (0x88, "wmp_put_ui_mode"),
        ] {
            assert_eq!(WMP_METHODS[offset / 4], method);
        }
    }
    #[test]
    fn local_mp3_transport_uses_independent_player_slots() {
        let (mut cpu, mut k, mut d) = fixture();
        let free = k.heap.free_bytes();
        k.vfs.attach_ram(Some(Default::default()));
        let mut frame = [0; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0]);
        k.vfs
            .write_file_atomic(r"\music.mp3", &frame.repeat(3), false)
            .unwrap();
        for (addr, s) in [
            (0x1500, r"\music.mp3"),
            (0x1600, "loop"),
            (0x1700, r"\missing.mp3"),
        ] {
            cpu.write_mem(
                addr,
                &s.encode_utf16()
                    .chain([0])
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        }
        macro_rules! invoke {
            ($name:expr,$args:expr,$want:expr) => {
                assert_eq!(
                    call(&mut cpu, &mut k, &mut d, "ole32.dll", $name, &$args),
                    ReturnedR0($want)
                )
            };
        }
        let mut players = Vec::new();
        for _ in 0..3 {
            invoke!("CoCreateInstance", [0x1100, 0, 1, 0x1200, 0x1300], 0);
            let p = cpu.read_u32_le(0x1300).unwrap();
            invoke!("wmp_get_controls", [p, 0x1304], 0);
            invoke!("wmp_get_settings", [p, 0x1308], 0);
            let c = cpu.read_u32_le(0x1304).unwrap();
            let s = cpu.read_u32_le(0x1308).unwrap();
            for (obj, slot) in [(c, 8), (c, 9), (c, 10), (c, 14), (s, 9), (s, 25), (s, 27)] {
                assert_eq!(
                    cpu.read_u32_le(obj + 4 + 4 * slot).unwrap(),
                    0x6000 + slot * 32
                );
            }
            invoke!(WMP_METHODS[9], [s, 0], 0);
            invoke!(WMP_METHODS[25], [s, 35], 0);
            invoke!(WMP_METHODS[25], [s, 101], E_INVALIDARG);
            invoke!(WMP_METHODS[24], [s, 0x1400], 0);
            assert_eq!(cpu.read_u32_le(0x1400).unwrap(), 35);
            invoke!("wmp_put_url", [p, 0], E_POINTER);
            invoke!("wmp_put_url", [p, 0x1500], 0);
            invoke!("wmp_get_play_state", [p, 0x1400], 0);
            assert_eq!(cpu.read_u32_le(0x1400).unwrap(), 1);
            invoke!(WMP_METHODS[27], [s, 0x1600, 0xffff], 0);
            invoke!(WMP_METHODS[8], [c], 0);
            players.push((p, c, s));
        }
        let (p, c, _) = players[0];
        invoke!(WMP_METHODS[10], [c], 0);
        invoke!("wmp_put_url", [p, 0x1700], 0x8000_4005);
        invoke!("wmp_get_url", [p, 0], E_POINTER);
        invoke!("wmp_get_url", [p, 0x1400], 0);
        let url = cpu.read_u32_le(0x1400).unwrap();
        let expected: Vec<u8> = r"\music.mp3"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(cpu.read_u32_le(url - 4).unwrap(), expected.len() as u32);
        assert_eq!(cpu.read_mem(url, expected.len() as u32).unwrap(), expected);
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "oleaut32.dll",
                "SysFreeString",
                &[url]
            ),
            ReturnedR0(0)
        );
        for (player, state) in [(p, 2), (players[1].0, 3), (players[2].0, 3)] {
            invoke!("wmp_get_play_state", [player, 0x1400], 0);
            assert_eq!(cpu.read_u32_le(0x1400).unwrap(), state);
        }
        invoke!(WMP_METHODS[14], [c, 0, 0], 0);
        invoke!(WMP_METHODS[8], [c], 0);
        invoke!(WMP_METHODS[9], [c], 0);
        invoke!("wmp_get_play_state", [p, 0x1400], 0);
        assert_eq!(cpu.read_u32_le(0x1400).unwrap(), 1);
        invoke!("wmp_close", [p], 0);
        invoke!("wmp_get_play_state", [p, 0x1400], 0);
        assert_eq!(cpu.read_u32_le(0x1400).unwrap(), 0);
        for (p, c, s) in players {
            invoke!("wmp_release", [p], 2);
            invoke!("wmp_release", [s], 0);
            invoke!("wmp_release", [c], 0);
            assert!(!k.audio.has_voice_group(p | 0x8000_0000));
        }
        assert_eq!(k.heap.free_bytes(), free);
    }
}
