//! The playback thread owns the device handles and one monotonic frame clock.
use crate::lighting::{
    self, CROSSFADE, Command, DeviceStatus, Effect, GRADIENT, LightingConfig, Status, Targets,
    validate,
};
use mdc_core::{
    dram,
    rgb::{self, Board, Keyboard, Zone},
};
use std::{
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

fn show(board: &mut Board, targets: Targets, pixels: &[u32]) -> io::Result<()> {
    let n = board.layout().strips;
    if n == 0 || targets.header > n {
        return Err(io::Error::other("固件未报告所选 ARGB 接针"));
    }
    for index in 0..n {
        if targets.header == 0 || targets.header == index + 1 {
            board.show(Zone::Strip(index), pixels)?;
        }
    }
    Ok(())
}

type SendFrame = Box<dyn FnMut(&[u32], f32) -> io::Result<()>>;
type DeviceStates = Arc<Mutex<[DeviceStatus; 3]>>;

fn record(
    states: &DeviceStates,
    index: usize,
    success: DeviceStatus,
    result: io::Result<()>,
) -> io::Result<()> {
    states.lock().unwrap()[index] = if result.is_ok() {
        success
    } else {
        DeviceStatus::Failed
    };
    result
}

fn tracked(
    states: &DeviceStates,
    index: usize,
    success: DeviceStatus,
    mut send: impl FnMut(&[u32], f32) -> io::Result<()> + 'static,
) -> SendFrame {
    let states = states.clone();
    Box::new(move |pixels, phase| record(&states, index, success, send(pixels, phase)))
}
struct Output {
    name: String,
    send: SendFrame,
}

// Sample both ends of the fade even at maximum speed. Derive deadlines from
// elapsed time so a slow device can skip frames without shifting the cycle.
fn tick(effect: Effect, elapsed_ms: u64) -> (f32, Duration) {
    let period = effect.period_ms();
    let frames = 2 * period.div_ceil(2 * 80);
    let index = elapsed_ms * frames / period;
    let phase = (index % frames) as f32 / frames as f32;
    let next = ((index + 1) * period).div_ceil(frames);
    (phase, Duration::from_millis(next))
}

#[cfg(test)]
fn play(
    outputs: Vec<Output>,
    notes: Vec<String>,
    effect: Effect,
    leds: u8,
    active: &AtomicBool,
    live: impl FnMut(String),
) -> String {
    let mut initial_outputs = Some(outputs);
    let mut initial_notes = Some(notes);
    play_with_retries(
        Targets {
            keyboard: false,
            memory: false,
            strips: true,
            header: 0,
            leds,
        },
        effect,
        active,
        &[],
        |req, _| {
            let mut slot_notes: [Option<String>; 3] = [None, None, None];
            for (slot, note) in initial_notes
                .take()
                .unwrap_or_default()
                .into_iter()
                .enumerate()
            {
                if slot < 3 {
                    slot_notes[slot] = Some(note);
                }
            }
            Attempt {
                outputs: initial_outputs
                    .take()
                    .unwrap_or_default()
                    .into_iter()
                    .enumerate()
                    .collect(),
                slot_notes,
                retry: Targets {
                    keyboard: false,
                    memory: false,
                    strips: false,
                    ..req
                },
            }
        },
        live,
    )
}

fn memory_frame(effect: Effect, leds: usize, phase: f32) -> Vec<dram::Color> {
    (0..leds)
        .map(|i| {
            let pos = effect.led_position(i, leds);
            let [_, r, g, b] = effect.color_at_phase(pos, phase).to_be_bytes();
            dram::Color([r, g, b])
        })
        .collect()
}

fn probe_devices(
    active: &AtomicBool,
    states: &DeviceStates,
    mut discover: impl FnMut(usize) -> io::Result<()>,
) {
    for i in 0..3 {
        if !active.load(Ordering::Acquire) {
            break;
        }
        let result = discover(i);
        states.lock().unwrap()[i] = if result.is_ok() {
            DeviceStatus::Ready
        } else {
            DeviceStatus::Unavailable
        };
    }
}

const STARTUP_RETRY_DELAYS: [Duration; 6] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(3),
    Duration::from_secs(5),
    Duration::from_secs(5),
    Duration::from_secs(5),
];

fn sleep_active(total: Duration, active: &AtomicBool) {
    let deadline = Instant::now() + total;
    while active.load(Ordering::Acquire) {
        let remain = deadline.saturating_duration_since(Instant::now());
        if remain.is_zero() {
            break;
        }
        thread::sleep(remain.min(Duration::from_millis(100)));
    }
}

fn effect_label(mode: usize) -> &'static str {
    match mode {
        1 => "呼吸",
        2 => "闪烁",
        3 => "彩色循环",
        4 => "彩虹",
        CROSSFADE => "双色渐变",
        _ => "",
    }
}

fn fill_pixels(pixels: &mut [u32], effect: Effect, phase: f32) {
    let color = effect.color_at_phase(0., phase);
    pixels.fill(color);
    if matches!(effect.mode, 4 | GRADIENT) {
        let len = pixels.len();
        for (i, pixel) in pixels.iter_mut().enumerate().skip(1) {
            *pixel = effect.color_at_phase(effect.led_position(i, len), phase);
        }
    }
}

fn collect_notes(slot_notes: &[Option<String>; 3]) -> Vec<String> {
    slot_notes.iter().flatten().cloned().collect()
}

fn join_notes(slot_notes: &[Option<String>; 3]) -> String {
    collect_notes(slot_notes).join(" · ")
}

