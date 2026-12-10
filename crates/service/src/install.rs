//! Only explicit setup commands modify the SCM. Never register a portable, user-writable path.
use crate::{NAME, SERVICE_ARG};
use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::null_mut,
    thread,
    time::{Duration, Instant},
};
use windows_service::{
    service::{
        Service, ServiceAccess, ServiceDependency, ServiceErrorControl, ServiceInfo,
        ServiceStartType, ServiceState, ServiceType,
    },
    service_manager::{ServiceManager, ServiceManagerAccess},
};
use windows_sys::Win32::UI::Shell::{CSIDL_PROGRAM_FILES, SHGetFolderPathW};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const EXE: &str = "mdc-desktop.exe";
const LEGACY_EXE: &str = "mdc-service.exe";
fn components() -> impl Iterator<Item = &'static str> {
    std::iter::once("LibreHardwareMonitor-0.9.6.zip").chain(mdc_core::dram::modules())
}

fn directory() -> io::Result<PathBuf> {
    let mut path = [0; 260];
    // SAFETY: SHGetFolderPathW expects a MAX_PATH buffer and writes a terminated path.
    let hr = unsafe {
        SHGetFolderPathW(
            null_mut(),
            CSIDL_PROGRAM_FILES as i32,
            null_mut(),
            0,
            path.as_mut_ptr(),
        )
    };
    if hr != 0 {
        return Err(io::Error::other("Cannot locate Program Files"));
    }
    let end = path.iter().position(|&c| c == 0).unwrap();
    Ok(PathBuf::from(OsString::from_wide(&path[..end])).join("MyDeviceCenter Service"))
}

fn service_info(dir: &Path) -> ServiceInfo {
    ServiceInfo {
        name: NAME.into(),
        display_name: "MyDeviceCenter Hardware Service".into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: dir.join(EXE),
        launch_arguments: vec![SERVICE_ARG.into()],
        dependencies: vec![ServiceDependency::Service("Winmgmt".into())],
        account_name: None,
        account_password: None,
    }
}

pub fn install() -> Result<()> {
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )?;
    let dir = directory()?;
    let source = std::env::current_exe()?;
    let parent = source.parent().unwrap();
    // A fresh directory inherits the protected Program Files permissions.
    fs::create_dir(&dir)?;
    let register = || -> Result<Service> {
        fs::copy(&source, dir.join(EXE))?;
        for name in components() {
            let file = parent.join("target").join(name);
            let file = if file.is_file() {
                file
            } else {
                parent.join("..").join(name)
            };
            if file.is_file() {
                fs::copy(file, dir.join(name))?;
            }
        }
        Ok(manager.create_service(
            &service_info(&dir),
            ServiceAccess::START | ServiceAccess::QUERY_STATUS,
        )?)
    };
    let service = register().inspect_err(|_| {
        let _ = remove_files();
    })?;
    service.start::<&str>(&[])?;
    wait(&service, ServiceState::Running)
}

fn open(access: ServiceAccess) -> Result<Service> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    Ok(manager.open_service(NAME, access | ServiceAccess::QUERY_STATUS)?)
}

fn wait(service: &Service, state: ServiceState) -> Result<()> {
    let start = Instant::now();
    while service.query_status()?.current_state != state {
        if start.elapsed() >= Duration::from_secs(15) {
            return Err(io::Error::from(io::ErrorKind::TimedOut).into());
        }
        thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

pub fn start() -> Result<()> {
    let service = open(ServiceAccess::START)?;
    service.start::<&str>(&[])?;
    wait(&service, ServiceState::Running)
}

pub fn uninstall() -> Result<()> {
    let service = open(ServiceAccess::STOP | ServiceAccess::DELETE)?;
    if service.query_status()?.current_state != ServiceState::Stopped {
        service.stop()?;
        wait(&service, ServiceState::Stopped)?;
    }
    service.delete()?;
    drop(service);
    remove_files()
}

fn remove_files() -> Result<()> {
    let dir = directory()?;
    // SCM can report Stopped shortly before Windows releases the executable.
    let start = Instant::now();
    for name in [EXE, LEGACY_EXE].into_iter().chain(components()) {
        loop {
            match fs::remove_file(dir.join(name)) {
                Err(e)
                    if e.kind() == io::ErrorKind::PermissionDenied
                        && start.elapsed() < Duration::from_secs(3) =>
                {
                    thread::sleep(Duration::from_millis(100));
                }
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => break,
            }
        }
    }
    fs::remove_dir(dir)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scm_launches_the_installed_copy_in_service_mode() {
        let dir = Path::new(r"C:\Program Files\MyDeviceCenter Service");
        let info = service_info(dir);
        assert_eq!(info.executable_path, dir.join("mdc-desktop.exe"));
        assert_eq!(info.launch_arguments, ["--service"]);
        assert_eq!(info.service_type, ServiceType::OWN_PROCESS);
        assert_eq!(info.start_type, ServiceStartType::AutoStart);
        assert_eq!(
            info.dependencies,
            [ServiceDependency::Service("Winmgmt".into())]
        );
    }
}
