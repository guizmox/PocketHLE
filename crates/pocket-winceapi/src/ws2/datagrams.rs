//! ARM WinCE sockaddr_in and datagram I/O over nonblocking host UDP.
use super::{
    sockets::{access, done, wait, Outcome},
    CallCtx,
};
use pocket_cpu::Prot;
use pocket_kernel::ipv4::MAX_DATAGRAM;
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
};

const AF_INET: u16 = 2;
const SOCKADDR_LEN: u32 = 16;
const SOL_SOCKET: u32 = 0xffff;
const SO_BROADCAST: u32 = 0x20;
const SO_SNDTIMEO: u32 = 0x1005;
const SO_RCVTIMEO: u32 = 0x1006;

fn error(ctx: &mut CallCtx<'_>, code: u32) -> Outcome {
    crate::coredll::set_thread_error(ctx, code);
    super::sockets::error(ctx, code)
}

pub(super) fn open(ctx: &mut CallCtx<'_>, kind: u32, protocol: u32) -> Outcome {
    if kind != 2 {
        return error(ctx, 10044);
    }
    if !matches!(protocol, 0 | 17) {
        return error(ctx, 10043);
    }
    match ctx.kernel.ipv4.open() {
        Ok(id) => done(ctx, id),
        Err(code) => error(ctx, code),
    }
}

pub(super) fn read_address(ctx: &mut CallCtx<'_>, ptr: u32, len: u32) -> Result<SocketAddrV4, u32> {
    if (len as i32) < SOCKADDR_LEN as i32 || !access(ctx, ptr, SOCKADDR_LEN, Prot::READ) {
        return Err(10014);
    }
    let bytes = ctx.cpu.read_mem(ptr, SOCKADDR_LEN).map_err(|_| 10014u32)?;
    if u16::from_le_bytes([bytes[0], bytes[1]]) != AF_INET {
        return Err(10047);
    }
    Ok(SocketAddrV4::new(
        Ipv4Addr::new(bytes[4], bytes[5], bytes[6], bytes[7]),
        u16::from_be_bytes([bytes[2], bytes[3]]),
    ))
}

pub(super) fn can_write_address(
    ctx: &mut CallCtx<'_>,
    ptr: u32,
    len: u32,
) -> Result<bool, pocket_kernel::KernelError> {
    Ok(access(ctx, len, 4, Prot::READ | Prot::WRITE)
        && (ctx.cpu.read_u32_le(len)? as i32) >= SOCKADDR_LEN as i32
        && access(ctx, ptr, SOCKADDR_LEN, Prot::WRITE))
}

pub(super) fn write_address(
    ctx: &mut CallCtx<'_>,
    ptr: u32,
    len: u32,
    address: SocketAddrV4,
) -> Result<(), pocket_kernel::KernelError> {
    let mut bytes = [0; SOCKADDR_LEN as usize];
    bytes[..2].copy_from_slice(&AF_INET.to_le_bytes());
    bytes[2..4].copy_from_slice(&address.port().to_be_bytes());
    bytes[4..8].copy_from_slice(&address.ip().octets());
    ctx.cpu.write_mem(ptr, &bytes)?;
    ctx.cpu.write_mem(len, &SOCKADDR_LEN.to_le_bytes())?;
    Ok(())
}

pub(super) fn io_error(error: &io::Error) -> u32 {
    if let Some(code @ 10000..=11999) = error.raw_os_error() {
        return code as u32;
    }
    match error.kind() {
        io::ErrorKind::WouldBlock => 10035,
        io::ErrorKind::PermissionDenied => 10013,
        io::ErrorKind::AddrInUse => 10048,
        io::ErrorKind::AddrNotAvailable => 10049,
        io::ErrorKind::ConnectionReset => 10054,
        io::ErrorKind::ConnectionRefused => 10061,
        io::ErrorKind::NotConnected => 10057,
        io::ErrorKind::NetworkUnreachable => 10051,
        io::ErrorKind::HostUnreachable => 10065,
        io::ErrorKind::TimedOut => 10060,
        io::ErrorKind::Interrupted => 10004,
        io::ErrorKind::InvalidInput => 10022,
        _ => 10050,
    }
}

fn finish(ctx: &mut CallCtx<'_>, result: io::Result<()>) -> Outcome {
    match result {
        Ok(()) => done(ctx, 0),
        Err(cause) => error(ctx, io_error(&cause)),
    }
}

