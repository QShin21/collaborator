//! The current user's `Run` key: programs Windows starts at sign-in.

use super::wide;
use crate::{PlatformError, Result};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub fn set_run_value(name: &str, command_line: &str) -> Result<()> {
    let (key, name, data) = (wide(RUN_KEY), wide(name), wide(command_line));
    // SAFETY: all strings are NUL-terminated; the byte count covers `data` including its NUL.
    let status = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32) };
    if status == ERROR_SUCCESS { Ok(()) } else { Err(PlatformError::Win32 { what: "写入启动项", code: status }) }
}

pub fn delete_run_value(name: &str) -> Result<()> {
    let (key, name) = (wide(RUN_KEY), wide(name));
    // SAFETY: both strings are NUL-terminated.
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
    if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(PlatformError::Win32 { what: "删除启动项", code: status }) }
}

pub fn get_run_value(name: &str) -> Result<Option<String>> {
    let (key, name) = (wide(RUN_KEY), wide(name));
    let mut buffer = vec![0u16; 4096];
    let mut bytes = (buffer.len() * 2) as u32;
    // SAFETY: `buffer` holds `bytes` bytes; the strings are NUL-terminated.
    let status =
        unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut bytes) };
    match status {
        ERROR_SUCCESS => {
            let len = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
            Ok(Some(String::from_utf16_lossy(&buffer[..len])))
        }
        ERROR_FILE_NOT_FOUND => Ok(None),
        code => Err(PlatformError::Win32 { what: "读取启动项", code }),
    }
}
