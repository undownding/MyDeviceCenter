//! Opt-in lighting in the interactive session. No SDK traffic or WinRT device
//! objects in the privileged service. A scan never starts playback.
mod drafts;
mod lamps;
mod openrgb;
mod panel;

use super::*;
use mdc_service::lighting::{Effect, scale};
use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const MAX_DEVICES: usize = 64;
const MAX_LEDS: usize = 4096;

#[derive(Clone, PartialEq)]
enum Identity {
    Windows(String),
    Sdk {
        index: u32,
        kind: u32,
        vendor: String,
        version: String,
        serial: String,
        location: String,
    },
}

#[derive(Clone, PartialEq)]
struct Led {
    name: String,
    position: f32,
    rainbow: f32,
    // Row and column are for display only. Color arrays always use device order.
    cell: Option<(usize, usize)>,
}
impl Led {
    fn linear(i: usize, count: usize) -> Self {
        Self {
            name: String::new(),
            position: i as f32 / count.saturating_sub(1).max(1) as f32,
            rainbow: i as f32 / count.max(1) as f32,
            cell: None,
        }
    }
}

#[derive(Clone, PartialEq)]
struct Layout {
    id: Identity,
    name: String,
    category: &'static str,
    leds: Vec<Led>,
    blocked: Option<&'static str>,
}

