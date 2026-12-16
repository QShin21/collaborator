//! Who may open the worker's pipe, and whether a pipe we opened can be trusted.

use super::{last_error, wide};
use crate::Result;
use std::ffi::c_void;
use std::os::windows::io::{AsRawHandle, BorrowedHandle};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT,
};
use windows_sys::Win32::Security::{
    EqualSid, GetTokenInformation, IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser, WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Run `f` with the SID of the user this process runs as.
pub fn with_current_user_sid<T>(f: impl FnOnce(PSID) -> Result<T>) -> Result<T> {
    // SAFETY: the token handle is closed before returning; the buffer outlives the use of the SID
    // pointer, which points into it.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(last_error("打开进程令牌"));
        }
        let mut needed = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        // u64 elements keep the buffer aligned for TOKEN_USER.
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(token, TokenUser, buffer.as_mut_ptr().cast(), needed, &mut needed);
        CloseHandle(token);
        if ok == 0 {
            return Err(last_error("读取进程令牌"));
        }
        let user = &*(buffer.as_ptr() as *const TOKEN_USER);
        f(user.User.Sid)
    }
}

/// Security attributes that let only the current Windows user and the system account open an
/// object. Remote access is refused separately when the pipe is created.
pub struct OwnerOnlySecurity {
    descriptor: PSECURITY_DESCRIPTOR,
    attributes: SECURITY_ATTRIBUTES,
}

impl OwnerOnlySecurity {
    pub fn new() -> Result<OwnerOnlySecurity> {
        let sid = with_current_user_sid(|sid| {
            let mut text: *mut u16 = std::ptr::null_mut();
            // SAFETY: `sid` is valid here; `text` receives a LocalAlloc'd string freed below.
            unsafe {
                if ConvertSidToStringSidW(sid, &mut text) == 0 {
                    return Err(last_error("读取用户标识"));
                }
                let out = super::from_wide_ptr(text);
                LocalFree(text.cast());
                Ok(out)
            }
        })?;
        // D:P            a protected DACL (nothing inherited)
        // (A;;GA;;;sid)  full access for the current user
        // (A;;GA;;;SY)   full access for the local system account
        let sddl = wide(format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY)"));
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: `sddl` is NUL-terminated; `descriptor` receives a LocalAlloc'd descriptor.
        let ok = unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut descriptor, std::ptr::null_mut()) };
        if ok == 0 {
            return Err(last_error("构造访问控制"));
        }
        Ok(OwnerOnlySecurity {
            descriptor,
            attributes: SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: descriptor, bInheritHandle: 0 },
        })
    }

    /// Pointer to a `SECURITY_ATTRIBUTES`, valid while `self` is alive.
    pub fn as_ptr(&self) -> *mut c_void {
        (&self.attributes as *const SECURITY_ATTRIBUTES).cast_mut().cast()
    }
}

impl Drop for OwnerOnlySecurity {
    fn drop(&mut self) {
        // SAFETY: the descriptor was allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe {
            LocalFree(self.descriptor.cast());
        }
    }
}

/// Whether the pipe behind `handle` was created by an account we trust with conversation
/// content: the current user, the Administrators group (the owner Windows records for objects
/// created by an elevated process) or the system account.
///
/// The pipe name is predictable, so another local account could create a pipe under it before
/// the worker does. Such a pipe is owned by that account and is rejected here.
pub fn pipe_owner_is_trusted(handle: BorrowedHandle<'_>) -> bool {
    // SAFETY: a borrowed handle is open for as long as the borrow lasts; the descriptor returned
    // by GetSecurityInfo is freed before returning and `owner` points into it.
    unsafe {
        let mut owner: PSID = std::ptr::null_mut();
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let status = GetSecurityInfo(
            handle.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut descriptor,
        );
        if status != 0 || owner.is_null() {
            return false;
        }
        let trusted = IsWellKnownSid(owner, WinBuiltinAdministratorsSid) != 0
            || IsWellKnownSid(owner, WinLocalSystemSid) != 0
            || with_current_user_sid(|me| Ok(EqualSid(owner, me) != 0)).unwrap_or(false);
        LocalFree(descriptor.cast());
        trusted
    }
}
