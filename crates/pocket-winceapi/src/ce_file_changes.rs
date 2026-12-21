//! The classic filesys service calls the shell's registered FILECHANGEINFO recipient.
use crate::{
    coredll::{do_alloc, do_free, set_thread_error},
    guest_callbacks::{self, Frame, WINCE},
    guest_memory::access,
    CallCtx, WinCeDispatcher,
};
use pocket_cpu::Prot;
use pocket_kernel::{ce_services::FileChange, DispatchOutcome, KernelError};

const FILE_CHANGE_CALLBACK: u32 = u32::from_be_bytes(*b"FSCH");
const FIRST_METHOD: u32 = 0xf001_0000;
const SHCNF_PATH: u32 = 1; // Classic CE uses bit 0 for a Unicode path.

pub fn register(d: &mut WinCeDispatcher) {
    d.register_handler(
        "coredll.dll",
        "CeRegisterFileSystemNotification",
        register_callback,
    );
}

fn fail(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn register_callback(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let callback = ctx.arg_u32(0)?;
    let handles = &ctx.kernel.object_handles;
    let pid = handles.process_id();
    let services = handles.services.clone();
    let entry = if callback == 0 {
        None
    } else if (0xf000_0000..FIRST_METHOD).contains(&callback) && callback.is_multiple_of(4) {
        let method = (FIRST_METHOD - callback) / 4;
        let provider = handles
            .api_set_provider(method / 256)
            .map_err(|_| KernelError::SharedState("WinCE filesystem callback provider"))?;
        let Some(provider) = provider.filter(|p| p.owner == pid) else {
            return fail(ctx, 87);
        };
        let method = (method % 256) as usize;
        if provider.signature_bits != 32 || provider.signatures.get(method) != Some(&1) {
            return fail(ctx, 87);
        }
        provider.methods.get(method).copied()
    } else {
        Some(callback)
    };
    if callback != 0 && !access(ctx, entry.unwrap_or(0) & !1, 2, Prot::EXEC)? {
        return fail(ctx, 87);
    }
    match services.register_file_callback(pid, entry) {
        Ok(()) => Ok(DispatchOutcome::ReturnedR0(1)),
        Err(error) => fail(ctx, error),
    }
}

pub fn enqueue(ctx: &CallCtx<'_>, event: u32, path: &str, destination: Option<&str>) {
    let services = &ctx.kernel.object_handles.services;
    if services.has_file_listeners() {
        let vfs = &ctx.kernel.vfs;
        let event = FileChange {
            event,
            path: vfs.full_guest_path(path),
            destination: destination.map(|p| vfs.full_guest_path(p)),
        };
        if services.has_directory_watches() {
            if let Err(error) = ctx.kernel.notify_directories(&event) {
                log::error!("Could not signal directory change: {error}");
            }
        }
        if !services.has_file_callback() {
            return;
        }
        if let Err(error) = services.queue_file_change(event) {
            log::warn!("Could not queue WinCE file notification: {error}");
        }
    }
}

pub fn service(ctx: &mut CallCtx<'_>) -> Result<Option<DispatchOutcome>, KernelError> {
    let services = ctx.kernel.object_handles.services.clone();
    if !services.has_file_callback() && ctx.kernel.ce_version.is_none() {
        return Ok(None);
    }
    if Frame::pending(ctx, WINCE)? {
        let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
        let frame = Frame::enter(ctx, WINCE, owner)?;
        if frame.phase(ctx)? == FILE_CHANGE_CALLBACK {
            let first = frame.arg(ctx, 0)?;
            frame.finish(ctx, first)?;
            ctx.cpu.write_arg(0, first)?;
        }
        return Ok(None);
    }
    if !services.has_file_callback() {
        return Ok(None);
    }
    let pid = ctx.kernel.object_handles.process_id();
    let Some((entry, event)) = services
        .take_file_change(pid)
        .map_err(|_| KernelError::SharedState("WinCE filesystem change queue"))?
    else {
        return Ok(None);
    };
    if !access(ctx, entry & !1, 2, Prot::EXEC)? {
        let _ = services.register_file_callback(pid, None);
        return Ok(None);
    }

    let wide = |name: &str| {
        name.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    };
    let path = wide(&event.path);
    let destination = event.destination.as_deref().map(wide);
    const SIZE: u32 = 36;
    let bytes = SIZE + path.len() as u32 + destination.as_ref().map_or(0, |p| p.len() as u32);
    let owner = guest_callbacks::owner(ctx, WINCE.continue_name)?;
    let frame = Frame::enter(ctx, WINCE, owner)?;
    let result = (|| {
        let DispatchOutcome::ReturnedR0(pointer) = do_alloc(ctx, bytes)? else {
            return Ok(None);
        };
        if pointer == 0 {
            return Ok(None);
        }
        if let Err(error) = frame.own(ctx, pointer) {
            do_free(ctx, pointer);
            return Err(error);
        }
        let metadata = ctx
            .kernel
            .vfs
            .file_information(event.destination.as_deref().unwrap_or(&event.path))
            .ok();
        let (attributes, modified, size) = metadata.map_or((0, 0, 0), |info| {
            (
                info.attributes,
                info.times[2],
                info.size.min(u64::from(u32::MAX)) as u32,
            )
        });
        let dst = if destination.is_some() {
            pointer + SIZE + path.len() as u32
        } else {
            0
        };
        let mut data = Vec::with_capacity(bytes as usize);
        for value in [
            SIZE,
            event.event,
            SHCNF_PATH,
            pointer + SIZE,
            dst,
            attributes,
            modified as u32,
            (modified >> 32) as u32,
            size,
        ] {
            data.extend(value.to_le_bytes());
        }
        data.extend(path);
        if let Some(destination) = destination {
            data.extend(destination);
        }
        ctx.cpu.write_mem(pointer, &data)?;
        frame
            .call(ctx, FILE_CHANGE_CALLBACK, entry, [pointer, 0, 0, 0])
            .map(Some)
    })();
    if !matches!(&result, Ok(Some(_))) {
        let first = frame.arg(ctx, 0)?;
        frame.finish(ctx, first)?;
        ctx.cpu.write_arg(0, first)?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bluetooth::tests::call,
        mfc::tests::{drive_with, framework_setup},
    };
    use pocket_cpu::{regs::ArmReg, Cpu};
    use pocket_kernel::Thunk;
    use pocket_pe::ImportBinding;
    use pocket_snapshot::fields::{FieldSet, Plan};

    #[test]
    fn shell_trap_receives_a_marshalled_event_and_the_callback_storage_is_released() {
        let (mut cpu, mut kernel, mut dispatcher) = framework_setup();
        let entry = 0x6000;
        cpu.map_region(entry, 0x1000, Prot::READ | Prot::EXEC)
            .unwrap();
        let mut methods = vec![0; 24];
        methods[23] = entry;
        let mut signatures = vec![0; 24];
        signatures[23] = 1;
        let provider = kernel
            .object_handles
            .create_api_set(*b"SHEL", methods, signatures, 32)
            .unwrap();
        kernel
            .object_handles
            .register_api_set(provider, 21)
            .unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "CeRegisterFileSystemNotification",
                &[FIRST_METHOD - (21 * 256 + 23) * 4]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        kernel
            .object_handles
            .services
            .queue_file_change(FileChange {
                event: 8,
                path: r"\My Documents\New Folder".into(),
                destination: None,
            })
            .unwrap();
        let saved = kernel.capture_snapshot().unwrap();
        let mut archive = Vec::new();
        Plan::new(&saved).unwrap().write(&mut archive).unwrap();
        let (_, mut restored, _) = framework_setup();
        pocket_kernel::KernelSnapshot::read_archive(&mut archive.as_slice())
            .unwrap()
            .restore(&mut restored)
            .unwrap();
        assert!(restored.object_handles.services.has_file_callback());
        kernel = restored;
        let before = kernel.heap.free_bytes();
        cpu.write_reg(ArmReg::R0, 0x1800).unwrap();
        cpu.write_reg(ArmReg::Lr, 0x400).unwrap();
        let mut delivered = false;
        drive_with(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            Thunk {
                thunk_va: 0x7000_2540,
                iat_va: 0,
                dll: "coredll.dll".into(),
                binding: ImportBinding::Name("PeekMessageW".into()),
                friendly_name: None,
            },
            8,
            |pc, cpu, _, _| {
                assert_eq!(pc, entry);
                let info = cpu.read_reg(ArmReg::R0).unwrap();
                assert_eq!(cpu.read_u32_le(info).unwrap(), 36);
                assert_eq!(cpu.read_u32_le(info + 4).unwrap(), 8);
                assert_eq!(cpu.read_u32_le(info + 8).unwrap(), SHCNF_PATH);
                let path = cpu.read_u32_le(info + 12).unwrap();
                assert_eq!(cpu.read_u16_le(path).unwrap(), b'\\' as u16);
                delivered = true;
                1
            },
        );
        assert!(delivered);
        assert_eq!(kernel.heap.free_bytes(), before);
    }
}
