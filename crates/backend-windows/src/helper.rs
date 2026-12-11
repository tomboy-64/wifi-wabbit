//! The two Windows-only pieces of the TCP statistics helper (everything else – the protocol, the
//! state machine, the authentication – is `wifi_wabbit_core::tcp_helper`, tested on every host):
//!
//! * [`launch_elevated`] starts a second copy of the program with administrator rights. Windows
//!   shows its own prompt (UAC); the answer *No* comes back as [`LaunchError::Cancelled`].
//! * [`run_helper`] is what that copy does: connect to the program that started it, and measure.

#![allow(unsafe_code)] // ShellExecuteExW with raw structures

use std::net::{Ipv4Addr, TcpStream};
use std::os::windows::ffi::OsStrExt;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_CANCELLED, GetLastError};
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

use wifi_wabbit_core::tcp_helper::{self, LaunchError};

use crate::perf::Perf;

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Starts `wifi-wabbit.exe <args>` with administrator rights ("runas"), without a window.
///
/// Returns as soon as Windows has started the process – after the user has answered the prompt;
/// until then the call waits. The caller runs it on a thread of its own (`TcpHelper` does).
pub fn launch_elevated(args: &str) -> Result<(), LaunchError> {
    let exe = std::env::current_exe()
        .map_err(|e| LaunchError::Failed(format!("cannot find the program's own file ({e})")))?;
    let (verb, file, params) = (
        wide("runas".as_ref()),
        wide(exe.as_os_str()),
        wide(args.as_ref()),
    );

    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: params.as_ptr(),
        nShow: SW_HIDE,
        ..Default::default()
    };

    // The Shell wants COM on the calling thread. A thread that has none gets it for this call; one
    // that has it already (S_FALSE) or uses another model (an error) is left as it is.
    // SAFETY: a plain call with the documented arguments.
    let com = unsafe {
        CoInitializeEx(
            std::ptr::null(),
            (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
        )
    };
    // SAFETY: `info` is fully initialised, and the three strings it points to are NUL-terminated
    // UTF-16 that live until the call has returned.
    let ok = unsafe { ShellExecuteExW(&mut info) } != 0;
    // Read before anything else can change it.
    // SAFETY: no arguments.
    let err = unsafe { GetLastError() };
    if ok && !info.hProcess.is_null() {
        // The program does not wait for the helper's process, it only talks to it.
        // SAFETY: the handle was returned by `ShellExecuteExW` because of SEE_MASK_NOCLOSEPROCESS.
        unsafe { CloseHandle(info.hProcess) };
    }
    if com >= 0 {
        // SAFETY: balances the successful `CoInitializeEx` above on this thread.
        unsafe { CoUninitialize() };
    }
    if ok {
        Ok(())
    } else if err == ERROR_CANCELLED {
        Err(LaunchError::Cancelled)
    } else {
        Err(LaunchError::Failed(format!("Windows error {err}")))
    }
}

/// The helper process: connects to `127.0.0.1:port` of the program that started it, proves who it
/// is with `token`, and measures what it is asked to until the program says *quit* or goes away.
/// Returns the process' exit code.
pub fn run_helper(port: u16, token: &str) -> i32 {
    let Ok(stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)) else {
        return 2;
    };
    // The helper measures itself; it never starts another helper.
    let perf = Perf::local();
    match tcp_helper::serve(stream, token, &perf, tcp_helper::INTERVAL) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}