fn target_slots(targets: Targets) -> [bool; 3] {
    [targets.strips, targets.keyboard, targets.memory]
}

fn set_target_slot(targets: &mut Targets, slot: usize, value: bool) {
    match slot {
        0 => targets.strips = value,
        1 => targets.keyboard = value,
        _ => targets.memory = value,
    }
}

struct Attempt {
    outputs: Vec<(usize, Output)>,
    slot_notes: [Option<String>; 3],
    retry: Targets,
}

fn open_targets(
    targets: Targets,
    effect: Effect,
    active: &AtomicBool,
    states: &DeviceStates,
) -> Attempt {
    let mut outputs = Vec::new();
    let mut slot_notes: [Option<String>; 3] = [None, None, None];
    let mut retry = Targets {
        keyboard: false,
        memory: false,
        strips: false,
        ..targets
    };
    for (i, selected) in target_slots(targets).into_iter().enumerate() {
        if selected {
            states.lock().unwrap()[i] = DeviceStatus::Pending;
        }
    }
    let sent = if effect.animated() {
        DeviceStatus::Playing
    } else {
        DeviceStatus::Sent
    };
    if targets.keyboard && active.load(Ordering::Acquire) {
        if effect.streams_color() {
            match Keyboard::open() {
                Ok(keyboard) => outputs.push((
                    1,
                    Output {
                        name: "CHERRY".into(),
                        send: tracked(states, 1, sent, move |pixels, _| keyboard.show(pixels[0])),
                    },
                )),
                Err(e) => {
                    states.lock().unwrap()[1] = DeviceStatus::Failed;
                    slot_notes[1] = Some(format!("CHERRY 未确认。{e}"));
                    retry.keyboard = true;
                }
            }
        } else if let Some(mode) = effect.keyboard_mode() {
            match record(
                states,
                1,
                DeviceStatus::Verified,
                rgb::set_keyboard(mode, effect.color, effect.brightness, effect.speed),
            ) {
                Ok(()) => slot_notes[1] = Some("CHERRY 已响应".into()),
                Err(e) => {
                    slot_notes[1] = Some(format!("CHERRY 未确认。{e}"));
                    retry.keyboard = true;
                }
            }
        } else {
            states.lock().unwrap()[1] = DeviceStatus::Skipped;
            slot_notes[1] = Some("CHERRY 不支持此灯效，已跳过".into());
        }
    }
    if targets.strips && active.load(Ordering::Acquire) {
        match Board::open() {
            Ok(mut board) => outputs.push((
                0,
                Output {
                    name: if targets.header == 0 {
                        format!("{} 路 ARGB", board.layout().strips)
                    } else {
                        format!("ARGB {}", targets.header)
                    },
                    send: tracked(states, 0, sent, move |pixels, _| {
                        show(&mut board, targets, pixels)
                    }),
                },
            )),
            Err(e) => {
                states.lock().unwrap()[0] = DeviceStatus::Failed;
                slot_notes[0] = Some(format!("ARGB 未完成。{e}"));
                retry.strips = true;
            }
        }
    }
    if targets.memory && active.load(Ordering::Acquire) {
        if !effect.supports_memory() {
            states.lock().unwrap()[2] = DeviceStatus::Skipped;
            slot_notes[2] = Some("内存不支持此灯效，已跳过".into());
        } else {
            match dram::Memory::open(crate::component) {
                Ok(mut memory) => {
                    let info = memory.info();
                    let name = format!("{} 条内存", info.count);
                    if effect.animated() {
                        outputs.push((
                            2,
                            Output {
                                name,
                                send: tracked(states, 2, sent, move |_, phase| {
                                    // Use the shared clock but the DIMM's own LED count:
                                    // ARGB length must not collapse or stretch its rainbow.
                                    memory.show_frame(&memory_frame(
                                        effect,
                                        info.leds as usize,
                                        phase,
                                    ))
                                }),
                            },
                        ));
                    } else {
                        let frame = memory_frame(effect, info.leds as usize, 0.);
                        match record(states, 2, DeviceStatus::Verified, memory.show_frame(&frame)) {
                            Ok(()) => slot_notes[2] = Some(format!("{name}颜色回读一致")),
                            Err(e) => {
                                slot_notes[2] = Some(format!("内存未确认。{e}"));
                                retry.memory = true;
                            }
                        }
                    }
                }
                Err(e) => {
                    states.lock().unwrap()[2] = DeviceStatus::Failed;
                    slot_notes[2] = Some(format!("内存未确认。{e}"));
                    retry.memory = true;
                }
            }
        }
    }
    Attempt {
        outputs,
        slot_notes,
        retry,
    }
}

fn merge_attempt(
    attempted: Targets,
    mut res: Attempt,
    slot_notes: &mut [Option<String>; 3],
    outputs: &mut Vec<(usize, Output)>,
    remaining: &mut Targets,
) {
    for (slot, selected) in target_slots(attempted).into_iter().enumerate() {
        if selected {
            slot_notes[slot] = res.slot_notes[slot].take();
        }
    }
    outputs.extend(res.outputs);
    *remaining = res.retry;
}

