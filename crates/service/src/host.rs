use crate::{BOARD, BoardFrame, BoardReply, LIGHTS, NAME, pipe::Pipe};
use mdc_core::{
    NvmlTempReader,
    board::{self, Channel, CollectMode, FanCommand, FanConfig, Report, Sensors, WatchTick},
};
use std::{
    ffi::OsString,
    io,
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use windows_service::{
    define_windows_service,
    service::{
        PowerEventParam, ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState,
        ServiceStatus, ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult},
    service_dispatcher,
};

static RUNNING: AtomicBool = AtomicBool::new(true);
static RESUMED: AtomicBool = AtomicBool::new(false);
define_windows_service!(service_main, entry);

pub fn dispatch() -> windows_service::Result<()> {
    service_dispatcher::start(NAME, service_main)
}

fn entry(_: Vec<OsString>) {
    let Ok(handle) = service_control_handler::register(NAME, |event| {
        match event {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                RUNNING.store(false, Ordering::Release)
            }
            ServiceControl::PowerEvent(
                PowerEventParam::ResumeAutomatic
                | PowerEventParam::ResumeSuspend
                | PowerEventParam::ResumeCritical,
            ) => RESUMED.store(true, Ordering::Release),
            ServiceControl::PowerEvent(_) => {}
            ServiceControl::Interrogate => {}
            _ => return ServiceControlHandlerResult::NotImplemented,
        }
        ServiceControlHandlerResult::NoError
    }) else {
        return;
    };
    let mut status = ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: ServiceState::Running,
        controls_accepted: ServiceControlAccept::STOP
            | ServiceControlAccept::SHUTDOWN
            | ServiceControlAccept::POWER_EVENT,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::ZERO,
        process_id: None,
    };
    let result = serve(|| {
        handle
            .set_service_status(status.clone())
            .map_err(io::Error::other)
    });
    status.current_state = ServiceState::Stopped;
    status.controls_accepted = ServiceControlAccept::empty();
    if result.is_err() {
        status.exit_code = ServiceExitCode::ServiceSpecific(1);
    }
    let _ = handle.set_service_status(status);
}

struct HubState {
    config: FanConfig,
    config_save_failed: bool,
    config_seq: u64,
    seq: u64,
    latest: Option<Result<Report, String>>,
    client_connected: bool,
}

struct BoardHub {
    state: Mutex<HubState>,
    changed: Condvar,
}

impl BoardHub {
    fn load(path: Option<&std::path::Path>) -> Self {
        Self::load_with_dir_status(path, Ok(()))
    }

    fn load_with_dir_status(path: Option<&std::path::Path>, dir_status: io::Result<()>) -> Self {
        let dir_ok = dir_status.is_ok();
        let loaded = if dir_ok {
            path.and_then(board::load_config)
        } else {
            None
        };
        Self {
            state: Mutex::new(HubState {
                config_seq: u64::from(loaded.is_some()),
                config: loaded.unwrap_or_default(),
                config_save_failed: !dir_ok,
                seq: 0,
                latest: None,
                client_connected: false,
            }),
            changed: Condvar::new(),
        }
    }

    fn set_config(&self, mut cfg: FanConfig, path: Option<&std::path::Path>) -> u64 {
        cfg.sanitize();
        let saved = path.is_some_and(|p| board::save_config(p, &cfg).is_ok());
        let mut st = self.state.lock().unwrap();
        // Always honor a request to release control, even if the disk is full.
        st.config = cfg;
        st.config_save_failed = !saved;
        st.config_seq += 1;
        let seq = st.config_seq;
        self.changed.notify_all();
        seq
    }

    fn publish(&self, item: Result<Report, String>) {
        let mut st = self.state.lock().unwrap();
        st.seq += 1;
        st.latest = Some(item);
        self.changed.notify_all();
    }

    fn should_collect(&self) -> bool {
        let st = self.state.lock().unwrap();
        st.client_connected || st.config.is_active()
    }
}

struct ClientGuard<'a>(&'a BoardHub);

impl<'a> ClientGuard<'a> {
    fn acquire(hub: &'a BoardHub) -> Self {
        let mut st = hub.state.lock().unwrap();
        st.client_connected = true;
        hub.changed.notify_all();
        Self(hub)
    }
}

impl Drop for ClientGuard<'_> {
    fn drop(&mut self) {
        let mut st = self.0.state.lock().unwrap();
        st.client_connected = false;
        self.0.changed.notify_all();
    }
}

