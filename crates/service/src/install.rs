//! Setup owns the files. SCM always points at the machine installation.
use crate::{NAME, SERVICE_ARG, State, state};
use std::{
    ffi::OsString,
    io,
    os::windows::{
        ffi::OsStringExt,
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
    Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::{
        Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
        Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
    },
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const EXE: &str = "mdc-desktop.exe";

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

// Only Setup writes this HKLM value, after securing the destination. Never
// register an arbitrary current_exe() (e.g. an unpacked or developer build).
pub fn installed_directory() -> io::Result<PathBuf> {
    let mut path = vec![0u16; 32768];
    let mut bytes = size_of_val(path.as_slice()) as u32;
    // SAFETY: bytes is the capacity in bytes. RegGetValueW terminates REG_SZ.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            windows_sys::w!("Software\\MyDeviceCenter"),
            windows_sys::w!("InstallDir"),
            RRF_RT_REG_SZ,
            null_mut(),
            path.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != 0 || bytes <= 2 {
        return Err(io::Error::other("请先运行 MyDeviceCenter 安装包"));
    }
    let dir = PathBuf::from(OsString::from_wide(&path[..bytes as usize / 2 - 1]));
    if !dir.is_absolute()
        || std::env::current_exe()?.canonicalize()? != dir.join(EXE).canonicalize()?
    {
        return Err(io::Error::other("请从 MyDeviceCenter 安装目录管理服务"));
    }
    Ok(dir)
}

// QueryServiceConfig returns a command line, including arguments. Check the
// complete command before changing or deleting an existing service.
fn matches_service(command: &Path, dir: &Path) -> bool {
    let exe = dir.join(EXE);
    let exe = exe.to_string_lossy();
    let line = command.to_string_lossy();
    line.eq_ignore_ascii_case(&format!("\"{exe}\" {SERVICE_ARG}"))
        || (!exe.contains(' ') && line.eq_ignore_ascii_case(&format!("{exe} {SERVICE_ARG}")))
}

fn is_legacy(command: &Path) -> bool {
    let Some(root) = std::env::var_os("ProgramFiles") else {
        return false;
    };
    let legacy = PathBuf::from(root).join("MyDeviceCenter Service");
    let old = legacy.join("mdc-service.exe");
    let line = command.to_string_lossy();
    matches_service(command, &legacy)
        || line.eq_ignore_ascii_case(&format!("\"{}\"", old.display()))
        || line.eq_ignore_ascii_case(&format!("\"{}\" {SERVICE_ARG}", old.display()))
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

// Setup stops the existing service before replacing files. Reconfigure it
// in place so a legacy installation never needs a second service or EXE.
pub fn install(start_now: bool) -> Result<()> {
    let _setup = SetupLock::acquire()?;
    let dir = installed_directory()?;
    let info = service_info(&dir);
    let service = match state()? {
        State::Missing => {
            let manager = ServiceManager::local_computer(
                None::<&str>,
                ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
            )?;
            manager.create_service(&info, ServiceAccess::START | ServiceAccess::QUERY_STATUS)?
        }
        State::Stopped => {
            let service = open(
                ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::QUERY_CONFIG,
            )?;
            let command = service.query_config()?.executable_path;
            if !matches_service(&command, &dir) && !is_legacy(&command) {
                return Err(io::Error::other("同名服务位于其他目录").into());
            }
            service.change_config(&info)?;
            service
        }
        _ => return Err(io::Error::other("请先停止服务").into()),
    };
    if start_now {
        start_service(&service)?;
    }
    Ok(())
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

fn start_service(service: &Service) -> Result<()> {
    service.start::<&str>(&[])?;
    wait(service, ServiceState::Running)
}

pub fn start() -> Result<()> {
    let _setup = SetupLock::acquire()?;
    start_service(&open(ServiceAccess::START)?)
}

pub fn uninstall() -> Result<()> {
    let _setup = SetupLock::acquire()?;
    if state()? == State::Missing {
        return Ok(());
    }
    let dir = installed_directory()?;
    let service = open(ServiceAccess::STOP | ServiceAccess::DELETE | ServiceAccess::QUERY_CONFIG)?;
    if !matches_service(&service.query_config()?.executable_path, &dir) {
        return Err(io::Error::other("服务路径与安装目录不匹配").into());
    }
    if service.query_status()?.current_state != ServiceState::Stopped {
        service.stop()?;
        wait(&service, ServiceState::Stopped)?;
    }
    service.delete()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_manage_the_exact_installed_service_command() {
        let dir = Path::new(r"D:\工具 Suite");
        assert!(matches_service(
            Path::new(r#""D:\工具 Suite\mdc-desktop.exe" --service"#),
            dir
        ));
        assert!(matches_service(
            Path::new(r"D:\Apps\mdc-desktop.exe --service"),
            Path::new(r"D:\Apps")
        ));
        for other in [
            r#""D:\工具 Suite\mdc-desktop.exe""#,
            r#""D:\工具 Suite\mdc-desktop.exe" --service extra"#,
            r#""D:\Other\mdc-desktop.exe" --service"#,
        ] {
            assert!(!matches_service(Path::new(other), dir));
        }
    }

    #[test]
    fn scm_launches_the_shared_executable_in_the_selected_directory() {
        let dir = Path::new(r"D:\应用 程序\MyDeviceCenter");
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
