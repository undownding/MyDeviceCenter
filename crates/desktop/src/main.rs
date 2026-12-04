#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod service;

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--check-board") => service::check(),
        Some("--smoke-test") => desktop::run(true),
        None => desktop::run(false),
        _ => Err(std::io::Error::other("Unknown desktop argument")),
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("MyDeviceCenter Desktop requires Windows.");
}
