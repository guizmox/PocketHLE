//! Read-only uPhone PAL stream controls used by Gizmondo firmware libraries.
use crate::{guest_memory, CallCtx};
use pocket_cpu::Prot;
use pocket_kernel::device_status::{self, Status};
use pocket_kernel::{
    handles::HandleObject,
    vfs::{PalOpen, PalQuery},
    DispatchOutcome, KernelError,
};

const IOCTL_PAL_REQUEST: u32 = 0x8000_e000;
const REGISTER_EVENT: u32 = 0x8000_0001;
const NEXT_EVENT: u32 = 0x8000_0003;
const CLEAR_EVENTS: u32 = 0x8000_0004;
const PREPARE_AT: u32 = 0x8000_000e;
const START_AT: u32 = 0x2a;
const READ_AT: u32 = 0x8000_0022;
const START_SIGNAL_QUERY: u32 = 0x16;
const READ_SIGNAL: u32 = 0x8000_0016;
const START_FACILITY_QUERY: u32 = 0x30;
const READ_FACILITY: u32 = 0x8000_0025;
const QUERY_DATA: u32 = 0x8000_0036;
const QUERY_READY: u32 = 0x8000_0032;
const START_REGISTRATION_QUERY: u32 = 0x2d;
const READ_REGISTRATION_RESULT: u32 = 0x8000_002e;
const START_SIM_LOCK_QUERY: u32 = 0x3c;
const READ_SIM_LOCK_RESULT: u32 = 0x8000_001a;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_NO_MORE_ITEMS: u32 = 259;

fn fail(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    crate::coredll::set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}

fn ready(status: Status) -> bool {
    // Registration and registration failure are separate from a usable radio
    // and SIM. Android reports 1 for an active radio out of service.
    status.airplane != Some(true) && status.sim == 5 && matches!(status.cellular, 0..=2)
}

