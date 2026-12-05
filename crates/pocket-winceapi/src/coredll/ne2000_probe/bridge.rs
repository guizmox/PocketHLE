use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4, UdpSocket},
};

pub(super) struct Link(UdpSocket);

impl Link {
    pub(super) fn connect(peer: &str) -> io::Result<Self> {
        let address: SocketAddrV4 = peer
            .parse()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
        if !address.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a loopback endpoint",
            ));
        }
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
        socket.connect(address)?;
        socket.set_nonblocking(true)?;
        Ok(Self(socket))
    }

    pub(super) fn send(&self, frame: &[u8]) -> io::Result<()> {
        let bytes = self.0.send(frame)?;
        if bytes != frame.len() {
            return Err(io::Error::from(io::ErrorKind::WriteZero));
        }
        Ok(())
    }

    pub(super) fn receive(&self, frame: &mut [u8]) -> io::Result<Option<usize>> {
        match self.0.recv(frame) {
            Ok(len) => Ok(Some(len)),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }
}
