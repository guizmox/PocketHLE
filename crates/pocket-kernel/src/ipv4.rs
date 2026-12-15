//! Process-owned IPv4 datagrams. Snapshots carry guest socket descriptors,
//! never host handles, DNS workers, or queued network traffic.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

const FIRST_HANDLE: u32 = 0xb740_0000;
const HANDLE_LIMIT: u32 = 0xb750_0000;
const MAX_SOCKETS: usize = 1024;
pub const MAX_DATAGRAM: usize = 65_507;
pub const MAX_HOST_ADDRESSES: usize = 16;
static DNS_WORKERS: AtomicUsize = AtomicUsize::new(0);

struct DnsWorker;

impl DnsWorker {
    fn reserve() -> Option<Self> {
        DNS_WORKERS
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < 64).then_some(count + 1)
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for DnsWorker {
    fn drop(&mut self) {
        DNS_WORKERS.fetch_sub(1, Ordering::Relaxed);
    }
}

pub fn is_handle(handle: u32) -> bool {
    (FIRST_HANDLE..HANDLE_LIMIT).contains(&handle)
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Descriptor {
    pub bound: Option<SocketAddrV4>,
    pub peer: Option<SocketAddrV4>,
    pub nonblocking: bool,
    pub broadcast: bool,
    pub send_timeout_ms: u32,
    pub recv_timeout_ms: u32,
}

#[derive(Default)]
pub struct Datagram {
    pub descriptor: Descriptor,
    socket: Option<UdpSocket>,
    receive_buffer: Vec<u8>,
}

impl Datagram {
    pub fn bind(&mut self, address: SocketAddrV4) -> io::Result<()> {
        let socket = UdpSocket::bind(address)?;
        socket.set_nonblocking(true)?;
        socket.set_broadcast(self.descriptor.broadcast)?;
        if let Some(peer) = self.descriptor.peer {
            socket.connect(peer)?;
        }
        let SocketAddr::V4(bound) = socket.local_addr()? else {
            unreachable!("an IPv4 socket returned an IPv6 local address");
        };
        self.descriptor.bound = Some(bound);
        self.socket = Some(socket);
        Ok(())
    }

    fn ensure_bound(&mut self) -> io::Result<()> {
        if self.socket.is_none() {
            self.bind(
                self.descriptor
                    .bound
                    .unwrap_or(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)),
            )?;
        }
        Ok(())
    }

    pub fn connect(&mut self, peer: SocketAddrV4) -> io::Result<()> {
        self.ensure_bound()?;
        self.socket.as_ref().unwrap().connect(peer)?;
        self.descriptor.peer = Some(peer);
        Ok(())
    }

    pub fn set_broadcast(&mut self, enabled: bool) -> io::Result<()> {
        if let Some(socket) = &self.socket {
            socket.set_broadcast(enabled)?;
        }
        self.descriptor.broadcast = enabled;
        Ok(())
    }

    /// Zero-time probe for guest select. A restored descriptor can be
    /// bound lazily. Polling must leave even a zero-length packet queued.
    pub fn readiness(&mut self) -> io::Result<(bool, bool, bool)> {
        self.ensure_bound()?;
        let socket = self.socket.as_ref().unwrap();
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let mut fd = libc::pollfd {
                fd: socket.as_raw_fd(),
                events: libc::POLLIN | libc::POLLOUT | libc::POLLPRI,
                revents: 0,
            };
            // SAFETY: fd is a single writable pollfd and socket stays borrowed.
            if unsafe { libc::poll(&mut fd, 1, 0) } < 0 {
                return Err(io::Error::last_os_error());
            }
            if fd.revents & libc::POLLNVAL != 0 {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            Ok((
                fd.revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) != 0,
                fd.revents & (libc::POLLOUT | libc::POLLERR) != 0,
                fd.revents & libc::POLLPRI != 0,
            ))
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawSocket;
            use windows_sys::Win32::Networking::WinSock::{
                select, WSAGetLastError, FD_SET, SOCKET_ERROR, TIMEVAL,
            };
            let mut read = FD_SET::default();
            read.fd_count = 1;
            read.fd_array[0] = socket.as_raw_socket() as usize;
            let mut write = read;
            let mut except = read;
            let timeout = TIMEVAL::default();
            // SAFETY: independent stack sets, each containing one live socket.
            if unsafe { select(0, &mut read, &mut write, &mut except, &timeout) } == SOCKET_ERROR {
                // SAFETY: WSAGetLastError takes no pointers.
                return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
            }
            Ok((
                read.fd_count != 0,
                write.fd_count != 0,
                except.fd_count != 0,
            ))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = socket;
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    pub fn send(&mut self, data: &[u8], target: Option<SocketAddrV4>) -> io::Result<usize> {
        self.ensure_bound()?;
        let socket = self.socket.as_ref().unwrap();
        match target {
            Some(target) => socket.send_to(data, target),
            None => socket.send(data),
        }
    }

    pub fn receive(&mut self, peek: bool) -> io::Result<(&[u8], SocketAddrV4)> {
        self.ensure_bound()?;
        self.receive_buffer.resize(MAX_DATAGRAM, 0);
        let socket = self.socket.as_ref().unwrap();
        let (size, address) = if peek {
            socket.peek_from(&mut self.receive_buffer)?
        } else {
            socket.recv_from(&mut self.receive_buffer)?
        };
        let SocketAddr::V4(address) = address else {
            unreachable!("an IPv4 socket received an IPv6 address");
        };
        Ok((&self.receive_buffer[..size], address))
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    next: u32,
    sockets: HashMap<u32, Descriptor>,
}

pub struct State {
    next: u32,
    pub sockets: HashMap<u32, Datagram>,
    dns: HashMap<usize, Receiver<Result<Vec<Ipv4Addr>, u32>>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            next: FIRST_HANDLE,
            sockets: HashMap::new(),
            dns: HashMap::new(),
        }
    }
}

impl State {
    pub fn open(&mut self) -> Result<u32, u32> {
        if self.next >= HANDLE_LIMIT || self.sockets.len() >= MAX_SOCKETS {
            return Err(10055);
        }
        let id = self.next;
        self.next += 1;
        self.sockets.insert(id, Datagram::default());
        Ok(id)
    }

