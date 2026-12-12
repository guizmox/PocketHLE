//! Windows CE WinINet HTTP/HTTPS ABI. Native work never blocks the guest CPU.
use crate::{CallCtx, WinCeDispatcher};
use pocket_cpu::{regs::ArmReg, Prot};
use pocket_kernel::{
    internet::{
        self as net, Connection, Handle, PendingNotification, Request, RequestSpec, SessionSpec,
    },
    DispatchOutcome, KernelError,
};
mod notifications;
mod policy;
mod url;
pub(crate) use notifications::service;

const MAX_TEXT: u32 = 32768;
const MAX_BODY: u32 = 8 * 1024 * 1024;
const INTERNET_FLAG_SECURE: u32 = 0x0080_0000;
const INTERNET_FLAG_NEED_FILE: u32 = 0x0000_0010;
pub fn register(d: &mut WinCeDispatcher) {
    notifications::register(d);
    for (name, f) in [
        ("InternetOpenW", open as crate::Handler),
        ("InternetOpenA", open),
        ("InternetOpenUrlA", open_url),
        ("InternetOpenUrlW", open_url),
        ("InternetSetOptionW", set_option),
        ("InternetSetOptionA", set_option),
        ("InternetQueryOptionW", query_option),
        ("InternetQueryOptionA", query_option),
        ("InternetConnectW", connect),
        ("InternetConnectA", connect),
        ("HttpOpenRequestW", open_request),
        ("HttpOpenRequestA", open_request),
        ("HttpAddRequestHeadersW", add_headers),
        ("HttpAddRequestHeadersA", add_headers),
        ("HttpSendRequestW", send),
        ("HttpSendRequestA", send),
        ("HttpQueryInfoW", query),
        ("HttpQueryInfoA", query),
        ("InternetQueryDataAvailable", available),
        ("InternetReadFile", read),
        ("InternetReadFileExA", read_ex),
        ("InternetReadFileExW", read_ex),
        ("InternetCloseHandle", close),
        ("InternetLockRequestFile", lock_request_file),
        ("InternetUnlockRequestFile", unlock_request_file),
        ("InternetCanonicalizeUrlA", url::canonicalize),
        ("InternetCanonicalizeUrlW", url::canonicalize),
        ("InternetCombineUrlA", url::combine),
        ("InternetCombineUrlW", url::combine),
        ("InternetCrackUrlA", url::crack),
        ("InternetCrackUrlW", url::crack),
        (
            "InternetConfirmZoneCrossingA",
            policy::confirm_zone_crossing,
        ),
        (
            "InternetConfirmZoneCrossingW",
            policy::confirm_zone_crossing,
        ),
        (
            "IsHostInProxyBypassList",
            policy::is_host_in_proxy_bypass_list,
        ),
    ] {
        d.register_handler("wininet.dll", name, f);
    }
}
fn set_option(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let option = ctx.arg_u32(1)?;
    let buffer = ctx.arg_u32(2)?;
    let length = ctx.arg_u32(3)?;
    // SETTINGS_CHANGED is a global notification, not a network connection.
    // Our backends have no cached registry proxy configuration to invalidate:
    // each InternetOpen snapshots its explicit SessionSpec. Existing sessions
    // deliberately retain that specification, as on WinINet.
    if option == 39 {
        if handle != 0 || buffer != 0 || length != 0 {
            return fail(ctx, 87);
        }
        return done(ctx, 1);
    }
    if handle != 0 && !ctx.kernel.internet.handles.contains_key(&handle) {
        return fail(ctx, 6);
    }
    fail(ctx, 12009) // ERROR_INTERNET_INVALID_OPTION
}

