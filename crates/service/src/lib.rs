//! Hardware service and local IPC for MyDeviceCenter.
#![cfg(windows)]

mod host;
mod install;
pub mod lighting;
mod output;
pub mod pipe;

pub use host::dispatch;
pub use install::{install, installed_directory, start, uninstall};

use lighting::{Command, Status};
use mdc_core::board::{FanConfig, Report};
use serde::{Deserialize, Serialize};
use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use windows_service::{
    service::{ServiceAccess, ServiceState},
    service_manager::{ServiceManager, ServiceManagerAccess},
};
use windows_sys::Win32::Foundation::ERROR_SERVICE_DOES_NOT_EXIST;

pub const NAME: &str = "MyDeviceCenter";
pub const SERVICE_ARG: &str = "--service";
pub const BOARD: &str = r"\\.\pipe\MyDeviceCenter.Board.v1";
pub const LIGHTS: &str = r"\\.\pipe\MyDeviceCenter.Lights.v1";

#[derive(Debug, Serialize, Deserialize)]
pub struct BoardFrame {
    pub report: Report,
    #[serde(default)]
    pub config_save_failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<FanConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BoardReply {
    #[default]
    Keep,
    SetConfig(FanConfig),
}

fn module_path(name: &str) -> io::Result<std::path::PathBuf> {
    let path = std::env::current_exe()?
        .with_file_name("modules")
        .join(name);
    if !path.is_file() {
        return Err(io::Error::other(format!(
            "服务缺少 {name}，请重新运行安装包"
        )));
    }
    Ok(path)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Missing,
    Stopped,
    Pending,
    Running(u32),
}

pub fn state() -> io::Result<State> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(io::Error::other)?;
    let service = match manager.open_service(NAME, ServiceAccess::QUERY_STATUS) {
        Ok(s) => s,
        Err(windows_service::Error::Winapi(e))
            if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST as i32) =>
        {
            return Ok(State::Missing);
        }
        Err(e) => return Err(io::Error::other(e)),
    };
    let info = service.query_status().map_err(io::Error::other)?;
    Ok(match (info.current_state, info.process_id) {
        (ServiceState::Stopped, _) => State::Stopped,
        (ServiceState::Running, Some(pid)) if pid != 0 => State::Running(pid),
        _ => State::Pending,
    })
}

pub fn monitor(
    active: &AtomicBool,
    publish: impl FnMut(BoardFrame) -> Option<BoardReply>,
) -> io::Result<()> {
    monitor_pipe(pipe::connect(BOARD)?, active, publish)
}

fn monitor_pipe(
    mut peer: pipe::Pipe,
    active: &AtomicBool,
    mut publish: impl FnMut(BoardFrame) -> Option<BoardReply>,
) -> io::Result<()> {
    if !active.load(Ordering::Acquire) {
        return Ok(());
    }
    peer.send(&"monitor")?;
    while active.load(Ordering::Acquire) {
        let frame: Result<BoardFrame, String> =
            peer.receive(262144, Duration::from_secs(20), active)?;
        let Some(reply) = publish(frame.map_err(io::Error::other)?) else {
            break;
        };
        if !active.load(Ordering::Acquire) {
            break;
        }
        peer.send(&reply)?;
    }
    Ok(())
}

pub fn lights(command: Command) -> io::Result<Status> {
    lights_pipe(pipe::connect(LIGHTS)?, command)
}

fn lights_pipe(mut peer: pipe::Pipe, command: Command) -> io::Result<Status> {
    peer.send(&command)?;
    let status = peer.receive(16384, Duration::from_secs(3), &AtomicBool::new(true))?;
    peer.send(&())?;
    Ok(status)
}

pub fn serve_lights(
    peer: &mut pipe::Pipe,
    running: &AtomicBool,
    handle: impl FnOnce(Command) -> io::Result<Status>,
) -> io::Result<()> {
    // A full 92-key Logitech per-key canvas JSON uses ~900 bytes plus command framing.
    let command = peer.receive(2048, Duration::from_secs(2), running)?;
    peer.send(&handle(command)?)?;
    // Wait until the client has read the response before resetting the pipe.
    peer.receive::<()>(4, Duration::from_secs(2), running)
}

