//! The normal process owns the pipe. The elevated peer accepts only a bounded
//! six-byte response with one fan request and an optional one-shot RGB color.
use mdc_core::board::{self, FanCommand, Report};
use mdc_core::dram::{self, Color};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::windows::{
    ffi::OsStrExt,
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle},
};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
    },
    System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId, PIPE_NOWAIT,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_WAIT, PeekNamedPipe, SetNamedPipeHandleState,
    },
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_HIDE},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Request {
    pub fan: FanCommand,
    pub color: Option<Color>,
}

impl Request {
    fn encode(self) -> [u8; 6] {
        let [index, duty] = self.fan.encode();
        let [r, g, b] = self.color.map(|c| c.0).unwrap_or_default();
        [index, duty, u8::from(self.color.is_some()), r, g, b]
    }
    fn decode([index, duty, flag, r, g, b]: [u8; 6]) -> Option<Self> {
        let fan = FanCommand::decode([index, duty]).ok()?;
        let color = match flag {
            0 if [r, g, b] == [0; 3] => None,
            1 => Some(Color([r, g, b])),
            _ => return None,
        };
        Some(Self { fan, color })
    }
}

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

/// Exercise the same UAC, IPC and JSON round trip as the application. Never set a fan duty.
pub fn check() -> io::Result<()> {
    let mut count = 0;
    let mut error = String::new();
    connect(&AtomicBool::new(true), |report| {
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
        (count < 2).then_some(Request::default())
    })?;
    if count != 2 {
        return Err(io::Error::other(format!("No second board report: {error}")));
    }
    Ok(())
}

pub fn connect(
    active: &AtomicBool,
    mut publish: impl FnMut(Report) -> Option<Request>,
) -> io::Result<()> {
    exchange(active, &mut publish, |id| {
        let exe = wide(std::env::current_exe()?);
        let args = wide(format!("--board-worker {id}:{}", std::process::id()));
        // SAFETY: both buffers live through ShellExecuteW and are NUL-terminated.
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

        Ok(())
    })
}

