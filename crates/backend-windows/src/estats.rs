//! TCP extended statistics per connection (`GetPerTcpConnectionEStats`), the only place Windows
//! exposes round-trip time and retransmits of *other programs'* connections.
//!
//! **Needs an elevated (administrator) process**: Windows refuses to read or even switch on the
//! statistics otherwise. Collection is switched on per connection the first time it is seen, so a
//! connection shows its first values one sample later.

#![allow(unsafe_code)] // TCP extended-statistics calls with raw buffers

use std::ffi::c_void;
use std::mem::size_of;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_BUFFER_OVERFLOW, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_DATA,
    ERROR_SUCCESS,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetPerTcp6ConnectionEStats, GetPerTcpConnectionEStats,
    MIB_TCP_STATE_ESTAB, MIB_TCP6ROW, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_LH, MIB_TCPROW_LH_0,
    MIB_TCPROW_OWNER_PID, SetPerTcp6ConnectionEStats, SetPerTcpConnectionEStats,
    TCP_ESTATS_DATA_ROD_v0, TCP_ESTATS_DATA_RW_v0, TCP_ESTATS_PATH_ROD_v0, TCP_ESTATS_PATH_RW_v0,
    TCP_ESTATS_TYPE, TCP_TABLE_OWNER_PID_CONNECTIONS, TcpConnectionEstatsData,
    TcpConnectionEstatsPath,
};
use windows_sys::Win32::Networking::WinSock::IN6_ADDR;

use crate::tcpstats::{Conn, ConnKey, ipv4_from_row, port_from_row};

const AF_INET: u32 = 2;
const AF_INET6: u32 = 23;
/// Bound on the work per sample (two reads per connection).
const MAX_CONNS: usize = 256;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    /// Not an administrator.
    AccessDenied,
    Other(u32),
}

#[derive(Debug, Default)]
pub struct Reading {
    pub conns: Vec<Conn>,
    /// Connections whose collection was switched on during this call (values follow next time).
    pub enabled: u32,
    /// Connections that could neither be read nor switched on.
    pub unreadable: u32,
}

