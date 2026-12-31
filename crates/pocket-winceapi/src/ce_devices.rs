//! CE device-manager boundaries. Reserving a name is distinct from mounting a
//! driver; servicesStart must not receive a fabricated running device handle.
use crate::{CallCtx, Handler, WinCeDispatcher};
use pocket_cpu::{regs::ArmReg, Prot};
use pocket_kernel::{handles::HandleObject, registry::RegistryValue, DispatchOutcome, KernelError};

type Outcome = Result<DispatchOutcome, KernelError>;

pub fn register(d: &mut WinCeDispatcher) {
    for (name, handler) in [
        ("GetPasswordActive", password_active as Handler),
        ("RegisterAFSName", register_name),
        ("DeregisterAFSName", deregister_name),
        ("RegisterAFSEx", register_filesystem),
        ("DeregisterAFS", deregister_filesystem),
        ("ActivateDeviceEx", activate),
        ("PowerOffSystem", suspend),
        ("GwesPowerOffSystem", suspend),
    ] {
        d.register_handler("coredll.dll", name, handler);
    }
}

fn failed(ctx: &mut CallCtx<'_>, error: u32, result: u32) -> Outcome {
    crate::coredll::set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(result))
}

fn password_active(ctx: &mut CallCtx<'_>) -> Outcome {
    Ok(DispatchOutcome::ReturnedR0(u32::from(
        matches!(ctx.kernel.registry.value(r"HKCU\ControlPanel\Password", "Enabled"),Some(RegistryValue::Dword(v)) if v!=0),
    )))
}

fn register_name(ctx: &mut CallCtx<'_>) -> Outcome {
    let pointer = ctx.arg_u32(0)?;
    let Some(name) = crate::guest_memory::text(ctx, pointer, 260)? else {
        return failed(ctx, 87, u32::MAX);
    };
    match ctx
        .kernel
        .object_handles
        .services
        .register_afs(ctx.kernel.object_handles.process_id(), name)
    {
        Ok(index) => Ok(DispatchOutcome::ReturnedR0(index as u32)),
        Err(error) => failed(ctx, error, u32::MAX),
    }
}

fn deregister_name(ctx: &mut CallCtx<'_>) -> Outcome {
    let index = ctx.arg_u32(0)? as i32;
    match ctx
        .kernel
        .object_handles
        .services
        .deregister_afs(ctx.kernel.object_handles.process_id(), index)
    {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(error) => failed(ctx, error, 0),
    }
}

fn register_filesystem(ctx: &mut CallCtx<'_>) -> Outcome {
    let index = ctx.arg_u32(0)? as i32;
    let handle = ctx.arg_u32(1)?;
    let _context = ctx.arg_u32(2)?;
    let version = ctx.arg_u32(3)?;
    let flags = ctx.arg_u32(4)?;
    if let Err(error) = ctx
        .kernel
        .object_handles
        .services
        .afs_owner(ctx.kernel.object_handles.process_id(), index)
    {
        return failed(ctx, error, 0);
    }
    if !matches!(
        ctx.kernel.object_handles.get(handle),
        Some(HandleObject::ApiSet(_))
    ) {
        return failed(ctx, 6, 0);
    }
    if !(1..=4).contains(&version) || flags & !0x1ff != 0 {
        return failed(ctx, 87, 0);
    }
    // udevice/servicesd use a handle-based API server (version 4). Until its
    // filesystem marshalling exists, a registered name is not a mounted FS.
    failed(ctx, 50, 0)
}

fn deregister_filesystem(ctx: &mut CallCtx<'_>) -> Outcome {
    let index = ctx.arg_u32(0)? as i32;
    if let Err(error) = ctx
        .kernel
        .object_handles
        .services
        .afs_owner(ctx.kernel.object_handles.process_id(), index)
    {
        return failed(ctx, error, 0);
    }
    failed(ctx, 1168, 0) // No filesystem provider was mounted at this index.
}

