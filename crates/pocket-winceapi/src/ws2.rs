//! CE Winsock startup, IPv4 datagrams, Bluetooth inquiry and RFCOMM.
use crate::{CallCtx, WinCeDispatcher};
mod datagrams;
mod sockets;
mod streams;
use pocket_kernel::{DispatchOutcome, KernelError};

const SOCKET_ERROR: u32 = u32::MAX;
const WSANOTINITIALISED: u32 = 10093;

const BTDRT_DISCOVERY: [(&str, crate::Handler); 3] = [
    ("BthNsLookupServiceBegin", lookup_begin),
    ("BthNsLookupServiceNext", lookup_next),
    ("BthNsLookupServiceEnd", lookup_end),
];

pub(crate) fn owns_btdrt_import(import: &pocket_pe::ImportSymbol) -> bool {
    import.dll.eq_ignore_ascii_case("btdrt.dll")
        && matches!(&import.binding, pocket_pe::ImportBinding::Name(name)
            if BTDRT_DISCOVERY.iter().any(|(export, _)| name == export))
}

pub fn register(dispatcher: &mut WinCeDispatcher) {
    sockets::register(dispatcher);
    for dll in ["ws2.dll", "winsock.dll"] {
        for name in ["htons", "ntohs"] {
            dispatcher.register_handler(dll, name, swap_short);
        }
        for name in ["htonl", "ntohl"] {
            dispatcher.register_handler(dll, name, swap_long);
        }
        dispatcher.register_handler(dll, "inet_addr", inet_addr);
        dispatcher.register_handler(dll, "WSAStartup", startup);
        dispatcher.register_handler(dll, "WSACleanup", cleanup);
    }
    dispatcher.register_handler("ws2.dll", "WSAGetLastError", get_last_error);
    dispatcher.register_handler("ws2.dll", "WSASetLastError", set_last_error);
    dispatcher.register_handler("ws2.dll", "gethostname", hostname);
    dispatcher.register_handler(
        "ws2.dll",
        "gethostbyname",
        crate::legacy_services::host_by_name,
    );
    for name in ["WSALookupServiceBeginW", "WSALookupServiceBegin"] {
        dispatcher.register_handler("ws2.dll", name, lookup_begin);
    }
    for name in ["WSALookupServiceNextW", "WSALookupServiceNext"] {
        dispatcher.register_handler("ws2.dll", name, lookup_next);
    }
    dispatcher.register_handler("ws2.dll", "WSALookupServiceEnd", lookup_end);
    for (name, handler) in BTDRT_DISCOVERY {
        dispatcher.register_handler("btdrt.dll", name, handler);
    }
}

