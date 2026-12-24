//! Camera and GPS share JNI attachment, exception translation and mailbox lifetime.
use jni::{
    objects::{GlobalRef, JByteArray, JClass, JValue},
    JNIEnv, JavaVM,
};
use std::sync::Arc;
type Result<T> = std::result::Result<T, u32>;

#[derive(Clone)]
pub(super) struct Bridge {
    vm: Arc<JavaVM>,
    class: GlobalRef,
}
impl Bridge {
    pub fn new(env: &mut JNIEnv<'_>, class: &JClass<'_>) -> jni::errors::Result<Self> {
        Ok(Self {
            vm: Arc::new(env.get_java_vm()?),
            class: env.new_global_ref(class)?,
        })
    }
    fn call<T>(
        &self,
        f: impl FnOnce(&mut JNIEnv<'_>, &GlobalRef) -> jni::errors::Result<T>,
    ) -> Result<T> {
        let mut env = self.vm.attach_current_thread().map_err(|_| 21u32)?;
        let result = env.with_local_frame(16, |env| f(env, &self.class));
        result.map_err(|_| {
            let exception = env.exception_occurred().ok();
            let _ = env.exception_clear();
            if exception.is_some_and(|e| {
                env.is_instance_of(e, "java/lang/SecurityException")
                    .unwrap_or(false)
            }) {
                5
            } else {
                21
            }
        })
    }
    pub fn open(&self, open: &str, read: &'static str, close: &'static str) -> Result<Mailbox> {
        let id = self.call(|env, class| env.call_static_method(class, open, "()I", &[])?.i())?;
        if id <= 0 {
            return Err(21);
        }
        Ok(Mailbox {
            bridge: self.clone(),
            id,
            read,
            close,
        })
    }
}
pub(super) struct Mailbox {
    bridge: Bridge,
    id: i32,
    read: &'static str,
    close: &'static str,
}
impl Mailbox {
    pub fn read(&self) -> Result<Vec<u8>> {
        let data = self.bridge.call(|env, class| {
            let a = JByteArray::from(
                env.call_static_method(class, self.read, "(I)[B", &[JValue::Int(self.id)])?
                    .l()?,
            );
            env.convert_byte_array(a)
        })?;
        match data.as_slice().try_into() {
            Ok(bytes) => Err(u32::from_le_bytes(bytes)),
            Err(_) => Ok(data),
        }
    }
}
impl Drop for Mailbox {
    fn drop(&mut self) {
        let _ = self.bridge.call(|env, class| {
            env.call_static_method(class, self.close, "(I)V", &[JValue::Int(self.id)])
                .map(|_| ())
        });
    }
}
