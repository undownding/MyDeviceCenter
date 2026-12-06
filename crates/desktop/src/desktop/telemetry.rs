use super::*;
use crate::service::Setup;
use async_channel::Sender;
use mdc_service::{
    BoardFrame, BoardReply, State,
    lighting::{Command, DeviceStatus, Effect, Status, Targets},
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
    Probe(Box<probe::Report>),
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
    pub board: Option<Box<board::Report>>,
    pub config_save_failed: bool,
    pub error: Option<String>,
    pub time: String,
    pub note: String,
    pub lighting_note: String,
    pub lighting_running: bool,
    pub lighting_devices: [DeviceStatus; 3],
    pub lighting_config_save_failed: bool,
    service: Option<State>,
    setup_pending: Option<Setup>,
    setup_error: Option<String>,
    auto_connect: AutoConnect,
    actions: mpsc::SyncSender<Action>,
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
fn service_loop(requests: mpsc::Receiver<Action>, events: Sender<Event>) {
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
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => Command::Status,
        };
        next = Duration::from_secs(2);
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
            if !matches!(command, Command::Status) {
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

impl Telemetry {
    pub fn start(cx: &mut Context<Desktop>, smoke: bool) -> Self {
        let (tx, rx) = async_channel::bounded(16);
        let (actions, requests) = mpsc::sync_channel(1);
        if !smoke {
            let events = tx.clone();
            thread::spawn(move || service_loop(requests, events));
        }
        let probes = tx.clone();
        thread::spawn(move || {
            while probes
                .send_blocking(Event::Probe(Box::new(probe::run())))
                .is_ok()
            {
                thread::sleep(Duration::from_secs(10));
            }
        });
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
                if this
                    .update(cx, |ui, cx| {
                        let d = &mut ui.data;
                        match event {
                            Event::Sample(s) => {
                                d.sample = Some(s);
                                d.time = clock();
                                count += 1;
                            }
                            Event::Probe(p) => {
                                d.probe = Some(p);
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
                                    d.lighting_running = status.running;
                                    d.lighting_note = status.note;
                                    d.lighting_devices = status.devices;
                                    d.lighting_config_save_failed = status.config_save_failed;
                                    ui.lights.sync_from_service(status.config);
                                }
                                Err(e) => {
                                    d.lighting_devices = Default::default();
                                    d.lighting_note = format!("灯光服务通信失败。{e}");
                                }
                            },
                            Event::Timeout => {
                                eprintln!("Desktop smoke test timed out");
                                std::process::exit(1)
                            }
                        }
                        if smoke && count >= 2 && d.probe.is_some() {
                            assert!(d.metrics().iter().all(|group| !group.is_empty()));
                            println!("Native desktop smoke test passed");
                            cx.quit();
                        }
                        cx.notify()
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            sample: None,
            probe: None,
            board: None,
            config_save_failed: false,
            error: None,
            time: "--:--:--".into(),
            note: String::new(),
            lighting_note: String::new(),
            lighting_running: false,
            lighting_devices: Default::default(),
            lighting_config_save_failed: false,
            service: None,
            setup_pending: None,
            setup_error: None,
            auto_connect: AutoConnect::Ready,
            actions,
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

    pub fn apply_device_lighting(&mut self, targets: Targets, effect: Effect) {
        if !self.lighting_running && !targets.any() {
            self.lighting_note = "请先选择设备".into();
            return;
        }
        self.send_lighting(effect.apply(targets));
    }

    pub fn apply_keys(&mut self, colors: [u32; mdc_core::rgb::TKL_KEYS]) {
        self.send_lighting(Command::PerKey(colors.into()));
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
            ("Aura HID", Some(d.hid("0B05:19AF").into())),
            ("CHERRY HID", Some(d.hid("046A:01BC").into())),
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
}