fn play_with_retries(
    targets: Targets,
    effect: Effect,
    active: &AtomicBool,
    retry_delays: &[Duration],
    mut open: impl FnMut(Targets, &AtomicBool) -> Attempt,
    mut live: impl FnMut(String),
) -> String {
    let mut remaining = targets;
    let mut slot_notes: [Option<String>; 3] = [None, None, None];
    let mut outputs: Vec<(usize, Output)> = Vec::new();
    let mut delays = retry_delays.iter().copied();
    let initial = open(remaining, active);
    merge_attempt(
        remaining,
        initial,
        &mut slot_notes,
        &mut outputs,
        &mut remaining,
    );

    if !effect.animated() {
        let mut pixels = vec![0; usize::from(targets.leds.max(1))];
        fill_pixels(&mut pixels, effect, 0.);
        loop {
            for (slot, mut out) in outputs.drain(..) {
                if !active.load(Ordering::Acquire) {
                    break;
                }
                match (out.send)(&pixels, 0.) {
                    Ok(()) => slot_notes[slot] = Some(format!("{} 已发送", out.name)),
                    Err(e) => {
                        slot_notes[slot] = Some(format!("{} 未完成。{e}", out.name));
                        set_target_slot(&mut remaining, slot, true);
                    }
                }
            }
            if !active.load(Ordering::Acquire) {
                let mut notes = collect_notes(&slot_notes);
                notes.push("已停止发送，灯光可能保留最后一帧".into());
                return notes.join(" · ");
            }
            let summary = join_notes(&slot_notes);
            if !remaining.any() {
                return summary;
            }
            let Some(delay) = delays.next() else {
                return summary;
            };
            live(summary);
            sleep_active(delay, active);
            if !active.load(Ordering::Acquire) {
                let mut notes = collect_notes(&slot_notes);
                notes.push("已停止发送，灯光可能保留最后一帧".into());
                return notes.join(" · ");
            }
            let attempted = remaining;
            let res = open(attempted, active);
            merge_attempt(
                attempted,
                res,
                &mut slot_notes,
                &mut outputs,
                &mut remaining,
            );
        }
    }

    let mut next_retry = remaining
        .any()
        .then(|| delays.next())
        .flatten()
        .map(|d| Instant::now() + d);
    let mut pixels = vec![0; usize::from(targets.leds.max(1))];
    let mut previous = None;
    let mut status_dirty = true;
    let start = Instant::now();
    while active.load(Ordering::Acquire) {
        if remaining.any() && next_retry.is_some_and(|t| Instant::now() >= t) {
            let attempted = remaining;
            let res = open(attempted, active);
            merge_attempt(
                attempted,
                res,
                &mut slot_notes,
                &mut outputs,
                &mut remaining,
            );
            next_retry = remaining
                .any()
                .then(|| delays.next())
                .flatten()
                .map(|d| Instant::now() + d);
            previous = None;
            status_dirty = true;
        }
        if outputs.is_empty() {
            let Some(deadline) = next_retry else {
                break;
            };
            if status_dirty {
                live(join_notes(&slot_notes));
                status_dirty = false;
            }
            sleep_active(deadline.saturating_duration_since(Instant::now()), active);
            continue;
        }
        let (phase, next) = tick(effect, start.elapsed().as_millis() as u64);
        let color = effect.color_at_phase(0., phase);
        if effect.streams_color() && previous == Some(color) {
            thread::sleep(next.saturating_sub(start.elapsed()));
            continue;
        }
        fill_pixels(&mut pixels, effect, phase);
        let count = outputs.len();
        outputs.retain_mut(|(slot, output)| {
            if !active.load(Ordering::Acquire) {
                return true;
            }
            if let Err(e) = (output.send)(&pixels, phase) {
                slot_notes[*slot] = Some(format!("{} 未完成。{e}", output.name));
                return false;
            }
            true
        });
        if !active.load(Ordering::Acquire) {
            break;
        }
        if outputs.is_empty() {
            status_dirty = true;
            if next_retry.is_none() {
                break;
            }
            continue;
        }
        if status_dirty || previous.is_none() || count != outputs.len() {
            let devices = outputs
                .iter()
                .map(|(_, o)| o.name.as_str())
                .collect::<Vec<_>>()
                .join("、");
            let mut status = collect_notes(&slot_notes);
            status.push(format!("{devices} 正在播放{}", effect_label(effect.mode)));
            live(status.join(" · "));
            status_dirty = false;
        }
        previous = Some(color);
        thread::sleep(next.saturating_sub(start.elapsed()));
    }
    let mut notes = collect_notes(&slot_notes);
    if !active.load(Ordering::Acquire) {
        notes.push("已停止发送，灯光可能保留最后一帧".into());
    }
    notes.join(" · ")
}

fn run(
    targets: Targets,
    effect: Effect,
    active: &AtomicBool,
    states: &DeviceStates,
    live: impl FnMut(String),
) -> String {
    play_with_retries(
        targets,
        effect,
        active,
        &[],
        |t, active| open_targets(t, effect, active, states),
        live,
    )
}

fn run_startup(
    targets: Targets,
    effect: Effect,
    active: &AtomicBool,
    states: &DeviceStates,
    live: impl FnMut(String),
) -> String {
    play_with_retries(
        targets,
        effect,
        active,
        &STARTUP_RETRY_DELAYS,
        |t, active| open_targets(t, effect, active, states),
        live,
    )
}

#[derive(Default)]
pub struct Player {
    config_path: Option<PathBuf>,
    config: Option<LightingConfig>,
    config_save_failed: bool,
    active: Arc<AtomicBool>,
    note: Arc<Mutex<String>>,
    devices: DeviceStates,
    probing: bool,
    job: Option<JoinHandle<()>>,
}

impl Player {
    pub fn load(config_path: Option<PathBuf>) -> Self {
        let config = config_path.as_deref().and_then(lighting::load_config);
        let mut player = Self::default();
        player.config_path = config_path;
        player.config = config;
        player
    }

