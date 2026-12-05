//! The playback thread owns the device handles and one monotonic frame clock.
use crate::lighting::{CROSSFADE, Command, DeviceStatus, Effect, GRADIENT, Status, Targets};
use mdc_core::{
    dram,
    rgb::{self, Board, Keyboard, Zone},
};
use std::{
    io,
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

fn send_frame(
    outputs: &mut Vec<Output>,
    notes: &mut Vec<String>,
    pixels: &[u32],
    phase: f32,
    active: &AtomicBool,
) {
    outputs.retain_mut(|output| {
        if !active.load(Ordering::Acquire) {
            return true;
        }
        if let Err(e) = (output.send)(pixels, phase) {
            notes.push(format!("{} 未完成。{e}", output.name));
            return false;
        }
        true
    });
}

fn play(
    mut outputs: Vec<Output>,
    mut notes: Vec<String>,
    effect: Effect,
    leds: u8,
    active: &AtomicBool,
    mut live: impl FnMut(String),
) -> String {
    // A keyboard-only or memory-only request can have zero strip LEDs.
    let mut pixels = vec![0; usize::from(leds.max(1))];
    let mut previous = None;
    let start = Instant::now();
    while !outputs.is_empty() && active.load(Ordering::Acquire) {
        let (phase, next) = tick(effect, start.elapsed().as_millis() as u64);
        let color = effect.color_at_phase(0., phase);
        if effect.streams_color() && previous == Some(color) {
            thread::sleep(next.saturating_sub(start.elapsed()));
            continue;
        }
        pixels.fill(color);
        if matches!(effect.mode, 4 | GRADIENT) {
            let len = pixels.len();
            for (i, pixel) in pixels.iter_mut().enumerate().skip(1) {
                *pixel = effect.color_at_phase(effect.led_position(i, len), phase);
            }
        }
        let count = outputs.len();
        send_frame(&mut outputs, &mut notes, &pixels, phase, active);
        if !active.load(Ordering::Acquire) {
            break;
        }
        if !effect.animated() {
            notes.extend(outputs.iter().map(|o| format!("{} 已发送", o.name)));
            return notes.join(" · ");
        }
        if outputs.is_empty() {
            break;
        }
        if previous.is_none() || count != outputs.len() {
            let devices = outputs
                .iter()
                .map(|o| o.name.as_str())
                .collect::<Vec<_>>()
                .join("、");
            let mut status = notes.clone();
            status.push(format!(
                "{devices} 正在播放{}",
                match effect.mode {
                    1 => "呼吸",
                    2 => "闪烁",
                    3 => "彩色循环",
                    4 => "彩虹",
                    CROSSFADE => "双色渐变",
                    _ => "",
                }
            ));
            live(status.join(" · "));
        }
        previous = Some(color);
        thread::sleep(next.saturating_sub(start.elapsed()));
    }
    if !active.load(Ordering::Acquire) {
        notes.push("已停止发送，灯光可能保留最后一帧".into());
    }
    notes.join(" · ")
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

fn run(
    targets: Targets,
    effect: Effect,
    active: &AtomicBool,
    states: &DeviceStates,
    live: impl FnMut(String),
) -> String {
    let mut notes = Vec::new();
    let mut outputs = Vec::new();
    for (i, selected) in [targets.strips, targets.keyboard, targets.memory]
        .into_iter()
        .enumerate()
    {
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
                Ok(keyboard) => outputs.push(Output {
                    name: "CHERRY".into(),
                    send: tracked(states, 1, sent, move |pixels, _| keyboard.show(pixels[0])),
                }),
                Err(e) => {
                    states.lock().unwrap()[1] = DeviceStatus::Failed;
                    notes.push(format!("CHERRY 未确认。{e}"));
                }
            }
        } else if let Some(mode) = effect.keyboard_mode() {
            notes.push(
                match record(
                    states,
                    1,
                    DeviceStatus::Verified,
                    rgb::set_keyboard(mode, effect.color, effect.brightness, effect.speed),
                ) {
                    Ok(()) => "CHERRY 已响应".into(),
                    Err(e) => format!("CHERRY 未确认。{e}"),
                },
            );
        } else {
            states.lock().unwrap()[1] = DeviceStatus::Skipped;
            notes.push("CHERRY 不支持此灯效，已跳过".into());
        }
    }
    if targets.strips && active.load(Ordering::Acquire) {
        match Board::open() {
            Ok(mut board) => outputs.push(Output {
                name: if targets.header == 0 {
                    format!("{} 路 ARGB", board.layout().strips)
                } else {
                    format!("ARGB {}", targets.header)
                },
                send: tracked(states, 0, sent, move |pixels, _| {
                    show(&mut board, targets, pixels)
                }),
            }),
            Err(e) => {
                states.lock().unwrap()[0] = DeviceStatus::Failed;
                notes.push(format!("ARGB 未完成。{e}"));
            }
        }
    }
    if targets.memory && active.load(Ordering::Acquire) {
        if !effect.supports_memory() {
            states.lock().unwrap()[2] = DeviceStatus::Skipped;
            notes.push("内存不支持此灯效，已跳过".into());
        } else {
            match dram::Memory::open(crate::component) {
                Ok(mut memory) => {
                    let info = memory.info();
                    let name = format!("{} 条内存", info.count);
                    if effect.animated() {
                        outputs.push(Output {
                            name,
                            send: tracked(states, 2, sent, move |_, phase| {
                                // Use the shared clock but the DIMM's own LED count:
                                // ARGB length must not collapse or stretch its rainbow.
                                memory.show_frame(&memory_frame(effect, info.leds as usize, phase))
                            }),
                        });
                    } else {
                        let frame = memory_frame(effect, info.leds as usize, 0.);
                        notes.push(
                            match record(
                                states,
                                2,
                                DeviceStatus::Verified,
                                memory.show_frame(&frame),
                            ) {
                                Ok(()) => format!("{name}颜色回读一致"),
                                Err(e) => format!("内存未确认。{e}"),
                            },
                        );
                    }
                }
                Err(e) => {
                    states.lock().unwrap()[2] = DeviceStatus::Failed;
                    notes.push(format!("内存未确认。{e}"));
                }
            }
        }
    }
    play(outputs, notes, effect, targets.leds, active, live)
}

