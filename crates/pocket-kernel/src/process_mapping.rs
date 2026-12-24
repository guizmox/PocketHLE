//! Process image layout, import patching and WinCE system pages.
use super::*;

pub(super) struct ImageRegions {
    pub(super) image_memory: std::sync::Arc<image_memory::ImageMemory>,
    pub(super) eager_images: Vec<(u32, u32)>,
    pub(super) slot_alias_mapped: bool,
}

pub(super) struct Imports {
    pub(super) thunks: Vec<Thunk>,
    pub(super) thunk_by_va: HashMap<u32, usize>,
    pub(super) thunk_size: u32,
}

pub(super) fn map_sections(
    cpu: &mut dyn Cpu,
    image: &LoadedImage,
) -> Result<ImageRegions, KernelError> {
    // Reserve image sections; IAT writes and the first guest access page them in.
    let image_memory = std::sync::Arc::new(image_memory::ImageMemory::default());
    let mut eager_images = Vec::new();
    for s in &image.sections {
        let prot = image_memory::image_section_protection(image.machine, image.subsystem, s);
        let aligned = pocket_cpu::round_up_to_page(s.virtual_size.max(s.data.len() as u32));
        if aligned == 0 {
            continue;
        }
        if !cpu.map_image_region(
            image.image_base + s.virtual_address,
            aligned,
            prot,
            &s.data,
            image_memory.clone(),
        )? {
            eager_images.push((image.image_base + s.virtual_address, aligned));
        }
        log::debug!(
            "mapped section {:>8} va=0x{:08x} size=0x{:x} prot={:?}",
            s.name,
            image.image_base + s.virtual_address,
            aligned,
            prot
        );
    }

    // WinCE ARM images also address their process-slot view through
    // low slot-relative pointers during CRT startup.
    //
    // Only worth aliasing when the image is based *above* slot 0.
    // An image based at 0x10000 (the default for Windows Mobile
    // EXEs) already has its sections mapped exactly where the
    // slot-relative view would put them, so the alias would be the
    // identity — and `mem_map` fails outright on the overlap,
    // which is what used to abort the load for any image whose
    // sections reach past 0x30000 (COD2's `.data` alone is 3 MiB).
    let slot_alias_end = SLOT_ALIAS_BASE + SLOT_ALIAS_SIZE;
    let image_overlaps_slot = image.sections.iter().any(|s| {
        let start = image.image_base.saturating_add(s.virtual_address);
        let size = pocket_cpu::round_up_to_page(s.virtual_size.max(s.data.len() as u32));
        start < slot_alias_end && start.saturating_add(size) > SLOT_ALIAS_BASE
    });
    let slot_alias_mapped = !image_overlaps_slot;
    if slot_alias_mapped {
        cpu.map_region(
            SLOT_ALIAS_BASE,
            SLOT_ALIAS_SIZE,
            Prot::READ | Prot::WRITE | Prot::EXEC,
        )?;
        for section in &image.sections {
            let alias = SLOT_ALIAS_BASE.saturating_add(section.virtual_address);
            let size =
                pocket_cpu::round_up_to_page(section.virtual_size.max(section.data.len() as u32));
            if alias >= SLOT_ALIAS_BASE && alias.saturating_add(size) <= slot_alias_end {
                cpu.write_mem(alias, &section.data)?;
            }
        }
    }
    Ok(ImageRegions {
        image_memory,
        eager_images,
        slot_alias_mapped,
    })
}

