#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod instance;
#[cfg(windows)]
mod service;

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some(mdc_service::SERVICE_ARG) => mdc_service::dispatch()?,
        Some("--install") => mdc_service::install(true)?,
        Some("--register-stopped") => mdc_service::install(false)?,
        Some("--start") => mdc_service::start()?,
        Some("--uninstall") => mdc_service::uninstall()?,
        Some("--check-board") => service::check()?,
        Some("--smoke-test") => desktop::run(true)?,
        None => {
            if let Some(_instance) = instance::acquire_or_activate()? {
                desktop::run(false)?;
            }
        }
        _ => return Err("Unknown desktop argument".into()),
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("MyDeviceCenter Desktop requires Windows.");
}
