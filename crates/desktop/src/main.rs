#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod worker;

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--board-worker") => worker::serve(&args.next().unwrap_or_default()),
        Some("--check-board") => worker::check(),
        Some("--smoke-test") => desktop::run(true),
        None => desktop::run(false),
        _ => Err(std::io::Error::other("Unknown desktop argument")),
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("MyDeviceCenter Desktop requires Windows.");
}