pub(super) fn map_imports(
    cpu: &mut dyn Cpu,
    image: &LoadedImage,
    slot_alias_mapped: bool,
    ordinal_resolver: &dyn Fn(&str, u16) -> Option<String>,
    dispatcher: &dyn Dispatcher,
) -> Result<Imports, KernelError> {
    // 2. Allocate a thunk pool and patch the IAT to point into it.
    let thunk_count = image.imports.len() as u32;
    let thunk_size = pocket_cpu::round_up_to_page(thunk_count * THUNK_STRIDE).max(0x1000);
    cpu.map_region(THUNK_REGION_BASE, thunk_size, Prot::READ | Prot::EXEC)?;
    // Map the host-managed tick page (read-only from the guest's
    // POV — the host updates it via `cpu.write_mem` between
    // slices). The native `GetTickCount` thunk does a plain
    // `LDR` from this page, so it must be mapped before any
    // guest code runs. Mapping it `READ | WRITE` rather than
    // `READ` only, because Unicorn's `mem_write` on a strictly
    // read-only mapping fails on some host kernels. A separate portion
    // of this page also holds the bounded native copy helper.
    cpu.map_region(
        native_thunks::TICK_PAGE_VA,
        0x1000,
        Prot::READ | Prot::WRITE | Prot::EXEC,
    )?;
    cpu.write_mem(native_thunks::TICK_PAGE_VA, &[0u8; 16])?;
    if cpu.arch() == Arch::Arm {
        native_thunks::install_small_copy_helper(cpu)?;
    }
    let thunks = Vec::with_capacity(image.imports.len());
    let thunk_by_va = HashMap::with_capacity(image.imports.len());
    // Thunk slots that trap into the dispatcher, in ascending
    // address order. Collected rather than hooked one at a time so
    // that contiguous runs can be installed as a single ranged
    // hook — see `install_coalesced_code_hooks`.
    let mut hooked_slots: Vec<u32> = Vec::with_capacity(image.imports.len());
    let mut imports = Imports {
        thunks,
        thunk_by_va,
        thunk_size,
    };
    imports.patch_static(
        cpu,
        image,
        slot_alias_mapped,
        ordinal_resolver,
        dispatcher,
        &mut hooked_slots,
    )?;
    imports.map_dynamic(
        cpu,
        ordinal_resolver,
        dynamic_names(dispatcher),
        &mut hooked_slots,
    )?;
    install_coalesced_code_hooks(cpu, &hooked_slots)?;
    Ok(imports)
}

fn dynamic_names(dispatcher: &dyn Dispatcher) -> Vec<(String, String)> {
    let mut dynamic_exports_to_add = Vec::new();
    for dll in [
        "aygshell.dll",
        "coredll.dll",
        "commctrl.dll",
        "gx.dll",
        "ddraw.dll",
        "libgles_cm.dll",
        "libgles_cl.dll",
        "libegl.dll",
        "libglesv2.dll",
        "hss.dll",
        "htcsensorsdk.dll",
        "ole32.dll",
        "sdlaunch.dll",
        "ws2.dll",
        "wininet.dll",
        "note_prj.dll",
        "toolhelp.dll",
    ]
    .into_iter()
    .chain(device_settings::CPL_MODULES.iter().map(|&(dll, _)| dll))
    .chain(["winsock.dll", "d3dm.dll", "d3dm.com"])
    {
        dynamic_exports_to_add.extend(
            dispatcher
                .dynamic_names(dll)
                .into_iter()
                .map(|name| (dll.to_string(), name)),
        );
    }
    dynamic_exports_to_add
}

fn write_import_address(
    cpu: &mut dyn Cpu,
    image_base: u32,
    iat_va: u32,
    thunk_va: u32,
    slot_alias_mapped: bool,
) -> Result<(), KernelError> {
    let slot_alias_end = SLOT_ALIAS_BASE + SLOT_ALIAS_SIZE;
    let mut iat_bytes = [0u8; 4];
    LittleEndian::write_u32(&mut iat_bytes, thunk_va);
    cpu.write_mem(iat_va, &iat_bytes)?;
    let alias_iat = SLOT_ALIAS_BASE.wrapping_add(iat_va.wrapping_sub(image_base));
    if slot_alias_mapped && (SLOT_ALIAS_BASE..slot_alias_end).contains(&alias_iat) {
        cpu.write_mem(alias_iat, &iat_bytes)?;
    }
    Ok(())
}