fn compute_collect_mode(
    ui_connected: bool,
    config: &FanConfig,
    motherboard: Option<&str>,
    nvml_healthy: bool,
) -> CollectMode {
    if ui_connected {
        return CollectMode::full();
    }
    let fan_needs_gpu = config.needs_gpu_temp(motherboard);
    CollectMode {
        ui_connected: false,
        gpu_needed: fan_needs_gpu && !nvml_healthy,
        memory_needed: false,
    }
}

/// Lazily compensate missing LHM GPU temperature with native NVML whenever fan control needs
/// GPU temperature (both headless NVIDIA fast path and UI-reconnect transition ticks).
/// Guarantees zero NVML calls when CPU-only or when LHM already reported GPU temperature, and
/// at most one NVML call per tick when needed.
fn apply_nvml_fallback(
    sensors: &mut Sensors,
    fan_needs_gpu: bool,
    read_nvml: impl FnOnce() -> Option<(String, f32)>,
) -> (Option<f32>, bool) {
    if !fan_needs_gpu || sensors.gpu_temp_c().is_some() {
        return (None, true);
    }
    match read_nvml() {
        Some((gpu_name, temp_c)) => {
            sensors.channels.push(Channel {
                chip: gpu_name,
                id: "/gpu-nvidia/0/temperature/0".into(),
                name: "GPU Core".into(),
                unit: "C".into(),
                value: temp_c,
            });
            (Some(temp_c), true)
        }
        None => (None, false),
    }
}

fn collector_loop(hub: &BoardHub) {
    let nvml = NvmlTempReader::init();
    while RUNNING.load(Ordering::Acquire) {
        {
            let mut st = hub.state.lock().unwrap();
            while RUNNING.load(Ordering::Acquire) && !st.client_connected && !st.config.is_active()
            {
                let (guard, _) = hub
                    .changed
                    .wait_timeout(st, Duration::from_millis(100))
                    .unwrap();
                st = guard;
            }
        }
        if !RUNNING.load(Ordering::Acquire) {
            break;
        }
        let libs = match std::env::current_exe() {
            Ok(path) => path.with_file_name("libs"),
            Err(e) => {
                hub.publish(Err(e.to_string()));
                sleep_while_running(Duration::from_secs(2));
                continue;
            }
        };
        let nvml_healthy = AtomicBool::new(nvml.is_some());
        let current_mode = || {
            let st = hub.state.lock().unwrap();
            let board = st
                .latest
                .as_ref()
                .and_then(|r| r.as_ref().ok())
                .and_then(|r| r.sensors.as_ref().ok())
                .map(|s| s.motherboard.as_str());
            compute_collect_mode(
                st.client_connected,
                &st.config,
                board,
                nvml_healthy.load(Ordering::Acquire),
            )
        };
        let result = board::watch(&libs, current_mode, |report| {
            let config = hub.state.lock().unwrap().config.clone();
            let mut gpu_fallback_c = None;
            if let Ok(sensors) = &mut report.sensors {
                let fan_needs_gpu = config.needs_gpu_temp(Some(&sensors.motherboard));
                if let Some(reader) = &nvml {
                    let (fallback, ok) =
                        apply_nvml_fallback(sensors, fan_needs_gpu, || reader.max_temp_c());
                    gpu_fallback_c = fallback;
                    if !ok {
                        nvml_healthy.store(false, Ordering::Release);
                    }
                }
            }
            hub.publish(Ok(report.clone()));
            if !RUNNING.load(Ordering::Acquire) {
                return None;
            }
            let st = hub.state.lock().unwrap();
            if !st.client_connected && !st.config.is_active() {
                return None;
            }
            let board = report.sensors.as_ref().ok().map(|s| s.motherboard.as_str());
            let cmd = match &report.sensors {
                Ok(sensors) => st
                    .config
                    .evaluate(sensors, gpu_fallback_c)
                    .validate(sensors)
                    .unwrap_or(FanCommand::Automatic),
                Err(_) => FanCommand::Automatic,
            };
            let mode = compute_collect_mode(
                st.client_connected,
                &st.config,
                board,
                nvml_healthy.load(Ordering::Acquire),
            );
            Some(WatchTick { command: cmd, mode })
        });
        if let Err(e) = result {
            hub.publish(Err(e.to_string()));
        }
        if RUNNING.load(Ordering::Acquire) && hub.should_collect() {
            sleep_while_running(Duration::from_secs(2));
        }
    }
}

fn sleep_while_running(total: Duration) {
    let deadline = Instant::now() + total;
    while RUNNING.load(Ordering::Acquire) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }
}