    pub fn apply_saved(&mut self) {
        let Some(cfg) = self.config else {
            return;
        };
        let _ = self.start(move |active, note, states| {
            run_startup(cfg.targets, cfg.effect, active, states, |live| {
                *note.lock().unwrap() = live
            })
        });
    }

    fn status(&self, note: String) -> Status {
        Status {
            running: self.job.is_some() && !self.probing,
            note,
            devices: *self.devices.lock().unwrap(),
            config: self.config,
            config_save_failed: self.config_save_failed,
        }
    }

    fn save_config(&mut self, cfg: LightingConfig) {
        self.config = Some(cfg);
        self.config_save_failed = match self.config_path.as_deref() {
            Some(path) => lighting::save_config(path, &cfg).is_err(),
            None => false,
        };
    }

    fn start_probe(
        &mut self,
        discover: impl FnMut(usize) -> io::Result<()> + Send + 'static,
    ) -> Status {
        // 开机自动应用（尤其是静态灯效）往往在桌面端打开之前就已经结束并写入了结果或失败原因。
        // 桌面首次连接服务会自动触发只读 Probe；如果 Probe 结束时直接把 note 置空，
        // 会抹掉开机自动应用的最终状态与故障提示，因此这里先暂存原有 note 并在探测完成后恢复。
        let previous_note = self.note.lock().unwrap().clone();
        self.probing = true;
        *self.devices.lock().unwrap() = [DeviceStatus::Pending; 3];
        self.start(move |active, _, states| {
            probe_devices(active, states, discover);
            previous_note
        })
    }