#[cfg(test)]
mod option_tests {
    use crate::bluetooth::tests::{call, setup};
    use pocket_kernel::DispatchOutcome;
    #[test]
    fn ce_internet_settings_notification_is_not_a_fake_connection_or_option() {
        let (mut cpu, mut k, mut d) = setup();
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "wininet.dll",
                "InternetSetOptionW",
                &[0, 39, 0, 0]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        assert!(!k.internet.gprs_connected);
        assert!(k.internet.handles.is_empty());
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "wininet.dll",
                "InternetSetOptionW",
                &[0, 39, 0x1000, 4]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            call(
                &mut cpu,
                &mut k,
                &mut d,
                "wininet.dll",
                "InternetSetOptionW",
                &[0, 999, 0, 0]
            ),
            DispatchOutcome::ReturnedR0(0)
        );
        assert_eq!(
            call(&mut cpu, &mut k, &mut d, "coredll.dll", "GetLastError", &[]),
            DispatchOutcome::ReturnedR0(12009)
        );
    }
}
fn done(ctx: &mut CallCtx<'_>, v: u32) -> Result<DispatchOutcome, KernelError> {
    crate::bluetooth::finish_wait(ctx)?;
    Ok(DispatchOutcome::ReturnedR0(v))
}
fn fail(ctx: &mut CallCtx<'_>, e: u32) -> Result<DispatchOutcome, KernelError> {
    if !matches!(e, 122 | 997) {
        log::debug!("WinINet {} failed with error {e}", ctx.thunk.label());
    }
    crate::coredll::set_thread_error(ctx, e);
    done(ctx, 0)
}
fn response_head(transfer: &mut dyn net::Transfer) -> net::Result<Option<net::ResponseHead>> {
    let head = transfer.head()?;
    if let Some(head) = &head {
        log::debug!("WinINet response HTTP {}", head.status);
    }
    Ok(head)
}
fn probe(ctx: &mut CallCtx<'_>, p: u32, n: u32, prot: Prot) -> bool {
    p != 0 && p.checked_add(n).is_some() && ctx.cpu.check_guest_access(p, n, prot).is_ok()
}
fn wide(ctx: &mut CallCtx<'_>, p: u32, n: Option<u32>) -> net::Result<String> {
    if p == 0 {
        return if n.unwrap_or(0) == 0 {
            Ok(String::new())
        } else {
            Err(87)
        };
    }
    let max = n.unwrap_or(MAX_TEXT);
    if max > MAX_TEXT {
        return Err(87);
    }
    let mut data = Vec::new();
    for i in 0..max {
        let a = p.checked_add(i.checked_mul(2).ok_or(87u32)?).ok_or(87u32)?;
        if !probe(ctx, a, 2, Prot::READ) {
            return Err(87);
        }
        let v = ctx.cpu.read_mem(a, 2).map_err(|_| 87u32)?;
        let v = u16::from_le_bytes(v.try_into().unwrap());
        if n.is_none() && v == 0 {
            return String::from_utf16(&data).map_err(|_| 87u32);
        }
        if v == 0 {
            return Err(87);
        }
        data.push(v);
    }
    if n.is_none() {
        return Err(87);
    }
    String::from_utf16(&data).map_err(|_| 87)
}
fn ansi(ctx: &CallCtx<'_>) -> bool {
    crate::import_name(ctx.thunk).ends_with('A')
}
fn text(ctx: &mut CallCtx<'_>, p: u32, n: Option<u32>) -> net::Result<String> {
    if !ansi(ctx) {
        return wide(ctx, p, n);
    }
    let bytes = url::input(ctx, p, n)?;
    Ok(bytes.into_iter().map(char::from).collect())
}
fn encoded(ctx: &CallCtx<'_>, value: &str) -> Vec<u8> {
    if ansi(ctx) {
        value
            .chars()
            .chain(Some('\0'))
            .map(|c| u8::try_from(c as u32).unwrap_or(b'?'))
            .collect()
    } else {
        value
            .encode_utf16()
            .chain(Some(0))
            .flat_map(u16::to_le_bytes)
            .collect()
    }
}
fn headers(ctx: &mut CallCtx<'_>, p: u32, n: u32) -> net::Result<String> {
    if n == 0 {
        Ok(String::new())
    } else {
        text(ctx, p, if n == u32::MAX { None } else { Some(n) })
    }
}
fn valid_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}
fn change_headers(current: &mut Vec<(String, String)>, text: &str, flags: u32) -> net::Result<()> {
    if flags & !(0xf1000000) != 0 {
        return Err(87);
    }
    let mut next = current.clone();
    for line in text.split("\r\n").filter(|s| !s.is_empty()) {
        let (k, v) = line.split_once(':').ok_or(87u32)?;
        let k = k.trim();
        let v = v.trim();
        if !valid_token(k) || v.contains(['\r', '\n', '\0']) {
            return Err(87);
        }
        let old = next
            .iter()
            .position(|(name, _)| name.eq_ignore_ascii_case(k));
        if flags & 0x10000000 != 0 && old.is_some() {
            return Err(12155);
        }
        if flags & 0x80000000 != 0 {
            if old.is_none() && flags & 0x20000000 == 0 {
                return Err(12150);
            }
            next.retain(|(name, _)| !name.eq_ignore_ascii_case(k));
            if !v.is_empty() {
                next.push((k.into(), v.into()));
            }
        } else if flags & 0x41000000 != 0 && old.is_some() {
            let value = &mut next[old.unwrap()].1;
            value.push_str(if flags & 0x01000000 != 0 { "; " } else { ", " });
            value.push_str(v);
        } else {
            next.push((k.into(), v.into()));
        }
    }
    if next
        .iter()
        .map(|(k, v)| k.len() + v.len() + 4)
        .sum::<usize>()
        > 65536
    {
        return Err(8);
    }
    *current = next;
    Ok(())
}
fn open(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let agent = ctx.arg_u32(0)?;
    let access = ctx.arg_u32(1)?;
    let proxy = ctx.arg_u32(2)?;
    let bypass = ctx.arg_u32(3)?;
    let flags = ctx.arg_u32(4)?;
    if flags & !0x10000000 != 0 {
        return fail(ctx, 50);
    }
    if ![0, 1, 3].contains(&access) {
        return fail(ctx, 87);
    }
    let spec = (|| {
        Ok(SessionSpec {
            agent: if agent == 0 {
                "PocketHLE".into()
            } else {
                text(ctx, agent, None)?
            },
            access,
            proxy: text(ctx, proxy, None)?,
            bypass: text(ctx, bypass, None)?,
        })
    })();
    let spec = match spec {
        Ok(s) => s,
        Err(e) => return fail(ctx, e),
    };
    if access == 3 && spec.proxy.is_empty() {
        return fail(ctx, 87);
    }
    match ctx.kernel.internet.open(spec) {
        Ok(h) => {
            ctx.kernel.internet.notifications.insert(
                h,
                net::Notification {
                    asynchronous: flags & 0x10000000 != 0,
                    thread: ctx.kernel.current_thread,
                    ..Default::default()
                },
            );
            done(ctx, h)
        }
        Err(e) => fail(ctx, e),
    }
}
fn connect(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let parent = ctx.arg_u32(0)?;
    let server = ctx.arg_u32(1)?;
    let port = ctx.arg_u32(2)?;
    let user = ctx.arg_u32(3)?;
    let password = ctx.arg_u32(4)?;
    let service = ctx.arg_u32(5)?;
    let flags = ctx.arg_u32(6)?;
    match ctx.kernel.internet.handles.get(&parent) {
        Some(Handle::Session(_)) => {}
        Some(_) => return fail(ctx, 12018),
        None => return fail(ctx, 6),
    }
    if service != 3 {
        return fail(ctx, 12004);
    }
    if flags & !INTERNET_FLAG_SECURE != 0 {
        return fail(ctx, 50);
    }
    if port > 65535 {
        return fail(ctx, 87);
    }
    let params = (|| {
        Ok(Connection {
            parent,
            server: text(ctx, server, None)?,
            port: port as u16,
            user: text(ctx, user, None)?,
            password: text(ctx, password, None)?,
            secure: flags & INTERNET_FLAG_SECURE != 0,
        })
    })();
    let params = match params {
        Ok(p) => p,
        Err(e) => return fail(ctx, e),
    };
    if params.server.is_empty()
        || params.server.chars().any(|c| {
            c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\' | '@' | '?' | '#')
        })
    {
        return fail(ctx, 12005);
    }
    let context = ctx.arg_u32(7)?;
    match ctx.kernel.internet.insert(Handle::Connection(params)) {
        Ok(h) => {
            notifications::inherit(ctx, parent, h, context);
            done(ctx, h)
        }
        Err(e) => fail(ctx, e),
    }
}
fn open_request(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let parent = ctx.arg_u32(0)?;
    let method = ctx.arg_u32(1)?;
    let path = ctx.arg_u32(2)?;
    let version = ctx.arg_u32(3)?;
    let referrer = ctx.arg_u32(4)?;
    let accept = ctx.arg_u32(5)?;
    let flags = ctx.arg_u32(6)?;
    let (connection, client) = match ctx.kernel.internet.handles.get(&parent) {
        Some(Handle::Connection(c)) => {
            let Some(Handle::Session(s)) = ctx.kernel.internet.handles.get(&c.parent) else {
                return fail(ctx, 6);
            };
            (c.clone(), s.client.clone())
        }
        Some(_) => return fail(ctx, 12018),
        None => return fail(ctx, 6),
    };
    // Never silently bypass host certificate validation or promise async callbacks.
    if flags & 0x10003000 != 0 {
        return fail(ctx, 50);
    }
    let strings = (|| {
        Ok((
            if method == 0 {
                "GET".into()
            } else {
                text(ctx, method, None)?
            },
            if path == 0 {
                "/".into()
            } else {
                text(ctx, path, None)?
            },
            if version == 0 {
                "HTTP/1.0".into()
            } else {
                text(ctx, version, None)?
            },
            text(ctx, referrer, None)?,
        ))
    })();
    let (method, path, version, referrer) = match strings {
        Ok(v) => v,
        Err(e) => return fail(ctx, e),
    };
    if !valid_token(&method)
        || !path.starts_with('/')
        || path.contains(['\r', '\n', '\0'])
        || !["HTTP/1.0", "HTTP/1.1"].contains(&version.as_str())
    {
        return fail(ctx, 87);
    }
    let mut headers = Vec::new();
    if !referrer.is_empty() {
        if referrer.contains(['\r', '\n']) {
            return fail(ctx, 87);
        }
        headers.push(("Referer".into(), referrer));
    }
    if accept != 0 {
        let mut values = Vec::new();
        let mut ended = false;
        for i in 0..128u32 {
            let Some(at) = accept.checked_add(i * 4) else {
                return fail(ctx, 87);
            };
            if !probe(ctx, at, 4, Prot::READ) {
                return fail(ctx, 87);
            }
            let p = ctx.cpu.read_u32_le(at)?;
            if p == 0 {
                ended = true;
                break;
            }
            match text(ctx, p, None) {
                Ok(v) => {
                    if v.contains(['\r', '\n']) {
                        return fail(ctx, 87);
                    }
                    values.push(v)
                }
                Err(e) => return fail(ctx, e),
            }
        }
        if !ended {
            return fail(ctx, 87);
        }
        if !values.is_empty() {
            headers.push(("Accept".into(), values.join(", ")));
        }
    }
    // CE URLMON supplies the secure flag on the connection as well as the request.
    let flags = flags
        | if connection.secure {
            INTERNET_FLAG_SECURE
        } else {
            0
        };
    let secure = flags & INTERNET_FLAG_SECURE != 0;
    let spec = RequestSpec {
        server: connection.server,
        port: if connection.port == 0 {
            if secure {
                443
            } else {
                80
            }
        } else {
            connection.port
        },
        secure,
        method,
        path,
        version,
        user: connection.user,
        password: connection.password,
        headers,
        flags,
    };
    match ctx.kernel.internet.insert(Handle::Request(Request {
        parent,
        client,
        spec,
        transfer: None,
        sending: None,
    })) {
        Ok(h) => {
            let context = ctx.arg_u32(7)?;
            notifications::inherit(ctx, parent, h, context);
            done(ctx, h)
        }
        Err(e) => fail(ctx, e),
    }
}
fn open_url(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let parent = ctx.arg_u32(0)?;
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    let existing =
        ctx.kernel
            .internet
            .handles
            .iter()
            .find_map(|(&handle, resource)| match resource {
                Handle::Request(request)
                    if request.parent == parent && request.sending == Some(key) =>
                {
                    Some(handle)
                }
                _ => None,
            });
    let handle = if let Some(handle) = existing {
        handle
    } else {
        let client = match ctx.kernel.internet.handles.get(&parent) {
            Some(Handle::Session(session)) => session.client.clone(),
            Some(_) => return fail(ctx, 12018),
            None => return fail(ctx, 6),
        };
        if ctx
            .kernel
            .internet
            .notifications
            .get(&parent)
            .is_some_and(|n| n.asynchronous)
        {
            return fail(ctx, 50);
        }
        let url = ctx.arg_u32(1)?;
        let header_ptr = ctx.arg_u32(2)?;
        let header_len = ctx.arg_u32(3)?;
        let flags = ctx.arg_u32(4)?;
        let context = ctx.arg_u32(5)?;
        if flags & 0x10003000 != 0 {
            return fail(ctx, 50);
        }
        let (server, port, secure, path) =
            match text(ctx, url, None).and_then(|value| net::http_url(&value)) {
                Ok(value) => value,
                Err(error) => return fail(ctx, error),
            };
        let mut request_headers = Vec::new();
        if let Err(error) = headers(ctx, header_ptr, header_len)
            .and_then(|fields| change_headers(&mut request_headers, &fields, 0x20000000))
        {
            return fail(ctx, error);
        }
        let spec = RequestSpec {
            server,
            port,
            secure,
            method: "GET".into(),
            path,
            version: "HTTP/1.1".into(),
            user: String::new(),
            password: String::new(),
            headers: request_headers,
            flags: (flags & !INTERNET_FLAG_SECURE) | if secure { INTERNET_FLAG_SECURE } else { 0 },
        };
        let handle = match ctx.kernel.internet.insert(Handle::Request(Request {
            parent,
            client,
            spec: spec.clone(),
            transfer: None,
            sending: None,
        })) {
            Ok(handle) => handle,
            Err(error) => return fail(ctx, error),
        };
        if let Err(error) = ctx
            .kernel
            .internet
            .start_request(handle, spec, Vec::new(), key)
        {
            ctx.kernel
                .internet
                .close_with_files(&mut ctx.kernel.vfs, handle);
            return fail(ctx, error);
        }
        notifications::inherit(ctx, parent, handle, context);
        handle
    };
    let request = ctx.kernel.internet.request(handle).unwrap();
    match response_head(request.transfer.as_deref_mut().unwrap()) {
        Ok(Some(_)) => {
            request.sending = None;
            done(ctx, handle)
        }
        Ok(None) => crate::bluetooth::retry(ctx),
        Err(error) => {
            ctx.kernel
                .internet
                .close_with_files(&mut ctx.kernel.vfs, handle);
            fail(ctx, error)
        }
    }
}