fn dynamic_pool_size(dynamic_base: u32, count: usize) -> Result<(u32, u32), KernelError> {
    let pool_overflow = || KernelError::Loader("dynamic export thunk pool is too large".into());
    let code_size = u32::try_from(count)
        .ok()
        .and_then(|slots| slots.checked_mul(THUNK_STRIDE))
        .ok_or_else(pool_overflow)?;
    let dynamic_size = code_size
        .checked_next_multiple_of(0x1000)
        .ok_or_else(pool_overflow)?;
    dynamic_base
        .checked_add(dynamic_size)
        .ok_or_else(pool_overflow)?;
    Ok((code_size, dynamic_size))
}

impl Imports {
    fn patch_static(
        &mut self,
        cpu: &mut dyn Cpu,
        image: &LoadedImage,
        slot_alias_mapped: bool,
        ordinal_resolver: &dyn Fn(&str, u16) -> Option<String>,
        dispatcher: &dyn Dispatcher,
        hooked_slots: &mut Vec<u32>,
    ) -> Result<(), KernelError> {
        let Self {
            thunks,
            thunk_by_va,
            ..
        } = self;

        for (i, imp) in image.imports.iter().enumerate() {
            let thunk_va = THUNK_REGION_BASE + (i as u32) * THUNK_STRIDE;
            let friendly_name = match &imp.binding {
                ImportBinding::Name(n) => Some(n.clone()),
                ImportBinding::Ordinal(o) => ordinal_resolver(&imp.dll, *o),
            };
            // Pure-arithmetic CRT helpers (`__rt_sdiv`, `__adds`,
            // `__stoi`, …) get patched with hand-rolled native ARM /
            // VFP code so the JIT executes them inline with zero
            // callback overhead. Everything else falls back to the
            // original `bx lr` + code-hook path so the dispatcher can
            // service the call from Rust.
            let native_name: Option<&str> = match (&imp.binding, &friendly_name) {
                (_, Some(n)) => Some(n.as_str()),
                (ImportBinding::Name(n), _) => Some(n.as_str()),
                _ => None,
            };
            let native =
                if image.machine == machine::MIPS_R3000 || image.machine == machine::MIPS_R4000 {
                    native_name.and_then(|name| native_thunks::mips_thunk_for(&imp.dll, name))
                } else {
                    native_name.and_then(|n| native_thunks::native_thunk_at(&imp.dll, n, thunk_va))
                };
            let fallback_offset = if native.is_some() {
                native_name.and_then(|name| native_thunks::hybrid_fallback_offset(&imp.dll, name))
            } else {
                None
            };
            // Build the thunk metadata up front so we can query the
            // dispatcher for a constant-return shortcut.
            let thunk = Thunk {
                thunk_va,
                iat_va: imp.iat_va,
                dll: imp.dll.clone(),
                binding: imp.binding.clone(),
                friendly_name,
            };
            // Pure constant-returning stubs (`zero_returning` /
            // `one_returning`) get a `mov r0, #imm; bx lr` patched
            // into the IAT instead of a code hook. That removes the
            // hook + dispatch round-trip on every call — in Derby's
            // hot loop, 33% of API calls (TranslateMessage,
            // TranslateAcceleratorW, DefWindowProcW) hit this path.
            let constant = if native.is_none() && cpu.arch() == Arch::Arm {
                dispatcher
                    .constant_for(&thunk)
                    .and_then(native_thunks::constant_return_thunk)
            } else {
                None
            };
            let inline_arithmetic = match thunk.friendly_name.as_deref() {
                Some(name) if native.is_none() && constant.is_none() => {
                    native_thunks::install_inline_arithmetic64(cpu, thunk_va, &imp.dll, name)?
                }
                _ => false,
            };
            if inline_arithmetic {
                // Register-only helper handled inside the CPU run loop.
            } else if let Some(words) = native.or(constant) {
                let bytes = native_thunks::thunk_bytes(&words);
                cpu.write_mem(thunk_va, &bytes)?;
                if let Some(offset) = fallback_offset {
                    let fallback = thunk_va + offset;
                    cpu.add_code_hook(fallback)?;
                    thunk_by_va.insert(fallback, i);
                }
            } else {
                let mut buf = [0u8; THUNK_STRIDE as usize];
                let stub = return_stub_bytes(cpu.arch());
                for (chunk, bytes) in buf.chunks_exact_mut(8).zip(stub.chunks_exact(8)) {
                    chunk.copy_from_slice(bytes);
                }
                cpu.write_mem(thunk_va, &buf)?;
                hooked_slots.push(thunk_va);
            }
            write_import_address(
                cpu,
                image.image_base,
                imp.iat_va,
                thunk_va,
                slot_alias_mapped,
            )?;
            thunks.push(thunk);
            thunk_by_va.insert(thunk_va, i);
        }
        Ok(())
    }

