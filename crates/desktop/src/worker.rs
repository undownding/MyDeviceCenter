//! Only the board reader is elevated. The one-way local pipe carries readings,
//! never commands or paths from the UI.
use mdc_core::board::{self, Report};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::FromRawHandle};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_OUTBOUND, SECURITY_IDENTIFICATION,
    },
    System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_NOWAIT, PIPE_REJECT_REMOTE_CLIENTS},
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_HIDE},
};

pub fn resource(relative: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let parent = exe.parent()?;
    // Installed layout first, followed by the Cargo target/{debug,release} layout.
    std::iter::once(parent.join(relative))
        .chain(
            parent
                .parent()
                .and_then(|p| p.parent())
                .map(|p| p.join(relative)),
        )
        .find(|path| path.is_file())
}

fn wide(value: impl AsRef<OsStr>) -> Vec<u16> {
    value.as_ref().encode_wide().chain([0]).collect()
}

fn pipe_name(id: Uuid) -> String {
    format!(r"\\.\pipe\MyDeviceCenter-{id}")
}

pub fn connect(active: &AtomicBool, mut publish: impl FnMut(Report) -> bool) -> io::Result<()> {
    let id = Uuid::new_v4();
    let exe = wide(std::env::current_exe()?);
    let args = wide(format!("--board-worker {id}"));
    // SAFETY: the executable path and numeric argument are owned, NUL-terminated UTF-16.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            windows_sys::w!("runas"),
            exe.as_ptr(),
            args.as_ptr(),
            null(),
            SW_HIDE,
        )
    };
    if result as usize <= 32 {
        return Err(io::Error::other("未获得管理员权限，基础监控继续运行"));
    }
    receive(id, active, &mut publish)
}

fn receive(
    id: Uuid,
    active: &AtomicBool,
    publish: &mut impl FnMut(Report) -> bool,
) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(15);
    let pipe = loop {
        match OpenOptions::new()
            .read(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(pipe_name(id))
        {
            Ok(file) => break file,
            Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(80)),
            Err(e) => return Err(e),
        }
    };
    for line in BufReader::new(pipe).lines() {
        if !active.load(Ordering::Acquire) || !publish(serde_json::from_str(&line?)?) {
            return Ok(());
        }
    }
    Ok(())
}

pub fn serve(arg: &str) -> io::Result<()> {
    let id = Uuid::parse_str(arg).map_err(io::Error::other)?;
    let name = wide(pipe_name(id));
    // SAFETY: valid local name and default security attributes. No client writes.
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65536,
            0,
            0,
            null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful CreateNamedPipeW transferred one owned handle.
    let mut pipe = unsafe { File::from_raw_handle(handle) };
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        // SAFETY: pipe owns this synchronous, non-overlapped handle for this scope.
        if unsafe { ConnectNamedPipe(handle, null_mut()) } != 0 {
            break;
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|n| n as u32) {
            Some(ERROR_PIPE_CONNECTED) => break,
            Some(ERROR_PIPE_LISTENING) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50))
            }
            _ => return Err(error),
        }
    }
    let archive = resource("target/LibreHardwareMonitor-0.9.6.zip")
        .ok_or_else(|| io::Error::other("Missing LibreHardwareMonitor package"))?;
    board::watch(&archive, |report| {
        let Ok(mut bytes) = serde_json::to_vec(report) else {
            return false;
        };
        bytes.push(b'\n');
        pipe.write_all(&bytes).is_ok()
    })
}
