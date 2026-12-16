//! API keys in the Windows Credential Manager.

use super::{last_error, wide};
use crate::creds::CredentialStore;
use crate::{PlatformError, Result};
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
use windows_sys::Win32::Security::Credentials::{CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree, CredReadW, CredWriteW};

/// Generic credentials named `<prefix>/<name>`, stored for the current user on this machine.
/// They do not roam to other machines.
pub struct WindowsStore {
    prefix: String,
}

impl WindowsStore {
    pub fn new(prefix: &str) -> WindowsStore {
        WindowsStore { prefix: prefix.to_string() }
    }

    fn target(&self, name: &str) -> Vec<u16> {
        wide(format!("{}/{name}", self.prefix))
    }
}

impl CredentialStore for WindowsStore {
    fn get(&self, name: &str) -> Result<Option<String>> {
        let target = self.target(name);
        let mut credential: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: `target` is NUL-terminated; on success `credential` points to memory owned by
        // the system until CredFree.
        unsafe {
            if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut credential) == 0 {
                return if GetLastError() == ERROR_NOT_FOUND { Ok(None) } else { Err(last_error("读取凭据")) };
            }
            let c = &*credential;
            let blob = if c.CredentialBlob.is_null() { &[][..] } else { std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize) };
            let secret = String::from_utf8(blob.to_vec());
            CredFree(credential.cast());
            secret.map(Some).map_err(|_| PlatformError::Other("凭据内容不是合法的文本".into()))
        }
    }

    fn set(&self, name: &str, secret: &str) -> Result<()> {
        // The Credential Manager limits a generic credential to 2560 bytes.
        if secret.len() > 2560 {
            return Err(PlatformError::Other("密钥太长，无法保存到 Windows 凭据管理器".into()));
        }
        let mut target = self.target(name);
        let mut user = wide("Collaborator");
        let mut blob = secret.as_bytes().to_vec();
        // SAFETY: an all-zero CREDENTIALW is a valid starting value (null pointers, zero counts).
        let mut credential: CREDENTIALW = unsafe { std::mem::zeroed() };
        credential.Type = CRED_TYPE_GENERIC;
        credential.TargetName = target.as_mut_ptr();
        credential.CredentialBlobSize = blob.len() as u32;
        credential.CredentialBlob = blob.as_mut_ptr();
        credential.Persist = CRED_PERSIST_LOCAL_MACHINE;
        credential.UserName = user.as_mut_ptr();
        // SAFETY: every pointer in `credential` refers to a buffer that lives until after the call.
        let ok = unsafe { CredWriteW(&credential, 0) };
        // Do not leave a copy of the key in freed memory.
        blob.fill(0);
        if ok == 0 { Err(last_error("保存凭据")) } else { Ok(()) }
    }

    fn delete(&self, name: &str) -> Result<()> {
        let target = self.target(name);
        // SAFETY: `target` is NUL-terminated.
        unsafe {
            if CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) == 0 && GetLastError() != ERROR_NOT_FOUND {
                return Err(last_error("删除凭据"));
            }
        }
        Ok(())
    }
}
