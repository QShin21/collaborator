//! Starting programs and looking at other processes.

use super::wide;
use std::io::{Error, Result};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows_sys::Win32::System::Threading::{
    CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetExitCodeProcess, InitializeProcThreadAttributeList, OpenProcess, PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, STARTUPINFOEXW, UpdateProcThreadAttribute,
};
use windows_sys::Win32::System::WindowsProgramming::PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_ENABLE_PROCESS_TREE;

const STILL_ACTIVE: u32 = 259;

/// Start a program on its own: no window, and none of this process's handles. A program that
/// kept the caller's output pipe open would leave whoever reads that pipe waiting for its end.
///
/// The processes it starts in turn are outside any app's package environment.
pub fn spawn_alone(exe: &Path, args: &[String]) -> Result<u32> {
    // The host may run its helpers inside a job object that ends them together with the host.
    // Ask to leave that job; when the job does not allow it, start inside it rather than fail.
    create(exe, args, CREATE_BREAKAWAY_FROM_JOB).or_else(|_| create(exe, args, 0))
}

fn create(exe: &Path, args: &[String], extra_flags: u32) -> Result<u32> {
    let application = wide(exe);
    let mut line = crate::process::quote_arg(&exe.to_string_lossy());
    for arg in args {
        line.push(' ');
        line.push_str(&crate::process::quote_arg(arg));
    }
    let mut line = wide(line);
    let policy: u32 = PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_ENABLE_PROCESS_TREE;
    // SAFETY: the attribute list is backed by `storage`, which is aligned for pointers, has the
    // size the system asked for and outlives the call, as does `policy`. `line` is a mutable
    // buffer, as CreateProcessW requires. Both returned handles are closed.
    unsafe {
        let mut size = 0usize;
        InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
        let mut storage = vec![0usize; size.div_ceil(std::mem::size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        if InitializeProcThreadAttributeList(list, 1, 0, &mut size) == 0 {
            return Err(Error::last_os_error());
        }
        let set = UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY as usize,
            (&raw const policy).cast(),
            std::mem::size_of::<u32>(),
            std::ptr::null_mut(),
            std::ptr::null(),
        );
        let mut result = if set == 0 { Err(Error::last_os_error()) } else { Ok(0) };
        if result.is_ok() {
            let mut startup = STARTUPINFOEXW::default();
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            startup.lpAttributeList = list;
            let mut process = PROCESS_INFORMATION::default();
            let flags = EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | extra_flags;
            let started = CreateProcessW(
                application.as_ptr(),
                line.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                0,
                flags,
                std::ptr::null(),
                std::ptr::null(),
                &startup.StartupInfo,
                &mut process,
            );
            result = if started == 0 {
                Err(Error::last_os_error())
            } else {
                CloseHandle(process.hThread);
                CloseHandle(process.hProcess);
                Ok(process.dwProcessId)
            };
        }
        DeleteProcThreadAttributeList(list);
        result
    }
}

/// Parent process id and the image name of `pid`, from a snapshot of the process list.
pub fn parent_of(pid: u32) -> Option<(u32, String)> {
    // SAFETY: the snapshot handle is closed before returning; `entry` is a properly sized,
    // initialized PROCESSENTRY32W.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = None;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                if entry.th32ProcessID == pid {
                    let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
                    found = Some((entry.th32ParentProcessID, String::from_utf16_lossy(&entry.szExeFile[..len])));
                    break;
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
        found
    }
}

/// Ids of all running processes whose image name is `image` (for example `codex.exe`),
/// compared case-insensitively.
pub fn pids_named(image: &str) -> Vec<u32> {
    let mut pids = Vec::new();
    // SAFETY: as in `parent_of`.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return pids;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let len = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
                if String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case(image) {
                    pids.push(entry.th32ProcessID);
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
    }
    pids
}

/// Full path of a running process's executable.
pub fn exe_of(pid: u32) -> Option<PathBuf> {
    // SAFETY: the process handle is closed before returning; `buffer` is large enough for the
    // length passed in `size`.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buffer = vec![0u16; 32_768];
        let mut size = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size);
        CloseHandle(process);
        if ok == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(&buffer[..size as usize])))
    }
}

pub fn is_alive(pid: u32) -> bool {
    // SAFETY: the handle is closed before returning.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(process, &mut code);
        CloseHandle(process);
        ok != 0 && code == STILL_ACTIVE
    }
}