    pub fn command(&mut self, command: Command) -> io::Result<Status> {
        if self.job.as_ref().is_some_and(|job| job.is_finished()) {
            let failed = self.job.take().unwrap().join().is_err();
            self.probing = false;
            if failed {
                *self.note.lock().unwrap() = "灯光线程意外退出".into();
                for status in self.devices.lock().unwrap().iter_mut() {
                    if matches!(status, DeviceStatus::Playing | DeviceStatus::Pending) {
                        *status = DeviceStatus::Failed;
                    }
                }
            }
        }
        match command {
            Command::Status => {}
            Command::Probe => {
                // Discovery shares the playback worker and mutexes; never race a
                // running animation or send a color merely to populate the UI.
                if self.job.is_none() {
                    return Ok(self.start_probe(|i| match i {
                        0 => Board::open().map(|_| ()),
                        1 => Keyboard::open().and_then(|keyboard| keyboard.settings().map(|_| ())),
                        _ => dram::detect(crate::component),
                    }));
                }
            }
            Command::Stop => {
                self.active.store(false, Ordering::Release);
            }
            Command::Apply(targets, effect) => {
                // 外设独立控制（如独立键盘页）或诊断命令直接下发设备，不覆盖灯效同步持久化配置。
                validate(targets, effect)?;
                if self.job.is_some() {
                    return Ok(self.busy_status());
                }
                return Ok(self.start(move |active, note, states| {
                    run(targets, effect, active, states, |live| {
                        *note.lock().unwrap() = live
                    })
                }));
            }
            Command::ApplySync(targets, effect) => {
                // 仅显式来自「灯效同步」的应用才持久化到 lighting.json 并在服务启动时自动恢复，
                // 避免根据设备类型硬编码猜测来源，方便后续继续适配多把键盘或其他光控外设。
                validate(targets, effect)?;
                if self.job.is_some() {
                    return Ok(self.busy_status());
                }
                self.save_config(LightingConfig { targets, effect });
                return Ok(self.start(move |active, note, states| {
                    run(targets, effect, active, states, |live| {
                        *note.lock().unwrap() = live
                    })
                }));
            }
            Command::PerKey(colors) => {
                let colors: [u32; rgb::TKL_KEYS] =
                    colors.try_into().map_err(|_| io::ErrorKind::InvalidData)?;
                if colors.iter().any(|&c| c > 0xffffff) {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                return Ok(self.start(move |active, _, states| {
                    states.lock().unwrap()[1] = DeviceStatus::Pending;
                    let result = Keyboard::open().and_then(|keyboard| {
                        if !active.load(Ordering::Acquire) {
                            return Err(io::ErrorKind::Interrupted.into());
                        }
                        keyboard.show_keys(&colors)
                    });
                    match record(states, 1, DeviceStatus::Verified, result) {
                        Ok(()) => "已发送 87 键配色，CHERRY 已确认逐键模式".into(),
                        Err(e) => format!("逐键配色未完成。{e}"),
                    }
                }));
            }
        }
        Ok(self.status(self.note.lock().unwrap().clone()))
    }

    fn busy_status(&self) -> Status {
        self.status(
            if self.probing {
                "正在检测设备，请稍后重试"
            } else {
                "灯效正在运行，请先停止发送"
            }
            .into(),
        )
    }

    fn start(
        &mut self,
        work: impl FnOnce(&AtomicBool, &Mutex<String>, &DeviceStates) -> String + Send + 'static,
    ) -> Status {
        if self.job.is_some() {
            return self.busy_status();
        }
        let active = self.active.clone();
        let note = self.note.clone();
        let devices = self.devices.clone();
        active.store(true, Ordering::Release);
        *note.lock().unwrap() = if self.probing {
            "正在检测同步设备"
        } else {
            "正在应用灯效"
        }
        .into();
        self.job = Some(thread::spawn(move || {
            let result = work(&active, &note, &devices);
            // A stopped animation retains the last frame, not a playing state.
            for status in devices.lock().unwrap().iter_mut() {
                if *status == DeviceStatus::Playing {
                    *status = DeviceStatus::Stopped;
                } else if *status == DeviceStatus::Pending {
                    *status = DeviceStatus::Unknown;
                }
            }
            *note.lock().unwrap() = result;
        }));
        self.status(self.note.lock().unwrap().clone())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        if let Some(job) = self.job.take() {
            let _ = job.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_only_detection_reports_connected_memory_without_starting_playback() {
        let mut player = Player::default();
        player.probing = true;
        *player.devices.lock().unwrap() = [DeviceStatus::Pending; 3];
        let status = player.start(|active, _, states| {
            probe_devices(active, states, |i| {
                if i == 1 {
                    Err(io::Error::other("no keyboard"))
                } else {
                    Ok(())
                }
            });
            String::new()
        });
        assert!(!status.running);
        player.job.take().unwrap().join().unwrap();
        assert_eq!(
            player.command(Command::Status).unwrap().devices,
            [
                DeviceStatus::Ready,
                DeviceStatus::Unavailable,
                DeviceStatus::Ready
            ]
        );
    }
    #[test]
    fn device_failures_do_not_hide_successful_memory_verification() {
        let states = DeviceStates::default();
        let mut board = tracked(&states, 0, DeviceStatus::Sent, |_, _| {
            Err(io::Error::other("USB failed"))
        });
        let mut memory = tracked(&states, 2, DeviceStatus::Verified, |_, _| Ok(()));
        assert!(board(&[0x00b8ff], 0.).is_err());
        memory(&[0x00b8ff], 0.).unwrap();
        assert_eq!(
            *states.lock().unwrap(),
            [
                DeviceStatus::Failed,
                DeviceStatus::Unknown,
                DeviceStatus::Verified
            ]
        );
    }

    #[test]
    fn completed_device_results_survive_polling_and_stopping() {
        let mut player = Player::default();
        player.start(|_, _, states| {
            record(states, 2, DeviceStatus::Verified, Ok(())).unwrap();
            "颜色回读一致".into()
        });
        player.job.take().unwrap().join().unwrap();
        for command in [Command::Status, Command::Stop, Command::Status] {
            let status = player.command(command).unwrap();
            assert!(!status.running);
            assert_eq!(status.devices[2], DeviceStatus::Verified);
        }
        player.start(|active, _, states| {
            record(states, 0, DeviceStatus::Playing, Ok(())).unwrap();
            active.store(false, Ordering::Release);
            "已停止".into()
        });
        player.job.take().unwrap().join().unwrap();
        assert_eq!(
            player.command(Command::Status).unwrap().devices,
            [
                DeviceStatus::Stopped,
                DeviceStatus::Unknown,
                DeviceStatus::Verified
            ]
        );
    }

    #[test]
    fn older_service_status_defaults_to_unverified_devices() {
        let status: Status =
            serde_json::from_str(r#"{"running":false,"note":"old service"}"#).unwrap();
        assert_eq!(status.devices, [DeviceStatus::Unknown; 3]);
    }

    fn gradient(mode: usize) -> Effect {
        Effect {
            mode,
            color: 0xff0000,
            end_color: Some(0x0000ff),
            ..Effect::default()
        }
    }

    #[test]
    fn static_gradient_sends_one_complete_ramp_per_strip() {
        let effect = gradient(GRADIENT);
        assert!(!effect.animated());
        assert!(effect.keyboard_mode().is_none());
        assert!(effect.supports_memory());
        for leds in [1, 2, 3, 21, 120] {
            let out = Output {
                name: "ARGB".into(),
                send: Box::new(move |pixels, _| {
                    assert_eq!(pixels.len(), leds as usize);
                    assert_eq!(pixels[0], 0xff0000);
                    if leds > 1 {
                        assert_eq!(pixels[leds as usize - 1], 0x0000ff);
                        assert!(pixels.windows(2).all(|p| p[0] > p[1]));
                    }
                    if leds == 3 {
                        assert_eq!(pixels[1], 0x800080);
                    }
                    Ok(())
                }),
            };
            let status = play(
                vec![out],
                vec![],
                effect,
                leds,
                &AtomicBool::new(true),
                |_| panic!(),
            );
            assert_eq!(status, "ARGB 已发送");
        }
        for leds in [1, 3, 8, 12, 16] {
            let frame = memory_frame(effect, leds, 0.);
            assert_eq!(frame.len(), leds);
            assert_eq!(frame[0], dram::Color([255, 0, 0]));
            if leds > 1 {
                assert_eq!(frame[leds - 1], dram::Color([0, 0, 255]));
            }
        }
        let frame = memory_frame(effect, 8, 0.);
        assert_eq!(frame[0], dram::Color([255, 0, 0]));
        assert_eq!(frame[1], dram::Color([219, 0, 36]));
        assert_eq!(frame[7], dram::Color([0, 0, 255]));
    }

    #[test]
    fn crossfade_matches_preview_and_returns_to_a_at_all_speeds() {
        for speed in 0..=100 {
            let effect = Effect {
                speed,
                brightness: 50,
                ..gradient(CROSSFADE)
            };
            assert!(effect.animated() && effect.streams_color());
            assert!(effect.keyboard_mode().is_some() && effect.supports_memory());
            let period = effect.period_ms();
            for (ms, expected) in [(0, 0x7f0000), (period / 2, 0x00007f), (period, 0x7f0000)] {
                let (phase, _) = tick(effect, ms);
                assert_eq!(effect.color_at_phase(0., phase), expected);
                assert_eq!(effect.hardware_color(1., ms as f32 / 1000.), expected);
            }
            assert_eq!(effect.color_at_phase(0., 0.25), 0x400040);
        }
    }

    #[test]
    fn only_gradient_commands_include_the_second_color() {
        let targets = Targets {
            keyboard: false,
            memory: true,
            strips: false,
            leds: 0,
            header: 0,
        };
        for mode in 0..=CROSSFADE {
            let command = gradient(mode).apply(targets);
            let json = serde_json::to_string(&command).unwrap();
            assert_eq!(
                json.contains("end_color"),
                matches!(mode, GRADIENT | CROSSFADE)
            );
            let Command::Apply(t, e) = serde_json::from_str(&json).unwrap() else {
                panic!()
            };
            assert!(validate(t, e).is_ok());
            if e.is_gradient() {
                assert_eq!(e.end_color, Some(0x0000ff));
            }
        }
    }

    #[test]
    fn breathing_clock_hits_both_extremes_at_every_speed() {
        for speed in 0..=100 {
            let effect = Effect {
                mode: 1,
                speed,
                brightness: 50,
                color: 0x804020,
                ..Effect::default()
            };
            assert!(effect.supports_memory());
            assert!(matches!(
                effect.keyboard_mode(),
                Some(rgb::KeyboardMode::Static)
            ));
            let period = effect.period_ms();
            let mut ms = 0;
            let mut dark = false;
            while ms < period {
                let (phase, next) = tick(effect, ms);
                let color = effect.color_at_phase(0., phase);
                assert_eq!(color, effect.color_at_phase(1., phase));
                if ms == 0 {
                    assert_eq!(color, 0x402010);
                }
                if ms == period / 2 {
                    assert_eq!(color, 0);
                    dark = true;
                }
                assert_eq!(phase, tick(effect, ms + period * 1_000_000).0);
                let deadline = next.as_millis() as u64;
                assert!((ms + 1..=ms + 80).contains(&deadline));
                ms = deadline;
            }
            assert!(dark);
            assert_eq!(ms, period);
            assert_eq!(tick(effect, ms).0, 0.);
        }
    }

    #[test]
    fn breathing_sends_the_same_frame_and_survives_a_failed_device() {
        use std::{cell::RefCell, rc::Rc};
        let active = Arc::new(AtomicBool::new(true));
        let frames = Rc::new(RefCell::new([vec![], vec![], vec![]]));
        let outputs = ["CHERRY", "ARGB", "内存"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| {
                let frames = frames.clone();
                let active = active.clone();
                Output {
                    name: name.into(),
                    send: Box::new(move |pixels, _| {
                        assert_eq!(pixels, &[pixels[0]; 20]);
                        let mut frames = frames.borrow_mut();
                        frames[i].push(pixels[0]);
                        if i == 1 && frames[i].len() == 2 {
                            return Err(io::Error::other("断开"));
                        }
                        if i == 2 && frames[i].len() == 3 {
                            active.store(false, Ordering::Release);
                        }
                        Ok(())
                    }),
                }
            })
            .collect();
        let mut status = String::new();
        let effect = Effect {
            mode: 1,
            speed: 100,
            ..Effect::default()
        };
        let result = play(outputs, vec![], effect, 20, &active, |note| status = note);
        let frames = frames.borrow();
        assert_eq!(frames[0].len(), 3);
        assert_eq!(frames[0], frames[2]);
        assert_eq!(frames[1], frames[0][..2]);
        assert!(status.contains("CHERRY、内存 正在播放呼吸"));
        assert!(result.contains("断开"));
        assert!(result.contains("已停止"));
    }

    #[test]
    fn breathing_without_strips_uses_one_color_and_stops_on_last_error() {
        let output = Output {
            name: "内存".into(),
            send: Box::new(|pixels, _| {
                assert_eq!(pixels, &[0xff4400]);
                Err(io::Error::other("回读失败"))
            }),
        };
        let effect = Effect {
            mode: 1,
            ..Effect::default()
        };
        let result = play(
            vec![output],
            vec![],
            effect,
            0,
            &AtomicBool::new(true),
            |_| panic!(),
        );
        assert!(result.contains("回读失败"));
        assert!(!Effect { mode: 8, ..effect }.supports_memory());
    }

    #[test]
    fn memory_animations_follow_shared_phase_with_their_own_led_count() {
        use std::{cell::RefCell, rc::Rc};
        for mode in [2, 3, 4] {
            let effect = Effect {
                mode,
                speed: 100,
                brightness: 50,
                ..Effect::default()
            };
            assert!(effect.supports_memory() && effect.animated());
            // The memory-only case must animate even without any ARGB LEDs.
            let active = Arc::new(AtomicBool::new(true));
            let frames = Rc::new(RefCell::new(Vec::new()));
            let capture = frames.clone();
            let stop = active.clone();
            let output = Output {
                name: "内存".into(),
                send: Box::new(move |pixels, phase| {
                    let frame = memory_frame(effect, 8, phase);
                    assert_eq!(frame.len(), 8);
                    let [_, r, g, b] = pixels[0].to_be_bytes();
                    assert_eq!(frame[0], dram::Color([r, g, b]));
                    for (i, color) in frame.iter().enumerate() {
                        let secs = phase * effect.period_ms() as f32 / 1000.;
                        let [_, r, g, b] = effect.hardware_color(i as f32 / 8., secs).to_be_bytes();
                        assert_eq!(*color, dram::Color([r, g, b]));
                    }
                    let mut frames = capture.borrow_mut();
                    frames.push(frame);
                    if frames.len() == 5 {
                        stop.store(false, Ordering::Release);
                    }
                    Ok(())
                }),
            };
            play(vec![output], vec![], effect, 0, &active, |_| {});
            let frames = frames.borrow();
            assert!(frames.windows(2).any(|pair| pair[0] != pair[1]));
            if mode == 4 {
                assert!(frames[0].windows(2).all(|pair| pair[0] != pair[1]));
            } else {
                assert!(
                    frames
                        .iter()
                        .all(|frame| frame.iter().all(|c| *c == frame[0]))
                );
            }
        }
    }

    #[test]
    fn invalid_per_key_requests_never_start_a_job() {
        let mut player = Player::default();
        for colors in [vec![], vec![0; 86], vec![0; 88], vec![0x1000000; 87]] {
            assert!(player.command(Command::PerKey(colors)).is_err());
            assert!(!player.command(Command::Status).unwrap().running);
        }
    }

    #[test]
    fn rejects_out_of_range_device_requests_before_any_io() {
        let targets = Targets {
            keyboard: false,
            strips: true,
            memory: false,
            header: 3,
            leds: 120,
        };
        let effect = Effect::default();
        assert!(validate(targets, effect).is_ok());
        for invalid in [
            Targets { leds: 0, ..targets },
            Targets {
                leds: 121,
                ..targets
            },
            Targets {
                header: 4,
                ..targets
            },
            Targets {
                strips: false,
                ..targets
            },
        ] {
            assert!(validate(invalid, effect).is_err());
        }
        for invalid in [
            Effect {
                mode: CROSSFADE + 1,
                ..effect
            },
            Effect {
                mode: GRADIENT,
                ..effect
            },
            Effect {
                mode: CROSSFADE,
                end_color: Some(0x1000000),
                ..effect
            },
            Effect {
                color: 0x1000000,
                ..effect
            },
            Effect {
                speed: 101,
                ..effect
            },
            Effect {
                brightness: 101,
                ..effect
            },
        ] {
            assert!(validate(targets, invalid).is_err());
        }
    }

    #[test]
    fn status_does_not_stop_a_running_animation() {
        let mut player = Player::default();
        player.active.store(true, Ordering::Release);
        let active = player.active.clone();
        player.job = Some(thread::spawn(move || {
            while active.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
        }));
        assert!(player.command(Command::Status).unwrap().running);
        assert!(player.command(Command::Probe).unwrap().running);
        assert!(player.active.load(Ordering::Acquire));
        player.command(Command::Stop).unwrap();
        assert!(!player.active.load(Ordering::Acquire));
        let deadline = Instant::now() + Duration::from_secs(2);
        while player.command(Command::Status).unwrap().running {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn startup_static_retries_only_failed_targets_and_clears_stale_error() {
        let targets = Targets {
            keyboard: false,
            memory: true,
            strips: true,
            header: 0,
            leds: 20,
        };
        let effect = Effect::default();
        let active = AtomicBool::new(true);
        let mut strip_calls = 0;
        let mut mem_calls = 0;
        let mut updates = Vec::new();
        let note = play_with_retries(
            targets,
            effect,
            &active,
            &[Duration::from_millis(5), Duration::from_millis(5)],
            |req, _| {
                let mut outputs = Vec::new();
                let mut slot_notes = [None, None, None];
                let mut retry = Targets {
                    keyboard: false,
                    memory: false,
                    strips: false,
                    ..req
                };
                if req.strips {
                    strip_calls += 1;
                    outputs.push((
                        0,
                        Output {
                            name: "3 路 ARGB".into(),
                            send: Box::new(|_, _| Ok(())),
                        },
                    ));
                }
                if req.memory {
                    mem_calls += 1;
                    if mem_calls == 1 {
                        slot_notes[2] = Some("内存未确认。SMBus 忙".into());
                        retry.memory = true;
                    } else {
                        slot_notes[2] = Some("2 条内存颜色回读一致".into());
                    }
                }
                Attempt {
                    outputs,
                    slot_notes,
                    retry,
                }
            },
            |live| updates.push(live),
        );
        assert_eq!(strip_calls, 1);
        assert_eq!(mem_calls, 2);
        assert_eq!(updates.len(), 1);
        assert!(updates[0].contains("3 路 ARGB 已发送"));
        assert!(updates[0].contains("SMBus 忙"));
        assert_eq!(note, "3 路 ARGB 已发送 · 2 条内存颜色回读一致");
    }

    #[test]
    fn startup_animated_joins_late_device_and_respects_stop() {
        use std::sync::atomic::AtomicUsize;
        let targets = Targets {
            keyboard: false,
            memory: true,
            strips: true,
            header: 0,
            leds: 20,
        };
        let effect = Effect {
            mode: 1,
            speed: 100,
            ..Effect::default()
        };
        let active = Arc::new(AtomicBool::new(true));
        let stop_flag = active.clone();
        let mem_frames = Arc::new(AtomicUsize::new(0));
        let mem_frames_out = mem_frames.clone();
        let mut mem_attempts = 0;
        let mut live_notes = Vec::new();
        let note = play_with_retries(
            targets,
            effect,
            &active,
            &[Duration::from_millis(10), Duration::from_millis(10)],
            |req, _| {
                let mut outputs = Vec::new();
                let mut slot_notes = [None, None, None];
                let mut retry = Targets {
                    keyboard: false,
                    memory: false,
                    strips: false,
                    ..req
                };
                if req.strips {
                    outputs.push((
                        0,
                        Output {
                            name: "ARGB".into(),
                            send: Box::new(|_, _| Ok(())),
                        },
                    ));
                }
                if req.memory {
                    mem_attempts += 1;
                    if mem_attempts == 1 {
                        slot_notes[2] = Some("内存未确认。WMI 未就绪".into());
                        retry.memory = true;
                    } else {
                        let mem_frames = mem_frames_out.clone();
                        let stop = stop_flag.clone();
                        outputs.push((
                            2,
                            Output {
                                name: "2 条内存".into(),
                                send: Box::new(move |_, _| {
                                    if mem_frames.fetch_add(1, Ordering::AcqRel) >= 1 {
                                        stop.store(false, Ordering::Release);
                                    }
                                    Ok(())
                                }),
                            },
                        ));
                    }
                }
                Attempt {
                    outputs,
                    slot_notes,
                    retry,
                }
            },
            |live| live_notes.push(live),
        );
        assert_eq!(mem_attempts, 2);
        assert!(mem_frames.load(Ordering::Acquire) >= 2);
        assert!(
            live_notes
                .iter()
                .any(|s| s.contains("ARGB、2 条内存 正在播放呼吸"))
        );
        assert!(!note.contains("WMI 未就绪"));
        assert!(note.contains("已停止发送"));
    }

    #[test]
    fn stop_standalone_apply_and_busy_sync_do_not_clobber_persisted_config() {
        let dir = std::env::temp_dir().join(format!("mdc-player-cfg-{}", std::process::id()));
        let path = dir.join("lighting.json");
        let saved = LightingConfig {
            targets: Targets {
                keyboard: false,
                memory: true,
                strips: true,
                header: 0,
                leds: 20,
            },
            effect: Effect {
                mode: 0,
                color: 0x00b8ff,
                end_color: None,
                brightness: 90,
                speed: 50,
            },
        };
        lighting::save_config(&path, &saved).unwrap();

        let mut player = Player::load(Some(path.clone()));
        assert_eq!(player.command(Command::Status).unwrap().config, Some(saved));
        // Stopping playback must not clear the persisted auto-apply config.
        let status = player.command(Command::Stop).unwrap();
        assert_eq!(status.config, Some(saved));
        assert_eq!(lighting::load_config(&path), Some(saved));

        // A rejected ApplySync while another job is running must not overwrite disk config.
        player.active.store(true, Ordering::Release);
        let active = player.active.clone();
        player.job = Some(thread::spawn(move || {
            while active.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
        }));
        let other = Effect {
            mode: 0,
            color: 0x112233,
            ..Effect::default()
        };
        let busy = player
            .command(Command::ApplySync(saved.targets, other))
            .unwrap();
        assert!(busy.note.contains("请先停止发送"));
        assert_eq!(busy.config, Some(saved));
        assert_eq!(lighting::load_config(&path), Some(saved));

        // Standalone Command::Apply (e.g. from an independent peripheral page) must not
        // overwrite the persisted lighting sync config even when idle.
        player.command(Command::Stop).unwrap();
        player.job.take().unwrap().join().unwrap();
        let kb_only = Targets {
            keyboard: true,
            memory: false,
            strips: false,
            header: 0,
            leds: 0,
        };
        let standalone = player
            .command(Command::Apply(
                kb_only,
                Effect {
                    mode: GRADIENT,
                    color: 0x112233,
                    end_color: Some(0x445566),
                    ..Effect::default()
                },
            ))
            .unwrap();
        assert_eq!(standalone.config, Some(saved));
        assert_eq!(lighting::load_config(&path), Some(saved));
        player.job.take().unwrap().join().unwrap();

        drop(player);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_config_failure_sets_flag_and_clears_after_recovery() {
        let dir = std::env::temp_dir().join(format!("mdc-player-save-{}", std::process::id()));
        let path = dir.join("lighting.json");
        let initial = LightingConfig {
            targets: Targets {
                keyboard: false,
                memory: true,
                strips: true,
                header: 0,
                leds: 20,
            },
            effect: Effect::default(),
        };
        let updated = LightingConfig {
            effect: Effect {
                color: 0x00b8ff,
                brightness: 75,
                ..Effect::default()
            },
            ..initial
        };
        lighting::save_config(&path, &initial).unwrap();

        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&tmp, b"occupied").unwrap();

        let mut player = Player::load(Some(path.clone()));
        player.save_config(updated);
        let failed = player.command(Command::Status).unwrap();
        assert!(failed.config_save_failed);
        assert_eq!(failed.config, Some(updated));
        assert_eq!(lighting::load_config(&path), Some(initial));

        std::fs::remove_file(&tmp).unwrap();
        player.save_config(updated);
        let recovered = player.command(Command::Status).unwrap();
        assert!(!recovered.config_save_failed);
        assert_eq!(recovered.config, Some(updated));
        assert_eq!(lighting::load_config(&path), Some(updated));
        assert_eq!(
            Player::load(Some(path.clone()))
                .command(Command::Status)
                .unwrap()
                .config,
            Some(updated)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn probe_preserves_previous_startup_note() {
        let mut player = Player::default();
        let startup_note = "3 路 ARGB 已发送 · 内存未确认。SMBus 忙".to_owned();
        *player.note.lock().unwrap() = startup_note.clone();
        let running = player.start_probe(|_| Ok(()));
        assert!(!running.running);
        assert_eq!(running.note, "正在检测同步设备");
        player.job.take().unwrap().join().unwrap();
        player.probing = false;
        let done = player.command(Command::Status).unwrap();
        assert_eq!(done.note, startup_note);
        assert_eq!(done.devices, [DeviceStatus::Ready; 3]);
    }
}