fn startup(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    // Winsock initialization is independent of adapter availability.
    // Bluetooth permission/readiness is checked when an RFCOMM socket opens.
    let version = ctx.arg_u32(0)?;
    let ptr = ctx.arg_u32(1)?;
    if !matches!(version, 0x0101 | 0x0002 | 0x0102 | 0x0202) {
        return Ok(DispatchOutcome::ReturnedR0(10092));
    }
    if ptr == 0
        || ctx
            .cpu
            .check_guest_access(ptr, 400, pocket_cpu::Prot::WRITE)
            .is_err()
    {
        return Ok(DispatchOutcome::ReturnedR0(10014));
    }
    if ctx.kernel.vfs.bluetooth.startups == u32::MAX {
        return Ok(DispatchOutcome::ReturnedR0(10055));
    }
    let mut data = [0u8; 400];
    data[..2].copy_from_slice(&(version as u16).to_le_bytes());
    data[2..4].copy_from_slice(&0x0202u16.to_le_bytes());
    let label = b"PocketHLE Winsock 2.2";
    data[4..4 + label.len()].copy_from_slice(label);
    ctx.cpu.write_mem(ptr, &data)?;
    ctx.kernel.vfs.bluetooth.startups += 1;
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn cleanup(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.kernel.vfs.bluetooth.startups == 0 {
        return not_initialized(ctx);
    }
    ctx.kernel.vfs.bluetooth.startups -= 1;
    if ctx.kernel.vfs.bluetooth.startups == 0 {
        ctx.kernel.ipv4.clear();
        if let Some(net) = ctx.kernel.local_streams.as_mut() {
            net.sockets.clear();
        }
        ctx.kernel.vfs.bluetooth.lookups.clear();
        ctx.kernel.vfs.bluetooth.sockets.clear();
        ctx.kernel.vfs.bluetooth.socket_deadlines.clear();
        crate::legacy_services::release_hostent_buffers_if_idle(ctx);
    }
    Ok(DispatchOutcome::ReturnedR0(0))
}
fn fail(ctx: &mut CallCtx<'_>, code: u32) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.set_winsock_error(code);
    Ok(DispatchOutcome::ReturnedR0(SOCKET_ERROR))
}
fn hostname(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if ctx.kernel.vfs.bluetooth.startups == 0 {
        return not_initialized(ctx);
    }
    let ptr = ctx.arg_u32(0)?;
    let len = ctx.arg_u32(1)?;
    let name = match ctx
        .kernel
        .vfs
        .bluetooth
        .service
        .backend()
        .and_then(|b| b.hostname())
    {
        Ok(n) => n,
        Err(_) => return crate::legacy_services::hostname(ctx),
    };
    let mut bytes: Vec<u8> = name
        .chars()
        .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
        .collect();
    bytes.push(0);
    if ptr == 0
        || len < bytes.len() as u32
        || ctx
            .cpu
            .check_guest_access(ptr, bytes.len() as u32, pocket_cpu::Prot::WRITE)
            .is_err()
    {
        return fail(ctx, 10014);
    }
    ctx.cpu.write_mem(ptr, &bytes)?;
    Ok(DispatchOutcome::ReturnedR0(0))
}
fn btdrt_lookup(ctx: &CallCtx<'_>) -> bool {
    ctx.thunk.dll.eq_ignore_ascii_case("btdrt.dll")
}

fn lookup_begin(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let legacy = btdrt_lookup(ctx);
    // BTDRT is a direct Bluetooth namespace API. GTShell uses it
    // before initializing Winsock for the actual RFCOMM connection.
    if !legacy && ctx.kernel.vfs.bluetooth.startups == 0 {
        return not_initialized(ctx);
    }
    let query = ctx.arg_u32(0)?;
    let flags = ctx.arg_u32(1)?;
    let output = ctx.arg_u32(2)?;
    if query == 0
        || ctx
            .cpu
            .check_guest_access(query, 60, pocket_cpu::Prot::READ)
            .is_err()
        || output == 0
        || ctx
            .cpu
            .check_guest_access(output, 4, pocket_cpu::Prot::WRITE)
            .is_err()
    {
        return fail(ctx, 10014);
    }
    let q = ctx.cpu.read_mem(query, 60)?;
    if u32::from_le_bytes(q[..4].try_into().unwrap()) != 60
        || u32::from_le_bytes(q[20..24].try_into().unwrap()) != 16
        || flags & 2 == 0
        || flags & !(2 | 0x1000) != 0
    {
        return fail(ctx, 10022);
    }
    // BTDRT callers may supply a protocol-array pointer with a zero count.
    if [4, 8, 12, 16, 24, 28, 32, 36, 40, 44, 56]
        .iter()
        .any(|i| q[*i..*i + 4] != [0; 4])
        || (!btdrt_lookup(ctx) && q[48..52] != [0; 4])
    {
        return fail(ctx, 10045); // Service/filter queries are a separate contract.
    }
    match ctx.kernel.vfs.bluetooth.begin_lookup() {
        Ok(id) => {
            ctx.cpu.write_mem(output, &id.to_le_bytes())?;
            Ok(DispatchOutcome::ReturnedR0(0))
        }
        Err(e) => fail(ctx, e),
    }
}
fn lookup_next(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    crate::bluetooth::finish_wait(ctx)?;
    if !btdrt_lookup(ctx) && ctx.kernel.vfs.bluetooth.startups == 0 {
        return not_initialized(ctx);
    }
    let id = ctx.arg_u32(0)?;
    let flags = ctx.arg_u32(1)?;
    let length = ctx.arg_u32(2)?;
    let ptr = ctx.arg_u32(3)?;
    let return_blob = btdrt_lookup(ctx) && flags & 0x200 != 0;
    let supported = 0x10 | 0x100 | if return_blob { 0x200 } else { 0 };
    if flags & !supported != 0 {
        return fail(ctx, 10022);
    }
    if length == 0
        || ctx
            .cpu
            .check_guest_access(length, 4, pocket_cpu::Prot::READ | pocket_cpu::Prot::WRITE)
            .is_err()
    {
        return fail(ctx, 10014);
    }
    let Some(lookup) = ctx.kernel.vfs.bluetooth.lookups.get(&id) else {
        return fail(ctx, 6);
    };
    let result = lookup.result.lock().unwrap().clone();
    let device = match result {
        None => return crate::bluetooth::retry(ctx),
        Some(Err(e)) => return fail(ctx, e),
        Some(Ok(devices)) => match devices.get(lookup.index).cloned() {
            Some(d) => d,
            None => return fail(ctx, 10110),
        },
    };
    let name: Vec<u8> = device
        .name
        .encode_utf16()
        .chain(Some(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    let name_offset: u32 = if return_blob { 140 } else { 124 };
    let Some(required) = u32::try_from(name.len())
        .ok()
        .and_then(|n| name_offset.checked_add(n))
    else {
        return fail(ctx, 10055);
    };
    let capacity = ctx.cpu.read_u32_le(length)?;
    if capacity < required || ptr == 0 {
        ctx.cpu.write_mem(length, &required.to_le_bytes())?;
        return fail(ctx, 10014);
    }
    if ptr.checked_add(required).is_none()
        || ctx
            .cpu
            .check_guest_access(ptr, required, pocket_cpu::Prot::WRITE)
            .is_err()
    {
        ctx.cpu.write_mem(length, &required.to_le_bytes())?;
        return fail(ctx, 10014);
    }
    let address = if return_blob {
        match ctx
            .kernel
            .vfs
            .bluetooth
            .gizmondo_discovery_alias(device.address)
        {
            Ok(address) => address,
            Err(error) => return fail(ctx, error),
        }
    } else {
        device.address
    };
    let mut bytes = vec![0; required as usize];
    for (offset, value) in [
        (0, 60),
        (4, ptr + name_offset),
        (20, 16),
        (44, 1),
        (48, ptr + 60),
        (68, ptr + 84),
        (72, 40),
        (76, 1),
        (80, 3),
    ] {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    bytes[84..86].copy_from_slice(&32u16.to_le_bytes());
    bytes[92..100].copy_from_slice(&address.to_le_bytes());
    if return_blob {
        // BTDRT inquiry supplies a BLOB whose first field is the 64-bit
        // Bluetooth address, in addition to the standard CSADDR_INFO.
        bytes[56..60].copy_from_slice(&(ptr + 124).to_le_bytes());
        bytes[124..128].copy_from_slice(&8u32.to_le_bytes());
        bytes[128..132].copy_from_slice(&(ptr + 132).to_le_bytes());
        bytes[132..140].copy_from_slice(&address.to_le_bytes());
    }
    bytes[name_offset as usize..].copy_from_slice(&name);
    ctx.cpu.write_mem(ptr, &bytes)?;
    ctx.kernel.vfs.bluetooth.lookups.get_mut(&id).unwrap().index += 1;
    Ok(DispatchOutcome::ReturnedR0(0))
}
fn lookup_end(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    if !btdrt_lookup(ctx) && ctx.kernel.vfs.bluetooth.startups == 0 {
        return not_initialized(ctx);
    }
    let id = ctx.arg_u32(0)?;
    if ctx.kernel.vfs.bluetooth.lookups.remove(&id).is_none() {
        fail(ctx, 6)
    } else {
        Ok(DispatchOutcome::ReturnedR0(0))
    }
}

fn not_initialized(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    ctx.kernel.set_winsock_error(WSANOTINITIALISED);
    Ok(DispatchOutcome::ReturnedR0(SOCKET_ERROR))
}

fn get_last_error(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(ctx.kernel.winsock_error()))
}

fn set_last_error(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let error = ctx.arg_u32(0)?;
    ctx.kernel.set_winsock_error(error);
    Ok(DispatchOutcome::ReturnedR0(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_cpu::{regs::ArmReg, stub::StubCpu, Cpu};
    use pocket_kernel::{Dispatcher, Thunk};
    use pocket_pe::ImportBinding;

    #[test]
    fn chicane_inquiry_reuses_capacity_across_increasing_device_names() {
        use crate::bluetooth::tests::{call, setup};
        use pocket_kernel::bluetooth::{Device, Lookup};
        use std::sync::{Arc, Mutex};
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        kernel.vfs.bluetooth.startups = 1;
        kernel.vfs.bluetooth.lookups.insert(
            1,
            Lookup {
                result: Arc::new(Mutex::new(Some(Ok(vec![
                    Device {
                        address: 1,
                        name: "PLT_K100".into(),
                    },
                    Device {
                        address: 2,
                        name: "BlackBerry KEY2".into(),
                    },
                    Device {
                        address: 3,
                        name: "A much longer Bluetooth device name".into(),
                    },
                ])))),
                index: 0,
            },
        );
        // The actual ARM loop initializes this DWORD once, outside the loop.
        cpu.write_mem(0x1204, &1024u32.to_le_bytes()).unwrap();
        for (index, name) in [
            "PLT_K100",
            "BlackBerry KEY2",
            "A much longer Bluetooth device name",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "ws2.dll",
                    "WSALookupServiceNextW",
                    &[1, 0x110, 0x1204, 0x2000]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(cpu.read_u32_le(0x1204).unwrap(), 1024);
            assert_eq!(
                cpu.read_mem(0x205c, 8).unwrap(),
                ((index + 1) as u64).to_le_bytes()
            );
            let expected: Vec<u8> = name
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            assert_eq!(
                cpu.read_mem(0x207c, expected.len() as u32).unwrap(),
                expected
            );
        }
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ws2.dll",
                "WSALookupServiceNextW",
                &[1, 0x110, 0x1204, 0x2000]
            ),
            DispatchOutcome::ReturnedR0(u32::MAX)
        );
        assert_eq!(kernel.winsock_error(), 10110);
        assert_eq!(cpu.read_u32_le(0x1204).unwrap(), 1024);
    }

    #[test]
    fn winsock_initializes_without_a_bluetooth_adapter_and_balances_cleanup() {
        use crate::bluetooth::tests::{call, setup};
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        kernel
            .vfs
            .set_bluetooth_service(pocket_kernel::bluetooth::Service::offline());
        for _ in 0..2 {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "ws2.dll",
                    "WSAStartup",
                    &[0x0101, 0x1800]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
        }
        assert_eq!(cpu.read_mem(0x1800, 4).unwrap(), [1, 1, 2, 2]);
        assert_eq!(kernel.vfs.bluetooth.startups, 2);
        assert!(!kernel.vfs.bluetooth.service.is_enabled());
        for remaining in [1, 0] {
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "ws2.dll",
                    "WSACleanup",
                    &[]
                ),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(kernel.vfs.bluetooth.startups, remaining);
        }
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ws2.dll",
                "WSACleanup",
                &[]
            ),
            DispatchOutcome::ReturnedR0(u32::MAX)
        );
    }

    #[test]
    fn bluetooth_inquiry_reports_size_without_consuming_and_writes_guest_pointers() {
        use crate::bluetooth::tests::{call, setup};
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ws2.dll",
                "WSAStartup",
                &[0x0202, 0x1800]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x1800, 4).unwrap(), [2, 2, 2, 2]);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ws2.dll",
                "WSAStartup",
                &[0x0202, 0]
            ),
            DispatchOutcome::ReturnedR0(10014)
        );
        assert_eq!(kernel.vfs.bluetooth.startups, 1);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ws2.dll",
                "gethostname",
                &[0x1700, 64]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x1700, 13).unwrap(), b"BT test host\0");
        let mut query = [0; 60];
        query[..4].copy_from_slice(&60u32.to_le_bytes());
        query[20..24].copy_from_slice(&16u32.to_le_bytes());
        cpu.write_mem(0x1100, &query).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ws2.dll",
                "WSALookupServiceBeginW",
                &[0x1100, 2, 0x1200]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        // GTShell uses BTDRT with an unused protocol pointer and asks for
        // the address BLOB. Reuse the same simulated host inquiry.
        kernel.vfs.bluetooth.startups = 0;
        query[48..52].copy_from_slice(&0x1150u32.to_le_bytes());
        cpu.write_mem(0x1100, &query).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "btdrt.dll",
                "BthNsLookupServiceBegin",
                &[0x1100, 2, 0x1210]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let legacy = cpu.read_u32_le(0x1210).unwrap();
        let legacy_result = kernel.vfs.bluetooth.lookups[&legacy].result.clone();
        for _ in 0..100 {
            if legacy_result.lock().unwrap().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        cpu.write_mem(0x1214, &512u32.to_le_bytes()).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "btdrt.dll",
                "BthNsLookupServiceNext",
                &[legacy, 0x310, 0x1214, 0x2000]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let blob = cpu.read_u32_le(0x2038).unwrap();
        assert_eq!(cpu.read_u32_le(blob).unwrap(), 8);
        let address = cpu.read_u32_le(blob + 4).unwrap();
        let alias = u64::from_le_bytes(cpu.read_mem(address, 8).unwrap().try_into().unwrap());
        assert_eq!(alias >> 24, 0x001285);
        assert_eq!(
            kernel.vfs.bluetooth.resolve_discovery_alias(alias),
            0x123456789abc
        );
        assert_eq!(cpu.read_mem(0x205c, 8).unwrap(), alias.to_le_bytes());
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "btdrt.dll",
                "BthNsLookupServiceEnd",
                &[legacy]
            ),
            DispatchOutcome::ReturnedR0(0)
        );

        kernel.vfs.bluetooth.startups = 1;
        let lookup = cpu.read_u32_le(0x1200).unwrap();
        let result = kernel.vfs.bluetooth.lookups[&lookup].result.clone();
        for _ in 0..100 {
            if result.lock().unwrap().is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(result.lock().unwrap().is_some());
        cpu.write_mem(0x1204, &0u32.to_le_bytes()).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ws2.dll",
                "WSALookupServiceNextW",
                &[lookup, 0x110, 0x1204, 0]
            ),
            DispatchOutcome::ReturnedR0(u32::MAX)
        );
        let required = cpu.read_u32_le(0x1204).unwrap();
        assert!(required > 124);
        assert_eq!(kernel.vfs.bluetooth.lookups[&lookup].index, 0);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ws2.dll",
                "WSALookupServiceNextW",
                &[lookup, 0x110, 0x1204, 0x2000]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x2004).unwrap(), 0x207c);
        assert_eq!(cpu.read_u32_le(0x2030).unwrap(), 0x203c);
        assert_eq!(
            cpu.read_mem(0x205c, 8).unwrap(),
            0x123456789abcu64.to_le_bytes()
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ws2.dll",
                "WSALookupServiceNextW",
                &[lookup, 0x110, 0x1204, 0x2000]
            ),
            DispatchOutcome::ReturnedR0(u32::MAX)
        );
        assert_eq!(kernel.winsock_error(), 10110);
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ws2.dll",
                "WSALookupServiceEnd",
                &[lookup]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ws2.dll",
                "WSACleanup",
                &[]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "ws2.dll",
                "WSACleanup",
                &[]
            ),
            DispatchOutcome::ReturnedR0(u32::MAX)
        );
        assert!(!kernel.has_recorded_errors());
    }

    #[test]
    fn gizmondo_rom_ordinals_resolve_the_offline_handlers() {
        assert_eq!(
            crate::ordinals::lookup("WS2.dll", 35).as_deref(),
            Some("WSAStartup")
        );
        assert_eq!(
            crate::ordinals::lookup("ws2.dll", 71).as_deref(),
            Some("recv")
        );
        assert_eq!(
            crate::ordinals::lookup("btd.dll", 31).as_deref(),
            Some("COM_Open")
        );
        let mut cpu = StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        kernel
            .vfs
            .set_bluetooth_service(pocket_kernel::bluetooth::Service::offline());
        let mut dispatcher = WinCeDispatcher::new();
        let thunk = Thunk {
            thunk_va: 0,
            iat_va: 0,
            dll: "WS2.dll".into(),
            binding: ImportBinding::Ordinal(35),
            friendly_name: None,
        };
        assert_eq!(
            dispatcher.dispatch(&mut cpu, &thunk, &mut kernel).unwrap(),
            DispatchOutcome::ReturnedR0(10092)
        );
    }

    #[test]
    fn offline_recv_and_thread_errors_are_dispatched_without_touching_buffers() {
        let mut cpu = StubCpu::new();
        let mut kernel = crate::gx::tests::fresh_kernel();
        kernel
            .vfs
            .set_bluetooth_service(pocket_kernel::bluetooth::Service::offline());
        let mut dispatcher = WinCeDispatcher::new();
        let call = |name: &str,
                    dispatcher: &mut WinCeDispatcher,
                    cpu: &mut StubCpu,
                    kernel: &mut pocket_kernel::KernelState| {
            let thunk = Thunk {
                thunk_va: 0,
                iat_va: 0,
                dll: "WS2.dll".into(),
                binding: ImportBinding::Name(name.into()),
                friendly_name: Some(name.into()),
            };
            dispatcher.dispatch(cpu, &thunk, kernel).unwrap()
        };
        // Reproduce the demo's NULL receive buffer: no access or fabricated EOF.
        cpu.write_reg(ArmReg::R0, 0).unwrap();
        cpu.write_reg(ArmReg::R1, 0).unwrap();
        cpu.write_reg(ArmReg::R2, 4096).unwrap();
        assert_eq!(
            call("recv", &mut dispatcher, &mut cpu, &mut kernel),
            DispatchOutcome::ReturnedR0(SOCKET_ERROR)
        );
        assert_eq!(
            call("WSAGetLastError", &mut dispatcher, &mut cpu, &mut kernel),
            DispatchOutcome::ReturnedR0(WSANOTINITIALISED)
        );
        assert_eq!(
            call("WSAGetLastError", &mut dispatcher, &mut cpu, &mut kernel),
            DispatchOutcome::ReturnedR0(WSANOTINITIALISED)
        );
        kernel.current_thread = 1;
        assert_eq!(
            call("WSAGetLastError", &mut dispatcher, &mut cpu, &mut kernel),
            DispatchOutcome::ReturnedR0(0)
        );
        cpu.write_reg(ArmReg::R0, 10038).unwrap();
        call("WSASetLastError", &mut dispatcher, &mut cpu, &mut kernel);
        assert_eq!(
            call("WSAGetLastError", &mut dispatcher, &mut cpu, &mut kernel),
            DispatchOutcome::ReturnedR0(10038)
        );
        kernel.current_thread = 0;
        assert_eq!(
            call("WSAStartup", &mut dispatcher, &mut cpu, &mut kernel),
            DispatchOutcome::ReturnedR0(10092)
        );
        assert_eq!(
            call("WSACleanup", &mut dispatcher, &mut cpu, &mut kernel),
            DispatchOutcome::ReturnedR0(SOCKET_ERROR)
        );
        assert_eq!(
            call("WSAGetLastError", &mut dispatcher, &mut cpu, &mut kernel),
            DispatchOutcome::ReturnedR0(WSANOTINITIALISED)
        );
        assert!(!kernel.has_recorded_errors());
    }
}

