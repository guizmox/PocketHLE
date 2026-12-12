//! Private, bounded cache for complete image responses. Transport handles and
//! checkpoint data retain their existing owners.
use super::{BufferedTransfer, Client, RequestSpec, ResponseHead, Result, Transfer, BUFFER_LIMIT};
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime},
};

const ENTRY_LIMIT: usize = 32;
const STAGING_LIMIT: usize = 1024 * 1024;
const HEADER_LIMIT: usize = 16 * 1024;
const MAX_RESIDENCE: Duration = Duration::from_secs(3600);
const SUPPORTED_FLAGS: u32 = 0x0080_0000 // SECURE
    | 0x0040_0000 // KEEP_CONNECTION
    | 0x0020_0000 // NO_AUTO_REDIRECT
    | 0x0008_0000 // NO_COOKIES
    | 0x0004_0000 // NO_AUTH
    | 0x0000_0200; // NO_UI

#[derive(Clone, Default)]
pub(super) struct Cache(Arc<CacheState>);

#[derive(Default)]
struct CacheState {
    entries: Mutex<VecDeque<Entry>>,
    staged: AtomicUsize,
}

// Reserve the declared size once, only when a read precedes completion.
// The provider still owns the unread suffix used by checkpoints.
struct Prefix {
    cache: Cache,
    reserved: usize,
    bytes: Vec<u8>,
}

impl Prefix {
    fn new(cache: &Cache, length: usize) -> Option<Self> {
        cache
            .0
            .staged
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                (used + length <= STAGING_LIMIT).then_some(used + length)
            })
            .ok()?;
        let mut prefix = Self {
            cache: cache.clone(),
            reserved: length,
            bytes: Vec::new(),
        };
        prefix.bytes.try_reserve_exact(length).ok()?;
        Some(prefix)
    }
}

impl Drop for Prefix {
    fn drop(&mut self) {
        self.cache
            .0
            .staged
            .fetch_sub(self.reserved, Ordering::Relaxed);
    }
}

#[derive(PartialEq, Eq)]
struct Key {
    session: u32,
    server: String,
    port: u16,
    secure: bool,
    path: String,
    flags: u32,
    headers: Vec<(String, String)>,
}

impl Key {
    fn new(session: u32, spec: &RequestSpec, body: &[u8]) -> Option<Self> {
        if spec.method != "GET"
            || !body.is_empty()
            || !spec.user.is_empty()
            || !spec.password.is_empty()
            || spec.flags & !SUPPORTED_FLAGS != 0
            || spec.server.len().saturating_add(spec.path.len()) > 8192
            || !spec.path.starts_with('/')
            || spec.path.contains('#')
        {
            return None;
        }
        let mut headers = Vec::new();
        let mut size = 0usize;
        for (name, value) in &spec.headers {
            let name = name.to_ascii_lowercase();
            match name.as_str() {
                // Referrers may differ for the same resource. Responses with
                // any Vary directive are excluded below.
                "referer" => continue,
                "accept" | "accept-encoding" | "accept-language" | "user-agent" => {}
                _ => return None,
            }
            size = size.saturating_add(name.len()).saturating_add(value.len());
            if size > 4096 || headers.len() == 32 {
                return None;
            }
            headers.push((name, value.clone()));
        }
        Some(Self {
            session,
            server: spec.server.to_ascii_lowercase(),
            port: spec.port,
            secure: spec.secure,
            path: spec.path.clone(),
            flags: spec.flags,
            headers,
        })
    }
}

struct Entry {
    key: Key,
    revision: u64,
    started: Instant,
    stored: Instant,
    expires: Instant,
    age: Duration,
    response: BufferedTransfer,
}

impl Cache {
    pub(super) fn wrap(&self, session: u32, client: Arc<dyn Client>) -> Arc<dyn Client> {
        Arc::new(CachedClient {
            session,
            client,
            cache: self.clone(),
            revision: Arc::new(AtomicU64::new(0)),
        })
    }

    pub(super) fn remove_session(&self, session: u32) {
        if let Ok(mut entries) = self.0.entries.lock() {
            entries.retain(|entry| entry.key.session != session);
        }
    }

    pub(super) fn clear(&self) {
        if let Ok(mut entries) = self.0.entries.lock() {
            entries.clear();
        }
    }

