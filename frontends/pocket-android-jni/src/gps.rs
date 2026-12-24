//! Foreground Android location mailbox bridge, fixed 64-byte LE packet.
use crate::sensor::{Bridge, Mailbox};
use jni::{objects::JClass, JNIEnv};
use pocket_core::kernel::gps::{self, Backend, Capture, Position, Result};
use std::sync::Arc;
pub fn install(env: &mut JNIEnv<'_>, class: &JClass<'_>) -> jni::errors::Result<()> {
    gps::install_host(Arc::new(Bridge::new(env, class)?));
    Ok(())
}
impl Backend for Bridge {
    fn start(&self) -> Result<Box<dyn Capture>> {
        let mailbox = self.open("gpsOpen", "gpsRead", "gpsClose")?;
        Ok(Box::new(JavaCapture { mailbox }))
    }
}
struct JavaCapture {
    mailbox: Mailbox,
}
impl Capture for JavaCapture {
    fn latest(&mut self) -> Result<Option<Position>> {
        let data = self.mailbox.read()?;
        if data.is_empty() {
            return Ok(None);
        }
        if data.len() != 64 {
            return Err(13);
        }
        let value = |i: usize| f64::from_le_bytes(data[i..i + 8].try_into().unwrap());
        let optional = |i| {
            let v = value(i);
            if v.is_nan() {
                None
            } else {
                Some(v)
            }
        };
        Ok(Some(Position {
            unix_ms: u64::from_le_bytes(data[0..8].try_into().unwrap()),
            latitude: value(8),
            longitude: value(16),
            altitude_msl: optional(24),
            speed: optional(32),
            course: optional(40),
            horizontal_error: value(48),
            vertical_error: optional(56),
        }))
    }
}
