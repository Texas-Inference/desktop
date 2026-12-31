//! Which process holds a loopback connection (spec 6.4 peer check, used by
//! both proxies). The proxy knows the connection's two endpoints and asks
//! whether the recorded `ti-agent` pid holds it.
//!
//! - Linux (CI): `/proc/net/tcp` and `tcp6` give the socket inode, then
//!   `/proc/<pid>/fd` is searched for `socket:[<inode>]`.
//! - macOS: `proc_pidinfo(PROC_PIDLISTFDS)` and
//!   `proc_pidfdinfo(PROC_PIDFDSOCKETINFO)` on the `ti-agent` pid, matching
//!   the local and remote addresses and ports.
//! - Windows: `GetExtendedTcpTable` with `TCP_TABLE_OWNER_PID_CONNECTIONS`
//!   gives the owning pid of the connection.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// The recorded `ti-agent` pid, shared by the model proxy and the egress
/// proxy. Zero means no agent is running.
#[derive(Debug, Clone, Default)]
pub struct AgentPid(Arc<AtomicU32>);

impl AgentPid {
    pub fn set(&self, pid: u32) {
        self.0.store(pid, Ordering::SeqCst);
    }
    pub fn clear(&self) {
        self.0.store(0, Ordering::SeqCst);
    }
    pub fn get(&self) -> Option<u32> {
        match self.0.load(Ordering::SeqCst) {
            0 => None,
            pid => Some(pid),
        }
    }
}

pub trait PeerLookup: Send + Sync + 'static {
    /// Whether process `pid` holds the TCP connection whose client end is
    /// `client` and whose server end (a core listener) is `server`.
    /// `Err` means the lookup itself failed, and callers fail closed.
    fn held_by(&self, pid: u32, client: SocketAddr, server: SocketAddr) -> io::Result<bool>;
}

/// The OS lookup for the running platform.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemPeerLookup;

impl PeerLookup for SystemPeerLookup {
    fn held_by(&self, pid: u32, client: SocketAddr, server: SocketAddr) -> io::Result<bool> {
        if pid == 0 {
            return Ok(false);
        }
        os::held_by(pid, client, server)
    }
}

fn unmapped(addr: SocketAddr) -> SocketAddr {
    match addr {
        SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(v4.into(), v6.port()),
            None => addr,
        },
        v4 => v4,
    }
}

/// A failed process query means "holds nothing" only when the process does
/// not exist (`ESRCH`). Anything else is a lookup failure, so callers fail
/// closed.
#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn held_nothing_only_if_gone(err: io::Error) -> io::Result<bool> {
    if err.raw_os_error() == Some(libc::ESRCH) {
        Ok(false)
    } else {
        Err(err)
    }
}

#[cfg(target_os = "linux")]
mod os {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    pub(super) fn held_by(pid: u32, client: SocketAddr, server: SocketAddr) -> io::Result<bool> {
        let inode = find_inode(client, server)?;
        let target = format!("socket:[{inode}]");
        let entries = match std::fs::read_dir(format!("/proc/{pid}/fd")) {
            Ok(entries) => entries,
            // The process is gone, so it holds nothing.
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(err),
        };
        for entry in entries.flatten() {
            if let Ok(link) = std::fs::read_link(entry.path())
                && link.as_os_str() == target.as_str()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn find_inode(client: SocketAddr, server: SocketAddr) -> io::Result<u64> {
        let (client, server) = (unmapped(client), unmapped(server));
        for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
            let text = match std::fs::read_to_string(table) {
                Ok(text) => text,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err),
            };
            if let Some(inode) = find_in_table(&text, client, server) {
                return Ok(inode);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "connection not found in /proc/net/tcp",
        ))
    }

