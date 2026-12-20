//! AF_INET streams on an isolated guest link. Never fall through to a host provider.
use super::{
    datagrams::{can_write_address, read_address, write_address},
    sockets::{access, done, error, wait, Outcome},
    CallCtx,
};
use pocket_cpu::Prot;
use pocket_kernel::local_stream::{State, WOULD_BLOCK};

pub(super) fn finish(ctx: &mut CallCtx<'_>, result: Result<u32, u32>) -> Outcome {
    match result {
        Ok(v) => done(ctx, v),
        Err(code) => error(ctx, code),
    }
}

// Resolve the handle before reading guest pointers. All operations run on the
// owning kernel thread and leave the socket table intact on invalid input.
macro_rules! socket {
    ($ctx:ident,$net:ident,$s:ident) => {
        let handle = $ctx.arg_u32(0)?;
        let Some($net) = $ctx.kernel.local_streams.as_mut() else {
            return error($ctx, 10038);
        };
        let Some($s) = $net.sockets.get_mut(&handle) else {
            return error($ctx, 10038);
        };
    };
}

pub(super) fn bind(ctx: &mut CallCtx<'_>) -> Outcome {
    endpoint(ctx, false)
}
pub(super) fn connect(ctx: &mut CallCtx<'_>) -> Outcome {
    endpoint(ctx, true)
}
fn endpoint(ctx: &mut CallCtx<'_>, connect: bool) -> Outcome {
    let ptr = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    let addr = match read_address(ctx, ptr, len) {
        Ok(a) => a,
        Err(e) => return error(ctx, e),
    };
    socket!(ctx, net, s);
    if connect {
        if !matches!(s.state, State::New | State::Bound) {
            return error(ctx, 10056);
        }
        if *addr.ip() != net.peer {
            return error(ctx, 10051);
        }
        match net.link.connect(s.local, addr) {
            Ok(stream) => s.state = State::Connected(stream),
            Err(e) => return error(ctx, e),
        }
    } else {
        if !matches!(s.state, State::New) {
            return error(ctx, 10022);
        }
        if !addr.ip().is_unspecified() && *addr.ip() != net.address {
            return error(ctx, 10049);
        }
        if addr.port() != 0 {
            s.local.set_port(addr.port());
        }
        s.state = State::Bound;
    }
    done(ctx, 0)
}
pub(super) fn listen(ctx: &mut CallCtx<'_>) -> Outcome {
    let backlog = ctx.arg_u32(1)?;
    socket!(ctx, net, s);
    if !matches!(s.state, State::Bound) {
        return error(ctx, 10022);
    }
    match net.link.listen(s.local, backlog as usize) {
        Ok(server) => s.state = State::Listening(server),
        Err(e) => return error(ctx, e),
    }
    done(ctx, 0)
}
pub(super) fn accept(ctx: &mut CallCtx<'_>) -> Outcome {
    let h = ctx.arg_u32(0)?;
    let ptr = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    if ptr != 0 && !can_write_address(ctx, ptr, len)? {
        return error(ctx, 10014);
    }
    socket!(ctx, net, s);
    let nonblocking = s.nonblocking;
    match net.accept(h) {
        Ok((id, addr)) => {
            if ptr != 0 {
                write_address(ctx, ptr, len, addr)?;
            }
            done(ctx, id)
        }
        Err(WOULD_BLOCK) => wait(ctx, nonblocking, 0),
        Err(e) => error(ctx, e),
    }
}
pub(super) fn transfer(ctx: &mut CallCtx<'_>, sending: bool) -> Outcome {
    let ptr = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    let flags = ctx.arg_u32(3)?;
    if len > i32::MAX as u32 {
        return error(ctx, 10022);
    }
    if flags != 0 && (sending || flags != 2) {
        return error(ctx, 10045);
    }
    let n = len.min(65536);
    if !access(ctx, ptr, n, if sending { Prot::READ } else { Prot::WRITE }) {
        return error(ctx, 10014);
    }
    socket!(ctx, net, s);
    let nonblocking = s.nonblocking;
    let timeout = s.timeout[sending as usize];
    let stream = match s.stream() {
        Ok(v) => v,
        Err(e) => return error(ctx, e),
    };
    let result = if sending {
        stream.write(&ctx.cpu.read_mem(ptr, n)?)
    } else {
        let mut bytes = vec![0; n as usize];
        let count = stream.read(&mut bytes, flags == 2);
        if let Ok(size) = count {
            if size != 0 {
                ctx.cpu.write_mem(ptr, &bytes[..size])?;
            }
        }
        count
    };
    match result {
        Ok(size) => done(ctx, size as u32),
        Err(WOULD_BLOCK) => wait(ctx, nonblocking, timeout),
        Err(e) => error(ctx, e),
    }
}
pub(super) fn close(ctx: &mut CallCtx<'_>) -> Outcome {
    let h = ctx.arg_u32(0)?;
    if ctx
        .kernel
        .local_streams
        .as_mut()
        .and_then(|n| n.sockets.remove(&h))
        .is_some()
    {
        done(ctx, 0)
    } else {
        error(ctx, 10038)
    }
}
pub(super) fn shutdown(ctx: &mut CallCtx<'_>) -> Outcome {
    let how = ctx.arg_u32(1)?;
    socket!(ctx, net, s);
    let result = s.stream().and_then(|st| st.shutdown(how)).map(|_| 0);
    finish(ctx, result)
}
pub(super) fn address(ctx: &mut CallCtx<'_>, peer: bool) -> Outcome {
    let ptr = ctx.arg_u32(1)?;
    let len = ctx.arg_u32(2)?;
    if !can_write_address(ctx, ptr, len)? {
        return error(ctx, 10014);
    }
    socket!(ctx, net, s);
    let addr = if peer {
        match s.stream() {
            Ok(st) => st.peer,
            Err(e) => return error(ctx, e),
        }
    } else {
        s.local
    };
    write_address(ctx, ptr, len, addr)?;
    done(ctx, 0)
}
pub(super) fn ioctl(ctx: &mut CallCtx<'_>) -> Outcome {
    let cmd = ctx.arg_u32(1)?;
    let ptr = ctx.arg_u32(2)?;
    if cmd != 0x8004667e {
        return error(ctx, 10045);
    }
    if !access(ctx, ptr, 4, Prot::READ) {
        return error(ctx, 10014);
    }
    socket!(ctx, net, s);
    s.nonblocking = ctx.cpu.read_u32_le(ptr)? != 0;
    done(ctx, 0)
}
pub(super) fn option(ctx: &mut CallCtx<'_>, set: bool) -> Outcome {
    let level = ctx.arg_u32(1)?;
    let name = ctx.arg_u32(2)?;
    let ptr = ctx.arg_u32(3)?;
    let len = ctx.arg_u32(4)?;
    if level == 6 && name == 1 && set && len == 4 && access(ctx, ptr, 4, Prot::READ) {
        socket!(ctx, net, _socket);
        // This transport never coalesces writes.
        return done(ctx, 0);
    }
    if level != 0xffff {
        return error(ctx, 10042);
    }
    let size = if set {
        len
    } else {
        if !access(ctx, len, 4, Prot::READ | Prot::WRITE) {
            return error(ctx, 10014);
        }
        ctx.cpu.read_u32_le(len)?
    };
    if size < 4 || !access(ctx, ptr, 4, if set { Prot::READ } else { Prot::WRITE }) {
        return error(ctx, 10014);
    }
    socket!(ctx, net, s);
    let value = match name {
        0x80 => {
            if set {
                s.linger = ctx.cpu.read_u32_le(ptr)?;
            }
            s.linger
        }
        0x1005 | 0x1006 => {
            let t = &mut s.timeout[(name == 0x1005) as usize];
            if set {
                *t = ctx.cpu.read_u32_le(ptr)?;
            }
            *t
        }
        0x1007 if !set => 0,
        0x1008 if !set => 1,
        0x1001 | 0x1002 if !set => 65536,
        _ => return error(ctx, 10042),
    };
    if !set {
        ctx.cpu.write_mem(ptr, &value.to_le_bytes())?;
        ctx.cpu.write_mem(len, &4u32.to_le_bytes())?;
    }
    done(ctx, 0)
}