fn add_headers(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let p = ctx.arg_u32(1)?;
    let n = ctx.arg_u32(2)?;
    let flags = ctx.arg_u32(3)?;
    let text = match headers(ctx, p, n) {
        Ok(v) => v,
        Err(e) => return fail(ctx, e),
    };
    let result = ctx
        .kernel
        .internet
        .request(h)
        .and_then(|r| change_headers(&mut r.spec.headers, &text, flags));
    match result {
        Ok(()) => done(ctx, 1),
        Err(e) => fail(ctx, e),
    }
}
fn send(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let hp = ctx.arg_u32(1)?;
    let hn = ctx.arg_u32(2)?;
    let body = ctx.arg_u32(3)?;
    let length = ctx.arg_u32(4)?;
    if length > MAX_BODY || (length != 0 && !probe(ctx, body, length, Prot::READ)) {
        return fail(ctx, 87);
    }
    let key = (
        ctx.kernel.current_thread,
        ctx.thunk.thunk_va,
        ctx.cpu.read_reg(ArmReg::Sp)?,
    );
    if ctx
        .kernel
        .internet
        .notifications
        .get(&h)
        .is_some_and(|n| n.pending != PendingNotification::None)
    {
        return fail(ctx, 12019);
    }
    let asynchronous = ctx
        .kernel
        .internet
        .notifications
        .get(&h)
        .is_some_and(|n| n.asynchronous && n.callback != 0 && n.context != 0);
    let request = match ctx.kernel.internet.request(h) {
        Ok(r) => r,
        Err(e) => return fail(ctx, e),
    };
    let started = request.sending == Some(key);
    if request.sending.is_some() && !started {
        return fail(ctx, 12019);
    }
    if !started {
        if let Some(t) = request.transfer.as_mut() {
            match t.available() {
                Ok((0, true)) => {}
                Ok(_) => return fail(ctx, 12019),
                Err(_) => {}
            }
        }
        let text = match headers(ctx, hp, hn) {
            Ok(v) => v,
            Err(e) => return fail(ctx, e),
        };
        let bytes = if length == 0 {
            Vec::new()
        } else {
            ctx.cpu.read_mem(body, length)?
        };
        let r = ctx.kernel.internet.request(h).unwrap();
        let mut spec = r.spec.clone();
        if let Err(e) = change_headers(&mut spec.headers, &text, 0x20000000) {
            return fail(ctx, e);
        }
        if let Err(error) = ctx.kernel.internet.reset_response_file(&ctx.kernel.vfs, h) {
            return fail(ctx, error);
        }
        if let Err(error) = ctx.kernel.internet.start_request(h, spec, bytes, key) {
            return fail(ctx, error);
        }
    }
    if asynchronous {
        ctx.kernel.internet.request(h).unwrap().sending = None;
        // A worker can send a request opened by another guest thread.
        let notification = ctx.kernel.internet.notifications.get_mut(&h).unwrap();
        notification.thread = ctx.kernel.current_thread;
        notification.pending = PendingNotification::Send;
        return fail(ctx, 997);
    }
    let r = ctx.kernel.internet.request(h).unwrap();
    let head = response_head(r.transfer.as_deref_mut().unwrap());
    match head {
        Ok(Some(_)) => {
            r.sending = None;
            done(ctx, 1)
        }
        Ok(None) => crate::bluetooth::retry(ctx),
        Err(e) => {
            r.sending = None;
            fail(ctx, e)
        }
    }
}
fn available(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    let flags = ctx.arg_u32(2)?;
    if !probe(ctx, out, 4, Prot::WRITE) {
        return fail(ctx, 87);
    }
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    if flags != 0 {
        return fail(ctx, 87);
    }
    let r = match ctx.kernel.internet.request(h) {
        Ok(r) => r,
        Err(e) => return fail(ctx, e),
    };
    let Some(t) = r.transfer.as_mut() else {
        return fail(ctx, 12019);
    };
    match t.available() {
        Ok((n, end)) if n != 0 || end => {
            ctx.cpu.write_mem(out, &(n as u32).to_le_bytes())?;
            done(ctx, 1)
        }
        Ok(_) => crate::bluetooth::retry(ctx),
        Err(e) => fail(ctx, e),
    }
}
fn read(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let p = ctx.arg_u32(1)?;
    let n = ctx.arg_u32(2)?;
    let out = ctx.arg_u32(3)?;
    if !probe(ctx, out, 4, Prot::WRITE) {
        return fail(ctx, 87);
    }
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    read_stream(ctx, h, p, n, out, false)
}

