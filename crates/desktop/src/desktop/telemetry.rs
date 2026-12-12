mod hotplug;

use super::*;
use crate::service::Setup;
use async_channel::Sender;
use mdc_service::{
    BoardFrame, BoardReply, State,
    lighting::{CherryConfig, Command, DeviceStatus, Effect, LogitechConfig, Status, Targets},
};
use std::sync::mpsc;
use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;

use mdc_core::{Monitor, Snapshot, board, probe};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

enum Action {
    Setup(Setup),
    Lights(Command),
    Wake,
}

#[derive(Default)]
struct RefreshFlags {
    cherry: AtomicBool,
    logitech: AtomicBool,
    wake_queued: AtomicBool,
}

impl RefreshFlags {
    fn take_command(&self) -> Option<Command> {
        if self.logitech.swap(false, Ordering::AcqRel) {
            Some(Command::LogitechRefresh)
        } else if self.cherry.swap(false, Ordering::AcqRel) {
            Some(Command::CherryRefresh)
        } else {
            None
        }
    }

    fn has_pending(&self) -> bool {
        self.logitech.load(Ordering::Acquire) || self.cherry.load(Ordering::Acquire)
    }
}

fn device_is_live(status: DeviceStatus) -> bool {
    matches!(
        status,
        DeviceStatus::Ready
            | DeviceStatus::Sent
            | DeviceStatus::Verified
            | DeviceStatus::Playing
            | DeviceStatus::Stopped
    )
}

fn keyboard_connected(
    hid: Option<&[probe::HidInterface]>,
    id: &str,
    service: Option<DeviceStatus>,
) -> bool {
    // A service poll can still describe the device before a plug/unplug.
    match hid {
        Some(devices) => devices.iter().any(|h| h.vid_pid == id),
        None => service.is_some_and(device_is_live),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AutoConnect {
    Ready,
    Attempted(u32),
    Paused,
}

impl AutoConnect {
    // Polling must not restart a manually stopped session or loop on a broken board reader.
    fn should_connect(&mut self, state: State) -> bool {
        match state {
            _ if *self == Self::Paused => false,
            State::Missing | State::Stopped => {
                *self = Self::Ready;
                false
            }
            State::Pending => false,
            State::Running(pid) => *self != Self::Attempted(pid),
        }
    }
}

impl Setup {
    fn prompt(state: Option<State>) -> Option<Self> {
        [Self::Install, Self::Start]
            .into_iter()
            .find(|action| action.available(state))
    }

    fn available(self, state: Option<State>) -> bool {
        matches!(
            (self, state),
            (Self::Install, Some(State::Missing))
                | (Self::Start, Some(State::Stopped))
                | (Self::Uninstall, Some(State::Stopped | State::Running(_)))
        )
    }

    fn label(self) -> &'static str {
        match self {
            Self::Install => "安装服务",
            Self::Start => "启动服务",
            Self::Uninstall => "移除服务",
        }
    }
}

enum Event {
    Sample(Box<Snapshot>),
    Probe {
        report: Box<probe::Report>,
        firmware_connected: bool,
    },
    Usb {
        hid: Result<Vec<probe::HidInterface>, String>,
        firmware_connected: bool,
    },
    Error(String),
    Board(Box<BoardFrame>, mpsc::SyncSender<BoardReply>),
    BoardBusy,
    Stopped(String),
    Service(std::io::Result<State>),
    Setup(std::io::Result<()>),
    Lights(std::io::Result<Status>),
    Timeout,
}

pub struct Telemetry {
    pub sample: Option<Box<Snapshot>>,
    pub probe: Option<Box<probe::Report>>,
    pub firmware_connected: bool,
    pub board: Option<Box<board::Report>>,
    pub config_save_failed: bool,
    pub error: Option<String>,
    pub time: String,
    pub note: String,
    pub lighting_note: String,
    pub lighting_running: bool,
    pub lighting_devices: [DeviceStatus; 3],
    pub lighting_config_save_failed: bool,
    pub cherry_running: bool,
    pub cherry_note: String,
    pub cherry_config_save_failed: bool,
    pub cherry_hw: Option<mdc_core::rgb::KeyboardSettings>,
    pub board_layout: Option<mdc_core::rgb::Layout>,
    pub logitech_device: DeviceStatus,
    pub logitech_running: bool,
    pub logitech_note: String,
    pub logitech_config_save_failed: bool,
    pub logitech_hw: Option<mdc_core::rgb::logitech::HardwareState>,
    service: Option<State>,
    setup_pending: Option<Setup>,
    setup_error: Option<String>,
    auto_connect: AutoConnect,
    actions: mpsc::SyncSender<Action>,
    fast_poll: Arc<AtomicBool>,
    refresh: Arc<RefreshFlags>,
    probe_wake: mpsc::Sender<ProbeRequest>,
    _subscriptions: Vec<hotplug::Subscription>,
    active: Arc<AtomicBool>,
    pending: bool,
    waiting_for_board: bool,
    tx: Sender<Event>,
}

impl Drop for Telemetry {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release)
    }
}

#[derive(Default)]
struct LightingDiscovery {
    service: Option<u32>,
}

impl LightingDiscovery {
    fn command(&mut self, pid: Option<u32>, command: Command) -> Command {
        if pid.is_none() {
            self.service = None;
        }
        if pid.is_some() && self.service != pid && matches!(command, Command::Status) {
            Command::Probe
        } else {
            command
        }
    }

    fn replied(&mut self, pid: u32, probing: bool, reply: &std::io::Result<Status>) {
        // A transport failure or active playback has not accepted discovery.
        // Keep retrying on idle polls without replacing explicit user actions.
        if probing && reply.as_ref().is_ok_and(|status| !status.running) {
            self.service = Some(pid);
        }
    }
}

