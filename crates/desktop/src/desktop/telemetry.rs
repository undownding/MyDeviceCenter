use super::*;
use async_channel::Sender;
use mdc_core::{Monitor, Snapshot, board, probe};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

enum Event {
    Sample(Box<Snapshot>),
    Probe(Box<probe::Report>),
    Error(String),
    Board(
        Box<board::Report>,
        std::sync::mpsc::SyncSender<worker::Request>,
    ),
    Stopped(String),
    LightingLive(String),
    LightingStopped(String),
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
    pub dram_note: String,
    dram_pending: bool,
    dram_color: Option<mdc_core::dram::Color>,
    pub lighting_session: Option<Arc<AtomicBool>>,
    active: Arc<AtomicBool>,
    pending: bool,
    tx: Sender<Event>,
}

impl Drop for Telemetry {
    fn drop(&mut self) {
        if let Some(a) = &self.lighting_session {
            a.store(false, Ordering::Release)
        }
        self.active.store(false, Ordering::Release)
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
                                    if let Some(result) = &b.dram_result {
                                        d.dram_pending = false;
                                        d.dram_note = match result {
                                            Ok(()) => "两条内存颜色回读一致".into(),
                                            Err(e) => format!("内存未确认。{e}"),
                                        };
                                    }
                                    d.board = Some(b);
                                    let _ = reply.send(worker::Request {
                                        fan: ui.fan.request(d),
                                        color: d.dram_color.take(),
                                    });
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
                                if d.dram_pending {
                                    d.dram_color = None;
                                    d.dram_pending = false;
                                    d.dram_note = format!("内存调色未确认。{}", d.note);
                                }
                                d.board = None;
                            }
                            Event::LightingLive(note) => d.lighting_note = note,
                            Event::LightingStopped(note) => {
                                d.lighting_session = None;
                                d.lighting_note = note;
                            }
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
            dram_note: String::new(),
            dram_pending: false,
            dram_color: None,
            lighting_session: None,
            active: Default::default(),
            pending: false,
            tx,
        }
    }
    pub fn apply_lighting(&mut self, targets: output::Targets, effect: lighting::Effect) {
        if let Some(active) = &self.lighting_session {
            active.store(false, Ordering::Release);
            self.lighting_note = "正在停止灯效输出".into();
            return;
        }
        if targets.memory && !self.dram_pending {
            self.dram_note = if effect.animated() {
                "内存仅支持恒亮和关闭，本次已跳过".into()
            } else if mdc_core::rgb::lighting_service_active().unwrap_or(true) {
                "请确认 LightingService 已停止后再调节内存".into()
            } else if worker::resource("target/SmbusI801.bin").is_none() {
                "缺少内存控制组件，请运行 scripts/prepare-smbus.ps1".into()
            } else {
                if !self.pending {
                    self.toggle();
                }
                if self.pending && self.active.load(Ordering::Acquire) {
                    let [_, r, g, b] = effect.hardware_color(0., 0.).to_be_bytes();
                    self.dram_color = Some(mdc_core::dram::Color([r, g, b]));
                    self.dram_pending = true;
                    "正在等待主板进程确认内存颜色".into()
                } else {
                    format!("内存调色未启动。{}", self.note)
                }
            }
        }
        if !targets.strips && !targets.keyboard {
            self.lighting_note = if targets.memory {
                String::new()
            } else {
                "请先选择同步设备".into()
            };
            return;
        }
        let active = Arc::new(AtomicBool::new(true));
        self.lighting_session = Some(active.clone());
        self.lighting_note = "正在连接灯控 HID".into();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let note = output::run(targets, effect, &active, |s| {
                let _ = tx.send_blocking(Event::LightingLive(s));
            });
            let _ = tx.send_blocking(Event::LightingStopped(note));
        });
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
    fn failure_hint(&self) -> &'static str {
        if self.note.contains("管理员权限") {
            "未授权，基础监控正常"
        } else if self.note.contains("依赖") {
            "缺少主板监控组件"
        } else if !self.note.is_empty() {
            "主板连接中断"
        } else {
            self.status()
        }
    }
    pub fn toggle(&mut self) {
        if self.pending {
            if self.board.is_some() {
                self.active.store(false, Ordering::Release);
            }
            return;
        }
        if worker::resource("target/LibreHardwareMonitor-0.9.6.zip").is_none() {
            self.note = "缺少传感器依赖，请先运行 scripts/fetch-lhm.ps1。".into();
            return;
        }
        self.note.clear();
        self.pending = true;
        self.active.store(true, Ordering::Release);
        let tx = self.tx.clone();
        let active = self.active.clone();
        thread::spawn(move || {
            let result = worker::connect(&active, |r| {
                let (reply, rx) = std::sync::mpsc::sync_channel(1);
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
                    .child(bold("监控与权限", 29.))
                    .child(link("返回控制面板", cx, |s| s.page = Page::Home)),
            )
            .child(heading("主板监控"))
            .child(
                row()
                    .justify_between()
                    .gap(px(18.))
                    .p(px(22.))
                    .bg(rgb(PANEL))
                    .child(col().gap(px(7.)).child(bold("本次运行", 16.)).child(label(
                        "授权后读取 CPU 温度、风扇转速和电压。停止后保留基础监控。",
                        13.,
                        MUTED,
                    )))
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
                            .child(bold("启动时自动请求管理员权限", 16.))
                            .child(label(
                                "下次启动时请求 UAC 并连接主板。取消后仍可使用基础监控。",
                                13.,
                                MUTED,
                            )),
                    )
                    .child(
                        tap("auto-uac", cx, |s| s.config.toggle())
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
        let busy = d.pending && (!d.active.load(Ordering::Acquire) || d.board.is_none());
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
