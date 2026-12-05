use crate::{BOARD, BoardFrame, BoardReply, LIGHTS, NAME, pipe::Pipe};
use mdc_core::board::{self, FanCommand, FanConfig, Report};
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
        ServiceControl, ServiceControlAccept, ServiceExitCode, ServiceState, ServiceStatus,
        ServiceType,
    },
    service_control_handler::{self, ServiceControlHandlerResult},
    service_dispatcher,
};

static RUNNING: AtomicBool = AtomicBool::new(true);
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
        controls_accepted: ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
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
    config_persisted: bool,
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
    fn load() -> Self {
        let loaded = board::service_config_path().and_then(|p| board::load_config(&p));
        let (config, config_persisted, config_seq) = match loaded {
            Some(cfg) => (cfg, true, 1),
            None => (FanConfig::default(), false, 0),
        };
        Self {
            state: Mutex::new(HubState {
                config,
                config_persisted,
                config_seq,
                seq: 0,
                latest: None,
                client_connected: false,
            }),
            changed: Condvar::new(),
        }
    }

    fn set_config(&self, mut cfg: FanConfig) -> u64 {
        cfg.sanitize();
        if let Some(path) = board::service_config_path() {
            let _ = board::save_config(&path, &cfg);
        }
        let mut st = self.state.lock().unwrap();
        st.config = cfg;
        st.config_persisted = true;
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

fn collector_loop(hub: &BoardHub) {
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
        let package = match crate::component("LibreHardwareMonitor-0.9.6.zip") {
            Ok(path) => path,
            Err(e) => {
                hub.publish(Err(e.to_string()));
                sleep_while_running(Duration::from_secs(2));
                continue;
            }
        };
        let result = board::watch(&package, |report| {
            hub.publish(Ok(report.clone()));
            if !RUNNING.load(Ordering::Acquire) {
                return None;
            }
            let st = hub.state.lock().unwrap();
            if !st.client_connected && !st.config.is_active() {
                return None;
            }
            let cmd = match &report.sensors {
                Ok(sensors) => st
                    .config
                    .evaluate(sensors, None)
                    .validate(sensors)
                    .unwrap_or(FanCommand::Automatic),
                Err(_) => FanCommand::Automatic,
            };
            Some(cmd)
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
    let hub = BoardHub::load();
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
        let mut output = crate::output::Player::default();
        let result = lights.listen(&RUNNING, |peer| {
            crate::serve_lights(peer, &RUNNING, |command| output.command(command))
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
    let _guard = ClientGuard::acquire(hub);
    crate::serve_monitor(peer, &RUNNING, |publish| {
        let mut last_seq = 0u64;
        let mut sent_config_seq = 0u64;
        let mut first = true;
        while RUNNING.load(Ordering::Acquire) {
            let deadline = Instant::now() + Duration::from_secs(20);
            let (seq, item, config, config_seq) = {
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
                let config = (st.config_persisted && (first || sent_config_seq != st.config_seq))
                    .then(|| st.config.clone());
                (st.seq, item, config, st.config_seq)
            };
            last_seq = seq;
            first = false;
            sent_config_seq = config_seq;
            let report = item.map_err(io::Error::other)?;
            let Some(reply) = publish(BoardFrame { report, config }) else {
                break;
            };
            if let BoardReply::SetConfig(cfg) = reply {
                sent_config_seq = hub.set_config(cfg);
            }
        }
        Ok(())
    })
}