pub fn serve_monitor(
    peer: &mut pipe::Pipe,
    running: &AtomicBool,
    collect: impl FnOnce(&mut dyn FnMut(BoardFrame) -> Option<BoardReply>) -> io::Result<()>,
) -> io::Result<()> {
    let hello: String = peer.receive(32, Duration::from_secs(2), running)?;
    if hello != "monitor" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut connected = true;
    let mut failure = None;
    let result = collect(&mut |frame| {
        if !connected || !running.load(Ordering::Acquire) {
            return None;
        }
        if let Err(e) = &frame.report.sensors {
            failure = Some(e.clone());
            return None;
        }
        let reply: io::Result<BoardReply> = peer
            .send(&Ok::<_, String>(&frame))
            .and_then(|()| peer.receive(32768, Duration::from_secs(3), running));
        connected = reply.is_ok();
        reply.ok()
    });
    if connected {
        let message = result
            .err()
            .map(|e| e.to_string())
            .or(failure)
            .unwrap_or_else(|| "主板采集已结束".into());
        peer.send(&Err::<(), _>(message))?;
        let _ = peer.receive::<()>(4, Duration::from_secs(1), running);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{process, sync::mpsc, thread};

    fn sample() -> Report {
        let json = r#"{
            "fan_type":0,
            "fan_policy":{"Ok":{"error_code":0,"mode":"PWM","low_limit":200,"profile":"STANDARD","source":null}},
            "sensors":{"Ok":{"elevated":true,"cpu_package_c":51,"motherboard":"Board","channels":[]}}
        }"#;
        let input = std::env::var_os("MDC_TEST_REPORT")
            .map(|p| std::fs::read_to_string(p).unwrap())
            .unwrap_or_else(|| json.into());
        serde_json::from_str(input.trim_start_matches('\u{feff}')).unwrap()
    }

    #[test]
    fn monitor_only_samples_during_a_session_and_accepts_reconnect() {
        let name = format!(r"\\.\pipe\MdcTestBoard-{}", process::id());
        let mut server = pipe::Pipe::create(&name).unwrap();
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let running = AtomicBool::new(true);
            let mut sessions = 0;
            server
                .listen(&running, |peer| {
                    serve_monitor(peer, &running, |publish| {
                        sessions += 1;
                        let frame = BoardFrame {
                            report: sample(),
                            config_save_failed: false,
                            config: None,
                        };
                        assert_eq!(publish(frame), Some(BoardReply::Keep));
                        let frame2 = BoardFrame {
                            report: sample(),
                            config_save_failed: true,
                            config: None,
                        };
                        assert_eq!(publish(frame2), None);
                        tx.send(sessions).unwrap();
                        if sessions == 2 {
                            running.store(false, Ordering::Release);
                        }
                        Ok(())
                    })
                })
                .unwrap();
        });
        // An unrelated command, including a lighting query, must not start board::watch.
        let mut bad = pipe::open(&name, process::id()).unwrap();
        bad.send(&Command::Status).unwrap();
        drop(bad);
        assert!(rx.recv_timeout(Duration::from_millis(160)).is_err());
        for session in 1..=2 {
            let mut count = 0;
            let expected = serde_json::to_value(sample()).unwrap();
            monitor_pipe(
                pipe::open(&name, process::id()).unwrap(),
                &AtomicBool::new(true),
                |frame| {
                    assert_eq!(serde_json::to_value(frame.report).unwrap(), expected);
                    assert_eq!(frame.config_save_failed, count == 1);
                    count += 1;
                    (count < 2).then_some(BoardReply::Keep)
                },
            )
            .unwrap();
            assert_eq!(count, 2);
            assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), session);
        }
        handle.join().unwrap();
    }

    #[test]
    fn lighting_status_survives_client_disconnect_and_stop() {
        let name = format!(r"\\.\pipe\MdcTestLights-{}", process::id());
        let mut server = pipe::Pipe::create(&name).unwrap();
        let handle = thread::spawn(move || {
            let running = AtomicBool::new(true);
            let mut playing = false;
            server
                .listen(&running, |peer| {
                    let result = serve_lights(peer, &running, |cmd| {
                        match cmd {
                            Command::Apply(_, e) | Command::ApplySync(_, e) => {
                                assert_eq!(e.mode, 4);
                                playing = true;
                            }
                            Command::PerKey(colors) => {
                                assert_eq!(colors, vec![0xffffff; mdc_core::rgb::TKL_KEYS]);
                                playing = true;
                            }
                            Command::Status => assert!(playing),
                            Command::Probe => panic!("unexpected discovery in playback test"),
                            Command::Stop => {
                                playing = false;
                            }
                            Command::CherryApply(_)
                            | Command::CherryStop
                            | Command::CherryRefresh
                            | Command::LogitechApply(_)
                            | Command::LogitechStop
                            | Command::LogitechRelease
                            | Command::LogitechRefresh => {}
                        }
                        Ok(Status {
                            devices: Default::default(),
                            running: playing,
                            note: "灯效".into(),
                            ..Status::default()
                        })
                    });
                    if !playing {
                        running.store(false, Ordering::Release);
                    }
                    result
                })
                .unwrap();
        });
        let request = |cmd| lights_pipe(pipe::open(&name, process::id()).unwrap(), cmd).unwrap();
        let targets = lighting::Targets {
            keyboard: false,
            logitech: false,
            memory: false,
            strips: true,
            header: 0,
            leds: 20,
        };
        assert!(
            request(Command::Apply(
                targets,
                lighting::Effect {
                    mode: 4,
                    ..Default::default()
                }
            ))
            .running
        );
        assert!(request(Command::Status).running);
        assert!(request(Command::PerKey(vec![0xffffff; mdc_core::rgb::TKL_KEYS])).running);
        assert!(!request(Command::Stop).running);
        handle.join().unwrap();
    }

    #[test]
    fn stalled_peer_times_out_and_oversized_messages_are_rejected() {
        let name = format!(r"\\.\pipe\MdcTestBounds-{}", process::id());
        let mut server = pipe::Pipe::create(&name).unwrap();
        let mut peer = pipe::open(&name, process::id()).unwrap();
        let running = AtomicBool::new(true);
        server
            .listen(&running, |pipe| {
                assert_eq!(
                    pipe.receive::<String>(32, Duration::from_millis(60), &running)
                        .unwrap_err()
                        .kind(),
                    io::ErrorKind::TimedOut
                );
                peer.send(&"x".repeat(1024)).unwrap();
                assert!(
                    pipe.receive::<String>(32, Duration::from_secs(1), &running)
                        .is_err()
                );
                running.store(false, Ordering::Release);
                Ok(())
            })
            .unwrap();
    }
}