    fn get(&self, key: &Key, revision: &AtomicU64) -> Option<BufferedTransfer> {
        let now = Instant::now();
        let mut entries = self.0.entries.lock().ok()?;
        entries.retain(|entry| entry.expires > now);
        let revision = revision.load(Ordering::Acquire);
        let index = entries
            .iter()
            .position(|entry| &entry.key == key && entry.revision == revision)?;
        let entry = entries.remove(index)?;
        let mut response = entry.response.clone();
        if let Ok(head) = &mut response.head {
            let age = entry
                .age
                .saturating_add(now.saturating_duration_since(entry.stored));
            head.headers
                .retain(|(name, _)| !name.eq_ignore_ascii_case("Age"));
            head.headers.push(("Age".into(), age.as_secs().to_string()));
        }
        entries.push_front(entry);
        Some(response)
    }

    fn insert(&self, entry: Entry, revision: &AtomicU64) {
        let Ok(mut entries) = self.0.entries.lock() else {
            return;
        };
        if revision.load(Ordering::Acquire) != entry.revision {
            return;
        }
        if let Some(index) = entries.iter().position(|old| old.key == entry.key) {
            if entries[index].started > entry.started {
                return;
            }
            entries.remove(index);
        }
        entries.retain(|old| old.expires > entry.stored);
        entries.truncate(ENTRY_LIMIT - 1);
        entries.push_front(entry);
    }
}

struct CachedClient {
    session: u32,
    client: Arc<dyn Client>,
    cache: Cache,
    revision: Arc<AtomicU64>,
}

impl Client for CachedClient {
    fn start(&self, spec: RequestSpec, body: Vec<u8>) -> Result<Box<dyn Transfer>> {
        let Some(key) = Key::new(self.session, &spec, &body) else {
            // An unsafe method, explicit reload or conditional request may
            // change cached data. Discard older transfers' pending fills.
            self.revision.fetch_add(1, Ordering::AcqRel);
            self.cache.remove_session(self.session);
            return self.client.start(spec, body);
        };
        if let Some(response) = self.cache.get(&key, &self.revision) {
            return response.restore().map_err(|_| 12030);
        }
        let expected_revision = self.revision.load(Ordering::Acquire);
        let started = Instant::now();
        let transfer = self.client.start(spec, body)?;
        Ok(Box::new(ObservedTransfer {
            transfer,
            cache: self.cache.clone(),
            revision: self.revision.clone(),
            expected_revision,
            key: Some(key),
            started,
            length: None,
            prefix: None,
        }))
    }
}

struct ObservedTransfer {
    transfer: Box<dyn Transfer>,
    cache: Cache,
    revision: Arc<AtomicU64>,
    expected_revision: u64,
    key: Option<Key>,
    started: Instant,
    length: Option<usize>,
    prefix: Option<Prefix>,
}

impl ObservedTransfer {
    fn observe_head(&mut self, head: &ResponseHead) {
        if self.key.is_none() || self.length.is_some() {
            return;
        }
        if self.transfer.is_direct_response() {
            self.length = cache_policy(head).map(|policy| policy.length);
        }
        if self.length.is_none() {
            self.key = None;
        }
    }

    fn remember(&mut self, bytes: &[u8]) -> Option<()> {
        let length = self.length?;
        if self.prefix.is_none() {
            self.prefix = Prefix::new(&self.cache, length);
        }
        let prefix = self.prefix.as_mut()?;
        if bytes.len() > length - prefix.bytes.len() {
            return None;
        }
        prefix.bytes.extend_from_slice(bytes);
        Some(())
    }

    fn capture_if_complete(&mut self, available: usize, done: bool) {
        if !done || self.length.is_none() {
            return;
        }
        let Some(key) = self.key.take() else { return };
        let mut prefix = self.prefix.take();
        let consumed = prefix.as_ref().map_or(0, |p| p.bytes.len());
        if available.checked_add(consumed) != self.length {
            return;
        }
        let Ok(mut response) = self.transfer.capture_checkpoint() else {
            return;
        };
        let Ok(head) = &response.head else { return };
        let Some(policy) = cache_policy(head) else {
            return;
        };
        if response.end.is_err()
            || response.bytes.len() != available
            || Some(policy.length) != self.length
        {
            return;
        }
        if let Some(prefix) = &mut prefix {
            prefix.bytes.extend_from_slice(&response.bytes);
            response.bytes = std::mem::take(&mut prefix.bytes);
        }
        let stored = Instant::now();
        let apparent_age = policy
            .date
            .and_then(|date| SystemTime::now().duration_since(date).ok())
            .unwrap_or_default();
        let age = apparent_age.max(
            policy
                .age
                .saturating_add(stored.duration_since(self.started)),
        );
        let Some(residence) = policy
            .max_age
            .checked_sub(age)
            .filter(|life| !life.is_zero())
        else {
            return;
        };
        let expires = stored + residence.min(MAX_RESIDENCE);
        self.cache.insert(
            Entry {
                key,
                revision: self.expected_revision,
                started: self.started,
                stored,
                expires,
                age,
                response,
            },
            &self.revision,
        );
    }

