//! Console setup for the command-line program.

/// Make the console show UTF-8 output correctly. Does nothing where that is already the case.
pub fn use_utf8() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{SetConsoleCP, SetConsoleOutputCP};
        const CP_UTF8: u32 = 65001;
        // SAFETY: plain calls with a constant argument; failure (no console attached) is fine.
        unsafe {
            SetConsoleOutputCP(CP_UTF8);
            SetConsoleCP(CP_UTF8);
        }
    }
}
