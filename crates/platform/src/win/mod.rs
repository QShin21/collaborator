//! Windows implementations. Everything `unsafe` in this crate is in this module tree.

pub mod creds;
pub mod package;
pub mod process;
pub mod registry;
pub mod security;

use crate::{PlatformError, Result};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::Foundation::GetLastError;

/// A NUL-terminated UTF-16 copy of a string, for `PCWSTR` parameters.
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

/// Read a NUL-terminated UTF-16 string.
///
/// # Safety
/// `ptr` must be null or point to a NUL-terminated UTF-16 string that stays valid for the call.
pub unsafe fn from_wide_ptr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0;
    // SAFETY: the caller guarantees a terminating NUL.
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

pub(crate) fn last_error(what: &'static str) -> PlatformError {
    // SAFETY: no preconditions.
    PlatformError::Win32 { what, code: unsafe { GetLastError() } }
}

/// The current user's SID in string form (`S-1-5-21-...`).
pub fn current_user_sid_string() -> Result<String> {
    security::with_current_user_sid(|sid| {
        let mut text: *mut u16 = std::ptr::null_mut();
        // SAFETY: `sid` is valid for the duration of the closure; `text` receives a LocalAlloc'd string.
        unsafe {
            if windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW(sid, &mut text) == 0 {
                return Err(last_error("读取用户标识"));
            }
            let out = from_wide_ptr(text);
            windows_sys::Win32::Foundation::LocalFree(text.cast());
            Ok(out)
        }
    })
}