pub(crate) fn control(
    ctx: &mut CallCtx<'_>,
    open: &PalOpen,
) -> Result<DispatchOutcome, KernelError> {
    // PAL_IOControl requires both GENERIC_READ and GENERIC_WRITE for requests
    // on this multiplexed control, even when a selector only queries state.
    if open.access() != 3 {
        return fail(ctx, ERROR_ACCESS_DENIED);
    }
    if ctx.arg_u32(1)? != IOCTL_PAL_REQUEST {
        return fail(ctx, ERROR_NOT_SUPPORTED);
    }
    let input = ctx.arg_u32(2)?;
    let input_len = ctx.arg_u32(3)?;
    let output = ctx.arg_u32(4)?;
    let output_len = ctx.arg_u32(5)?;
    let returned = ctx.arg_u32(6)?;
    let input_end = input.checked_add(input_len);
    if input_len < 4
        || !guest_memory::access(ctx, input, 4, Prot::READ)?
        || !guest_memory::access(ctx, returned, 4, Prot::WRITE)?
        || input_end.is_none_or(|end| input < returned + 4 && returned < end)
    {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    }

    let selector = ctx.cpu.read_u32_le(input)?;
    log::trace!("PAL1 selector {selector:#010x}");
    ctx.cpu.write_mem(returned, &0u32.to_le_bytes())?;
    match selector {
        PREPARE_AT | START_AT | READ_AT | START_FACILITY_QUERY => stream_request(
            ctx,
            open,
            selector,
            Wire {
                input,
                input_len,
                output,
                output_len,
                returned,
            },
        ),
        REGISTER_EVENT => {
            const REGISTRATION_BYTES: u32 = 72;
            if input_len != REGISTRATION_BYTES
                || !guest_memory::access(ctx, input, REGISTRATION_BYTES, Prot::READ)?
            {
                return fail(ctx, ERROR_INVALID_PARAMETER);
            }
            // PAL takes a mask followed by a NUL-terminated WCHAR[32].
            let mask = ctx.cpu.read_u32_le(input + 4)?;
            let name = guest_memory::text(ctx, input + 8, 32)?;
            let Some(name) = name.filter(|name| !name.is_empty()) else {
                return fail(ctx, ERROR_INVALID_PARAMETER);
            };
            if !matches!(
                ctx.kernel.object_handles.named(&name),
                Some(HandleObject::Event(_))
            ) {
                return fail(ctx, ERROR_INVALID_HANDLE);
            }
            open.subscribe(name, mask);
            Ok(DispatchOutcome::ReturnedR0(1))
        }
        CLEAR_EVENTS if input_len == 4 => {
            open.clear_events();
            if let Some(name) = open.notification_event() {
                set_notification(ctx, &name, false);
            }
            Ok(DispatchOutcome::ReturnedR0(1))
        }
        QUERY_READY
        | NEXT_EVENT
        | START_SIGNAL_QUERY
        | READ_SIGNAL
        | READ_FACILITY
        | QUERY_DATA
        | START_REGISTRATION_QUERY
        | START_SIM_LOCK_QUERY
        | READ_REGISTRATION_RESULT
        | READ_SIM_LOCK_RESULT
            if input_len == 4 =>
        {
            let needed = match selector {
                QUERY_READY | QUERY_DATA => 1,
                NEXT_EVENT => 8,
                _ => 4,
            };
            if output_len < needed {
                return fail(ctx, ERROR_INSUFFICIENT_BUFFER);
            }
            if !guest_memory::access(ctx, output, needed, Prot::WRITE)?
                || (output < returned + 4 && returned < output + needed)
            {
                return fail(ctx, ERROR_INVALID_PARAMETER);
            }
            let mut response = [0; 8];
            match selector {
                QUERY_READY => {
                    let status = read_status(ctx);
                    response[0] = u8::from(ready(status));
                    publish_sim_notice(ctx, status);
                }
                QUERY_DATA => {
                    let status = read_status(ctx);
                    response[0] = u8::from(
                        ready(status) && device_status::host_radio().data_connected == Some(true),
                    );
                }
                NEXT_EVENT => {
                    let Some([code, data]) = open.next_event() else {
                        return fail(ctx, ERROR_NO_MORE_ITEMS);
                    };
                    response[..4].copy_from_slice(&code.to_le_bytes());
                    response[4..].copy_from_slice(&data.to_le_bytes());
                }
                START_REGISTRATION_QUERY | START_SIM_LOCK_QUERY | START_SIGNAL_QUERY => {
                    let status = read_status(ctx);
                    let (query, result) = if selector == START_REGISTRATION_QUERY {
                        (
                            PalQuery::Registration,
                            Some(u32::from(ready(status) && status.cellular == 0)),
                        )
                    } else if selector == START_SIM_LOCK_QUERY {
                        (PalQuery::SimLock, sim_lock_result(status))
                    } else {
                        let signal = if ready(status) && status.cellular == 0 {
                            device_status::host_radio().signal_percent
                        } else {
                            None
                        };
                        // PMS scales the modem's 16-bit quality to a
                        // percentage and uses -1 for no measurement.
                        (
                            PalQuery::Signal,
                            Some(signal.map_or(u32::MAX, |percent| {
                                (u32::from(percent.min(100)) * u32::from(u16::MAX) + 99) / 100
                            })),
                        )
                    };
                    let Some(result) = result else {
                        return fail(ctx, ERROR_NOT_SUPPORTED);
                    };
                    let (cookie, event) = match open.complete(query, result) {
                        Ok(completion) => completion,
                        Err(error) => return fail(ctx, error),
                    };
                    response[..4].copy_from_slice(&cookie.to_le_bytes());
                    set_notification(ctx, &event, true);
                }
                READ_REGISTRATION_RESULT | READ_SIM_LOCK_RESULT | READ_SIGNAL | READ_FACILITY => {
                    let query = match selector {
                        READ_REGISTRATION_RESULT => PalQuery::Registration,
                        READ_SIM_LOCK_RESULT => PalQuery::SimLock,
                        READ_SIGNAL => PalQuery::Signal,
                        READ_FACILITY => PalQuery::PinLock,
                        _ => unreachable!(),
                    };
                    let Some(result) = open.take_result(query) else {
                        return fail(ctx, ERROR_NO_MORE_ITEMS);
                    };
                    response[..4].copy_from_slice(&result.to_le_bytes());
                }
                _ => unreachable!(),
            }
            ctx.cpu.write_mem(output, &response[..needed as usize])?;
            ctx.cpu.write_mem(returned, &needed.to_le_bytes())?;
            Ok(DispatchOutcome::ReturnedR0(1))
        }
        QUERY_READY
        | NEXT_EVENT
        | CLEAR_EVENTS
        | START_SIGNAL_QUERY
        | READ_SIGNAL
        | READ_FACILITY
        | QUERY_DATA
        | START_REGISTRATION_QUERY
        | START_SIM_LOCK_QUERY
        | READ_REGISTRATION_RESULT
        | READ_SIM_LOCK_RESULT => fail(ctx, ERROR_INVALID_PARAMETER),
        _ => {
            log::debug!("PAL1 request {selector:#010x} is unsupported");
            fail(ctx, ERROR_NOT_SUPPORTED)
        }
    }
}

