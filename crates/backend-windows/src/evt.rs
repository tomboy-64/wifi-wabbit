//! Windows event log (`wevtapi.dll`): is the DNS client channel switched on, and a live
//! subscription that feeds `dnsevt::Tracker`.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, GetLastError};
use windows_sys::Win32::System::EventLog::{
    EVT_HANDLE, EVT_VARIANT, EvtChannelConfigEnabled, EvtClose, EvtGetChannelConfigProperty,
    EvtOpenChannelConfig, EvtRender, EvtRenderEventXml, EvtSubscribe, EvtSubscribeActionDeliver,
    EvtSubscribeToFutureEvents, EvtVarTypeBoolean,
};

use crate::dnsevt::{self, CHANNEL, Tracker};
use crate::util::wide_to_string;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `Some(enabled)`; `None` = the channel's configuration could not be read.
pub fn channel_enabled() -> Option<bool> {
    let ch = wide(CHANNEL);
    // SAFETY: valid NUL-terminated channel name; session 0 = local computer.
    let cfg = unsafe { EvtOpenChannelConfig(0, ch.as_ptr(), 0) };
    if cfg == 0 {
        return None;
    }
    // SAFETY: EVT_VARIANT is plain data.
    let mut v: EVT_VARIANT = unsafe { std::mem::zeroed() };
    let mut used = 0u32;
    // SAFETY: valid handle and a buffer of exactly one EVT_VARIANT.
    let ok = unsafe {
        EvtGetChannelConfigProperty(
            cfg,
            EvtChannelConfigEnabled,
            0,
            std::mem::size_of::<EVT_VARIANT>() as u32,
            &mut v,
            &mut used,
        )
    };
    // SAFETY: the handle was opened above.
    unsafe { EvtClose(cfg) };
    if ok != 0 && v.Type == EvtVarTypeBoolean as u32 {
        // SAFETY: the Boolean member is the valid one when the type says so.
        Some(unsafe { v.Anonymous.BooleanVal } != 0)
    } else {
        None
    }
}

struct Ctx {
    tracker: Arc<Mutex<Tracker>>,
}

fn render(event: EVT_HANDLE) -> Option<String> {
    let mut used = 0u32;
    let mut props = 0u32;
    // SAFETY: size query: no buffer.
    unsafe {
        EvtRender(
            0,
            event,
            EvtRenderEventXml,
            0,
            null_mut(),
            &mut used,
            &mut props,
        )
    };
    // SAFETY: reads the calling thread's last error.
    if used == 0 || unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER || used > (1 << 20) {
        return None;
    }
    let mut buf = vec![0u16; (used as usize).div_ceil(2) + 1];
    // SAFETY: `buf` holds at least `used` bytes.
    let ok = unsafe {
        EvtRender(
            0,
            event,
            EvtRenderEventXml,
            (buf.len() * 2) as u32,
            buf.as_mut_ptr() as *mut c_void,
            &mut used,
            &mut props,
        )
    };
    (ok != 0).then(|| wide_to_string(&buf))
}

unsafe extern "system" fn on_event(action: i32, ctx: *const c_void, event: EVT_HANDLE) -> u32 {
    if action != EvtSubscribeActionDeliver || ctx.is_null() {
        return 0;
    }
    // SAFETY: `ctx` is the leaked `Ctx` passed at subscription time; it lives for the process.
    let ctx = unsafe { &*(ctx as *const Ctx) };
    if let Some(ev) = render(event).and_then(|x| dnsevt::parse_event(&x)) {
        ctx.tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .feed(Instant::now(), ev);
    }
    0
}

/// A live subscription to the DNS client channel (closed on drop).
pub struct Subscription {
    handle: EVT_HANDLE,
}

// SAFETY: an event-log subscription handle has no thread affinity.
unsafe impl Send for Subscription {}

impl Subscription {
    /// Events from now on only. `Err(code)`: 5 = access denied (needs administrator or the
    /// "Event Log Readers" group), others as documented for `EvtSubscribe`.
    pub fn start(tracker: Arc<Mutex<Tracker>>) -> Result<Subscription, u32> {
        let ch = wide(CHANNEL);
        // Deliberately leaked (a few bytes): a callback still running at close must not see freed memory.
        let ctx = Box::into_raw(Box::new(Ctx { tracker })) as *const c_void;
        // SAFETY: valid channel name; callback has the documented signature; `ctx` lives for the process.
        let h = unsafe {
            EvtSubscribe(
                0,
                null_mut(),
                ch.as_ptr(),
                null(),
                0,
                ctx,
                Some(on_event),
                EvtSubscribeToFutureEvents,
            )
        };
        if h == 0 {
            // SAFETY: reads the calling thread's last error.
            return Err(unsafe { GetLastError() });
        }
        Ok(Subscription { handle: h })
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        // SAFETY: the handle came from EvtSubscribe and is closed once.
        unsafe { EvtClose(self.handle) };
    }
}