// Guest ARM is little endian, independently of the host running the emulator.
fn swap_short(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(
        (ctx.arg_u32(0)? as u16).swap_bytes() as u32,
    ))
}

fn swap_long(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(ctx.arg_u32(0)?.swap_bytes()))
}

fn parse_ipv4(text: &str) -> Option<u32> {
    let parts: Option<Vec<u32>> = text
        .split('.')
        .map(|part| {
            if part.is_empty() {
                return None;
            }
            let (digits, radix) = if part.starts_with("0x") || part.starts_with("0X") {
                (&part[2..], 16)
            } else if part.len() > 1 && part.starts_with('0') {
                (&part[1..], 8)
            } else {
                (part, 10)
            };
            if !digits.chars().all(|c| c.is_digit(radix)) {
                return None;
            }
            u32::from_str_radix(digits, radix).ok()
        })
        .collect();
    let parts = parts?;
    let address = match parts.as_slice() {
        [a] => *a,
        [a, b] if *a <= 255 && *b <= 0xffffff => (a << 24) | b,
        [a, b, c] if *a <= 255 && *b <= 255 && *c <= 65535 => (a << 24) | (b << 16) | c,
        [a, b, c, d] if [*a, *b, *c, *d].iter().all(|v| *v <= 255) => {
            (a << 24) | (b << 16) | (c << 8) | d
        }
        _ => return None,
    };
    Some(address.swap_bytes())
}