struct Wire {
    input: u32,
    input_len: u32,
    output: u32,
    output_len: u32,
    returned: u32,
}

fn stream_request(
    ctx: &mut CallCtx<'_>,
    open: &PalOpen,
    selector: u32,
    wire: Wire,
) -> Result<DispatchOutcome, KernelError> {
    let (input_len, output_len) = match selector {
        PREPARE_AT => (8, 4),
        START_AT => (260, 8),
        START_FACILITY_QUERY => (12, 8),
        READ_AT => (4, wire.output_len.clamp(1, 256)),
        _ => unreachable!(),
    };
    if wire.input_len != input_len || !guest_memory::access(ctx, wire.input, input_len, Prot::READ)?
    {
        return fail(ctx, ERROR_INVALID_PARAMETER);
    }
    if wire.output_len < output_len
        || !guest_memory::access(ctx, wire.output, output_len, Prot::WRITE)?
        || (wire.output < wire.returned + 4 && wire.returned < wire.output + output_len)
    {
        return fail(ctx, ERROR_INSUFFICIENT_BUFFER);
    }
    let response = match selector {
        PREPARE_AT => 0u32.to_le_bytes().to_vec(),
        START_AT => {
            let raw = ctx.cpu.read_mem(wire.input + 4, 256)?;
            let Some(end) = raw.iter().position(|byte| *byte == 0) else {
                return fail(ctx, ERROR_INVALID_PARAMETER);
            };
            let status = read_status(ctx);
            let radio = (ready(status) && status.cellular == 0)
                .then(device_status::host_radio)
                .unwrap_or_default();
            let result = open.complete_at(at_reply(&raw[..end], &radio));
            match finish_stream_query(ctx, result) {
                Ok(response) => response.to_vec(),
                Err(error) => return fail(ctx, error),
            }
        }
        START_FACILITY_QUERY => {
            let facility = ctx.cpu.read_u32_le(wire.input + 4)?;
            let mode = ctx.cpu.read_u32_le(wire.input + 8)?;
            if facility != 1 || mode != 1 || !ctx.kernel.vfs.host_telephony_allowed() {
                return fail(ctx, ERROR_NOT_SUPPORTED);
            }
            let Some(enabled) = device_status::host_radio().pin_lock_enabled else {
                return fail(ctx, ERROR_NOT_SUPPORTED);
            };
            let result = open.complete(PalQuery::PinLock, u32::from(enabled));
            match finish_stream_query(ctx, result) {
                Ok(response) => response.to_vec(),
                Err(error) => return fail(ctx, error),
            }
        }
        READ_AT => match open.take_at(output_len as usize) {
            Ok(reply) => reply,
            Err(error) => return fail(ctx, error),
        },
        _ => unreachable!(),
    };
    ctx.cpu.write_mem(wire.output, &response)?;
    ctx.cpu
        .write_mem(wire.returned, &(response.len() as u32).to_le_bytes())?;
    Ok(DispatchOutcome::ReturnedR0(1))
}