    fn capture_buffer(&mut self) {
        if self.key.is_some() && self.length.is_some() {
            if let Ok((available, done)) = self.transfer.available() {
                self.capture_if_complete(available, done);
            }
        }
    }
}

impl Transfer for ObservedTransfer {
    fn head(&mut self) -> Result<Option<ResponseHead>> {
        let head = self.transfer.head()?;
        if let Some(head) = &head {
            self.observe_head(head);
        }
        Ok(head)
    }

    fn available(&mut self) -> Result<(usize, bool)> {
        let (available, done) = self.transfer.available()?;
        self.capture_if_complete(available, done);
        Ok((available, done))
    }

    fn read(&mut self, out: &mut [u8]) -> Result<Option<usize>> {
        self.capture_buffer();
        let result = self.transfer.read(out);
        if self.key.is_some() {
            let keep = match result {
                Ok(Some(n @ 1..)) => out
                    .get(..n)
                    .and_then(|bytes| self.remember(bytes))
                    .is_some(),
                Err(_) => false,
                _ => true,
            };
            if !keep {
                self.key = None;
                self.prefix = None;
            }
        }
        result
    }

    fn capture_checkpoint(&self) -> std::result::Result<BufferedTransfer, String> {
        self.transfer.capture_checkpoint()
    }
}

impl Drop for ObservedTransfer {
    fn drop(&mut self) {
        self.capture_buffer();
    }
}

struct Policy {
    length: usize,
    max_age: Duration,
    age: Duration,
    date: Option<SystemTime>,
}