// Serialize actions and polling so an old status cannot overtake an apply/stop reply.
fn service_loop(
    requests: mpsc::Receiver<Action>,
    events: Sender<Event>,
    fast_poll: Arc<AtomicBool>,
    refresh: Arc<RefreshFlags>,
) {
    let mut next = Duration::ZERO;
    let mut discovery = LightingDiscovery::default();
    loop {
        let command = match requests.recv_timeout(next) {
            Ok(Action::Setup(action)) => {
                let result = crate::service::setup(action);
                if events.send_blocking(Event::Setup(result)).is_err() {
                    break;
                }
                next = Duration::ZERO;
                continue;
            }
            Ok(Action::Lights(command)) => command,
            Ok(Action::Wake) => {
                refresh.wake_queued.store(false, Ordering::Release);
                refresh.take_command().unwrap_or(Command::Status)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                refresh.take_command().unwrap_or(Command::Status)
            }
        };
        next = if refresh.has_pending() {
            Duration::ZERO
        } else if fast_poll.load(Ordering::Acquire) {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(2)
        };
        let state = mdc_service::state();
        let pid = match &state {
            Ok(State::Running(pid)) => Some(*pid),
            _ => None,
        };
        let command = discovery.command(pid, command);
        if events.send_blocking(Event::Service(state)).is_err() {
            break;
        }
        if let Some(pid) = pid {
            if !matches!(command, Command::Status) && !refresh.has_pending() {
                next = Duration::from_millis(350);
            }
            let probing = matches!(command, Command::Probe);
            let result = mdc_service::lights(command);
            discovery.replied(pid, probing, &result);
            if events.send_blocking(Event::Lights(result)).is_err() {
                break;
            }
        }
    }
}

fn clock() -> String {
    let mut t = Default::default();
    // SAFETY: GetLocalTime initializes the provided SYSTEMTIME on this thread.
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    format!("{:02}:{:02}:{:02}", t.wHour, t.wMinute, t.wSecond)
}

enum ProbeRequest {
    Full,
    Usb,
}

fn probe_loop(requests: mpsc::Receiver<ProbeRequest>, events: Sender<Event>, smoke: bool) {
    // Serialize both kinds of scans so an older report cannot replace a hotplug result.
    let mut next_full = Instant::now();
    let mut retry = None;
    loop {
        let deadline = retry.unwrap_or(next_full).min(next_full);
        let mut full = false;
        match requests.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // A periodic scan may fall between arrival and the mount check.
                retry = retry.filter(|&at| at > deadline);
            }
            Ok(first) => {
                // Coalesce the interfaces of a composite device. A volume notification
                // can precede drive-letter assignment, so check once more after mounting.
                thread::sleep(Duration::from_millis(120));
                for request in std::iter::once(first).chain(requests.try_iter()) {
                    match request {
                        ProbeRequest::Full => full = true,
                        ProbeRequest::Usb => retry = Some(Instant::now() + Duration::from_secs(1)),
                    }
                }
            }
        }
        let event = if full || Instant::now() >= next_full {
            let report = Box::new(probe::run());
            next_full = Instant::now() + Duration::from_secs(10);
            Event::Probe {
                report,
                firmware_connected: !smoke && firmware::device_connected(),
            }
        } else {
            Event::Usb {
                hid: probe::hid_interfaces().map_err(|e| e.to_string()),
                firmware_connected: !smoke && firmware::device_connected(),
            }
        };
        if events.send_blocking(event).is_err() {
            break;
        }
    }
}

