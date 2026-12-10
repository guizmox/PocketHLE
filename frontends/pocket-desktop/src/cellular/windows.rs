use super::{no_modem, Radio, Status};
use std::{ffi::c_void, ptr};
use windows::core::{IUnknown, Interface};
use windows::Win32::{
    NetworkManagement::MobileBroadband::{
        IMbnInterface, IMbnInterfaceManager, IMbnRadio, IMbnRegistration, IMbnSignal,
        MbnInterfaceManager, MBN_RADIO_OFF, MBN_READY_STATE_DEVICE_BLOCKED,
        MBN_READY_STATE_DEVICE_LOCKED, MBN_READY_STATE_INITIALIZED,
        MBN_READY_STATE_SIM_NOT_INSERTED, MBN_REGISTER_STATE_DENIED, MBN_REGISTER_STATE_HOME,
        MBN_REGISTER_STATE_PARTNER, MBN_REGISTER_STATE_ROAMING,
    },
    System::{
        Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
            SAFEARRAY,
        },
        Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound},
    },
};

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // This thread owns the successful CoInitializeEx call.
        unsafe { CoUninitialize() };
    }
}

struct Interfaces(*mut SAFEARRAY);

impl Drop for Interfaces {
    fn drop(&mut self) {
        // MBN transfers ownership of its one dimensional interface array.
        unsafe {
            let _ = SafeArrayDestroy(self.0);
        }
    }
}

pub(super) fn read() -> Option<(Status, Radio)> {
    // The interface pointers and array never leave this thread.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let _apartment = Apartment;
        let manager: IMbnInterfaceManager =
            match CoCreateInstance(&MbnInterfaceManager, None, CLSCTX_ALL) {
                Ok(manager) => manager,
                Err(_) => return Some(no_modem()),
            };
        let array = manager.GetInterfaces().ok()?;
        if array.is_null() {
            return Some(no_modem());
        }
        let array = Interfaces(array);
        let start = SafeArrayGetLBound(array.0, 1).ok()?;
        let end = SafeArrayGetUBound(array.0, 1).ok()?;
        let mut sample = None;
        for index in start..=end {
            let mut raw = ptr::null_mut::<c_void>();
            if SafeArrayGetElement(array.0, &index, (&mut raw as *mut *mut c_void).cast()).is_err()
                || raw.is_null()
            {
                continue;
            }
            // SafeArrayGetElement retained a reference for the caller.
            let unknown = IUnknown::from_raw(raw);
            let Some(status) = unknown
                .cast::<IMbnInterface>()
                .ok()
                .and_then(|interface| modem(&interface))
            else {
                continue;
            };
            if status.0.cellular == 0 {
                return Some(status);
            }
            sample = Some(status);
        }
        Some(sample.unwrap_or_else(no_modem))
    }
}

unsafe fn modem(interface: &IMbnInterface) -> Option<(Status, Radio)> {
    let ready = unsafe { interface.GetReadyState() }.ok()?;
    let radio = interface.cast::<IMbnRadio>().ok();
    let airplane = radio.and_then(|radio| unsafe {
        Some(
            radio.SoftwareRadioState().ok()? == MBN_RADIO_OFF
                || radio.HardwareRadioState().ok()? == MBN_RADIO_OFF,
        )
    });
    let registration = interface.cast::<IMbnRegistration>().ok()?;
    let network = unsafe { registration.GetRegisterState() }.ok();
    let service = match (airplane, network) {
        (Some(true), _) => 3,
        (
            _,
            Some(MBN_REGISTER_STATE_HOME | MBN_REGISTER_STATE_ROAMING | MBN_REGISTER_STATE_PARTNER),
        ) => 0,
        (_, Some(MBN_REGISTER_STATE_DENIED)) => 2,
        (_, Some(_)) => 1,
        _ => u8::MAX,
    };
    let signal = interface
        .cast::<IMbnSignal>()
        .ok()
        .and_then(|signal| unsafe { signal.GetSignalStrength().ok() })
        .filter(|value| *value <= 31)
        .map(|value| ((value * 100 + 15) / 31) as u8);
    let mut activation = Default::default();
    let mut profile = Default::default();
    let data_connected = unsafe {
        interface.GetConnection().ok().and_then(|connection| {
            connection
                .GetConnectionState(&mut activation, &mut profile)
                .ok()
                .map(|_| activation.0 == 1)
        })
    };
    Some((
        Status {
            airplane,
            sim: match ready {
                MBN_READY_STATE_INITIALIZED => 5,
                MBN_READY_STATE_SIM_NOT_INSERTED => 1,
                MBN_READY_STATE_DEVICE_LOCKED => 2,
                MBN_READY_STATE_DEVICE_BLOCKED => 3,
                _ => 0,
            },
            cellular: service,
            ..Status::UNKNOWN
        },
        Radio {
            operator: unsafe { registration.GetProviderName() }
                .ok()
                .map(|value| value.to_string()),
            operator_code: unsafe { registration.GetProviderID() }
                .ok()
                .map(|value| value.to_string()),
            signal_percent: signal,
            data_connected,
            pin_lock_enabled: matches!(
                ready,
                MBN_READY_STATE_DEVICE_LOCKED | MBN_READY_STATE_DEVICE_BLOCKED
            )
            .then_some(true),
            ..Radio::default()
        },
    ))
}

pub(super) fn sms_transport(_sample: &super::Sample) -> Option<super::sms::Transport> {
    Some(Box::new(|message, active| {
        send_sms(message, active).unwrap_or(false)
    }))
}

fn send_sms(
    message: pocket_core::kernel::sms::Message,
    active: &std::sync::atomic::AtomicBool,
) -> Option<bool> {
    use std::sync::atomic::Ordering;
    use windows::core::HSTRING;
    use windows::Devices::Sms::{SmsDevice2, SmsTextMessage2};
    use windows::Foundation::AsyncStatus;
    use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

    struct Runtime;
    impl Drop for Runtime {
        fn drop(&mut self) {
            unsafe { RoUninitialize() };
        }
    }

    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.ok()?;
    let _runtime = Runtime;
    let device = SmsDevice2::GetDefault().ok()?;
    let sms = SmsTextMessage2::new().ok()?;
    sms.SetTo(&HSTRING::from(message.number)).ok()?;
    sms.SetBody(&HSTRING::from(message.text)).ok()?;
    if !active.load(Ordering::Acquire) {
        return Some(false);
    }
    let result = device.SendMessageAndGetResultAsync(&sms).ok()?;
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while result.Status().ok()? == AsyncStatus::Started {
        if !active.load(Ordering::Acquire) || std::time::Instant::now() >= limit {
            let _ = result.Cancel();
            return Some(false);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    result.GetResults().ok()?.IsSuccessful().ok()
}
