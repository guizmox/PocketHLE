//! Native and resource module loading, export resolution and DLL lifecycle.

use super::*;

pub(super) fn get_module_handle_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let name_p = ctx.arg_u32(0)?;
    if name_p == 0 {
        return Ok(DispatchOutcome::ReturnedR0(FAKE_MODULE_HANDLE));
    }
    let name = String::from_utf16_lossy(&read_wstr(ctx, name_p, 260).unwrap_or_default())
        .to_ascii_lowercase();
    if legacy_native_winsock(ctx.kernel, &name) {
        let handle = ctx
            .kernel
            .module_by_name("ws2.dll")
            .map_or(0, |module| module.handle);
        if handle == 0 {
            set_thread_error(ctx, 126);
        }
        return Ok(DispatchOutcome::ReturnedR0(handle));
    }
    let handle = if name == "gx.dll" || name == "gx" {
        0x1000_0001
    } else if name == "commctrl.dll" || name == "commctrl" {
        0x1000_0002
    } else if name == "d3dm.dll" || name == "d3dm" {
        pocket_kernel::D3DM_MODULE_HANDLE
    } else if name == "ddraw.dll" || name == "ddraw" {
        pocket_kernel::DDRAW_MODULE_HANDLE
    } else if name == "toolhelp.dll" || name == "toolhelp" {
        pocket_kernel::TOOLHELP_MODULE_HANDLE
    } else if name == "note_prj.dll" || name == "note_prj" {
        pocket_kernel::NOTE_PRJ_MODULE_HANDLE
    } else if name == "wininet.dll" || name == "wininet" {
        pocket_kernel::WININET_MODULE_HANDLE
    } else if module_file_name(&name) == "winsock.dll" {
        pocket_kernel::WINSOCK_MODULE_HANDLE
    } else if name == "ws2.dll" || name == "ws2" {
        pocket_kernel::WS2_MODULE_HANDLE
    } else if matches!(name.as_str(), "htcsensorsdk" | "htcsensorsdk.dll") {
        pocket_kernel::HTCSENSOR_MODULE_HANDLE
    } else if let Some(h) = gles_module_handle(&name) {
        h
    } else {
        FAKE_MODULE_HANDLE
    };
    Ok(DispatchOutcome::ReturnedR0(handle))
}

/// Map a `libGLES_*` module name to the handle
/// [`pocket_kernel::build_dynamic_exports`] filed its thunks under.
/// Returns `None` for anything other than our GL client/EGL libraries.
pub(crate) fn gles_module_handle(name: &str) -> Option<u32> {
    let stem = name.rsplit(['\\', '/']).next().unwrap_or(name);
    // Guests spell these every which way — `libGLES_CM.dll`,
    // `libgles_cm`, `\Windows\libGLES_CL.dll`. WinCE filenames are
    // case-insensitive, so fold before matching or the real-world
    // spelling misses and `GetProcAddress` hands back null.
    let stem = stem.to_ascii_lowercase();
    let stem = stem.strip_suffix(".dll").unwrap_or(&stem);
    match stem {
        "libgles_cm" => Some(pocket_kernel::GLES_CM_MODULE_HANDLE),
        "libgles_cl" => Some(pocket_kernel::GLES_CL_MODULE_HANDLE),
        "libegl" => Some(pocket_kernel::EGL_MODULE_HANDLE),
        "libglesv2" => Some(pocket_kernel::GLES2_MODULE_HANDLE),
        _ => None,
    }
}