fn finish_stream_query(
    ctx: &mut CallCtx<'_>,
    result: Result<(u32, String), u32>,
) -> Result<[u8; 8], u32> {
    let (cookie, event) = result?;
    set_notification(ctx, &event, true);
    let mut response = [0; 8];
    response[..4].copy_from_slice(&cookie.to_le_bytes());
    Ok(response)
}

fn at_reply(command: &[u8], radio: &device_status::Radio) -> Vec<u8> {
    let format = match command {
        b"AT+COPS=3,0;+COPS?" => Some((
            0,
            radio
                .operator
                .as_deref()
                .map(|name| {
                    name.chars()
                        .filter(|ch| !matches!(*ch, '"' | '\\') && !ch.is_control())
                        .map(|ch| {
                            if (ch as u32) <= 255 {
                                ch as u8 as char
                            } else {
                                '?'
                            }
                        })
                        .take(64)
                        .collect::<String>()
                })
                .filter(|name| !name.trim().is_empty()),
        )),
        b"AT+COPS=3,2;+COPS?" => Some((
            2,
            radio
                .operator_code
                .as_ref()
                .filter(|code| {
                    matches!(code.len(), 5 | 6) && code.bytes().all(|byte| byte.is_ascii_digit())
                })
                .cloned(),
        )),
        _ => None,
    };
    let reply = match format {
        Some((format, Some(operator))) => {
            format!("+COPS: 0,{format},\"{operator}\"\r\n\r\nOK\r\n")
        }
        Some((_, None)) => "+COPS: 0\r\n\r\nOK\r\n".into(),
        None => "\r\nERROR\r\n".into(),
    };
    reply.chars().map(|ch| ch as u8).chain(Some(0)).collect()
}

fn read_status(ctx: &CallCtx<'_>) -> Status {
    if ctx.kernel.vfs.host_telephony_allowed() && crate::phone_dal::guest_radio_on(ctx) {
        device_status::host_status()
    } else {
        Status {
            airplane: Some(true),
            sim: 1,
            cellular: 3,
            ..Status::UNKNOWN
        }
    }
}

fn sim_lock_result(status: Status) -> Option<u32> {
    match status.sim {
        2 => Some(3), // PIN required
        3 => Some(5), // PUK required
        5 => Some(7), // Unlocked SIM
        _ => None,
    }
}

fn publish_sim_notice(ctx: &CallCtx<'_>, status: Status) {
    if status.airplane == Some(true) {
        return;
    }
    // PDM SIM category 8, subtypes PIN, PUK, ready and missing.
    let code = match status.sim {
        1 => 0x2004,
        2 => 0x2001,
        3 => 0x2002,
        5 => 0x2003,
        _ => return,
    };
    for name in ctx.kernel.vfs.pal_sim_notifications(code) {
        set_notification(ctx, &name, true);
    }
}

fn set_notification(ctx: &CallCtx<'_>, name: &str, signalled: bool) {
    if let Some(HandleObject::Event(id)) = ctx.kernel.object_handles.named(name) {
        if let Some(mut event) = ctx.kernel.events.get_mut(&id) {
            event.signalled = signalled;
        }
    }
}

