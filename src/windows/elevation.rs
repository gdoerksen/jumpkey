//! Is a window's process elevated where jumpkey isn't? Low-level hooks
//! (and injected input) don't reach such windows: scroll mode refuses
//! them, and a pick shows an overlay that takes focus so the keys come
//! to jumpkey instead.

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

fn process_elevated(process: HANDLE) -> Option<bool> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let mut info = TOKEN_ELEVATION::default();
        let mut len = 0u32;
        let r = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut info as *mut _ as *mut core::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        let _ = CloseHandle(token);
        r.ok()?;
        Some(info.TokenIsElevated != 0)
    }
}

/// True when `hwnd`'s process is elevated and jumpkey's isn't. A process
/// jumpkey can't even query is treated as elevated (that's the usual
/// reason it can't).
pub fn target_is_elevated(hwnd: HWND) -> bool {
    unsafe {
        if process_elevated(GetCurrentProcess()) == Some(true) {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return false;
        }
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return true;
        };
        let elevated = process_elevated(h).unwrap_or(true);
        let _ = CloseHandle(h);
        elevated
    }
}
