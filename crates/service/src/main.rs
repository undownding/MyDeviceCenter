#[cfg(not(windows))]
fn main() {
    eprintln!("MyDeviceCenter Service requires Windows.");
}

#[cfg(windows)]
mod host;
#[cfg(windows)]
mod install;
#[cfg(windows)]
mod output;

#[cfg(windows)]
fn component(name: &str) -> std::io::Result<std::path::PathBuf> {
    let path = std::env::current_exe()?.with_file_name(name);
    if !path.is_file() {
        return Err(std::io::Error::other(format!(
            "服务缺少 {name}，请准备组件后重新安装服务"
        )));
    }
    Ok(path)
}

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    match std::env::args().nth(1).as_deref() {
        None => host::dispatch()?,
        Some("--install") => install::install()?,
        Some("--start") => install::start()?,
        Some("--uninstall") => install::uninstall()?,
        _ => return Err("Expected --install, --start or --uninstall".into()),
    }
    Ok(())
}
