//! Whose program is at the other end of a connection inside this computer.

use std::net::{SocketAddr, SocketAddrV4, TcpStream};

/// Whether the program that connected belongs to this user. Every user of a
/// computer reaches its loopback addresses. Without a clear answer it is no.
pub fn is_mine(conn: &TcpStream) -> bool {
    match (conn.peer_addr(), conn.local_addr()) {
        (Ok(SocketAddr::V4(peer)), Ok(SocketAddr::V4(here))) => owned(peer, here),
        _ => false,
    }
}

#[cfg(target_os = "linux")]
fn owned(peer: SocketAddrV4, here: SocketAddrV4) -> bool {
    // SAFETY: getuid has no preconditions.
    let me = unsafe { libc::getuid() };
    ["/proc/net/tcp", "/proc/net/tcp6"]
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .find_map(|t| socket_user(&t, peer, here))
        == Some(me)
}

/// The user of the socket from `from` to `to`, as /proc/net/tcp or, for a
/// socket of both families, /proc/net/tcp6 lists it.
#[cfg(target_os = "linux")]
fn socket_user(table: &str, from: SocketAddrV4, to: SocketAddrV4) -> Option<u32> {
    let text = |a: SocketAddrV4| {
        let ip = u32::from_ne_bytes(a.ip().octets());
        format!("{ip:08X}:{:04X}", a.port())
    };
    let mapped = format!(
        "0000000000000000{:08X}",
        u32::from_ne_bytes([0, 0, 255, 255])
    );
    let is = |field: Option<&str>, a: SocketAddrV4| {
        field.is_some_and(|f| f.strip_prefix(&mapped).unwrap_or(f) == text(a))
    };
    table.lines().skip(1).find_map(|line| {
        let mut f = line.split_whitespace().skip(1);
        if !is(f.next(), from) || !is(f.next(), to) {
            return None;
        }
        // The state, the queues, the timer and the retries come first.
        f.nth(4)?.parse().ok()
    })
}

/// The list of the open files of this user alone, by a program of the system.
#[cfg(target_os = "macos")]
fn owned(peer: SocketAddrV4, here: SocketAddrV4) -> bool {
    // SAFETY: getuid has no preconditions.
    let me = unsafe { libc::getuid() }.to_string();
    let out = std::process::Command::new("/usr/sbin/lsof")
        .args([
            "-a",
            "-n",
            "-P",
            "-Fn",
            "-u",
            &me,
            "-i",
            &format!("4TCP:{}", peer.port()),
        ])
        .stdin(std::process::Stdio::null())
        .output();
    let name = format!("n{peer}->{here}");
    out.is_ok_and(|o| {
        String::from_utf8_lossy(&o.stdout)
            .lines()
            .any(|l| l == name)
    })
}

#[cfg(windows)]
fn owned(peer: SocketAddrV4, here: SocketAddrV4) -> bool {
    use crate::windows::access::{me, user_of_process};
    let pid = crate::windows::tcp::process_of(peer, here);
    let user = pid.and_then(|p| user_of_process(p).ok());
    user.is_some_and(|u| me().is_ok_and(|m| m == u))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn a_connection_of_this_program_is_ours() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let there = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (here, _) = l.accept().unwrap();
        assert!(is_mine(&here));
        // Nobody holds the other end of this one any more.
        let gone = (there.local_addr().unwrap(), here.local_addr().unwrap());
        drop(there);
        drop(here);
        let (SocketAddr::V4(a), SocketAddr::V4(b)) = gone else {
            unreachable!()
        };
        assert!(!owned(SocketAddrV4::new(*a.ip(), 1), b));
    }

    /// Two users with a socket to the same port, one of them through a
    /// socket of both families.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_user_of_a_connection() {
        let v4 = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
             0: 0100007F:A1B2 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 4242 1\n\
             1: 0100007F:C350 0100007F:A1B2 01 00000000:00000000 00:00000000 00000000  1000        0 4243 1\n\
             2: 0100007F:C351 0100007F:A1B2 01 00000000:00000000 00:00000000 00000000  1001        0 4244 1\n\
             3: 0100007F:A1B2 0100007F:C351 01 00000000:00000000 00:00000000 00000000  1000        0 4245 1\n";
        let v6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
             0: 0000000000000000FFFF00000100007F:C352 0000000000000000FFFF00000100007F:A1B2 01 00000000:00000000 00:00000000 00000000  1002        0 4246 1\n";
        let at = |port| std::net::SocketAddrV4::new(std::net::Ipv4Addr::LOCALHOST, port);
        let here = at(0xA1B2);
        assert_eq!(socket_user(v4, at(0xC350), here), Some(1000));
        assert_eq!(socket_user(v4, at(0xC351), here), Some(1001));
        assert_eq!(socket_user(v4, at(0xC352), here), None);
        assert_eq!(socket_user(v6, at(0xC352), here), Some(1002));
    }
}