    fn map_dynamic(
        &mut self,
        cpu: &mut dyn Cpu,
        ordinal_resolver: &dyn Fn(&str, u16) -> Option<String>,
        dynamic_exports_to_add: Vec<(String, String)>,
        hooked_slots: &mut Vec<u32>,
    ) -> Result<(), KernelError> {
        let thunk_size = self.thunk_size;
        let Self {
            thunks,
            thunk_by_va,
            ..
        } = self;
        let dynamic_base = THUNK_REGION_BASE + thunk_size + 0x1000;
        if !dynamic_exports_to_add.is_empty() {
            let (code_size, dynamic_size) =
                dynamic_pool_size(dynamic_base, dynamic_exports_to_add.len())?;
            // Unicorn temporarily lifts RX protection on host writes. Publish
            // the contiguous thunk pool together to avoid a protection change
            // for every export when a CE child process starts.
            let mut thunk_code = Vec::new();
            thunk_code
                .try_reserve_exact(code_size as usize)
                .map_err(|_| {
                    KernelError::Loader("cannot allocate dynamic export thunk code".into())
                })?;
            cpu.map_region(dynamic_base, dynamic_size, Prot::READ | Prot::EXEC)?;
            let return_stub = return_stub_bytes(cpu.arch());
            for (index, (dll, name)) in dynamic_exports_to_add.into_iter().enumerate() {
                let thunk_va = dynamic_base + index as u32 * THUNK_STRIDE;
                // GetProcAddress can resolve CRT helpers by name or ordinal.
                // Match the ARM fast paths used by static imports for hot
                // helpers (Ferrari GT uses the ordinal form).
                let arm_ordinal_name =
                    if cpu.arch() == Arch::Arm && dll.eq_ignore_ascii_case("coredll.dll") {
                        name.strip_prefix('#')
                            .or_else(|| name.strip_prefix("ord:"))
                            .and_then(|ordinal| ordinal.parse().ok())
                            .and_then(|ordinal| ordinal_resolver(&dll, ordinal))
                    } else {
                        None
                    };
                let arm_native_name = arm_ordinal_name.as_deref().unwrap_or(&name);
                let inline_name = if arm_ordinal_name.as_deref() == Some("sqrtf") {
                    "sqrtf"
                } else {
                    &name
                };
                let native = if cpu.arch() == Arch::Mips {
                    native_thunks::mips_thunk_for(&dll, &name).map(|words| (None, words))
                } else if cpu.arch() == Arch::Arm
                    && (native_thunks::hybrid_fallback_offset(&dll, &name).is_some()
                        || (dll.eq_ignore_ascii_case("coredll.dll")
                            && (matches!(name.as_str(), "__i64tod" | "__u64tod")
                                || matches!(
                                    arm_native_name,
                                    "__adds"
                                        | "__subs"
                                        | "__muls"
                                        | "__itos"
                                        | "__stoi"
                                        | "__ll_mul"
                                ))))
                {
                    native_thunks::native_thunk_at(&dll, arm_native_name, thunk_va)
                        .map(|words| (native_thunks::hybrid_fallback_offset(&dll, &name), words))
                } else {
                    None
                };
                if let Some((offset, words)) = native {
                    thunk_code.extend_from_slice(&native_thunks::thunk_bytes(&words));
                    if let Some(offset) = offset {
                        let fallback = thunk_va + offset;
                        cpu.add_code_hook(fallback)?;
                        thunk_by_va.insert(fallback, thunks.len());
                    }
                } else {
                    // This is also the byte sequence of an inline arithmetic
                    // thunk. Its CPU-local hook remains the sole handler.
                    for _ in 0..THUNK_STRIDE as usize / return_stub.len() {
                        thunk_code.extend_from_slice(&return_stub);
                    }
                    if !native_thunks::install_inline_arithmetic64(
                        cpu,
                        thunk_va,
                        &dll,
                        inline_name,
                    )? {
                        hooked_slots.push(thunk_va);
                    }
                }
                thunks.push(Thunk {
                    thunk_va,
                    iat_va: 0,
                    dll,
                    binding: ImportBinding::Name(name.clone()),
                    friendly_name: Some(name),
                });
                thunk_by_va.insert(thunk_va, thunks.len() - 1);
            }
            cpu.write_mem(dynamic_base, &thunk_code)?;
        }
        Ok(())
    }
}