fn serve(ready: impl FnOnce() -> io::Result<()>) -> io::Result<()> {
    let mut board = Pipe::create(BOARD)?;
    let mut lights = Pipe::create(LIGHTS)?;
    // Ensure the machine config directory and whitelisted files have a protected ACL
    // before auto-loading persisted configs. On failure, keep the service alive so the
    // UI can connect and inspect the warning, but skip auto-loading untrusted configs.
    let (hub, mut output) = match mdc_core::config::ensure_service_config_dir() {
        Ok(_) => (
            BoardHub::load(board::service_config_path().as_deref()),
            crate::output::Player::load(crate::lighting::service_config_path()),
        ),
        Err(err) => {
            eprintln!("MyDeviceCenter config directory check failed: {err}");
            let reason = err.to_string();
            (
                BoardHub::load_with_dir_status(board::service_config_path().as_deref(), Err(err)),
                crate::output::Player::load_untrusted(
                    crate::lighting::service_config_path(),
                    &reason,
                ),
            )
        }
    };
    ready()?;
    thread::scope(|scope| {
        // The fan controller runs in the service whenever a client is connected
        // or a persisted fan profile/curve is active, surviving window close.
        let collector = scope.spawn(|| collector_loop(&hub));
        let monitor = scope.spawn(|| {
            let result = board.listen(&RUNNING, |peer| monitor_session(peer, &hub));
            RUNNING.store(false, Ordering::Release);
            hub.changed.notify_all();
            result
        });
        // The lighting job belongs to the service, independent of either pipe connection.
        output.apply_saved();
        output.start_watcher();
        let result = lights.listen_with_poll(&RUNNING, |peer| {
            if let Some(peer) = peer {
                crate::serve_lights(peer, &RUNNING, |command| output.command(command))
            } else {
                output.poll_board_restore(Instant::now(), RESUMED.swap(false, Ordering::AcqRel));
                Ok(())
            }
        });
        RUNNING.store(false, Ordering::Release);
        hub.changed.notify_all();
        let _ = collector.join();
        monitor
            .join()
            .map_err(|_| io::Error::other("Monitor thread failed"))??;
        result
    })
}

