#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod bar;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

fn main() {
    #[cfg(windows)]
    let result = windows::run();
    #[cfg(target_os = "macos")]
    let result = macos::run();
    #[cfg(target_os = "linux")]
    let result = linux::run();
    if let Err(e) = result {
        eprintln!("subtitle-hider: {e}");
        std::process::exit(1);
    }
}
