//! Windows CE phone-book storage. No host dial-up configuration is modified.
use crate::{CallCtx, Handler, WinCeDispatcher};
use pocket_cpu::Prot;
use pocket_kernel::{registry::RegistryValue, DispatchOutcome, KernelError};

const ENTRY_SIZE: u32 = 3472;
const DIAL_SIZE: u32 = 1464;
const CONN_SIZE: u32 = 52;
const NAME_SIZE: u32 = 48;
const MAX_BYTES: u32 = 65536;
const STATUS_SIZE: u32 = 304;
const GPRS_CONNECTION: u32 = 0xb74f_0000;
const DOCK_CONNECTION: u32 = GPRS_CONNECTION + 1;
const CONNECTED: u32 = 0x2000;
const DISCONNECTED: u32 = 0x2001;
const WM_RASDIALEVENT: u32 = 0xcccd;
type Result<T> = std::result::Result<T, u32>;

pub fn register(d: &mut WinCeDispatcher) {
    for (name, handler) in [
        ("RasEnumConnections", enumerate as Handler),
        ("RasDial", dial),
        ("RasHangUp", hang_up),
        ("RasHangup", hang_up),
        ("RasGetConnectStatus", connection_status),
        ("RasGetEntryDialParams", get_dial),
        ("RasEnumDevices", enumerate_devices),
        ("RasEnumDevicesW", enumerate_devices),
        ("RasValidateEntryName", validate_name),
        ("RasValidateEntryNameW", validate_name),
        ("RasEnumEntries", enumerate_entries),
        ("RasEnumEntriesW", enumerate_entries),
        ("RasGetEntryProperties", get),
        ("RasSetEntryProperties", set),
        ("RasSetEntryDialParams", set_dial),
    ] {
        d.register_handler("coredll.dll", name, handler);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::{stub::StubCpu, Cpu};
    fn wide(cpu: &mut StubCpu, p: u32, s: &str) {
        cpu.write_mem(
            p,
            &s.encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap();
    }

    #[test]
    fn gprs_dial_uses_host_internet_without_modem_data_until_hangup() {
        use pocket_kernel::{device_status::RadioMode, internet};
        use std::sync::Arc;

        struct Host;
        impl internet::Backend for Host {
            fn open(
                &self,
                _: &internet::SessionSpec,
            ) -> internet::Result<Arc<dyn internet::Client>> {
                panic!("dialing the logical connection must not send an HTTP request")
            }
        }

        let (mut cpu, mut kernel, mut dispatcher) = setup();
        kernel.internet = internet::State::with_backend(Arc::new(Host));
        kernel.internet.attached_ras_profile = Some("Test APN".into());
        kernel.vfs.set_radio_mode(RadioMode::Simulated {
            data_connected: false,
            operator: "Test".into(),
            signal_percent: 50,
            identity: Default::default(),
        });
        kernel.window_procs.insert(0x1234, 0x2000);
        macro_rules! api {
            ($name:expr, $args:expr) => {
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    $name,
                    $args,
                )
            };
        }
        wide(&mut cpu, 0x1000, "Test APN");
        put_word(&mut cpu, 0x1800, ENTRY_SIZE);
        assert_eq!(
            api!(
                "RasSetEntryProperties",
                &[0, 0x1000, 0x1800, ENTRY_SIZE, 0, 0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        put_word(&mut cpu, 0x2800, DIAL_SIZE);
        wide(&mut cpu, 0x2804, "Test APN");
        assert_eq!(
            api!("RasGetEntryDialParams", &[0, 0x2800, 0x3204]),
            DispatchOutcome::ReturnedR0(0)
        );
        let args = [0, 0, 0x2800, u32::MAX, 0x1234, 0x3200];
        let pal = kernel.vfs.open_pal(3, 3, 3).unwrap();
        put_word(&mut cpu, 0x3700, 0x8000_0036);
        let query = [pal, 0x8000_e000, 0x3700, 4, 0x3710, 1, 0x3720, 0];
        assert_eq!(
            api!("DeviceIoControl", &query),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_mem(0x3710, 1).unwrap(), [0]);
        assert_eq!(api!("RasDial", &args), DispatchOutcome::ReturnedR0(633));
        kernel.internet.set_gprs_enabled(true);
        assert_eq!(api!("RasDial", &args), DispatchOutcome::ReturnedR0(0));
        assert_eq!(
            api!("DeviceIoControl", &query),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_mem(0x3710, 1).unwrap(), [1]);
        kernel.registry.set_volatile_value(
            r"HKLM\Software\uPhone\Config",
            "FlightMode",
            RegistryValue::Dword(1),
        );
        assert_eq!(
            api!("DeviceIoControl", &query),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_mem(0x3710, 1).unwrap(), [0]);
        kernel.registry.set_volatile_value(
            r"HKLM\Software\uPhone\Config",
            "FlightMode",
            RegistryValue::Dword(0),
        );
        assert_eq!(cpu.read_u32_le(0x3200).unwrap(), GPRS_CONNECTION);
        assert!(kernel
            .posted_messages
            .contains(&(0x1234, WM_RASDIALEVENT, CONNECTED, 0)));
        assert_eq!(
            api!("RasGetConnectStatus", &[GPRS_CONNECTION, 0x3300]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x3304).unwrap(), CONNECTED);
        put_word(&mut cpu, 0x3500, CONN_SIZE);
        put_word(&mut cpu, 0x3600, CONN_SIZE);
        assert_eq!(
            api!("RasEnumConnections", &[0x3500, 0x3600, 0x3604]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x3504).unwrap(), GPRS_CONNECTION);
        assert_eq!(cpu.read_u32_le(0x3604).unwrap(), 1);
        // The dock can coexist with a radio connection. A one-entry caller
        // must be able to retry with the required size without losing GPRS.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        kernel.dock_link.get_or_init(Default::default).attach(&stop);
        let enumerate = [0x3500, 0x3600, 0x3604];
        assert_eq!(
            api!("RasEnumConnections", &enumerate),
            DispatchOutcome::ReturnedR0(603)
        );
        assert_eq!(cpu.read_u32_le(0x3600).unwrap(), 2 * CONN_SIZE);
        assert_eq!(
            api!("RasEnumConnections", &enumerate),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x3604).unwrap(), 2);
        assert_eq!(
            cpu.read_u32_le(0x3504 + CONN_SIZE).unwrap(),
            DOCK_CONNECTION
        );
        assert_eq!(
            string(&cpu.read_mem(0x3508 + CONN_SIZE, 42).unwrap()).unwrap(),
            "Desktop using USB"
        );
        assert_eq!(
            api!("RasGetConnectStatus", &[DOCK_CONNECTION, 0x3300]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x3304).unwrap(), CONNECTED);
        assert_eq!(
            api!("RasHangUp", &[DOCK_CONNECTION]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(stop.load(std::sync::atomic::Ordering::Acquire));
        assert_eq!(
            api!("RasEnumConnections", &enumerate),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x3604).unwrap(), 1);

        assert_eq!(
            api!("RasHangUp", &[GPRS_CONNECTION]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            api!("DeviceIoControl", &query),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_mem(0x3710, 1).unwrap(), [0]);
        assert_eq!(
            api!("RasGetConnectStatus", &[GPRS_CONNECTION, 0x3300]),
            DispatchOutcome::ReturnedR0(6)
        );
        kernel.internet.attached_ras_profile = Some("MMS".into());
        assert_eq!(
            api!("RasSetEntryDialParams", &[0, 0x2800, 0]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(kernel.internet.gprs_ras_entry.is_none());
        kernel.internet.attached_ras_profile = Some("test apn".into());
        assert_eq!(
            api!("RasSetEntryDialParams", &[0, 0x2800, 0]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(kernel.internet.gprs_ras_entry.as_deref(), Some("Test APN"));
    }
    #[test]
    fn absent_ras_devices_publish_zero_counts_without_fabricating_hardware() {
        let (mut cpu, mut k, mut d) = setup();
        put_word(&mut cpu, 0x1400, 0);
        put_word(&mut cpu, 0x1404, 99);
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "RasEnumDevicesW",
                &[0, 0x1400, 0x1404]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x1400).unwrap(), 0);
        assert_eq!(cpu.read_u32_le(0x1404).unwrap(), 0);
        cpu.write_mem(0x1800, &[0xcc; 296]).unwrap();
        put_word(&mut cpu, 0x1800, 296);
        put_word(&mut cpu, 0x1400, 296);
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "RasEnumDevices",
                &[0x1800, 0x1400, 0x1404]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x1804, 292).unwrap(), vec![0xcc; 292]);
    }
    fn put_word(cpu: &mut StubCpu, pointer: u32, value: u32) {
        cpu.write_mem(pointer, &value.to_le_bytes()).unwrap();
    }
    #[test]
    fn validation_is_case_insensitive_and_never_mutates_the_phonebook() {
        let (mut cpu, mut k, mut d) = setup();
        let before = k.registry.subkeys("HKCU\\Comm\\RasBook");
        for (value, expected) in [
            ("Work link", 0),
            ("   ", 123),
            ("bad:name", 123),
            ("bad?name", 123),
            ("/root", 123),
        ] {
            wide(&mut cpu, 0x1000, value);
            assert_eq!(
                call(
                    &mut cpu,
                    &mut k,
                    &mut d,
                    "coredll.dll",
                    "RasValidateEntryName",
                    &[0, 0x1000]
                ),
                DispatchOutcome::ReturnedR0(expected)
            );
        }
        assert_eq!(k.registry.subkeys("HKCU\\Comm\\RasBook"), before);
        k.registry.create_key("HKCU\\Comm\\RasBook\\Work link");
        wide(&mut cpu, 0x1000, "WORK LINK");
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "RasValidateEntryNameW",
                &[0, 0x1000]
            ),
            DispatchOutcome::ReturnedR0(183)
        );
    }
    #[test]
    fn ce_phonebook_round_trip_sizes_devices_and_registry_persistence() {
        let (mut cpu, mut k, mut d) = setup();
        macro_rules! api {
            ($name:expr,$args:expr) => {
                call(&mut cpu, &mut k, &mut d, "coredll.dll", $name, $args)
            };
        }
        cpu.write_mem(0x1000, &[0, 0]).unwrap();
        cpu.write_mem(0x1800, &ENTRY_SIZE.to_le_bytes()).unwrap();
        cpu.write_mem(0x1400, &ENTRY_SIZE.to_le_bytes()).unwrap();
        assert_eq!(
            api!("RasGetEntryProperties", &[0, 0x1000, 0x1800, 0x1400, 0, 0]),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x1800 + 328).unwrap(), 1);
        wide(&mut cpu, 0x1000, "Test APN");
        cpu.write_mem(0x3000, b"opaque modem").unwrap();
        assert_eq!(
            api!(
                "RasSetEntryProperties",
                &[0, 0x1000, 0x1800, ENTRY_SIZE, 0x3000, 12]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        wide(&mut cpu, 0x1000, "test apn");
        cpu.write_mem(0x1400, &4u32.to_le_bytes()).unwrap();
        cpu.write_mem(0x1404, &0u32.to_le_bytes()).unwrap();
        assert_eq!(
            api!(
                "RasGetEntryProperties",
                &[0, 0x1000, 0x1800, 0x1400, 0, 0x1404]
            ),
            DispatchOutcome::ReturnedR0(603)
        );
        assert_eq!(cpu.read_u32_le(0x1400).unwrap(), ENTRY_SIZE);
        assert_eq!(cpu.read_u32_le(0x1404).unwrap(), 12);
        cpu.write_mem(0x1404, &12u32.to_le_bytes()).unwrap();
        assert_eq!(
            api!(
                "RasGetEntryProperties",
                &[0, 0x1000, 0x1800, 0x1400, 0x3100, 0x1404]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_mem(0x3100, 12).unwrap(), b"opaque modem");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("registry.json");
        k.registry.configure_persistence(&path).unwrap();
        k.registry.flush().unwrap();
        let mut fresh = pocket_kernel::registry::Registry::new();
        fresh.configure_persistence(&path).unwrap();
        assert!(matches!(
            fresh.value("HKCU\\Comm\\RasBook\\test apn", "PocketHLEEntry"),
            Some(RegistryValue::Binary(_))
        ));
    }
    #[test]
    fn ce_phonebook_absent_connections_and_invalid_structures_are_not_success() {
        let (mut cpu, mut k, mut d) = setup();
        cpu.write_mem(0x1500, &CONN_SIZE.to_le_bytes()).unwrap();
        cpu.write_mem(0x1400, &CONN_SIZE.to_le_bytes()).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "RasEnumConnections",
                &[0x1500, 0x1400, 0x1404]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(cpu.read_u32_le(0x1400).unwrap(), 0);
        assert_eq!(cpu.read_u32_le(0x1404).unwrap(), 0);
        cpu.write_mem(0x1400, &CONN_SIZE.to_le_bytes()).unwrap();
        cpu.write_mem(0x1500, &999u32.to_le_bytes()).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "RasEnumConnections",
                &[0x1500, 0x1400, 0x1404]
            ),
            DispatchOutcome::ReturnedR0(632)
        );
        wide(&mut cpu, 0x1000, "missing");
        cpu.write_mem(0x1800, &ENTRY_SIZE.to_le_bytes()).unwrap();
        cpu.write_mem(0x1400, &ENTRY_SIZE.to_le_bytes()).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "RasGetEntryProperties",
                &[0, 0x1000, 0x1800, 0x1400, 0, 0]
            ),
            DispatchOutcome::ReturnedR0(623)
        );
    }
    #[test]
    fn ce_phonebook_passwords_are_session_only_and_remove_clears_them() {
        let (mut cpu, mut k, mut d) = setup();
        wide(&mut cpu, 0x1000, "APN");
        let mut properties = vec![0; ENTRY_SIZE as usize];
        properties[..4].copy_from_slice(&ENTRY_SIZE.to_le_bytes());
        cpu.write_mem(0x1800, &properties).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "RasSetEntryProperties",
                &[0, 0x1000, 0x1800, ENTRY_SIZE, 0, 0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        cpu.write_mem(0x2800, &vec![0; DIAL_SIZE as usize]).unwrap();
        cpu.write_mem(0x2800, &DIAL_SIZE.to_le_bytes()).unwrap();
        wide(&mut cpu, 0x2804, "APN");
        wide(&mut cpu, 0x2800 + 916, "secret");
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "RasSetEntryDialParams",
                &[0, 0x2800, 0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        let entry = load_for_test(&k);
        assert!(entry.dial[916..1430].iter().all(|b| *b == 0));
        assert!(
            matches!(k.registry.value("HKCU\\Comm\\RasBook\\APN","PocketHLESessionPassword"),Some(RegistryValue::Binary(v)) if v[0]==b's')
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "RasSetEntryDialParams",
                &[0, 0x2800, 1]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert!(
            matches!(k.registry.value("HKCU\\Comm\\RasBook\\APN","PocketHLESessionPassword"),Some(RegistryValue::Binary(v)) if v.iter().all(|b|*b==0))
        );
    }
    fn load_for_test(k: &pocket_kernel::KernelState) -> Entry {
        let Some(RegistryValue::Binary(b)) = k
            .registry
            .value("HKCU\\Comm\\RasBook\\APN", "PocketHLEEntry")
        else {
            panic!()
        };
        serde_json::from_slice(&b).unwrap()
    }
}
fn finish(value: Result<()>) -> std::result::Result<DispatchOutcome, KernelError> {
    Ok(DispatchOutcome::ReturnedR0(value.err().unwrap_or(0)))
}
fn access(ctx: &mut CallCtx<'_>, p: u32, n: u32, prot: Prot) -> Result<()> {
    if p == 0
        || n > MAX_BYTES
        || p.checked_add(n).is_none()
        || ctx.cpu.check_guest_access(p, n, prot).is_err()
    {
        return Err(610);
    }
    Ok(())
}
fn read(ctx: &mut CallCtx<'_>, p: u32, n: u32) -> Result<Vec<u8>> {
    access(ctx, p, n, Prot::READ)?;
    ctx.cpu.read_mem(p, n).map_err(|_| 610)
}
fn word(ctx: &mut CallCtx<'_>, p: u32) -> Result<u32> {
    Ok(u32::from_le_bytes(read(ctx, p, 4)?.try_into().unwrap()))
}
fn string(bytes: &[u8]) -> Result<String> {
    let words: Vec<_> = bytes
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    let end = words.iter().position(|w| *w == 0).ok_or(87u32)?;
    String::from_utf16(&words[..end]).map_err(|_| 87)
}
fn name(ctx: &mut CallCtx<'_>, p: u32) -> Result<String> {
    if p == 0 {
        return Err(87);
    }
    let mut bytes = Vec::new();
    for i in 0..21 {
        let addr = p.checked_add(i * 2).ok_or(87u32)?;
        let next = read(ctx, addr, 2)?;
        let end = next == [0, 0];
        bytes.extend(next);
        if end {
            return string(&bytes);
        }
    }
    Err(87)
}
fn key(name: &str) -> Result<String> {
    if name.is_empty()
        || !name.chars().any(char::is_alphanumeric)
        || name
            .chars()
            .any(|c| c.is_control() || ['|', '>', '<', '?', '*', '\\', '/', ':'].contains(&c))
    {
        return Err(123);
    }
    Ok(format!("HKCU\\Comm\\RasBook\\{name}"))
}
/// CE stores its phone book in the per-image registry, never in a host file.
fn validate_name(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    let pointer = ctx.arg_u32(1)?;
    finish((|| {
        let entry = name(ctx, pointer)?;
        let key = key(&entry)?;
        if ctx.kernel.registry.contains_key(&key) {
            return Err(183);
        }
        Ok(())
    })())
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Entry {
    properties: Vec<u8>,
    device: Vec<u8>,
    dial: Vec<u8>,
}
fn load(ctx: &CallCtx<'_>, key: &str) -> Result<Entry> {
    match ctx.kernel.registry.value(key, "PocketHLEEntry") {
        Some(RegistryValue::Binary(data)) => {
            let entry: Entry = serde_json::from_slice(&data).map_err(|_| 621u32)?;
            if entry.properties.len() < ENTRY_SIZE as usize
                || entry.properties.len() > MAX_BYTES as usize
                || entry.device.len() > MAX_BYTES as usize
                || (!entry.dial.is_empty() && entry.dial.len() != DIAL_SIZE as usize)
                || entry.properties[..4] != ENTRY_SIZE.to_le_bytes()
            {
                return Err(621);
            }
            Ok(entry)
        }
        None => Err(623),
        _ => Err(621),
    }
}
fn save(ctx: &mut CallCtx<'_>, key: &str, entry: &Entry) -> Result<()> {
    let data = serde_json::to_vec(entry).map_err(|_| 621u32)?;
    if !ctx
        .kernel
        .registry
        .set_value(key, "PocketHLEEntry", RegistryValue::Binary(data))
    {
        return Err(8);
    }
    // Registry persistence is owned by the existing session registry lifecycle.
    Ok(())
}
fn enumerate(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    let count = ctx.arg_u32(2)?;
    finish((|| {
        access(ctx, size, 4, Prot::READ | Prot::WRITE)?;
        access(ctx, count, 4, Prot::WRITE)?;
        let capacity = word(ctx, size)?;
        if p == 0 {
            return Err(610);
        }
        if capacity < CONN_SIZE {
            return Err(603);
        }
        if word(ctx, p)? != CONN_SIZE {
            return Err(632);
        }
        let entries = [
            active_gprs(ctx).map(|name| (GPRS_CONNECTION, name)),
            dock_connected(ctx).then_some((DOCK_CONNECTION, "Desktop using USB")),
        ];
        let connections = entries.iter().flatten().count() as u32;
        let bytes = connections * CONN_SIZE;
        if capacity < bytes {
            ctx.cpu
                .write_mem(size, &bytes.to_le_bytes())
                .map_err(|_| 610u32)?;
            return Err(603);
        }
        let mut output = [0; 2 * CONN_SIZE as usize];
        for (connection, (handle, name)) in output
            .chunks_exact_mut(CONN_SIZE as usize)
            .zip(entries.into_iter().flatten())
        {
            connection[..4].copy_from_slice(&CONN_SIZE.to_le_bytes());
            connection[4..8].copy_from_slice(&handle.to_le_bytes());
            for (slot, word) in connection[8..].chunks_exact_mut(2).zip(name.encode_utf16()) {
                slot.copy_from_slice(&word.to_le_bytes());
            }
        }
        if bytes != 0 {
            access(ctx, p, bytes, Prot::WRITE)?;
            ctx.cpu
                .write_mem(p, &output[..bytes as usize])
                .map_err(|_| 610u32)?;
        }
        ctx.cpu
            .write_mem(size, &bytes.to_le_bytes())
            .map_err(|_| 610u32)?;
        ctx.cpu
            .write_mem(count, &connections.to_le_bytes())
            .map_err(|_| 610u32)?;
        Ok(())
    })())
}

fn can_connect_gprs(ctx: &CallCtx<'_>, name: &str) -> bool {
    let status = crate::pal::radio_mode(ctx).status();
    status.airplane != Some(true) && status.sim == 5 && ctx.kernel.internet.supports_ras_entry(name)
}

pub(crate) fn active_gprs<'a>(ctx: &'a CallCtx<'_>) -> Option<&'a str> {
    ctx.kernel
        .internet
        .gprs_ras_entry
        .as_deref()
        .filter(|name| can_connect_gprs(ctx, name))
}

fn dial(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    let phonebook = ctx.arg_u32(1)?;
    let params = ctx.arg_u32(2)?;
    let notify_type = ctx.arg_u32(3)?;
    let notify = ctx.arg_u32(4)?;
    let connection = ctx.arg_u32(5)?;
    finish((|| {
        if phonebook != 0 || (notify != 0 && notify_type != u32::MAX) {
            return Err(87);
        }
        if word(ctx, params)? != DIAL_SIZE {
            return Err(632);
        }
        let params = read(ctx, params, DIAL_SIZE)?;
        let name = string(&params[4..46])?;
        load(ctx, &key(&name)?)?;
        access(ctx, connection, 4, Prot::WRITE)?;
        if !can_connect_gprs(ctx, &name) {
            return Err(633);
        }
        if active_gprs(ctx).is_some_and(|entry| !entry.eq_ignore_ascii_case(&name)) {
            return Err(633);
        }
        if notify != 0 && !ctx.kernel.window_procs.contains_key(&notify) {
            return Err(1400);
        }
        ctx.cpu
            .write_mem(connection, &GPRS_CONNECTION.to_le_bytes())
            .map_err(|_| 610u32)?;
        if notify != 0
            && !crate::coredll::enqueue_window_message(
                ctx.kernel,
                notify,
                WM_RASDIALEVENT,
                CONNECTED,
                0,
            )
        {
            ctx.cpu
                .write_mem(connection, &0u32.to_le_bytes())
                .map_err(|_| 610u32)?;
            return Err(8);
        }
        // The guest owns the logical connection. WinINet carries its HTTP
        // requests through the configured host provider.
        ctx.kernel.internet.gprs_ras_entry = Some(name);
        ctx.kernel.internet.gprs_connected = true;
        Ok(())
    })())
}

fn dock_connected(ctx: &CallCtx<'_>) -> bool {
    ctx.kernel
        .dock_link
        .get()
        .is_some_and(|link| link.connected())
}

fn hang_up(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    if handle == DOCK_CONNECTION {
        return finish(
            ctx.kernel
                .dock_link
                .get()
                .filter(|link| link.hang_up())
                .map(|_| ())
                .ok_or(6),
        );
    }
    if handle != GPRS_CONNECTION || ctx.kernel.internet.gprs_ras_entry.take().is_none() {
        return finish(Err(6));
    }
    ctx.kernel.internet.gprs_connected = false;
    finish(Ok(()))
}

fn connection_status(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    let connection = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    let connected = match connection {
        GPRS_CONNECTION if ctx.kernel.internet.gprs_ras_entry.is_some() => {
            active_gprs(ctx).is_some()
        }
        DOCK_CONNECTION if dock_connected(ctx) => true,
        _ => return finish(Err(6)),
    };
    finish((|| {
        let mut status = [0u8; STATUS_SIZE as usize];
        status[..4].copy_from_slice(&STATUS_SIZE.to_le_bytes());
        let state = if connected { CONNECTED } else { DISCONNECTED };
        status[4..8].copy_from_slice(&state.to_le_bytes());
        access(ctx, output, STATUS_SIZE, Prot::WRITE)?;
        ctx.cpu.write_mem(output, &status).map_err(|_| 610u32)?;
        Ok(())
    })())
}

fn get_dial(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    let phonebook = ctx.arg_u32(0)?;
    let output = ctx.arg_u32(1)?;
    let password = ctx.arg_u32(2)?;
    finish((|| {
        if phonebook != 0 {
            return Err(87);
        }
        if word(ctx, output)? != DIAL_SIZE {
            return Err(632);
        }
        let mut dial = read(ctx, output, DIAL_SIZE)?;
        let key = key(&string(&dial[4..46])?)?;
        let entry = load(ctx, &key)?;
        if !entry.dial.is_empty() {
            dial = entry.dial;
        } else {
            dial[46..].fill(0);
        }
        let saved_password = ctx.kernel.registry.value(&key, "PocketHLESessionPassword");
        let mut has_password = 0u32;
        if let Some(RegistryValue::Binary(bytes)) = saved_password {
            if bytes.len() == 514 && string(&bytes).is_ok_and(|value| !value.is_empty()) {
                dial[916..1430].copy_from_slice(&bytes);
                has_password = 1;
            }
        }
        access(ctx, output, DIAL_SIZE, Prot::WRITE)?;
        access(ctx, password, 4, Prot::WRITE)?;
        ctx.cpu.write_mem(output, &dial).map_err(|_| 610u32)?;
        ctx.cpu
            .write_mem(password, &has_password.to_le_bytes())
            .map_err(|_| 610u32)?;
        Ok(())
    })())
}
/// No RAS modem/direct/VPN device driver is installed. Host WinINet and
/// RFCOMM providers are different transports, not fictional RASDEVINFO devices.
fn enumerate_devices(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    const DEVICE_SIZE: u32 = 296;
    let buffer = ctx.arg_u32(0)?;
    let size = ctx.arg_u32(1)?;
    let count = ctx.arg_u32(2)?;
    finish((|| {
        access(ctx, size, 4, Prot::READ | Prot::WRITE)?;
        access(ctx, count, 4, Prot::WRITE)?;
        let capacity = word(ctx, size)?;
        if buffer != 0 && capacity != 0 {
            if capacity < DEVICE_SIZE {
                return Err(603);
            }
            if word(ctx, buffer)? != DEVICE_SIZE {
                return Err(632);
            }
        }
        ctx.cpu
            .write_mem(size, &0u32.to_le_bytes())
            .map_err(|_| 610u32)?;
        ctx.cpu
            .write_mem(count, &0u32.to_le_bytes())
            .map_err(|_| 610u32)?;
        Ok(())
    })())
}
fn set(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(1)?;
    let p = ctx.arg_u32(2)?;
    let size = ctx.arg_u32(3)?;
    let device = ctx.arg_u32(4)?;
    let device_size = ctx.arg_u32(5)?;
    finish((|| {
        let key = key(&name(ctx, n)?)?;
        if !(ENTRY_SIZE..=MAX_BYTES).contains(&size) {
            return Err(632);
        }
        let properties = read(ctx, p, size)?;
        if u32::from_le_bytes(properties[..4].try_into().unwrap()) != ENTRY_SIZE {
            return Err(632);
        }
        // Validate every fixed WCHAR field before persisting opaque properties.
        for (start, end) in [
            (16, 38),
            (38, 296),
            (332, 852),
            (852, 1372),
            (1372, 1892),
            (1892, 1926),
            (1926, 2184),
            (2184, 2250),
            (2250, 2652),
            (2652, 3054),
            (3054, 3456),
        ] {
            string(&properties[start..end])?;
        }
        let device = if device_size == 0 {
            Vec::new()
        } else {
            read(ctx, device, device_size)?
        };
        let mut entry = match load(ctx, &key) {
            Ok(v) => v,
            Err(623) => Entry::default(),
            Err(e) => return Err(e),
        };
        entry.properties = properties;
        entry.device = device;
        save(ctx, &key, &entry)
    })())
}
fn get(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    let n = ctx.arg_u32(1)?;
    let p = ctx.arg_u32(2)?;
    let size = ctx.arg_u32(3)?;
    let device = ctx.arg_u32(4)?;
    let device_size = ctx.arg_u32(5)?;
    finish((|| {
        let name = name(ctx, n)?;
        access(ctx, size, 4, Prot::READ | Prot::WRITE)?;
        let capacity = word(ctx, size)?;
        if p == 0 {
            return Err(610);
        }
        if word(ctx, p)? != ENTRY_SIZE {
            return Err(632);
        }
        let entry = if name.is_empty() {
            let mut entry = Entry {
                properties: vec![0; ENTRY_SIZE as usize],
                ..Entry::default()
            };
            for (offset, value) in [(0, ENTRY_SIZE), (320, 1500), (324, 4), (328, 1), (3456, 1)] {
                entry.properties[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
            }
            entry
        } else {
            load(ctx, &key(&name)?)?
        };
        let needed = entry.properties.len() as u32;
        let device_needed = entry.device.len() as u32;
        let device_capacity = if device_size != 0 {
            access(ctx, device_size, 4, Prot::READ | Prot::WRITE)?;
            word(ctx, device_size)?
        } else {
            if device != 0 {
                return Err(87);
            }
            0
        };
        if capacity >= needed {
            access(ctx, p, needed, Prot::WRITE)?;
        }
        if device != 0 && device_capacity >= device_needed && device_needed != 0 {
            access(ctx, device, device_needed, Prot::WRITE)?;
        }
        ctx.cpu
            .write_mem(size, &needed.to_le_bytes())
            .map_err(|_| 610u32)?;
        if device_size != 0 {
            ctx.cpu
                .write_mem(device_size, &device_needed.to_le_bytes())
                .map_err(|_| 610u32)?;
        }
        if capacity < needed
            || (device_needed != 0
                && device_size != 0
                && (device == 0 || device_capacity < device_needed))
        {
            return Err(603);
        }
        ctx.cpu
            .write_mem(p, &entry.properties)
            .map_err(|_| 610u32)?;
        if device != 0 && device_needed != 0 {
            ctx.cpu
                .write_mem(device, &entry.device)
                .map_err(|_| 610u32)?;
        }
        Ok(())
    })())
}
fn set_dial(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    let p = ctx.arg_u32(1)?;
    let remove = ctx.arg_u32(2)?;
    finish((|| {
        if word(ctx, p)? != DIAL_SIZE {
            return Err(632);
        }
        let mut dial = read(ctx, p, DIAL_SIZE)?;
        let name = string(&dial[4..46])?;
        let key = key(&name)?;
        for (start, end) in [(46, 304), (304, 402), (402, 916), (916, 1430), (1430, 1462)] {
            string(&dial[start..end])?;
        }
        let mut entry = load(ctx, &key)?;
        if remove != 0 {
            dial[916..1430].fill(0);
        }
        let password = dial[916..1430].to_vec();
        dial[916..1430].fill(0);
        // Keep passwords in session memory, outside registry backups.
        entry.dial = dial;
        save(ctx, &key, &entry)?;
        ctx.kernel.registry.set_volatile_value(
            &key,
            "PocketHLESessionPassword",
            RegistryValue::Binary(password),
        );
        // The guest configures this entry after clearing previous RAS
        // connections. Publish the logical connection when it is ready.
        if ctx.kernel.internet.gprs_ras_entry.is_none()
            && ctx.kernel.internet.supports_ras_entry(&name)
        {
            ctx.kernel.internet.gprs_ras_entry = Some(name);
        }
        Ok(())
    })())
}

fn enumerate_entries(ctx: &mut CallCtx<'_>) -> std::result::Result<DispatchOutcome, KernelError> {
    let (reserved, phonebook, output, size, count) = (
        ctx.arg_u32(0)?,
        ctx.arg_u32(1)?,
        ctx.arg_u32(2)?,
        ctx.arg_u32(3)?,
        ctx.arg_u32(4)?,
    );
    if reserved != 0 || phonebook != 0 {
        return finish(Err(87));
    }
    if !crate::guest_memory::access(ctx, size, 4, Prot::READ | Prot::WRITE)?
        || !crate::guest_memory::access(ctx, count, 4, Prot::WRITE)?
    {
        return finish(Err(610));
    }
    let capacity = ctx.cpu.read_u32_le(size)?;
    if output != 0 {
        if !crate::guest_memory::access(ctx, output, 4, Prot::READ)? {
            return finish(Err(610));
        }
        if ctx.cpu.read_u32_le(output)? != NAME_SIZE {
            return finish(Err(632));
        }
    }
    let names = ctx.kernel.registry.subkeys("HKCU\\Comm\\RasBook");
    let Some(needed) = u32::try_from(names.len())
        .ok()
        .and_then(|n| n.checked_mul(NAME_SIZE))
        .filter(|n| *n <= MAX_BYTES)
    else {
        return finish(Err(8));
    };
    let mut data = vec![0; needed as usize];
    for (record, name) in data.chunks_exact_mut(NAME_SIZE as usize).zip(&names) {
        if key(name).is_err() || name.encode_utf16().count() > 20 {
            return finish(Err(621));
        }
        record[..4].copy_from_slice(&NAME_SIZE.to_le_bytes());
        for (index, unit) in name.encode_utf16().enumerate() {
            record[4 + 2 * index..6 + 2 * index].copy_from_slice(&unit.to_le_bytes());
        }
    }
    if needed != 0
        && capacity >= needed
        && !crate::guest_memory::access(ctx, output, needed, Prot::WRITE)?
    {
        return finish(Err(610));
    }
    ctx.cpu.write_mem(size, &needed.to_le_bytes())?;
    ctx.cpu
        .write_mem(count, &(names.len() as u32).to_le_bytes())?;
    if capacity < needed {
        return finish(Err(603));
    }
    if needed != 0 {
        ctx.cpu.write_mem(output, &data)?;
    }
    finish(Ok(()))
}
