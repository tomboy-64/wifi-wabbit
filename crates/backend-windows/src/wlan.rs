//! Native Wifi (`wlanapi.dll`) calls. Everything here is a thin, checked wrapper; what the
//! results *mean* is decided by the pure modules (`bss`, `notif`, `util`).
//!
//! `WlanScan` is called by one thing only, [`scan`] – the "Scan now!" button: an active scan
//! disturbs the roaming behaviour that is being observed, so the program never starts one on its
//! own. The BSS list is whatever Windows has collected on its own.

#![allow(unsafe_code)] // Native Wifi calls: handles and lists allocated by the OS

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::mpsc::Sender;

use windows_sys::Win32::Foundation::{ERROR_INVALID_DATA, ERROR_INVALID_STATE, HANDLE};
use windows_sys::Win32::NetworkManagement::WiFi::{
    L2_NOTIFICATION_DATA, WLAN_API_VERSION_2_0, WLAN_BSS_LIST, WLAN_CONNECTION_ATTRIBUTES,
    WLAN_INTERFACE_INFO, WLAN_INTERFACE_INFO_LIST, WLAN_NOTIFICATION_SOURCE_ACM,
    WLAN_NOTIFICATION_SOURCE_MSM, WLAN_NOTIFICATION_SOURCE_NONE, WlanCloseHandle,
    WlanEnumInterfaces, WlanFreeMemory, WlanGetNetworkBssList, WlanOpenHandle, WlanQueryInterface,
    WlanRegisterNotification, WlanScan, dot11_BSS_type_any, wlan_interface_state_connected,
    wlan_intf_opcode_channel_number, wlan_intf_opcode_current_connection,
    wlan_intf_opcode_interface_state, wlan_intf_opcode_rssi,
};
use windows_sys::core::GUID;

use crate::util::{guid_to_string, same_guid, wide_to_string};

/// A Native Wifi client handle (closed on drop).
pub struct Handle(HANDLE);

// SAFETY: the handle is an opaque RPC context handle without thread affinity. The owner
// (`backend::Windows`) additionally serialises every call with a mutex.
unsafe impl Send for Handle {}

