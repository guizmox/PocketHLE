//! Nonblocking byte streams between two endpoints of one emulated device.
//! No host sockets, threads, resolver or global address space.
use std::{
    collections::{HashMap, VecDeque},
    net::{Ipv4Addr, SocketAddrV4},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
};

/// Non-owning reference to a running local dock. A guest hang-up signals
/// the same cancellation flag as the partner, without retaining its worker.
#[derive(Clone, Debug, Default)]
pub struct DockLink(Arc<Mutex<Weak<AtomicBool>>>);

impl DockLink {
    pub fn attach(&self, stop: &Arc<AtomicBool>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(stop);
    }

    fn worker(&self) -> Option<Arc<AtomicBool>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).upgrade()
    }

    pub fn connected(&self) -> bool {
        self.worker()
            .is_some_and(|stop| !stop.load(Ordering::Acquire))
    }

    pub fn hang_up(&self) -> bool {
        self.worker()
            .is_some_and(|stop| !stop.swap(true, Ordering::AcqRel))
    }
}

pub const WOULD_BLOCK: u32 = 10035;
const CAPACITY: usize = 64 * 1024;
const MAX_HANDLES: usize = 32;
const FIRST: u32 = 0xb750_0000;
type Result<T> = std::result::Result<T, u32>;

#[derive(Default)]
struct Queue {
    bytes: VecDeque<u8>,
    eof: bool,
    closed: bool,
}

pub struct Stream {
    incoming: Arc<Mutex<Queue>>,
    outgoing: Arc<Mutex<Queue>>,
    pub peer: SocketAddrV4,
}

impl Stream {
    pub fn read(&self, out: &mut [u8], peek: bool) -> Result<usize> {
        let mut q = self.incoming.lock().map_err(|_| 10053u32)?;
        if q.closed {
            return Err(10058);
        }
        if q.bytes.is_empty() && !q.eof && !out.is_empty() {
            return Err(WOULD_BLOCK);
        }
        let count = out.len().min(q.bytes.len());
        let (a, b) = q.bytes.as_slices();
        let split = count.min(a.len());
        out[..split].copy_from_slice(&a[..split]);
        out[split..count].copy_from_slice(&b[..count - split]);
        if !peek {
            q.bytes.drain(..count);
        }
        Ok(count)
    }

    pub fn write(&self, data: &[u8]) -> Result<usize> {
        let mut q = self.outgoing.lock().map_err(|_| 10053u32)?;
        if q.eof {
            return Err(10058);
        }
        if q.closed {
            return Err(10054);
        }
        let count = data.len().min(CAPACITY - q.bytes.len());
        if count == 0 && !data.is_empty() {
            return Err(WOULD_BLOCK);
        }
        q.bytes.extend(&data[..count]);
        Ok(count)
    }

    pub fn shutdown(&self, how: u32) -> Result<()> {
        if how > 2 {
            return Err(10022);
        }
        if how != 1 {
            self.incoming.lock().map_err(|_| 10053u32)?.closed = true;
        }
        if how != 0 {
            self.outgoing.lock().map_err(|_| 10053u32)?.eof = true;
        }
        Ok(())
    }

    fn readiness(&self) -> Result<(bool, bool, bool)> {
        let read = {
            let q = self.incoming.lock().map_err(|_| 10053u32)?;
            q.eof || !q.bytes.is_empty()
        };
        let q = self.outgoing.lock().map_err(|_| 10053u32)?;
        Ok((read, !q.eof && !q.closed && q.bytes.len() < CAPACITY, false))
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.shutdown(2);
    }
}

#[derive(Default)]
struct Listener {
    backlog: usize,
    pending: VecDeque<Stream>,
}

#[derive(Clone, Default)]
pub struct Link(Arc<Mutex<HashMap<SocketAddrV4, Weak<Mutex<Listener>>>>>);

impl Link {
    pub fn connect(&self, from: SocketAddrV4, to: SocketAddrV4) -> Result<Stream> {
        let endpoint = self
            .0
            .lock()
            .map_err(|_| 10053u32)?
            .get(&to)
            .and_then(Weak::upgrade)
            .ok_or(10061u32)?;
        let mut listener = endpoint.lock().map_err(|_| 10053u32)?;
        if listener.pending.len() >= listener.backlog {
            return Err(10061);
        }
        let a = Arc::new(Mutex::new(Queue::default()));
        let b = Arc::new(Mutex::new(Queue::default()));
        listener.pending.push_back(Stream {
            incoming: a.clone(),
            outgoing: b.clone(),
            peer: from,
        });
        Ok(Stream {
            incoming: b,
            outgoing: a,
            peer: to,
        })
    }
    pub fn listen(&self, address: SocketAddrV4, backlog: usize) -> Result<Server> {
        let mut map = self.0.lock().map_err(|_| 10053u32)?;
        map.retain(|_, v| v.strong_count() > 0);
        if map.contains_key(&address) {
            return Err(10048);
        }
        if map.len() >= MAX_HANDLES {
            return Err(10055);
        }
        let listener = Arc::new(Mutex::new(Listener {
            backlog: backlog.clamp(1, 8),
            ..Default::default()
        }));
        map.insert(address, Arc::downgrade(&listener));
        Ok(Server(listener))
    }
}