pub(crate) fn unsupported_stream(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    fail(ctx, ERROR_NOT_SUPPORTED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;

    #[test]
    fn operator_queries_expose_only_the_current_network() {
        let radio = device_status::Radio {
            operator: Some("Test\r\n\" Mobile".into()),
            operator_code: Some("20801".into()),
            ..device_status::Radio::default()
        };
        assert_eq!(
            at_reply(b"AT+COPS=3,0;+COPS?", &radio),
            b"+COPS: 0,0,\"Test Mobile\"\r\n\r\nOK\r\n\0"
        );
        assert_eq!(
            at_reply(b"AT+COPS=3,2;+COPS?", &radio),
            b"+COPS: 0,2,\"20801\"\r\n\r\nOK\r\n\0"
        );
        assert_eq!(
            at_reply(b"AT+COPS=3,0;+COPS?", &device_status::Radio::default()),
            b"+COPS: 0\r\n\r\nOK\r\n\0"
        );
        assert_eq!(at_reply(b"AT+COPS=1,2,20801", &radio), b"\r\nERROR\r\n\0");
    }

    #[test]
    fn pal_stream_dispatches_queries_and_keeps_guest_buffer_bounds() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        kernel.registry.set_volatile_value(
            r"HKLM\System\Platform",
            "PlatformType",
            pocket_kernel::registry::RegistryValue::Sz("Gizmondo Terminal".into()),
        );
        let path: Vec<_> = "PAL1:"
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        cpu.write_mem(0x1000, &path).unwrap();
        let DispatchOutcome::ReturnedR0(handle) = call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "CreateFileW",
            &[0x1000, 0xc0000000, 3, 0, 3, 0, 0],
        ) else {
            panic!("PAL open must complete synchronously");
        };
        assert!(kernel.vfs.pal_open(handle).is_some());

        for selector in [QUERY_READY, QUERY_DATA] {
            cpu.write_mem(0x1100, &selector.to_le_bytes()).unwrap();
            cpu.write_mem(0x1200, &[0xaa, 0xbb]).unwrap();
            assert_eq!(
                call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    "DeviceIoControl",
                    &[handle, IOCTL_PAL_REQUEST, 0x1100, 4, 0x1200, 1, 0x1300, 0]
                ),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(cpu.read_mem(0x1200, 2).unwrap(), [0, 0xbb]);
            assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 1);
        }
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "DeviceIoControl",
                &[handle, IOCTL_PAL_REQUEST, 0x1100, 4, 0x1200, 0, 0x1300, 0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(kernel.thread_last_errors[&0], ERROR_INSUFFICIENT_BUFFER);
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 0);
    }

    #[test]
    fn named_notifications_can_be_registered_and_cleared() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let handle = kernel.vfs.open_pal(3, 3, 3).unwrap();
        let name: Vec<_> = "PmsPalEvent"
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        let mut request = [0u8; 72];
        request[..4].copy_from_slice(&REGISTER_EVENT.to_le_bytes());
        request[4..8].copy_from_slice(&1u32.to_le_bytes());
        request[8..8 + name.len()].copy_from_slice(&name);
        cpu.write_mem(0x1100, &request).unwrap();
        let DispatchOutcome::ReturnedR0(event) = call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "CreateEventW",
            &[0, 1, 1, 0x1108],
        ) else {
            panic!("event creation must complete synchronously");
        };
        assert_ne!(event, 0);
        let mut control = |cpu: &mut _, kernel: &mut _, input_len| {
            call(
                cpu,
                kernel,
                &mut dispatcher,
                "coredll.dll",
                "DeviceIoControl",
                &[
                    handle,
                    IOCTL_PAL_REQUEST,
                    0x1100,
                    input_len,
                    0x1200,
                    8,
                    0x1300,
                    0,
                ],
            )
        };
        assert_eq!(
            control(&mut cpu, &mut kernel, 72),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(
            kernel
                .vfs
                .pal_open(handle)
                .unwrap()
                .notification_event()
                .as_deref(),
            Some("PmsPalEvent")
        );
        assert!(kernel.events.get(&event).unwrap().signalled);
        cpu.write_mem(0x1100, &CLEAR_EVENTS.to_le_bytes()).unwrap();
        assert_eq!(
            control(&mut cpu, &mut kernel, 4),
            DispatchOutcome::ReturnedR0(1)
        );
        assert!(!kernel.events.get(&event).unwrap().signalled);
        cpu.write_mem(0x1100, &NEXT_EVENT.to_le_bytes()).unwrap();
        assert_eq!(
            control(&mut cpu, &mut kernel, 4),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(kernel.thread_last_errors[&0], ERROR_NO_MORE_ITEMS);
    }

    #[test]
    fn registration_completes_on_the_open_description() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let handle = kernel.vfs.open_pal(3, 3, 3).unwrap();
        let alias = handle + 10;
        assert!(kernel.vfs.duplicate_file(handle, alias));
        let event_name: Vec<_> = "PmsQueryEvent"
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        cpu.write_mem(0x1400, &event_name).unwrap();
        let DispatchOutcome::ReturnedR0(event) = call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "CreateEventW",
            &[0, 1, 0, 0x1400],
        ) else {
            panic!("event creation must complete synchronously");
        };
        kernel
            .vfs
            .pal_open(handle)
            .unwrap()
            .subscribe("PmsQueryEvent".into(), 32);

        let mut control =
            |cpu: &mut pocket_cpu::stub::StubCpu, kernel: &mut _, selector: u32, length| {
                cpu.write_mem(0x1100, &selector.to_le_bytes()).unwrap();
                call(
                    cpu,
                    kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    "DeviceIoControl",
                    &[
                        alias,
                        IOCTL_PAL_REQUEST,
                        0x1100,
                        4,
                        0x1200,
                        length,
                        0x1300,
                        0,
                    ],
                )
            };
        assert_eq!(
            control(&mut cpu, &mut kernel, START_REGISTRATION_QUERY, 4),
            DispatchOutcome::ReturnedR0(1)
        );
        let cookie = cpu.read_u32_le(0x1200).unwrap();
        assert_ne!(cookie, 0);
        assert!(kernel.events.get(&event).unwrap().signalled);
        assert_eq!(
            control(&mut cpu, &mut kernel, NEXT_EVENT, 8),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 0x20000000);
        assert_eq!(cpu.read_u32_le(0x1204).unwrap(), cookie);
        assert_eq!(
            control(&mut cpu, &mut kernel, CLEAR_EVENTS, 0),
            DispatchOutcome::ReturnedR0(1)
        );
        assert!(!kernel.events.get(&event).unwrap().signalled);
        assert_eq!(
            control(&mut cpu, &mut kernel, READ_REGISTRATION_RESULT, 4),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 0);
        assert_eq!(
            control(&mut cpu, &mut kernel, READ_REGISTRATION_RESULT, 4),
            DispatchOutcome::ReturnedR0(0)
        );
        kernel
            .vfs
            .pal_open(handle)
            .unwrap()
            .complete(PalQuery::SimLock, 7)
            .unwrap();
        assert_eq!(
            control(&mut cpu, &mut kernel, NEXT_EVENT, 8),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(
            control(&mut cpu, &mut kernel, CLEAR_EVENTS, 0),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(
            control(&mut cpu, &mut kernel, READ_SIM_LOCK_RESULT, 4),
            DispatchOutcome::ReturnedR0(1)
        );
        assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 7);
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 4);
    }

    #[test]
    fn readiness_uses_the_host_radio_and_sim_state() {
        let out_of_service = Status {
            airplane: Some(false),
            sim: 5,
            cellular: 1,
            active_sync: false,
        };
        assert!(ready(out_of_service));
        assert!(!ready(Status::UNKNOWN));
        assert!(!ready(Status::SIMULATED));
        assert!(!ready(Status {
            airplane: Some(true),
            ..out_of_service
        }));
        assert!(!ready(Status {
            sim: 1,
            ..out_of_service
        }));
    }
}