fn readable(ctx: &mut CallCtx<'_>, p: u32, n: u32) -> Result<bool, KernelError> {
    if n == 0 {
        Ok(true)
    } else {
        crate::guest_memory::access(ctx, p, n, Prot::READ)
    }
}
fn activate(ctx: &mut CallCtx<'_>) -> Outcome {
    let key_pointer = ctx.arg_u32(0)?;
    let entries_pointer = ctx.arg_u32(1)?;
    let count = ctx.arg_u32(2)?;
    let _context = ctx.arg_u32(3)?;
    let Some(key) = crate::guest_memory::text(ctx, key_pointer, 260)? else {
        return failed(ctx, 87, 0);
    };
    if key.is_empty() {
        return failed(ctx, 87, 0);
    }
    let key = format!("HKLM\\{key}");
    if count > 1024 || !readable(ctx, entries_pointer, count * 16)? {
        return failed(ctx, 87, 0);
    }
    if count != 0 {
        let entries = ctx.cpu.read_mem(entries_pointer, count * 16)?;
        let mut budget = 8 * 1024 * 1024u32;
        for entry in entries.chunks_exact(16) {
            let words: Vec<_> = entry
                .chunks_exact(4)
                .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
                .collect();
            if crate::guest_memory::text(ctx, words[0], 260)?.is_none() {
                return failed(ctx, 87, 0);
            }
            let (data, size, kind) = (words[1], words[2], words[3]);
            let Some(left) = budget.checked_sub(size) else {
                return failed(ctx, 8, 0);
            };
            budget = left;
            if size > 1024 * 1024 || !readable(ctx, data, size)? {
                return failed(ctx, 87, 0);
            }
            if kind > 11
                || (matches!(kind, 4 | 5) && size != 4)
                || (kind == 11 && size != 8)
                || (matches!(kind, 1 | 2 | 6 | 7) && (size < 2 || size % 2 != 0))
            {
                return failed(ctx, 13, 0);
            }
            if matches!(kind, 1 | 2 | 6 | 7) {
                let bytes = ctx.cpu.read_mem(data, size)?;
                if !bytes.ends_with(&[0, 0])
                    || (kind == 7 && (size < 4 || !bytes.ends_with(&[0, 0, 0, 0])))
                {
                    return failed(ctx, 13, 0);
                }
            }
        }
    }
    if !ctx.kernel.registry.contains_key(&key) {
        return failed(ctx, 2, 0);
    }
    let dll = match ctx.kernel.registry.value(&key, "Dll") {
        Some(RegistryValue::Sz(dll)) if !dll.is_empty() => dll,
        None => return failed(ctx, 2, 0),
        _ => return failed(ctx, 13, 0),
    };
    log::warn!("ActivateDeviceEx({key:?}): CE driver provider {dll:?} is not supported");
    // REGINI initializes the eventual active key. Failed activation must not
    // publish those entries or change the original image's driver settings.
    failed(ctx, 50, 0)
}

pub(crate) fn suspend(ctx: &mut CallCtx<'_>) -> Outcome {
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    let services = &ctx.kernel.object_handles.services;
    if let Some(g) = ctx.kernel.ce_runtime.power_calls.get(&key) {
        if services.suspended_generation() != *g {
            ctx.kernel.ce_runtime.power_calls.remove(&key);
            return Ok(DispatchOutcome::ReturnedR0(0));
        }
    } else {
        let g = ctx.kernel.begin_ce_suspend()?;
        ctx.kernel.ce_runtime.power_calls.insert(key, g);
    }
    Ok(DispatchOutcome::JumpTo(ctx.thunk.thunk_va))
}

#[cfg(all(test, feature = "unicorn-tests"))]
mod native_tests {
    use super::*;
    use pocket_cpu::unicorn::UnicornCpu;
    use pocket_kernel::{FrameAction, FrameHook, InputEvent, Process};
    #[test]
    fn power_off_stops_guest_instructions_until_new_input_and_remains_snapshotable() {
        for binding in [
            pocket_pe::ImportBinding::Name("PowerOffSystem".into()),
            pocket_pe::ImportBinding::Ordinal(296),
            pocket_pe::ImportBinding::Name("SetSystemPowerState".into()),
        ] {
            run_suspend(binding);
        }
    }

