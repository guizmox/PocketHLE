//! Camera2 mailbox bridge. Wire packet: LE width/height/serial, followed by I420.
use crate::sensor::{Bridge, Mailbox};
use jni::{objects::JClass, JNIEnv};
use pocket_core::kernel::camera::{self, Backend, Capture, Frame, Result};
use std::sync::Arc;
pub fn install(env: &mut JNIEnv<'_>, class: &JClass<'_>) -> jni::errors::Result<()> {
    camera::install_host(Arc::new(Bridge::new(env, class)?));
    Ok(())
}
impl Backend for Bridge {
    fn start(&self) -> Result<Box<dyn Capture>> {
        let mailbox = self.open("camOpen", "camRead", "camClose")?;
        Ok(Box::new(JavaCapture {
            mailbox,

            cached: None,
        }))
    }
}
struct JavaCapture {
    mailbox: Mailbox,
    cached: Option<Arc<Frame>>,
}
impl Capture for JavaCapture {
    fn latest(&mut self) -> Result<Option<Arc<Frame>>> {
        let data = self.mailbox.read()?;
        if data.is_empty() {
            self.cached = None;
            return Ok(None);
        }
        if data.len() < 16 {
            return Err(13);
        }
        let width = u32::from_le_bytes(data[0..4].try_into().unwrap());
        let height = u32::from_le_bytes(data[4..8].try_into().unwrap());
        let serial = u64::from_le_bytes(data[8..16].try_into().unwrap());
        if let Some(frame) = self.cached.as_ref().filter(|f| f.serial == serial) {
            return Ok(Some(frame.clone()));
        }
        let frame = Arc::new(camera::from_i420(width, height, serial, &data[16..])?);
        self.cached = Some(frame.clone());
        Ok(Some(frame))
    }
}
