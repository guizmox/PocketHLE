//! Passive images and forwarded exports use the ordinary loader transaction.
use super::*;
pub(super) fn process_version(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let id = ctx.arg_u32(0)?;
    // CE6 accepts HMODULE as well as a process identifier (GetDllVersion).
    let version = if id == 0
        || id == PROCESS_INSTANCE_HANDLE
        || id == ctx.kernel.image_base
        || id == ctx.kernel.object_handles.process_id()
    {
        Some(ctx.kernel.image_metadata.process_version)
    } else if let Some(version) = ctx.kernel.image_metadata.versions.get(&id) {
        Some(*version)
    } else {
        ctx.kernel
            .object_handles
            .process_version(id)
            .map_err(|_| KernelError::SharedState("process domain poisoned"))?
    };
    if let Some(version) = version {
        Ok(DispatchOutcome::ReturnedR0(version))
    } else {
        set_thread_error(ctx, 87);
        Ok(DispatchOutcome::ReturnedR0(0))
    }
}

pub(super) fn load_library_datafile(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let name = String::from_utf16_lossy(&read_wstr(ctx, ptr, 260)?);
    if ptr == 0 || name.is_empty() {
        set_thread_error(ctx, 87);
        return Ok(DispatchOutcome::ReturnedR0(0));
    }
    if let Some(module) = ctx.kernel.module_by_name_including_datafiles(&name) {
        let h = module.handle;
        let module = ctx
            .kernel
            .modules
            .iter_mut()
            .find(|m| m.handle == h)
            .unwrap();
        let Some(refs) = module.refcount.checked_add(1) else {
            set_thread_error(ctx, 8);
            return Ok(DispatchOutcome::ReturnedR0(0));
        };
        module.refcount = refs;
        return Ok(DispatchOutcome::ReturnedR0(h));
    }
    let Some(path) = ctx.kernel.find_module_file(&name) else {
        set_thread_error(ctx, 126);
        return Ok(DispatchOutcome::ReturnedR0(0));
    };
    let base = map_resource_module_mode(ctx, &path, &name, ModuleLoadMode::DataFile)?;
    if let Some(base) = base {
        ctx.kernel
            .modules
            .iter_mut()
            .find(|m| m.base == base)
            .unwrap()
            .attached = true;
    }
    Ok(DispatchOutcome::ReturnedR0(base.unwrap_or(0)))
}
pub(super) fn resolve_graph_export(
    ctx: &mut CallCtx<'_>,
    graph: &mut NativeModuleGraph,
    base: u32,
    key: &str,
    seen: &mut std::collections::HashSet<(u32, String)>,
) -> Result<Option<u32>, KernelError> {
    if let Some(address) = ctx
        .kernel
        .dynamic_exports
        .get(&base)
        .and_then(|e| e.get(key))
        .copied()
    {
        return Ok(Some(address));
    }
    if seen.len() >= 64 || !seen.insert((base, key.into())) {
        return Ok(None);
    }
    let Some(target) = graph.forwarders.get(&(base, key.into())).cloned() else {
        return Ok(None);
    };
    let Some(path) = graph.paths.get(&base).cloned() else {
        return Ok(None);
    };
    let target_key = match &target.binding {
        pocket_pe::ImportBinding::Name(n) => n.clone(),
        pocket_pe::ImportBinding::Ordinal(o) => format!("#{o}"),
    };
    // HLE exports already published by the common import builder are providers,
    // not native DLLs to execute. No missing function is replaced by a success thunk.
    let system = runtime_hle_dll(&target.dll) && ctx.kernel.module_by_name(&target.dll).is_none();
    let address = if system {
        let owner = match target.dll.as_str() {
            "coredll.dll" | "oleaut32.dll" | "mmtimer.dll" | "winmm.dll" | "imgdecmp.dll" => {
                Some(FAKE_MODULE_HANDLE)
            }
            "ole32.dll" => Some(pocket_kernel::OLE32_MODULE_HANDLE),
            "commctrl.dll" => Some(0x10000002),
            "gx.dll" => Some(0x10000001),
            "aygshell.dll" => Some(pocket_kernel::AYGSHELL_MODULE_HANDLE),
            "ws2.dll" => Some(pocket_kernel::WS2_MODULE_HANDLE),
            "winsock.dll" => Some(pocket_kernel::WINSOCK_MODULE_HANDLE),
            "wininet.dll" => Some(pocket_kernel::WININET_MODULE_HANDLE),
            "toolhelp.dll" => Some(pocket_kernel::TOOLHELP_MODULE_HANDLE),
            "hss.dll" => Some(pocket_kernel::HSS_MODULE_HANDLE),
            "htcsensorsdk.dll" => Some(pocket_kernel::HTCSENSOR_MODULE_HANDLE),
            dll => gles_module_handle(dll),
        };
        let published = owner
            .and_then(|m| ctx.kernel.dynamic_exports.get(&m))
            .and_then(|e| e.get(&target_key))
            .copied();
        // Module-local provider thunks remain pinned through a dependency edge.
        let address = published.or_else(|| {
            ctx.kernel
                .runtime_thunks
                .values()
                .find(|t| {
                    t.dll.eq_ignore_ascii_case(&target.dll)
                        && (t.binding == target.binding
                            || t.friendly_name.as_deref() == Some(target_key.as_str()))
                })
                .map(|t| t.thunk_va)
        });
        if let Some(address) = address {
            let dependency = ctx
                .kernel
                .modules
                .iter()
                .find(|m| {
                    m.base != base
                        && m.resident_regions.iter().any(|(s, n)| {
                            address >= *s && u64::from(address) < u64::from(*s) + u64::from(*n)
                        })
                })
                .map(|m| m.base);
            if let Some(dependency) = dependency {
                let m = ctx
                    .kernel
                    .modules
                    .iter_mut()
                    .find(|m| m.base == base)
                    .unwrap();
                if !m.dependencies.contains(&dependency) {
                    m.dependencies.push(dependency);
                }
            }
        }
        address
    } else {
        let dependency = if let Some(m) = ctx.kernel.module_by_name(&target.dll) {
            m.base
        } else {
            let Some(owner) = ctx.kernel.module_by_handle(base) else {
                return Ok(None);
            };
            let Some(file) =
                ctx.kernel
                    .find_module_dependency(&target.dll, &path, &owner.guest_path)
            else {
                return Ok(None);
            };
            let Some(h) = map_resource_module_inner(ctx, &file, &target.dll, false, graph)? else {
                return Ok(None);
            };
            h
        };
        if dependency == base && target_key == key {
            return Ok(None);
        }
        let address = resolve_graph_export(ctx, graph, dependency, &target_key, seen)?;
        if address.is_some() {
            let owner = ctx
                .kernel
                .modules
                .iter_mut()
                .find(|m| m.base == base)
                .unwrap();
            if dependency != base && !owner.dependencies.contains(&dependency) {
                owner.dependencies.push(dependency);
            }
        }
        address
    };
    if let Some(address) = address {
        ctx.kernel
            .dynamic_exports
            .entry(base)
            .or_default()
            .insert(key.into(), address);
    }
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{dummy_thunk, fresh_kernel, loader_fixture_dll, scanf_cpu};
    use super::*;
    use pocket_cpu::Cpu;
    fn set32(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn forwarder(target: &str) -> Vec<u8> {
        let mut bytes = loader_fixture_dll(None);
        set32(&mut bytes, 0xc28, 0x18b0);
        bytes[0xcb0..0xcb0 + target.len()].copy_from_slice(target.as_bytes());
        bytes
    }
    #[test]
    fn forwarded_names_and_ordinals_resolve_and_keep_the_provider_alive() {
        let dir = tempfile::tempdir().unwrap();
        for (root, target) in [("named", "leaf.Value"), ("ordinal", "leaf.#2")] {
            std::fs::write(dir.path().join("leaf.dll"), loader_fixture_dll(None)).unwrap();
            let path = dir.path().join(format!("{root}.dll"));
            std::fs::write(&path, forwarder(target)).unwrap();
            let mut cpu = scanf_cpu();
            let mut kernel = fresh_kernel();
            let thunk = dummy_thunk();
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk,
            };
            let base = map_resource_module(&mut ctx, &path, root).unwrap().unwrap();
            let leaf = ctx.kernel.module_by_name("leaf.dll").unwrap().base;
            assert_eq!(ctx.kernel.dynamic_exports[&base]["Helper"], leaf + 0x1018);
            assert_eq!(ctx.kernel.dynamic_exports[&base]["#1"], leaf + 0x1018);
            assert!(ctx
                .kernel
                .module_by_handle(base)
                .unwrap()
                .dependencies
                .contains(&leaf));
        }
    }
    #[test]
    fn forwarder_cycles_and_missing_targets_roll_back_the_whole_graph() {
        let dir = tempfile::tempdir().unwrap();
        for target in ["missing.Value", "cycle.Helper"] {
            let path = dir.path().join("root.dll");
            std::fs::write(&path, forwarder(target)).unwrap();
            std::fs::write(dir.path().join("cycle.dll"), forwarder("root.Helper")).unwrap();
            let mut cpu = scanf_cpu();
            let mut kernel = fresh_kernel();
            let thunk = dummy_thunk();
            let next = kernel.next_module_base;
            let mut ctx = CallCtx {
                cpu: &mut cpu,
                kernel: &mut kernel,
                thunk: &thunk,
            };
            assert_eq!(
                map_resource_module(&mut ctx, &path, "root.dll").unwrap(),
                None
            );
            assert!(ctx.kernel.modules.is_empty());
            assert!(ctx.kernel.image_metadata.slots.is_empty());
            assert_eq!(ctx.kernel.next_module_base, next);
            assert!(ctx
                .cpu
                .check_guest_access(next + 0x1000, 4, Prot::READ)
                .is_err());
        }
    }
    #[test]
    fn passive_images_skip_imports_and_rom_dlls_use_a_recyclable_pool_slot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rom.dll");
        let mut bytes = loader_fixture_dll(Some(("absent.dll", "Missing")));
        set32(&mut bytes, 0x98 + 28, 0x41000000);
        set32(&mut bytes, 0x98 + 136, 0);
        set32(&mut bytes, 0x98 + 140, 0);
        std::fs::write(&path, &bytes).unwrap();
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let base = map_resource_module_mode(&mut ctx, &path, "rom.dll", ModuleLoadMode::DataFile)
            .unwrap()
            .unwrap();
        assert_eq!(ctx.kernel.module_by_handle(base).unwrap().image_entry, 0);
        assert!(ctx.kernel.module_by_name("rom.dll").is_none());
        assert!(ctx
            .cpu
            .check_guest_access(base + 0x1000, 4, Prot::EXEC)
            .is_err());
        assert!(ctx.kernel.dynamic_exports.get(&base).is_none());
        ctx.kernel.unload_runtime_module(ctx.cpu, base).unwrap();
        bytes = loader_fixture_dll(None);
        set32(&mut bytes, 0x98 + 28, 0x41000000);
        set32(&mut bytes, 0x98 + 136, 0);
        set32(&mut bytes, 0x98 + 140, 0);
        std::fs::write(&path, &bytes).unwrap();
        let base = map_resource_module(&mut ctx, &path, "rom.dll")
            .unwrap()
            .unwrap();
        assert_eq!(base, 0x41000000);
        let slot = ctx.kernel.image_metadata.slots[&base];
        assert_ne!(base, slot);
        ctx.kernel.unload_runtime_module(ctx.cpu, base).unwrap();
        assert!(ctx.kernel.free_module_bases.contains(&slot));
    }
    #[test]
    fn fixed_rom_globals_lease_free_arena_bytes_and_return_them_on_unload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("split.dll");
        let mut bytes = loader_fixture_dll(None);
        let base = 0x02fd0000;
        let data: u32 = 0x01f24000;
        set32(&mut bytes, 0x98 + 28, base);
        set32(&mut bytes, 0x98 + 56, 0x4000);
        set32(&mut bytes, 0x98 + 136, 0);
        set32(&mut bytes, 0x98 + 140, 0);
        set32(&mut bytes, 0x178 + 40 + 8, 0x1000);
        set32(&mut bytes, 0x178 + 40 + 12, data.wrapping_sub(base));
        std::fs::write(&path, &bytes).unwrap();
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        cpu.map_region(0x01f20000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        kernel.heap.add_region(0x01f20000, 0x10000);
        let free = kernel.heap.free_bytes();
        let pages = kernel.heap.program_pages();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        for _ in 0..3 {
            let handle = map_resource_module(&mut ctx, &path, "split.dll")
                .unwrap()
                .unwrap();
            assert_eq!(handle, base);
            assert_eq!(ctx.kernel.heap.free_bytes(), free - 0x1000);
            assert_eq!(ctx.cpu.read_u32_le(data).unwrap(), 0);
            assert!(!ctx.kernel.heap.reserve_arena_region(data, 0x1000));
            ctx.cpu.write_mem(data, &123u32.to_le_bytes()).unwrap();
            let saved = ctx.kernel.heap.capture_snapshot();
            assert!(saved.restore(None).is_ok());
            ctx.kernel.unload_runtime_module(ctx.cpu, handle).unwrap();
            assert_eq!(ctx.kernel.heap.free_bytes(), free);
            assert_eq!(ctx.kernel.heap.program_pages(), pages);
            assert!(ctx.cpu.check_guest_access(data, 4, Prot::WRITE).is_ok());
            assert!(ctx
                .cpu
                .check_guest_access(base + 0x1000, 4, Prot::READ)
                .is_err());
        }
        assert!(ctx.kernel.heap.reserve_arena_region(data, 0x1000));
        ctx.cpu.write_mem(data, &456u32.to_le_bytes()).unwrap();
        assert!(map_resource_module(&mut ctx, &path, "split.dll")
            .unwrap()
            .is_none());
        assert_eq!(ctx.cpu.read_u32_le(data).unwrap(), 456);
        assert_eq!(ctx.kernel.heap.free_bytes(), free - 0x1000);
        assert!(ctx.kernel.modules.is_empty());
        ctx.kernel.heap.release_stack(data, 0x1000);
    }

    #[test]
    fn api_provider_keeps_resident_code_until_the_last_handle_closes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("provider.dll");
        std::fs::write(&path, loader_fixture_dll(None)).unwrap();
        let mut cpu = scanf_cpu();
        let mut kernel = fresh_kernel();
        let thunk = dummy_thunk();
        let mut ctx = CallCtx {
            cpu: &mut cpu,
            kernel: &mut kernel,
            thunk: &thunk,
        };
        let base = map_resource_module(&mut ctx, &path, "provider.dll")
            .unwrap()
            .unwrap();
        let h = ctx
            .kernel
            .object_handles
            .create_api_set(*b"TEST", vec![base + 0x1018], vec![0], 32)
            .unwrap();
        ctx.kernel.object_handles.register_api_set(h, 55).unwrap();
        ctx.cpu.write_arg(0, base).unwrap();
        assert_eq!(
            free_library(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert!(ctx.kernel.module_by_handle(base).is_some());
        ctx.cpu.write_arg(0, h).unwrap();
        assert_eq!(
            close_handle(&mut ctx).unwrap(),
            DispatchOutcome::ReturnedR0(1)
        );
        assert!(ctx.kernel.module_by_handle(base).is_none());
        assert!(ctx.cpu.check_guest_access(base, 4, Prot::READ).is_err());
    }
}