pub(super) fn get_module_information(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let _ = ctx.arg_u32(0)?;
    let module = ctx.arg_u32(1)?;
    let out = ctx.arg_u32(2)?;
    let size = ctx.arg_u32(3)?;
    if out == 0 || size < 12 {
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    let (base, image_size, entry) = if module == 0 || module == FAKE_MODULE_HANDLE {
        (
            ctx.kernel.image_base,
            ctx.kernel.image_size,
            ctx.kernel.image_entry,
        )
    } else if let Some(loaded) = ctx.kernel.module_by_handle(module) {
        (loaded.base, loaded.image_size, loaded.image_entry)
    } else {
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let mut info = [0u8; 12];
    info[0..4].copy_from_slice(&base.to_le_bytes());
    info[4..8].copy_from_slice(&image_size.to_le_bytes());
    info[8..12].copy_from_slice(&entry.to_le_bytes());
    ctx.cpu.write_mem(out, &info)?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

const LOAD_LIBRARY_NO_PAGING: u32 = 0x0001_0000;

pub(super) fn load_library_ex_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // A DllMain return reenters this thunk with callback registers.
    if let Some(result) = finish_module_attach(ctx)? {
        return Ok(result);
    }
    if ctx.arg_u32(1)? != 0 {
        set_thread_error(ctx, ERROR_INVALID_PARAMETER);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    match ctx.arg_u32(2)? {
        0 => load_library(ctx, ModuleLoadMode::Executable),
        2 => load_library_datafile(ctx),
        LOAD_LIBRARY_NO_PAGING => load_library(ctx, ModuleLoadMode::Resident),
        _ => {
            set_thread_error(ctx, ERROR_NOT_SUPPORTED);
            Ok(DispatchOutcome::ReturnedR0(0))
        }
    }
}

pub(super) fn load_library_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    load_library_entry(ctx, ModuleLoadMode::Executable)
}

pub(super) fn load_driver(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    load_library_entry(ctx, ModuleLoadMode::Resident)
}

fn load_library_entry(
    ctx: &mut CallCtx<'_>,
    mode: ModuleLoadMode,
) -> Result<DispatchOutcome, KernelError> {
    if let Some(result) = finish_module_attach(ctx)? {
        return Ok(result);
    }
    load_library(ctx, mode)
}

fn load_library(
    ctx: &mut CallCtx<'_>,
    mode: ModuleLoadMode,
) -> Result<DispatchOutcome, KernelError> {
    let path_p = ctx.arg_u32(0)?;
    let path = match read_wstr(ctx, path_p, 260) {
        Ok(path) if path_p != 0 && !path.is_empty() => path,
        _ => {
            set_thread_error(ctx, ERROR_INVALID_PARAMETER);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    };
    let requested = String::from_utf16_lossy(&path);
    let ce_image = ctx.kernel.ce_version.is_some();
    let basename = module_file_name(&requested);
    let mut name = requested.to_ascii_lowercase();
    if ce_image {
        if requested.contains(['\\', '/']) {
            let path = ctx.kernel.vfs.guest_path_key(&requested);
            let name_has_extension = requested
                .rsplit(['\\', '/'])
                .next()
                .is_some_and(|leaf| leaf.contains('.'));
            let system_path = format!("/windows/{basename}");
            let in_windows = if name_has_extension {
                path == system_path
            } else {
                system_path.strip_suffix(".dll") == Some(path.as_str())
            };
            if !in_windows {
                return load_native_library(ctx, &requested, mode);
            }
        }
        name = basename.clone();
    }
    if let Some(result) = control_panel::load(ctx, &requested)? {
        return Ok(result);
    }
    if basename == "note_prj.dll" {
        let handle = pocket_kernel::NOTE_PRJ_MODULE_HANDLE;
        if ctx.kernel.dynamic_exports.contains_key(&handle) {
            return Ok(DispatchOutcome::ReturnedR0(handle));
        }
        set_thread_error(ctx, 126);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if basename == "sdlaunch.dll" {
        let handle = if ctx.kernel.process_launch_enabled
            && ctx
                .kernel
                .dynamic_exports
                .contains_key(&pocket_kernel::SDLAUNCH_MODULE_HANDLE)
        {
            pocket_kernel::SDLAUNCH_MODULE_HANDLE
        } else {
            0
        };
        log::debug!("LoadLibraryW({name:?}) -> 0x{handle:08x} (PocketHLE SD launch)");
        if handle == 0 {
            set_thread_error(ctx, 126);
        }
        return Ok(DispatchOutcome::ReturnedR0(handle));
    }
    if basename == "coredll.dll" {
        log::debug!("LoadLibraryW({name:?}) -> 0x{FAKE_MODULE_HANDLE:08x}");
        return Ok(DispatchOutcome::ReturnedR0(FAKE_MODULE_HANDLE));
    }
    if name == "toolhelp.dll" || name == "toolhelp" {
        return Ok(DispatchOutcome::ReturnedR0(
            pocket_kernel::TOOLHELP_MODULE_HANDLE,
        ));
    }
    if basename == "aygshell.dll" {
        let handle = if ctx
            .kernel
            .dynamic_exports
            .contains_key(&pocket_kernel::AYGSHELL_MODULE_HANDLE)
        {
            pocket_kernel::AYGSHELL_MODULE_HANDLE
        } else {
            0
        };
        log::debug!("LoadLibraryW({name:?}) -> 0x{handle:08x} (PocketHLE AYGSHELL)");
        if handle == 0 {
            set_thread_error(ctx, 126);
        }
        return Ok(DispatchOutcome::ReturnedR0(handle));
    }
    if basename == "gx.dll" {
        let handle = if ctx.kernel.dynamic_exports.contains_key(&0x1000_0001) {
            0x1000_0001
        } else {
            0
        };
        log::debug!("LoadLibraryW({name:?}) -> 0x{handle:08x}");
        if handle == 0 {
            set_thread_error(ctx, 126);
        }
        return Ok(DispatchOutcome::ReturnedR0(handle));
    }
    if basename == "ddraw.dll" || basename == "d3dm.dll" {
        let handle = if basename == "d3dm.dll" {
            pocket_kernel::D3DM_MODULE_HANDLE
        } else {
            pocket_kernel::DDRAW_MODULE_HANDLE
        };
        if ctx.kernel.dynamic_exports.contains_key(&handle) {
            return Ok(DispatchOutcome::ReturnedR0(handle));
        }
        set_thread_error(ctx, 126);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if basename == "commctrl.dll" {
        let handle = if ctx.kernel.dynamic_exports.contains_key(&0x1000_0002) {
            0x1000_0002
        } else {
            0
        };
        log::debug!("LoadLibraryW({name:?}) -> 0x{handle:08x}");
        if handle == 0 {
            set_thread_error(ctx, 126);
        }
        return Ok(DispatchOutcome::ReturnedR0(handle));
    }
    if matches!(
        name.rsplit(['\\', '/']).next(),
        Some("htcsensorsdk" | "htcsensorsdk.dll")
    ) {
        if ctx.kernel.find_module_file("htcsensorsdk.dll").is_none() {
            return Ok(DispatchOutcome::ReturnedR0(
                pocket_kernel::HTCSENSOR_MODULE_HANDLE,
            ));
        }
        if !name.ends_with(".dll") {
            name.push_str(".dll");
        }
    }
    if basename == "hss.dll" {
        let handle = if ctx.kernel.dynamic_exports.contains_key(&HSS_MODULE_HANDLE) {
            HSS_MODULE_HANDLE
        } else {
            0
        };
        log::debug!("LoadLibraryW({name:?}) -> 0x{handle:08x} (PocketHLE HSS)");
        if handle == 0 {
            set_thread_error(ctx, 126);
        }
        return Ok(DispatchOutcome::ReturnedR0(handle));
    }
    if basename == "wininet.dll" {
        return Ok(DispatchOutcome::ReturnedR0(
            pocket_kernel::WININET_MODULE_HANDLE,
        ));
    }
    if basename == "winsock.dll" {
        return Ok(DispatchOutcome::ReturnedR0(
            pocket_kernel::WINSOCK_MODULE_HANDLE,
        ));
    }
    if basename == "ws2.dll" && !legacy_native_winsock(ctx.kernel, &name) {
        return Ok(DispatchOutcome::ReturnedR0(
            pocket_kernel::WS2_MODULE_HANDLE,
        ));
    }
    if basename == "ole32.dll" {
        let handle = if ctx
            .kernel
            .dynamic_exports
            .contains_key(&pocket_kernel::OLE32_MODULE_HANDLE)
        {
            pocket_kernel::OLE32_MODULE_HANDLE
        } else {
            0
        };
        log::debug!("LoadLibraryW({name:?}) -> 0x{handle:08x} (PocketHLE OLE32)");
        if handle == 0 {
            set_thread_error(ctx, 126);
        }
        return Ok(DispatchOutcome::ReturnedR0(handle));
    }
    if basename == "imgdecmp.dll" {
        let handle = if ctx.kernel.dynamic_exports.contains_key(&FAKE_MODULE_HANDLE) {
            FAKE_MODULE_HANDLE
        } else {
            0
        };
        log::debug!("LoadLibraryW({name:?}) -> 0x{handle:08x} (PocketHLE image decoder)");
        if handle == 0 {
            set_thread_error(ctx, 126);
        }
        return Ok(DispatchOutcome::ReturnedR0(handle));
    }
    if let Some(handle) = gles_module_handle(&name) {
        // Only report success if the loader actually synthesized
        // thunks for this library — otherwise `GetProcAddress` would
        // hand back null for every entry point and the guest would be
        // worse off than if the load had failed outright.
        let handle = if ctx.kernel.dynamic_exports.contains_key(&handle) {
            handle
        } else {
            0
        };
        log::info!("LoadLibraryW({name:?}) -> 0x{handle:08x} (PocketHLE GLES)");
        if handle == 0 {
            set_thread_error(ctx, 126);
        }
        return Ok(DispatchOutcome::ReturnedR0(handle));
    }
    let request = if ce_image { &requested } else { &name };
    load_native_library(ctx, request, mode)
}

fn load_native_library(
    ctx: &mut CallCtx<'_>,
    name: &str,
    mode: ModuleLoadMode,
) -> Result<DispatchOutcome, KernelError> {
    // Already resident? CE hands back the same base and bumps the
    // reference count.
    if let Some(existing) = ctx.kernel.module_by_name(name).map(|m| m.handle) {
        if let Some(m) = ctx.kernel.modules.iter_mut().find(|m| m.handle == existing) {
            m.refcount = m.refcount.saturating_add(1);
        }
        log::debug!("LoadLibraryW({name:?}) -> 0x{existing:08x} (cached)");
        return Ok(DispatchOutcome::ReturnedR0(existing));
    }
    match load_resource_module_mode(ctx, name, mode)? {
        Some(base) => {
            log::info!("LoadLibraryW({name:?}) -> 0x{base:08x}");
            begin_module_attach(ctx, base)
        }
        None => {
            log::debug!("LoadLibraryW({name:?}) -> NULL");
            Ok(DispatchOutcome::ReturnedR0(0))
        }
    }
}

/// The legacy AFD service uses the guest Winsock provider catalogue.
fn legacy_native_winsock(kernel: &KernelState, request: &str) -> bool {
    kernel.is_ce4_image()
        && pocket_kernel::ce_runtime::native_api_sets_requested()
        && module_file_name(request) == "ws2.dll"
}

// Navigator's map/routing libraries are supplied as native ARM DLLs. Keep
// registered HLE handlers first, and use native exports only for missing APIs.
pub(crate) fn native_import_available(kernel: &KernelState, thunk: &pocket_kernel::Thunk) -> bool {
    // A missing HLE API must not introduce native objects into an initialized
    // HLE MFC runtime, even if its optional DLL appears after startup.
    if thunk.dll.eq_ignore_ascii_case("mfcce300.dll") && crate::mfc::owns_runtime_state(kernel) {
        return false;
    }
    (!runtime_hle_dll(&thunk.dll)
        || legacy_native_winsock(kernel, &thunk.dll)
        || thunk.dll.eq_ignore_ascii_case("zlib.dll")
        || thunk.dll.eq_ignore_ascii_case("htcsensorsdk.dll"))
        && kernel.find_module_file(&thunk.dll).is_some()
}

// MFC functions and imported class data must belong to one implementation.
// Prefer the user's actual runtime from its first call, avoiding split HLE /
// native CString, allocator and module state. A supplied zlib likewise owns its
// stream state; never pass an HLE stream handle into a native inflater.
// A supplied HTC SDK likewise owns its sensor handles and return-code ABI.
pub(crate) fn native_import_preferred(kernel: &KernelState, thunk: &pocket_kernel::Thunk) -> bool {
    let mfc = thunk.dll.eq_ignore_ascii_case("mfcce300.dll");
    // Keep every nSoundX operation on the same backend, including teardown.
    if !mfc
        && !thunk.dll.eq_ignore_ascii_case("nsoundx.dll")
        && !legacy_native_winsock(kernel, &thunk.dll)
        && !thunk.dll.eq_ignore_ascii_case("zlib.dll")
        && !thunk.dll.eq_ignore_ascii_case("htcsensorsdk.dll")
    {
        return false;
    }
    // MFC objects must retain the allocator/class/module state that made them.
    // Besides avoiding runtime mixing, this removes directory enumeration from
    // every HLE call when the optional native DLL is absent (notably on Windows).
    if mfc && crate::mfc::owns_runtime_state(kernel) {
        return false;
    }
    // A mapped DLL remains resident even if its original disk file disappears.
    kernel.module_by_name(&thunk.dll).is_some() || native_import_available(kernel, thunk)
}

pub(crate) fn native_import(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    load_native_import(ctx, true)
}

pub(crate) fn native_dsa_import(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // Keep the command-bar and image-list imports in the shared HLE runtime.
    load_native_import(ctx, false)
}

fn load_native_import(
    ctx: &mut CallCtx<'_>,
    bind_module_imports: bool,
) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = finish_module_attach(ctx)? {
        if matches!(outcome, DispatchOutcome::JumpTo(_)) {
            return Ok(outcome);
        }
        if let DispatchOutcome::ReturnedR0(0) = outcome {
            return Ok(outcome);
        }
    }
    let dll = ctx.thunk.dll.clone();
    let base = if let Some(module) = ctx.kernel.module_by_name(&dll) {
        module.base
    } else {
        let Some(base) = load_resource_module(ctx, &dll)? else {
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        base
    };
    if ctx
        .kernel
        .modules
        .iter()
        .any(|m| m.base == base && !m.attached)
    {
        match begin_module_attach(ctx, base)? {
            outcome @ DispatchOutcome::JumpTo(_) => return Ok(outcome),
            DispatchOutcome::ReturnedR0(0) => return Ok(DispatchOutcome::ReturnedR0(0)),
            _ => {}
        }
    }
    let key = match &ctx.thunk.binding {
        pocket_pe::ImportBinding::Name(name) => name.clone(),
        pocket_pe::ImportBinding::Ordinal(ordinal) => format!("#{ordinal}"),
    };
    let Some(address) = ctx
        .kernel
        .dynamic_exports
        .get(&base)
        .and_then(|e| e.get(&key))
        .copied()
    else {
        set_thread_error(ctx, 127);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    // Bind native functions and data together after attach. BTDRT discovery
    // keeps its HLE thunks when another export loads the supplied DLL.
    // Validate all remaining native exports before changing any slot.
    let exports = &ctx.kernel.dynamic_exports[&base];
    let bindings: Vec<_> = ctx
        .kernel
        .image_imports
        .iter()
        .filter(|import| bind_module_imports && import.dll.eq_ignore_ascii_case(&dll))
        .filter(|import| {
            !crate::ws2::owns_btdrt_import(import) && !crate::pms_sms::owns_import(import)
        })
        .map(|import| {
            let key = match &import.binding {
                pocket_pe::ImportBinding::Name(name) => name.clone(),
                pocket_pe::ImportBinding::Ordinal(ordinal) => format!("#{ordinal}"),
            };
            exports
                .get(&key)
                .copied()
                .map(|address| (import.iat_va, address))
                .ok_or_else(|| KernelError::Loader(format!("Native import {dll}!{key} missing")))
        })
        .collect::<Result<_, _>>()?;
    for (iat, address) in bindings {
        ctx.cpu.write_mem(iat, &address.to_le_bytes())?;
    }
    // A static import becomes a direct call after the dependency graph attaches.
    if ctx.thunk.iat_va != 0 {
        ctx.cpu
            .write_mem(ctx.thunk.iat_va, &address.to_le_bytes())?;
    }
    Ok(DispatchOutcome::JumpTo(address))
}

pub(crate) fn runtime_hle_dll(dll: &str) -> bool {
    let name = dll.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "coredll.dll"
            | "note_prj.dll"
            | "doclist.dll"
            | "aygshell.dll"
            | "commctrl.dll"
            | "imgdecmp.dll"
            | "gx.dll"
            | "ddraw.dll"
            | "d3dm.dll"
            | "ole32.dll"
            | "sdlaunch.dll"
            | "hss.dll"
            | "htcsensorsdk.dll"
            | "oleaut32.dll"
            | "winsock.dll"
            | "ws2.dll"
            | "wininet.dll"
            | "mmtimer.dll"
            | "winmm.dll"
            | "zlib.dll"
    ) || gles_module_handle(&name).is_some()
}

#[test]
fn native_modules_can_import_the_system_image_decoder() {
    assert!(runtime_hle_dll("IMGDECMP.DLL"));
    assert!(!runtime_hle_dll("application-decoder.dll"));
}

/// WinCE EXEs can import DLL data directly through the IAT. Resolve these
/// slots before entry, since the guest may dereference them without a call.
pub(crate) fn attach_static_imports(
    cpu: &mut dyn pocket_cpu::Cpu,
    kernel: &mut KernelState,
    resume: bool,
) -> Result<Option<u32>, KernelError> {
    use pocket_kernel::STATIC_DLL_ATTACH_RETURN_VA;
    let thunk = pocket_kernel::Thunk {
        thunk_va: STATIC_DLL_ATTACH_RETURN_VA,
        iat_va: 0,
        dll: "coredll.dll".into(),
        binding: pocket_pe::ImportBinding::Name("LoadLibraryW".into()),
        friendly_name: None,
    };
    let mut ctx = CallCtx {
        cpu,
        thunk: &thunk,
        kernel,
    };
    let outcome = if resume {
        finish_module_attach(&mut ctx)?.ok_or_else(|| {
            KernelError::Loader("Static DLL attach returned without its saved context".into())
        })?
    } else {
        // Main executables can have MUI satellites just like DLLs.
        // Map them before the entry point so early resource lookups can see them.
        if let Some(path) = ctx.kernel.find_module_file(&ctx.kernel.module_path) {
            load_mui_satellites(&mut ctx, &path, 0);
        }
        let mut modules = std::collections::BTreeMap::new();
        for import in &ctx.kernel.image_imports {
            if !crate::pms_sms::owns_import(import)
                && (!runtime_hle_dll(&import.dll) || legacy_native_winsock(ctx.kernel, &import.dll))
            {
                modules
                    .entry(import.dll.to_ascii_lowercase())
                    .or_insert_with(Vec::new)
                    .push(import.clone());
            }
        }
        let mut bindings = Vec::new();
        for (dll, imports) in modules {
            let Some(path) = ctx.kernel.find_module_file(&dll) else {
                continue;
            };
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let Ok(image) = pocket_pe::load_bytes(&bytes) else {
                continue;
            };
            let key = |binding: &pocket_pe::ImportBinding| match binding {
                pocket_pe::ImportBinding::Name(name) => name.clone(),
                pocket_pe::ImportBinding::Ordinal(ordinal) => format!("#{ordinal}"),
            };
            if !imports.iter().any(|import| {
                image.exports.get(&key(&import.binding)).is_some_and(|rva| {
                    image.sections.iter().any(|section| {
                        !section.is_executable()
                            && *rva >= section.virtual_address
                            && *rva - section.virtual_address
                                < section.virtual_size.max(section.data.len() as u32)
                    })
                })
            }) {
                continue;
            }
            let base = if let Some(module) = ctx.kernel.module_by_name(&dll) {
                module.base
            } else {
                let base = load_resource_module(&mut ctx, &dll)?.ok_or_else(|| {
                    KernelError::Loader(format!("Cannot load static DLL data imports from {dll}"))
                })?;
                // The mapper retains an explicit LoadLibrary reference by default.
                // The main executable's imports instead pin this module until exit.
                if let Some(module) = ctx.kernel.modules.iter_mut().find(|m| m.base == base) {
                    module.refcount = 0;
                }
                base
            };
            if !ctx.kernel.static_module_roots.contains(&base) {
                ctx.kernel.static_module_roots.push(base);
            }
            for import in imports {
                if let Some(address) = ctx.kernel.dynamic_exports[&base].get(&key(&import.binding))
                {
                    bindings.push((import.iat_va, *address));
                }
            }
        }
        if bindings.is_empty() {
            return Ok(None);
        }
        for (slot, address) in bindings {
            ctx.cpu.write_mem(slot, &address.to_le_bytes())?;
        }
        let cleanup: Vec<_> = ctx
            .kernel
            .modules
            .iter()
            .filter(|m| !m.attached)
            .map(|m| m.base)
            .collect();
        if cleanup.is_empty() {
            return Ok(None);
        }
        let sequence = cleanup.iter().rev().copied().collect();
        let frame = GuestCallFrame {
            args: [
                ctx.arg_u32(0)?,
                ctx.arg_u32(1)?,
                ctx.arg_u32(2)?,
                ctx.arg_u32(3)?,
            ],
            lr: ctx.cpu.read_reg(ArmReg::Lr)?,
            sp: ctx.cpu.read_reg(ArmReg::Sp)?,
        };
        ctx.cpu.add_code_hook(STATIC_DLL_ATTACH_RETURN_VA)?;
        let pending = pocket_kernel::ModuleAttachFrame {
            detaching: false,
            base: 0,
            thunk: STATIC_DLL_ATTACH_RETURN_VA,
            thread: ctx.kernel.current_thread,
            frame,
            sequence,
            cleanup,
            completed: vec![],
            result: 1,
            error: None,
        };
        advance_module_callback(&mut ctx, pending)?
    };
    match outcome {
        DispatchOutcome::JumpTo(entry) => Ok(Some(entry)),
        DispatchOutcome::ReturnedR0(1) => Ok(None),
        _ => Err(KernelError::Loader(
            "Static DLL process attach failed".into(),
        )),
    }
}

pub(super) fn begin_module_attach(
    ctx: &mut CallCtx<'_>,
    base: u32,
) -> Result<DispatchOutcome, KernelError> {
    let mut closure = std::collections::HashSet::new();
    let mut pending = vec![base];
    while let Some(current) = pending.pop() {
        if !closure.insert(current) {
            continue;
        }
        if let Some(module) = ctx
            .kernel
            .modules
            .iter()
            .find(|module| module.base == current)
        {
            pending.extend(&module.dependencies);
        }
    }
    let cleanup: Vec<_> = ctx
        .kernel
        .modules
        .iter()
        .filter(|module| closure.contains(&module.base) && !module.attached)
        .map(|module| module.base)
        .collect();
    let mut sequence = cleanup.clone();
    sequence.reverse();
    let frame = GuestCallFrame {
        args: [
            ctx.arg_u32(0)?,
            ctx.arg_u32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        ],
        lr: ctx.cpu.read_reg(ArmReg::Lr)?,
        sp: ctx.cpu.read_reg(ArmReg::Sp)?,
    };
    advance_module_callback(
        ctx,
        pocket_kernel::ModuleAttachFrame {
            detaching: false,
            base,
            thunk: ctx.thunk.thunk_va,
            thread: ctx.kernel.current_thread,
            frame,
            sequence,
            cleanup,
            completed: vec![],
            result: base,
            error: None,
        },
    )
}

/// CE has no static TLS restriction: any valid DLL can suppress thread callbacks.
pub(super) fn disable_thread_library_calls(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    if ctx
        .kernel
        .modules
        .iter()
        .any(|module| module.handle == handle)
    {
        // Shift's Maestro DLL tears down shared audio tables on any non-attach
        // notification. Honoring its opt-out prevents dangling lookup tables.
        ctx.kernel.disabled_dll_thread_notifications.insert(handle);
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    if handle != ctx.kernel.image_base && ctx.kernel.dynamic_exports.contains_key(&handle) {
        // HLE DLLs have no guest DllMain to notify.
        return Ok(DispatchOutcome::ReturnedR0(1));
    }
    set_thread_error(ctx, ERROR_INVALID_HANDLE);
    Ok(DispatchOutcome::ReturnedR0(0))
}

pub(crate) fn free_library(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if let Some(outcome) = finish_module_attach(ctx)? {
        return Ok(outcome);
    }
    let base = ctx.arg_u32(0)?;
    let Some(module) = ctx
        .kernel
        .modules
        .iter_mut()
        .find(|module| module.base == base)
    else {
        if base != ctx.kernel.image_base && ctx.kernel.dynamic_exports.contains_key(&base) {
            return Ok(DispatchOutcome::ReturnedR0(1));
        }
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    if module.refcount == 0 {
        set_thread_error(ctx, ERROR_INVALID_HANDLE);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    module.refcount -= 1;
    collect_runtime_modules(ctx, base, 1)
}

/// Complete the ordinary detach continuation before retiring its caller. The
/// saved module frame already preserves the exit code across callbacks/checkpoints.
pub(super) fn free_library_and_exit_thread(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    match free_library(ctx)? {
        DispatchOutcome::ReturnedR0(_) => {
            let code = ctx.arg_u32(1)?;
            ctx.cpu.write_reg(ArmReg::R0, code)?;
            exit_thread(ctx)
        }
        outcome => Ok(outcome),
    }
}

/// The same detach transaction handles the last API-provider lease and FreeLibrary.
pub(super) fn collect_runtime_modules(
    ctx: &mut CallCtx<'_>,
    base: u32,
    result: u32,
) -> Result<DispatchOutcome, KernelError> {
    let cleanup = ctx.kernel.unreachable_runtime_modules();
    let sequence = cleanup.clone(); // pop visits reverse initialization order.
    let frame = GuestCallFrame {
        args: [
            ctx.arg_u32(0)?,
            ctx.arg_u32(1)?,
            ctx.arg_u32(2)?,
            ctx.arg_u32(3)?,
        ],
        lr: ctx.cpu.read_reg(ArmReg::Lr)?,
        sp: ctx.cpu.read_reg(ArmReg::Sp)?,
    };
    advance_module_callback(
        ctx,
        pocket_kernel::ModuleAttachFrame {
            detaching: true,
            base,
            thunk: ctx.thunk.thunk_va,
            thread: ctx.kernel.current_thread,
            frame,
            sequence,
            cleanup,
            completed: vec![],
            result,
            error: None,
        },
    )
}

pub(super) fn unload_module(ctx: &mut CallCtx<'_>, base: u32) -> Result<(), KernelError> {
    ctx.kernel.unload_runtime_module(ctx.cpu, base)
}

pub(super) fn advance_module_callback(
    ctx: &mut CallCtx<'_>,
    mut pending: pocket_kernel::ModuleAttachFrame,
) -> Result<DispatchOutcome, KernelError> {
    while let Some(base) = pending.sequence.pop() {
        let Some(module) = ctx
            .kernel
            .modules
            .iter_mut()
            .find(|module| module.base == base)
        else {
            continue;
        };
        let entry = module.image_entry;
        if entry == 0 {
            if !pending.detaching {
                module.attached = true;
                pending.completed.push(base);
            }
            continue;
        }
        if pending.detaching && !module.attached {
            continue;
        }
        pending.base = base;
        ctx.cpu.write_reg(ArmReg::R0, base)?;
        ctx.cpu
            .write_reg(ArmReg::R1, u32::from(!pending.detaching))?;
        ctx.cpu.write_reg(ArmReg::R2, 0)?;
        ctx.cpu.write_reg(ArmReg::Lr, pending.thunk)?;
        ctx.kernel.module_attach_frames.push(pending);
        return Ok(DispatchOutcome::JumpTo(entry));
    }
    if pending.detaching {
        for base in pending.cleanup.iter().rev() {
            unload_module(ctx, *base)?;
        }
    }
    for (register, value) in [ArmReg::R0, ArmReg::R1, ArmReg::R2, ArmReg::R3]
        .into_iter()
        .zip(pending.frame.args.iter().copied())
    {
        ctx.cpu.write_reg(register, value)?;
    }
    ctx.cpu.write_reg(ArmReg::Lr, pending.frame.lr)?;
    ctx.cpu.write_reg(ArmReg::Sp, pending.frame.sp)?;
    if let Some(error) = pending.error {
        set_thread_error(ctx, error);
    }
    Ok(DispatchOutcome::ReturnedR0(pending.result))
}

pub(super) fn finish_module_attach(
    ctx: &mut CallCtx<'_>,
) -> Result<Option<DispatchOutcome>, KernelError> {
    let sp = ctx.cpu.read_reg(ArmReg::Sp)?;
    let Some(index) = callback_frame_index(
        &ctx.kernel.module_attach_frames,
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        sp,
        |f| (f.thread, f.thunk, f.frame.sp),
    ) else {
        return Ok(None);
    };
    let mut pending = ctx.kernel.module_attach_frames.remove(index);
    if pending.detaching {
        if let Some(module) = ctx
            .kernel
            .modules
            .iter_mut()
            .find(|module| module.base == pending.base)
        {
            module.attached = false;
        }
    }
    if !pending.detaching {
        if ctx.cpu.read_reg(ArmReg::R0)? != 0 {
            if let Some(module) = ctx
                .kernel
                .modules
                .iter_mut()
                .find(|module| module.base == pending.base)
            {
                module.attached = true;
            }
            pending.completed.push(pending.base);
        } else {
            // Roll back only successful new attaches; existing dependencies survive.
            pending.detaching = true;
            pending.error = Some(1114);
            pending.result = 0;
            pending.sequence = pending.completed.clone();
        }
    }
    Ok(Some(advance_module_callback(ctx, pending)?))
}

/// Load a native DLL or a resource satellite from the guest filesystem.
/// Native DLLs receive relocation, IAT binding and a PROCESS_ATTACH callback.
pub(super) fn load_resource_module(
    ctx: &mut CallCtx<'_>,
    request: &str,
) -> Result<Option<u32>, KernelError> {
    load_resource_module_mode(ctx, request, ModuleLoadMode::Executable)
}

fn load_resource_module_mode(
    ctx: &mut CallCtx<'_>,
    request: &str,
    mode: ModuleLoadMode,
) -> Result<Option<u32>, KernelError> {
    let Some(host_path) = ctx.kernel.find_module_file(request) else {
        log::debug!("LoadLibraryW({request:?}): no host file found");
        set_thread_error(ctx, 126);
        return Ok(None);
    };
    let base = match map_resource_module_mode(ctx, &host_path, request, mode)? {
        Some(base) => base,
        None => return Ok(None),
    };
    // Windows Mobile 5+ MUI: a resource-only satellite named
    // `<module>.<langhex>.mui` next to the DLL carries the localized
    // STRING/MENU/DIALOG/WAVE resources, and the OS loader attaches it
    // to the base DLL automatically. Bubble Breaker ships all its text
    // that way (`bbcbres.dll.0409.mui` / `.0419.mui`), so without this
    // the guest's `LoadStringW` finds nothing and the menu draws empty.
    // Each satellite becomes its own resource scope; the global
    // fallback in `lookup_resource` then finds the strings.
    load_mui_satellites(ctx, &host_path, base);
    Ok(Some(base))
}

/// Map the `<langhex>.mui` satellites that belong to `host_path`.
/// Language-neutral English (0409) is mapped first so it wins the
/// fallback scan when several languages ship side by side.
fn load_mui_satellites(ctx: &mut CallCtx<'_>, host_path: &std::path::Path, owner: u32) {
    const NEUTRAL_LANG: &str = "0409";
    let Some(parent) = host_path.parent() else {
        return;
    };
    let Some(file_name) = host_path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    let guest_directory = if ctx.kernel.ce_version.is_some() {
        let path = if owner == 0 {
            &ctx.kernel.module_path
        } else if let Some(module) = ctx.kernel.module_by_handle(owner) {
            &module.guest_path
        } else {
            return;
        };
        let Some((directory, _)) = path.rsplit_once(['\\', '/']) else {
            return;
        };
        Some(directory.to_owned())
    } else {
        None
    };
    let names = match &guest_directory {
        Some(directory) => {
            let path = format!(r"{directory}\");
            ctx.kernel
                .vfs
                .list_dir(&path)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(name, _, directory)| (!directory).then_some(name))
                .collect::<Vec<_>>()
        }
        None => {
            let Ok(entries) = std::fs::read_dir(parent) else {
                return;
            };
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().into_string().ok())
                .collect()
        }
    };
    let mut satellites: Vec<_> = names
        .into_iter()
        .filter(|n| {
            n.len() == file_name.len() + 9
                && n.get(..file_name.len())
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(file_name))
                && n[file_name.len()..].starts_with('.')
                && n[file_name.len() + 5..].eq_ignore_ascii_case(".mui")
                && n[file_name.len() + 1..file_name.len() + 5]
                    .chars()
                    .all(|c| c.is_ascii_hexdigit())
        })
        .collect();
    if satellites.is_empty() {
        return;
    }
    satellites.sort_by_key(|n| {
        let lang = &n[file_name.len() + 1..file_name.len() + 5];
        (lang != NEUTRAL_LANG, lang.to_string())
    });
    for satellite in satellites {
        let (sat_path, request) = if let Some(directory) = &guest_directory {
            let request = format!(r"{directory}\{satellite}");
            let Some(path) = ctx.kernel.vfs.resolve_mounted_file(&request) else {
                continue;
            };
            (path, request)
        } else {
            (parent.join(&satellite), satellite.clone())
        };
        let loaded = if let Some(handle) = ctx
            .kernel
            .module_by_name_including_datafiles(&request)
            .map(|m| m.handle)
        {
            if let Some(module) = ctx.kernel.modules.iter_mut().find(|m| m.handle == handle) {
                module.refcount = module.refcount.saturating_add(1);
            }
            Ok(Some(handle))
        } else {
            map_resource_module(ctx, &sat_path, &request)
        };
        match loaded {
            Ok(Some(handle)) => {
                if let Some(module) = ctx.kernel.modules.iter_mut().find(|m| m.handle == owner) {
                    module.satellites.push(handle);
                }
            }
            Ok(None) => break,
            Err(e) => {
                log::debug!("MUI satellite {satellite}: skipped ({e})");
                break;
            }
        }
    }
}

pub(super) fn map_resource_module(
    ctx: &mut CallCtx<'_>,
    host_path: &std::path::Path,
    request: &str,
) -> Result<Option<u32>, KernelError> {
    map_resource_module_mode(ctx, host_path, request, ModuleLoadMode::Executable)
}

pub(super) fn map_resource_module_mode(
    ctx: &mut CallCtx<'_>,
    host_path: &std::path::Path,
    request: &str,
    mode: ModuleLoadMode,
) -> Result<Option<u32>, KernelError> {
    let mut graph = NativeModuleGraph {
        mode,
        new: Vec::new(),
        order: Vec::new(),
        forwarders: Default::default(),
        paths: Default::default(),
    };
    let next = ctx.kernel.next_module_base;
    let free = ctx.kernel.free_module_bases.clone();
    let mut result = map_resource_module_inner(ctx, host_path, request, true, &mut graph);
    if matches!(result, Ok(Some(_))) {
        // The loader needs each entry page for the attach transaction. Preflight
        // these before callbacks, so insufficient RAM still rolls back cleanly.
        for base in &graph.order {
            let entry = ctx
                .kernel
                .modules
                .iter()
                .find(|module| module.base == *base)
                .map(|module| module.image_entry)
                .unwrap_or(0);
            if entry != 0 {
                if let Err(error) = ctx.cpu.read_mem(entry & !1, 1) {
                    result = Err(error.into());
                    break;
                }
            }
        }
    }
    if matches!(
        &result,
        Err(KernelError::Cpu(
            pocket_cpu::CpuError::ImageOutOfMemory { .. }
        ))
    ) {
        set_thread_error(ctx, 8);
        result = Ok(None);
    }
    if !matches!(result, Ok(Some(_))) {
        for base in graph.new.iter().rev() {
            ctx.kernel.unload_runtime_module(ctx.cpu, *base)?;
        }
        ctx.kernel.next_module_base = next;
        ctx.kernel.free_module_bases = free;
    } else {
        // Dependencies precede importers in initialization and process lifetime order.
        let mut new = std::collections::HashMap::new();
        for module in std::mem::take(&mut ctx.kernel.modules) {
            if graph.new.contains(&module.base) {
                new.insert(module.base, module);
            } else {
                ctx.kernel.modules.push(module);
            }
        }
        for base in graph.order {
            if let Some(module) = new.remove(&base) {
                ctx.kernel.modules.push(module);
            }
        }
    }
    result
}

pub(super) fn map_resource_module_inner(
    ctx: &mut CallCtx<'_>,
    host_path: &std::path::Path,
    request: &str,
    explicit: bool,
    graph: &mut NativeModuleGraph,
) -> Result<Option<u32>, KernelError> {
    let Some(plan) = prepare_module(ctx, host_path, request, graph.mode)? else {
        return Ok(None);
    };
    let Some(reservation) = reserve_module(ctx, &plan, graph.mode) else {
        return Ok(None);
    };
    let image_entry = install_module(ctx, &plan, &reservation, graph.mode)?;
    let ModulePlan {
        slot,
        base,
        image,
        guest_path,
        forwarders,
        executable,
        hle_imports,
        ..
    } = plan;
    let resident = reservation.resident;
    if ctx.kernel.free_module_bases.last() == Some(&slot) {
        ctx.kernel.free_module_bases.pop();
    } else {
        ctx.kernel.next_module_base = slot + MODULE_REGION_STRIDE;
    }
    let name = module_file_name(request);
    log::info!(
        "loaded module {name} from {} at 0x{base:08x} ({} sections, {} resources)",
        host_path.display(),
        image.sections.len(),
        image.resources.len()
    );
    if let Some(table) = executable.then(|| image.ce_function_table(base)).flatten() {
        ctx.kernel
            .image_metadata
            .ce_function_tables
            .insert(base, table);
    }
    ctx.kernel.modules.push(LoadedModule {
        dependencies: Vec::new(),
        attached: false,
        satellites: Vec::new(),
        resident_regions: resident,
        handle: base,
        name,
        guest_path: guest_path.clone(),
        base,
        image_size: image.size_of_image,
        image_entry,
        resources: image.resources,
        refcount: u32::from(explicit),
    });
    graph.new.push(base);
    ctx.kernel.image_metadata.versions.insert(
        base,
        (u32::from(image.subsystem_version.0) << 16) | u32::from(image.subsystem_version.1),
    );
    ctx.kernel.image_metadata.slots.insert(base, slot);
    if graph.mode == ModuleLoadMode::DataFile {
        ctx.kernel.image_metadata.datafiles.insert(base);
    }
    graph.paths.insert(base, host_path.into());
    let forwarded_keys: Vec<_> = forwarders.keys().cloned().collect();
    for (name, target) in forwarders {
        graph.forwarders.insert((base, name), target);
    }
    // Publish exports before following edges, so circular imports can bind
    // addresses without recursively allocating the same DLL again.
    for (_, import) in image
        .imports
        .iter()
        .enumerate()
        .filter(|(index, _)| executable && !hle_imports[*index])
    {
        let dependency = if let Some(module) = ctx.kernel.module_by_name(&import.dll) {
            module.base
        } else {
            let Some(path) = ctx
                .kernel
                .find_module_dependency(&import.dll, host_path, &guest_path)
            else {
                set_thread_error(ctx, 126);
                return Ok(None);
            };
            let Some(dependency) =
                map_resource_module_inner(ctx, &path, &import.dll, false, graph)?
            else {
                return Ok(None);
            };
            dependency
        };
        let key = module_export_key(&import.binding);
        let Some(address) = resolve_graph_export(
            ctx,
            graph,
            dependency,
            &key,
            &mut std::collections::HashSet::new(),
        )?
        else {
            set_thread_error(ctx, 127);
            return Ok(None);
        };
        ctx.cpu.write_mem(import.iat_va, &address.to_le_bytes())?;
        record_dependency(ctx.kernel, base, dependency);
    }
    for key in forwarded_keys {
        if resolve_graph_export(
            ctx,
            graph,
            base,
            &key,
            &mut std::collections::HashSet::new(),
        )?
        .is_none()
        {
            set_thread_error(ctx, 127);
            return Ok(None);
        }
    }
    graph.order.push(base);
    Ok(Some(base))
}

/// Planning validates the PE and assigns addresses before any heap reservation.
/// Keep the ordinal tables and import decisions paired with this image.
struct ModulePlan {
    image: pocket_pe::LoadedImage,
    guest_path: String,
    local_gles: crate::gles_exports::Tables,
    forwarders: std::collections::BTreeMap<String, pocket_pe::ExportForwarder>,
    hle_imports: Vec<bool>,
    section_mappings: Vec<(u32, u32)>,
    slot: u32,
    base: u32,
    executable: bool,
    fixed: bool,
    thunk_base: u32,
    thunk_size: u32,
    copy_helper: u32,
    copy_helper_size: u32,
}

fn prepare_module(
    ctx: &mut CallCtx<'_>,
    host_path: &std::path::Path,
    request: &str,
    mode: ModuleLoadMode,
) -> Result<Option<ModulePlan>, KernelError> {
    let bytes = match std::fs::read(host_path) {
        Ok(bytes) => bytes,
        Err(_) => {
            set_thread_error(ctx, 5);
            return Ok(None);
        }
    };
    let mut image = match pocket_pe::load_bytes(&bytes) {
        Ok(img) => img,
        Err(e) => {
            log::warn!(
                "LoadLibraryW({request:?}): {} is not a PE ({e})",
                host_path.display()
            );
            set_thread_error(ctx, 193);
            return Ok(None);
        }
    };
    let mut local_gles = if mode == ModuleLoadMode::DataFile {
        std::collections::HashMap::new()
    } else {
        crate::gles_exports::local_tables(host_path, &image).map_err(KernelError::Loader)?
    };
    for (dll, table) in &local_gles {
        if ctx
            .kernel
            .gles_local_ordinals
            .get(dll)
            .is_some_and(|active| active != table)
        {
            return Err(KernelError::Loader(format!(
                "Conflicting companion GLES ordinal profiles: {dll}"
            )));
        }
    }
    for (dll, table) in &ctx.kernel.gles_local_ordinals {
        local_gles
            .entry(dll.clone())
            .or_insert_with(|| table.clone());
    }
    let slot = ctx
        .kernel
        .free_module_bases
        .last()
        .copied()
        .unwrap_or(ctx.kernel.next_module_base);
    if slot
        .checked_add(MODULE_REGION_STRIDE)
        .is_none_or(|end| end > MODULE_REGION_END)
    {
        log::warn!("LoadLibraryW({request:?}): module region exhausted");
        set_thread_error(ctx, 8);
        return Ok(None);
    }
    let executable = mode != ModuleLoadMode::DataFile
        && (image.entry_point != 0 || !image.exports.is_empty() || !image.imports.is_empty());
    let fixed = executable
        && !pocket_pe::runtime_module_has_relocations(&image, &bytes)
            .map_err(|e| KernelError::Loader(e.to_string()))?;
    let base = if fixed { image.image_base } else { slot };
    if base < 0x10000 || base & 0xfff != 0 || base.checked_add(MODULE_REGION_STRIDE).is_none() {
        set_thread_error(ctx, 193);
        return Ok(None);
    }
    let forwarders = if executable {
        pocket_pe::export_forwarders(&image, &bytes)
            .map_err(|e| KernelError::Loader(e.to_string()))?
    } else {
        Default::default()
    };
    if mode == ModuleLoadMode::DataFile {
        // Passive handles own resource bytes, not the ROM module's executable
        // code or its separately addressed RAM globals. Resources may live in
        // any section, so select by actual resource ranges rather than names.
        image.sections.retain(|section| {
            image.resources.iter().any(|resource| {
                resource
                    .data_rva
                    .checked_sub(section.virtual_address)
                    .is_some_and(|offset| {
                        offset
                            .checked_add(resource.size)
                            .is_some_and(|end| end <= section.data.len() as u32)
                    })
            })
        });
    }
    let guest_path = ctx.kernel.vfs.guest_path_for_file(request, host_path);
    let hle_imports: Vec<_> = image
        .imports
        .iter()
        .map(|import| {
            crate::pms_sms::owns_import(import)
                || runtime_hle_dll(&import.dll)
                    && !((legacy_native_winsock(ctx.kernel, &import.dll)
                        || crate::ole_automation::legacy_native_typelib(ctx.kernel, import)
                        || import.dll.eq_ignore_ascii_case("zlib.dll")
                        || import.dll.eq_ignore_ascii_case("htcsensorsdk.dll"))
                        && (ctx.kernel.module_by_name(&import.dll).is_some()
                            || ctx
                                .kernel
                                .find_module_dependency(&import.dll, host_path, &guest_path)
                                .is_some()))
        })
        .collect();
    // Fixed ROM modules can be adjacent, leaving no space after the image.
    // Keep host-generated code in the slot already owned by this module.
    let thunk_base = if fixed {
        slot
    } else {
        base + pocket_cpu::round_up_to_page(image.size_of_image)
    };
    let import_bytes = (image.imports.len() as u32).saturating_mul(pocket_kernel::THUNK_STRIDE);
    let copy_helper_size =
        if executable && ctx.cpu.arch() == pocket_cpu::Arch::Arm && import_bytes != 0 {
            pocket_kernel::native_thunks::SMALL_COPY_HELPER_BYTES
        } else {
            0
        };
    let copy_helper = thunk_base + import_bytes;
    let thunk_size = pocket_cpu::round_up_to_page(import_bytes.saturating_add(copy_helper_size));
    if image.size_of_image > MODULE_REGION_STRIDE
        || thunk_base
            .checked_add(thunk_size)
            .is_none_or(|end| end > slot + MODULE_REGION_STRIDE)
    {
        log::warn!("LoadLibraryW({request:?}): image exceeds module slot");
        set_thread_error(ctx, 193);
        return Ok(None);
    }
    if executable {
        if ctx.cpu.arch() != pocket_cpu::Arch::Arm
            || !matches!(
                image.machine,
                pocket_pe::machine::ARM | pocket_pe::machine::THUMB | pocket_pe::machine::ARMNT
            )
        {
            log::warn!("LoadLibraryW({request:?}): runtime machine is not supported");
            set_thread_error(ctx, 193);
            return Ok(None);
        }
        if let Err(error) = pocket_pe::prepare_runtime_module(&mut image, &bytes, base) {
            log::warn!("LoadLibraryW({request:?}): {error}");
            set_thread_error(ctx, 193);
            return Ok(None);
        }
        image.bind_sdl_gapi_activation(pocket_kernel::SDL_GAPI_ACTIVATE_VA);
    }
    let section_mappings = match image.section_mappings_at(base, fixed) {
        Ok(mappings)
            if image.size_of_image <= MODULE_REGION_STRIDE
                && mappings
                    .iter()
                    .map(|(_, size)| u64::from(*size))
                    .sum::<u64>()
                    <= u64::from(MODULE_REGION_STRIDE) =>
        {
            mappings
        }
        _ => {
            log::warn!("LoadLibraryW({request:?}): invalid image bounds");
            set_thread_error(ctx, 193);
            return Ok(None);
        }
    };

    Ok(Some(ModulePlan {
        image,
        guest_path,
        local_gles,
        forwarders,
        hle_imports,
        section_mappings,
        slot,
        base,
        executable,
        fixed,
        thunk_base,
        thunk_size,
        copy_helper,
        copy_helper_size,
    }))
}

struct ModuleReservation {
    resident: Vec<(u32, u32)>,
    arena_regions: Vec<(u32, u32)>,
    lazy: bool,
}

fn reserve_module(
    ctx: &mut CallCtx<'_>,
    plan: &ModulePlan,
    mode: ModuleLoadMode,
) -> Option<ModuleReservation> {
    let ModulePlan {
        executable,
        fixed,
        thunk_base,
        thunk_size,
        ..
    } = *plan;
    let section_mappings = &plan.section_mappings;
    let mut resident: Vec<(u32, u32)> = section_mappings
        .iter()
        .copied()
        .filter(|(_, size)| *size != 0)
        .collect();
    if executable && thunk_size != 0 {
        resident.push((thunk_base, thunk_size));
    }
    // ROM globals can occupy free storage in the process arena. Existing
    // allocations, stacks and other modules still own their ranges exclusively.
    let arena_regions: Vec<_> = if fixed {
        resident
            .iter()
            .copied()
            .filter(|&(start, size)| ctx.kernel.heap.contains_range(start, size))
            .collect()
    } else {
        Vec::new()
    };
    if resident
        .iter()
        .filter(|region| !arena_regions.contains(region))
        .any(|(start, size)| {
            (0..*size).step_by(0x1000).any(|offset| {
                ctx.cpu
                    .check_guest_access(start + offset, 1, Prot::empty())
                    .is_ok()
            })
        })
    {
        set_thread_error(ctx, 487);
        return None;
    }
    let mut reserved = Vec::new();
    for &(start, size) in &arena_regions {
        if !ctx.kernel.heap.reserve_arena_region(start, size) {
            for (base, bytes) in reserved {
                ctx.kernel.heap.release_arena_region(base, bytes);
            }
            set_thread_error(ctx, 487);
            return None;
        }
        reserved.push((start, size));
    }
    let lazy = mode != ModuleLoadMode::Resident && ctx.cpu.supports_image_paging();
    let charge = if lazy {
        if executable && thunk_size != 0 {
            vec![(thunk_base, thunk_size)]
        } else {
            vec![]
        }
    } else {
        resident
            .iter()
            .copied()
            .filter(|region| !arena_regions.contains(region))
            .collect()
    };
    if !ctx.kernel.heap.retain_resident_batch(&charge) {
        for &(start, size) in &arena_regions {
            ctx.kernel.heap.release_arena_region(start, size);
        }
        set_thread_error(ctx, 8);
        return None;
    }

    Some(ModuleReservation {
        resident,
        arena_regions,
        lazy,
    })
}

/// The rollback list contains only new mappings, never borrowed arena pages.
fn install_module(
    ctx: &mut CallCtx<'_>,
    plan: &ModulePlan,
    reservation: &ModuleReservation,
    mode: ModuleLoadMode,
) -> Result<u32, KernelError> {
    let ModulePlan {
        base,
        executable,
        thunk_base,
        thunk_size,
        copy_helper,
        copy_helper_size,
        ..
    } = *plan;
    let image = &plan.image;
    let arena_regions = &reservation.arena_regions;
    let lazy = reservation.lazy;
    let mut mapped = Vec::new();
    let mut image_entry = 0;
    let mapping = (|| -> Result<(), KernelError> {
        for (s, &(address, aligned)) in image.sections.iter().zip(&plan.section_mappings) {
            let prot = if mode == ModuleLoadMode::DataFile {
                Prot::READ
            } else {
                pocket_kernel::image_memory::image_section_protection(
                    image.machine,
                    image.subsystem,
                    s,
                )
            };
            if aligned == 0 {
                continue;
            }
            if arena_regions.contains(&(address, aligned)) {
                // The free arena already supplies a writable mapping. Keep its
                // original heap permissions and account these pages eagerly.
                ctx.cpu.write_mem(address, &vec![0; aligned as usize])?;
                ctx.cpu.write_mem(address, &s.data)?;
                continue;
            }
            if lazy {
                ctx.cpu.map_image_region(
                    address,
                    aligned,
                    prot,
                    &s.data,
                    ctx.kernel.heap.image_page_budget(),
                )?;
            } else {
                ctx.cpu.map_region(address, aligned, prot)?;
            }
            mapped.push((address, aligned));
            if !lazy {
                ctx.cpu.write_mem(address, &s.data)?;
            }
        }
        if executable {
            if thunk_size != 0 {
                ctx.cpu
                    .map_region(thunk_base, thunk_size, Prot::READ | Prot::EXEC)?;
                mapped.push((thunk_base, thunk_size));
                if copy_helper_size != 0 {
                    pocket_kernel::native_thunks::install_small_copy_helper_at(
                        ctx.cpu,
                        copy_helper,
                    )?;
                }
            }
            for (index, import) in image
                .imports
                .iter()
                .enumerate()
                .filter(|(index, _)| plan.hle_imports[*index])
            {
                let address = thunk_base + index as u32 * pocket_kernel::THUNK_STRIDE;
                let friendly_name = match &import.binding {
                    pocket_pe::ImportBinding::Name(name) => Some(name.clone()),
                    pocket_pe::ImportBinding::Ordinal(ordinal) => crate::gles_exports::resolve(
                        &plan.local_gles,
                        &import.dll,
                        *ordinal,
                        ctx.cpu.arch(),
                    ),
                };
                let thunk = pocket_kernel::Thunk {
                    thunk_va: address,
                    iat_va: import.iat_va,
                    dll: import.dll.clone(),
                    binding: import.binding.clone(),
                    friendly_name,
                };
                let native = thunk.friendly_name.as_deref().and_then(|name| {
                    if ctx.cpu.arch() == pocket_cpu::Arch::Mips {
                        pocket_kernel::native_thunks::mips_thunk_for(&import.dll, name)
                    } else if copy_helper_size == 0 {
                        // No local ARM copy helper was allocated in this module's pool.
                        pocket_kernel::native_thunks::native_thunk_for(&import.dll, name)
                    } else {
                        pocket_kernel::native_thunks::native_thunk_with_helper(
                            &import.dll,
                            name,
                            address,
                            copy_helper,
                        )
                    }
                });
                let inline_arithmetic = match thunk.friendly_name.as_deref() {
                    Some(name) if native.is_none() => {
                        pocket_kernel::native_thunks::install_inline_arithmetic64(
                            ctx.cpu,
                            address,
                            &import.dll,
                            name,
                        )?
                    }
                    _ => false,
                };
                if inline_arithmetic {
                    // Owned by the CPU mapping, removed with the DLL thunk range.
                } else if let Some(words) = native {
                    ctx.cpu
                        .write_mem(address, &pocket_kernel::native_thunks::thunk_bytes(&words))?;
                    if let Some(offset) = thunk.friendly_name.as_deref().and_then(|name| {
                        pocket_kernel::native_thunks::hybrid_fallback_offset(&import.dll, name)
                    }) {
                        ctx.cpu.add_code_hook(address + offset)?;
                        ctx.kernel.runtime_thunks.insert(address + offset, thunk);
                    }
                } else {
                    ctx.cpu.write_mem(address, &0xe12f_ff1eu32.to_le_bytes())?; // bx lr
                    ctx.cpu.add_code_hook(address)?;
                    ctx.kernel.runtime_thunks.insert(address, thunk);
                }
                ctx.cpu.write_mem(import.iat_va, &address.to_le_bytes())?;
            }
            let exports = image
                .exports
                .iter()
                .map(|(name, rva)| (name.clone(), base.wrapping_add(*rva)))
                .collect();
            ctx.kernel.dynamic_exports.insert(base, exports);
            if image.entry_point != 0 {
                image_entry = (image.entry_va() & !1)
                    | u32::from(pocket_kernel::image_uses_thumb_entry(ctx.cpu, image)?);
            }
        }
        Ok(())
    })();
    if let Err(error) = mapping {
        for &(start, size) in mapped.iter().rev() {
            ctx.cpu.unmap_region(start, size)?;
        }
        for &(start, size) in &reservation.resident {
            if arena_regions.contains(&(start, size)) {
                ctx.kernel.heap.release_arena_region(start, size);
            } else {
                ctx.kernel.heap.release_resident(start, size);
            }
        }
        ctx.kernel
            .runtime_thunks
            .retain(|address, _| *address < thunk_base || *address >= thunk_base + thunk_size);
        ctx.kernel.dynamic_exports.remove(&base);
        return Err(error);
    }

    Ok(image_entry)
}

pub(super) fn module_export_key(binding: &pocket_pe::ImportBinding) -> String {
    match binding {
        pocket_pe::ImportBinding::Name(name) => name.clone(),
        pocket_pe::ImportBinding::Ordinal(ordinal) => format!("#{ordinal}"),
    }
}

/// Edges are recorded after a provider has successfully resolved. Preserve
/// first-seen order for unloading, including repeated name/ordinal imports.
pub(super) fn record_dependency(kernel: &mut KernelState, base: u32, dependency: u32) {
    let module = kernel
        .modules
        .iter_mut()
        .find(|module| module.base == base)
        .expect("published module owns this import");
    if !module.dependencies.contains(&dependency) {
        module.dependencies.push(dependency);
    }
}

pub(super) fn get_module_file_name_w(
    ctx: &mut CallCtx<'_>,
) -> Result<DispatchOutcome, KernelError> {
    let module = ctx.arg_u32(0)?;
    let dst = ctx.arg_u32(1)?;
    let cap = ctx.arg_u32(2)?;
    let path = ctx
        .kernel
        .module_by_handle(module)
        .filter(|module| !module.guest_path.is_empty())
        .map_or(&ctx.kernel.module_path, |module| &module.guest_path);
    let written = write_wide_str(ctx.cpu, dst, cap, path)?;
    Ok(DispatchOutcome::ReturnedR0(written))
}

pub(super) fn get_command_line_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // We allocate a static guest-readable string the first time we're
    // called and return its VA on every subsequent call.
    if let Some(cached) = ctx.kernel.command_line_cache {
        return Ok(DispatchOutcome::ReturnedR0(cached));
    }
    // CE startup arguments are also passed to WinMain in r2. A shell launch
    // without arguments has an empty command line, not another copy of the
    // module filename (the CRT obtains argv[0] through GetModuleFileNameW).
    let path = ctx.kernel.command_line.clone().unwrap_or_default();
    let bytes_needed = (path.encode_utf16().count() as u32 + 1) * 2;
    let va = match ctx.kernel.heap.alloc(bytes_needed) {
        Some(p) => p,
        None => return Ok(DispatchOutcome::ReturnedR0(0)),
    };
    write_wide_str(ctx.cpu, va, bytes_needed / 2, &path)?;
    ctx.kernel.command_line_cache = Some(va);
    Ok(DispatchOutcome::ReturnedR0(va))
}

pub(super) fn get_proc_address_a(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let module = ctx.arg_u32(0)?;
    let raw_name = ctx.arg_u32(1)?;
    let module = if module == 0 {
        FAKE_MODULE_HANDLE
    } else {
        module
    };
    let name = if raw_name < 0x10000 {
        format!("#{}", raw_name & 0xffff)
    } else {
        read_cstr_string(ctx, raw_name, 256)?
    };
    let address = resolve_dynamic_export(ctx, module, &name);
    if address == 0 {
        let valid = ctx.kernel.dynamic_exports.contains_key(&module)
            || ctx
                .kernel
                .modules
                .iter()
                .any(|loaded| loaded.handle == module);
        set_thread_error(ctx, if valid { 127 } else { ERROR_INVALID_HANDLE });
    }
    log::debug!("GetProcAddressA(0x{module:08x}, {name:?}) -> 0x{address:08x}");
    Ok(DispatchOutcome::ReturnedR0(address))
}

/// `FARPROC GetProcAddressW(HMODULE hModule, LPCWSTR lpProcName)`
/// Resolves both HLE system exports and relocated native DLL exports.
pub(super) fn get_proc_address_w(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let module = ctx.arg_u32(0)?;
    let name_p = ctx.arg_u32(1)?;
    let module = if module == 0 {
        FAKE_MODULE_HANDLE
    } else {
        module
    };
    let name = if name_p < 0x10000 {
        format!("#{}", name_p & 0xffff)
    } else {
        String::from_utf16_lossy(&read_wstr(ctx, name_p, 256).unwrap_or_default())
    };
    let address = resolve_dynamic_export(ctx, module, &name);
    if address == 0 {
        let valid = ctx.kernel.dynamic_exports.contains_key(&module)
            || ctx
                .kernel
                .modules
                .iter()
                .any(|loaded| loaded.handle == module);
        set_thread_error(ctx, if valid { 127 } else { ERROR_INVALID_HANDLE });
    }
    log::debug!("GetProcAddressW(0x{module:08x}, {name:?}) -> 0x{address:08x}");
    Ok(DispatchOutcome::ReturnedR0(address))
}

pub(super) fn resolve_dynamic_export(ctx: &CallCtx<'_>, module: u32, name: &str) -> u32 {
    // Image WS2 ordinals and native exports are module-local. In particular,
    // a missing ordinal must not resolve to an unrelated OLE32 export.
    if (module == pocket_kernel::WS2_MODULE_HANDLE
        && ctx.kernel.gles_local_ordinals.contains_key("ws2.dll"))
        || ctx
            .kernel
            .modules
            .iter()
            .any(|loaded| loaded.handle == module)
    {
        return ctx
            .kernel
            .dynamic_exports
            .get(&module)
            .and_then(|exports| exports.get(name))
            .copied()
            .unwrap_or(0);
    }
    ctx.kernel
        .dynamic_exports
        .get(&module)
        .and_then(|exports| exports.get(name).copied())
        .or_else(|| {
            ctx.kernel
                .dynamic_exports
                .get(&module)
                .and_then(|exports| exports.get(&name.to_ascii_lowercase()).copied())
        })
        .or_else(|| {
            if module == FAKE_MODULE_HANDLE {
                ctx.kernel
                    .dynamic_exports
                    .get(&FAKE_MODULE_HANDLE)
                    .and_then(|exports| exports.get(name).copied())
                    .or_else(|| {
                        ctx.kernel
                            .dynamic_exports
                            .get(&FAKE_MODULE_HANDLE)
                            .and_then(|exports| exports.get(&name.to_ascii_lowercase()).copied())
                    })
            } else {
                None
            }
        })
        .or_else(|| {
            ctx.kernel
                .dynamic_exports
                .get(&pocket_kernel::OLE32_MODULE_HANDLE)
                .and_then(|exports| exports.get(name).copied())
                .or_else(|| {
                    ctx.kernel
                        .dynamic_exports
                        .get(&pocket_kernel::OLE32_MODULE_HANDLE)
                        .and_then(|exports| exports.get(&name.to_ascii_lowercase()).copied())
                })
        })
        .unwrap_or_else(|| {
            if name.eq_ignore_ascii_case("InitCommonControlsEx") {
                0xF000_0010
            } else {
                0
            }
        })
}

#[cfg(test)]
mod binding_key_tests {
    use super::*;
    use pocket_pe::ImportBinding;

    #[test]
    fn provider_keys_preserve_names_and_use_hash_prefixed_ordinals() {
        for name in ["FunctionW", "functionW", "#18", "ord 18"] {
            assert_eq!(module_export_key(&ImportBinding::Name(name.into())), name);
        }
        assert_eq!(module_export_key(&ImportBinding::Ordinal(18)), "#18");
        assert_eq!(
            module_export_key(&ImportBinding::Ordinal(u16::MAX)),
            "#65535"
        );
    }
}