pub(super) fn map_ce_pages(cpu: &mut dyn Cpu) -> Result<(), KernelError> {
    // 5. Map the WinCE kernel trap region. Real WinCE kernels
    //    publish syscall entry points at fixed offsets inside
    //    `0xF000_0000+`. We don't know the exact callsites
    //    coredll routes through this range, so we fill the page
    //    with `bx lr` — any guest jump there returns harmlessly.
    cpu.map_region(KERNEL_TRAP_BASE, KERNEL_TRAP_SIZE, Prot::READ | Prot::EXEC)?;
    let mut trap_page = Vec::with_capacity(KERNEL_TRAP_SIZE as usize);
    let trap_stub = return_stub_bytes(cpu.arch());
    while trap_page.len() < KERNEL_TRAP_SIZE as usize {
        trap_page.extend_from_slice(&trap_stub);
    }
    cpu.write_mem(KERNEL_TRAP_BASE, &trap_page)?;
    // The CE CRT can invoke process termination directly instead of an IAT
    // import. This implicit process API call is decoded before callbacks.
    // Keep compatibility soft returns for the other existing trap hooks.
    for &trap_va in &[CE_TERMINATE_PROCESS_TRAP, 0xF000_F7FC, 0xF000_FFFC] {
        cpu.add_code_hook(trap_va)?;
    }
    if cpu.arch() == pocket_cpu::Arch::Arm && ce_runtime::native_api_sets_requested() {
        cpu.map_region(
            CE6_METHOD_BASE,
            CE6_FIRST_METHOD - CE6_METHOD_BASE,
            Prot::READ | Prot::EXEC,
        )?;
        cpu.add_code_hook_range(CE6_METHOD_BASE, CE6_FIRST_METHOD - 1)?;
    }
    // Install the dedicated process-exit trampoline. The page is
    // already filled with `bx lr`; the run loop checks for hits
    // on this exact address and treats them as a graceful
    // shutdown (== `ExitProcess(0)`). Setting the initial `LR`
    // to this address (below) is what teaches the entry point
    // to come back here when its top-level frame returns.
    cpu.add_code_hook(PROCESS_EXIT_TRAMPOLINE_VA)?;
    cpu.add_code_hook(dll_lifecycle::DLL_NOTIFICATION_RETURN_VA)?;

    // 6. Map the WinCE user-mode kernel data page. Pocket PC
    //    games and the MS C runtime read directly from this
    //    page (`KDataStruct` at `USER_KPAGE = 0xFFFF_C800`) to
    //    look up `lpvTls`, `ahSys[SH_CURTHREAD]`, and
    //    `ahSys[SH_CURPROC]`. Without this mapping any access
    //    crashes the game instantly with `READ_UNMAPPED`.
    cpu.map_region(
        USER_KDATA_PAGE_BASE,
        USER_KDATA_PAGE_SIZE,
        Prot::READ | Prot::WRITE,
    )?;
    let mut kdata_page = vec![0u8; USER_KDATA_PAGE_SIZE as usize];
    // The struct lives at offset 0x800 within the page.
    let struct_off = (USER_KDATA_STRUCT_VA - USER_KDATA_PAGE_BASE) as usize;
    // Field layout at the top of `KDataStruct`:
    //   +0x000  LPVOID lpvTls;          // per-thread TLS array
    //   +0x004  HANDLE ahSys[0];        // SH_WIN32 (unused here)
    //   +0x008  HANDLE ahSys[1];        // SH_CURTHREAD
    //   +0x00C  HANDLE ahSys[2];        // SH_CURPROC
    LittleEndian::write_u32(
        &mut kdata_page[struct_off..struct_off + 4],
        USER_KDATA_TLS_ARRAY_VA,
    );
    cpu.write_mem(USER_KDATA_PAGE_BASE, &kdata_page)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_pool_rounds_only_the_mapping_to_pages() {
        let per_page = 4096 / THUNK_STRIDE;
        for count in [1, per_page - 1, per_page, per_page + 1] {
            let (code, mapping) = dynamic_pool_size(0, count as usize).unwrap();
            assert_eq!(code, count * THUNK_STRIDE);
            assert_eq!(mapping, if count > per_page { 8192 } else { 4096 });
        }
    }
    #[test]
    fn export_pool_rejects_multiplication_rounding_and_address_overflow() {
        assert!(dynamic_pool_size(0, usize::MAX).is_err());
        assert!(dynamic_pool_size(0, (u32::MAX / THUNK_STRIDE) as usize).is_err());
        assert!(dynamic_pool_size(0xffff_f000, 1).is_err());
        assert!(dynamic_pool_size(0xffff_e000, 1).is_ok());
    }
}

