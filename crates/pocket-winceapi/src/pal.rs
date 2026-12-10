//! uPhone PAL stream controls for status queries and guest radio power.
use crate::{guest_memory, CallCtx};
use pocket_cpu::Prot;
use pocket_kernel::device_status::{self, RadioMode, SimulatedIdentity, Status};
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
const START_POWER: u32 = 0x27;
const FINISH_POWER: u32 = 0x8000_001f;
const FINISH_POWER_ALTERNATE: u32 = 0x8000_0031;
const DELETE_SIM_SMS: u32 = 0x8000_003a;
const READ_SIM_TOOLKIT_MENU: u32 = 0x8000_003b;
const READ_SIM_TOOLKIT_TEXT: u32 = 0x8000_003c;
const SEND_SIM_TOOLKIT_RESPONSE: u32 = 0x47;
const START_AT: u32 = 0x2a;
const READ_AT: u32 = 0x8000_0022;
const START_OWN_NUMBER: u32 = 0x37;
const READ_OWN_NUMBER: u32 = 0x8000_0029;
const READ_SMS_SUBMISSION: u32 = 0x8000_0023;
const OWN_NUMBER_REPLY_BYTES: u32 = 32;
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
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_READY: u32 = 21;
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
        PREPARE_AT
        | START_POWER
        | FINISH_POWER
        | FINISH_POWER_ALTERNATE
        | START_AT
        | READ_AT
        | START_FACILITY_QUERY
        | START_OWN_NUMBER
        | READ_OWN_NUMBER => stream_request(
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
        DELETE_SIM_SMS
        | READ_SIM_TOOLKIT_MENU
        | READ_SIM_TOOLKIT_TEXT
        | SEND_SIM_TOOLKIT_RESPONSE => {
            let expected = if selector == DELETE_SIM_SMS { 8 } else { 4 };
            if input_len != expected || !guest_memory::access(ctx, input, expected, Prot::READ)? {
                return fail(ctx, ERROR_INVALID_PARAMETER);
            }
            // The virtual SIM starts with empty message storage and no applet.
            // Imported inbox entries are local GTShell files, outside PAL.
            let error = match radio_mode(ctx) {
                RadioMode::Off => ERROR_NOT_READY,
                RadioMode::Host { .. } => ERROR_NOT_SUPPORTED,
                RadioMode::Simulated { .. } if selector == DELETE_SIM_SMS => ERROR_FILE_NOT_FOUND,
                RadioMode::Simulated { .. } => ERROR_NO_MORE_ITEMS,
            };
            fail(ctx, error)
        }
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
            let sms_pending = open.clear_events();
            if let Some(name) = open.notification_event() {
                set_notification(ctx, &name, sms_pending);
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
        | READ_SMS_SUBMISSION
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
                    let mode = radio_mode(ctx);
                    let status = mode.status();
                    response[0] = u8::from(ready(status));
                    publish_sim_notice(ctx, status);
                }
                QUERY_DATA => {
                    let mode = radio_mode(ctx);
                    let status = mode.status();
                    let internet = &ctx.kernel.internet;
                    // Radio data availability alone does not keep a guest RAS
                    // connection active after RasHangUp.
                    let ras_connected = internet.attached_ras_profile.is_none()
                        || internet
                            .gprs_ras_entry
                            .as_deref()
                            .is_some_and(|entry| internet.supports_ras_entry(entry));
                    response[0] = u8::from(
                        ready(status) && mode.radio().data_connected == Some(true) && ras_connected,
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
                    let mode = radio_mode(ctx);
                    let status = mode.status();
                    let (query, result) = if selector == START_REGISTRATION_QUERY {
                        (
                            PalQuery::Registration,
                            Some(u32::from(ready(status) && status.cellular == 0)),
                        )
                    } else if selector == START_SIM_LOCK_QUERY {
                        (PalQuery::SimLock, sim_lock_result(status))
                    } else {
                        let signal = if ready(status) && status.cellular == 0 {
                            mode.radio().signal_percent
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
                READ_REGISTRATION_RESULT
                | READ_SIM_LOCK_RESULT
                | READ_SIGNAL
                | READ_FACILITY
                | READ_SMS_SUBMISSION => {
                    let query = match selector {
                        READ_REGISTRATION_RESULT => PalQuery::Registration,
                        READ_SIM_LOCK_RESULT => PalQuery::SimLock,
                        READ_SIGNAL => PalQuery::Signal,
                        READ_FACILITY => PalQuery::PinLock,
                        READ_SMS_SUBMISSION => PalQuery::SmsSubmitted,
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
        | READ_SIM_LOCK_RESULT
        | READ_SMS_SUBMISSION => fail(ctx, ERROR_INVALID_PARAMETER),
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
        PREPARE_AT | FINISH_POWER => (8, 4),
        FINISH_POWER_ALTERNATE => (4, 4),
        START_POWER => (8, 8),
        START_AT => (260, 8),
        START_FACILITY_QUERY => (12, 8),
        READ_AT => (4, wire.output_len.clamp(1, 256)),
        START_OWN_NUMBER => (4, 8),
        READ_OWN_NUMBER => (4, OWN_NUMBER_REPLY_BYTES),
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
        START_POWER => {
            // The DAL writes a byte into this field and leaves its padding alone.
            let setting = ctx.cpu.read_mem(wire.input + 4, 1)?[0];
            let flight_mode = match setting {
                0 => 1,
                4 => 0,
                _ => return fail(ctx, ERROR_INVALID_PARAMETER),
            };
            let result = open.complete(PalQuery::Power, flight_mode);
            match finish_stream_query(ctx, result) {
                Ok(response) => {
                    if flight_mode != 0 {
                        set_guest_flight_mode(ctx, flight_mode);
                    }
                    response.to_vec()
                }
                Err(error) => return fail(ctx, error),
            }
        }
        FINISH_POWER | FINISH_POWER_ALTERNATE => {
            // Both native paths consume the same completed power-up. The
            // original request carries a setting byte, the alternate has none.
            if selector == FINISH_POWER && ctx.cpu.read_mem(wire.input + 4, 1)?[0] != 3 {
                return fail(ctx, ERROR_INVALID_PARAMETER);
            }
            let Some(flight_mode) = open.take_result(PalQuery::Power) else {
                return fail(ctx, ERROR_NO_MORE_ITEMS);
            };
            set_guest_flight_mode(ctx, flight_mode);
            0u32.to_le_bytes().to_vec()
        }
        START_AT => {
            let raw = ctx.cpu.read_mem(wire.input + 4, 256)?;
            let Some(end) = raw.iter().position(|byte| *byte == 0) else {
                return fail(ctx, ERROR_INVALID_PARAMETER);
            };
            let mode = radio_mode(ctx);
            let status = mode.status();
            let available = ready(status);
            let mut radio = if available {
                mode.radio()
            } else {
                device_status::Radio::default()
            };
            if status.cellular != 0 {
                radio.operator = None;
                radio.operator_code = None;
            }
            let reply = at_reply(&raw[..end], &radio, &mode, available);
            let result = open.complete_payload(PalQuery::At, reply);
            match finish_stream_query(ctx, result) {
                Ok(response) => response.to_vec(),
                Err(error) => return fail(ctx, error),
            }
        }
        START_FACILITY_QUERY => {
            let facility = ctx.cpu.read_u32_le(wire.input + 4)?;
            let mode = ctx.cpu.read_u32_le(wire.input + 8)?;
            if facility != 1 || mode != 1 {
                return fail(ctx, ERROR_NOT_SUPPORTED);
            }
            let Some(enabled) = radio_mode(ctx).radio().pin_lock_enabled else {
                return fail(ctx, ERROR_NOT_SUPPORTED);
            };
            let result = open.complete(PalQuery::PinLock, u32::from(enabled));
            match finish_stream_query(ctx, result) {
                Ok(response) => response.to_vec(),
                Err(error) => return fail(ctx, error),
            }
        }
        START_OWN_NUMBER => {
            let mode = radio_mode(ctx);
            let Some(identity) = mode.simulated_identity() else {
                return fail(ctx, ERROR_NOT_SUPPORTED);
            };
            let number = identity.number.as_bytes();
            if number.len() > SimulatedIdentity::MAX_NUMBER_LEN {
                return fail(ctx, ERROR_INVALID_PARAMETER);
            }
            let mut reply = vec![0; OWN_NUMBER_REPLY_BYTES as usize];
            reply[..number.len()].copy_from_slice(number);
            let result = open.complete_payload(PalQuery::OwnNumber, reply);
            match finish_stream_query(ctx, result) {
                Ok(response) => response.to_vec(),
                Err(error) => return fail(ctx, error),
            }
        }
        READ_AT | READ_OWN_NUMBER => {
            let query = if selector == READ_AT {
                PalQuery::At
            } else {
                PalQuery::OwnNumber
            };
            match open.take_payload(query, output_len as usize) {
                Ok(reply) => reply,
                Err(error) => return fail(ctx, error),
            }
        }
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

fn modem_text(value: &str) -> Option<String> {
    let text: String = value
        .trim()
        .chars()
        .filter(|ch| !matches!(*ch, '"' | '\\') && !ch.is_control())
        .map(|ch| if (ch as u32) <= 255 { ch } else { '?' })
        .take(64)
        .collect();
    (!text.trim().is_empty()).then_some(text)
}

fn at_reply(
    command: &[u8],
    radio: &device_status::Radio,
    mode: &RadioMode,
    available: bool,
) -> Vec<u8> {
    let response = match command {
        b"AT+CGSN" => mode.imei().map(str::to_owned),
        b"AT+CIMI" => mode
            .simulated_identity()
            .map(|identity| identity.imsi.clone()),
        b"AT+CGMM" => radio.modem_model.as_deref().and_then(modem_text),
        b"AT+CGMR" => radio.modem_revision.as_deref().and_then(modem_text),
        // The guest manages its XML-imported messages locally. PAL has no
        // live incoming SMS feed in either radio mode.
        b"AT+CNMI?" if available => Some("+CNMI: 0,0,0,0,0".into()),
        b"AT+COPS=3,0;+COPS?" => Some(radio.operator.as_deref().and_then(modem_text).map_or_else(
            || "+COPS: 0".into(),
            |operator| format!("+COPS: 0,0,\"{operator}\""),
        )),
        b"AT+COPS=3,2;+COPS?" => Some(
            radio
                .operator_code
                .as_ref()
                .filter(|code| {
                    matches!(code.len(), 5 | 6) && code.bytes().all(|byte| byte.is_ascii_digit())
                })
                .map_or_else(
                    || "+COPS: 0".into(),
                    |code| format!("+COPS: 0,2,\"{code}\""),
                ),
        ),
        _ => None,
    };
    let reply = response.map_or_else(
        || "\r\nERROR\r\n".into(),
        |value| format!("{value}\r\n\r\nOK\r\n"),
    );
    reply.chars().map(|ch| ch as u8).chain(Some(0)).collect()
}

fn set_guest_flight_mode(ctx: &mut CallCtx<'_>, flight_mode: u32) {
    ctx.kernel.registry.set_volatile_value(
        r"HKLM\Software\uPhone\Config",
        "FlightMode",
        pocket_kernel::registry::RegistryValue::Dword(flight_mode),
    );
    ctx.kernel.vfs.reset_pal_sim_notices();
}

pub(crate) fn radio_mode(ctx: &CallCtx<'_>) -> RadioMode {
    let flight_mode = matches!(
        ctx.kernel.registry.value(r"HKLM\Software\uPhone\Config", "FlightMode"),
        Some(pocket_kernel::registry::RegistryValue::Dword(mode)) if mode != 0
    );
    if flight_mode {
        RadioMode::Off
    } else {
        ctx.kernel.vfs.radio_mode()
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

pub(crate) fn publish_sms_submission(ctx: &CallCtx<'_>) {
    for name in ctx.kernel.vfs.pal_sms_submitted_events() {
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
            at_reply(
                b"AT+COPS=3,0;+COPS?",
                &radio,
                &RadioMode::Host { imei: None },
                true
            ),
            b"+COPS: 0,0,\"Test Mobile\"\r\n\r\nOK\r\n\0"
        );
        assert_eq!(
            at_reply(
                b"AT+COPS=3,2;+COPS?",
                &radio,
                &RadioMode::Host { imei: None },
                true
            ),
            b"+COPS: 0,2,\"20801\"\r\n\r\nOK\r\n\0"
        );
        assert_eq!(
            at_reply(
                b"AT+COPS=3,0;+COPS?",
                &device_status::Radio::default(),
                &RadioMode::Off,
                true
            ),
            b"+COPS: 0\r\n\r\nOK\r\n\0"
        );
        assert_eq!(
            at_reply(
                b"AT+COPS=1,2,20801",
                &radio,
                &RadioMode::Host { imei: None },
                true
            ),
            b"\r\nERROR\r\n\0"
        );
    }

    #[test]
    fn modem_info_and_sms_notification_commands_report_capabilities() {
        let mode = RadioMode::Simulated {
            data_connected: false,
            operator: "PocketHLE-Telecom".into(),
            signal_percent: 50,
            identity: Default::default(),
        };
        let radio = mode.radio();
        for (command, expected) in [
            (b"AT+CGMM", b"PocketHLE GSM\r\n\r\nOK\r\n\0".as_slice()),
            (b"AT+CGMR", b"1.0.0.0\r\n\r\nOK\r\n\0".as_slice()),
        ] {
            assert_eq!(
                at_reply(command, &radio, &RadioMode::Host { imei: None }, true),
                expected
            );
        }
        let host = device_status::Radio {
            modem_revision: Some("Rev-04\r\n".into()),
            ..Default::default()
        };
        assert_eq!(
            at_reply(b"AT+CGMR", &host, &RadioMode::Host { imei: None }, true),
            b"Rev-04\r\n\r\nOK\r\n\0"
        );
        assert_eq!(
            at_reply(b"AT+CGMM", &host, &RadioMode::Host { imei: None }, true),
            b"\r\nERROR\r\n\0"
        );
        assert_eq!(
            at_reply(b"AT+CNMI?", &host, &RadioMode::Host { imei: None }, true),
            b"+CNMI: 0,0,0,0,0\r\n\r\nOK\r\n\0"
        );
        assert_eq!(
            at_reply(b"AT+CNMI?", &host, &RadioMode::Host { imei: None }, false),
            b"\r\nERROR\r\n\0"
        );
    }

    #[test]
    fn empty_sim_reports_no_sms_or_toolkit_requests() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let handle = kernel.vfs.open_pal(3, 3, 3).unwrap();
        let simulated = RadioMode::Simulated {
            data_connected: false,
            operator: "PocketHLE-Telecom".into(),
            signal_percent: 50,
            identity: Default::default(),
        };
        for (mode, errors) in [
            (RadioMode::Off, [ERROR_NOT_READY; 2]),
            (RadioMode::Host { imei: None }, [ERROR_NOT_SUPPORTED; 2]),
            (simulated, [ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_ITEMS]),
        ] {
            kernel.vfs.set_radio_mode(mode);
            for (selector, len, error) in [
                (DELETE_SIM_SMS, 8, errors[0]),
                (READ_SIM_TOOLKIT_MENU, 4, errors[1]),
                (READ_SIM_TOOLKIT_TEXT, 4, errors[1]),
                (SEND_SIM_TOOLKIT_RESPONSE, 4, errors[1]),
            ] {
                cpu.write_mem(0x1100, &selector.to_le_bytes()).unwrap();
                cpu.write_mem(0x1104, &1u32.to_le_bytes()).unwrap();
                cpu.write_mem(0x1210, &0xfeed_faceu32.to_le_bytes())
                    .unwrap();
                cpu.write_mem(0x1300, &u32::MAX.to_le_bytes()).unwrap();
                let result = call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "coredll.dll",
                    "DeviceIoControl",
                    &[handle, IOCTL_PAL_REQUEST, 0x1100, len, 0x1210, 8, 0x1300],
                );
                assert_eq!(result, DispatchOutcome::ReturnedR0(0));
                assert_eq!(kernel.thread_last_errors.get(&0), Some(&error));
                assert_eq!(cpu.read_u32_le(0x1210).unwrap(), 0xfeed_face);
                assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 0);
            }
        }
    }

    #[test]
    fn simulated_identity_queries_use_native_pal_shapes() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let handle = kernel.vfs.open_pal(3, 3, 3).unwrap();
        kernel
            .vfs
            .pal_open(handle)
            .unwrap()
            .subscribe("PalIdentity".into(), 32);

        let mut control =
            |cpu: &mut pocket_cpu::stub::StubCpu, kernel: &mut _, input: &[u8], capacity| {
                cpu.write_mem(0x1100, input).unwrap();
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
                        input.len() as u32,
                        0x1300,
                        capacity,
                        0x1500,
                        0,
                    ],
                )
            };
        assert_eq!(
            control(&mut cpu, &mut kernel, &START_OWN_NUMBER.to_le_bytes(), 8),
            DispatchOutcome::ReturnedR0(0)
        );
        let identity = SimulatedIdentity {
            imei: "000000000000026".into(),
            imsi: "001010000000002".into(),
            number: "+12025550102".into(),
        };
        let mut own_number = [0; OWN_NUMBER_REPLY_BYTES as usize];
        own_number[..identity.number.len()].copy_from_slice(identity.number.as_bytes());
        kernel.vfs.set_radio_mode(RadioMode::Simulated {
            data_connected: false,
            operator: "PocketHLE-Telecom".into(),
            signal_percent: 50,
            identity: identity.into(),
        });
        for (command, query, expected) in [
            (None, READ_OWN_NUMBER, own_number.as_slice()),
            (
                Some(b"AT+CGSN"),
                READ_AT,
                b"000000000000026\r\n\r\nOK\r\n\0",
            ),
            (
                Some(b"AT+CIMI"),
                READ_AT,
                b"001010000000002\r\n\r\nOK\r\n\0",
            ),
        ] {
            let input = match command {
                None => START_OWN_NUMBER.to_le_bytes().to_vec(),
                Some(command) => {
                    let mut input = vec![0; 260];
                    input[..4].copy_from_slice(&START_AT.to_le_bytes());
                    input[4..4 + command.len()].copy_from_slice(command);
                    input
                }
            };
            assert_eq!(
                control(&mut cpu, &mut kernel, &input, 8),
                DispatchOutcome::ReturnedR0(1)
            );
            let cookie = cpu.read_u32_le(0x1300).unwrap();
            assert_eq!(
                control(&mut cpu, &mut kernel, &NEXT_EVENT.to_le_bytes(), 8),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(cpu.read_u32_le(0x1304).unwrap(), cookie);
            assert_eq!(
                control(
                    &mut cpu,
                    &mut kernel,
                    &query.to_le_bytes(),
                    expected.len() as u32
                ),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(
                cpu.read_mem(0x1300, expected.len() as u32).unwrap(),
                expected
            );
            assert_eq!(cpu.read_u32_le(0x1500).unwrap(), expected.len() as u32);
        }

        let radio = device_status::Radio::default();
        for command in [b"AT+CGSN", b"AT+CIMI"] {
            assert_eq!(
                at_reply(command, &radio, &RadioMode::Host { imei: None }, true),
                b"\r\nERROR\r\n\0"
            );
        }
        let host = RadioMode::Host {
            imei: Some("012345678901234".into()),
        };
        assert_eq!(
            at_reply(b"AT+CGSN", &radio, &host, false),
            b"012345678901234\r\n\r\nOK\r\n\0"
        );
        assert_eq!(
            at_reply(b"AT+CIMI", &radio, &host, true),
            b"\r\nERROR\r\n\0"
        );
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

        for (mode, expected) in [
            (RadioMode::Off, 0),
            (
                RadioMode::Simulated {
                    data_connected: true,
                    operator: "PocketHLE-Telecom".into(),
                    signal_percent: 75,
                    identity: Default::default(),
                },
                1,
            ),
        ] {
            kernel.vfs.set_radio_mode(mode);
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
                assert_eq!(cpu.read_mem(0x1200, 2).unwrap(), [expected, 0xbb]);
                assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 1);
            }
        }
        kernel.internet.attached_ras_profile = Some("Packet data".into());
        cpu.write_mem(0x1100, &QUERY_DATA.to_le_bytes()).unwrap();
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
        assert_eq!(cpu.read_mem(0x1200, 1).unwrap(), [0]);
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
    fn native_radio_power_roundtrip_restores_simulated_service() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let handle = kernel.vfs.open_pal(3, 3, 3).unwrap();
        let name: Vec<_> = "PalPower"
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        cpu.write_mem(0x1400, &name).unwrap();
        assert_ne!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "coredll.dll",
                "CreateEventW",
                &[0, 1, 0, 0x1400]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        kernel
            .vfs
            .pal_open(handle)
            .unwrap()
            .subscribe("PalPower".into(), 32);
        kernel.vfs.set_radio_mode(RadioMode::Simulated {
            data_connected: true,
            operator: "PocketHLE-Telecom".into(),
            signal_percent: 75,
            identity: Default::default(),
        });
        let mut control = |cpu: &mut pocket_cpu::stub::StubCpu,
                           kernel: &mut pocket_kernel::KernelState,
                           selector: u32,
                           param: Option<u8>,
                           output_size| {
            let mut input = selector.to_le_bytes().to_vec();
            if let Some(param) = param {
                input.extend([param, 0xcd, 0xcd, 0xcd]);
            }
            cpu.write_mem(0x1100, &input).unwrap();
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
                    input.len() as u32,
                    0x1200,
                    output_size,
                    0x1300,
                    0,
                ],
            )
        };
        for (command, ready, finish) in [
            (0, 0, FINISH_POWER),
            (4, 1, FINISH_POWER),
            (0, 0, FINISH_POWER_ALTERNATE),
            (4, 1, FINISH_POWER_ALTERNATE),
        ] {
            let param = (finish == FINISH_POWER).then_some(3);
            assert_eq!(
                control(&mut cpu, &mut kernel, START_POWER, Some(command), 8),
                DispatchOutcome::ReturnedR0(1)
            );
            let cookie = cpu.read_u32_le(0x1200).unwrap();
            assert_ne!(cookie, 0);
            assert_eq!(
                control(&mut cpu, &mut kernel, finish, param, 4),
                DispatchOutcome::ReturnedR0(0)
            );
            assert_eq!(
                control(&mut cpu, &mut kernel, NEXT_EVENT, None, 8),
                DispatchOutcome::ReturnedR0(1)
            );
            assert_eq!(cpu.read_u32_le(0x1200).unwrap(), 0x20000000);
            assert_eq!(cpu.read_u32_le(0x1204).unwrap(), cookie);
            assert_eq!(
                control(&mut cpu, &mut kernel, CLEAR_EVENTS, None, 0),
                DispatchOutcome::ReturnedR0(1)
            );
            if command == 4 {
                assert_eq!(
                    control(&mut cpu, &mut kernel, finish, param, 4),
                    DispatchOutcome::ReturnedR0(1)
                );
            }
            for selector in [QUERY_READY, QUERY_DATA] {
                assert_eq!(
                    control(&mut cpu, &mut kernel, selector, None, 1),
                    DispatchOutcome::ReturnedR0(1)
                );
                assert_eq!(cpu.read_mem(0x1200, 1).unwrap(), [ready]);
            }
        }
        assert_eq!(
            kernel.vfs.radio_mode(),
            RadioMode::Simulated {
                data_connected: true,
                operator: "PocketHLE-Telecom".into(),
                signal_percent: 75,
                identity: Default::default(),
            }
        );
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
        assert!(!ready(RadioMode::Off.status()));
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
