//! Marshalled SHCreateExplorerInstance requests for the legacy shell service.
use super::Context;
use std::collections::BTreeMap;

pub const API_SET: u32 = 21;
pub const METHOD: usize = 9;
pub const MAX_PATH_UNITS: usize = 1024;
const MAX_PENDING: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ShellCallKey {
    pub process: u32,
    pub thread: usize,
    pub stack: u32,
}

pub enum ShellCallStatus {
    Missing,
    Waiting,
    Complete(Result<u32, u32>),
}

pub struct ShellCall {
    pub id: u64,
    pub path: String,
    pub flags: u32,
}

struct Request {
    id: u64,
    provider: u32,
    deadline: u64,
    payload: Option<(String, u32)>,
    reply: Option<Result<u32, u32>>,
}

#[derive(Default)]
pub(super) struct Calls {
    next: u64,
    requests: BTreeMap<ShellCallKey, Request>,
}

impl Calls {
    pub(super) fn is_idle(&self) -> bool {
        self.requests.is_empty()
    }

    pub(super) fn release(&mut self, process: u32) {
        self.requests.retain(|key, request| {
            if request.provider == process {
                request.reply.get_or_insert(Err(120));
                request.payload = None;
            }
            key.process != process
        });
    }
}

impl Context {
    pub fn queue_shell_call(
        &self,
        key: ShellCallKey,
        provider: u32,
        path: String,
        flags: u32,
        deadline: u64,
    ) -> Result<(), u32> {
        if path.is_empty() || path.contains('\0') || path.encode_utf16().count() >= MAX_PATH_UNITS {
            return Err(87);
        }
        let mut calls = self.0.shell_calls.lock().map_err(|_| 29u32)?;
        if calls.requests.len() >= MAX_PENDING {
            return Err(8);
        }
        if calls.requests.contains_key(&key) {
            return Err(170);
        }
        calls.next = calls.next.checked_add(1).ok_or(8u32)?;
        let id = calls.next;
        calls.requests.insert(
            key,
            Request {
                id,
                provider,
                deadline,
                payload: Some((path, flags)),
                reply: None,
            },
        );
        Ok(())
    }

    pub fn poll_shell_call(&self, key: ShellCallKey, now: u64) -> Result<ShellCallStatus, u32> {
        let mut calls = self.0.shell_calls.lock().map_err(|_| 29u32)?;
        let Some(request) = calls.requests.get(&key) else {
            return Ok(ShellCallStatus::Missing);
        };
        let reply = request
            .reply
            .or_else(|| (now >= request.deadline).then_some(Err(1460)));
        if let Some(reply) = reply {
            calls.requests.remove(&key);
            Ok(ShellCallStatus::Complete(reply))
        } else {
            Ok(ShellCallStatus::Waiting)
        }
    }

    pub fn take_shell_call(&self, provider: u32, now: u64) -> Result<Option<ShellCall>, u32> {
        let mut calls = self.0.shell_calls.lock().map_err(|_| 29u32)?;
        let Some(request) = calls
            .requests
            .values_mut()
            .filter(|r| r.provider == provider && r.reply.is_none() && r.deadline > now)
            .min_by_key(|r| r.id)
        else {
            return Ok(None);
        };
        Ok(request.payload.take().map(|(path, flags)| ShellCall {
            id: request.id,
            path,
            flags,
        }))
    }

    pub fn finish_shell_call(
        &self,
        provider: u32,
        id: u64,
        result: Result<u32, u32>,
    ) -> Result<(), u32> {
        let mut calls = self.0.shell_calls.lock().map_err(|_| 29u32)?;
        if let Some(request) = calls
            .requests
            .values_mut()
            .find(|r| r.id == id && r.provider == provider)
        {
            request.reply.get_or_insert(result);
        }
        Ok(())
    }

    pub fn reap_shell_calls(&self, process: u32, finished: impl Fn(usize) -> bool) {
        if let Ok(mut calls) = self.0.shell_calls.lock() {
            calls
                .requests
                .retain(|key, _| key.process != process || !finished(key.thread));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_calls_are_delivered_once_and_reply_only_to_the_caller() {
        let services = Context::default();
        let key = ShellCallKey {
            process: 2,
            thread: 0,
            stack: 0x20000,
        };
        services
            .queue_shell_call(key, 1, "about:blank".into(), 5, 100)
            .unwrap();
        assert!(services.capture().is_err());
        assert!(services.take_shell_call(2, 1).unwrap().is_none());
        let call = services.take_shell_call(1, 1).unwrap().unwrap();
        assert_eq!((call.path.as_str(), call.flags), ("about:blank", 5));
        assert!(services.take_shell_call(1, 1).unwrap().is_none());
        services.finish_shell_call(3, call.id, Ok(9)).unwrap();
        assert!(matches!(
            services.poll_shell_call(key, 2),
            Ok(ShellCallStatus::Waiting)
        ));
        services.finish_shell_call(1, call.id, Ok(1)).unwrap();
        assert!(matches!(
            services.poll_shell_call(key, 2),
            Ok(ShellCallStatus::Complete(Ok(1)))
        ));
        services.capture().unwrap();

        services
            .queue_shell_call(key, 1, "first".into(), 0, 100)
            .unwrap();
        let stale = services.take_shell_call(1, 1).unwrap().unwrap().id;
        assert!(matches!(
            services.poll_shell_call(key, 100),
            Ok(ShellCallStatus::Complete(Err(1460)))
        ));
        services
            .queue_shell_call(key, 1, "second".into(), 0, 200)
            .unwrap();
        services.finish_shell_call(1, stale, Ok(9)).unwrap();
        assert!(matches!(
            services.poll_shell_call(key, 101),
            Ok(ShellCallStatus::Waiting)
        ));
        services.release(1).unwrap();
        assert!(matches!(
            services.poll_shell_call(key, 102),
            Ok(ShellCallStatus::Complete(Err(120)))
        ));

        services
            .queue_shell_call(key, 1, "third".into(), 0, 200)
            .unwrap();
        services.reap_shell_calls(2, |thread| thread == 0);
        assert!(services.take_shell_call(1, 1).unwrap().is_none());
        services.capture().unwrap();
    }
}