pub(super) fn bind_or_connect(ctx: &mut CallCtx<'_>, id: u32, connecting: bool) -> Outcome {
    let ptr = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    let address = match read_address(ctx, ptr, len) {
        Ok(address) => address,
        Err(code) => return error(ctx, code),
    };
    let Some(socket) = ctx.kernel.ipv4.sockets.get_mut(&id) else {
        return error(ctx, 10038);
    };
    let result = if connecting {
        socket.connect(address)
    } else if socket.descriptor.bound.is_none() {
        socket.bind(address)
    } else {
        return error(ctx, 10022);
    };
    finish(ctx, result)
}

pub(super) fn address(ctx: &mut CallCtx<'_>, id: u32, peer: bool) -> Outcome {
    let Some(socket) = ctx.kernel.ipv4.sockets.get(&id) else {
        return error(ctx, 10038);
    };
    let address = if peer {
        socket.descriptor.peer
    } else {
        socket.descriptor.bound
    };
    let Some(address) = address else {
        return error(ctx, if peer { 10057 } else { 10022 });
    };
    let ptr = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    if !can_write_address(ctx, ptr, len)? {
        return error(ctx, 10014);
    }
    write_address(ctx, ptr, len, address)?;
    done(ctx, 0)
}

pub(super) fn ioctl(ctx: &mut CallCtx<'_>, id: u32) -> Outcome {
    let cmd = ctx.arg_u32(1)?;
    let ptr = ctx.arg_u32(2)?;
    if !ctx.kernel.ipv4.sockets.contains_key(&id) {
        return error(ctx, 10038);
    }
    match cmd {
        0x8004_667e => {
            if !access(ctx, ptr, 4, Prot::READ) {
                return error(ctx, 10014);
            }
            let enabled = ctx.cpu.read_u32_le(ptr)? != 0;
            ctx.kernel
                .ipv4
                .sockets
                .get_mut(&id)
                .unwrap()
                .descriptor
                .nonblocking = enabled;
        }
        0x4004_667f => {
            if !access(ctx, ptr, 4, Prot::WRITE) {
                return error(ctx, 10014);
            }
            let socket = ctx.kernel.ipv4.sockets.get_mut(&id).unwrap();
            if socket.descriptor.bound.is_none() {
                return error(ctx, 10022);
            }
            let size = match socket.receive(true) {
                Ok((bytes, _)) => bytes.len() as u32,
                Err(cause) if cause.kind() == io::ErrorKind::WouldBlock => 0,
                Err(cause) => return error(ctx, io_error(&cause)),
            };
            ctx.cpu.write_mem(ptr, &size.to_le_bytes())?;
        }
        _ => return error(ctx, 10022),
    }
    done(ctx, 0)
}

pub(super) fn option(ctx: &mut CallCtx<'_>, id: u32, set: bool) -> Outcome {
    let level = ctx.arg_u32(1)?;
    let name = ctx.arg_u32(2)?;
    let ptr = ctx.arg_u32(3)?;
    let len = ctx.arg_u32(4)?;
    if !ctx.kernel.ipv4.sockets.contains_key(&id) {
        return error(ctx, 10038);
    }
    if level != SOL_SOCKET || !matches!(name, SO_BROADCAST | SO_SNDTIMEO | SO_RCVTIMEO) {
        return error(ctx, 10042);
    }
    if set {
        if (len as i32) < 4 || !access(ctx, ptr, 4, Prot::READ) {
            return error(ctx, 10014);
        }
        let value = ctx.cpu.read_u32_le(ptr)?;
        let socket = ctx.kernel.ipv4.sockets.get_mut(&id).unwrap();
        match name {
            SO_BROADCAST => {
                let result = socket.set_broadcast(value != 0);
                return finish(ctx, result);
            }
            SO_SNDTIMEO => socket.descriptor.send_timeout_ms = value,
            _ => socket.descriptor.recv_timeout_ms = value,
        }
    } else {
        if !access(ctx, len, 4, Prot::READ | Prot::WRITE)
            || (ctx.cpu.read_u32_le(len)? as i32) < 4
            || !access(ctx, ptr, 4, Prot::WRITE)
        {
            return error(ctx, 10014);
        }
        let descriptor = &ctx.kernel.ipv4.sockets[&id].descriptor;
        let value = match name {
            SO_BROADCAST => u32::from(descriptor.broadcast),
            SO_SNDTIMEO => descriptor.send_timeout_ms,
            _ => descriptor.recv_timeout_ms,
        };
        ctx.cpu.write_mem(ptr, &value.to_le_bytes())?;
        ctx.cpu.write_mem(len, &4u32.to_le_bytes())?;
    }
    done(ctx, 0)
}

