//! ModemManager D-Bus calls. Pass message contents directly in the D-Bus
//! payload, avoiding exposure in subprocess arguments and diagnostic output.

use libloading::Library;
use pocket_core::kernel::sms::Message;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr::{null, null_mut, NonNull};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};

pub(super) const MESSAGING: &str = "org.freedesktop.ModemManager1.Modem.Messaging";
const SMS: &CStr = c"org.freedesktop.ModemManager1.Sms";
const SERVICE: &CStr = c"org.freedesktop.ModemManager1";

struct Owned {
    value: NonNull<c_void>,
    free: unsafe extern "C" fn(*mut c_void),
}

impl Owned {
    fn new(value: *mut c_void, free: unsafe extern "C" fn(*mut c_void)) -> Option<Self> {
        Some(Self {
            value: NonNull::new(value)?,
            free,
        })
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // The GLib function which returned the value transferred a reference.
        unsafe { (self.free)(self.value.as_ptr()) };
    }
}

type Bus = unsafe extern "C" fn(c_int, *mut c_void, *mut *mut c_void) -> *mut c_void;
type Call = unsafe extern "C" fn(
    *mut c_void,
    *const c_char,
    *const c_char,
    *const c_char,
    *const c_char,
    *mut c_void,
    *const c_void,
    c_int,
    c_int,
    *mut c_void,
    *mut *mut c_void,
) -> *mut c_void;
type Parse = unsafe extern "C" fn(
    *const c_void,
    *const c_char,
    *const c_char,
    *mut *const c_char,
    *mut *mut c_void,
) -> *mut c_void;

pub(super) fn send(path: &str, message: Message, active: &AtomicBool) -> Option<bool> {
    // GIO registers types and may retain worker threads for the system bus.
    // Keep its code loaded for their lifetime; per-send references still drop
    // on the sending worker.
    static GIO: OnceLock<Option<Library>> = OnceLock::new();
    unsafe {
        let gio = GIO
            .get_or_init(|| Library::new("libgio-2.0.so.0").ok())
            .as_ref()?;
        let bus = gio.get::<Bus>(b"g_bus_get_sync\0").ok()?;
        let call = gio.get::<Call>(b"g_dbus_connection_call_sync\0").ok()?;
        let parse = gio.get::<Parse>(b"g_variant_parse\0").ok()?;
        let unref = *gio.get(b"g_variant_unref\0").ok()?;
        let unref_object = *gio.get(b"g_object_unref\0").ok()?;
        let child = gio
            .get::<unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void>(
                b"g_variant_get_child_value\0",
            )
            .ok()?;
        let string = gio
            .get::<unsafe extern "C" fn(*mut c_void, *mut usize) -> *const c_char>(
                b"g_variant_get_string\0",
            )
            .ok()?;
        let conn = Owned::new(bus(1, null_mut(), null_mut()), unref_object)?; // G_BUS_TYPE_SYSTEM
        let call = |path: &CStr,
                    interface: &CStr,
                    method: &CStr,
                    args: *mut c_void,
                    reply: &CStr,
                    timeout| {
            let response = call(
                conn.value.as_ptr(),
                SERVICE.as_ptr(),
                path.as_ptr(),
                interface.as_ptr(),
                method.as_ptr(),
                args,
                reply.as_ptr().cast(),
                1,
                timeout,
                null_mut(),
                null_mut(),
            );
            // G_DBUS_CALL_FLAGS_NO_AUTO_START
            Owned::new(response, unref)
        };
        let path = CString::new(path).ok()?;
        let messaging = CString::new(MESSAGING).ok()?;
        let payload = CString::new(format!(
            "({{'number': <{}>, 'text': <{}>}},)",
            serde_json::to_string(&message.number).ok()?,
            serde_json::to_string(&message.text).ok()?,
        ))
        .ok()?;
        if !active.load(Ordering::Acquire) {
            return Some(false);
        }
        // g_variant_parse returns a non-floating reference. The D-Bus call
        // borrows it and the local guard releases it after the call returns.
        let args = Owned::new(
            parse(null(), payload.as_ptr(), null(), null_mut(), null_mut()),
            unref,
        )?;
        let created = call(
            &path,
            &messaging,
            c"Create",
            args.value.as_ptr(),
            c"(o)",
            5_000,
        )?;
        let object = Owned::new(child(created.value.as_ptr(), 0), unref)?;
        let sms_path = string(object.value.as_ptr(), null_mut());
        if sms_path.is_null() {
            return None;
        }
        let sms_path = CStr::from_ptr(sms_path);
        let sent = active.load(Ordering::Acquire)
            && call(sms_path, SMS, c"Send", null_mut(), c"()", 60_000).is_some();
        let delete = CString::new(format!("(objectpath {:?},)", sms_path.to_str().ok()?)).ok()?;
        if let Some(args) = Owned::new(
            parse(null(), delete.as_ptr(), null(), null_mut(), null_mut()),
            unref,
        ) {
            let _ = call(
                &path,
                &messaging,
                c"Delete",
                args.value.as_ptr(),
                c"()",
                5_000,
            );
        }
        Some(sent)
    }
}