fn inet_addr(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let ptr = ctx.arg_u32(0)?;
    let mut bytes = Vec::new();
    if ptr != 0 {
        for offset in 0..256u32 {
            let Some(addr) = ptr.checked_add(offset) else {
                break;
            };
            let Ok(byte) = ctx.cpu.read_mem(addr, 1) else {
                break;
            };
            if byte[0] == 0 {
                let value = std::str::from_utf8(&bytes)
                    .ok()
                    .and_then(parse_ipv4)
                    .unwrap_or(u32::MAX);
                return Ok(DispatchOutcome::ReturnedR0(value));
            }
            bytes.push(byte[0]);
        }
    }
    Ok(DispatchOutcome::ReturnedR0(u32::MAX))
}

#[cfg(test)]
mod address_tests {
    use super::parse_ipv4;
    #[test]
    fn winsock_ipv4_notations_and_guest_byte_order() {
        for text in ["127.0.0.1", "127.1", "127.0.1", "0x7f000001", "0177.0.0.01"] {
            assert_eq!(parse_ipv4(text), Some(0x0100007f), "{text}");
        }
        assert_eq!(parse_ipv4("255.255.255.255"), Some(u32::MAX));
        for text in [
            "",
            "1.2.3.256",
            "256.1",
            "1.16777216",
            "1..2",
            "1.2.3.4.5",
            "09.0.0.1",
            "+1",
            "4294967296",
        ] {
            assert_eq!(parse_ipv4(text), None, "{text}");
        }
    }
}

impl WinCeDispatcher {
    pub fn register_local_resolver(&mut self) {
        self.register_handler("ws2.dll", "getaddrinfo", streams::getaddrinfo);
        self.register_handler("ws2.dll", "freeaddrinfo", streams::freeaddrinfo);
    }
}
