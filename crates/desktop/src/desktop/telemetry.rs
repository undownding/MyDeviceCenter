use super::*;
use async_channel::Sender;
use mdc_service::{
    State,
    lighting::{Command, Effect, Status, Targets},
};
use std::sync::mpsc;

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
    Setup(bool),
    Lights(Command),
}

enum Event {
    Sample(Box<Snapshot>),
    Probe(Box<probe::Report>),
    Error(String),
    Board(Box<board::Report>, mpsc::SyncSender<board::FanCommand>),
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
    pub error: Option<String>,
    pub time: String,
    pub note: String,
    pub lighting_note: String,
    pub lighting_running: bool,
    service: Option<State>,
    setup_pending: bool,
    actions: mpsc::SyncSender<Action>,
    active: Arc<AtomicBool>,
    pending: bool,
    tx: Sender<Event>,
}

impl Drop for Telemetry {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release)
    }
}

// Serialize actions and polling so an old status cannot overtake an apply/stop reply.
fn service_loop(requests: mpsc::Receiver<Action>, events: Sender<Event>) {
    let mut next = Duration::ZERO;
    loop {
        let command = match requests.recv_timeout(next) {
            Ok(Action::Setup(install)) => {
                let result = crate::service::setup(install);
                if events
                    .send_blocking(Event::Service(mdc_service::state()))
                    .is_err()
                    || events.send_blocking(Event::Setup(result)).is_err()
                {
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
        let running = matches!(state, Ok(State::Running(_)));
        if events.send_blocking(Event::Service(state)).is_err() {
            break;
        }
        if running {
            if !matches!(command, Command::Status) {
                next = Duration::from_millis(350);
            }
            if events
                .send_blocking(Event::Lights(mdc_service::lights(command)))
                .is_err()
            {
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
        let service = mdc_service::state().ok();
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
                            Event::Probe(p) => d.probe = Some(p),
                            Event::Error(err) => d.error = Some(err),
                            Event::Board(b, reply) => {
                                if d.active.load(Ordering::Acquire) {
                                    d.board = Some(b);
                                    let _ = reply.send(ui.fan.request(d));
                                }
                            }
                            Event::Stopped(note) => {
                                let expected = !d.active.load(Ordering::Acquire);
                                ui.fan.release();
                                d.pending = false;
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
                                    Ok(state) => d.service = Some(state),
                                    Err(e) => {
                                        d.service = None;
                                        d.note = format!("无法查询服务。{e}");
                                    }
                                }
                                if !d.service_running() {
                                    d.lighting_running = false;
                                    d.lighting_note.clear();
                                }
                            }
                            Event::Setup(result) => {
                                d.setup_pending = false;
                                match result {
                                    Ok(()) if d.service_running() => d.note.clear(),
                                    Ok(()) => d.note = "正在等待服务启动".into(),
                                    Err(e) => d.note = format!("服务未就绪。{e}"),
                                }
                            }
                            Event::Lights(result) => match result {
                                Ok(status) => {
                                    d.lighting_running = status.running;
                                    d.lighting_note = status.note;
                                }
                                Err(e) => d.lighting_note = format!("灯光服务通信失败。{e}"),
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
            error: None,
            time: "--:--:--".into(),
            note: String::new(),
            lighting_note: String::new(),
            lighting_running: false,
            service,
            setup_pending: false,
            actions,
            active: Default::default(),
            pending: false,
            tx,
        }
    }
    pub fn service_running(&self) -> bool {
        matches!(self.service, Some(State::Running(_)))
    }

    fn setup(&mut self) {
        if !self.setup_pending && matches!(self.service, Some(State::Missing | State::Stopped)) {
            self.setup_pending = self
                .actions
                .try_send(Action::Setup(self.service == Some(State::Missing)))
                .is_ok();
            self.note.clear();
        }
    }

    pub fn apply_lighting(&mut self, targets: Targets, effect: Effect) {
        let command = if self.lighting_running {
            Command::Stop
        } else if targets.memory || targets.strips || targets.keyboard {
            Command::Apply(targets, effect)
        } else {
            self.lighting_note = "请先选择同步设备".into();
            return;
        };
        if self.actions.try_send(Action::Lights(command)).is_ok() {
            self.lighting_note = "正在等待服务确认".into();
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
        let id = format!("/lpc/nct6701d/0/fan/{i}");
        self.sensors()?
            .channels
            .iter()
            .find(|c| c.unit == "RPM" && c.id == id)
            .map(|c| c.value)
    }
    pub fn status(&self) -> &'static str {
        match (
            self.pending,
            self.active.load(Ordering::Acquire),
            &self.board,
        ) {
            (false, _, _) if self.note.is_empty() => "基础监控",
            (false, _, _) => "主板未连接",
            (true, false, _) => "正在停止",
            (true, true, None) => "正在连接主板",
            (_, _, Some(_))
                if self.sensors().is_some_and(|s| {
                    s.cpu_package_c.is_some()
                        || s.channels.iter().any(|c| c.id.starts_with("/lpc/"))
                }) =>
            {
                "主板监控中"
            }
            _ => "部分读数不可用",
        }
    }
    fn service_label(&self) -> &'static str {
        if self.setup_pending {
            return "正在配置服务";
        }
        match self.service {
            Some(State::Missing) => "服务未安装",
            Some(State::Stopped) => "服务已停止",
            Some(State::Running(_)) => "服务运行中",
            Some(State::Pending) => "服务状态切换中",
            None => "无法查询服务",
        }
    }
    fn failure_hint(&self) -> &'static str {
        if !self.note.is_empty() {
            "主板连接中断"
        } else {
            self.status()
        }
    }
    pub fn toggle(&mut self) {
        if self.pending {
            self.active.store(false, Ordering::Release);
            return;
        }
        if !self.service_running() {
            return;
        }
        self.note.clear();
        self.pending = true;
        self.active.store(true, Ordering::Release);
        let tx = self.tx.clone();
        let active = self.active.clone();
        thread::spawn(move || {
            let result = mdc_service::monitor(&active, |r| {
                let (reply, rx) = mpsc::sync_channel(1);
                tx.send_blocking(Event::Board(Box::new(r), reply)).ok()?;
                rx.recv_timeout(Duration::from_secs(2)).ok()
            });
            let _ = tx.send_blocking(Event::Stopped(
                result.err().map(|e| e.to_string()).unwrap_or_default(),
            ));
        });
    }
}

impl Desktop {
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
            ("ASUS 风扇策略", Some(d.profile().into())),
            ("Aura HID", Some(d.hid("0B05:19AF").into())),
            ("CHERRY HID", Some(d.hid("046A:01BC").into())),
        ];

        let mut panel = col()
            .gap(px(22.))
            .child(
                row()
                    .justify_between()
                    .child(bold("监控与服务", 29.))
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
                            .gap(px(7.))
                            .child(bold(d.service_label(), 16.))
                            .child(label(
                                if d.service_running() {
                                    "断开后停止主板采集并交还风扇控制，已应用的灯效继续运行。"
                                } else {
                                    "安装或启动服务需管理员确认。服务随系统启动，连接后才采集主板读数。"
                                },
                                13.,
                                MUTED,
                            )),
                    )
                    .child(self.board_controls(cx, false)),
            )
            .child(
                row()
                    .justify_between()
                    .gap(px(18.))
                    .p(px(22.))
                    .bg(rgb(PANEL))
                    .child(
                        col()
                            .gap(px(7.))
                            .child(bold("启动时自动连接主板监控", 16.))
                            .child(label(
                                "仅连接已运行的服务，不会自动安装服务或应用风扇与灯效设置。",
                                13.,
                                MUTED,
                            )),
                    )
                    .child(
                        tap("auto-connect", cx, |s| s.config.toggle())
                            .gap(px(12.))
                            .p(px(7.))
                            .child(label(
                                if self.config.auto {
                                    "已开启"
                                } else {
                                    "已关闭"
                                },
                                14.,
                                TEXT,
                            ))
                            .child(
                                row()
                                    .w(px(46.))
                                    .h(px(24.))
                                    .px(px(3.))
                                    .rounded_full()
                                    .bg(rgb(if self.config.auto { 0x008786 } else { 0x505057 }))
                                    .when(self.config.auto, |d| d.justify_end())
                                    .child(div().size(px(18.)).rounded_full().bg(rgb(TEXT))),
                            ),
                    ),
            );
        if let Some(warn) = &self.config.warning {
            panel = panel.child(div().text_color(rgb(0xffb55c)).child(warn.clone()));
        }
        if let Some(note) = d
            .error
            .as_deref()
            .or_else(|| d.board.as_ref()?.sensors.as_ref().err().map(String::as_str))
            .or_else(|| {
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

    pub fn board_controls(&self, cx: &mut Context<Self>, wide: bool) -> Div {
        let d = &self.data;
        if !d.pending && !d.service_running() {
            if d.setup_pending || !matches!(d.service, Some(State::Missing | State::Stopped)) {
                return row().child(link(d.service_label(), cx, |s| s.page = Page::Settings));
            }
            let action = if d.service == Some(State::Missing) {
                "安装服务"
            } else {
                "启动服务"
            };
            return row().child(
                btn(action, cx, |s| {
                    if s.page != Page::Settings {
                        s.page = Page::Settings;
                    } else if !s.smoke {
                        s.data.setup();
                    }
                })
                .bg(rgb(0xb4142b))
                .border_color(rgb(RED)),
            );
        }
        let busy = d.pending && !d.active.load(Ordering::Acquire);
        let action = if d.pending {
            "停止监控"
        } else if d.note.is_empty() {
            "启用主板监控"
        } else {
            "重新连接"
        };
        let mut controls = row().gap(px(14.));
        if wide || busy {
            controls = controls.child(link(d.failure_hint(), cx, |s| s.page = Page::Settings));
        }
        if !busy {
            controls = controls.child(
                btn(action, cx, |s| {
                    if !s.smoke {
                        s.data.toggle()
                    }
                })
                .when(!d.pending, |d| d.bg(rgb(0xb4142b)).border_color(rgb(RED))),
            );
        }
        controls
    }
}
