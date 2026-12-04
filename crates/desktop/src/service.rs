use std::{io, sync::atomic::AtomicBool};
pub fn check() -> io::Result<()> {
    let mut count = 0;
    let mut error = String::new();
    mdc_service::monitor(&AtomicBool::new(true), |report| {
        let s = match report.sensors {
            Ok(s) => s,
            Err(e) => {
                error = e;
                return None;
            }
        };
        if !s.elevated {
            error = "Board reader is not elevated".into();
            return None;
        }
        println!(
            "Board sample {}: {} channels, {} controls, CPU {:?}, profile {:?}",
            count + 1,
            s.channels.len(),
            s.controls.len(),
            s.cpu_package_c,
            report
                .fan_policy
                .as_ref()
                .ok()
                .and_then(|p| p.profile.as_deref())
        );
        count += 1;
        (count < 2).then_some(mdc_core::board::FanCommand::Automatic)
    })?;
    if count != 2 {
        return Err(io::Error::other(format!("No second board report: {error}")));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setup {
    Install,
    Start,
    Uninstall,
}

// Only an explicit service management action may request elevation.
pub fn setup(action: Setup) -> io::Result<()> {
    use std::os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    };
    use windows_sys::Win32::{
        Foundation::WAIT_OBJECT_0,
        System::Threading::{GetExitCodeProcess, WaitForSingleObject},
        UI::Shell::{
            SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
        },
    };
    let exe = std::env::current_exe()?.with_file_name("mdc-service.exe");
    if !exe.is_file() {
        return Err(io::Error::other(
            "缺少 mdc-service.exe，请完整解压安装包或运行 scripts/build-desktop.ps1",
        ));
    }
    let path: Vec<_> = exe.as_os_str().encode_wide().chain([0]).collect();
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: windows_sys::w!("runas"),
        lpFile: path.as_ptr(),
        lpParameters: match action {
            Setup::Install => windows_sys::w!("--install"),
            Setup::Start => windows_sys::w!("--start"),
            Setup::Uninstall => windows_sys::w!("--uninstall"),
        },
        ..Default::default()
    };
    // SAFETY: the terminated path and arguments remain live until ShellExecuteExW returns.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.hProcess.is_null() {
        return Err(io::Error::other("未能启动服务管理程序"));
    }
    // SAFETY: SEE_MASK_NOCLOSEPROCESS transfers the returned process handle to us.
    let process = unsafe { OwnedHandle::from_raw_handle(info.hProcess) };
    let mut code = 0;
    // SAFETY: the owned handle is live and the exit-code slot is valid.
    unsafe {
        if WaitForSingleObject(process.as_raw_handle(), 30000) != WAIT_OBJECT_0
            || GetExitCodeProcess(process.as_raw_handle(), &mut code) == 0
            || code != 0
        {
            return Err(io::Error::other("请检查 Windows 服务状态与安装目录"));
        }
    }
    Ok(())
}