struct Plan {
    layout: Layout,
    effect: Effect,
    paint: Option<Vec<u32>>,
}
impl Plan {
    fn animated(&self) -> bool {
        self.paint.is_none() && self.effect.animated()
    }
    fn colors(&self, elapsed: f32) -> impl Iterator<Item = u32> + '_ {
        self.layout.leds.iter().enumerate().map(move |(i, led)| {
            if let Some(paint) = &self.paint {
                scale(paint[i], self.effect.brightness as f32 / 100.)
            } else {
                self.effect.hardware_color(
                    if self.effect.mode == 4 {
                        led.rainbow
                    } else {
                        led.position
                    },
                    elapsed,
                )
            }
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Windows,
    Sdk,
}
impl Source {
    const ALL: [Source; 2] = [Self::Windows, Self::Sdk];
    fn name(self) -> &'static str {
        match self {
            Self::Windows => "Windows 动态光效",
            Self::Sdk => "OpenRGB",
        }
    }
}

struct Device {
    layout: Layout,
    selected: bool,
    custom: bool,
    paint: Vec<u32>,
    undo: Vec<Vec<u32>>,
    page: usize,
    draft_note: &'static str,
}
impl Device {
    fn new(layout: Layout) -> Self {
        let paint = vec![0; layout.leds.len()];
        Self {
            layout,
            paint,
            selected: false,
            custom: false,
            undo: Vec::new(),
            page: 0,
            draft_note: "",
        }
    }
    fn fill(&mut self, color: u32, select: impl Fn(usize, &str) -> bool) {
        self.selected = true;
        self.custom = true;
        let mut next = self.paint.clone();
        for (i, led) in self.layout.leds.iter().enumerate() {
            if select(i, &led.name) {
                next[i] = color
            }
        }
        if next != self.paint {
            self.draft_note = "";
            if self.undo.len() >= 32 {
                self.undo.remove(0);
            }
            self.undo.push(std::mem::replace(&mut self.paint, next));
        }
    }
    fn plan(&self, effect: Effect) -> Option<Plan> {
        (self.selected && self.layout.blocked.is_none()).then(|| Plan {
            layout: self.layout.clone(),
            effect,
            paint: self.custom.then(|| self.paint.clone()),
        })
    }
}

#[derive(Default)]
struct Group {
    devices: Vec<Device>,
    status: String,
    scanning: bool,
    playing: Option<Arc<AtomicBool>>,
}

impl Drop for Group {
    fn drop(&mut self) {
        if let Some(stop) = &self.playing {
            stop.store(true, Ordering::Release);
        }
    }
}

enum Event {
    Scanned(io::Result<Vec<Device>>),
    Playing(usize),
    Finished(io::Result<()>),
}
type Events = async_channel::Sender<(Source, Event)>;

pub(super) struct Devices {
    groups: [Group; 2],
    editing: Option<(Source, usize)>,
    pub(super) brush: u32,
    events: Events,
}

impl Devices {
    pub(super) fn new(cx: &mut Context<Desktop>) -> Self {
        let (events, rx) = async_channel::unbounded();
        cx.spawn(async move |this, cx| {
            while let Ok((source, event)) = rx.recv().await {
                if this
                    .update(cx, |ui, cx| {
                        ui.devices.receive(source, event);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            groups: Default::default(),
            editing: None,
            brush: lighting::SWATCH[1],
            events,
        }
    }
    fn receive(&mut self, source: Source, event: Event) {
        let g = &mut self.groups[source as usize];
        g.status = match event {
            Event::Scanned(result) => {
                g.scanning = false;
                match result {
                    Ok(devices) => {
                        // Preserve explicit choices only for unchanged identities and layouts.
                        let mut old = std::mem::take(&mut g.devices);
                        g.devices = devices
                            .into_iter()
                            .map(|device| {
                                match old.iter().position(|d| d.layout == device.layout) {
                                    Some(i) => old.swap_remove(i),
                                    None => device,
                                }
                            })
                            .collect();
                        format!("检测到 {} 个设备", g.devices.len())
                    }
                    Err(e) => {
                        g.devices.clear();
                        format!("检测失败 · {e}")
                    }
                }
            }
            Event::Playing(n) => {
                if n == 0 {
                    "等待窗口前台或系统授权".into()
                } else {
                    format!("正在控制 {n} 个设备")
                }
            }
            Event::Finished(result) => {
                let stopped = g
                    .playing
                    .take()
                    .is_some_and(|flag| flag.load(Ordering::Acquire));
                if stopped {
                    "已停止发送".into()
                } else {
                    match result {
                        Ok(()) => "已发送".into(),
                        Err(e) => format!("发送失败 · {e}"),
                    }
                }
            }
        };
    }
    fn scan(&mut self, source: Source) {
        let group = &mut self.groups[source as usize];
        if group.scanning || group.playing.is_some() {
            return;
        }
        group.scanning = true;
        group.status = "正在检测…".into();
        if self.editing.is_some_and(|(s, _)| s == source) {
            self.editing = None
        }
        let tx = self.events.clone();
        thread::spawn(move || {
            let result = match source {
                Source::Windows => lamps::Apartment::enter().and_then(|_apt| lamps::scan()),
                Source::Sdk => openrgb::Client::scan(),
            };
            let devices = result.map(|layouts| layouts.into_iter().map(drafts::restore).collect());
            let _ = tx.send_blocking((source, Event::Scanned(devices)));
        });
    }
    pub(super) fn count(&self) -> usize {
        self.groups
            .iter()
            .flat_map(|g| &g.devices)
            .filter(|d| d.selected)
            .count()
    }
    pub(super) fn running(&self) -> bool {
        self.groups.iter().any(|g| g.playing.is_some())
    }
    pub(super) fn scanning(&self) -> bool {
        self.groups.iter().any(|g| g.scanning)
    }
    pub(super) fn stop(&mut self) {
        for group in &mut self.groups {
            if let Some(flag) = &group.playing {
                flag.store(true, Ordering::Release);
                group.status = "正在停止…".into();
            }
        }
    }
    pub(super) fn apply(&mut self, effect: Effect) {
        let start = Instant::now();
        for source in Source::ALL {
            let group = &mut self.groups[source as usize];
            if group.scanning || group.playing.is_some() {
                continue;
            }
            let plans: Vec<_> = group
                .devices
                .iter()
                .filter_map(|d| d.plan(effect))
                .collect();
            if plans.is_empty() {
                continue;
            }
            let stop = Arc::new(AtomicBool::new(false));
            group.playing = Some(stop.clone());
            group.status = "正在核对灯区…".into();
            let tx = self.events.clone();
            thread::spawn(move || {
                let result = play(source, &plans, &stop, start, &tx);
                let _ = tx.send_blocking((source, Event::Finished(result)));
            });
        }
    }
}

fn play(
    source: Source,
    plans: &[Plan],
    stop: &AtomicBool,
    start: Instant,
    tx: &Events,
) -> io::Result<()> {
    let animated = plans.iter().any(Plan::animated);
    let period = Duration::from_millis(if animated { 40 } else { 250 });
    let _apt = (source == Source::Windows)
        .then(lamps::Apartment::enter)
        .transpose()?;
    let mut sdk = (source == Source::Sdk)
        .then(|| openrgb::Client::open(plans))
        .transpose()?;
    let mut lamps = Vec::new();
    if source == Source::Windows {
        for p in plans {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            lamps.push(lamps::Output::open(p)?);
        }
    }
    let mut last_count = None;
    while !stop.load(Ordering::Acquire) {
        let frame = Instant::now();
        let elapsed = start.elapsed().as_secs_f32();
        let mut available = 0;
        for (i, p) in plans.iter().enumerate() {
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            if let Some(client) = &mut sdk {
                if last_count.is_none() || p.animated() {
                    client.show(p, elapsed, last_count.is_none())?;
                }
                available += 1;
            } else if lamps[i].show(p, elapsed)? {
                available += 1;
            }
        }
        // Windows requires a live foreground LampArray even for a solid color.
        if sdk.is_some() && !animated {
            break;
        }
        if last_count != Some(available) {
            let _ = tx.send_blocking((source, Event::Playing(available)));
            last_count = Some(available);
        }
        thread::sleep(period.saturating_sub(frame.elapsed()));
    }
    Ok(())
}
