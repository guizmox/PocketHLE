use crate::{coredll::read_wstr, CallCtx, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::registry::{QueueSubscription, RegistryValue};
use pocket_kernel::{DispatchOutcome, KernelError};

const E_INVALIDARG: u32 = 0x8007_0057;
const E_NOTIMPL: u32 = 0x8000_4001;
const E_OUTOFMEMORY: u32 = 0x8007_000e;
const FILE_NOT_FOUND: u32 = 0x8007_0002;
const UNSUPPORTED_TYPE: u32 = 0x8007_065e;

pub(super) fn register(dispatcher: &mut WinCeDispatcher) {
    for (name, handler) in [
        ("RegistryGetDWORD", get_dword as crate::Handler),
        ("RegistryGetString", get_string),
        ("RegistrySetString", set_string),
        ("RegistryNotifyMsgQueue", notify_msg_queue),
        ("RegistryCloseNotification", close_notification),
    ] {
        dispatcher.register_handler("aygshell.dll", name, handler);
    }
}

fn optional_string(ctx: &mut CallCtx<'_>, ptr: u32) -> Result<Option<String>, KernelError> {
    if ptr == 0 {
        return Ok(Some(String::new()));
    }
    crate::guest_memory::text(ctx, ptr, 32768)
}

fn target(ctx: &mut CallCtx<'_>) -> Result<Option<(String, String)>, KernelError> {
    let key = ctx.arg_u32(0)?;
    let subkey = ctx.arg_u32(1)?;
    let name = ctx.arg_u32(2)?;
    let Some(subkey) = optional_string(ctx, subkey)? else {
        return Ok(None);
    };
    let Some(name) = optional_string(ctx, name)? else {
        return Ok(None);
    };
    Ok(ctx
        .kernel
        .registry
        .resolve(key, &subkey)
        .map(|path| (path, name)))
}

fn get_dword(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let out = ctx.arg_u32(3)?;
    if out == 0 || ctx.cpu.check_guest_access(out, 4, Prot::WRITE).is_err() {
        return Ok(DispatchOutcome::ReturnedR0(E_INVALIDARG));
    }
    let Some((path, name)) = target(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(E_INVALIDARG));
    };
    let result = match ctx.kernel.registry.value(&path, &name) {
        Some(RegistryValue::Dword(value)) => {
            ctx.cpu.write_mem(out, &value.to_le_bytes())?;
            0
        }
        Some(_) => UNSUPPORTED_TYPE,
        None => FILE_NOT_FOUND,
    };
    Ok(DispatchOutcome::ReturnedR0(result))
}

// WM5 regext.h. cchData counts UTF-16 code units including the terminator.
// Both functions open the existing key. A failed read leaves the buffer intact.
fn get_string(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let dst = ctx.arg_u32(3)?;
    let capacity = ctx.arg_u32(4)?;
    if dst == 0 || capacity == 0 {
        return Ok(DispatchOutcome::ReturnedR0(E_INVALIDARG));
    }
    let Some((path, name)) = target(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(E_INVALIDARG));
    };
    let text = match ctx.kernel.registry.value(&path, &name) {
        Some(RegistryValue::Sz(text)) => text,
        Some(_) => return Ok(DispatchOutcome::ReturnedR0(UNSUPPORTED_TYPE)),
        None => return Ok(DispatchOutcome::ReturnedR0(FILE_NOT_FOUND)),
    };
    let units = text.encode_utf16().count() + 1;
    if units > capacity as usize {
        return Ok(DispatchOutcome::ReturnedR0(0x8007_00ea));
    } // ERROR_MORE_DATA
    let Some(bytes) = (units as u32).checked_mul(2) else {
        return Ok(DispatchOutcome::ReturnedR0(E_OUTOFMEMORY));
    };
    if !crate::guest_memory::access(ctx, dst, bytes, Prot::WRITE)? {
        return Ok(DispatchOutcome::ReturnedR0(E_INVALIDARG));
    }
    let encoded: Vec<_> = text
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    ctx.cpu.write_mem(dst, &encoded)?;
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn set_string(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let src = ctx.arg_u32(3)?;
    let Some((path, name)) = target(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(E_INVALIDARG));
    };
    if !ctx.kernel.registry.contains_key(&path) {
        return Ok(DispatchOutcome::ReturnedR0(FILE_NOT_FOUND));
    }
    let Some(text) = crate::guest_memory::text(ctx, src, 32768)? else {
        return Ok(DispatchOutcome::ReturnedR0(E_INVALIDARG));
    };
    let stored = ctx
        .kernel
        .registry
        .set_value(&path, &name, RegistryValue::Sz(text));
    Ok(DispatchOutcome::ReturnedR0(if stored {
        0
    } else {
        E_OUTOFMEMORY
    }))
}

