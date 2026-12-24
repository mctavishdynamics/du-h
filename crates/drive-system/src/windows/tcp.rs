//! The table of the connections.

use std::net::SocketAddrV4;

use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
    TCP_TABLE_OWNER_PID_CONNECTIONS,
};
use windows_sys::Win32::Networking::WinSock::AF_INET;

/// The process that holds the socket from `from` to `to`.
pub fn process_of(from: SocketAddrV4, to: SocketAddrV4) -> Option<u32> {
    let mut size = 1 << 16;
    // The table can grow between two questions.
    for _ in 0..5 {
        let mut buf = vec![0u32; size as usize / 4 + 1];
        let (family, what) = (u32::from(AF_INET), TCP_TABLE_OWNER_PID_CONNECTIONS);
        size = size_of_val(&buf[..]) as u32;
        // SAFETY: it writes at most `size` bytes, and says how many it needs.
        let r =
            unsafe { GetExtendedTcpTable(buf.as_mut_ptr().cast(), &mut size, 0, family, what, 0) };
        if r != 0 {
            continue;
        }
        let first = std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table);
        let row = size_of::<MIB_TCPROW_OWNER_PID>();
        let most = (size_of_val(&buf[..]) - first) / row;
        // SAFETY: the rows that are counted lie in the buffer, which is
        // aligned for their numbers.
        let rows = unsafe {
            let at = buf
                .as_ptr()
                .cast::<u8>()
                .add(first)
                .cast::<MIB_TCPROW_OWNER_PID>();
            std::slice::from_raw_parts(at, most.min(buf[0] as usize))
        };
        let is = |a: SocketAddrV4, ip: u32, port: u32| {
            ip == u32::from_ne_bytes(a.ip().octets()) && port as u16 == a.port().to_be()
        };
        let found = rows.iter().find(|r| {
            is(from, r.dwLocalAddr, r.dwLocalPort) && is(to, r.dwRemoteAddr, r.dwRemotePort)
        });
        return found.map(|r| r.dwOwningPid);
    }
    None
}
