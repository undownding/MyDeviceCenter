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
    Board(Box<board::Report>),
    Stopped(String),
    Timeout,
}

pub struct Telemetry {
    pub sample: Option<Box<Snapshot>>,
    pub probe: Option<Box<probe::Report>>,
    pub board: Option<Box<board::Report>>,
    pub error: Option<String>,
    pub time: String,
    pub note: String,
    active: Arc<AtomicBool>,
    pending: bool,
    tx: Sender<Event>,
}

impl Drop for Telemetry {
    fn drop(&mut self) {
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
                            Event::Board(b) => d.board = Some(b),
                            Event::Stopped(note) => {
                                d.pending = false;
                                d.active.store(false, Ordering::Release);
                                d.note = note;
                                d.board = None;
                            }
                            Event::Timeout => {
                                eprintln!("Desktop smoke test timed out");
                                std::process::exit(1)
                            }
                        }
                        if smoke && count >= 2 && d.probe.is_some() {
                            assert_eq!(d.metrics().iter().map(Vec::len).sum::<usize>(), 18);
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
            active: Default::default(),
            pending: false,
            tx,
        }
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
        let suffix = format!("/fan/{i}");
        self.sensors()?
            .channels
            .iter()
            .find(|c| c.unit == "RPM" && c.id.ends_with(&suffix))
            .map(|c| c.value)
    }
    pub fn board_label(&self) -> &'static str {
        if !self.pending {
            "启用主板监控"
        } else if !self.active.load(Ordering::Acquire) {
            "正在停止"
        } else if self.board.is_none() {
            "正在请求主板读数"
        } else if self.sensors().is_some_and(|s| !s.channels.is_empty()) {
            "主板监控已开启"
        } else {
            "主板通道暂不可用"
        }
    }
    fn toggle(&mut self) {
        if self.pending {
            self.active.store(false, Ordering::Release);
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
                tx.send_blocking(Event::Board(Box::new(r))).is_ok()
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
        let mut panel=col().w(px(530.)).bg(rgb(PANEL)).p(px(26.)).gap(px(13.)).border_1().border_color(rgb(0x55555c))
            .child(row().justify_between().child(bold("采集设置",22.)).child(tap("dismiss",cx,|s|s.settings=false).child(icon("close",20.,TEXT))))
            .child(div().text_color(rgb(MUTED)).child("系统与显卡每秒刷新。启用主板监控时，Windows 会请求管理员权限，仅读取传感器和风扇策略。"));
        for (name, value) in rows {
            panel = panel.child(
                row()
                    .justify_between()
                    .gap(px(12.))
                    .child(label(name, 14., MUTED))
                    .child(div().truncate().child(value.unwrap_or("—".into()))),
            );
        }
        let note = d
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
            .unwrap_or(&d.note);
        panel
            .child(
                div()
                    .max_h(px(64.))
                    .overflow_hidden()
                    .text_color(rgb(0xff8996))
                    .child(note.to_owned()),
            )
            .child(
                row()
                    .justify_between()
                    .child(label(d.board_label(), 13., MUTED))
                    .child(btn(
                        if d.pending {
                            "停止主板监控"
                        } else {
                            "启用主板监控"
                        },
                        cx,
                        |s| {
                            if !s.smoke {
                                s.data.toggle()
                            }
                        },
                    )),
            )
    }
}