    pub(super) fn find_in_table(text: &str, client: SocketAddr, server: SocketAddr) -> Option<u64> {
        for line in text.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 10 {
                continue;
            }
            let (Some(local), Some(remote)) =
                (parse_endpoint(fields[1]), parse_endpoint(fields[2]))
            else {
                continue;
            };
            if unmapped(local) == client && unmapped(remote) == server {
                let inode: u64 = fields[9].parse().ok()?;
                // Inode 0 is a socket in TIME_WAIT that no process holds.
                return (inode != 0).then_some(inode);
            }
        }
        None
    }

    /// `0100007F:1F90` (IPv4) or 32 hex digits (IPv6), each 32-bit word in
    /// host byte order, then the port in hex.
    pub(super) fn parse_endpoint(text: &str) -> Option<SocketAddr> {
        let (addr, port) = text.split_once(':')?;
        let port = u16::from_str_radix(port, 16).ok()?;
        let word = |hex: &str| u32::from_str_radix(hex, 16).ok().map(u32::to_ne_bytes);
        let ip = match addr.len() {
            8 => IpAddr::V4(Ipv4Addr::from(word(addr)?)),
            32 => {
                let mut bytes = [0u8; 16];
                for i in 0..4 {
                    bytes[i * 4..i * 4 + 4].copy_from_slice(&word(&addr[i * 8..i * 8 + 8])?);
                }
                IpAddr::V6(Ipv6Addr::from(bytes))
            }
            _ => return None,
        };
        Some(SocketAddr::new(ip, port))
    }
}

/// How a per-fd read failure is treated by the macOS lookup.
#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
enum FdReadFailure {
    /// The fd was closed after the fd list was taken: skip it.
    ClosedMeanwhile,
    /// The whole process exited: it holds nothing.
    ProcessGone,
    /// Anything else fails the lookup closed.
    Fatal,
}

#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MAX_FD_ATTEMPTS: usize = 8;

#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MAX_FD_CAPACITY: usize = 1_048_576;

#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn next_fd_buffer_bytes(capacity: usize, fd_size: usize) -> io::Result<libc::c_int> {
    if capacity == 0 || capacity > MAX_FD_CAPACITY {
        return Err(io::Error::other("fd buffer capacity out of range"));
    }
    let bytes = capacity
        .checked_mul(fd_size)
        .ok_or_else(|| io::Error::other("fd buffer size overflow"))?;
    libc::c_int::try_from(bytes).map_err(|_| io::Error::other("fd buffer size exceeds c_int"))
}

#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn fd_list_truncated(got: usize, capacity: usize, fd_size: usize) -> bool {
    got >= capacity.saturating_mul(fd_size)
}

#[cfg(unix)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn fd_read_failure(errno: Option<i32>) -> FdReadFailure {
    match errno {
        Some(e) if e == libc::EBADF => FdReadFailure::ClosedMeanwhile,
        Some(e) if e == libc::ESRCH => FdReadFailure::ProcessGone,
        _ => FdReadFailure::Fatal,
    }
}

#[cfg(target_os = "macos")]
mod os {
    use super::*;

    const PROC_PIDFDSOCKETINFO: libc::c_int = 3;
    const SOCKINFO_TCP: i32 = 2;
    // Offsets in `struct socket_fdinfo` (sys/proc_info.h): `proc_fileinfo`
    // is 24 bytes, then `socket_info`, whose `soi_kind` is at 232 and whose
    // `soi_proto` union starts at 240. In it, `in_sockinfo` starts with
    // `insi_fport` and `insi_lport` (ports in network byte order).
    // After the ports: `insi_vflag` at 24, then the foreign and local
    // address unions (16 bytes each) at 32 and 48. An IPv4 address sits in
    // the last 4 bytes of its union.
    const OFF_SOI_KIND: usize = 24 + 232;
    const OFF_INI: usize = 24 + 240;
    const OFF_FPORT: usize = OFF_INI;
    const OFF_LPORT: usize = OFF_INI + 4;
    const OFF_VFLAG: usize = OFF_INI + 24;
    const OFF_FADDR: usize = OFF_INI + 32;
    const OFF_LADDR: usize = OFF_INI + 48;
    const SOCKET_FDINFO_MIN: usize = OFF_LADDR + 16;
    const INI_IPV4: u8 = 0x1;
    const INI_IPV6: u8 = 0x2;