fn table(family: u32) -> Result<Vec<u64>, u32> {
    let mut size = 32 * 1024u32;
    for _ in 0..5 {
        let mut buf = vec![0u64; (size as usize).div_ceil(8).max(1)];
        // SAFETY: valid, aligned buffer of at least `size` bytes.
        let rc = unsafe {
            GetExtendedTcpTable(
                buf.as_mut_ptr() as *mut c_void,
                &mut size,
                0,
                family,
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        match rc {
            ERROR_SUCCESS => return Ok(buf),
            ERROR_INSUFFICIENT_BUFFER | ERROR_BUFFER_OVERFLOW => continue,
            ERROR_NO_DATA => return Ok(vec![0u64; 1]),
            e => return Err(e),
        }
    }
    Err(ERROR_INSUFFICIENT_BUFFER)
}

/// Rows of a `MIB_TCPTABLE_OWNER_PID` / `MIB_TCP6TABLE_OWNER_PID` block.
fn rows<T: Copy>(buf: &[u64]) -> Vec<T> {
    let bytes = buf.len() * 8;
    // SAFETY: the buffer is at least 8 bytes; the first u32 is the entry count.
    let n = unsafe { *(buf.as_ptr() as *const u32) } as usize;
    let n = n.min(bytes.saturating_sub(4) / size_of::<T>());
    // SAFETY: `n` rows of `T` fit after the 4-byte count (checked above); rows are plain data.
    (0..n)
        .map(|i| unsafe {
            std::ptr::read_unaligned(
                (buf.as_ptr() as *const u8).add(4 + i * size_of::<T>()) as *const T
            )
        })
        .collect()
}

fn read_rod<T: Copy + Default>(
    get: &dyn Fn(TCP_ESTATS_TYPE, *mut u8, u32) -> u32,
    ty: TCP_ESTATS_TYPE,
) -> Result<T, u32> {
    let mut v = T::default();
    match get(ty, &mut v as *mut T as *mut u8, size_of::<T>() as u32) {
        0 => Ok(v),
        e => Err(e),
    }
}

/// One connection: its values, or (when collection is off) switch it on.
fn one(
    key: ConnKey,
    get: &dyn Fn(TCP_ESTATS_TYPE, *mut u8, u32) -> u32,
    set: &dyn Fn(TCP_ESTATS_TYPE, *const u8, u32) -> u32,
    out: &mut Reading,
) -> Result<(), Error> {
    let path = read_rod::<TCP_ESTATS_PATH_ROD_v0>(get, TcpConnectionEstatsPath);
    let data = read_rod::<TCP_ESTATS_DATA_ROD_v0>(get, TcpConnectionEstatsData);
    if let (Ok(p), Ok(d)) = (&path, &data) {
        out.conns.push(Conn {
            key,
            // 0 and "all ones" both mean "no value yet"
            rtt_ms: (p.SmoothedRtt != 0 && p.SmoothedRtt != u32::MAX)
                .then_some(p.SmoothedRtt as f32),
            rtt_samples: p.CountRtt,
            retrans: p.PktsRetrans,
            segs_out: d.DataSegsOut,
        });
        return Ok(());
    }
    if path.as_ref().err() == Some(&ERROR_ACCESS_DENIED)
        || data.as_ref().err() == Some(&ERROR_ACCESS_DENIED)
    {
        return Err(Error::AccessDenied);
    }
    // Not collecting yet (typically ERROR_NOT_FOUND): switch it on, values follow on the next sample.
    let on = TCP_ESTATS_PATH_RW_v0 {
        EnableCollection: true,
    };
    let on_data = TCP_ESTATS_DATA_RW_v0 {
        EnableCollection: true,
    };
    let mut ok = true;
    for (ty, rw, len) in [
        (
            TcpConnectionEstatsPath,
            &on as *const _ as *const u8,
            size_of::<TCP_ESTATS_PATH_RW_v0>() as u32,
        ),
        (
            TcpConnectionEstatsData,
            &on_data as *const _ as *const u8,
            size_of::<TCP_ESTATS_DATA_RW_v0>() as u32,
        ),
    ] {
        match set(ty, rw, len) {
            0 => {}
            ERROR_ACCESS_DENIED => return Err(Error::AccessDenied),
            _ => ok = false,
        }
    }
    if ok {
        out.enabled += 1;
    } else {
        out.unreadable += 1;
    }
    Ok(())
}

/// Established connections whose local address is one of the adapter's.
pub fn read(v4: &[Ipv4Addr], v6: &[Ipv6Addr]) -> Result<Reading, Error> {
    let mut out = Reading::default();
    let mut budget = MAX_CONNS;

    if !v4.is_empty() {
        let buf = table(AF_INET).map_err(Error::Other)?;
        for r in rows::<MIB_TCPROW_OWNER_PID>(&buf) {
            let (local, remote) = (ipv4_from_row(r.dwLocalAddr), ipv4_from_row(r.dwRemoteAddr));
            if r.dwState != MIB_TCP_STATE_ESTAB as u32 || !v4.contains(&local) || budget == 0 {
                continue;
            }
            budget -= 1;
            let row = MIB_TCPROW_LH {
                Anonymous: MIB_TCPROW_LH_0 { dwState: r.dwState },
                dwLocalAddr: r.dwLocalAddr,
                dwLocalPort: r.dwLocalPort,
                dwRemoteAddr: r.dwRemoteAddr,
                dwRemotePort: r.dwRemotePort,
            };
            let key = (
                IpAddr::V4(local),
                port_from_row(r.dwLocalPort),
                IpAddr::V4(remote),
                port_from_row(r.dwRemotePort),
            );
            one(
                key,
                // SAFETY: `row` outlives the calls; the buffers handed in are valid for their stated sizes.
                &|ty, rod, len| unsafe {
                    GetPerTcpConnectionEStats(
                        &row,
                        ty,
                        null_mut(),
                        0,
                        0,
                        null_mut(),
                        0,
                        0,
                        rod,
                        0,
                        len,
                    )
                },
                // SAFETY: as above; `rw` points to a value of `len` bytes.
                &|ty, rw, len| unsafe { SetPerTcpConnectionEStats(&row, ty, rw, 0, len, 0) },
                &mut out,
            )?;
        }
    }

    if !v6.is_empty() {
        let buf = table(AF_INET6).map_err(Error::Other)?;
        for r in rows::<MIB_TCP6ROW_OWNER_PID>(&buf) {
            let (local, remote) = (
                Ipv6Addr::from(r.ucLocalAddr),
                Ipv6Addr::from(r.ucRemoteAddr),
            );
            if r.dwState != MIB_TCP_STATE_ESTAB as u32 || !v6.contains(&local) || budget == 0 {
                continue;
            }
            budget -= 1;
            // SAFETY: IN6_ADDR is plain data.
            let (mut la, mut ra): (IN6_ADDR, IN6_ADDR) =
                unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
            la.u.Byte = r.ucLocalAddr;
            ra.u.Byte = r.ucRemoteAddr;
            let row = MIB_TCP6ROW {
                State: r.dwState as i32,
                LocalAddr: la,
                dwLocalScopeId: r.dwLocalScopeId,
                dwLocalPort: r.dwLocalPort,
                RemoteAddr: ra,
                dwRemoteScopeId: r.dwRemoteScopeId,
                dwRemotePort: r.dwRemotePort,
            };
            let key = (
                IpAddr::V6(local),
                port_from_row(r.dwLocalPort),
                IpAddr::V6(remote),
                port_from_row(r.dwRemotePort),
            );
            one(
                key,
                // SAFETY: see the IPv4 case.
                &|ty, rod, len| unsafe {
                    GetPerTcp6ConnectionEStats(
                        &row,
                        ty,
                        null_mut(),
                        0,
                        0,
                        null_mut(),
                        0,
                        0,
                        rod,
                        0,
                        len,
                    )
                },
                // SAFETY: see the IPv4 case.
                &|ty, rw, len| unsafe { SetPerTcp6ConnectionEStats(&row, ty, rw, 0, len, 0) },
                &mut out,
            )?;
        }
    }
    Ok(out)
}