fn read_ex(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    const IRF_NO_WAIT: u32 = 8;
    const INTERNET_BUFFERS_SIZE: u32 = 40;
    let h = ctx.arg_u32(0)?;
    let buffers = ctx.arg_u32(1)?;
    let flags = ctx.arg_u32(2)?;
    if flags & !IRF_NO_WAIT != 0 || !probe(ctx, buffers, INTERNET_BUFFERS_SIZE, Prot::READ) {
        return fail(ctx, 87);
    }
    if ctx.cpu.read_u32_le(buffers)? != INTERNET_BUFFERS_SIZE
        || ctx.cpu.read_u32_le(buffers + 4)? != 0
    {
        return fail(ctx, 87);
    }
    let data = ctx.cpu.read_u32_le(buffers + 20)?;
    let count = ctx.cpu.read_u32_le(buffers + 24)?;
    read_stream(ctx, h, data, count, buffers + 24, flags & IRF_NO_WAIT != 0)
}

fn read_stream(
    ctx: &mut CallCtx<'_>,
    h: u32,
    p: u32,
    n: u32,
    out: u32,
    no_wait: bool,
) -> Result<DispatchOutcome, KernelError> {
    if !probe(ctx, out, 4, Prot::WRITE) || (n != 0 && !probe(ctx, p, n, Prot::WRITE)) {
        return fail(ctx, 87);
    }
    if ctx
        .kernel
        .internet
        .notifications
        .get(&h)
        .is_some_and(|n| n.pending != PendingNotification::None)
    {
        return fail(ctx, if no_wait { 997 } else { 12019 });
    }
    let r = match ctx.kernel.internet.request(h) {
        Ok(r) => r,
        Err(e) => return fail(ctx, e),
    };
    if r.spec.flags & INTERNET_FLAG_NEED_FILE != 0 {
        if let Err(error) = ctx.kernel.internet.response_file(&mut ctx.kernel.vfs, h) {
            return fail(ctx, error);
        }
    }
    let r = ctx.kernel.internet.request(h).unwrap();
    let Some(t) = r.transfer.as_mut() else {
        return fail(ctx, 12019);
    };
    let mut bytes = vec![0u8; n.min(net::BUFFER_LIMIT as u32) as usize];
    match t.read(&mut bytes) {
        Ok(Some(got)) => {
            if got > bytes.len() {
                return fail(ctx, 12150);
            }
            if got != 0 {
                if let Err(error) =
                    ctx.kernel
                        .internet
                        .record_response_bytes(&mut ctx.kernel.vfs, h, &bytes[..got])
                {
                    return fail(ctx, error);
                }
                ctx.cpu.write_mem(p, &bytes[..got])?;
            }
            ctx.cpu.write_mem(out, &(got as u32).to_le_bytes())?;
            done(ctx, 1)
        }
        Ok(None) if no_wait => {
            if let Some(notification) = ctx.kernel.internet.notifications.get_mut(&h) {
                if notification.callback != 0 && notification.context != 0 {
                    notification.thread = ctx.kernel.current_thread;
                    notification.pending = PendingNotification::ReadReady;
                }
            }
            fail(ctx, 997)
        }
        Ok(None) => crate::bluetooth::retry(ctx),
        Err(e) => fail(ctx, e),
    }
}
fn query(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    let info = ctx.arg_u32(1)?;
    let out = ctx.arg_u32(2)?;
    let length = ctx.arg_u32(3)?;
    let index = ctx.arg_u32(4)?;
    if !probe(ctx, length, 4, Prot::READ | Prot::WRITE)
        || (index != 0 && !probe(ctx, index, 4, Prot::READ | Prot::WRITE))
    {
        return fail(ctx, 87);
    }
    let capacity = ctx.cpu.read_u32_le(length)?;
    let i = if index == 0 {
        0
    } else {
        ctx.cpu.read_u32_le(index)?
    };
    let kind = info & 0xffff;
    let custom = if kind == 65535 {
        match text(ctx, out, None) {
            Ok(v) => Some(v),
            Err(e) => return fail(ctx, e),
        }
    } else {
        None
    };
    if info & 0x5fff0000 != 0 {
        return fail(ctx, 50);
    }
    let r = match ctx.kernel.internet.request(h) {
        Ok(r) => r,
        Err(e) => return fail(ctx, e),
    };
    let head = if info & 0x80000000 != 0 {
        net::ResponseHead {
            status: 0,
            version: r.spec.version.clone(),
            reason: String::new(),
            headers: r.spec.headers.clone(),
        }
    } else {
        let Some(t) = r.transfer.as_mut() else {
            return fail(ctx, 12019);
        };
        match t.head() {
            Ok(Some(h)) => h,
            Ok(None) => return fail(ctx, 12019),
            Err(e) => return fail(ctx, e),
        }
    };
    let named = match kind {
        1 => Some("Content-Type"),
        5 => Some("Content-Length"),
        6 => Some("Content-Language"),
        9 => Some("Date"),
        10 => Some("Expires"),
        11 => Some("Last-Modified"),
        23 => Some("Connection"),
        24 => Some("Accept"),
        25 => Some("Accept-Charset"),
        26 => Some("Accept-Encoding"),
        27 => Some("Accept-Language"),
        28 => Some("Authorization"),
        29 => Some("Content-Encoding"),
        33 => Some("Location"),
        35 => Some("Referer"),
        37 => Some("Server"),
        39 => Some("User-Agent"),
        43 => Some("Set-Cookie"),
        44 => Some("Cookie"),
        47 => Some("Content-Disposition"),
        49 => Some("Cache-Control"),
        54 => Some("ETag"),
        55 => Some("Host"),
        63 => Some("Transfer-Encoding"),
        65535 => custom.as_deref(),
        _ => None,
    };
    let value = match kind {
        18 => Some(head.version.clone()),
        19 => Some(head.status.to_string()),
        20 => Some(head.reason.clone()),
        21 | 22 => {
            let mut lines = vec![if info & 0x80000000 != 0 {
                format!("{} {} {}", r.spec.method, r.spec.path, r.spec.version)
            } else {
                format!("{} {} {}", head.version, head.status, head.reason)
            }];
            lines.extend(head.headers.iter().map(|(k, v)| format!("{k}: {v}")));
            Some(if kind == 22 {
                lines.join("\r\n") + "\r\n\r\n"
            } else {
                lines.join("\0") + "\0"
            })
        }
        _ => named.and_then(|name| {
            head.headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case(name))
                .nth(i as usize)
                .map(|(_, v)| v.clone())
        }),
    };
    let Some(value) = value else {
        return fail(ctx, 12150);
    };
    let number = info & 0x20000000 != 0;
    let bytes = if number {
        match value.parse::<u32>() {
            Ok(v) => v.to_le_bytes().to_vec(),
            Err(_) => return fail(ctx, 12150),
        }
    } else {
        encoded(ctx, &value)
    };
    if capacity < bytes.len() as u32 || out == 0 {
        ctx.cpu
            .write_mem(length, &(bytes.len() as u32).to_le_bytes())?;
        return fail(ctx, 122);
    }
    if !probe(ctx, out, bytes.len() as u32, Prot::WRITE) {
        return fail(ctx, 87);
    }
    ctx.cpu.write_mem(out, &bytes)?;
    ctx.cpu.write_mem(
        length,
        &(if number {
            4
        } else {
            bytes.len() as u32 - if ansi(ctx) { 1 } else { 2 }
        })
        .to_le_bytes(),
    )?;
    if index != 0 && named.is_some() {
        ctx.cpu
            .write_mem(index, &i.saturating_add(1).to_le_bytes())?;
    }
    done(ctx, 1)
}
fn close(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let h = ctx.arg_u32(0)?;
    if ctx.kernel.internet.close_with_files(&mut ctx.kernel.vfs, h) {
        done(ctx, 1)
    } else {
        fail(ctx, 6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    use std::sync::{Arc, Mutex};
    struct Host {
        channel: net::Channel,
        sent: Arc<Mutex<Vec<(RequestSpec, Vec<u8>)>>>,
    }
    impl net::Backend for Host {
        fn open(&self, _: &SessionSpec) -> net::Result<Arc<dyn net::Client>> {
            Ok(Arc::new(Host {
                channel: self.channel.clone(),
                sent: self.sent.clone(),
            }))
        }
    }
    impl net::Client for Host {
        fn start(&self, s: RequestSpec, b: Vec<u8>) -> net::Result<Box<dyn net::Transfer>> {
            self.sent.lock().unwrap().push((s, b));
            Ok(self.channel.transfer(|| {}))
        }
    }
    fn value(v: DispatchOutcome) -> u32 {
        let DispatchOutcome::ReturnedR0(v) = v else {
            panic!("pending")
        };
        v
    }

    #[test]
    fn concurrent_sends_complete_on_the_sending_thread_in_response_order() {
        #[derive(Clone, Default)]
        struct Server(Arc<Mutex<Vec<net::Channel>>>);
        impl net::Backend for Server {
            fn open(&self, _: &SessionSpec) -> net::Result<Arc<dyn net::Client>> {
                Ok(Arc::new(self.clone()))
            }
        }
        impl net::Client for Server {
            fn start(&self, _: RequestSpec, _: Vec<u8>) -> net::Result<Box<dyn net::Transfer>> {
                let channel = net::Channel::default();
                self.0.lock().unwrap().push(channel.clone());
                Ok(channel.transfer(|| {}))
            }
        }

        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let server = Server::default();
        kernel.internet = net::State::with_backend(Arc::new(server.clone()));
        cpu.map_region(0x5000_0000, 0x10000, Prot::READ | Prot::WRITE)
            .unwrap();
        cpu.map_region(0x6000, 0x1000, Prot::READ | Prot::EXEC)
            .unwrap();
        cpu.write_mem(0x1000, b"example.org\0").unwrap();
        kernel.dynamic_exports.insert(
            1,
            [
                (crate::guest_callbacks::WINCE.continue_name.into(), 0x6100),
                ("__PocketHLE_InternetCallback".into(), 0x6200),
            ]
            .into(),
        );
        macro_rules! api {
            ($name:expr, $args:expr) => {
                value(call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "wininet.dll",
                    $name,
                    $args,
                ))
            };
        }
        let session = api!("InternetOpenA", &[0, 1, 0, 0, 0x1000_0000]);
        assert_eq!(api!("InternetSetStatusCallbackA", &[session, 0x6000]), 0);
        let conn = api!("InternetConnectA", &[session, 0x1000, 443, 0, 0, 3, 0, 0]);
        kernel.current_thread = 1;
        let requests = [1, 2].map(|context| {
            api!(
                "HttpOpenRequestA",
                &[conn, 0, 0, 0, 0, 0, INTERNET_FLAG_SECURE, context]
            )
        });
        kernel.current_thread = 0;
        for request in requests {
            assert_eq!(api!("HttpSendRequestA", &[request, 0, 0, 0, 0]), 0);
            assert_eq!(kernel.thread_last_errors.get(&0), Some(&997));
        }
        let channels = server.0.lock().unwrap().clone();
        assert_eq!(channels.len(), 2);
        assert!(kernel.internet.pending_notification(0));
        assert!(!kernel.internet.pending_notification(1));
        channels[1].publish(net::ResponseHead {
            status: 200,
            version: "HTTP/1.1".into(),
            reason: "OK".into(),
            headers: vec![],
        });
        let result = call(
            &mut cpu,
            &mut kernel,
            &mut dispatcher,
            "coredll.dll",
            "Sleep",
            &[0],
        );
        assert!(matches!(result, DispatchOutcome::JumpTo(0x6000)));
        assert_eq!(cpu.read_reg(ArmReg::R0).unwrap(), requests[1]);
        assert_eq!(cpu.read_reg(ArmReg::R1).unwrap(), 2);
        assert_eq!(cpu.read_reg(ArmReg::R2).unwrap(), 100);
        assert!(kernel.internet.notifications[&requests[0]].pending == PendingNotification::Send);
        assert!(kernel.internet.notifications[&requests[1]].pending == PendingNotification::None);
    }

    #[test]
    fn query_info_returns_the_attachment_filename_from_the_response() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let channel = net::Channel::default();
        kernel.internet = net::State::with_backend(Arc::new(Host {
            channel: channel.clone(),
            sent: Arc::new(Mutex::new(Vec::new())),
        }));
        cpu.write_mem(0x1000, b"http://localhost/image.jpg\0")
            .unwrap();
        channel.publish(net::ResponseHead {
            status: 200,
            version: "HTTP/1.1".into(),
            reason: "OK".into(),
            headers: vec![(
                "content-disposition".into(),
                "attachment; filename=\"image.jpg\"".into(),
            )],
        });
        let mut api = |name, args: &[u32]| {
            value(call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "wininet.dll",
                name,
                args,
            ))
        };
        let session = api("InternetOpenA", &[0, 1, 0, 0, 0]);
        let request = api("InternetOpenUrlA", &[session, 0x1000, 0, 0, 0, 0]);
        assert_ne!(request, 0);
        cpu.write_mem(0x1080, &64u32.to_le_bytes()).unwrap();
        assert_eq!(
            call(
                &mut cpu,
                &mut kernel,
                &mut dispatcher,
                "wininet.dll",
                "HttpQueryInfoA",
                &[request, 47, 0x1100, 0x1080, 0]
            ),
            DispatchOutcome::ReturnedR0(1)
        );
        let expected = b"attachment; filename=\"image.jpg\"\0";
        assert_eq!(
            cpu.read_mem(0x1100, expected.len() as u32).unwrap(),
            expected
        );
    }

    #[test]
    fn no_wait_read_preserves_capacity_until_bytes_arrive() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let channel = net::Channel::default();
        kernel.internet = net::State::with_backend(Arc::new(Host {
            channel: channel.clone(),
            sent: Arc::new(Mutex::new(Vec::new())),
        }));
        cpu.write_mem(0x1000, b"http://localhost/image.jpg\0")
            .unwrap();
        channel.publish(net::ResponseHead {
            status: 200,
            version: "HTTP/1.1".into(),
            reason: "OK".into(),
            headers: Vec::new(),
        });
        macro_rules! api {
            ($name:expr, $args:expr) => {
                value(call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "wininet.dll",
                    $name,
                    $args,
                ))
            };
        }
        let session = api!("InternetOpenA", &[0, 1, 0, 0, 0]);
        let request = api!("InternetOpenUrlA", &[session, 0x1000, 0, 0, 0, 0]);
        let buffers = 0x1080;
        let length = buffers + 24;
        cpu.write_mem(buffers, &40u32.to_le_bytes()).unwrap();
        cpu.write_mem(buffers + 20, &0x1100u32.to_le_bytes())
            .unwrap();
        cpu.write_mem(length, &16u32.to_le_bytes()).unwrap();
        let args = [request, buffers, 8, 0];
        assert_eq!(api!("InternetReadFileExA", &args), 0);
        assert_eq!(
            kernel.thread_last_errors.get(&kernel.current_thread),
            Some(&997)
        );
        assert_eq!(cpu.read_u32_le(length).unwrap(), 16);
        channel.push(b"JPEG").unwrap();
        assert_eq!(api!("InternetReadFileExA", &args), 1);
        assert_eq!(cpu.read_u32_le(length).unwrap(), 4);
        assert_eq!(cpu.read_mem(0x1100, 4).unwrap(), b"JPEG");
        channel.finish(Ok(()));
        assert_eq!(api!("InternetReadFileExA", &args), 1);
        assert_eq!(cpu.read_u32_le(length).unwrap(), 0);
    }

    #[test]
    fn response_file_keeps_all_chunks_until_the_last_lock_is_released() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        let temp = tempfile::tempdir().unwrap();
        kernel.vfs.mount_filesystem("\\", temp.path());
        let channel = net::Channel::default();
        kernel.internet = net::State::with_backend(Arc::new(Host {
            channel: channel.clone(),
            sent: Arc::new(Mutex::new(Vec::new())),
        }));
        cpu.write_mem(0x1000, b"http://localhost/image.jpg\0")
            .unwrap();
        channel.publish(net::ResponseHead {
            status: 200,
            version: "HTTP/1.1".into(),
            reason: "OK".into(),
            headers: vec![(
                "Content-Disposition".into(),
                "attachment; filename=\"image.jpg\"".into(),
            )],
        });
        macro_rules! api {
            ($name:expr, $args:expr) => {
                value(call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "wininet.dll",
                    $name,
                    $args,
                ))
            };
        }
        let session = api!("InternetOpenA", &[0, 1, 0, 0, 0]);
        let request = api!("InternetOpenUrlA", &[session, 0x1000, 0, 0, 0, 0]);
        assert_ne!(request, 0);
        cpu.write_mem(0x1080, &260u32.to_le_bytes()).unwrap();
        assert_eq!(
            api!("InternetQueryOptionA", &[request, 33, 0x1100, 0x1080]),
            1
        );
        let length = cpu.read_u32_le(0x1080).unwrap();
        let bytes = cpu.read_mem(0x1100, length).unwrap();
        let path = std::str::from_utf8(&bytes[..bytes.len() - 1]).unwrap();
        assert!(path.starts_with(r"\Temp\INE"));
        assert_eq!(
            kernel.internet.suggested_download_name(path),
            Some("image.jpg")
        );
        for data in [b"first".as_slice(), b"second"] {
            channel.push(data).unwrap();
            assert_eq!(api!("InternetReadFile", &[request, 0x1200, 64, 0x1080]), 1);
        }
        channel.finish(Ok(()));
        assert_eq!(api!("InternetLockRequestFile", &[request, 0x1080]), 1);
        let lock = cpu.read_u32_le(0x1080).unwrap();
        assert_eq!(api!("InternetCloseHandle", &[session]), 1);
        assert_eq!(
            kernel.vfs.read_file_bytes(path, 64).unwrap(),
            b"firstsecond"
        );
        assert_eq!(api!("InternetUnlockRequestFile", &[lock]), 1);
        assert!(kernel.vfs.read_file_bytes(path, 64).is_err());
    }

    #[test]
    fn ce_secure_connection_is_inherited_by_the_request_without_ignoring_certificate_flags() {
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        kernel.internet = net::State::with_backend(Arc::new(Host {
            channel: net::Channel::default(),
            sent: Arc::new(Mutex::new(Vec::new())),
        }));
        cpu.write_mem(0x1000, b"localhost\0").unwrap();
        macro_rules! api {
            ($name:expr, $args:expr) => {
                value(call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "wininet.dll",
                    $name,
                    $args,
                ))
            };
        }
        let session = api!("InternetOpenA", &[0, 1, 0, 0, 0]);
        let conn = api!(
            "InternetConnectA",
            &[session, 0x1000, 0, 0, 0, 3, INTERNET_FLAG_SECURE, 0]
        );
        assert_ne!(conn, 0);
        assert_eq!(
            api!(
                "InternetConnectA",
                &[
                    session,
                    0x1000,
                    0,
                    0,
                    0,
                    3,
                    INTERNET_FLAG_SECURE | 0x1000,
                    0
                ]
            ),
            0
        );
        assert_eq!(
            api!("HttpOpenRequestA", &[conn, 0, 0, 0, 0, 0, 0x1000, 0]),
            0
        );
        let request = api!("HttpOpenRequestA", &[conn, 0, 0, 0, 0, 0, 0, 0]);
        let spec = &kernel.internet.request(request).unwrap().spec;
        assert!(spec.secure);
        assert_eq!(spec.port, 443);
        assert_eq!(spec.flags, INTERNET_FLAG_SECURE);
    }

    #[test]
    fn colors_post_utf16_queries_binary_fragmented_reads_and_parent_cleanup() {
        let (mut cpu, mut k, mut d) = setup();
        let channel = net::Channel::default();
        let sent = Arc::new(Mutex::new(vec![]));
        k.internet = net::State::with_backend(Arc::new(Host {
            channel: channel.clone(),
            sent: sent.clone(),
        }));
        k.internet
            .set_colors_endpoint("http://127.0.0.1:8080")
            .unwrap();
        for (p, s) in [
            (0x1000, "test"),
            (0x1040, "us.mygiz.gizmondo.com"),
            (0x1080, "POST"),
            (0x1600, "/applications/games/colors/open/command.do"),
            (
                0x1100,
                "Content-Type: application/x-www-form-urlencoded\r\n",
            ),
        ] {
            cpu.write_mem(
                p,
                &s.encode_utf16()
                    .chain(Some(0))
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        }
        macro_rules! api {
            ($name:expr,$args:expr) => {
                call(&mut cpu, &mut k, &mut d, "wininet.dll", $name, $args)
            };
        }
        let session = value(api!("InternetOpenW", &[0x1000, 1, 0, 0, 0]));
        assert_ne!(session, 0);
        let connection = value(api!(
            "InternetConnectW",
            &[session, 0x1040, 80, 0, 0, 3, 0, 0]
        ));
        let request = value(api!(
            "HttpOpenRequestW",
            &[connection, 0x1080, 0x1600, 0, 0, 0, 0x04000000, 0]
        ));
        assert_eq!(
            value(api!(
                "HttpAddRequestHeadersW",
                &[request, 0x1100, u32::MAX, 0x20000000]
            )),
            1
        );
        cpu.write_mem(0x1200, b"a=1").unwrap();
        assert_eq!(
            api!("HttpSendRequestW", &[request, 0, u32::MAX, 0x1200, 3]),
            DispatchOutcome::JumpTo(0x70000000)
        );
        assert_eq!(
            api!("HttpSendRequestW", &[request, 0, u32::MAX, 0x1200, 3]),
            DispatchOutcome::JumpTo(0x70000000)
        );
        assert_eq!(sent.lock().unwrap().len(), 1);
        channel.publish(net::ResponseHead {
            status: 404,
            version: "HTTP/1.1".into(),
            reason: "Not Found".into(),
            headers: vec![
                ("Content-Length".into(), "4".into()),
                ("Set-Cookie".into(), "a=1".into()),
                ("Set-Cookie".into(), "b=2".into()),
            ],
        });
        assert_eq!(
            value(api!("HttpSendRequestW", &[request, 0, u32::MAX, 0x1200, 3])),
            1
        );
        cpu.write_mem(0x1300, &0u32.to_le_bytes()).unwrap();
        assert_eq!(
            value(api!("HttpQueryInfoW", &[request, 5, 0, 0x1300, 0])),
            0
        );
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 4);
        assert_eq!(
            value(call(
                &mut cpu,
                &mut k,
                &mut d,
                "coredll.dll",
                "GetLastError",
                &[]
            )),
            122
        );
        assert_eq!(
            value(api!("HttpQueryInfoW", &[request, 5, 0x1400, 0x1300, 0])),
            1
        );
        assert_eq!(cpu.read_mem(0x1400, 4).unwrap(), [b'4', 0, 0, 0]);
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 2);
        cpu.write_mem(0x1300, &4u32.to_le_bytes()).unwrap();
        assert_eq!(
            value(api!(
                "HttpQueryInfoW",
                &[request, 19 | 0x20000000, 0x1400, 0x1300, 0]
            )),
            1
        );
        assert_eq!(cpu.read_u32_le(0x1400).unwrap(), 404);
        assert_eq!(
            api!("InternetQueryDataAvailable", &[request, 0x1300, 0, 0]),
            DispatchOutcome::JumpTo(0x70000000)
        );
        channel.push(&[0, 255]).unwrap();
        assert_eq!(
            value(api!("InternetQueryDataAvailable", &[request, 0x1300, 0, 0])),
            1
        );
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 2);
        assert_eq!(value(api!("InternetReadFile", &[request, 0, 2, 0x1300])), 0);
        assert_eq!(
            value(api!("InternetReadFile", &[request, 0x1400, 8, 0x1300])),
            1
        );
        assert_eq!(cpu.read_mem(0x1400, 2).unwrap(), [0, 255]);
        assert_eq!(
            api!("InternetReadFile", &[request, 0x1400, 8, 0x1300]),
            DispatchOutcome::JumpTo(0x70000000)
        );
        channel.push(b"xy").unwrap();
        channel.finish(Ok(()));
        assert_eq!(
            value(api!("InternetReadFile", &[request, 0x1400, 8, 0x1300])),
            1
        );
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 2);
        assert_eq!(
            value(api!("InternetReadFile", &[request, 0x1400, 8, 0x1300])),
            1
        );
        assert_eq!(cpu.read_u32_le(0x1300).unwrap(), 0);
        assert_eq!(value(api!("InternetCloseHandle", &[session])), 1);
        assert!(channel.cancelled());
        assert!(k.internet.handles.is_empty());
        assert_eq!(value(api!("InternetCloseHandle", &[request])), 0);
        let sent = sent.lock().unwrap();
        assert_eq!(sent[0].1, b"a=1");
        assert_eq!(sent[0].0.server, "127.0.0.1");
        assert_eq!(sent[0].0.port, 8080);
        assert_eq!(sent[0].0.path, "/applications/games/colors/open/command.do");
        assert_eq!(sent[0].0.headers[0].0, "Content-Type");
        assert!(k.wait_deadlines.is_empty());
    }
    #[test]
    fn header_changes_are_atomic_and_case_insensitive() {
        let mut h = vec![("Accept".into(), "text/plain".into())];
        assert_eq!(change_headers(&mut h, "accept: x", 0x10000000), Err(12155));
        assert_eq!(h[0].1, "text/plain");
        assert_eq!(
            change_headers(&mut h, "Accept: x\r\nbroken", 0x80000000),
            Err(87)
        );
        assert_eq!(h[0].1, "text/plain");
        change_headers(&mut h, "accept: x", 0x40000000).unwrap();
        assert_eq!(h[0].1, "text/plain, x");
    }
}