    fn addr_at(bytes: &[u8], off: usize, vflag: u8) -> Option<std::net::IpAddr> {
        if vflag & INI_IPV4 != 0 {
            let v4: [u8; 4] = bytes[off + 12..off + 16].try_into().ok()?;
            Some(std::net::Ipv4Addr::from(v4).into())
        } else if vflag & INI_IPV6 != 0 {
            let v6: [u8; 16] = bytes[off..off + 16].try_into().ok()?;
            Some(std::net::Ipv6Addr::from(v6).into())
        } else {
            None
        }
    }

    /// Only "no such process" means the pid holds nothing. Every other
    /// failure (for example a permission error) fails the lookup.
    fn gone_or_error() -> io::Result<bool> {
        super::held_nothing_only_if_gone(io::Error::last_os_error())
    }

    pub(super) fn held_by(pid: u32, client: SocketAddr, server: SocketAddr) -> io::Result<bool> {
        let pid = libc::pid_t::try_from(pid).map_err(|_| io::Error::other("pid out of range"))?;
        let fd_size = std::mem::size_of::<libc::proc_fdinfo>();
        // SAFETY: a null buffer asks for the size of the fd list.
        let needed =
            unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        if needed <= 0 {
            return gone_or_error();
        }
        let mut capacity = needed as usize / fd_size + 16;
        let mut fds: Vec<libc::proc_fdinfo> = Vec::new();
        for attempt in 0..MAX_FD_ATTEMPTS {
            let buf_bytes = next_fd_buffer_bytes(capacity, fd_size)?;
            fds = Vec::with_capacity(capacity);
            // SAFETY: the buffer holds `capacity` entries (`buf_bytes` bytes).
            let got = unsafe {
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDLISTFDS,
                    0,
                    fds.as_mut_ptr().cast(),
                    buf_bytes,
                )
            };
            if got <= 0 {
                return gone_or_error();
            }
            if fd_list_truncated(got as usize, capacity, fd_size) {
                if attempt + 1 == MAX_FD_ATTEMPTS {
                    return Err(io::Error::other("fd list kept growing"));
                }
                capacity = capacity.saturating_mul(2);
                continue;
            }
            // SAFETY: the kernel filled `got` bytes of whole entries.
            unsafe { fds.set_len(got as usize / fd_size) };
            break;
        }
        let want_client = unmapped(client);
        let want_server = unmapped(server);
        for fd in fds
            .iter()
            .filter(|fd| fd.proc_fdtype as libc::c_int == libc::PROX_FDTYPE_SOCKET)
        {
            let mut buf = [0u64; 128];
            // SAFETY: a 1024-byte buffer, larger than `struct socket_fdinfo`.
            let n = unsafe {
                libc::proc_pidfdinfo(
                    pid,
                    fd.proc_fd,
                    PROC_PIDFDSOCKETINFO,
                    buf.as_mut_ptr().cast(),
                    std::mem::size_of_val(&buf) as libc::c_int,
                )
            };
            // A socket fd that cannot be read fails the lookup: the egress
            // proxy's harness_self check must not pass on a failed read. The
            // one exception is an fd closed between the list and this read
            // (EBADF), which the process no longer holds. Busy processes
            // close sockets all the time, so treating that as a failure
            // refused real connections on macOS CI.
            if n <= 0 {
                let err = io::Error::last_os_error();
                match fd_read_failure(err.raw_os_error()) {
                    FdReadFailure::ClosedMeanwhile => continue,
                    FdReadFailure::ProcessGone => return Ok(false),
                    FdReadFailure::Fatal => return Err(err),
                }
            }
            if (n as usize) < SOCKET_FDINFO_MIN {
                return Err(io::Error::other("short socket_fdinfo"));
            }
            // SAFETY: plain bytes of the filled buffer.
            let bytes: &[u8] =
                unsafe { std::slice::from_raw_parts(buf.as_ptr().cast(), n as usize) };
            let int_at = |off: usize| i32::from_ne_bytes(bytes[off..off + 4].try_into().unwrap());
            if int_at(OFF_SOI_KIND) != SOCKINFO_TCP {
                continue;
            }
            let port = |off: usize| u16::from_be(int_at(off) as u16);
            let lport = port(OFF_LPORT);
            let fport = port(OFF_FPORT);
            if lport != want_client.port() || fport != want_server.port() {
                continue;
            }
            let vflag = bytes[OFF_VFLAG];
            let (Some(local), Some(foreign)) = (
                addr_at(bytes, OFF_LADDR, vflag),
                addr_at(bytes, OFF_FADDR, vflag),
            ) else {
                continue;
            };
            let local = unmapped(SocketAddr::new(local, lport));
            let foreign = unmapped(SocketAddr::new(foreign, fport));
            if local == want_client && foreign == want_server {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

#[cfg(windows)]
mod os {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr};
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
        TCP_TABLE_OWNER_PID_CONNECTIONS,
    };
    use windows_sys::Win32::Networking::WinSock::AF_INET;

    pub(super) fn held_by(pid: u32, client: SocketAddr, server: SocketAddr) -> io::Result<bool> {
        let (client, server) = (unmapped(client), unmapped(server));
        let mut size: u32 = 0;
        let mut buf: Vec<u64> = Vec::new();
        for _ in 0..5 {
            // SAFETY: `buf` holds at least `size` bytes.
            let rc = unsafe {
                GetExtendedTcpTable(
                    if buf.is_empty() {
                        std::ptr::null_mut()
                    } else {
                        buf.as_mut_ptr().cast()
                    },
                    &mut size,
                    0,
                    AF_INET as u32,
                    TCP_TABLE_OWNER_PID_CONNECTIONS,
                    0,
                )
            };
            if rc == NO_ERROR {
                // SAFETY: the API filled a MIB_TCPTABLE_OWNER_PID.
                let table = unsafe { &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID) };
                let rows: &[MIB_TCPROW_OWNER_PID] = unsafe {
                    std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize)
                };
                for row in rows {
                    let local = endpoint(row.dwLocalAddr, row.dwLocalPort);
                    let remote = endpoint(row.dwRemoteAddr, row.dwRemotePort);
                    if local == client && remote == server {
                        return Ok(row.dwOwningPid == pid);
                    }
                }
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "connection not in the TCP table",
                ));
            }
            if rc != ERROR_INSUFFICIENT_BUFFER {
                return Err(io::Error::from_raw_os_error(rc as i32));
            }
            buf = vec![0u64; (size as usize).div_ceil(8) + 64];
        }
        Err(io::Error::other("TCP table kept growing"))
    }

    fn endpoint(addr: u32, port: u32) -> SocketAddr {
        SocketAddr::new(
            IpAddr::V4(Ipv4Addr::from(addr.to_ne_bytes())),
            u16::from_be(port as u16),
        )
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod os {
    use super::*;
    pub(super) fn held_by(_pid: u32, _client: SocketAddr, _server: SocketAddr) -> io::Result<bool> {
        Err(io::Error::other("no peer lookup on this platform"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::NOT_A_PID;

    #[cfg(unix)]
    #[test]
    fn a_closed_fd_is_skipped_but_other_read_failures_fail_closed() {
        assert_eq!(
            fd_read_failure(Some(libc::EBADF)),
            FdReadFailure::ClosedMeanwhile
        );
        assert_eq!(
            fd_read_failure(Some(libc::ESRCH)),
            FdReadFailure::ProcessGone
        );
        assert_eq!(fd_read_failure(Some(libc::EPERM)), FdReadFailure::Fatal);
        assert_eq!(fd_read_failure(Some(libc::EINVAL)), FdReadFailure::Fatal);
        assert_eq!(fd_read_failure(None), FdReadFailure::Fatal);
    }

    async fn connected_pair() -> (
        tokio::net::TcpStream,
        tokio::net::TcpStream,
        SocketAddr,
        SocketAddr,
    ) {
        let listener = crate::net::bind_loopback(crate::net::LOOPBACK).unwrap();
        let server = listener.local_addr().unwrap();
        let client = tokio::net::TcpStream::connect(server).await.unwrap();
        let (accepted, peer) = listener.accept().await.unwrap();
        assert_eq!(peer, client.local_addr().unwrap());
        (client, accepted, peer, server)
    }

    #[tokio::test]
    async fn own_connection_is_held_by_own_pid() {
        let (_c, _s, client, server) = connected_pair().await;
        let held = SystemPeerLookup
            .held_by(std::process::id(), client, server)
            .unwrap();
        assert!(held);
    }

    #[tokio::test]
    async fn other_pid_does_not_hold_it() {
        let (_c, _s, client, server) = connected_pair().await;
        // A pid that cannot exist, and the parent process where there is one.
        assert!(
            !SystemPeerLookup
                .held_by(NOT_A_PID, client, server)
                .unwrap_or(false)
        );
        #[cfg(unix)]
        {
            // SAFETY: getppid has no preconditions.
            let parent = unsafe { libc::getppid() } as u32;
            assert!(!SystemPeerLookup.held_by(parent, client, server).unwrap());
        }
        assert!(!SystemPeerLookup.held_by(0, client, server).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn only_a_missing_process_holds_nothing() {
        let gone = held_nothing_only_if_gone(io::Error::from_raw_os_error(libc::ESRCH));
        assert!(!gone.unwrap());
        for errno in [libc::EPERM, libc::EBADF, libc::ENOMEM, 0] {
            assert!(
                held_nothing_only_if_gone(io::Error::from_raw_os_error(errno)).is_err(),
                "errno {errno}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn fd_buffer_truncation_and_overflow_guards() {
        assert_eq!(next_fd_buffer_bytes(32, 8).unwrap(), 256);
        assert!(next_fd_buffer_bytes(0, 8).is_err());
        assert!(next_fd_buffer_bytes(MAX_FD_CAPACITY + 1, 8).is_err());
        assert!(next_fd_buffer_bytes(MAX_FD_CAPACITY, usize::MAX).is_err());
        assert!(next_fd_buffer_bytes(MAX_FD_CAPACITY, 4096).is_err());
        assert!(!fd_list_truncated(248, 32, 8));
        assert!(fd_list_truncated(256, 32, 8));
        assert!(fd_list_truncated(264, 32, 8));
    }

    #[test]
    fn agent_pid_is_shared() {
        let a = AgentPid::default();
        let b = a.clone();
        assert_eq!(b.get(), None);
        a.set(42);
        assert_eq!(b.get(), Some(42));
        a.clear();
        assert_eq!(b.get(), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proc_net_tcp_parsing() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n   0: 0100007F:A1B2 0100007F:1F90 01 00000000:00000000 00:00000000 00000000     0        0 12345 1 0000000000000000 20 4 30 10 -1\n   1: 0100007F:A1B3 0100007F:1F90 06 00000000:00000000 00:00000000 00000000     0        0 0 1 0000000000000000 20 4 30 10 -1\n";
        let client: SocketAddr = "127.0.0.1:41394".parse().unwrap();
        let server: SocketAddr = "127.0.0.1:8080".parse().unwrap();
        assert_eq!(os::find_in_table(table, client, server), Some(12345));
        let tw: SocketAddr = "127.0.0.1:41395".parse().unwrap();
        assert_eq!(os::find_in_table(table, tw, server), None);
        let mapped = os::parse_endpoint("0000000000000000FFFF00000100007F:1F90").unwrap();
        assert_eq!(unmapped(mapped), server);
        assert_eq!(
            os::parse_endpoint("00000000000000000000000001000000:0016").unwrap(),
            "[::1]:22".parse().unwrap()
        );
    }
}
