//! Per-process WinINet handles, backed by native HTTP clients. Bounded streaming,
//! cancellation and native certificate verification are transport requirements.
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroU64,
    sync::{Arc, Condvar, Mutex, OnceLock, RwLock},
};
pub type Result<T> = std::result::Result<T, u32>;
mod cache;
mod files;
mod smartadds;
pub(crate) use files::ResponseFiles;
pub const BUFFER_LIMIT: usize = 65536;
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct SessionSpec {
    pub agent: String,
    pub access: u32,
    pub proxy: String,
    pub bypass: String,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct RequestSpec {
    pub server: String,
    pub port: u16,
    pub secure: bool,
    pub method: String,
    pub path: String,
    pub version: String,
    pub user: String,
    pub password: String,
    pub headers: Vec<(String, String)>,
    pub flags: u32,
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct ResponseHead {
    pub status: u32,
    pub version: String,
    pub reason: String,
    pub headers: Vec<(String, String)>,
}
pub trait Transfer: Send {
    fn head(&mut self) -> Result<Option<ResponseHead>>;
    fn available(&mut self) -> Result<(usize, bool)>;
    fn read(&mut self, out: &mut [u8]) -> Result<Option<usize>>;
    /// The provider verified that the response did not follow a redirect.
    fn is_direct_response(&self) -> bool {
        false
    }
    /// Capture a locally buffered response without consuming it or resending
    /// any request. In-flight transports restore as interrupted after their
    /// saved unread bytes; adapters must expose a consistent buffer boundary.
    fn capture_checkpoint(&self) -> std::result::Result<BufferedTransfer, String> {
        Err(
            "checkpoint contains an HTTP transfer; remote requests cannot be replayed safely"
                .into(),
        )
    }
}
/// Received network data, not a recipe for resending a request. The terminal
/// result is either the real completion or CONNECTION_ABORTED for a transfer
/// that was still active when captured.
#[derive(Clone, Serialize, Deserialize)]
pub struct BufferedTransfer {
    head: Result<ResponseHead>,
    #[serde(with = "serde_bytes")]
    bytes: Vec<u8>,
    end: Result<()>,
}
impl BufferedTransfer {
    /// `bytes` contains only the unread received suffix, never a request body.
    /// An active provider supplies its interruption error as the terminal state.
    pub fn new(
        head: Result<ResponseHead>,
        bytes: Vec<u8>,
        end: Result<()>,
    ) -> std::result::Result<Self, String> {
        let saved = Self { head, bytes, end };
        saved.validate()?;
        Ok(saved)
    }
    pub(crate) fn validate(&self) -> std::result::Result<(), String> {
        if self.bytes.len() > BUFFER_LIMIT {
            return Err("saved HTTP response exceeds the unread-buffer limit".into());
        }
        Ok(())
    }
    pub(crate) fn restore(self) -> std::result::Result<Box<dyn Transfer>, String> {
        self.validate()?;
        let channel = Channel(Arc::new((
            Mutex::new(Mailbox {
                head: Some(self.head),
                bytes: self.bytes.into(),
                end: Some(self.end),
                cancelled: false,
                direct_response: false,
            }),
            Condvar::new(),
        )));
        Ok(Box::new(ChannelTransfer {
            channel,
            cancel: None,
        }))
    }
}
pub trait Client: Send + Sync {
    fn start(&self, spec: RequestSpec, body: Vec<u8>) -> Result<Box<dyn Transfer>>;
}
pub trait Backend: Send + Sync {
    fn open(&self, spec: &SessionSpec) -> Result<Arc<dyn Client>>;
}
static HOST: OnceLock<RwLock<Option<Arc<dyn Backend>>>> = OnceLock::new();
pub fn install_host(backend: Arc<dyn Backend>) {
    *HOST.get_or_init(|| RwLock::new(None)).write().unwrap() = Some(backend);
}
fn host() -> Option<Arc<dyn Backend>> {
    let slot = HOST.get_or_init(|| RwLock::new(None));
    #[cfg(windows)]
    {
        let mut h = slot.write().unwrap();
        if h.is_none() {
            *h = Some(Arc::new(windows::WindowsBackend));
        }
    }
    slot.read().unwrap().clone()
}
pub struct Session {
    pub spec: SessionSpec,
    pub client: Arc<dyn Client>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Connection {
    pub parent: u32,
    pub server: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    // The WinINet archive encodes this bit in the connection variant.
    #[serde(skip)]
    pub secure: bool,
}
pub struct Request {
    pub parent: u32,
    pub client: Arc<dyn Client>,
    pub spec: RequestSpec,
    pub transfer: Option<Box<dyn Transfer>>,
    pub sending: Option<(usize, u32, u32)>,
}
pub enum Handle {
    Session(Session),
    Connection(Connection),
    Request(Request),
}
impl Handle {
    fn parent(&self) -> Option<u32> {
        match self {
            Self::Session(_) => None,
            Self::Connection(v) => Some(v.parent),
            Self::Request(v) => Some(v.parent),
        }
    }
}
/// Guest callback addresses and contexts are values, never host closures. A
/// completion is delivered once on its initiating thread's safe boundary.
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct Notification {
    pub asynchronous: bool,
    pub callback: u32,
    pub context: u32,
    pub thread: usize,
    pub pending: PendingNotification,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PendingNotification {
    #[default]
    None,
    Send,
    ReadReady,
}
pub struct State {
    pub handles: HashMap<u32, Handle>,
    pub notifications: HashMap<u32, Notification>,
    next: u32,
    backend: Option<Arc<dyn Backend>>,
    cache: cache::Cache,
    files: ResponseFiles,
    colors_endpoint: Option<HttpOrigin>,
    gtshell_endpoint: Option<HttpOrigin>,
    gtshell_registration: Option<bool>,
    gtshell_imei: Option<NonZeroU64>,
    gprs_enabled: Option<bool>,
    pub gprs_connected: bool,
    pub gprs_ras_entry: Option<String>,
    /// Phone-book entry backed by the already attached host data bearer.
    pub attached_ras_profile: Option<String>,
}
impl Default for State {
    fn default() -> Self {
        Self::new(host())
    }
}
impl State {
    fn new(backend: Option<Arc<dyn Backend>>) -> Self {
        Self {
            handles: HashMap::new(),
            notifications: HashMap::new(),
            next: 0xb7300000,
            backend,
            cache: cache::Cache::default(),
            files: ResponseFiles::default(),
            colors_endpoint: None,
            gtshell_endpoint: None,
            gtshell_registration: None,
            gtshell_imei: None,
            gprs_enabled: None,
            gprs_connected: false,
            gprs_ras_entry: None,
            attached_ras_profile: None,
        }
    }
    pub fn with_backend(backend: Arc<dyn Backend>) -> Self {
        Self::new(Some(backend))
    }
    pub fn open(&mut self, spec: SessionSpec) -> Result<u32> {
        let client = self.backend.as_ref().ok_or(12004u32)?.open(&spec)?;
        let client = self.cache.wrap(self.next, client);
        self.insert(Handle::Session(Session { spec, client }))
    }
    pub fn insert(&mut self, h: Handle) -> Result<u32> {
        if self.handles.len() >= 512 {
            return Err(8);
        }
        if matches!(h, Handle::Request(_))
            && self
                .handles
                .values()
                .filter(|h| matches!(h, Handle::Request(_)))
                .count()
                >= 64
        {
            return Err(8);
        }
        let id = self.next;
        self.next = self.next.checked_add(1).ok_or(8u32)?;
        self.handles.insert(id, h);
        Ok(id)
    }
    pub fn close(&mut self, id: u32) -> bool {
        if !self.handles.contains_key(&id) {
            return false;
        }
        let children: Vec<_> = self
            .handles
            .iter()
            .filter(|(_, h)| h.parent() == Some(id))
            .map(|(id, _)| *id)
            .collect();
        for child in children {
            self.close(child);
        }
        if matches!(self.handles.remove(&id), Some(Handle::Session(_))) {
            self.cache.remove_session(id);
        }
        self.notifications.remove(&id);
        true
    }
    pub fn request(&mut self, id: u32) -> Result<&mut Request> {
        match self.handles.get_mut(&id) {
            Some(Handle::Request(r)) => Ok(r),
            Some(_) => Err(12018),
            None => Err(6),
        }
    }
    pub fn set_colors_endpoint(&mut self, value: &str) -> Result<()> {
        self.colors_endpoint = HttpOrigin::optional(value)?;
        Ok(())
    }
    /// The Gizmondo shell's GPRS gate represents access to the host HTTP
    /// transport, not proof that the configured server is reachable.
    pub fn connected_state(&self) -> u32 {
        if self.gprs_enabled == Some(false) {
            0x12 // INTERNET_STATE_DISCONNECTED | DISCONNECTED_BY_USER
        } else if self.backend.is_none() {
            2 // INTERNET_STATE_DISCONNECTED
        } else {
            1 // INTERNET_STATE_CONNECTED
        }
    }
    pub fn gprs_shell_network_available(&self) -> Option<bool> {
        self.gprs_enabled
            .map(|enabled| enabled && self.backend.is_some())
    }
    pub fn set_gprs_enabled(&mut self, enabled: bool) {
        self.gprs_enabled = Some(enabled);
    }

    pub fn supports_ras_entry(&self, name: &str) -> bool {
        self.gprs_shell_network_available() == Some(true)
            && self
                .attached_ras_profile
                .as_deref()
                .is_some_and(|profile| profile.eq_ignore_ascii_case(name))
    }
    pub fn set_gtshell_endpoint(&mut self, value: &str) -> Result<()> {
        self.gtshell_endpoint = HttpOrigin::optional(value)?;
        Ok(())
    }

    pub fn set_gtshell_registration(&mut self, enabled: bool) {
        self.gtshell_registration = Some(enabled);
    }

    pub fn set_gtshell_imei(&mut self, imei: NonZeroU64) {
        self.gtshell_imei = Some(imei);
    }

    pub fn is_gtshell_profile(&self) -> bool {
        self.gtshell_registration.is_some()
    }

    pub fn submit_gtshell_registration(&self, body: Vec<u8>) -> Result<Box<dyn Transfer>> {
        let origin = self
            .gtshell_endpoint
            .as_ref()
            .filter(|origin| {
                self.gtshell_registration == Some(true) && origin.accepts_private_registration()
            })
            .ok_or(50u32)?;
        let session = SessionSpec {
            agent: "PocketHLE".into(),
            access: 1,
            proxy: String::new(),
            bypass: String::new(),
        };
        let client = self.backend.as_ref().ok_or(12004u32)?.open(&session)?;
        client.start(
            RequestSpec {
                server: origin.server.clone(),
                port: origin.port,
                secure: origin.secure,
                method: "POST".into(),
                path: "/pockethle/mygiz/register".into(),
                version: "HTTP/1.1".into(),
                user: String::new(),
                password: String::new(),
                headers: vec![("Content-Type".into(), "application/octet-stream".into())],
                flags: 0x0020_0000, // INTERNET_FLAG_NO_AUTO_REDIRECT
            },
            body,
        )
    }

    /// Start a transfer with the current launch policy. Snapshots retain the
    /// logical request and any buffered response, never a new submission.
    pub fn start_request(
        &mut self,
        id: u32,
        mut spec: RequestSpec,
        mut body: Vec<u8>,
        caller: (usize, u32, u32),
    ) -> Result<()> {
        if self.gprs_enabled == Some(false) {
            return Err(12029); // ERROR_INTERNET_CANNOT_CONNECT
        }
        if let Some(imei) = self.gtshell_imei.filter(|_| {
            self.gtshell_endpoint
                .as_ref()
                .is_some_and(HttpOrigin::accepts_private_registration)
        }) {
            smartadds::identify(&mut spec, &mut body, imei);
        }
        let spec = self.route_request(spec);
        let request = self.request(id)?;
        let transfer = request.client.start(spec, body)?;
        request.transfer = Some(transfer);
        request.sending = Some(caller);
        Ok(())
    }

    fn routed_origin(&self, server: &str, path: &str) -> Option<&HttpOrigin> {
        if server.eq_ignore_ascii_case("us.mygiz.gizmondo.com")
            && path == "/applications/games/colors/open/command.do"
        {
            self.colors_endpoint.as_ref()
        } else if server.eq_ignore_ascii_case("mygiz.gizmondo.com")
            || (server.eq_ignore_ascii_case("www.gt400.com") && path.starts_with("/smartAdds/"))
        {
            self.gtshell_endpoint.as_ref()
        } else {
            None
        }
    }

    /// Security warnings use the same effective origin as the HTTP transport.
    pub fn is_secure_http_url(&self, url: &str) -> Result<bool> {
        let (server, _, secure, path) = http_url(url)?;
        Ok(self
            .routed_origin(&server, &path)
            .map_or(secure, |origin| origin.secure))
    }

    pub fn route_request(&self, mut spec: RequestSpec) -> RequestSpec {
        if let Some(endpoint) = self.routed_origin(&spec.server, &spec.path) {
            spec.server.clone_from(&endpoint.server);
            spec.port = endpoint.port;
            spec.secure = endpoint.secure;
            if spec.secure {
                spec.flags |= 0x00800000;
            } else {
                spec.flags &= !0x00800000;
            }
            spec.headers
                .retain(|(name, _)| !name.eq_ignore_ascii_case("Host"));
        }
        spec
    }

    pub fn pending_notification(&self, thread: usize) -> bool {
        self.notifications
            .values()
            .any(|n| n.thread == thread && n.pending != PendingNotification::None)
    }
    pub fn close_all(&mut self) {
        self.handles.clear();
        self.notifications.clear();
        self.cache.clear();
        self.gprs_ras_entry = None;
        self.gprs_connected = false;
    }
}

pub fn validate_http_origin(value: &str) -> Result<()> {
    HttpOrigin::optional(value).map(|_| ())
}

pub fn validate_private_registration_origin(value: &str) -> Result<()> {
    HttpOrigin::optional(value)?
        .filter(HttpOrigin::accepts_private_registration)
        .map(|_| ())
        .ok_or(87)
}

/// Split an absolute HTTP(S) URL into a connection origin and request target.
pub fn http_url(value: &str) -> Result<(String, u16, bool, String)> {
    let (scheme, address) = value.split_once("://").ok_or(12005u32)?;
    let address = address.split('#').next().unwrap_or_default();
    let (authority, target) = address.split_at(address.find(['/', '?']).unwrap_or(address.len()));
    let origin = HttpOrigin::parse(&format!("{scheme}://{authority}")).map_err(|_| 12005u32)?;
    if target
        .bytes()
        .any(|byte| byte.is_ascii_control() || byte == b' ')
    {
        return Err(12005);
    }
    let path = if target.starts_with('/') {
        target.to_owned()
    } else {
        format!("/{target}")
    };
    Ok((origin.server, origin.port, origin.secure, path))
}

#[derive(Clone, Debug)]
struct HttpOrigin {
    server: String,
    port: u16,
    secure: bool,
}
impl HttpOrigin {
    fn accepts_private_registration(&self) -> bool {
        self.secure || matches!(self.server.as_str(), "127.0.0.1" | "::1")
    }

    fn optional(value: &str) -> Result<Option<Self>> {
        if value.trim().is_empty() {
            Ok(None)
        } else {
            Self::parse(value).map(Some)
        }
    }

    fn parse(value: &str) -> Result<Self> {
        let value = value.trim().trim_end_matches('/');
        let (scheme, authority) = value.split_once("://").ok_or(87u32)?;
        let secure = match scheme {
            "http" => false,
            "https" => true,
            _ => return Err(87),
        };
        if authority.is_empty()
            || authority
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b"/?#@\\".contains(&b))
        {
            return Err(87);
        }
        let (server, port) = if let Some(rest) = authority.strip_prefix('[') {
            let (address, suffix) = rest.split_once(']').ok_or(87u32)?;
            address.parse::<std::net::Ipv6Addr>().map_err(|_| 87u32)?;
            let port = if suffix.is_empty() {
                None
            } else {
                Some(suffix.strip_prefix(':').ok_or(87u32)?)
            };
            (address, port)
        } else {
            let (address, port) = match authority.split_once(':') {
                Some((a, p)) => (a, Some(p)),
                None => (authority, None),
            };
            if address.is_empty()
                || address.len() > 253
                || !address
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            {
                return Err(87);
            }
            (address, port)
        };
        let port = match port {
            Some(p) => p.parse::<u16>().map_err(|_| 87u32)?,
            None => {
                if secure {
                    443
                } else {
                    80
                }
            }
        };
        if port == 0 {
            return Err(87);
        }
        Ok(Self {
            server: server.into(),
            port,
            secure,
        })
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.close_all();
    }
}

/// A native worker may publish one response head and at most 64KiB of unread
/// body. Closing the guest request wakes a producer waiting on backpressure.
#[derive(Clone, Default)]
pub struct Channel(Arc<(Mutex<Mailbox>, Condvar)>);
#[derive(Default)]
struct Mailbox {
    head: Option<Result<ResponseHead>>,
    bytes: VecDeque<u8>,
    end: Option<Result<()>>,
    cancelled: bool,
    direct_response: bool,
}
impl Channel {
    pub fn cancelled(&self) -> bool {
        self.0 .0.lock().unwrap().cancelled
    }
    pub fn publish(&self, head: ResponseHead) {
        self.publish_response(head, false);
    }
    /// Publish headers together with the provider's redirect check.
    pub fn publish_response(&self, head: ResponseHead, direct_response: bool) {
        let mut m = self.0 .0.lock().unwrap();
        if !m.cancelled && m.end.is_none() && m.head.is_none() {
            m.head = Some(Ok(head));
            m.direct_response = direct_response;
            self.0 .1.notify_all();
        }
    }
    pub fn push(&self, mut bytes: &[u8]) -> Result<()> {
        let (m, c) = (&self.0 .0, &self.0 .1);
        let mut guard = m.lock().unwrap();
        while !bytes.is_empty() {
            while guard.bytes.len() >= BUFFER_LIMIT && !guard.cancelled && guard.end.is_none() {
                guard = c.wait(guard).unwrap();
            }
            if guard.cancelled {
                return Err(12017);
            }
            if guard.end.is_some() {
                return Err(12019);
            }
            let n = bytes.len().min(BUFFER_LIMIT - guard.bytes.len());
            guard.bytes.extend(&bytes[..n]);
            bytes = &bytes[n..];
            c.notify_all();
        }
        Ok(())
    }
    pub fn finish(&self, result: Result<()>) {
        let mut m = self.0 .0.lock().unwrap();
        // Completion is immutable. A cancelled/failed response must not become
        // successful if a native worker reports its final result later.
        if m.cancelled || m.end.is_some() {
            return;
        }
        if m.head.is_none() {
            m.head = Some(Err(result.as_ref().err().copied().unwrap_or(12019)));
        }
        m.end = Some(result);
        self.0 .1.notify_all();
    }
    pub fn cancel(&self) {
        let mut m = self.0 .0.lock().unwrap();
        m.cancelled = true;
        m.bytes.clear();
        m.head = Some(Err(12017));
        m.end = Some(Err(12017));
        self.0 .1.notify_all();
    }
    pub fn transfer(&self, cancel: impl FnOnce() + Send + 'static) -> Box<dyn Transfer> {
        Box::new(ChannelTransfer {
            channel: self.clone(),
            cancel: Some(Box::new(cancel)),
        })
    }
}
struct ChannelTransfer {
    channel: Channel,
    cancel: Option<Box<dyn FnOnce() + Send>>,
}
impl Transfer for ChannelTransfer {
    fn is_direct_response(&self) -> bool {
        self.channel.0 .0.lock().is_ok_and(|m| m.direct_response)
    }
    fn capture_checkpoint(&self) -> std::result::Result<BufferedTransfer, String> {
        let mailbox = self
            .channel
            .0
             .0
            .lock()
            .map_err(|_| "HTTP response channel poisoned")?;
        // A remote connection cannot be rewound. Preserve exactly the bytes
        // received at this boundary; after restore the remaining transfer ends
        // with CONNECTION_ABORTED, never a fabricated EOF or a replayed POST.
        let end = mailbox.end.unwrap_or(Err(12030));
        BufferedTransfer::new(
            mailbox.head.clone().unwrap_or(Err(12030)),
            mailbox.bytes.iter().copied().collect(),
            end,
        )
    }
    fn head(&mut self) -> Result<Option<ResponseHead>> {
        let m = self.channel.0 .0.lock().unwrap();
        match &m.head {
            Some(Ok(h)) => Ok(Some(h.clone())),
            Some(Err(e)) => Err(*e),
            None => Ok(None),
        }
    }
    fn available(&mut self) -> Result<(usize, bool)> {
        let m = self.channel.0 .0.lock().unwrap();
        if m.bytes.is_empty() {
            if let Some(Err(e)) = m.end {
                return Err(e);
            }
        }
        Ok((m.bytes.len(), m.end.is_some()))
    }
    fn read(&mut self, out: &mut [u8]) -> Result<Option<usize>> {
        let mut m = self.channel.0 .0.lock().unwrap();
        let n = out.len().min(m.bytes.len());
        for b in &mut out[..n] {
            *b = m.bytes.pop_front().unwrap();
        }
        self.channel.0 .1.notify_all();
        if n != 0 || out.is_empty() {
            return Ok(Some(n));
        }
        match m.end {
            Some(Ok(())) => Ok(Some(0)),
            Some(Err(e)) => Err(e),
            None => Ok(None),
        }
    }
}
impl Drop for ChannelTransfer {
    fn drop(&mut self) {
        self.channel.cancel();
        if let Some(cancel) = self.cancel.take() {
            cancel();
        }
    }
}
#[cfg(windows)]
mod windows;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn colors_shell_gate_requires_configuration_and_a_host_transport() {
        let mut state = State::new(None);
        assert_eq!(state.gprs_shell_network_available(), None);
        state.set_gprs_enabled(true);
        assert_eq!(state.gprs_shell_network_available(), Some(false));
        state.set_gprs_enabled(false);
        assert_eq!(state.gprs_shell_network_available(), Some(false));
    }
    #[test]
    fn gtshell_route_keeps_target_and_only_changes_firmware_origins() {
        let mut state = State::new(None);
        state
            .set_gtshell_endpoint("https://giz.example:8443")
            .unwrap();
        let (server, port, secure, path) =
            http_url("http://www.gt400.com/smartAdds/SAScheduleDownload?q=1#fragment").unwrap();
        let mut spec = RequestSpec {
            server,
            port,
            secure,
            path,
            method: "GET".into(),
            version: "HTTP/1.1".into(),
            user: String::new(),
            password: String::new(),
            headers: vec![("Host".into(), "www.gt400.com".into())],
            flags: 0,
        };
        let routed = state.route_request(spec.clone());
        assert_eq!(
            (routed.server.as_str(), routed.port, routed.secure),
            ("giz.example", 8443, true)
        );
        assert_eq!(routed.path, spec.path);
        assert!(routed.headers.is_empty());
        spec.path = "/elsewhere".into();
        assert_eq!(state.route_request(spec.clone()).server, "www.gt400.com");
        spec.server = "mygiz.gizmondo.com".into();
        assert_eq!(state.route_request(spec).server, "giz.example");
    }
    #[test]
    fn colors_route_is_scoped_and_preserves_request_body_metadata() {
        let mut state = State::new(None);
        let spec = RequestSpec {
            server: "us.mygiz.gizmondo.com".into(),
            port: 80,
            secure: false,
            method: "POST".into(),
            path: "/applications/games/colors/open/command.do".into(),
            version: "HTTP/1.0".into(),
            user: String::new(),
            password: String::new(),
            headers: vec![
                ("Host".into(), "us.mygiz.gizmondo.com".into()),
                (
                    "Content-Type".into(),
                    "application/x-www-form-urlencoded".into(),
                ),
            ],
            flags: 0,
        };
        assert_eq!(state.route_request(spec.clone()).server, spec.server);
        state
            .set_colors_endpoint("https://192.168.1.10:8443/")
            .unwrap();
        let routed = state.route_request(spec.clone());
        assert_eq!(
            (routed.server.as_str(), routed.port, routed.secure),
            ("192.168.1.10", 8443, true)
        );
        assert_eq!(routed.flags & 0x00800000, 0x00800000);
        assert_eq!(routed.method, "POST");
        assert_eq!(routed.path, spec.path);
        assert_eq!(routed.headers.len(), 1);
        let mut other = spec.clone();
        other.path = "/another-game".into();
        assert_eq!(state.route_request(other).server, spec.server);
        let mut other = spec.clone();
        other.server = "example.com".into();
        assert_eq!(state.route_request(other).server, "example.com");
        state.set_colors_endpoint("http://[::1]:8080").unwrap();
        assert_eq!(state.route_request(spec.clone()).server, "::1");
        for bad in [
            "ftp://host",
            "http://host/path",
            "http://user@host",
            "http://host:0",
            "http://host:99999",
            "http://host?a=b",
            "http://host\nmalicious",
        ] {
            assert!(state.set_colors_endpoint(bad).is_err(), "{bad}");
        }
        state.set_colors_endpoint("").unwrap();
        assert_eq!(state.route_request(spec.clone()).server, spec.server);
    }
    fn head() -> ResponseHead {
        ResponseHead {
            status: 404,
            version: "HTTP/1.1".into(),
            reason: "Not Found".into(),
            headers: vec![],
        }
    }
    #[test]
    fn fragmented_stream_distinguishes_pending_eof_and_late_error() {
        let c = Channel::default();
        let mut t = c.transfer(|| {});
        assert!(t.head().unwrap().is_none());
        assert_eq!(t.read(&mut [0; 4]), Ok(None));
        c.publish(head());
        assert_eq!(t.head().unwrap().unwrap().status, 404);
        c.push(b"abc").unwrap();
        c.finish(Err(12030));
        assert_eq!(t.available(), Ok((3, true)));
        let mut out = [0; 8];
        assert_eq!(t.read(&mut out), Ok(Some(3)));
        assert_eq!(&out[..3], b"abc");
        assert_eq!(t.read(&mut out), Err(12030));
    }
    #[test]
    fn closing_wakes_bounded_producer_and_cancels_once() {
        let c = Channel::default();
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = count.clone();
        let t = c.transfer(move || {
            n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        c.push(&vec![7; BUFFER_LIMIT]).unwrap();
        let producer = c.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            tx.send(producer.push(b"more")).unwrap();
        });
        assert!(rx
            .recv_timeout(std::time::Duration::from_millis(10))
            .is_err());
        drop(t);
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap(),
            Err(12017)
        );
        worker.join().unwrap();
        assert!(c.cancelled());
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
    #[test]
    fn repeated_transfer_drop_releases_buffer_and_cancels_exactly_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let cancellations = Arc::new(AtomicUsize::new(0));
        for cycle in 0..100 {
            let channel = Channel::default();
            let count = Arc::clone(&cancellations);
            let transfer = channel.transfer(move || {
                count.fetch_add(1, Ordering::SeqCst);
            });
            channel.push(&vec![7; BUFFER_LIMIT]).unwrap();
            drop(transfer);
            assert!(channel.cancelled());
            assert!(channel.0 .0.lock().unwrap().bytes.is_empty());
            assert_eq!(channel.push(b"late"), Err(12017));
            assert_eq!(cancellations.load(Ordering::SeqCst), cycle + 1);
        }
    }

    #[test]
    fn completed_stream_and_empty_read() {
        let c = Channel::default();
        let mut t = c.transfer(|| {});
        assert_eq!(t.read(&mut []), Ok(Some(0)));
        c.publish(head());
        c.finish(Ok(()));
        assert_eq!(t.available(), Ok((0, true)));
        assert_eq!(t.read(&mut [0; 1]), Ok(Some(0)));
    }
    #[test]
    fn completed_channel_cannot_be_extended_or_overwritten_by_a_late_worker() {
        let channel = Channel::default();
        let mut transfer = channel.transfer(|| {});
        channel.publish(head());
        channel.push(b"received").unwrap();
        channel.finish(Err(12030));
        assert_eq!(channel.push(b"too late"), Err(12019));
        let mut replacement = head();
        replacement.status = 200;
        channel.publish(replacement);
        channel.finish(Ok(()));
        assert_eq!(transfer.head().unwrap().unwrap().status, 404);
        let mut out = [0; 16];
        assert_eq!(transfer.read(&mut out), Ok(Some(8)));
        assert_eq!(&out[..8], b"received");
        assert_eq!(transfer.read(&mut out), Err(12030));
        channel.cancel();
        channel.finish(Ok(()));
        assert_eq!(transfer.head().err(), Some(12017));
        assert_eq!(transfer.read(&mut out), Err(12017));
    }
    #[test]
    fn completion_wakes_a_producer_blocked_by_a_full_response_buffer() {
        let channel = Channel::default();
        channel.publish(head());
        channel.push(&vec![7; BUFFER_LIMIT]).unwrap();
        let producer = channel.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || tx.send(producer.push(b"too late")).unwrap());
        channel.finish(Ok(()));
        let result = rx.recv_timeout(std::time::Duration::from_secs(2));
        if result.is_err() {
            channel.cancel();
        }
        worker.join().unwrap();
        assert_eq!(result.unwrap(), Err(12019));
        let mut transfer = channel.transfer(|| {});
        assert_eq!(transfer.available(), Ok((BUFFER_LIMIT, true)));
    }
}

#[path = "internet_snapshot.rs"]
mod snapshot;
pub(crate) use snapshot::{read_notifications_record, read_snapshot_record, InternetSnapshot};
