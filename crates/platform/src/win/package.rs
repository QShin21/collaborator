//! Package identity and install locations.

use super::{from_wide_ptr, wide};
use std::path::PathBuf;
use windows_sys::Win32::Foundation::{APPMODEL_ERROR_NO_PACKAGE, ERROR_SUCCESS};
use windows_sys::Win32::Storage::Packaging::Appx::{GetCurrentPackageFullName, GetPackagePathByFullName, GetPackagesByPackageFamily};

pub fn current_full_name() -> Option<String> {
    let mut len = 0u32;
    // SAFETY: a null buffer with length zero asks for the length; the second call gets a buffer
    // of exactly that length.
    unsafe {
        if GetCurrentPackageFullName(&mut len, std::ptr::null_mut()) == APPMODEL_ERROR_NO_PACKAGE || len == 0 {
            return None;
        }
        let mut buffer = vec![0u16; len as usize];
        (GetCurrentPackageFullName(&mut len, buffer.as_mut_ptr()) == ERROR_SUCCESS).then(|| from_wide_ptr(buffer.as_ptr()))
    }
}

/// Where the packages of a family are installed for the current user.
pub fn install_dirs(family: &str) -> Vec<PathBuf> {
    let family = wide(family);
    let (mut count, mut chars) = (0u32, 0u32);
    // SAFETY: the first call asks for the sizes; the second gets buffers of those sizes. The
    // names point into `text`, which outlives their use.
    unsafe {
        GetPackagesByPackageFamily(family.as_ptr(), &mut count, std::ptr::null_mut(), &mut chars, std::ptr::null_mut());
        if count == 0 || chars == 0 {
            return Vec::new();
        }
        let mut names = vec![std::ptr::null_mut(); count as usize];
        let mut text = vec![0u16; chars as usize];
        if GetPackagesByPackageFamily(family.as_ptr(), &mut count, names.as_mut_ptr(), &mut chars, text.as_mut_ptr()) != ERROR_SUCCESS {
            return Vec::new();
        }
        names.iter().take(count as usize).filter_map(|name| install_dir(*name)).collect()
    }
}

/// # Safety
/// `full_name` must point to a NUL-terminated UTF-16 string.
unsafe fn install_dir(full_name: *const u16) -> Option<PathBuf> {
    let mut len = 0u32;
    // SAFETY: the caller vouches for `full_name`; sizes are handled as above.
    unsafe {
        GetPackagePathByFullName(full_name, &mut len, std::ptr::null_mut());
        if len == 0 {
            return None;
        }
        let mut buffer = vec![0u16; len as usize];
        (GetPackagePathByFullName(full_name, &mut len, buffer.as_mut_ptr()) == ERROR_SUCCESS).then(|| PathBuf::from(from_wide_ptr(buffer.as_ptr())))
    }
}