    fn run_suspend(binding: pocket_pe::ImportBinding) {
        let mut cpu = UnicornCpu::new().unwrap();
        let mut d = WinCeDispatcher::new();
        let mut code = vec![0u8; 4096];
        for (i, word) in [
            0xe1a0400eu32,
            0xe3a00000,
            0xe3a01602, // POWER_STATE_SUSPEND
            0xe3a02000,
            0xe59fc0e8,
            0xe12fff3c,
            0xe3a00007,
            0xe12fff14,
        ]
        .into_iter()
        .enumerate()
        {
            code[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        let image = pocket_pe::LoadedImage {
            source_path: "power-boundary-test".into(),
            machine: pocket_pe::machine::ARM,
            subsystem: pocket_pe::subsystem::WINDOWS_CE_GUI,
            subsystem_version: (6, 0),
            ce_entry_thumb: None,
            image_base: 0x10000,
            size_of_image: 0x2000,
            stack_reserve: 0x10000,
            entry_point: 0x1000,
            sections: vec![pocket_pe::LoadedSection {
                name: ".text".into(),
                virtual_address: 0x1000,
                virtual_size: 4096,
                characteristics: 0xe0000060,
                data: code,
            }],
            imports: vec![pocket_pe::ImportSymbol {
                dll: "coredll.dll".into(),
                iat_va: 0x11100,
                binding,
            }],
            exports: Default::default(),
            resources: vec![],
            managed_runtime: None,
        };
        let mut process = Process::map_into(image, &mut cpu, &crate::resolve_ordinal, &d).unwrap();
        let (queue, _) = process
            .state
            .create_message_queue(
                None,
                pocket_kernel::message_queue::QueueOptions {
                    flags: 0,
                    max_messages: 4,
                    max_message_size: 36,
                    read_access: true,
                },
            )
            .unwrap();
        process
            .state
            .power_notifications
            .register(queue, 2, pocket_kernel::power::Status::UNKNOWN)
            .unwrap();
        process
            .state
            .pending_input
            .push_back(InputEvent::KeyDown { vk: 1 });
        struct Hook {
            polls: u32,
            queue: u32,
            observer: Option<(pocket_kernel::KernelState, u32)>,
        }
        impl FrameHook for Hook {
            fn on_frame(&mut self, k: &mut pocket_kernel::KernelState) -> FrameAction {
                if k.object_handles.services.suspended_generation() != 0 {
                    self.polls += 1;
                    assert!(!k.ce_runtime.power_calls.is_empty());
                    if self.observer.is_none() {
                        // Capture a single-process snapshot before attaching
                        // the observer. Its read endpoint survives guest exit.
                        k.capture_snapshot().unwrap();
                        let mut observer = crate::gx::tests::fresh_kernel();
                        let (child, _) = k.object_handles.new_child().unwrap();
                        observer
                            .attach_handle_context(k.child_handle_context(child).unwrap())
                            .unwrap();
                        let reader = observer
                            .open_message_queue(k.object_handles.process_id(), self.queue, true)
                            .unwrap();
                        self.observer = Some((observer, reader));
                    }
                    if self.polls == 3 {
                        k.pending_input.push_back(InputEvent::KeyDown { vk: 2 });
                    }
                }
                FrameAction::Continue
            }
        }
        let mut hook = Hook {
            polls: 0,
            queue,
            observer: None,
        };
        pocket_kernel::run_main_loop_with_hook(
            &mut cpu,
            &mut process,
            &mut d,
            0,
            500,
            Some(&mut hook),
        )
        .unwrap();
        assert!(hook.polls >= 3);
        let (observer, reader) = hook.observer.unwrap();
        assert_eq!(process.state.process_exit_code, Some(7));
        assert_eq!(
            process.state.object_handles.services.suspended_generation(),
            0
        );
        assert!(process.state.ce_runtime.power_calls.is_empty());
        assert!(!process.state.msg_queues.contains_key(&queue));
        let resume = &observer.msg_queues[&reader];
        assert_eq!(resume.len(), 1);
        assert_eq!(
            &resume.pop().unwrap().0[..12],
            &[2, 0, 0, 0, 0, 0, 32, 0, 16, 0, 0, 0]
        );
    }
}