pub struct Server(Arc<Mutex<Listener>>);
impl Server {
    pub fn accept(&self) -> Result<Stream> {
        self.0
            .lock()
            .map_err(|_| 10053u32)?
            .pending
            .pop_front()
            .ok_or(WOULD_BLOCK)
    }
}

pub enum State {
    New,
    Bound,
    Listening(Server),
    Connected(Stream),
}
pub struct Socket {
    pub state: State,
    pub local: SocketAddrV4,
    pub nonblocking: bool,
    pub timeout: [u32; 2],
    pub linger: u32,
}
impl Socket {
    pub fn stream(&self) -> Result<&Stream> {
        if let State::Connected(s) = &self.state {
            Ok(s)
        } else {
            Err(10057)
        }
    }
    pub fn readiness(&self) -> Result<(bool, bool, bool)> {
        match &self.state {
            State::Connected(s) => s.readiness(),
            State::Listening(s) => Ok((
                !s.0.lock().map_err(|_| 10053u32)?.pending.is_empty(),
                false,
                false,
            )),
            _ => Ok((false, false, false)),
        }
    }
}

/// Installed only on processes participating in an isolated link.
pub struct Network {
    pub link: Link,
    pub address: Ipv4Addr,
    pub peer: Ipv4Addr,
    pub sockets: HashMap<u32, Socket>,
    pub addrinfo: std::collections::HashSet<u32>,
    next: u32,
}
impl Network {
    pub fn new(link: Link, address: Ipv4Addr, peer: Ipv4Addr) -> Self {
        Self {
            link,
            address,
            peer,
            addrinfo: Default::default(),
            sockets: HashMap::new(),
            next: FIRST,
        }
    }
    pub fn open(&mut self) -> Result<u32> {
        if self.sockets.len() >= MAX_HANDLES || self.next >= FIRST + 0x100000 {
            return Err(10055);
        }
        let h = self.next;
        self.next += 1;
        let port = (49152..=65535)
            .find(|p| self.sockets.values().all(|s| s.local.port() != *p))
            .ok_or(10055u32)?;
        self.sockets.insert(
            h,
            Socket {
                state: State::New,
                local: SocketAddrV4::new(self.address, port),
                nonblocking: false,
                timeout: [0; 2],
                linger: 0,
            },
        );
        Ok(h)
    }
    pub fn accept(&mut self, h: u32) -> Result<(u32, SocketAddrV4)> {
        if self.sockets.len() >= MAX_HANDLES {
            return Err(10055);
        }
        let s = self.sockets.get(&h).ok_or(10038u32)?;
        let State::Listening(server) = &s.state else {
            return Err(10022);
        };
        let stream = server.accept()?;
        let peer = stream.peer;
        let socket = Socket {
            state: State::Connected(stream),
            local: s.local,
            nonblocking: s.nonblocking,
            timeout: s.timeout,
            linger: s.linger,
        };
        let id = self.open()?;
        self.sockets.insert(id, socket);
        Ok((id, peer))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn streams_are_private_and_apply_backpressure() {
        let link = Link::default();
        let host = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 1);
        let guest = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 2);
        let server = link.listen(guest, 1).unwrap();
        assert!(Link::default().connect(host, guest).is_err());
        let client = link.connect(host, guest).unwrap();
        assert!(link.connect(host, guest).is_err());
        let peer = server.accept().unwrap();
        assert_eq!(peer.read(&mut [0], false), Err(WOULD_BLOCK));
        assert_eq!(client.write(&vec![1; CAPACITY + 1]), Ok(CAPACITY));
        assert_eq!(client.write(&[2]), Err(WOULD_BLOCK));
        let mut buf = [0; 2];
        assert_eq!(peer.read(&mut buf, true), Ok(2));
        assert_eq!(client.write(&[2]), Err(WOULD_BLOCK));
        assert_eq!(peer.read(&mut buf, false), Ok(2));
        assert_eq!(buf, [1, 1]);
        assert_eq!(client.write(&[2]), Ok(1));
        drop(peer);
        assert!(client.write(&[3]).is_err());
        assert_eq!(client.read(&mut buf, false), Ok(0));
        drop(server);
        assert!(link.connect(host, guest).is_err());
    }
}
