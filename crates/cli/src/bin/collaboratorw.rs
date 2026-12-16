// No console window on Windows: this program runs in the background and shows the key window.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    std::process::exit(collab_cli::collaboratorw_main());
}
