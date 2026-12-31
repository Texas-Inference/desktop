//! Loopback listeners for the model proxy and the egress proxy (spec 6.4,
//! 6.5). `bind_loopback` is the only listener constructor in the core.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use socket2::{Domain, Protocol, Socket, Type};

/// Binds `127.0.0.1:0` (a random port). Any other address is a startup error.
/// On Windows the socket sets `SO_EXCLUSIVEADDRUSE` before bind, so another
/// process cannot bind the same port and take the connections.
pub fn bind_loopback(ip: IpAddr) -> io::Result<tokio::net::TcpListener> {
    let ip = if ti_break!("model-proxy-bind-any") {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        if ip != IpAddr::V4(Ipv4Addr::LOCALHOST) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("refusing to bind {ip}: the core listens on 127.0.0.1 only"),
            ));
        }
        ip
    };
    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
    #[cfg(windows)]
    set_exclusive_address_use(&socket)?;
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddr::new(ip, 0).into())?;
    socket.listen(128)?;
    tokio::net::TcpListener::from_std(socket.into())
}

#[cfg(windows)]
fn set_exclusive_address_use(socket: &Socket) -> io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{SO_EXCLUSIVEADDRUSE, SOL_SOCKET, setsockopt};
    let on: i32 = 1;
    // SAFETY: a valid socket handle and a 4-byte option value.
    let rc = unsafe {
        setsockopt(
            socket.as_raw_socket() as usize,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            (&on as *const i32).cast(),
            std::mem::size_of::<i32>() as i32,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Reads `SO_EXCLUSIVEADDRUSE` back from a listener (UT-06, Windows only).
#[cfg(windows)]
pub fn exclusive_address_use(listener: &tokio::net::TcpListener) -> io::Result<bool> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{SO_EXCLUSIVEADDRUSE, SOL_SOCKET, getsockopt};
    let mut value: i32 = 0;
    let mut len = std::mem::size_of::<i32>() as i32;
    // SAFETY: a valid socket handle and a 4-byte output buffer.
    let rc = unsafe {
        getsockopt(
            listener.as_raw_socket() as usize,
            SOL_SOCKET,
            SO_EXCLUSIVEADDRUSE,
            (&mut value as *mut i32).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(value != 0)
}

/// The address every core listener binds.
pub const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn binds_a_random_loopback_port() {
        let listener = bind_loopback(LOOPBACK).unwrap();
        let addr = listener.local_addr().unwrap();
        assert_eq!(addr.ip(), LOOPBACK);
        assert_ne!(addr.port(), 0);
    }
}