fn notify_msg_queue(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let queue = ctx.arg_u32(3)?;
    let user_data = ctx.arg_u32(4)?;
    let condition = ctx.arg_u32(5)?;
    let out = ctx.arg_u32(6)?;
    if queue == 0 || out == 0 || ctx.cpu.check_guest_access(out, 4, Prot::WRITE).is_err() {
        return Ok(DispatchOutcome::ReturnedR0(E_INVALIDARG));
    }
    let queue = String::from_utf16_lossy(&read_wstr(ctx, queue, 260)?);
    let Some((path, value)) = target(ctx)? else {
        return Ok(DispatchOutcome::ReturnedR0(E_INVALIDARG));
    };
    if queue.is_empty() {
        return Ok(DispatchOutcome::ReturnedR0(E_INVALIDARG));
    }
    if condition != 0 {
        return Ok(DispatchOutcome::ReturnedR0(E_NOTIMPL));
    }
    let previous = ctx.kernel.registry.value(&path, &value);
    let Some(handle) = ctx
        .kernel
        .registry_notifications
        .register(QueueSubscription {
            path,
            value,
            queue,
            user_data,
            previous,
        })
    else {
        return Ok(DispatchOutcome::ReturnedR0(E_OUTOFMEMORY));
    };
    if let Err(error) = ctx.cpu.write_mem(out, &handle.to_le_bytes()) {
        ctx.kernel.registry_notifications.close(handle);
        return Err(error.into());
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn close_notification(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let closed = ctx.kernel.registry_notifications.close(handle);
    Ok(DispatchOutcome::ReturnedR0(if closed {
        0
    } else {
        E_INVALIDARG
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    #[test]
    fn registry_strings_open_existing_keys_and_preserve_failed_outputs() {
        let (mut cpu, mut k, mut d) = setup();
        for (addr, text) in [(0x1100, "Software\\Example"), (0x1200, "A🎮")] {
            let bytes: Vec<_> = text
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            cpu.write_mem(addr, &bytes).unwrap();
        }
        let path = r"HKCU\Software\Example";
        macro_rules! invoke {
            ($name:expr, $args:expr, $expected:expr) => {
                assert_eq!(
                    call(&mut cpu, &mut k, &mut d, "aygshell.dll", $name, &$args),
                    DispatchOutcome::ReturnedR0($expected)
                )
            };
        }
        let set = [0x80000001, 0x1100, 0, 0x1200];
        invoke!("#336", set, FILE_NOT_FOUND);
        assert!(!k.registry.contains_key(path));
        let key = k.registry.create_and_open(path);
        invoke!("ord:336", set, 0);
        cpu.write_mem(0x1300, &[0xaa; 10]).unwrap();
        invoke!("#334", [key, 0, 0, 0x1300, 3], 0x8007_00ea);
        invoke!(
            "RegistryGetString",
            [key, 0, 0, 0xffff_fffe, 4],
            E_INVALIDARG
        );
        assert_eq!(cpu.read_mem(0x1300, 10).unwrap(), [0xaa; 10]);
        invoke!("ord:334", [key, 0, 0, 0x1300, 4], 0);
        assert_eq!(
            cpu.read_mem(0x1300, 10).unwrap(),
            [65, 0, 0x3c, 0xd8, 0xae, 0xdf, 0, 0, 0xaa, 0xaa]
        );
        invoke!("RegistrySetString", [key, 0, 0, 0], E_INVALIDARG);
        assert_eq!(
            k.registry.value(path, ""),
            Some(RegistryValue::Sz("A🎮".into()))
        );
        k.registry.set_value(path, "", RegistryValue::Dword(1));
        invoke!("#334", [key, 0, 0, 0x1300, 4], UNSUPPORTED_TYPE);
    }

    #[test]
    fn dword_reads_and_change_messages_follow_the_guest_registry() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let key = r"HKLM\Software\Test";
        for (address, text) in [
            (0x1100, r"Software\Test"),
            (0x1200, "State"),
            (0x1300, "Notify"),
        ] {
            let bytes: Vec<_> = text
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            cpu.write_mem(address, &bytes).unwrap();
        }
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "aygshell.dll",
                "RegistryGetDWORD",
                &[0x80000002, 0x1100, 0x1200, 0x1500]
            ),
            DispatchOutcome::ReturnedR0(FILE_NOT_FOUND)
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "aygshell.dll",
                "RegistryNotifyMsgQueue",
                &[0x80000002, 0x1100, 0x1200, 0x1300, 42, 0, 0x1500]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let notification = cpu.read_u32_le(0x1500).unwrap();
        let options: Vec<_> = [20u32, 0, 1, 32, 1]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        cpu.write_mem(0x1600, &options).unwrap();
        let DispatchOutcome::ReturnedR0(queue) = call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "CreateMsgQueue",
            &[0x1300, 0x1600],
        ) else {
            panic!("expected queue handle");
        };
        // Saturation defers the change until a slot is available.
        kernel.msg_queues[&queue].push(vec![99], false).unwrap();
        kernel
            .registry
            .set_value(key, "State", RegistryValue::Dword(7));
        kernel.sync_power_notifications();
        assert_eq!(kernel.msg_queues[&queue].pop(), Some((vec![99], false)));
        kernel.sync_power_notifications();
        let (message, _) = kernel.msg_queues[&queue].pop().unwrap();
        assert_eq!(
            message,
            [notification, 42, 4, 7]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>()
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "aygshell.dll",
                "RegistryGetDWORD",
                &[0x80000002, 0x1100, 0x1200, 0x1500]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x1500).unwrap(), 7);
    }
}