pub(super) fn publish_entry_arguments(
    cpu: &mut dyn Cpu,
    heap: &mut Heap,
) -> Result<(), KernelError> {
    // Publish the Windows CE process entry arguments.
    //
    // Unlike desktop Win32 — where the loader jumps to a
    // parameterless entry thunk and the CRT calls
    // `GetCommandLine` itself — the Windows CE loader invokes the
    // EXE entry point *with the four WinMain arguments already in
    // r0-r3*:
    //
    //     WinMainCRTStartup(HINSTANCE hInstance, HINSTANCE hPrev,
    //                       LPWSTR lpCmdLine, int nCmdShow)
    //
    // (see cegcc / mingw32ce `src/mingw/crt3.c`, the CE flavour of
    // mingw's `crt1.c`). CE always hands over a valid pointer for
    // `lpCmdLine` — an empty `L""` when the app was launched
    // without arguments, never NULL.
    //
    // Leaving r0-r3 at zero makes every game whose entry point
    // forwards its arguments straight into `WinMain` crash on the
    // first `wcslen(lpCmdLine)` or `hInstance` resource lookup.
    // Sonic Unleashed does exactly that twelve API calls into its
    // startup, which is why its frame counter never left zero.
    let cmd_line_va = heap.alloc(4).unwrap_or(0);
    if cmd_line_va != 0 {
        cpu.write_mem(cmd_line_va, &[0u8; 4])?;
    }
    cpu.write_reg(ArmReg::R0, PROCESS_INSTANCE_HANDLE)?;
    cpu.write_reg(ArmReg::R1, 0)?;
    cpu.write_reg(ArmReg::R2, cmd_line_va)?;
    cpu.write_reg(ArmReg::R3, SW_SHOWNORMAL)?;
    Ok(())
}