pub(super) fn send(ctx: &mut CallCtx<'_>, id: u32, addressed: bool) -> Outcome {
    if !ctx.kernel.ipv4.sockets.contains_key(&id) {
        return error(ctx, 10038);
    }
    let ptr = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    if (len as i32) < 0 || ctx.arg_u32(3)? != 0 {
        return error(ctx, 10022);
    }
    if len as usize > MAX_DATAGRAM {
        return error(ctx, 10040);
    }
    if !access(ctx, ptr, len, Prot::READ) {
        return error(ctx, 10014);
    }
    let target = if addressed && ctx.arg_u32(4)? != 0 {
        let address = ctx.arg_u32(4)?;
        let address_len = ctx.arg_u32(5)?;
        match read_address(ctx, address, address_len) {
            Ok(address) => Some(address),
            Err(code) => return error(ctx, code),
        }
    } else {
        None
    };
    let data = if len == 0 {
        Vec::new()
    } else {
        ctx.cpu.read_mem(ptr, len)?
    };
    let socket = ctx.kernel.ipv4.sockets.get_mut(&id).unwrap();
    if target.is_none() && socket.descriptor.peer.is_none() {
        return error(ctx, if addressed { 10039 } else { 10057 });
    }
    let nonblocking = socket.descriptor.nonblocking;
    let timeout = socket.descriptor.send_timeout_ms;
    match socket.send(&data, target) {
        Ok(n) => done(ctx, n as u32),
        Err(cause) if cause.kind() == io::ErrorKind::WouldBlock && !nonblocking => {
            wait(ctx, false, timeout)
        }
        Err(cause) => error(ctx, io_error(&cause)),
    }
}