fn exchange(
    active: &AtomicBool,
    publish: &mut impl FnMut(Report) -> Option<Request>,
    launch: impl FnOnce(Uuid) -> io::Result<()>,
) -> io::Result<()> {
    let id = Uuid::new_v4();
    let name = wide(pipe_name(id));
    // SAFETY: valid NUL-terminated local name, default DACL, exactly one client.
    let handle = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            4096,
            65536,
            0,
            null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateNamedPipeW returned an owned file handle.
    let pipe = unsafe { File::from_raw_handle(handle) };
    launch(id)?;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        // SAFETY: handle remains owned by pipe throughout the handshake.
        if unsafe { ConnectNamedPipe(handle, null_mut()) } != 0 {
            break;
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error().map(|n| n as u32) {
            Some(ERROR_PIPE_CONNECTED) => break,
            Some(ERROR_PIPE_LISTENING) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50))
            }
            _ => return Err(e),
        }
    }
    // SAFETY: synchronously switch our pipe to blocking byte reads after connect.
    if unsafe { SetNamedPipeHandleState(handle, &PIPE_WAIT, null(), null()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut reader = BufReader::new(pipe);
    while active.load(Ordering::Acquire) {
        let mut line = String::new();
        if reader.by_ref().take(262144).read_line(&mut line)? == 0 {
            break;
        }
        if !line.ends_with('\n') {
            return Err(io::Error::other("主板报告不完整"));
        }
        let Some(command) = publish(serde_json::from_str(&line)?) else {
            break;
        };
        if !active.load(Ordering::Acquire) {
            break;
        }
        reader.get_mut().write_all(&command.encode())?;
    }
    Ok(())
}

pub fn serve(arg: &str) -> io::Result<()> {
    let (id, pid) = arg
        .split_once(':')
        .ok_or_else(|| io::Error::other("Invalid session"))?;
    let id = Uuid::parse_str(id).map_err(io::Error::other)?;
    let expected = pid.parse::<u32>().map_err(io::Error::other)?;
    let mut pipe = open_peer(id, expected)?;
    let archive = resource("target/LibreHardwareMonitor-0.9.6.zip")
        .ok_or_else(|| io::Error::other("Missing LibreHardwareMonitor package"))?;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut busy = false;
    board::watch(&archive, |report| {
        report.dram_result = rx.try_recv().ok();
        if report.dram_result.is_some() {
            busy = false;
        }
        let request = reply(&mut pipe, report)?;
        if let Some(color) = request.color
            && !busy
        {
            busy = true;
            let tx = tx.clone();
            // Keep SMBus latency off the fan heartbeat. No paths or bus addresses cross the pipe.
            std::thread::spawn(move || {
                let result = resource("target/SmbusI801.bin")
                    .ok_or_else(|| {
                        io::Error::other("缺少 SmbusI801.bin，请运行 scripts/prepare-smbus.ps1")
                    })
                    .and_then(|m| dram::apply(&m, color))
                    .map_err(|e| e.to_string());
                let _ = tx.send(result);
            });
        }
        Some(request.fan)
    })
}

fn open_peer(id: Uuid, expected: u32) -> io::Result<File> {
    let pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(pipe_name(id))?;
    let handle = pipe.as_raw_handle();
    let mut peer = 0;
    // SAFETY: pipe is open and peer is writable for the duration of the call.
    if unsafe { GetNamedPipeServerProcessId(handle, &mut peer) } == 0 || peer != expected {
        return Err(io::Error::other("Unexpected board session owner"));
    }
    Ok(pipe)
}

fn reply(pipe: &mut File, report: &Report) -> Option<Request> {
    let handle = pipe.as_raw_handle();
    let mut bytes = serde_json::to_vec(report).ok()?;
    bytes.push(b'\n');
    pipe.write_all(&bytes).ok()?;
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut buf = [0; 6];
    loop {
        let mut available = 0;
        // SAFETY: query only the byte count on this open pipe.
        if unsafe {
            PeekNamedPipe(
                handle,
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
            || Instant::now() >= deadline
        {
            return None;
        }
        if available >= 6 {
            break;
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    pipe.read_exact(&mut buf).ok()?;
    Request::decode(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_is_opt_in_and_never_changes_fan_validation() {
        let r = Request {
            fan: FanCommand::Duty(2, 65),
            color: Some(Color([255, 68, 0])),
        };
        assert_eq!(Request::decode(r.encode()), Some(r));
        assert_eq!(Request::default().encode(), [255, 0, 0, 0, 0, 0]);
        assert_eq!(Request::decode([255, 0, 0, 1, 0, 0]), None);
        assert_eq!(Request::decode([255, 0, 2, 0, 0, 0]), None);
        assert_eq!(Request::decode([1, 3, 1, 255, 68, 0]), None);
    }

    #[test]
    fn two_board_frames_traverse_the_windows_pipe() {
        let mut count = 0;
        let mut peer = None;
        // Developers can replay a local capture without checking any machine details into Git.
        let sample = r#"{
            "fan_type":0,
            "fan_policy":{"Ok":{"error_code":0,"mode":"PWM","low_limit":200,"profile":"STANDARD","source":null}},
            "sensors":{"Ok":{"elevated":true,"cpu_package_c":51,"motherboard":"Board","channels":[]}}
        }"#;
        let input = std::env::var_os("MDC_TEST_REPORT")
            .map(|p| std::fs::read_to_string(p).unwrap())
            .unwrap_or_else(|| sample.into());
        let report: Report = serde_json::from_str(input.trim_start_matches('\u{feff}')).unwrap();
        let expected = serde_json::to_value(&report).unwrap();
        exchange(
            &AtomicBool::new(true),
            &mut |r| {
                assert_eq!(serde_json::to_value(r).unwrap(), expected);
                count += 1;
                (count < 2).then_some(Request::default())
            },
            |id| {
                peer = Some(std::thread::spawn(move || {
                    let mut pipe = open_peer(id, std::process::id()).unwrap();
                    assert_eq!(reply(&mut pipe, &report), Some(Request::default()));
                    assert_eq!(reply(&mut pipe, &report), None);
                }));
                Ok(())
            },
        )
        .unwrap();
        peer.unwrap().join().unwrap();
        assert_eq!(count, 2);
    }
}