fn cache_policy(head: &ResponseHead) -> Option<Policy> {
    if head.status != 200
        || head.version.len().saturating_add(head.reason.len()) > 256
        || head.headers.len() > 128
    {
        return None;
    }
    let mut image = false;
    let mut bytes = 0usize;
    let mut length = None;
    let mut max_age = None;
    let mut age = None;
    let mut date = None;
    for (name, value) in &head.headers {
        bytes = bytes.saturating_add(name.len()).saturating_add(value.len());
        if bytes > HEADER_LIMIT {
            return None;
        }
        let name = name.to_ascii_lowercase();
        let value = value.trim();
        match name.as_str() {
            "vary" | "set-cookie" | "set-cookie2" | "content-range" | "pragma" => return None,
            "content-type" => {
                if image || !value.to_ascii_lowercase().starts_with("image/") {
                    return None;
                }
                image = true;
            }
            "content-length" if length.is_none() => length = Some(value.parse::<usize>().ok()?),
            "age" if age.is_none() => age = Some(Duration::from_secs(value.parse().ok()?)),
            "date" if date.is_none() => date = Some(http_date(value)?),
            "content-length" | "age" | "date" => return None,
            "cache-control" => {
                for directive in value.split(',') {
                    let (name, arg) = directive.split_once('=').unwrap_or((directive, ""));
                    // Skip quoted values split across a comma. Supporting
                    // that extension is unnecessary for this cache.
                    if directive.bytes().filter(|&b| b == b'"').count() % 2 != 0 {
                        return None;
                    }
                    match name.trim().to_ascii_lowercase().as_str() {
                        "no-store" | "no-cache" => return None,
                        "max-age" if max_age.is_none() => {
                            let arg = arg.trim();
                            let value = match arg.strip_prefix('"') {
                                Some(quoted) => quoted.strip_suffix('"')?,
                                None => arg,
                            };
                            max_age = Some(Duration::from_secs(value.parse().ok()?));
                        }
                        "max-age" => return None,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    let length = length.filter(|&n| n != 0 && n <= BUFFER_LIMIT)?;
    let max_age = max_age.filter(|value| !value.is_zero())?;
    image.then_some(Policy {
        length,
        max_age,
        age: age.unwrap_or_default(),
        date,
    })
}

fn http_date(value: &str) -> Option<SystemTime> {
    let mut parts = value.split_ascii_whitespace();
    let weekday = parts.next()?;
    let day = parts.next()?.parse().ok()?;
    let month_name = parts.next()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|&month| month == month_name)?;
    let year = parts.next()?.parse().ok()?;
    let mut time = parts.next()?.split(':');
    let hour = time.next()?.parse().ok()?;
    let minute = time.next()?.parse().ok()?;
    let second = time.next()?.parse().ok()?;
    if !weekday.ends_with(',')
        || parts.next()? != "GMT"
        || parts.next().is_some()
        || time.next().is_some()
    {
        return None;
    }
    let month = time::Month::try_from((month + 1) as u8).ok()?;
    let date = time::Date::from_calendar_date(year, month, day).ok()?;
    let timestamp = date
        .with_hms(hour, minute, second)
        .ok()?
        .assume_utc()
        .unix_timestamp();
    let seconds = Duration::from_secs(timestamp.try_into().ok()?);
    SystemTime::UNIX_EPOCH.checked_add(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internet::Channel;
    use std::sync::atomic::AtomicUsize;

    struct Origin {
        sends: AtomicUsize,
        channel: Channel,
    }

    impl Client for Origin {
        fn start(&self, _: RequestSpec, _: Vec<u8>) -> Result<Box<dyn Transfer>> {
            self.sends.fetch_add(1, Ordering::Relaxed);
            Ok(self.channel.transfer(|| {}))
        }
    }

    fn request() -> RequestSpec {
        RequestSpec {
            server: "example.com".into(),
            port: 443,
            secure: true,
            method: "GET".into(),
            path: "/image.gif".into(),
            version: "HTTP/1.1".into(),
            user: String::new(),
            password: String::new(),
            headers: vec![("Accept".into(), "image/gif".into())],
            flags: 0x00c0_0000,
        }
    }

    fn response() -> ResponseHead {
        ResponseHead {
            status: 200,
            version: "HTTP/1.1".into(),
            reason: "OK".into(),
            headers: vec![
                ("Content-Length".into(), "4".into()),
                ("Content-Type".into(), "image/gif".into()),
                ("Cache-Control".into(), "private, max-age=600".into()),
            ],
        }
    }

    #[test]
    fn complete_response_reuses_bytes_without_issuing_another_request() {
        let cache = Cache::default();
        let origin = Arc::new(Origin {
            sends: AtomicUsize::new(0),
            channel: Channel::default(),
        });
        let client = cache.wrap(1, origin.clone());
        let mut first = client.start(request(), Vec::new()).unwrap();
        origin.channel.publish_response(response(), true);
        origin.channel.push(b"GIF!").unwrap();
        origin.channel.finish(Ok(()));
        assert!(first.head().unwrap().is_some());
        // URLMON may close a finished request without consuming the body.
        drop(first);

        let mut spec = request();
        spec.headers
            .push(("Referer".into(), "https://example.com/images".into()));
        let mut hit = client.start(spec, Vec::new()).unwrap();
        assert_eq!(origin.sends.load(Ordering::Relaxed), 1);
        assert!(hit
            .head()
            .unwrap()
            .unwrap()
            .headers
            .iter()
            .any(|(name, _)| name == "Age"));
        assert_eq!(hit.available().unwrap(), (4, true));
        let mut bytes = [0; 4];
        assert_eq!(hit.read(&mut bytes).unwrap(), Some(4));
        assert_eq!(&bytes, b"GIF!");
        assert_eq!(hit.read(&mut bytes).unwrap(), Some(0));

        let other_session = cache.wrap(2, origin.clone());
        drop(other_session.start(request(), Vec::new()).unwrap());
        assert_eq!(origin.sends.load(Ordering::Relaxed), 2);
        cache.remove_session(1);
        drop(client.start(request(), Vec::new()).unwrap());
        assert_eq!(origin.sends.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn concurrent_prefixes_share_a_bounded_budget() {
        let cache = Cache::default();
        let mut prefixes: Vec<_> = (0..STAGING_LIMIT / BUFFER_LIMIT)
            .map(|_| Prefix::new(&cache, BUFFER_LIMIT).unwrap())
            .collect();
        assert!(Prefix::new(&cache, 1).is_none());
        prefixes.pop();
        assert!(Prefix::new(&cache, BUFFER_LIMIT).is_some());
        drop(prefixes);
        assert_eq!(cache.0.staged.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn streamed_images_keep_only_unread_bytes_in_snapshots() {
        for (consume_tail, end) in [(true, Ok(())), (false, Ok(())), (false, Err(12030))] {
            let origin = Arc::new(Origin {
                sends: AtomicUsize::new(0),
                channel: Channel::default(),
            });
            let client = Cache::default().wrap(1, origin.clone());
            let mut first = client.start(request(), Vec::new()).unwrap();
            origin.channel.publish_response(response(), true);
            origin.channel.push(b"GI").unwrap();
            first.head().unwrap().unwrap();
            assert_eq!(first.read(&mut [0; 4]).unwrap(), Some(2));
            origin.channel.push(b"F!").unwrap();
            assert_eq!(first.capture_checkpoint().unwrap().bytes, b"F!");
            if consume_tail {
                assert_eq!(first.read(&mut [0; 4]).unwrap(), Some(2));
            }
            origin.channel.finish(end);
            drop(first);
            let mut next = client.start(request(), Vec::new()).unwrap();
            if end.is_ok() {
                assert_eq!(origin.sends.load(Ordering::Relaxed), 1);
                let mut bytes = [0; 4];
                assert_eq!(next.read(&mut bytes).unwrap(), Some(4));
                assert_eq!(&bytes, b"GIF!");
            } else {
                assert_eq!(origin.sends.load(Ordering::Relaxed), 2);
            }
        }
    }

    #[test]
    fn revisiting_two_image_lists_reuses_all_fresh_responses() {
        struct ImageServer(AtomicUsize);
        impl Client for ImageServer {
            fn start(&self, _: RequestSpec, _: Vec<u8>) -> Result<Box<dyn Transfer>> {
                self.0.fetch_add(1, Ordering::Relaxed);
                let channel = Channel::default();
                channel.publish_response(response(), true);
                channel.push(b"GIF!")?;
                channel.finish(Ok(()));
                Ok(channel.transfer(|| {}))
            }
        }
        let origin = Arc::new(ImageServer(AtomicUsize::new(0)));
        let client = Cache::default().wrap(1, origin.clone());
        for _ in 0..2 {
            for i in 0..19 {
                let mut spec = request();
                spec.path = format!("/{i}.gif");
                client
                    .start(spec, Vec::new())
                    .unwrap()
                    .head()
                    .unwrap()
                    .unwrap();
            }
        }
        assert_eq!(origin.0.load(Ordering::Relaxed), 19);
    }

    #[test]
    fn bypasses_redirects_partial_transfers_and_expired_responses() {
        for (direct, partial, aged) in [
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let origin = Arc::new(Origin {
                sends: AtomicUsize::new(0),
                channel: Channel::default(),
            });
            let client = Cache::default().wrap(1, origin.clone());
            let mut first = client.start(request(), Vec::new()).unwrap();
            let mut head = response();
            if aged {
                head.headers.push(("Age".into(), "601".into()));
            }
            origin.channel.publish_response(head, direct);
            origin
                .channel
                .push(if partial { b"GI" } else { b"GIF!" })
                .unwrap();
            assert!(first.head().unwrap().is_some());
            if partial {
                assert_eq!(first.read(&mut [0; 4]).unwrap(), Some(2));
            }
            origin.channel.finish(Ok(()));
            drop(first);
            drop(client.start(request(), Vec::new()).unwrap());
            assert_eq!(origin.sends.load(Ordering::Relaxed), 2);
        }
    }

    #[test]
    fn honors_cache_flags_vary_and_private_session_boundaries() {
        for flag in [0x8000_0000, 0x0400_0000, 0x0000_0100] {
            let mut spec = request();
            spec.flags |= flag;
            assert!(Key::new(1, &spec, &[]).is_none());
        }
        let mut spec = request();
        spec.headers.push(("If-None-Match".into(), "tag".into()));
        assert!(Key::new(1, &spec, &[]).is_none());
        let secure = request();
        let mut plain = request();
        plain.secure = false;
        plain.flags &= !0x0080_0000;
        assert!(Key::new(1, &plain, &[]).is_some());
        assert!(Key::new(1, &plain, &[]) != Key::new(1, &secure, &[]));
        for (name, value) in [
            ("Vary", "Cookie"),
            ("Cache-Control", "no-store"),
            ("Cache-Control", "no-cache"),
            ("Set-Cookie", "session=changed"),
            ("Cache-Control", "extension=\"x,max-age=5\""),
        ] {
            let mut head = response();
            head.headers.push((name.into(), value.into()));
            assert!(cache_policy(&head).is_none(), "{name}: {value}");
        }
        assert_eq!(
            http_date("Thu, 01 Jan 1970 00:00:00 GMT"),
            Some(SystemTime::UNIX_EPOCH)
        );
        assert!(http_date("Thu, 30 Feb 2020 00:00:00 GMT").is_none());
    }
}