pub(super) fn receive(ctx: &mut CallCtx<'_>, id: u32, addressed: bool) -> Outcome {
    if !ctx.kernel.ipv4.sockets.contains_key(&id) {
        return error(ctx, 10038);
    }
    let ptr = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    let flags = ctx.arg_u32(3)?;
    if (len as i32) < 0 || !matches!(flags, 0 | 2) {
        return error(ctx, 10022);
    }
    if !access(ctx, ptr, len.min(MAX_DATAGRAM as u32), Prot::WRITE) {
        return error(ctx, 10014);
    }
    let source = if addressed && ctx.arg_u32(4)? != 0 {
        let address = ctx.arg_u32(4)?;
        let address_len = ctx.arg_u32(5)?;
        if !can_write_address(ctx, address, address_len)? {
            return error(ctx, 10014);
        }
        Some((address, address_len))
    } else {
        None
    };
    let socket = ctx.kernel.ipv4.sockets.get_mut(&id).unwrap();
    if socket.descriptor.bound.is_none() {
        return error(ctx, 10022);
    }
    let nonblocking = socket.descriptor.nonblocking;
    let timeout = socket.descriptor.recv_timeout_ms;
    match socket.receive(flags == 2) {
        Ok((bytes, address)) => {
            let size = bytes.len().min(len as usize);
            let truncated = size < bytes.len();
            if size != 0 {
                ctx.cpu.write_mem(ptr, &bytes[..size])?;
            }
            if let Some((ptr, len)) = source {
                write_address(ctx, ptr, len, address)?;
            }
            if truncated {
                error(ctx, 10040)
            } else {
                done(ctx, size as u32)
            }
        }
        Err(cause) if cause.kind() == io::ErrorKind::WouldBlock && !nonblocking => {
            wait(ctx, false, timeout)
        }
        Err(cause) => error(ctx, io_error(&cause)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bluetooth::tests::{call, setup};
    use pocket_cpu::Cpu;
    use pocket_kernel::DispatchOutcome;
    use std::{net::UdpSocket, time::Duration};

    #[test]
    fn winsock_select_preserves_even_empty_udp_packets() {
        let (mut cpu, mut k, mut d) = setup();
        macro_rules! invoke {
            ($name:literal,$args:expr) => {{
                let DispatchOutcome::ReturnedR0(value) =
                    call(&mut cpu, &mut k, &mut d, "winsock.dll", $name, &$args)
                else {
                    panic!("unexpected wait")
                };
                value
            }};
        }
        assert_eq!(invoke!("WSAStartup", [0x101, 0x3000]), 0);
        let id = invoke!("socket", [2, 2, 0]);
        let address = [2, 0, 0, 0, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
        cpu.write_mem(0x1000, &address).unwrap();
        assert_eq!(invoke!("bind", [id, 0x1000, 16]), 0);
        let local = k.ipv4.sockets[&id].descriptor.bound.unwrap();
        let peer = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let set = [1u32.to_le_bytes(), id.to_le_bytes()].concat();
        cpu.write_mem(0x1100, &set).unwrap();
        cpu.write_mem(0x1200, &set).unwrap();
        cpu.write_mem(0x1300, &[0; 8]).unwrap();
        assert_eq!(invoke!("select", [0, 0x1100, 0x1200, 0, 0x1300]), 1);
        assert_eq!(invoke!("__WSAFDIsSet", [id, 0x1100]), 0);
        assert_eq!(invoke!("__WSAFDIsSet", [id, 0x1200]), 1);
        for packet in [&b"ping"[..], &[]] {
            peer.send_to(packet, local).unwrap();
            let mut ready = 0;
            for _ in 0..100 {
                cpu.write_mem(0x1100, &set).unwrap();
                ready = invoke!("select", [0, 0x1100, 0, 0, 0x1300]);
                if ready != 0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(ready, 1);
            assert_eq!(invoke!("__WSAFDIsSet", [id, 0x1100]), 1);
            assert_eq!(
                invoke!("recvfrom", [id, 0x2000, 16, 0, 0, 0]),
                packet.len() as u32
            );
            assert_eq!(cpu.read_mem(0x2000, packet.len() as u32).unwrap(), packet);
        }
        assert_eq!(invoke!("closesocket", [id]), 0);
        assert_eq!(invoke!("select", [0, 0x1100, 0, 0, 0x1300]), u32::MAX);
        assert_eq!(invoke!("WSACleanup", []), 0);
    }

    #[test]
    fn ws2_ipv4_datagrams_round_trip_with_ce_sockaddr_and_close_on_cleanup() {
        let master = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        master
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (mut cpu, mut kernel, mut dispatcher) = setup();
        macro_rules! invoke {
            ($name:literal, $args:expr) => {{
                let DispatchOutcome::ReturnedR0(value) = call(
                    &mut cpu,
                    &mut kernel,
                    &mut dispatcher,
                    "ws2.dll",
                    $name,
                    $args,
                ) else {
                    panic!("unexpected wait in {}", $name)
                };
                value
            }};
        }
        assert_eq!(invoke!("WSAStartup", &[0x101, 0x3000]), 0);
        let id = invoke!("socket", &[2, 2, 17]);
        assert!(pocket_kernel::ipv4::is_handle(id));
        let mut address = [2, 0, 0, 0, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0];
        cpu.write_mem(0x1000, &address).unwrap();
        assert_eq!(invoke!("bind", &[id, 0x1000, 16]), 0);
        cpu.write_mem(0x1100, &1u32.to_le_bytes()).unwrap();
        assert_eq!(invoke!("ioctlsocket", &[id, 0x8004_667e, 0x1100]), 0);
        address[2..4].copy_from_slice(&master.local_addr().unwrap().port().to_be_bytes());
        cpu.write_mem(0x1000, &address).unwrap();
        cpu.write_mem(0x2000, b"query").unwrap();
        assert_eq!(invoke!("sendto", &[id, 0x2000, 5, 0, 0x1000, 16]), 5);
        let mut data = [0; 16];
        let (size, peer) = master.recv_from(&mut data).unwrap();
        assert_eq!(&data[..size], b"query");
        master.send_to(b"reply", peer).unwrap();

        cpu.write_mem(0x1100, &16u32.to_le_bytes()).unwrap();
        let mut read = u32::MAX;
        for _ in 0..100 {
            read = invoke!("recvfrom", &[id, 0x2000, 16, 0, 0x1200, 0x1100]);
            if read != u32::MAX {
                break;
            }
            assert_eq!(invoke!("WSAGetLastError", &[]), 10035);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(read, 5);
        assert_eq!(cpu.read_mem(0x2000, 5).unwrap(), b"reply");
        assert_eq!(cpu.read_mem(0x1200, 16).unwrap(), address);
        assert_eq!(invoke!("WSACleanup", &[]), 0);
        assert!(kernel.ipv4.sockets.is_empty());
    }
}