fn query_option(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let option = ctx.arg_u32(1)?;
    let buffer = ctx.arg_u32(2)?;
    let length = ctx.arg_u32(3)?;
    if handle != 0 && !ctx.kernel.internet.handles.contains_key(&handle) {
        return fail(ctx, 6);
    }
    if option == 33 {
        // INTERNET_OPTION_DATAFILE_NAME
        if !probe(ctx, length, 4, Prot::READ | Prot::WRITE) {
            return fail(ctx, 87);
        }
        let path = match ctx
            .kernel
            .internet
            .response_file(&mut ctx.kernel.vfs, handle)
        {
            Ok(path) => path.to_owned(),
            Err(error) => return fail(ctx, error),
        };
        let bytes = encoded(ctx, &path);
        let required = bytes.len() as u32;
        let capacity = ctx.cpu.read_u32_le(length)?;
        ctx.cpu.write_mem(length, &required.to_le_bytes())?;
        if buffer == 0 || capacity < required {
            return fail(ctx, 122);
        }
        if !probe(ctx, buffer, required, Prot::WRITE) {
            return fail(ctx, 87);
        }
        ctx.cpu.write_mem(buffer, &bytes)?;
        return done(ctx, 1);
    }
    let value = match option {
        // IESample queries the global state before enabling Work Offline in
        // its File menu. The state comes from the real transport/gate above.
        50 if handle == 0 => ctx.kernel.internet.connected_state(),
        50 => return fail(ctx, 12018), // ERROR_INTERNET_INCORRECT_HANDLE_TYPE
        9 => match ctx.kernel.internet.handles.get(&handle) {
            Some(Handle::Session(_)) => 1,
            Some(Handle::Connection(_)) => 4,
            Some(Handle::Request(_)) => 13,
            None => return fail(ctx, 6),
        },
        21 => match ctx.kernel.internet.handles.get(&handle) {
            Some(Handle::Session(_)) => 0,
            Some(Handle::Connection(connection)) => connection.parent,
            Some(Handle::Request(request)) => request.parent,
            None => return fail(ctx, 6),
        },
        _ => return fail(ctx, 12009), // ERROR_INTERNET_INVALID_OPTION
    };
    if !crate::guest_memory::access(ctx, length, 4, Prot::READ | Prot::WRITE)? {
        return fail(ctx, 87);
    }
    let capacity = ctx.cpu.read_u32_le(length)?;
    if buffer == 0 || capacity < 4 {
        ctx.cpu.write_mem(length, &4u32.to_le_bytes())?;
        return fail(ctx, 122); // ERROR_INSUFFICIENT_BUFFER
    }
    if !crate::guest_memory::access(ctx, buffer, 4, Prot::WRITE)? {
        return fail(ctx, 87);
    }
    ctx.cpu.write_mem(buffer, &value.to_le_bytes())?;
    ctx.cpu.write_mem(length, &4u32.to_le_bytes())?;
    done(ctx, 1)
}

fn lock_request_file(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let handle = ctx.arg_u32(0)?;
    let out = ctx.arg_u32(1)?;
    if !crate::guest_memory::access(ctx, out, 4, Prot::WRITE)? {
        return fail(ctx, 87);
    }
    ctx.cpu.write_mem(out, &0u32.to_le_bytes())?;
    match ctx.kernel.internet.lock_response_file(handle) {
        Ok(lock) => {
            ctx.cpu.write_mem(out, &lock.to_le_bytes())?;
            done(ctx, 1)
        }
        Err(error) => fail(ctx, error),
    }
}

fn unlock_request_file(ctx: &mut CallCtx<'_>) -> Result<DispatchOutcome, KernelError> {
    let token = ctx.arg_u32(0)?;
    match ctx
        .kernel
        .internet
        .unlock_response_file(&mut ctx.kernel.vfs, token)
    {
        Ok(()) => done(ctx, 1),
        Err(error) => fail(ctx, error),
    }
}