impl Handle {
    /// `Err(code)` = Win32 error (1062 = the WLAN AutoConfig service is not running).
    pub fn open() -> Result<Handle, u32> {
        let mut negotiated = 0u32;
        let mut h: HANDLE = null_mut();
        // SAFETY: valid out-pointers; no reserved argument.
        let rc = unsafe { WlanOpenHandle(WLAN_API_VERSION_2_0, null(), &mut negotiated, &mut h) };
        if rc == 0 { Ok(Handle(h)) } else { Err(rc) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from WlanOpenHandle and is closed exactly once.
        unsafe { WlanCloseHandle(self.0, null()) };
    }
}

#[derive(Clone)]
pub struct Iface {
    pub guid: GUID,
    pub id: String,
    pub description: String,
}

const MAX_IFACES: usize = 64;
const MAX_BSS_BLOCK: usize = 16 << 20;

pub fn interfaces(h: &Handle) -> Result<Vec<Iface>, u32> {
    let mut list: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
    // SAFETY: valid handle and out-pointer.
    let rc = unsafe { WlanEnumInterfaces(h.0, null(), &mut list) };
    if rc != 0 {
        return Err(rc);
    }
    let mut out = Vec::new();
    if !list.is_null() {
        // SAFETY: `list` is a block returned by the API: header followed by `dwNumberOfItems` infos.
        unsafe {
            let n = ((*list).dwNumberOfItems as usize).min(MAX_IFACES);
            let first = (*list).InterfaceInfo.as_ptr();
            for i in 0..n {
                let info: WLAN_INTERFACE_INFO = std::ptr::read_unaligned(first.add(i));
                out.push(Iface {
                    guid: info.InterfaceGuid,
                    id: guid_to_string(&info.InterfaceGuid),
                    description: wide_to_string(&info.strInterfaceDescription),
                });
            }
            WlanFreeMemory(list as *const c_void);
        }
    }
    Ok(out)
}

/// `WlanQueryInterface` for a fixed-size value.
fn query<T: Copy>(h: &Handle, guid: &GUID, opcode: i32) -> Result<T, u32> {
    let mut size = 0u32;
    let mut data: *mut c_void = null_mut();
    let mut value_type = 0i32;
    // SAFETY: valid handle, GUID and out-pointers.
    let rc = unsafe {
        WlanQueryInterface(
            h.0,
            guid,
            opcode,
            null(),
            &mut size,
            &mut data,
            &mut value_type,
        )
    };
    if rc != 0 {
        return Err(rc);
    }
    let result = if data.is_null() || (size as usize) < size_of::<T>() {
        Err(ERROR_INVALID_DATA)
    } else {
        // SAFETY: `data` holds at least `size_of::<T>()` bytes (checked); T is plain data.
        Ok(unsafe { std::ptr::read_unaligned(data as *const T) })
    };
    if !data.is_null() {
        // SAFETY: memory allocated by the API.
        unsafe { WlanFreeMemory(data) };
    }
    result
}

/// `Ok(None)` = not connected.
pub fn current_connection(
    h: &Handle,
    guid: &GUID,
) -> Result<Option<WLAN_CONNECTION_ATTRIBUTES>, u32> {
    match query::<WLAN_CONNECTION_ATTRIBUTES>(h, guid, wlan_intf_opcode_current_connection) {
        Ok(a) if a.isState == wlan_interface_state_connected => Ok(Some(a)),
        Ok(_) => Ok(None),
        Err(ERROR_INVALID_STATE) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether the adapter is connected (`wlan_intf_opcode_interface_state`). Unlike
/// [`current_connection`] this is not one of the calls that need location access; it says
/// nothing about the access point.
pub fn is_connected(h: &Handle, guid: &GUID) -> Result<bool, u32> {
    query::<i32>(h, guid, wlan_intf_opcode_interface_state)
        .map(|state| state == wlan_interface_state_connected)
}

/// RSSI of the connected AP in dBm, if the driver reports it.
pub fn rssi(h: &Handle, guid: &GUID) -> Option<i32> {
    query::<i32>(h, guid, wlan_intf_opcode_rssi)
        .ok()
        .filter(|v| *v < 0)
}

pub fn channel_number(h: &Handle, guid: &GUID) -> Option<u32> {
    query::<u32>(h, guid, wlan_intf_opcode_channel_number)
        .ok()
        .filter(|c| *c > 0)
}

/// The BSS list Windows has cached, as one block (see `bss::split`). No scan is triggered here (see [`scan`]).
pub fn bss_block(h: &Handle, guid: &GUID) -> Result<Vec<u8>, u32> {
    let mut list: *mut WLAN_BSS_LIST = null_mut();
    // SAFETY: valid handle, GUID and out-pointer; null SSID = all networks.
    let rc = unsafe {
        WlanGetNetworkBssList(h.0, guid, null(), dot11_BSS_type_any, 0, null(), &mut list)
    };
    if rc != 0 {
        return Err(rc);
    }
    if list.is_null() {
        return Ok(Vec::new());
    }
    // SAFETY: `list` is a block of `dwTotalSize` bytes returned by the API (bounded below).
    let block = unsafe {
        let total = ((*list).dwTotalSize as usize).min(MAX_BSS_BLOCK);
        let v = std::slice::from_raw_parts(list as *const u8, total).to_vec();
        WlanFreeMemory(list as *const c_void);
        v
    };
    Ok(block)
}

/// Asks Windows for a scan (`WlanScan`, all networks, no extra information elements) – **active**;
/// only the "Scan now!" button calls it. Returns at once; the BSS list has the results a few
/// seconds later. Windows may refuse (`Err(code)`, e.g. while the adapter is busy or off).
pub fn scan(h: &Handle, guid: &GUID) -> Result<(), u32> {
    // SAFETY: valid handle and GUID; null SSID = every network, no extra data, nothing reserved.
    let rc = unsafe { WlanScan(h.0, guid, null(), null(), null()) };
    if rc == 0 { Ok(()) } else { Err(rc) }
}

// ───────────────────────── Notifications ─────────────────────────

/// One notification as the callback saw it (the payload is copied; the OS buffer is gone
/// when the callback returns).
pub struct RawNotif {
    pub source: u32,
    pub code: u32,
    pub data: Vec<u8>,
}

struct CallbackCtx {
    guid: GUID,
    tx: Sender<RawNotif>,
}

const MAX_NOTIF_PAYLOAD: usize = 64 << 10;

unsafe extern "system" fn on_notification(data: *mut L2_NOTIFICATION_DATA, ctx: *mut c_void) {
    if data.is_null() || ctx.is_null() {
        return;
    }
    // SAFETY: `ctx` is the leaked `CallbackCtx` passed at registration; it lives for the process.
    let ctx = unsafe { &*(ctx as *const CallbackCtx) };
    // SAFETY: `data` is valid for the duration of the callback.
    let n = unsafe { &*data };
    if !same_guid(&n.InterfaceGuid, &ctx.guid) {
        return;
    }
    let len = (n.dwDataSize as usize).min(MAX_NOTIF_PAYLOAD);
    let payload = if n.pData.is_null() || len == 0 {
        Vec::new()
    } else {
        // SAFETY: the OS guarantees `dwDataSize` readable bytes at `pData`.
        unsafe { std::slice::from_raw_parts(n.pData as *const u8, len) }.to_vec()
    };
    // Nothing else happens in the callback: the OS asks for short callbacks, and calling back
    // into the WLAN API from here can dead-lock. The receiving thread does the real work.
    let _ = ctx.tx.send(RawNotif {
        source: n.NotificationSource,
        code: n.NotificationCode,
        data: payload,
    });
}

/// A registration for connection-manager and media-specific notifications of one adapter.
/// Dropping it unregisters and closes its (dedicated) handle.
pub struct Subscription {
    handle: Handle,
}

impl Subscription {
    pub fn start(guid: GUID, tx: Sender<RawNotif>) -> Result<Subscription, u32> {
        let handle = Handle::open()?;
        // Deliberately leaked (a few bytes per subscription): a callback that is still running
        // while we unregister must never find its context freed.
        let ctx = Box::into_raw(Box::new(CallbackCtx { guid, tx })) as *const c_void;
        let mut prev = 0u32;
        // SAFETY: valid handle; the callback is `extern "system"` with the documented signature;
        // `ctx` stays valid for the whole process.
        let rc = unsafe {
            WlanRegisterNotification(
                handle.0,
                WLAN_NOTIFICATION_SOURCE_ACM | WLAN_NOTIFICATION_SOURCE_MSM,
                1, // ignore duplicates
                Some(on_notification),
                ctx,
                null(),
                &mut prev,
            )
        };
        if rc != 0 {
            return Err(rc);
        }
        Ok(Subscription { handle })
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut prev = 0u32;
        // SAFETY: valid handle; passing "no source" unregisters.
        unsafe {
            WlanRegisterNotification(
                self.handle.0,
                WLAN_NOTIFICATION_SOURCE_NONE,
                1,
                None,
                null(),
                null(),
                &mut prev,
            )
        };
        // `handle` closes itself afterwards.
    }
}
