//! IP Helper (`iphlpapi.dll`) and WinHTTP calls. Thin wrappers; interpretation is in
//! `netinfo`, `proxy` and `tcpstats`.

#![allow(unsafe_code)] // IP Helper and WinHTTP calls with buffers the OS fills

use std::ffi::c_void;
use std::net::Ipv4Addr;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    ERROR_BUFFER_OVERFLOW, ERROR_INSUFFICIENT_BUFFER, ERROR_NO_DATA, ERROR_SUCCESS, GetLastError,
    GlobalFree,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    ConvertInterfaceGuidToLuid, ConvertInterfaceLuidToIndex, GAA_FLAG_INCLUDE_GATEWAYS,
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, GetAdaptersInfo,
    GetIfEntry2, IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_INFO, MIB_IF_ROW2,
};
use windows_sys::Win32::NetworkManagement::Ndis::NET_LUID_LH;
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WINHTTP_PROXY_INFO,
    WinHttpGetDefaultProxyConfiguration, WinHttpGetIEProxyConfigForCurrentUser,
};
use windows_sys::core::GUID;

use crate::netinfo::{self, AdapterNet, Lease};
use crate::proxy::{IeConfig, WinHttpDefault};
use crate::util::wide_ptr_to_string;

const AF_UNSPEC: u32 = 0;

/// Calls `call(buffer, size)` with a growing, 8-byte-aligned buffer until it fits.
fn with_buffer(mut call: impl FnMut(*mut u8, &mut u32) -> u32) -> Result<Vec<u64>, u32> {
    let mut size = 16 * 1024u32;
    for _ in 0..5 {
        let mut buf = vec![0u64; (size as usize).div_ceil(8).max(1)];
        match call(buf.as_mut_ptr() as *mut u8, &mut size) {
            ERROR_SUCCESS => return Ok(buf),
            ERROR_BUFFER_OVERFLOW | ERROR_INSUFFICIENT_BUFFER => continue, // `size` now holds the needed size
            e => return Err(e),
        }
    }
    Err(ERROR_BUFFER_OVERFLOW)
}

