//! Outbound text entry point of the uPhone PMS messaging DLL.
use crate::{coredll, guest_memory, pal, CallCtx, WinCeDispatcher};
use pocket_cpu::{regs::ArmReg, Cpu};
use pocket_kernel::device_status::{self, RadioMode};
use pocket_kernel::sms::{Message, Outcome, Pending};
use pocket_kernel::{DispatchOutcome, KernelError, Thunk};
use pocket_pe::{ImportBinding, ImportSymbol};
use std::time::{Duration, Instant};

const DLL: &str = "pmsmessaging.dll";
const SEND: &str = "?SmsSend@@YA_NPBG00W4tPMSMessagingType@@W4tPMSMessagingValidity@@_NF@Z";

pub(crate) fn register(dispatch: &mut WinCeDispatcher) {
    dispatch.register_handler(DLL, SEND, send);
}

pub(crate) fn owns_import(import: &ImportSymbol) -> bool {
    is_submit_export(&import.dll, &import.binding)
}

fn is_submit_export(dll: &str, binding: &ImportBinding) -> bool {
    dll.eq_ignore_ascii_case(DLL) && matches!(binding, ImportBinding::Name(name) if name == SEND)
}

/// Native-DAL checkpoints made before the SMS bridge may have a direct
/// native SmsSend IAT entry. The main executable's original thunk survives
/// in the checkpoint, so retain it as the sole entry point on future calls.
pub fn restore_sms_imports(cpu: &mut dyn Cpu, thunks: &[Thunk]) -> Result<(), KernelError> {
    for thunk in thunks
        .iter()
        .filter(|thunk| thunk.iat_va != 0 && is_submit_export(&thunk.dll, &thunk.binding))
    {
        if cpu.read_u32_le(thunk.iat_va)? != thunk.thunk_va {
            cpu.write_mem(thunk.iat_va, &thunk.thunk_va.to_le_bytes())?;
        }
    }
    Ok(())
}

fn send(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let caller = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    let now = Instant::now();
    let host_radio = pal::radio_mode(ctx) == RadioMode::Host;
    if let Some(pending) = ctx.kernel.outbound_sms.as_mut() {
        if pending.caller != caller {
            return fail(ctx, 170); // ERROR_BUSY
        }
        let error = if now >= pending.deadline {
            Some(1460) // ERROR_TIMEOUT
        } else if !host_radio {
            Some(1223) // ERROR_CANCELLED
        } else {
            None
        };
        let result = if let Some(error) = error {
            ctx.kernel.clear_outbound_sms();
            return fail(ctx, error);
        } else {
            pending.operation.poll()
        };
        if let Some(result) = result {
            ctx.kernel.clear_outbound_sms();
            return match result {
                Outcome::Submitted => {
                    // The native PMS worker signals the guest's send event
                    // after fetching the submission reference from PAL.
                    pal::publish_sms_submission(ctx);
                    Ok(DispatchOutcome::ReturnedR0(1))
                }
                Outcome::Cancelled => fail(ctx, 1223), // ERROR_CANCELLED
                Outcome::Failed => fail(ctx, 31),      // ERROR_GEN_FAILURE
            };
        }
    } else {
        if !host_radio {
            return fail(ctx, 50); // ERROR_NOT_SUPPORTED
        }
        let number = ctx.arg_u32(0)?;
        let text = ctx.arg_u32(1)?;
        let Some((number, text)) =
            guest_memory::text(ctx, number, 22)?.zip(guest_memory::text(ctx, text, 161)?)
        else {
            return fail(ctx, 87); // ERROR_INVALID_PARAMETER
        };
        let Some(message) = Message::new(number, text) else {
            return fail(ctx, 87);
        };
        let Some(operation) = device_status::submit_sms(message) else {
            return fail(ctx, 50);
        };
        ctx.kernel.outbound_sms = Some(Pending {
            caller,
            operation,
            deadline: now + Duration::from_secs(180),
        });
    }
    // SmsSend returns a C++ bool synchronously. Yield the calling guest
    // thread while PocketHLE displays the prompt and the host sends the SMS.
    Ok(
        coredll::wait_display_until(ctx, now + Duration::from_millis(32))?
            .unwrap_or(DispatchOutcome::JumpTo(ctx.thunk.thunk_va)),
    )
}