#[derive(Default)]
pub struct Player {
    active: Arc<AtomicBool>,
    note: Arc<Mutex<String>>,
    devices: DeviceStates,
    probing: bool,
    job: Option<JoinHandle<()>>,
}

impl Player {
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
                    self.probing = true;
                    *self.devices.lock().unwrap() = [DeviceStatus::Pending; 3];
                    return Ok(self.start(|active, _, states| {
                        probe_devices(active, states, |i| match i {
                            0 => Board::open().map(|_| ()),
                            1 => Keyboard::open()
                                .and_then(|keyboard| keyboard.settings().map(|_| ())),
                            _ => dram::detect(crate::component),
                        });
                        String::new()
                    }));
                }
            }
            Command::Stop => {
                self.active.store(false, Ordering::Release);
            }
            Command::Apply(targets, effect) => {
                validate(targets, effect)?;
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
        Ok(Status {
            running: self.job.is_some() && !self.probing,
            note: self.note.lock().unwrap().clone(),
            devices: *self.devices.lock().unwrap(),
        })
    }

    fn start(
        &mut self,
        work: impl FnOnce(&AtomicBool, &Mutex<String>, &DeviceStates) -> String + Send + 'static,
    ) -> Status {
        if self.job.is_some() {
            return Status {
                running: !self.probing,
                note: if self.probing {
                    "正在检测设备，请稍后重试"
                } else {
                    "灯效正在运行，请先停止发送"
                }
                .into(),
                devices: *self.devices.lock().unwrap(),
            };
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
        Status {
            running: !self.probing,
            note: self.note.lock().unwrap().clone(),
            devices: *self.devices.lock().unwrap(),
        }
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

fn validate(targets: Targets, effect: Effect) -> io::Result<()> {
    if !(targets.keyboard || targets.strips || targets.memory)
        || targets.header > 3
        || targets.leds > 120
        || (targets.strips && targets.leds == 0)
        || effect.mode > CROSSFADE
        || effect.is_gradient() != effect.end_color.is_some()
        || effect.end_color.is_some_and(|color| color > 0xffffff)
        || effect.brightness > 100
        || effect.speed > 100
        || effect.color > 0xffffff
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_only_detection_reports_connected_memory_without_starting_playback() {
        let mut player = Player {
            active: Default::default(),
            note: Default::default(),
            devices: Default::default(),
            job: None,
            probing: true,
        };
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
}
