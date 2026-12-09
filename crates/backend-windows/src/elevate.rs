//! Administrator rights: are we elevated, and how to run one helper command elevated.

use std::time::Duration;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_CANCELLED, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, WaitForSingleObject,
};
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};

/// Is this process running with an elevated token (started as administrator)?
pub fn is_elevated() -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: valid out-pointer; the pseudo handle of the current process needs no closing.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut ret = 0u32;
    // SAFETY: `e` is a valid buffer of the stated size.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenElevation,
            &mut e as *mut _ as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        )
    };
    // SAFETY: the token handle was opened above.
    unsafe { CloseHandle(token) };
    ok != 0 && e.TokenIsElevated != 0
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Runs `file params` through the "runas" verb (Windows shows its consent prompt; if the process
/// is elevated already, no prompt appears), waits up to `wait` and returns the exit code.
pub fn run_elevated(file: &str, params: &str, wait: Duration) -> Result<u32, String> {
    let (verb, file_w, params_w) = (wide("runas"), wide(file), wide(params));
    // SAFETY: SHELLEXECUTEINFOW is plain data; all-zero is valid.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file_w.as_ptr();
    info.lpParameters = params_w.as_ptr();
    info.nShow = 0; // SW_HIDE
    // SAFETY: `info` and the strings it points to are valid for the call.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        // SAFETY: reads the calling thread's last error.
        let e = unsafe { GetLastError() };
        return Err(if e == ERROR_CANCELLED {
            "cancelled at the Windows approval prompt".into()
        } else {
            format!("could not start the helper (Windows error {e})")
        });
    }
    let process = info.hProcess;
    if process.is_null() {
        return Err("Windows did not hand over the helper process".into());
    }
    let ms = wait.as_millis().min(u32::MAX as u128 - 1) as u32;
    // SAFETY: valid process handle (SEE_MASK_NOCLOSEPROCESS), closed below.
    let waited = unsafe { WaitForSingleObject(process, ms) };
    let result = if waited == WAIT_OBJECT_0 {
        let mut code = 1u32;
        // SAFETY: valid handle and out-pointer.
        if unsafe { GetExitCodeProcess(process, &mut code) } == 0 {
            Err("could not read the helper's exit code".to_string())
        } else {
            Ok(code)
        }
    } else {
        Err("the helper did not finish in time".into())
    };
    // SAFETY: handle from ShellExecuteExW, closed once.
    unsafe { CloseHandle(process) };
    result
}