impl Telemetry {
    pub fn start(cx: &mut Context<Desktop>, smoke: bool) -> Self {
        let (tx, rx) = async_channel::bounded(16);
        let (actions, requests) = mpsc::sync_channel(4);
        let fast_poll = Arc::new(AtomicBool::new(false));
        let refresh = Arc::new(RefreshFlags::default());
        let (probe_wake, probe_requests) = mpsc::channel();
        let subscriptions = if smoke {
            Vec::new()
        } else {
            hotplug::subscribe(&probe_wake)
        };
        if !smoke {
            let events = tx.clone();
            let fast = fast_poll.clone();
            let refresh_flags = refresh.clone();
            thread::spawn(move || service_loop(requests, events, fast, refresh_flags));
        }
        let probes = tx.clone();
        thread::spawn(move || probe_loop(probe_requests, probes, smoke));
        let samples = tx.clone();
        thread::spawn(move || {
            let mut monitor = match Monitor::new() {
                Ok(m) => m,
                Err(e) => {
                    let _ = samples.send_blocking(Event::Error(e.to_string()));
                    return;
                }
            };
            loop {
                let start = Instant::now();
                if samples
                    .send_blocking(Event::Sample(Box::new(monitor.snapshot())))
                    .is_err()
                {
                    break;
                }
                thread::sleep(Duration::from_secs(1).saturating_sub(start.elapsed()));
            }
        });
        if smoke {
            let timer = tx.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_secs(25));
                let _ = timer.send_blocking(Event::Timeout);
            });
        }
        cx.spawn(async move |this, cx| {
            let mut count = 0;
            while let Ok(event) = rx.recv().await {
                if !this
                    .update(cx, |ui, cx| {
                        let d = &mut ui.data;
                        match event {
                            Event::Sample(s) => {
                                d.sample = Some(s);
                                d.time = clock();
                                count += 1;
                                if smoke && count == 1 {
                                    ui.devices.open_smoke_editor();
                                    ui.page = Page::Devices;
                                } else if smoke && count >= 2 && ui.last_page == Page::Devices {
                                    ui.page = Page::Firmware;
                                }
                            }
                            Event::Probe {
                                report,
                                firmware_connected,
                            } => {
                                d.probe = Some(report);
                                d.firmware_connected = firmware_connected;
                                d.close_disconnected_overlays(
                                    ui.page,
                                    &mut ui.picker,
                                    &mut ui.drag,
                                );
                            }
                            Event::Usb {
                                hid,
                                firmware_connected,
                            } => {
                                let cherry = d.cherry_connected();
                                let logitech = d.logitech_connected();
                                if let Some(report) = &mut d.probe {
                                    report.hid_interfaces = hid;
                                }
                                d.firmware_connected = firmware_connected;
                                if cherry != d.cherry_connected() {
                                    d.auto_refresh_cherry();
                                }
                                if logitech != d.logitech_connected() {
                                    d.auto_refresh_logitech();
                                }
                                d.close_disconnected_overlays(
                                    ui.page,
                                    &mut ui.picker,
                                    &mut ui.drag,
                                );
                            }
                            Event::Error(err) => d.error = Some(err),
                            Event::Board(mut frame, reply) => {
                                if d.active.load(Ordering::Acquire) {
                                    d.waiting_for_board = false;
                                    if let Ok(sensors) = &mut frame.report.sensors {
                                        sensors.apply_fan_profile();
                                    }
                                    d.board = Some(Box::new(frame.report));
                                    d.config_save_failed = frame.config_save_failed;
                                    ui.fan.sync_from_service(frame.config, d.fan_headers());
                                    let _ = reply.send(ui.fan.take_reply(d));
                                }
                            }
                            Event::BoardBusy => d.waiting_for_board = true,
                            Event::Stopped(note) => {
                                let expected = !d.active.load(Ordering::Acquire)
                                    || d.setup_pending == Some(Setup::Uninstall)
                                    || d.service == Some(State::Missing);
                                d.pending = false;
                                d.waiting_for_board = false;
                                d.active.store(false, Ordering::Release);
                                d.note = if expected {
                                    String::new()
                                } else if !note.is_empty() {
                                    note
                                } else {
                                    d.board
                                        .as_ref()
                                        .and_then(|b| b.sensors.as_ref().err())
                                        .cloned()
                                        .unwrap_or_else(|| "主板采集进程已退出".into())
                                };
                                d.board = None;
                            }
                            Event::Service(state) => {
                                match state {
                                    Ok(state) => {
                                        if d.service != Some(state) {
                                            d.lighting_devices = Default::default();
                                            d.logitech_device = Default::default();
                                        }
                                        d.service = Some(state);
                                        if d.auto_connect.should_connect(state)
                                            && !d.pending
                                            && d.setup_pending.is_none()
                                        {
                                            d.connect();
                                        }
                                    }
                                    Err(e) => {
                                        d.service = None;
                                        d.note = format!("无法查询服务。{e}");
                                    }
                                }
                                if !Setup::Uninstall.available(d.service) {
                                    ui.confirm_remove = false;
                                }
                                if !d.service_running() {
                                    d.lighting_running = false;
                                    d.lighting_note.clear();
                                    d.lighting_devices = Default::default();
                                    d.lighting_config_save_failed = false;
                                    d.cherry_running = false;
                                    d.cherry_note.clear();
                                    d.cherry_config_save_failed = false;
                                    d.cherry_hw = None;
                                    d.board_layout = None;
                                    d.logitech_device = Default::default();
                                    d.logitech_running = false;
                                    d.logitech_note.clear();
                                    d.logitech_config_save_failed = false;
                                    d.logitech_hw = None;
                                    d.close_disconnected_overlays(
                                        ui.page,
                                        &mut ui.picker,
                                        &mut ui.drag,
                                    );
                                }
                            }
                            Event::Setup(result) => {
                                let action = d.setup_pending.take().expect("setup in progress");
                                match result {
                                    Ok(()) => {
                                        d.note.clear();
                                        d.auto_connect = AutoConnect::Ready;
                                        if action == Setup::Uninstall {
                                            d.service = Some(State::Missing);
                                            d.active.store(false, Ordering::Release);
                                        }
                                    }
                                    Err(e) => {
                                        d.setup_error = Some(format!("{}失败。{e}", action.label()))
                                    }
                                }
                            }
                            Event::Lights(result) => match result {
                                Ok(status) => {
                                    let prev_cherry_unavail =
                                        d.lighting_devices[1] == DeviceStatus::Unavailable;
                                    let prev_cherry_live = device_is_live(d.lighting_devices[1]);
                                    let prev_logi_unavail =
                                        d.logitech_device == DeviceStatus::Unavailable;
                                    let prev_logi_live = device_is_live(d.logitech_device);
                                    let next_cherry_unavail =
                                        status.devices[1] == DeviceStatus::Unavailable;
                                    let next_cherry_live = device_is_live(status.devices[1]);
                                    let next_logi_unavail =
                                        status.logitech_device == DeviceStatus::Unavailable;
                                    let next_logi_live = device_is_live(status.logitech_device);
                                    if prev_cherry_unavail != next_cherry_unavail
                                        || prev_cherry_live != next_cherry_live
                                        || prev_logi_unavail != next_logi_unavail
                                        || prev_logi_live != next_logi_live
                                    {
                                        d.wake_probe();
                                    }
                                    d.lighting_running = status.running;
                                    d.lighting_note = status.note;
                                    d.lighting_devices = status.devices;
                                    d.lighting_config_save_failed = status.config_save_failed;
                                    d.cherry_running = status.cherry_running;
                                    d.cherry_note = status.cherry_note;
                                    d.cherry_config_save_failed = status.cherry_config_save_failed;
                                    d.cherry_hw = status.cherry_hw;
                                    d.board_layout = status.board_layout;
                                    d.logitech_device = status.logitech_device;
                                    d.logitech_running = status.logitech_running;
                                    d.logitech_note = status.logitech_note;
                                    d.logitech_config_save_failed =
                                        status.logitech_config_save_failed;
                                    d.logitech_hw = status.logitech_hw;
                                    ui.lights.sync_from_service(status.config);
                                    if let Some(layout) = &d.board_layout {
                                        ui.lights.note_layout(layout);
                                    }
                                    ui.lights.sync_cherry_from_service(
                                        status.cherry_config,
                                        status.cherry_hw,
                                    );
                                    ui.lights.sync_logitech_from_service(status.logitech_config);
                                    d.close_disconnected_overlays(
                                        ui.page,
                                        &mut ui.picker,
                                        &mut ui.drag,
                                    );
                                }
                                Err(e) => {
                                    d.lighting_devices = Default::default();
                                    d.cherry_hw = None;
                                    d.board_layout = None;
                                    d.logitech_device = Default::default();
                                    d.logitech_hw = None;
                                    d.lighting_note = format!("灯光服务通信失败。{e}");
                                    d.cherry_note = d.lighting_note.clone();
                                    d.logitech_note = d.lighting_note.clone();
                                    d.close_disconnected_overlays(
                                        ui.page,
                                        &mut ui.picker,
                                        &mut ui.drag,
                                    );
                                }
                            },
                            Event::Timeout => {
                                eprintln!("Desktop smoke test timed out");
                                std::process::exit(1)
                            }
                        }
                        if smoke
                            && count >= 3
                            && d.probe.is_some()
                            && ui.last_page == Page::Firmware
                        {
                            assert!(d.metrics().iter().all(|group| !group.is_empty()));
                            assert_eq!(ui.devices.count(), 1);
                            println!("Native desktop smoke test passed");
                            cx.quit();
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .is_ok_and(|keep_running| keep_running)
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            sample: None,
            probe: None,
            firmware_connected: false,
            board: None,
            config_save_failed: false,
            error: None,
            time: "--:--:--".into(),
            note: String::new(),
            lighting_note: String::new(),
            lighting_running: false,
            lighting_devices: Default::default(),
            lighting_config_save_failed: false,
            cherry_running: false,
            cherry_note: String::new(),
            cherry_config_save_failed: false,
            cherry_hw: None,
            board_layout: None,
            logitech_device: Default::default(),
            logitech_running: false,
            logitech_note: String::new(),
            logitech_config_save_failed: false,
            logitech_hw: None,
            service: None,
            setup_pending: None,
            setup_error: None,
            auto_connect: AutoConnect::Ready,
            actions,
            fast_poll,
            refresh,
            probe_wake,
            _subscriptions: subscriptions,
            active: Default::default(),
            pending: false,
            waiting_for_board: false,
            tx,
        }
    }
    pub fn service_running(&self) -> bool {
        matches!(self.service, Some(State::Running(_)))
    }

    fn setup(&mut self, action: Setup) {
        if self.setup_pending.is_some() || !action.available(self.service) {
            return;
        }
        if self.actions.try_send(Action::Setup(action)).is_ok() {
            self.setup_pending = Some(action);
            self.setup_error = None;
        } else {
            self.setup_error = Some("服务忙，请稍后重试。".into());
        }
    }

    pub fn apply_sync_lighting(&mut self, targets: Targets, effect: Effect) -> bool {
        if self.lighting_running {
            self.send_lighting(Command::Stop);
            return false;
        }
        if !targets.any() {
            self.lighting_note = "请先选择同步设备".into();
            return false;
        }
        self.send_lighting(effect.apply_sync(targets))
    }

    pub fn set_keyboard_page_active(&self, active: bool) {
        self.fast_poll.store(active, Ordering::Release);
    }

    fn hid_inventory(&self) -> Option<&[probe::HidInterface]> {
        self.probe.as_ref()?.hid_interfaces.as_deref().ok()
    }

    pub fn cherry_connected(&self) -> bool {
        keyboard_connected(
            self.hid_inventory(),
            "046A:01BC",
            self.service_running().then_some(self.lighting_devices[1]),
        )
    }

    pub fn logitech_connected(&self) -> bool {
        keyboard_connected(
            self.hid_inventory(),
            "046D:C35B",
            self.service_running().then_some(self.logitech_device),
        )
    }

    /// Apply or stop independent CHERRY MX 1.1 TKL lighting without disturbing synced devices.
    pub fn apply_cherry_lighting(&mut self, config: CherryConfig) -> bool {
        if self.setup_pending.is_some() {
            return false;
        }
        let command = if self.cherry_running {
            Command::CherryStop
        } else {
            Command::CherryApply(config)
        };
        let applying = matches!(command, Command::CherryApply(_));
        if self.actions.try_send(Action::Lights(command)).is_ok() {
            self.cherry_note = "正在等待服务确认".into();
            applying
        } else {
            self.cherry_note = "灯光服务忙，请稍后重试".into();
            false
        }
    }

    /// Apply or stop independent Logitech PRO X TKL RAPID lighting without affecting synced devices.
    pub fn apply_logitech_lighting(&mut self, config: LogitechConfig) -> bool {
        if self.setup_pending.is_some() {
            return false;
        }
        let command = if self.logitech_running {
            Command::LogitechStop
        } else {
            Command::LogitechApply(config)
        };
        let applying = matches!(command, Command::LogitechApply(_));
        if self.actions.try_send(Action::Lights(command)).is_ok() {
            self.logitech_note = "正在等待服务确认".into();
            applying
        } else {
            self.logitech_note = "灯光服务忙，请稍后重试".into();
            false
        }
    }

    fn close_disconnected_overlays(
        &self,
        page: Page,
        picker: &mut Option<picker::Picker>,
        drag: &mut Option<(Drag, Bounds<Pixels>)>,
    ) {
        if (page == Page::Keyboard && !self.cherry_connected())
            || (page == Page::Logitech && !self.logitech_connected())
        {
            *picker = None;
            *drag = None;
        }
    }

    pub fn release_logitech_lighting(&mut self) -> bool {
        if self.setup_pending.is_some() {
            return false;
        }
        if self
            .actions
            .try_send(Action::Lights(Command::LogitechRelease))
            .is_ok()
        {
            self.logitech_note = "正在恢复板载灯效".into();
            true
        } else {
            self.logitech_note = "灯光服务忙，请稍后重试".into();
            false
        }
    }

    /// Silent automatic state refresh when entering the CHERRY keyboard page.
    /// Coalesced via atomic flags so rapid tab switches never saturate the command queue.
    pub fn auto_refresh_cherry(&self) {
        if self.service_running() && self.setup_pending.is_none() {
            self.refresh.cherry.store(true, Ordering::Release);
            if !self.refresh.wake_queued.swap(true, Ordering::AcqRel)
                && self.actions.try_send(Action::Wake).is_err()
            {
                self.refresh.wake_queued.store(false, Ordering::Release);
            }
        }
    }

    /// Silent automatic state refresh when entering the Logitech keyboard page.
    /// Coalesced via atomic flags so rapid tab switches never saturate the command queue.
    pub fn auto_refresh_logitech(&self) {
        if self.service_running() && self.setup_pending.is_none() {
            self.refresh.logitech.store(true, Ordering::Release);
            if !self.refresh.wake_queued.swap(true, Ordering::AcqRel)
                && self.actions.try_send(Action::Wake).is_err()
            {
                self.refresh.wake_queued.store(false, Ordering::Release);
            }
        }
    }

    pub fn ghub_status(&self) -> &'static str {
        match self.probe.as_ref().map(|p| &p.ghub_service_active) {
            None => "正在检测",
            Some(Err(_)) => "检测失败",
            Some(Ok(true)) => "运行中",
            Some(Ok(false)) => "未运行",
        }
    }

    pub fn ghub_busy(&self) -> bool {
        self.probe
            .as_ref()
            .is_some_and(|p| matches!(p.ghub_service_active, Ok(true)))
    }

    pub fn dynamic_lighting_busy(&self) -> bool {
        dynamic_lighting_conflict(
            self.probe.as_ref().map(|p| &p.lamparray_service_active),
            self.probe
                .as_ref()
                .map(|p| &p.windows_dynamic_lighting_active),
        )
    }

    pub fn wake_probe(&self) {
        let _ = self.probe_wake.send(ProbeRequest::Full);
    }

    pub fn open_dynamic_lighting_settings(&self) {
        thread::spawn(|| {
            use windows_sys::Win32::UI::{
                Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL,
            };
            // SAFETY: static UTF-16 NUL-terminated verb and URI; no handles owned.
            unsafe {
                ShellExecuteW(
                    std::ptr::null_mut(),
                    windows_sys::w!("open"),
                    windows_sys::w!("ms-settings:personalization-lighting"),
                    std::ptr::null(),
                    std::ptr::null(),
                    SW_SHOWNORMAL,
                );
            }
        });
    }

    fn send_lighting(&mut self, command: Command) -> bool {
        if self.setup_pending.is_some() {
            return false;
        }
        let command = if self.lighting_running {
            Command::Stop
        } else {
            command
        };
        if self.actions.try_send(Action::Lights(command)).is_ok() {
            self.lighting_note = "正在等待服务确认".into();
            true
        } else {
            self.lighting_note = "灯光服务忙，请稍后重试".into();
            false
        }
    }

    pub fn lighting_busy(&self) -> bool {
        self.probe
            .as_ref()
            .is_some_and(|p| matches!(p.lighting_service_active, Ok(true)))
    }

    pub fn sensors(&self) -> Option<&board::Sensors> {
        self.board.as_ref()?.sensors.as_ref().ok()
    }
    pub fn system(&self) -> Option<&probe::SystemInfo> {
        self.probe.as_ref()?.system.as_ref().ok()
    }
    pub fn gpu(&self) -> Option<&mdc_core::Gpu> {
        self.sample.as_ref()?.nvidia_gpu_0.as_ref().ok()
    }
    pub fn board_name(&self) -> &str {
        self.system()
            .and_then(|i| i.board.as_deref())
            .or_else(|| self.sensors().map(|s| s.motherboard.as_str()))
            .unwrap_or("主板型号未知")
    }
    pub fn profile(&self) -> &str {
        self.board
            .as_ref()
            .and_then(|b| b.fan_policy.as_ref().ok())
            .and_then(|p| p.profile.as_deref())
            .unwrap_or("—")
    }
    pub fn aura_hid(&self) -> &'static str {
        match self.probe.as_ref().map(|p| &p.hid_interfaces) {
            None => "正在检测",
            Some(Err(_)) => "检测失败",
            Some(Ok(v)) if v.iter().any(|d| d.is_aura_board()) => "已连接",
            _ => "未检测到",
        }
    }
    pub fn hid(&self, id: &str) -> &'static str {
        match self.probe.as_ref().map(|p| &p.hid_interfaces) {
            None => "正在检测",
            Some(Err(_)) => "检测失败",
            Some(Ok(v)) if v.iter().any(|d| d.vid_pid == id) => "已连接",
            _ => "未检测到",
        }
    }
    pub fn rpm(&self, i: usize) -> Option<f32> {
        self.sensors()?.fan(i).map(|c| c.value)
    }
    pub fn fan_pwm(&self, i: usize) -> Option<f32> {
        self.sensors()?.fan_pwm(i)
    }
    pub fn temps(&self) -> [Option<f32>; 3] {
        let valid = |t: f32| t.is_finite() && t > 0. && t < 120.;
        let cpu = self
            .sensors()
            .and_then(|s| s.cpu_package_c)
            .filter(|&t| valid(t));
        // Show only the GPU readings available to the background fan controller.
        let gpu = self.sensors().and_then(board::Sensors::gpu_temp_c);
        let board = self.sensors().and_then(board::Sensors::motherboard_temp_c);
        [cpu, gpu, board]
    }
    pub fn fan_headers(&self) -> Option<&'static board::FanHeaders> {
        // Without a live sample, the SMBIOS model still identifies the preview.
        let model = self
            .sensors()
            .map(|s| s.motherboard.as_str())
            .filter(|m| !m.is_empty())
            .or_else(|| self.system()?.board.as_deref())?;
        board::fan_headers(model)
    }
    pub fn fan_read_only(&self) -> Option<&'static str> {
        if let Some(s) = self.sensors() {
            let Some(p) = board::fan_profile(&s.motherboard) else {
                return Some("主板型号未适配");
            };
            if p.monitor_only() {
                return Some("当前驱动无法可靠恢复原风扇配置");
            }
            if !s.channels.iter().any(|c| p.fan_index(c).is_some()) {
                return Some("未检测到匹配的风扇传感器");
            }
            if !s.elevated || s.controls.is_empty() {
                return Some("没有可用的调速接口");
            }
        } else if self.fan_headers().is_none() {
            return Some(if self.system().and_then(|s| s.board.as_ref()).is_some() {
                "主板型号未适配"
            } else {
                "等待识别主板"
            });
        }
        None
    }
    pub fn fan_label(&self, i: usize) -> String {
        self.fan_headers()
            .and_then(|h| h.get(i).copied().flatten())
            .or_else(|| self.sensors()?.fan(i).map(|c| c.name.as_str()))
            .filter(|n| !n.trim().is_empty() && !n.starts_with("Fan #"))
            .map_or_else(|| format!("风扇 {}", i + 1), str::to_owned)
    }
    fn service_label(&self) -> &'static str {
        if let Some(action) = self.setup_pending {
            return match action {
                Setup::Install => "正在安装服务",
                Setup::Start => "正在启动服务",
                Setup::Uninstall => "正在移除服务",
            };
        }
        match self.service {
            Some(State::Missing) => "服务未安装",
            Some(State::Stopped) => "服务已停止",
            Some(State::Running(_)) => "服务运行中",
            Some(State::Pending) => "服务状态切换中",
            None if self.note.is_empty() => "正在查询服务",
            None => "无法查询服务",
        }
    }
    fn connect(&mut self) {
        let Some(State::Running(pid)) = self.service else {
            return;
        };
        self.auto_connect = AutoConnect::Attempted(pid);
        self.note.clear();
        self.pending = true;
        self.active.store(true, Ordering::Release);
        let tx = self.tx.clone();
        let active = self.active.clone();
        thread::spawn(move || {
            let result = monitor_when_free(
                &active,
                || {
                    mdc_service::monitor(&active, |frame| {
                        let (reply, rx) = mpsc::sync_channel(1);
                        tx.send_blocking(Event::Board(Box::new(frame), reply))
                            .ok()?;
                        rx.recv_timeout(Duration::from_secs(2)).ok()
                    })
                },
                || {
                    let _ = tx.send_blocking(Event::BoardBusy);
                    thread::sleep(Duration::from_secs(1));
                },
            );
            let _ = tx.send_blocking(Event::Stopped(
                result.err().map(|e| e.to_string()).unwrap_or_default(),
            ));
        });
    }
}