fn ascii(ctx: &mut CallCtx<'_>, address: u32) -> Option<String> {
    let mut name = String::new();
    for offset in 0..256 {
        let p = address.checked_add(offset)?;
        if !access(ctx, p, 1, Prot::READ) {
            return None;
        }
        let byte = ctx.cpu.read_mem(p, 1).ok()?[0];
        if byte == 0 {
            return Some(name);
        }
        if !byte.is_ascii() {
            return None;
        }
        name.push(byte as char);
    }
    None
}

pub(super) fn getaddrinfo(ctx: &mut CallCtx<'_>) -> Outcome {
    let host = ctx.arg_u32(0)?;
    let service = ctx.arg_u32(1)?;
    let hints = ctx.arg_u32(2)?;
    let result = ctx.arg_u32(3)?;
    if !access(ctx, result, 4, Prot::WRITE) {
        return done(ctx, 10014);
    }
    ctx.cpu.write_mem(result, &[0; 4])?;
    if ctx.kernel.local_streams.is_none() {
        return done(ctx, 10047);
    }
    if hints != 0 {
        if !access(ctx, hints, 32, Prot::READ) {
            return done(ctx, 10014);
        }
        if !matches!(ctx.cpu.read_u32_le(hints + 4)?, 0 | 2) {
            return done(ctx, 10047);
        }
        if !matches!(ctx.cpu.read_u32_le(hints + 8)?, 0 | 1)
            || !matches!(ctx.cpu.read_u32_le(hints + 12)?, 0 | 6)
        {
            return done(ctx, 10044);
        }
    }
    let port = if service == 0 {
        0
    } else if let Some(port) = ascii(ctx, service).and_then(|n| n.parse::<u16>().ok()) {
        port
    } else {
        return done(ctx, 10109);
    };
    let Some(name) = ascii(ctx, host) else {
        return done(ctx, 11001);
    };
    let Some(network) = ctx.kernel.local_streams.as_ref() else {
        return done(ctx, 10047);
    };
    if network.addrinfo.len() >= 64 {
        return done(ctx, 10055);
    }
    let ip = if name.eq_ignore_ascii_case("ppp_peer") {
        network.peer
    } else if name.eq_ignore_ascii_case("PocketHLE") {
        network.address
    } else if let Ok(ip) = name.parse() {
        ip
    } else {
        return done(ctx, 11001);
    };
    let pocket_kernel::DispatchOutcome::ReturnedR0(base) = crate::coredll::do_alloc(ctx, 48)?
    else {
        return done(ctx, 10055);
    };
    if base == 0 {
        return done(ctx, 10055);
    }
    let mut buf = [0u8; 48];
    buf[4] = 2;
    buf[8] = 1;
    buf[12] = 6;
    buf[16] = 16;
    buf[24..28].copy_from_slice(&(base + 32).to_le_bytes());
    buf[32] = 2;
    buf[34..36].copy_from_slice(&port.to_be_bytes());
    buf[36..40].copy_from_slice(&ip.octets());
    if ctx
        .cpu
        .write_mem(base, &buf)
        .and_then(|()| ctx.cpu.write_mem(result, &base.to_le_bytes()))
        .is_err()
    {
        ctx.kernel.heap.free(base);
        return done(ctx, 10014);
    }
    if let Some(network) = ctx.kernel.local_streams.as_mut() {
        network.addrinfo.insert(base);
    }
    done(ctx, 0)
}

pub(super) fn freeaddrinfo(ctx: &mut CallCtx<'_>) -> Outcome {
    let ptr = ctx.arg_u32(0)?;
    if ctx
        .kernel
        .local_streams
        .as_mut()
        .is_some_and(|net| net.addrinfo.remove(&ptr))
    {
        ctx.kernel.heap.free(ptr);
    }
    done(ctx, 0)
}