fn fail(ctx: &mut CallCtx<'_>, error: u32) -> Result<DispatchOutcome, KernelError> {
    coredll::set_thread_error(ctx, error);
    Ok(DispatchOutcome::ReturnedR0(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pocket_cpu::{stub::StubCpu, Prot};

    #[test]
    fn guest_sms_waits_for_consent_and_the_modem_result() {
        use crate::bluetooth::tests::{call, setup};
        use pocket_kernel::sms::Operation;
        use std::sync::{mpsc, Arc, Mutex};

        type Request = (Message, mpsc::Sender<Outcome>);

        struct Host(Mutex<Vec<Request>>);

        struct ModemResult(mpsc::Receiver<Outcome>);
        impl Operation for ModemResult {
            fn poll(&mut self) -> Option<Outcome> {
                self.0.try_recv().ok()
            }
        }

        impl device_status::Backend for Host {
            fn read(&self) -> Option<device_status::Status> {
                None
            }

            fn submit_sms(&self, message: Message) -> Option<Box<dyn Operation>> {
                let (result, pending) = mpsc::channel();
                self.0.lock().unwrap().push((message, result));
                Some(Box::new(ModemResult(pending)))
            }
        }

        struct InstalledHost(Arc<dyn device_status::Backend>);
        impl Drop for InstalledHost {
            fn drop(&mut self) {
                device_status::remove_host(&self.0);
            }
        }

        let host = Arc::new(Host(Mutex::new(Vec::new())));
        let installed = InstalledHost(host.clone());
        device_status::install_host(installed.0.clone());
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        kernel.vfs.set_radio_mode(RadioMode::Host);
        let pal = kernel.vfs.open_pal(3, 3, 3).unwrap();
        let event_name: Vec<_> = "SmsTestEvent"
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
            &[0, 0, 0, 0x1400],
        ) else {
            panic!("event creation must complete synchronously");
        };
        kernel
            .vfs
            .pal_open(pal)
            .unwrap()
            .subscribe("SmsTestEvent".into(), 7);

        const NUMBER: &str = "+12025550101";
        const TEXT: &str = "PocketHLE SMS submission test";
        for (address, value) in [(0x1000, NUMBER), (0x1100, TEXT)] {
            let bytes: Vec<_> = value
                .encode_utf16()
                .chain(Some(0))
                .flat_map(u16::to_le_bytes)
                .collect();
            cpu.write_mem(address, &bytes).unwrap();
        }

        let guest_send = |cpu: &mut _, kernel: &mut _, dispatcher: &mut _| {
            call(cpu, kernel, dispatcher, DLL, SEND, &[0x1000, 0x1100])
        };
        let pal_control = |cpu: &mut StubCpu, kernel: &mut _, dispatcher: &mut _, selector: u32| {
            cpu.write_mem(0x1200, &selector.to_le_bytes()).unwrap();
            call(
                cpu,
                kernel,
                dispatcher,
                "coredll.dll",
                "DeviceIoControl",
                &[pal, 0x8000_e000, 0x1200, 4, 0x1300, 8, 0x1310, 0],
            )
        };
        let reenter = DispatchOutcome::JumpTo(0x7000_0000);
        for (modem_result, guest_result, error) in [
            (Outcome::Submitted, 1, None),
            (Outcome::Cancelled, 0, Some(1223)),
            (Outcome::Failed, 0, Some(31)),
        ] {
            assert_eq!(guest_send(&mut cpu, &mut kernel, &mut dispatcher), reenter);
            let (message, result) = {
                let mut requests = host.0.lock().unwrap();
                assert_eq!(requests.len(), 1);
                requests.pop().unwrap()
            };
            assert_eq!(
                (message.number.as_str(), message.text.as_str()),
                (NUMBER, TEXT)
            );

            // Pending consent and pending transport both keep the vendor call
            // blocked. The retries must never prompt for the message twice.
            assert_eq!(guest_send(&mut cpu, &mut kernel, &mut dispatcher), reenter);
            if !matches!(modem_result, Outcome::Cancelled) {
                assert_eq!(guest_send(&mut cpu, &mut kernel, &mut dispatcher), reenter);
            }
            assert!(host.0.lock().unwrap().is_empty());

            assert_eq!(
                pal_control(&mut cpu, &mut kernel, &mut dispatcher, 0x8000_0003),
                DispatchOutcome::ReturnedR0(0)
            );
            result.send(modem_result).unwrap();
            assert_eq!(
                guest_send(&mut cpu, &mut kernel, &mut dispatcher),
                DispatchOutcome::ReturnedR0(guest_result)
            );
            assert!(kernel.outbound_sms.is_none());
            if guest_result == 1 {
                assert!(kernel.events.get(&event).unwrap().signalled);
                assert_eq!(
                    pal_control(&mut cpu, &mut kernel, &mut dispatcher, 0x8000_0003),
                    DispatchOutcome::ReturnedR0(1)
                );
                assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 0x0804);
                assert_eq!(
                    pal_control(&mut cpu, &mut kernel, &mut dispatcher, 0x8000_0023),
                    DispatchOutcome::ReturnedR0(1)
                );
                assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 0);
            }
            if let Some(error) = error {
                assert_eq!(kernel.thread_last_errors.get(&0), Some(&error));
            }
            assert_eq!(
                pal_control(&mut cpu, &mut kernel, &mut dispatcher, 0x8000_0003),
                DispatchOutcome::ReturnedR0(0)
            );
        }
    }

    #[test]
    fn old_snapshot_recovers_sms_thunk_without_touching_other_pms_imports() {
        let mut cpu = StubCpu::new();
        cpu.map_region(0x1000, 0x1000, Prot::READ | Prot::WRITE)
            .unwrap();
        let sms = Thunk {
            thunk_va: 0x7000_0020,
            iat_va: 0x1010,
            dll: DLL.into(),
            binding: ImportBinding::Name(SEND.into()),
            friendly_name: None,
        };
        let other = Thunk {
            iat_va: 0x1014,
            binding: ImportBinding::Name("?SmsGetAll@@YA_NAAPAUtPMSMessage@@AAK@Z".into()),
            ..sms.clone()
        };
        cpu.write_mem(sms.iat_va, &0x3000_1000u32.to_le_bytes())
            .unwrap();
        cpu.write_mem(other.iat_va, &0x3000_2000u32.to_le_bytes())
            .unwrap();
        restore_sms_imports(&mut cpu, &[sms, other]).unwrap();
        assert_eq!(cpu.read_u32_le(0x1010).unwrap(), 0x7000_0020);
        assert_eq!(cpu.read_u32_le(0x1014).unwrap(), 0x3000_2000);
    }
}