/// Addresses, gateways and DNS servers of every adapter.
pub fn adapters() -> Result<Vec<AdapterNet>, u32> {
    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    // SAFETY: `buf` is a valid, large-enough, aligned buffer for the call.
    let buf = match with_buffer(|b, size| unsafe {
        GetAdaptersAddresses(
            AF_UNSPEC,
            flags,
            null_mut(),
            b as *mut IP_ADAPTER_ADDRESSES_LH,
            size,
        )
    }) {
        Ok(b) => b,
        Err(ERROR_NO_DATA) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    // SAFETY: the buffer holds the list the API just wrote and outlives the parse.
    Ok(unsafe { netinfo::parse_addresses(buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH) })
}

/// DHCP lease of the adapter (IPv4). `Ok(None)` = the adapter is not in the list.
pub fn lease(guid: &str) -> Result<Option<Lease>, u32> {
    // SAFETY: valid, aligned, large-enough buffer.
    let buf =
        match with_buffer(|b, size| unsafe { GetAdaptersInfo(b as *mut IP_ADAPTER_INFO, size) }) {
            Ok(b) => b,
            Err(ERROR_NO_DATA) => return Ok(None),
            Err(e) => return Err(e),
        };
    // SAFETY: the buffer holds the list the API just wrote and outlives the parse.
    Ok(unsafe { netinfo::parse_adapter_info(buf.as_ptr() as *const IP_ADAPTER_INFO, guid) })
}

fn luid_of(guid: &GUID) -> Result<NET_LUID_LH, u32> {
    let mut luid = NET_LUID_LH { Value: 0 };
    // SAFETY: valid pointers.
    match unsafe { ConvertInterfaceGuidToLuid(guid, &mut luid) } {
        ERROR_SUCCESS => Ok(luid),
        e => Err(e),
    }
}

/// Interface index (used by `IP_UNICAST_IF` and for matching).
pub fn if_index(guid: &GUID) -> Result<u32, u32> {
    let luid = luid_of(guid)?;
    let mut idx = 0u32;
    // SAFETY: valid pointers.
    match unsafe { ConvertInterfaceLuidToIndex(&luid, &mut idx) } {
        ERROR_SUCCESS => Ok(idx),
        e => Err(e),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IfCounters {
    pub in_octets: u64,
    pub out_octets: u64,
    /// Unicast + non-unicast (broadcast, multicast) packets.
    pub in_packets: u64,
    pub out_packets: u64,
    pub in_errors: u64,
    pub out_errors: u64,
    pub in_discards: u64,
    pub out_discards: u64,
}

pub fn if_counters(guid: &GUID) -> Result<IfCounters, u32> {
    let luid = luid_of(guid)?;
    // SAFETY: MIB_IF_ROW2 is plain data; all-zero is valid.
    let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
    row.InterfaceLuid = luid;
    // SAFETY: `row` is valid; the API fills it based on the LUID.
    match unsafe { GetIfEntry2(&mut row) } {
        ERROR_SUCCESS => Ok(IfCounters {
            in_octets: row.InOctets,
            out_octets: row.OutOctets,
            in_packets: row.InUcastPkts.saturating_add(row.InNUcastPkts),
            out_packets: row.OutUcastPkts.saturating_add(row.OutNUcastPkts),
            in_errors: row.InErrors,
            out_errors: row.OutErrors,
            in_discards: row.InDiscards,
            out_discards: row.OutDiscards,
        }),
        e => Err(e),
    }
}

// ───────────────────────── WinHTTP proxy ─────────────────────────

fn free(p: *mut u16) {
    if !p.is_null() {
        // SAFETY: WinHTTP documents GlobalFree for these strings.
        unsafe { GlobalFree(p as *mut c_void) };
    }
}

pub fn ie_proxy() -> Result<IeConfig, String> {
    // SAFETY: plain data, all-zero valid.
    let mut c: WINHTTP_CURRENT_USER_IE_PROXY_CONFIG = unsafe { std::mem::zeroed() };
    // SAFETY: valid out-pointer.
    if unsafe { WinHttpGetIEProxyConfigForCurrentUser(&mut c) } == 0 {
        // SAFETY: reads the calling thread's last error.
        return Err(format!("error {}", unsafe { GetLastError() }));
    }
    // SAFETY: the strings are NUL-terminated or null.
    let r = unsafe {
        IeConfig {
            auto_detect: c.fAutoDetect != 0,
            pac_url: wide_ptr_to_string(c.lpszAutoConfigUrl),
            proxy: wide_ptr_to_string(c.lpszProxy),
            bypass: wide_ptr_to_string(c.lpszProxyBypass),
        }
    };
    free(c.lpszAutoConfigUrl);
    free(c.lpszProxy);
    free(c.lpszProxyBypass);
    Ok(r)
}

pub fn winhttp_default_proxy() -> Result<WinHttpDefault, String> {
    // SAFETY: plain data, all-zero valid.
    let mut i: WINHTTP_PROXY_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: valid out-pointer.
    if unsafe { WinHttpGetDefaultProxyConfiguration(&mut i) } == 0 {
        // SAFETY: reads the calling thread's last error.
        return Err(format!("error {}", unsafe { GetLastError() }));
    }
    let named = i.dwAccessType == WINHTTP_ACCESS_TYPE_NAMED_PROXY;
    // SAFETY: NUL-terminated or null.
    let r = unsafe {
        WinHttpDefault {
            proxy: if named {
                wide_ptr_to_string(i.lpszProxy)
            } else {
                None
            },
            bypass: if named {
                wide_ptr_to_string(i.lpszProxyBypass)
            } else {
                None
            },
        }
    };
    free(i.lpszProxy);
    free(i.lpszProxyBypass);
    Ok(r)
}

/// Convenience for tests and notes.
pub fn first_ipv4(n: &AdapterNet) -> Option<Ipv4Addr> {
    n.ipv4.first().map(|(a, _)| *a)
}