// A previous desktop may still own the single board pipe. Never retry sensor failures.
fn dynamic_lighting_conflict(
    lamparray: Option<&Result<bool, String>>,
    dynamic_lighting: Option<&Result<bool, String>>,
) -> bool {
    matches!(
        (lamparray, dynamic_lighting),
        (Some(Ok(true)), Some(Ok(true)))
    )
}

fn monitor_when_free(
    active: &AtomicBool,
    mut monitor: impl FnMut() -> std::io::Result<()>,
    mut wait: impl FnMut(),
) -> std::io::Result<()> {
    while active.load(Ordering::Acquire) {
        match monitor() {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => wait(),
            result => return result,
        }
    }
    Ok(())
}

impl Desktop {
    pub fn remove_service_dialog(&self, cx: &mut Context<Self>) -> Div {
        col()
            .w(px(440.))
            .p(px(24.))
            .gap(px(16.))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(LINE))
            .child(bold("移除 MyDeviceCenter 服务？", 18.))
            .child(div().text_color(rgb(MUTED)).child(
                "将停止主板监控和灯效发送，交还风扇控制，并删除已安装的服务文件。桌面程序和自定义色板会保留。",
            ))
            .child(
                row()
                    .justify_end()
                    .gap(px(12.))
                    .child(btn("取消", cx, |s| s.confirm_remove = false))
                    .child(
                        btn("确认移除", cx, |s| {
                            s.confirm_remove = false;
                            if !s.smoke {
                                s.data.setup(Setup::Uninstall);
                            }
                        })
                        .bg(rgb(0xb4142b))
                        .border_color(rgb(RED)),
                    ),
            )
    }

    pub fn settings_panel(&self, cx: &mut Context<Self>) -> Div {
        let d = &self.data;
        let gpu = d.gpu();
        let rows = [
            (
                "NVIDIA NVML",
                gpu.and_then(|g| g.name.clone())
                    .or_else(|| d.sample.as_ref()?.nvidia_gpu_0.as_ref().err().cloned()),
            ),
            (
                "GPU 功耗",
                gpu.and_then(|g| g.power_w).map(|x| format!("{x:.1} W")),
            ),
            (
                "显存使用",
                gpu.and_then(|g| g.memory.as_ref())
                    .map(|m| format!("{:.2} GiB", m.used_bytes as f64 / 1073741824.)),
            ),
            (
                "PawnIO",
                d.probe
                    .as_ref()
                    .and_then(|p| p.pawn_io_driver_state.clone().ok().flatten()),
            ),
            (
                "风扇控制",
                Some(match d.fan_read_only() {
                    Some(reason) => format!("只读 · {reason}"),
                    None if d.sensors().is_none() => "型号已适配 · 等待连接".into(),
                    None => "已适配 · 按通道检查反馈".into(),
                }),
            ),
            ("ASUS 风扇策略", Some(d.profile().into())),
            ("Aura HID", Some(d.aura_hid().into())),
            ("CHERRY HID", Some(d.hid("046A:01BC").into())),
            ("PRO X RAPID HID", Some(d.hid("046D:C35B").into())),
            ("Logitech G HUB", Some(d.ghub_status().into())),
        ];

        let mut panel = col()
            .gap(px(22.))
            .child(
                row()
                    .justify_between()
                    .child(page_title("监控与服务"))
                    .child(link("返回控制面板", cx, |s| s.page = Page::Home)),
            )
            .child(heading("MyDeviceCenter 服务"))
            .child(
                row()
                    .justify_between()
                    .gap(px(18.))
                    .p(px(22.))
                    .bg(rgb(PANEL))
                    .child(
                        col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(7.))
                            .child(bold(d.service_label(), 16.))
                            .child(div().text_size(px(13.)).text_color(rgb(MUTED)).child(
                                if d.waiting_for_board {
                                    "另一个窗口正在使用主板监控。通道释放后将自动连接。"
                                } else if d.service_running() {
                                    "桌面启动时自动连接。关闭窗口后，已启用的风扇曲线和灯效仍由服务继续维持。"
                                } else {
                                    "安装或启动服务需管理员确认。服务就绪后自动连接主板监控。"
                                },
                            )),
                    )
                    .child(self.board_controls(cx)),
            );
        if d.setup_pending.is_none() && Setup::Uninstall.available(d.service) {
            panel = panel.child(
                row()
                    .justify_between()
                    .gap(px(18.))
                    .px(px(22.))
                    .py(px(16.))
                    .bg(rgb(PANEL))
                    .child(label(
                        "移除后仅保留基础监控，可随时重新安装服务。",
                        13.,
                        MUTED,
                    ))
                    .child(
                        btn(Setup::Uninstall.label(), cx, |s| s.confirm_remove = true)
                            .border_color(rgb(RED))
                            .text_color(rgb(RED_LIGHT)),
                    ),
            );
        }
        if let Some(note) = d
            .setup_error
            .as_deref()
            .or(d.error.as_deref())
            .or_else(|| d.board.as_ref()?.sensors.as_ref().err().map(String::as_str))
            .or_else(|| {
                d.fan_headers()?;
                d.board
                    .as_ref()?
                    .fan_policy
                    .as_ref()
                    .err()
                    .map(String::as_str)
            })
            .or_else(|| (!d.note.is_empty()).then_some(d.note.as_str()))
        {
            panel = panel.child(
                col()
                    .p(px(16.))
                    .gap(px(7.))
                    .bg(rgb(0x32251e))
                    .child(bold("诊断信息", 14.))
                    .child(div().text_color(rgb(0xffc48a)).child(note.to_owned())),
            );
        }
        let mut diagnostics = col().bg(rgb(PANEL)).px(px(22.));
        for (name, value) in rows {
            diagnostics = diagnostics.child(
                row()
                    .min_h(px(45.))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .justify_between()
                    .gap(px(18.))
                    .child(label(name, 14., MUTED))
                    .child(div().child(value.unwrap_or("—".into()))),
            );
        }
        panel.child(heading("硬件与服务")).child(diagnostics)
    }

    pub fn service_setup_button(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let d = &self.data;
        if d.setup_pending.is_some() || d.pending {
            return None;
        }
        let action = Setup::prompt(d.service)?;
        Some(
            btn(action.label(), cx, move |s| {
                if s.page != Page::Settings {
                    s.page = Page::Settings;
                } else if !s.smoke {
                    s.data.setup(action);
                }
            })
            .bg(rgb(0xb4142b))
            .border_color(rgb(RED)),
        )
    }

    pub fn board_controls(&self, cx: &mut Context<Self>) -> Div {
        let d = &self.data;
        if d.setup_pending.is_some() {
            return row().child(label("请稍候…", 13., MUTED));
        }
        if let Some(button) = self.service_setup_button(cx) {
            return row().child(button);
        }
        if !d.pending && !d.service_running() {
            return row().child(link(d.service_label(), cx, |s| s.page = Page::Settings));
        }
        if d.pending && !d.active.load(Ordering::Acquire) {
            return row().child(link("正在停止", cx, |s| s.page = Page::Settings));
        }
        let action = if d.waiting_for_board {
            "取消等待"
        } else if d.pending {
            "停止监控"
        } else if d.note.is_empty() {
            "启用主板监控"
        } else {
            "重新连接"
        };
        row().child(
            btn(action, cx, |s| {
                let d = &mut s.data;
                if s.smoke || d.setup_pending.is_some() {
                    return;
                }
                if d.pending {
                    d.auto_connect = AutoConnect::Paused;
                    d.active.store(false, Ordering::Release);
                } else {
                    d.connect();
                }
            })
            .when(!d.pending, |d| d.bg(rgb(0xb4142b)).border_color(rgb(RED))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_changes_take_precedence_over_a_stale_service_poll() {
        let cherry = [probe::HidInterface {
            device: "CHERRY MX 1.1 TKL",
            vid_pid: "046A:01BC".into(),
            usage_page: "0xFF1C".into(),
            usage: "0x0092".into(),
        }];
        let present = |hid, status| keyboard_connected(hid, "046A:01BC", status);
        assert!(!present(Some(&[]), Some(DeviceStatus::Ready)));
        assert!(present(Some(&cherry), Some(DeviceStatus::Unavailable)));
        assert!(present(Some(&cherry), None));
        assert!(!present(Some(&[]), None));
        assert!(present(None, Some(DeviceStatus::Ready)));
        assert!(!present(None, None));
    }

    #[test]
    fn lighting_discovery_retries_transport_failures_and_active_playback() {
        let mut discovery = LightingDiscovery::default();
        let poll = |d: &mut LightingDiscovery| d.command(Some(10), Command::Status);
        assert!(matches!(poll(&mut discovery), Command::Probe));
        discovery.replied(10, true, &Err(std::io::ErrorKind::NotFound.into()));
        assert!(matches!(poll(&mut discovery), Command::Probe));
        discovery.replied(
            10,
            true,
            &Ok(Status {
                running: true,
                ..Status::default()
            }),
        );
        assert!(matches!(poll(&mut discovery), Command::Probe));
        discovery.replied(
            10,
            true,
            &Ok(Status {
                devices: [DeviceStatus::Pending; 3],
                ..Status::default()
            }),
        );
        assert!(matches!(poll(&mut discovery), Command::Status));
        assert!(matches!(
            discovery.command(Some(11), Command::Status),
            Command::Probe
        ));
        // A disconnect permits a fresh probe even if Windows reuses the PID.
        discovery.command(None, Command::Status);
        assert!(matches!(poll(&mut discovery), Command::Probe));
    }

    #[test]
    fn lighting_discovery_preserves_explicit_user_commands() {
        let mut discovery = LightingDiscovery::default();
        let targets = Targets {
            keyboard: false,
            logitech: false,
            memory: true,
            strips: false,
            header: 0,
            leds: 0,
        };
        assert!(matches!(
            discovery.command(Some(10), Effect::default().apply(targets)),
            Command::Apply(..)
        ));
        assert!(matches!(
            discovery.command(Some(10), Effect::default().apply_sync(targets)),
            Command::ApplySync(..)
        ));
        discovery.replied(10, false, &Ok(Status::default()));
        assert!(matches!(
            discovery.command(Some(10), Command::Stop),
            Command::Stop
        ));
        assert!(matches!(
            discovery.command(Some(10), Command::Status),
            Command::Probe
        ));
    }

    #[test]
    fn home_only_prompts_to_install_or_start_the_service() {
        assert_eq!(Setup::prompt(Some(State::Missing)), Some(Setup::Install));
        assert_eq!(Setup::prompt(Some(State::Stopped)), Some(Setup::Start));
        for state in [None, Some(State::Pending), Some(State::Running(10))] {
            assert_eq!(Setup::prompt(state), None);
        }
    }

    #[test]
    fn busy_board_retries_until_free_or_cancelled() {
        let active = AtomicBool::new(true);
        let busy = || Err(std::io::Error::from_raw_os_error(ERROR_PIPE_BUSY as i32));
        let mut replies = [busy(), Ok(())].into_iter();
        monitor_when_free(&active, || replies.next().unwrap(), || {}).unwrap();
        assert_eq!(replies.len(), 0);
        assert!(
            monitor_when_free(
                &active,
                || Err(std::io::Error::other("sensor error")),
                || panic!()
            )
            .is_err()
        );
        monitor_when_free(&active, busy, || active.store(false, Ordering::Release)).unwrap();
        monitor_when_free(&active, || panic!(), || panic!()).unwrap();
    }

    #[test]
    fn connect_when_ready_once_per_service_process() {
        let mut auto = AutoConnect::Ready;
        assert!(auto.should_connect(State::Running(10)));
        for state in [State::Missing, State::Stopped, State::Pending] {
            assert!(!auto.should_connect(state));
        }
        assert!(auto.should_connect(State::Running(10)));
        auto = AutoConnect::Attempted(10);
        assert!(!auto.should_connect(State::Running(10)));
        assert!(auto.should_connect(State::Running(11)));
        assert!(!auto.should_connect(State::Stopped));
        assert!(auto.should_connect(State::Running(10)));
    }

    #[test]
    fn manual_stop_survives_polling_and_service_restart() {
        let mut auto = AutoConnect::Paused;
        for state in [
            State::Running(10),
            State::Stopped,
            State::Pending,
            State::Running(11),
        ] {
            assert!(!auto.should_connect(state));
        }
    }

    #[test]
    fn only_installed_stable_services_can_be_removed() {
        for state in [None, Some(State::Pending), Some(State::Missing)] {
            assert!(!Setup::Uninstall.available(state));
        }
        for state in [State::Stopped, State::Running(10)] {
            assert!(Setup::Uninstall.available(Some(state)));
            assert!(!Setup::Install.available(Some(state)));
        }
        assert!(Setup::Install.available(Some(State::Missing)));
        assert!(Setup::Start.available(Some(State::Stopped)));
        assert!(!Setup::Start.available(Some(State::Running(10))));
    }

    #[test]
    fn refresh_flags_coalesce_both_keyboards_cleanly() {
        let flags = RefreshFlags::default();
        assert!(!flags.has_pending());
        assert!(flags.take_command().is_none());

        flags.cherry.store(true, Ordering::Release);
        flags.logitech.store(true, Ordering::Release);
        assert!(flags.has_pending());
        assert!(matches!(
            flags.take_command(),
            Some(Command::LogitechRefresh)
        ));
        assert!(flags.has_pending());
        assert!(matches!(flags.take_command(), Some(Command::CherryRefresh)));
        assert!(!flags.has_pending());
        assert!(flags.take_command().is_none());
    }

    #[test]
    fn dynamic_lighting_conflict_requires_both_service_and_windows_toggle() {
        let ok_t = Ok(true);
        let ok_f = Ok(false);
        let err = Err("denied".to_owned());
        assert!(dynamic_lighting_conflict(Some(&ok_t), Some(&ok_t)));
        assert!(!dynamic_lighting_conflict(Some(&ok_t), Some(&ok_f)));
        assert!(!dynamic_lighting_conflict(Some(&ok_f), Some(&ok_t)));
        assert!(!dynamic_lighting_conflict(Some(&ok_f), Some(&ok_f)));
        assert!(!dynamic_lighting_conflict(None, Some(&ok_t)));
        assert!(!dynamic_lighting_conflict(Some(&ok_t), None));
        assert!(!dynamic_lighting_conflict(Some(&err), Some(&ok_t)));
        assert!(!dynamic_lighting_conflict(Some(&ok_t), Some(&err)));
    }
}
