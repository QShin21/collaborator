#[cfg(any(windows, test))]
mod form;
#[cfg(windows)]
mod live;
#[cfg(windows)]
mod window;

#[cfg(windows)]
pub use window::run;

#[cfg(not(windows))]
pub fn run(_: collab_platform::Paths) -> i32 {
    eprintln!("密钥设置窗口只在 Windows 上提供。");
    2
}
