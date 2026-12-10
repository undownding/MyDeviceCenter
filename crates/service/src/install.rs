//! Only explicit setup commands modify the SCM. Never register a portable, user-writable path.
use crate::{NAME, SERVICE_ARG};
use std::{
    ffi::OsString,
    fs, io,
    os::windows::{
        ffi::OsStringExt,
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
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
use windows_sys::Win32::{
    Foundation::{ERROR_SERVICE_DOES_NOT_EXIST, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT,
    System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
    UI::Shell::{CSIDL_PROGRAM_FILES, SHGetFolderPathW},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const EXE: &str = "mdc-desktop.exe";
const LEGACY_EXE: &str = "mdc-service.exe";
fn components() -> impl Iterator<Item = &'static str> {
    std::iter::once("LibreHardwareMonitor-0.9.6.zip").chain(mdc_core::dram::modules())
}

struct SetupLock(OwnedHandle);

impl SetupLock {
    fn acquire() -> io::Result<Self> {
        // SAFETY: Windows receives a NUL-terminated name and returns an owned handle.
        let mutex = unsafe {
            let handle = CreateMutexW(
                null(),
                0,
                windows_sys::w!("Global\\MyDeviceCenter.ServiceSetup"),
            );
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(handle)
        };
        // SAFETY: the live mutex handle is kept until the setup operation completes.
        match unsafe { WaitForSingleObject(mutex.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(Self(mutex)),
            WAIT_TIMEOUT => Err(io::Error::other(
                "Another service setup operation is in progress",
            )),
            _ => Err(io::Error::last_os_error()),
        }
    }
}

impl Drop for SetupLock {
    fn drop(&mut self) {
        // SAFETY: setup is synchronous and drops the guard on the thread that took the mutex.
        unsafe { ReleaseMutex(self.0.as_raw_handle()) };
    }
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
    let _setup = SetupLock::acquire()?;
    match manager.open_service(NAME, ServiceAccess::QUERY_STATUS) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Service is already installed",
            )
            .into());
        }
        Err(windows_service::Error::Winapi(e))
            if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) => {}
        Err(e) => return Err(e.into()),
    }
    let dir = directory()?;
    let source = std::env::current_exe()?;
    let parent = source.parent().unwrap();
    prepare_directory(&dir)?;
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
        let _ = remove_files(&dir);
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
    let _setup = SetupLock::acquire()?;
    let service = open(ServiceAccess::START)?;
    service.start::<&str>(&[])?;
    wait(&service, ServiceState::Running)
}

pub fn uninstall() -> Result<()> {
    let _setup = SetupLock::acquire()?;
    let service = open(ServiceAccess::STOP | ServiceAccess::DELETE)?;
    if service.query_status()?.current_state != ServiceState::Stopped {
        service.stop()?;
        wait(&service, ServiceState::Stopped)?;
    }
    service.delete()?;
    drop(service);
    remove_files(&directory()?)?;
    Ok(())
}

// The caller holds the setup lock and has confirmed the old service is gone.
fn prepare_directory(dir: &Path) -> io::Result<()> {
    match fs::create_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        result => return result,
    }
    let metadata = fs::symlink_metadata(dir)?;
    if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("Invalid service installation directory"));
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_name = entry.file_name();
        if !entry.file_type()?.is_file()
            || ![EXE, LEGACY_EXE]
                .into_iter()
                .chain(components())
                .any(|name| file_name == name)
        {
            return Err(io::Error::other(
                "Unexpected file in service installation directory",
            ));
        }
    }
    remove_files(dir)?;
    // A fresh directory inherits the protected Program Files permissions.
    fs::create_dir(dir)
}

fn remove_files(dir: &Path) -> io::Result<()> {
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
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => break,
            }
        }
    }
    fs::remove_dir(dir)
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

    #[test]
    fn reinstall_recovers_an_orphaned_service_directory() {
        let dir = std::env::temp_dir().join(format!("mdc-install-orphan-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join(EXE), b"old executable").unwrap();
        let unrecognized = dir.join("user-file.txt");
        fs::write(&unrecognized, b"keep me").unwrap();

        assert!(prepare_directory(&dir).is_err());
        assert!(dir.join(EXE).is_file());
        assert!(unrecognized.is_file());

        fs::remove_file(unrecognized).unwrap();
        prepare_directory(&dir).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir(&dir).unwrap();
    }
}