    pub fn clear(&mut self) {
        self.sockets.clear();
        self.dns.clear();
    }

    pub fn retire_threads(&mut self, finished: impl Fn(usize) -> bool) {
        self.dns.retain(|&thread, _| !finished(thread));
    }

    pub fn resolve(&mut self, thread: usize, name: &str) -> Result<Option<Vec<Ipv4Addr>>, u32> {
        if let Some(receiver) = self.dns.get(&thread) {
            let result = match receiver.try_recv() {
                Ok(result) => result.map(Some),
                Err(TryRecvError::Empty) => return Ok(None),
                Err(TryRecvError::Disconnected) => Err(11002),
            };
            self.dns.remove(&thread);
            return result;
        }
        if self.dns.len() >= 16 {
            return Err(11002);
        }
        let worker = DnsWorker::reserve().ok_or(11002u32)?;
        let (sender, receiver) = mpsc::sync_channel(1);
        let name = name.to_owned();
        std::thread::Builder::new()
            .name("pockethle-dns".into())
            .spawn(move || {
                let _worker = worker;
                let result = (name.as_str(), 0)
                    .to_socket_addrs()
                    .map_err(|error| {
                        if matches!(
                            error.kind(),
                            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                        ) {
                            11002u32
                        } else {
                            match error.raw_os_error() {
                                Some(code @ 11001..=11004) => code as u32,
                                _ => 11001,
                            }
                        }
                    })
                    .and_then(|addresses| {
                        let mut ipv4 = Vec::new();
                        for address in addresses {
                            if let SocketAddr::V4(address) = address {
                                if !ipv4.contains(address.ip()) {
                                    ipv4.push(*address.ip());
                                }
                            }
                            if ipv4.len() == MAX_HOST_ADDRESSES {
                                break;
                            }
                        }
                        if ipv4.is_empty() {
                            Err(11004)
                        } else {
                            Ok(ipv4)
                        }
                    });
                let _ = sender.send(result);
            })
            .map_err(|_| 10055u32)?;
        self.dns.insert(thread, receiver);
        Ok(None)
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        if self.next == FIRST_HANDLE {
            return Snapshot::default();
        }
        Snapshot {
            next: self.next,
            sockets: self
                .sockets
                .iter()
                .map(|(&id, socket)| (id, socket.descriptor.clone()))
                .collect(),
        }
    }
}

impl Snapshot {
    pub(crate) fn into_state(self) -> Result<State, String> {
        if self.next == 0 && self.sockets.is_empty() {
            return Ok(State::default());
        }
        if !(FIRST_HANDLE..=HANDLE_LIMIT).contains(&self.next)
            || self.sockets.len() > MAX_SOCKETS
            || self.sockets.iter().any(|(&id, socket)| {
                !is_handle(id)
                    || id >= self.next
                    || socket.bound.is_some_and(|a| a.port() == 0)
                    || (socket.peer.is_some() && socket.bound.is_none())
            })
        {
            return Err("invalid IPv4 datagram checkpoint".into());
        }
        Ok(State {
            next: self.next,
            sockets: self
                .sockets
                .into_iter()
                .map(|(id, descriptor)| {
                    (
                        id,
                        Datagram {
                            descriptor,
                            ..Datagram::default()
                        },
                    )
                })
                .collect(),
            dns: HashMap::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipv4_datagram_snapshot_rebinds_the_port_without_replaying_messages() {
        let mut state = State::default();
        let id = state.open().unwrap();
        let socket = state.sockets.get_mut(&id).unwrap();
        socket
            .bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .unwrap();
        socket.set_broadcast(true).unwrap();
        socket.descriptor.nonblocking = true;
        let address = socket.descriptor.bound.unwrap();
        let saved = state.snapshot();
        drop(state);
        let mut restored = saved.into_state().unwrap();
        let socket = restored.sockets.get_mut(&id).unwrap();
        assert!(socket.socket.is_none());
        assert!(socket.descriptor.broadcast);
        assert!(socket.descriptor.nonblocking);
        assert_eq!(socket.descriptor.bound, Some(address));
        assert_eq!(
            socket.receive(true).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        assert_eq!(
            socket.socket.as_ref().unwrap().local_addr().unwrap(),
            SocketAddr::V4(address)
        );
        assert_eq!(restored.open().unwrap(), id + 1);
    }
}