fn monitor_session(peer: &mut Pipe, hub: &BoardHub) -> io::Result<()> {
    crate::serve_monitor(peer, &RUNNING, |publish| {
        // A previous session may have left a stale sample or collector error.
        let mut last_seq = hub.state.lock().unwrap().seq;
        let _guard = ClientGuard::acquire(hub);
        let mut sent_config_seq = 0u64;
        let mut first = true;
        while RUNNING.load(Ordering::Acquire) {
            let deadline = Instant::now() + Duration::from_secs(20);
            let (seq, item, config, config_seq, config_save_failed) = {
                let mut st = hub.state.lock().unwrap();
                while RUNNING.load(Ordering::Acquire) && st.seq == last_seq {
                    if Instant::now() >= deadline {
                        return Err(io::Error::from(io::ErrorKind::TimedOut));
                    }
                    let (guard, _) = hub
                        .changed
                        .wait_timeout(st, Duration::from_millis(100))
                        .unwrap();
                    st = guard;
                }
                if !RUNNING.load(Ordering::Acquire) {
                    break;
                }
                let item = st
                    .latest
                    .clone()
                    .ok_or_else(|| io::Error::other("主板采集尚未就绪"))?;
                let config = (first || sent_config_seq != st.config_seq).then(|| st.config.clone());
                (st.seq, item, config, st.config_seq, st.config_save_failed)
            };
            last_seq = seq;
            first = false;
            sent_config_seq = config_seq;
            let report = item.map_err(io::Error::other)?;
            let Some(reply) = publish(BoardFrame {
                report,
                config,
                config_save_failed,
            }) else {
                break;
            };
            if let BoardReply::SetConfig(cfg) = reply {
                sent_config_seq = hub.set_config(cfg, board::service_config_path().as_deref());
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_save_still_releases_fans_and_warns_until_saved() {
        let path = std::env::temp_dir().join(format!("mdc-hub-{}.json", std::process::id()));
        let hub = BoardHub::load(None);
        hub.set_config(
            FanConfig {
                all_active: true,
                ..Default::default()
            },
            Some(&path),
        );
        let restarted = BoardHub::load(Some(&path));
        assert!(restarted.should_collect());
        restarted.set_config(FanConfig::default(), None);
        assert!(!restarted.should_collect());
        assert!(restarted.state.lock().unwrap().config_save_failed);
        restarted.set_config(FanConfig::default(), Some(&path));
        assert!(!restarted.state.lock().unwrap().config_save_failed);
        assert!(!BoardHub::load(Some(&path)).should_collect());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn failed_config_dir_check_skips_auto_loading_and_flags_warning() {
        let path =
            std::env::temp_dir().join(format!("mdc-hub-untrusted-{}.json", std::process::id()));
        board::save_config(
            &path,
            &FanConfig {
                all_active: true,
                ..Default::default()
            },
        )
        .unwrap();
        let hub = BoardHub::load_with_dir_status(
            Some(&path),
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "配置目录所有者不受信任",
            )),
        );
        assert!(!hub.should_collect());
        assert!(hub.state.lock().unwrap().config_save_failed);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn collect_mode_gates_gpu_and_memory_polling_by_ui_config_and_nvml() {
        let mut cfg = FanConfig::default();
        // Headless without GPU source: both GPU and Memory disabled.
        assert_eq!(
            compute_collect_mode(false, &cfg, Some("ASUS TX GAMING B860M WIFI"), true),
            CollectMode {
                ui_connected: false,
                gpu_needed: false,
                memory_needed: false,
            }
        );
        // Headless with GPU source + healthy NVML: LHM GPU stays disabled immediately (no probe).
        cfg.controlled.insert(0);
        cfg.channels[0].sources = [true, true, false];
        assert_eq!(
            compute_collect_mode(false, &cfg, Some("ASUS TX GAMING B860M WIFI"), true),
            CollectMode {
                ui_connected: false,
                gpu_needed: false,
                memory_needed: false,
            }
        );
        // Headless with GPU source + no NVML (AMD/Intel dGPU or iGPU-only): LHM GPU enabled.
        assert_eq!(
            compute_collect_mode(false, &cfg, Some("ASUS TX GAMING B860M WIFI"), false),
            CollectMode {
                ui_connected: false,
                gpu_needed: true,
                memory_needed: false,
            }
        );
        // UI connected: full collection enabled.
        assert_eq!(
            compute_collect_mode(true, &cfg, Some("ASUS TX GAMING B860M WIFI"), true),
            CollectMode::full()
        );
    }

    #[test]
    fn nvml_fallback_is_lazy_handles_ui_reconnect_and_reports_runtime_failure() {
        let make_headless = || -> Sensors {
            serde_json::from_value(serde_json::json!({
                "motherboard": "ASUS TX GAMING B860M WIFI",
                "elevated": true,
                "cpu_package_c": 40.0,
                "controls": [0],
                "channels": [
                    {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/0","name":"Chassis Fan 1","unit":"RPM","value":800.0}
                ]
            }))
            .unwrap()
        };

        // 1. Headless CPU-only fan control: 0 NVML calls.
        let mut calls = 0usize;
        let mut s = make_headless();
        let (fb, ok) = apply_nvml_fallback(&mut s, false, || {
            calls += 1;
            Some(("RTX 4090".into(), 70.0))
        });
        assert_eq!(calls, 0);
        assert_eq!((fb, ok), (None, true));

        // 2. Headless NVML GPU fan control & UI-reconnect transition tick: exactly 1 NVML call.
        let mut s = make_headless();
        let (fb, ok) = apply_nvml_fallback(&mut s, true, || {
            calls += 1;
            Some(("RTX 4090".into(), 70.0))
        });
        assert_eq!(calls, 1);
        assert_eq!((fb, ok), (Some(70.0), true));
        assert_eq!(s.gpu_temp_c(), Some(70.0));
        let mut cfg = FanConfig {
            mode: 0,
            ..Default::default()
        };
        cfg.controlled.insert(0);
        cfg.channels[0].sources = [false, true, false];
        cfg.channels[0].rise = 0;
        cfg.channels[0].fall = 0;
        assert_eq!(cfg.evaluate(&s, fb), FanCommand::Duties(vec![[0, 51]]));

        // 3. UI connected with LHM GPU already present: 0 additional NVML calls.
        let mut with_lhm_gpu: Sensors = serde_json::from_value(serde_json::json!({
            "motherboard": "ASUS TX GAMING B860M WIFI",
            "elevated": true,
            "cpu_package_c": 40.0,
            "controls": [0],
            "channels": [
                {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/0","name":"Chassis Fan 1","unit":"RPM","value":800.0},
                {"chip":"NVIDIA RTX","id":"/gpu-nvidia/0/temperature/0","name":"GPU Core","unit":"C","value":62.0}
            ]
        }))
        .unwrap();
        let (fb, ok) = apply_nvml_fallback(&mut with_lhm_gpu, true, || {
            calls += 1;
            Some(("RTX 4090".into(), 62.0))
        });
        assert_eq!(calls, 1);
        assert_eq!((fb, ok), (None, true));

        // 4. Runtime NVML read failure reports ok == false so collector falls back to LHM GPU.
        let mut s = make_headless();
        let (fb, ok) = apply_nvml_fallback(&mut s, true, || None);
        assert_eq!((fb, ok), (None, false));
    }
}
