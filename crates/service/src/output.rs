//! The playback thread owns the device handles and one monotonic frame clock.
use crate::lighting::{
    self, CROSSFADE, CherryConfig, Command, DeviceStatus, Effect, GRADIENT, LightingConfig,
    LogitechConfig, Status, Targets, validate, validate_cherry_config, validate_logitech_config,
};
use mdc_core::{
    dram,
    rgb::{
        self, Board, Keyboard, KeyboardSettings, Zone,
        logitech::{CachedIndices, HardwareState, LogitechProXRapid, PRO_X_RAPID_KEYS},
    },
};
use std::{
    fs, io,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const SLOTS: usize = 4;
const MAX_BUSY_SKIPS: u8 = 8;

fn board_zones(layout: &rgb::Layout, header: u8) -> io::Result<Vec<Zone>> {
    let mut zones = Vec::new();
    if matches!(header, lighting::FIXED_ONLY | lighting::ALL_BOARD_ZONES) && layout.fixed_leds > 0 {
        zones.push(Zone::Fixed);
    }
    for i in 0..layout.strips {
        if matches!(header, 0 | lighting::ALL_BOARD_ZONES) || header == i + 1 {
            zones.push(Zone::Strip(i));
        }
    }
    if zones.is_empty() {
        return Err(io::Error::other("固件未报告所选主板灯区"));
    }
    Ok(zones)
}

fn board_output(mut board: Board, targets: Targets, effect: Effect) -> io::Result<Output> {
    let zones = board_zones(board.layout(), targets.header)?;
    let mut fixed = vec![0; board.layout().fixed_leds as usize];
    let name = match targets.header {
        0 => format!("{} 路 ARGB", board.layout().strips),
        lighting::FIXED_ONLY => "板载灯区".to_owned(),
        lighting::ALL_BOARD_ZONES => "主板全部灯区".to_owned(),
        n => format!("ARGB {n}"),
    };
    Ok(Output {
        name,
        reconnect: false,
        in_sync: None,
        send: Box::new(move |pixels, phase| {
            for &zone in &zones {
                if zone == Zone::Fixed {
                    fill_pixels(&mut fixed, effect, phase);
                    board.show(zone, &fixed)?;
                } else {
                    board.show(zone, pixels)?;
                }
            }
            Ok(())
        }),
    })
}

type SendFrame = Box<dyn FnMut(&[u32], f32) -> io::Result<()>>;
type DeviceStates = Arc<Mutex<[DeviceStatus; SLOTS]>>;
type LogitechHwState = Arc<Mutex<Option<HardwareState>>>;
type CherryHwState = Arc<Mutex<Option<KeyboardSettings>>>;

#[derive(Default, Clone, PartialEq, Eq)]
struct WatchPlan {
    sync_static: Option<Effect>,
    standalone_static: Option<LogitechConfig>,
}

#[derive(Default)]
struct WatchWake {
    logitech: bool,
    cherry: bool,
}

struct CountGuard(Arc<AtomicUsize>);
impl CountGuard {
    fn acquire(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter.clone())
    }
}
impl Drop for CountGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Guarantees the wrapped device (and its Windows HID Lease) is dropped BEFORE
/// the handle-held counter decrements to zero.
struct LeasedDevice<T> {
    dev: T,
    _guard: CountGuard,
}

impl<T> LeasedDevice<T> {
    fn open(
        handle_held: &Arc<AtomicUsize>,
        hw_lock: &Mutex<()>,
        active: &AtomicBool,
        open_fn: impl FnOnce() -> io::Result<T>,
    ) -> io::Result<Self> {
        wait_until_zero(handle_held, active, Duration::from_secs(2));
        if !active.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "已停止发送"));
        }
        let _lock = hw_lock.lock().unwrap();
        if !active.load(Ordering::Acquire) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "已停止发送"));
        }
        let guard = CountGuard::acquire(handle_held);
        let dev = open_fn()?;
        Ok(Self { dev, _guard: guard })
    }
}

fn static_frame_for_logitech(cfg: &LogitechConfig) -> io::Result<[u32; PRO_X_RAPID_KEYS]> {
    match cfg {
        LogitechConfig::PerKey { paint, brightness } => {
            LogitechConfig::per_key_colors(paint, *brightness)
        }
        LogitechConfig::Effect(effect) => Ok(effect.logitech_frame(0.)),
    }
}

fn wait_until_zero(counter: &AtomicUsize, active: &AtomicBool, max_wait: Duration) -> bool {
    let deadline = Instant::now() + max_wait;
    while counter.load(Ordering::Acquire) > 0 && active.load(Ordering::Acquire) {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
    counter.load(Ordering::Acquire) == 0
}

struct LogitechWatchCtx<'a> {
    hw_lock: &'a Mutex<()>,
    busy: &'a AtomicUsize,
    sync_held: &'a AtomicUsize,
    epoch: &'a AtomicU64,
    plan: &'a Mutex<WatchPlan>,
    states: &'a DeviceStates,
    hw: &'a LogitechHwState,
    logitech_note: &'a Mutex<String>,
}

impl LogitechWatchCtx<'_> {
    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire) > 0 || self.sync_held.load(Ordering::Acquire) > 0
    }
}

fn watcher_step(
    ctx: &LogitechWatchCtx<'_>,
    was_disconnected: &mut bool,
    connected: impl Fn() -> bool,
    poll_hw: impl FnOnce() -> io::Result<HardwareState>,
    mut restore_frame: impl FnMut(&[u32; PRO_X_RAPID_KEYS]) -> io::Result<HardwareState>,
) {
    let Ok(_hw_guard) = ctx.hw_lock.try_lock() else {
        return;
    };
    if ctx.is_busy() {
        return;
    }
    let epoch_before = ctx.epoch.load(Ordering::Acquire);
    let still_current = || ctx.epoch.load(Ordering::Acquire) == epoch_before && !ctx.is_busy();

    if !connected() {
        *was_disconnected = true;
        if !still_current() {
            return;
        }
        *ctx.hw.lock().unwrap() = None;
        let mut st = ctx.states.lock().unwrap();
        if st[3] != DeviceStatus::Unavailable {
            st[3] = DeviceStatus::Unavailable;
        }
        return;
    }

    let state = match poll_hw() {
        Ok(state) => state,
        Err(e) => {
            if e.kind() == io::ErrorKind::NotFound || !connected() {
                *was_disconnected = true;
                if still_current() {
                    *ctx.hw.lock().unwrap() = None;
                    let mut st = ctx.states.lock().unwrap();
                    if st[3] != DeviceStatus::Unavailable {
                        st[3] = DeviceStatus::Unavailable;
                    }
                }
            }
            return;
        }
    };

    if !still_current() {
        return;
    }

    // Re-read the live watch plan AFTER hardware I/O so an intervening Stop/Release
    // is never undone by a stale pre-I/O snapshot.
    let plan = ctx.plan.lock().unwrap().clone();
    let needs_restore = !state.sw_controlled || *was_disconnected;
    if needs_restore && let Some(effect) = plan.sync_static {
        if !still_current() {
            return;
        }
        let frame = effect.logitech_frame(0.);
        let Ok(final_hw) = restore_frame(&frame) else {
            return;
        };
        if !still_current() {
            return;
        }
        *ctx.hw.lock().unwrap() = Some(final_hw);
        ctx.states.lock().unwrap()[3] = DeviceStatus::Sent;
        *was_disconnected = false;
        return;
    }
    if needs_restore && let Some(cfg) = &plan.standalone_static {
        if !still_current() {
            return;
        }
        let Ok(frame) = static_frame_for_logitech(cfg) else {
            return;
        };
        let Ok(final_hw) = restore_frame(&frame) else {
            return;
        };
        if !still_current() {
            return;
        }
        *ctx.hw.lock().unwrap() = Some(final_hw);
        ctx.states.lock().unwrap()[3] = DeviceStatus::Sent;
        *ctx.logitech_note.lock().unwrap() = "PRO X TKL RAPID 重连后已自动恢复独立灯效".into();
        *was_disconnected = false;
        return;
    }

    if !still_current() {
        return;
    }
    *ctx.hw.lock().unwrap() = Some(state);
    let mut st = ctx.states.lock().unwrap();
    if matches!(
        st[3],
        DeviceStatus::Unknown | DeviceStatus::Unavailable | DeviceStatus::Failed
    ) {
        st[3] = DeviceStatus::Ready;
    }
    *was_disconnected = false;
}

struct CherryWatchCtx<'a> {
    hw_lock: &'a Mutex<()>,
    busy: &'a AtomicUsize,
    sync_held: &'a AtomicUsize,
    epoch: &'a AtomicU64,
    states: &'a DeviceStates,
    hw: &'a CherryHwState,
}

impl CherryWatchCtx<'_> {
    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire) > 0 || self.sync_held.load(Ordering::Acquire) > 0
    }
}

/// Strictly read-only CHERRY watcher: tracks USB plug/unplug and hardware settings
/// without ever re-flashing CHERRY's onboard storage.
fn cherry_watcher_step<K>(
    ctx: &CherryWatchCtx<'_>,
    connected: impl Fn() -> bool,
    open: impl FnOnce() -> io::Result<K>,
    read_hw: impl Fn(&K) -> io::Result<KeyboardSettings>,
) {
    let Ok(_hw_guard) = ctx.hw_lock.try_lock() else {
        return;
    };
    if ctx.is_busy() {
        return;
    }
    let epoch_before = ctx.epoch.load(Ordering::Acquire);
    let still_current = || ctx.epoch.load(Ordering::Acquire) == epoch_before && !ctx.is_busy();

    if !connected() {
        if !still_current() {
            return;
        }
        *ctx.hw.lock().unwrap() = None;
        let mut st = ctx.states.lock().unwrap();
        if st[1] != DeviceStatus::Unavailable {
            st[1] = DeviceStatus::Unavailable;
        }
        return;
    }
    let Ok(kb) = open() else {
        if !connected() && still_current() {
            *ctx.hw.lock().unwrap() = None;
            let mut st = ctx.states.lock().unwrap();
            if st[1] != DeviceStatus::Unavailable {
                st[1] = DeviceStatus::Unavailable;
            }
        }
        return;
    };
    let Ok(settings) = read_hw(&kb) else {
        return;
    };
    if !still_current() {
        return;
    }
    *ctx.hw.lock().unwrap() = Some(settings);
    let mut st = ctx.states.lock().unwrap();
    if matches!(
        st[1],
        DeviceStatus::Unknown | DeviceStatus::Unavailable | DeviceStatus::Failed
    ) {
        st[1] = DeviceStatus::Ready;
    }
}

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
    let mut busy_streak = 0u8;
    Box::new(move |pixels, phase| {
        let result = send(pixels, phase);
        match &result {
            Ok(()) => {
                busy_streak = 0;
                record(&states, index, success, result)
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock && busy_streak < MAX_BUSY_SKIPS => {
                busy_streak += 1;
                result
            }
            Err(_) => {
                busy_streak = 0;
                record(&states, index, success, result)
            }
        }
    })
}
struct Output {
    name: String,
    reconnect: bool,
    in_sync: Option<Arc<AtomicBool>>,
    send: SendFrame,
}

impl Output {
    fn still_in_sync(&self) -> bool {
        self.in_sync
            .as_ref()
            .is_none_or(|flag| flag.load(Ordering::Acquire))
    }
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
            logitech: false,
            memory: false,
            strips: true,
            header: 0,
            leds,
        },
        effect,
        active,
        None,
        &[],
        |req, _| {
            let mut slot_notes: [Option<String>; SLOTS] = Default::default();
            for (slot, note) in initial_notes
                .take()
                .unwrap_or_default()
                .into_iter()
                .enumerate()
            {
                if slot < SLOTS {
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
                    logitech: false,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProbeOutcome {
    Ready,
    Unavailable,
    Skipped,
}

fn probe_devices(
    active: &AtomicBool,
    states: &DeviceStates,
    slots: &[usize],
    previous: [DeviceStatus; SLOTS],
    mut discover: impl FnMut(usize) -> ProbeOutcome,
) {
    let mut probed = [false; SLOTS];
    for &i in slots {
        if !active.load(Ordering::Acquire) {
            break;
        }
        probed[i] = true;
        match discover(i) {
            ProbeOutcome::Ready => states.lock().unwrap()[i] = DeviceStatus::Ready,
            ProbeOutcome::Unavailable => states.lock().unwrap()[i] = DeviceStatus::Unavailable,
            ProbeOutcome::Skipped => {
                let mut st = states.lock().unwrap();
                if st[i] == DeviceStatus::Pending {
                    st[i] = previous[i];
                }
            }
        }
    }
    let mut st = states.lock().unwrap();
    for &i in slots {
        if !probed[i] && st[i] == DeviceStatus::Pending {
            st[i] = previous[i];
        }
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
        thread::sleep(remain.min(Duration::from_millis(25)));
    }
}

fn sleep_until_frame(total: Duration, active: &AtomicBool, outputs: &[(usize, Output)]) {
    let deadline = Instant::now() + total;
    while active.load(Ordering::Acquire) && outputs.iter().all(|(_, o)| o.still_in_sync()) {
        let remain = deadline.saturating_duration_since(Instant::now());
        if remain.is_zero() {
            break;
        }
        thread::sleep(remain.min(Duration::from_millis(20)));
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

fn collect_notes(slot_notes: &[Option<String>; SLOTS]) -> Vec<String> {
    slot_notes.iter().flatten().cloned().collect()
}

fn join_notes(slot_notes: &[Option<String>; SLOTS]) -> String {
    collect_notes(slot_notes).join(" · ")
}

fn target_slots(targets: Targets) -> [bool; SLOTS] {
    [
        targets.strips,
        targets.keyboard,
        targets.memory,
        targets.logitech,
    ]
}

fn set_target_slot(targets: &mut Targets, slot: usize, value: bool) {
    match slot {
        0 => targets.strips = value,
        1 => targets.keyboard = value,
        2 => targets.memory = value,
        _ => targets.logitech = value,
    }
}

struct Attempt {
    outputs: Vec<(usize, Output)>,
    slot_notes: [Option<String>; SLOTS],
    retry: Targets,
}

#[derive(Clone, Default)]
struct SyncPeripheralHandles {
    board_layout: Arc<Mutex<Option<rgb::Layout>>>,
    reopen_board: Arc<AtomicBool>,
    static_notes: Arc<Mutex<[Option<String>; SLOTS]>>,
    cherry_in_sync: Arc<AtomicBool>,
    cherry_handle_held: Arc<AtomicUsize>,
    cherry_hw_lock: Arc<Mutex<()>>,
    cherry_hw: CherryHwState,
    logitech_in_sync: Arc<AtomicBool>,
    logitech_handle_held: Arc<AtomicUsize>,
    logitech_hw_lock: Arc<Mutex<()>>,
    logitech_hw: LogitechHwState,
}

fn open_targets(
    targets: Targets,
    effect: Effect,
    active: &AtomicBool,
    states: &DeviceStates,
    peripherals: &SyncPeripheralHandles,
) -> Attempt {
    let mut outputs = Vec::new();
    let mut slot_notes: [Option<String>; SLOTS] = Default::default();
    let mut retry = Targets {
        keyboard: false,
        logitech: false,
        memory: false,
        strips: false,
        ..targets
    };
    let is_active = active.load(Ordering::Acquire);
    let run_strips = targets.strips && is_active;
    let run_cherry =
        targets.keyboard && is_active && peripherals.cherry_in_sync.load(Ordering::Acquire);
    let run_memory = targets.memory && is_active;
    let run_logitech =
        targets.logitech && is_active && peripherals.logitech_in_sync.load(Ordering::Acquire);
    {
        let mut st = states.lock().unwrap();
        for (i, mark) in [run_strips, run_cherry, run_memory, run_logitech]
            .into_iter()
            .enumerate()
        {
            if mark {
                st[i] = DeviceStatus::Pending;
            }
        }
    }
    let sent = if effect.animated() {
        DeviceStatus::Playing
    } else {
        DeviceStatus::Sent
    };
    if run_cherry && active.load(Ordering::Acquire) {
        if effect.streams_color() {
            wait_until_zero(
                &peripherals.cherry_handle_held,
                active,
                Duration::from_secs(2),
            );
            let _hw_lock = peripherals.cherry_hw_lock.lock().unwrap();
            if active.load(Ordering::Acquire) && peripherals.cherry_in_sync.load(Ordering::Acquire)
            {
                let guard = CountGuard::acquire(&peripherals.cherry_handle_held);
                match Keyboard::open() {
                    Ok(keyboard) => {
                        let leased = LeasedDevice {
                            dev: keyboard,
                            _guard: guard,
                        };
                        if peripherals.cherry_in_sync.load(Ordering::Acquire) {
                            let in_sync = peripherals.cherry_in_sync.clone();
                            let in_sync_check = in_sync.clone();
                            let states_ref = states.clone();
                            let hw_ref = peripherals.cherry_hw.clone();
                            let mut hw_synced = false;
                            outputs.push((
                                1,
                                Output {
                                    name: "CHERRY".into(),
                                    reconnect: true,
                                    in_sync: Some(in_sync),
                                    send: Box::new(move |pixels, _| {
                                        if !in_sync_check.load(Ordering::Acquire) {
                                            return Err(io::Error::new(
                                                io::ErrorKind::Interrupted,
                                                "已切换为独立灯效",
                                            ));
                                        }
                                        let res = leased.dev.show(pixels[0]);
                                        if res.is_ok() && !hw_synced {
                                            if let Ok(settings) = leased.dev.settings() {
                                                *hw_ref.lock().unwrap() = Some(settings);
                                            }
                                            hw_synced = true;
                                        } else if res.is_err() {
                                            if in_sync_check.load(Ordering::Acquire) {
                                                let conn = Keyboard::connected();
                                                *hw_ref.lock().unwrap() = None;
                                                states_ref.lock().unwrap()[1] = if conn {
                                                    DeviceStatus::Failed
                                                } else {
                                                    DeviceStatus::Unavailable
                                                };
                                            }
                                            return res;
                                        }
                                        record(&states_ref, 1, sent, res)
                                    }),
                                },
                            ));
                        }
                    }
                    Err(e) => {
                        drop(guard);
                        if peripherals.cherry_in_sync.load(Ordering::Acquire) {
                            let conn = Keyboard::connected();
                            if !conn {
                                *peripherals.cherry_hw.lock().unwrap() = None;
                            }
                            states.lock().unwrap()[1] = if conn {
                                DeviceStatus::Failed
                            } else {
                                DeviceStatus::Unavailable
                            };
                            slot_notes[1] = Some(format!("CHERRY 未确认。{e}"));
                            retry.keyboard = true;
                        }
                    }
                }
            }
        } else if let Some(mode) = effect.keyboard_mode() {
            wait_until_zero(
                &peripherals.cherry_handle_held,
                active,
                Duration::from_secs(2),
            );
            let _hw_lock = peripherals.cherry_hw_lock.lock().unwrap();
            if active.load(Ordering::Acquire) && peripherals.cherry_in_sync.load(Ordering::Acquire)
            {
                let guard = CountGuard::acquire(&peripherals.cherry_handle_held);
                let res = Keyboard::open().and_then(|keyboard| {
                    let leased = LeasedDevice {
                        dev: keyboard,
                        _guard: guard,
                    };
                    if !peripherals.cherry_in_sync.load(Ordering::Acquire) {
                        return Err(io::Error::new(
                            io::ErrorKind::Interrupted,
                            "已切换为独立灯效",
                        ));
                    }
                    leased
                        .dev
                        .set(mode, effect.color, effect.brightness, effect.speed)?;
                    let settings = leased.dev.settings().ok();
                    Ok(settings)
                });
                if peripherals.cherry_in_sync.load(Ordering::Acquire) {
                    match res {
                        Ok(settings) => {
                            if let Some(settings) = settings {
                                *peripherals.cherry_hw.lock().unwrap() = Some(settings);
                            }
                            states.lock().unwrap()[1] = DeviceStatus::Verified;
                            slot_notes[1] = Some("CHERRY 已响应".into());
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(e) => {
                            let conn = Keyboard::connected();
                            if !conn {
                                *peripherals.cherry_hw.lock().unwrap() = None;
                            }
                            states.lock().unwrap()[1] = if conn {
                                DeviceStatus::Failed
                            } else {
                                DeviceStatus::Unavailable
                            };
                            slot_notes[1] = Some(format!("CHERRY 未确认。{e}"));
                            retry.keyboard = true;
                        }
                    }
                }
            }
        } else if peripherals.cherry_in_sync.load(Ordering::Acquire) {
            states.lock().unwrap()[1] = DeviceStatus::Skipped;
            slot_notes[1] = Some("CHERRY 不支持此灯效，已跳过".into());
        }
    }
    if run_strips && active.load(Ordering::Acquire) {
        let result = Board::open();
        *peripherals.board_layout.lock().unwrap() =
            result.as_ref().ok().map(|b| b.layout().clone());
        match result.and_then(|b| board_output(b, targets, effect)) {
            Ok(mut output) => {
                output.send = tracked(states, 0, sent, output.send);
                outputs.push((0, output));
            }
            Err(e) => {
                states.lock().unwrap()[0] = DeviceStatus::Failed;
                slot_notes[0] = Some(format!("ARGB 未完成。{e}"));
                retry.strips = true;
            }
        }
    }
    if run_memory && active.load(Ordering::Acquire) {
        if !effect.supports_memory() {
            states.lock().unwrap()[2] = DeviceStatus::Skipped;
            slot_notes[2] = Some("内存不支持此灯效，已跳过".into());
        } else {
            match dram::Memory::open(crate::module_path) {
                Ok(mut memory) => {
                    let info = memory.info();
                    let name = format!("{} 条内存", info.count);
                    if effect.animated() {
                        outputs.push((
                            2,
                            Output {
                                name,
                                reconnect: false,
                                in_sync: None,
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
    if run_logitech && active.load(Ordering::Acquire) {
        if !effect.supports_logitech() {
            if peripherals.logitech_in_sync.load(Ordering::Acquire) {
                states.lock().unwrap()[3] = DeviceStatus::Skipped;
                slot_notes[3] = Some("PRO X TKL RAPID 不支持此灯效，已跳过".into());
            }
        } else {
            wait_until_zero(
                &peripherals.logitech_handle_held,
                active,
                Duration::from_secs(2),
            );
            let _hw_lock = peripherals.logitech_hw_lock.lock().unwrap();
            if active.load(Ordering::Acquire)
                && peripherals.logitech_in_sync.load(Ordering::Acquire)
            {
                let guard = CountGuard::acquire(&peripherals.logitech_handle_held);
                match LogitechProXRapid::open() {
                    Ok(kb) => {
                        let mut leased = LeasedDevice {
                            dev: kb,
                            _guard: guard,
                        };
                        if peripherals.logitech_in_sync.load(Ordering::Acquire) {
                            let in_sync = peripherals.logitech_in_sync.clone();
                            let in_sync_check = in_sync.clone();
                            let states_ref = states.clone();
                            let hw_ref = peripherals.logitech_hw.clone();
                            let mut hw_synced = false;
                            outputs.push((
                                3,
                                Output {
                                    name: "PRO X TKL RAPID".into(),
                                    reconnect: true,
                                    in_sync: Some(in_sync),
                                    send: Box::new(move |_, phase| {
                                        if !in_sync_check.load(Ordering::Acquire) {
                                            return Err(io::Error::new(
                                                io::ErrorKind::Interrupted,
                                                "已切换为独立灯效",
                                            ));
                                        }
                                        let frame = effect.logitech_frame(phase);
                                        let res = leased.dev.show_keys(&frame).map(|_| ());
                                        if res.is_ok() && !hw_synced {
                                            if let Ok(state) = leased.dev.hardware_state() {
                                                *hw_ref.lock().unwrap() = Some(state);
                                            }
                                            hw_synced = true;
                                        } else if res.is_err() {
                                            if in_sync_check.load(Ordering::Acquire) {
                                                let conn = LogitechProXRapid::connected();
                                                *hw_ref.lock().unwrap() = None;
                                                states_ref.lock().unwrap()[3] = if conn {
                                                    DeviceStatus::Failed
                                                } else {
                                                    DeviceStatus::Unavailable
                                                };
                                            }
                                            return res;
                                        }
                                        record(&states_ref, 3, sent, res)
                                    }),
                                },
                            ));
                        }
                    }
                    Err(e) => {
                        drop(guard);
                        if peripherals.logitech_in_sync.load(Ordering::Acquire) {
                            let conn = e.kind() != io::ErrorKind::NotFound
                                && LogitechProXRapid::connected();
                            if !conn {
                                *peripherals.logitech_hw.lock().unwrap() = None;
                            }
                            states.lock().unwrap()[3] = if conn {
                                DeviceStatus::Failed
                            } else {
                                DeviceStatus::Unavailable
                            };
                            slot_notes[3] = Some(format!("PRO X TKL RAPID 未确认。{e}"));
                            retry.logitech = true;
                        }
                    }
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

fn next_retry_delay(
    delays: &mut impl Iterator<Item = Duration>,
    remaining: Targets,
    effect: Effect,
) -> Option<Duration> {
    if !remaining.any() {
        return None;
    }
    delays.next().or_else(|| {
        (remaining.logitech || (remaining.keyboard && effect.streams_color()))
            .then_some(Duration::from_secs(2))
    })
}

fn clear_detached_targets(remaining: &mut Targets, sync_flags: Option<&SyncPeripheralHandles>) {
    if let Some(flags) = sync_flags {
        if !flags.cherry_in_sync.load(Ordering::Acquire) {
            remaining.keyboard = false;
        }
        if !flags.logitech_in_sync.load(Ordering::Acquire) {
            remaining.logitech = false;
        }
    }
}

fn merge_attempt(
    attempted: Targets,
    mut res: Attempt,
    slot_notes: &mut [Option<String>; SLOTS],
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
    sync_flags: Option<&SyncPeripheralHandles>,
    retry_delays: &[Duration],
    mut open: impl FnMut(Targets, &AtomicBool) -> Attempt,
    mut live: impl FnMut(String),
) -> String {
    let mut remaining = targets;
    // A board-only restore replaces slot zero and retains the other devices' results.
    let mut slot_notes = sync_flags
        .map(|flags| flags.static_notes.lock().unwrap().clone())
        .unwrap_or_default();
    let resending_board = slot_notes[0].is_some();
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
                if !out.still_in_sync() {
                    continue;
                }
                match (out.send)(&pixels, 0.) {
                    Ok(()) if slot == 0 && resending_board => {
                        slot_notes[slot] = Some(format!("{} 已补发", out.name))
                    }
                    Ok(()) => slot_notes[slot] = Some(format!("{} 已发送", out.name)),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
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
            clear_detached_targets(&mut remaining, sync_flags);
            if let Some(flags) = sync_flags {
                *flags.static_notes.lock().unwrap() = slot_notes.clone();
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
            clear_detached_targets(&mut remaining, sync_flags);
            if !remaining.any() {
                return join_notes(&slot_notes);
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

    clear_detached_targets(&mut remaining, sync_flags);
    let mut pixels = vec![0; usize::from(targets.leds.max(1))];
    let mut previous = None;
    let mut status_dirty = true;
    let mut board_retry = None;
    let mut board_delays = STARTUP_RETRY_DELAYS.iter();
    let mut memory_retry = None;
    let mut memory_delays = STARTUP_RETRY_DELAYS.iter();
    if remaining.memory && retry_delays.is_empty() && sync_flags.is_some() {
        remaining.memory = false;
        memory_retry = memory_delays.next().map(|delay| Instant::now() + *delay);
    }
    let mut next_retry =
        next_retry_delay(&mut delays, remaining, effect).map(|d| Instant::now() + d);
    let mut busy_streaks = [0u8; SLOTS];
    let start = Instant::now();
    while active.load(Ordering::Acquire) {
        // A retained HID handle can survive sleep with stale direct-mode flags.
        // Drop the lease before opening a fresh handle on this same playback thread.
        if targets.strips
            && sync_flags.is_some_and(|flags| flags.reopen_board.swap(false, Ordering::AcqRel))
        {
            outputs.retain(|(slot, _)| *slot != 0);
            remaining.strips = false;
            board_delays = STARTUP_RETRY_DELAYS.iter();
            board_retry = Some(Instant::now());
        }
        if board_retry.is_some_and(|at| Instant::now() >= at) {
            let mut attempt = open(board_only(targets), active);
            slot_notes[0] = attempt.slot_notes[0].take();
            outputs.extend(attempt.outputs);
            board_retry = if attempt.retry.strips {
                board_delays.next().map(|delay| Instant::now() + *delay)
            } else {
                None
            };
            busy_streaks[0] = 0;
            previous = None;
            status_dirty = true;
        }
        if memory_retry.is_some_and(|at| Instant::now() >= at) {
            let mut attempt = open(memory_only(targets), active);
            slot_notes[2] = attempt.slot_notes[2].take();
            outputs.extend(attempt.outputs);
            memory_retry = if attempt.retry.memory {
                memory_delays.next().map(|delay| Instant::now() + *delay)
            } else {
                None
            };
            busy_streaks[2] = 0;
            previous = None;
            status_dirty = true;
        }
        // Evict detached peripherals BEFORE any frame-skip check so standalone
        // commands or Release can reclaim the USB Lease immediately even during
        // slow breathing extrema or brightness == 0.
        let before_evict = outputs.len();
        outputs.retain(|(_, out)| out.still_in_sync());
        if outputs.len() != before_evict {
            status_dirty = true;
        }
        clear_detached_targets(&mut remaining, sync_flags);
        if !remaining.any() {
            next_retry = None;
        }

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
            clear_detached_targets(&mut remaining, sync_flags);
            next_retry =
                next_retry_delay(&mut delays, remaining, effect).map(|d| Instant::now() + d);
            previous = None;
            status_dirty = true;
        }
        if outputs.is_empty() {
            let Some(deadline) = next_retry
                .into_iter()
                .chain(board_retry)
                .chain(memory_retry)
                .min()
            else {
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
            sleep_until_frame(next.saturating_sub(start.elapsed()), active, &outputs);
            continue;
        }
        fill_pixels(&mut pixels, effect, phase);
        let count = outputs.len();
        let mut any_busy_skipped = false;
        outputs.retain_mut(|(slot, output)| {
            if !active.load(Ordering::Acquire) {
                return true;
            }
            if !output.still_in_sync() {
                return false;
            }
            if let Err(e) = (output.send)(&pixels, phase) {
                if e.kind() == io::ErrorKind::WouldBlock && busy_streaks[*slot] < MAX_BUSY_SKIPS {
                    busy_streaks[*slot] += 1;
                    any_busy_skipped = true;
                    return true;
                }
                busy_streaks[*slot] = 0;
                if e.kind() != io::ErrorKind::Interrupted {
                    if output.reconnect && output.still_in_sync() {
                        slot_notes[*slot] =
                            Some(format!("{} 已断开，重连后将自动恢复", output.name));
                        set_target_slot(&mut remaining, *slot, true);
                        next_retry = Some(Instant::now() + Duration::from_secs(2));
                    } else if output.still_in_sync() {
                        slot_notes[*slot] = Some(format!("{} 未完成。{e}", output.name));
                        if *slot == 0 && targets.strips && sync_flags.is_some() {
                            board_retry = board_delays.next().map(|delay| Instant::now() + *delay);
                        } else if *slot == 2 && targets.memory && sync_flags.is_some() {
                            memory_retry =
                                memory_delays.next().map(|delay| Instant::now() + *delay);
                        }
                    }
                }
                return false;
            }
            busy_streaks[*slot] = 0;
            if *slot == 2 {
                memory_delays = STARTUP_RETRY_DELAYS.iter();
            }
            true
        });
        if !active.load(Ordering::Acquire) {
            break;
        }
        clear_detached_targets(&mut remaining, sync_flags);
        if !remaining.any() {
            next_retry = None;
        }
        if outputs.is_empty() {
            status_dirty = true;
            if next_retry.is_none() && board_retry.is_none() && memory_retry.is_none() {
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
        previous = if any_busy_skipped { None } else { Some(color) };
        sleep_until_frame(next.saturating_sub(start.elapsed()), active, &outputs);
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
    peripherals: &SyncPeripheralHandles,
    live: impl FnMut(String),
) -> String {
    play_with_retries(
        targets,
        effect,
        active,
        Some(peripherals),
        &[],
        |t, active| open_targets(t, effect, active, states, peripherals),
        live,
    )
}

fn run_startup(
    targets: Targets,
    effect: Effect,
    active: &AtomicBool,
    states: &DeviceStates,
    peripherals: &SyncPeripheralHandles,
    live: impl FnMut(String),
) -> String {
    play_with_retries(
        targets,
        effect,
        active,
        Some(peripherals),
        &STARTUP_RETRY_DELAYS,
        |t, active| open_targets(t, effect, active, states, peripherals),
        live,
    )
}

struct StandaloneDevice<'a, H> {
    states: &'a DeviceStates,
    hw: &'a Mutex<Option<H>>,
    hw_lock: &'a Mutex<()>,
    handle_held: &'a Arc<AtomicUsize>,
}

fn run_cherry_standalone(
    cfg: CherryConfig,
    active: &AtomicBool,
    dev: &StandaloneDevice<'_, KeyboardSettings>,
    mut live: impl FnMut(String),
) -> String {
    let states = dev.states;
    let hw = dev.hw;
    let hw_lock = dev.hw_lock;
    let handle_held = dev.handle_held;
    states.lock().unwrap()[1] = DeviceStatus::Pending;
    let keyboard = match LeasedDevice::open(handle_held, hw_lock, active, Keyboard::open) {
        Ok(kb) => kb,
        Err(e) if e.kind() == io::ErrorKind::Interrupted => return "已停止发送".into(),
        Err(e) => {
            let conn = Keyboard::connected();
            if !conn {
                *hw.lock().unwrap() = None;
            }
            states.lock().unwrap()[1] = if conn {
                DeviceStatus::Failed
            } else {
                DeviceStatus::Unavailable
            };
            return format!("CHERRY 未确认。{e}");
        }
    };

    match cfg {
        CherryConfig::PerKey { paint, brightness } => {
            let colors = match CherryConfig::per_key_colors(&paint, brightness) {
                Ok(c) => c,
                Err(e) => {
                    states.lock().unwrap()[1] = DeviceStatus::Failed;
                    return format!("CHERRY 逐键配色无效。{e}");
                }
            };
            if !active.load(Ordering::Acquire) {
                return "已停止发送".into();
            }
            match record(
                states,
                1,
                DeviceStatus::Verified,
                keyboard.dev.show_keys(&colors),
            ) {
                Ok(()) => {
                    if let Ok(settings) = keyboard.dev.settings() {
                        *hw.lock().unwrap() = Some(settings);
                    }
                    "已发送 87 键配色，CHERRY 已确认逐键模式".into()
                }
                Err(e) => {
                    if !Keyboard::connected() {
                        *hw.lock().unwrap() = None;
                        states.lock().unwrap()[1] = DeviceStatus::Unavailable;
                    }
                    format!("逐键配色未完成。{e}")
                }
            }
        }
        CherryConfig::Effect(effect) if effect.streams_color() => {
            let mut kb = Some(keyboard);
            let mut previous = None;
            let mut started_note = false;
            let mut hw_synced = false;
            let start = Instant::now();
            while active.load(Ordering::Acquire) {
                if kb.is_none() {
                    match LeasedDevice::open(handle_held, hw_lock, active, Keyboard::open) {
                        Ok(reopened) => {
                            kb = Some(reopened);
                            previous = None;
                            started_note = false;
                            hw_synced = false;
                        }
                        Err(_) => {
                            sleep_active(Duration::from_secs(1), active);
                            continue;
                        }
                    }
                }
                let (phase, next) = tick(effect, start.elapsed().as_millis() as u64);
                let color = effect.color_at_phase(0., phase);
                if previous != Some(color) {
                    if kb.as_ref().unwrap().dev.show(color).is_err() {
                        kb = None;
                        let conn = Keyboard::connected();
                        *hw.lock().unwrap() = None;
                        states.lock().unwrap()[1] = if conn {
                            DeviceStatus::Failed
                        } else {
                            DeviceStatus::Unavailable
                        };
                        live("CHERRY 已断开，重连后将自动恢复".into());
                        sleep_active(Duration::from_secs(1), active);
                        continue;
                    }
                    previous = Some(color);
                }
                states.lock().unwrap()[1] = DeviceStatus::Playing;
                if !hw_synced {
                    if let Ok(settings) = kb.as_ref().unwrap().dev.settings() {
                        *hw.lock().unwrap() = Some(settings);
                    }
                    hw_synced = true;
                }
                if !started_note {
                    live(format!("CHERRY 正在播放{}", effect_label(effect.mode)));
                    started_note = true;
                }
                let remain = next.saturating_sub(start.elapsed());
                if !remain.is_zero() {
                    sleep_active(remain, active);
                }
            }
            "已停止发送，灯光可能保留最后一帧".into()
        }
        CherryConfig::Effect(effect) => {
            let Some(mode) = effect.keyboard_mode() else {
                states.lock().unwrap()[1] = DeviceStatus::Skipped;
                return "CHERRY 不支持此灯效".into();
            };
            let res = keyboard
                .dev
                .set(mode, effect.color, effect.brightness, effect.speed);
            match record(states, 1, DeviceStatus::Verified, res) {
                Ok(()) => {
                    if let Ok(settings) = keyboard.dev.settings() {
                        *hw.lock().unwrap() = Some(settings);
                    }
                    "CHERRY 独立灯效已应用".into()
                }
                Err(e) => {
                    if !Keyboard::connected() {
                        *hw.lock().unwrap() = None;
                        states.lock().unwrap()[1] = DeviceStatus::Unavailable;
                    }
                    format!("CHERRY 未完成。{e}")
                }
            }
        }
    }
}

fn run_logitech_standalone(
    cfg: LogitechConfig,
    active: &AtomicBool,
    dev: &StandaloneDevice<'_, HardwareState>,
    retry_delays: &[Duration],
    mut live: impl FnMut(String),
) -> String {
    let states = dev.states;
    let hw = dev.hw;
    let hw_lock = dev.hw_lock;
    let handle_held = dev.handle_held;
    states.lock().unwrap()[3] = DeviceStatus::Pending;
    let keep_waiting_animated =
        !retry_delays.is_empty() && matches!(cfg, LogitechConfig::Effect(e) if e.animated());
    let mut delays = retry_delays.iter().copied();
    let mut kb = loop {
        if !active.load(Ordering::Acquire) {
            return "已停止发送，灯光可能保留最后一帧".into();
        }
        match LeasedDevice::open(handle_held, hw_lock, active, LogitechProXRapid::open) {
            Ok(kb) => break kb,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                return "已停止发送，灯光可能保留最后一帧".into();
            }
            Err(e) => {
                let conn = e.kind() != io::ErrorKind::NotFound && LogitechProXRapid::connected();
                if !conn {
                    *hw.lock().unwrap() = None;
                }
                states.lock().unwrap()[3] = if conn {
                    DeviceStatus::Failed
                } else {
                    DeviceStatus::Unavailable
                };
                let msg = format!("PRO X TKL RAPID 未确认。{e}");
                let Some(delay) = delays
                    .next()
                    .or_else(|| keep_waiting_animated.then_some(Duration::from_secs(2)))
                else {
                    return msg;
                };
                live(msg);
                sleep_active(delay, active);
            }
        }
    };

    match cfg {
        LogitechConfig::PerKey { paint, brightness } => {
            let colors = match LogitechConfig::per_key_colors(&paint, brightness) {
                Ok(c) => c,
                Err(e) => {
                    states.lock().unwrap()[3] = DeviceStatus::Failed;
                    return format!("PRO X TKL RAPID 逐键配色无效。{e}");
                }
            };
            match record(
                states,
                3,
                DeviceStatus::Sent,
                kb.dev.show_keys(&colors).map(|_| ()),
            ) {
                Ok(()) => {
                    if let Ok(state) = kb.dev.hardware_state() {
                        *hw.lock().unwrap() = Some(state);
                    }
                    format!("已应用 {PRO_X_RAPID_KEYS} 键配色到 PRO X TKL RAPID")
                }
                Err(e) => {
                    if !LogitechProXRapid::connected() {
                        *hw.lock().unwrap() = None;
                        states.lock().unwrap()[3] = DeviceStatus::Unavailable;
                    }
                    format!("PRO X TKL RAPID 逐键配色未完成。{e}")
                }
            }
        }
        LogitechConfig::Effect(effect) if !effect.animated() => {
            let frame = effect.logitech_frame(0.);
            match record(
                states,
                3,
                DeviceStatus::Sent,
                kb.dev.show_keys(&frame).map(|_| ()),
            ) {
                Ok(()) => {
                    if let Ok(state) = kb.dev.hardware_state() {
                        *hw.lock().unwrap() = Some(state);
                    }
                    "PRO X TKL RAPID 独立灯效已应用".into()
                }
                Err(e) => {
                    if !LogitechProXRapid::connected() {
                        *hw.lock().unwrap() = None;
                        states.lock().unwrap()[3] = DeviceStatus::Unavailable;
                    }
                    format!("PRO X TKL RAPID 未完成。{e}")
                }
            }
        }
        LogitechConfig::Effect(effect) => {
            let mut kb = Some(kb);
            let mut started_note = false;
            let mut hw_synced = false;
            let start = Instant::now();
            while active.load(Ordering::Acquire) {
                if kb.is_none() {
                    match LeasedDevice::open(handle_held, hw_lock, active, LogitechProXRapid::open)
                    {
                        Ok(reopened) => {
                            kb = Some(reopened);
                            started_note = false;
                            hw_synced = false;
                        }
                        Err(_) => {
                            sleep_active(Duration::from_secs(1), active);
                            continue;
                        }
                    }
                }
                let (phase, next) = tick(effect, start.elapsed().as_millis() as u64);
                let frame = effect.logitech_frame(phase);
                let res = kb.as_mut().unwrap().dev.show_keys(&frame).map(|_| ());
                if res.is_err() {
                    kb = None;
                    let conn = LogitechProXRapid::connected();
                    *hw.lock().unwrap() = None;
                    states.lock().unwrap()[3] = if conn {
                        DeviceStatus::Failed
                    } else {
                        DeviceStatus::Unavailable
                    };
                    live("PRO X TKL RAPID 已断开，重连后将自动恢复".into());
                    sleep_active(Duration::from_secs(1), active);
                    continue;
                }
                states.lock().unwrap()[3] = DeviceStatus::Playing;
                if !hw_synced {
                    if let Ok(state) = kb.as_ref().unwrap().dev.hardware_state() {
                        *hw.lock().unwrap() = Some(state);
                    }
                    hw_synced = true;
                }
                if !started_note {
                    live(format!(
                        "PRO X TKL RAPID 正在播放{}",
                        effect_label(effect.mode)
                    ));
                    started_note = true;
                }
                let remain = next.saturating_sub(start.elapsed());
                if !remain.is_zero() {
                    sleep_active(remain, active);
                }
            }
            "已停止发送，灯光可能保留最后一帧".into()
        }
    }
}

fn board_only(targets: Targets) -> Targets {
    Targets {
        keyboard: false,
        logitech: false,
        memory: false,
        ..targets
    }
}

fn memory_only(targets: Targets) -> Targets {
    Targets {
        keyboard: false,
        logitech: false,
        strips: false,
        ..targets
    }
}

struct BoardRestore {
    config: LightingConfig,
    peripherals: SyncPeripheralHandles,
    deadline: Option<Instant>,
}

#[derive(Default)]
pub struct Player {
    board_layout: Arc<Mutex<Option<rgb::Layout>>>,
    board_restore: Option<BoardRestore>,
    config_path: Option<PathBuf>,
    config: Option<LightingConfig>,
    config_save_failed: bool,
    active: Arc<AtomicBool>,
    note: Arc<Mutex<String>>,
    devices: DeviceStates,
    probing: bool,
    job: Option<JoinHandle<()>>,
    cherry_config_path: Option<PathBuf>,
    cherry_config: Option<CherryConfig>,
    cherry_config_save_failed: bool,
    cherry_active: Arc<AtomicBool>,
    cherry_note: Arc<Mutex<String>>,
    cherry_job: Option<JoinHandle<()>>,
    cherry_busy: Arc<AtomicUsize>,
    cherry_in_sync: Arc<AtomicBool>,
    cherry_handle_held: Arc<AtomicUsize>,
    cherry_hw_lock: Arc<Mutex<()>>,
    cherry_gen: Arc<AtomicU64>,
    cherry_hw: CherryHwState,
    logitech_config_path: Option<PathBuf>,
    logitech_config: Option<LogitechConfig>,
    logitech_config_save_failed: bool,
    logitech_active: Arc<AtomicBool>,
    logitech_note: Arc<Mutex<String>>,
    logitech_job: Option<JoinHandle<()>>,
    logitech_busy: Arc<AtomicUsize>,
    logitech_in_sync: Arc<AtomicBool>,
    logitech_handle_held: Arc<AtomicUsize>,
    logitech_hw_lock: Arc<Mutex<()>>,
    logitech_gen: Arc<AtomicU64>,
    logitech_hw: LogitechHwState,
    logitech_watch: Arc<Mutex<WatchPlan>>,
    user_stopped_sync: bool,
    user_stopped_logitech: bool,
    watcher_active: Arc<AtomicBool>,
    watcher_wake: Arc<(Mutex<WatchWake>, Condvar)>,
    watcher: Option<JoinHandle<()>>,
}

impl Player {
    pub fn load(config_path: Option<PathBuf>) -> Self {
        let cherry_config_path = config_path
            .as_ref()
            .map(|p| p.with_file_name("cherry-keyboard.json"));
        let logitech_config_path = config_path
            .as_ref()
            .map(|p| p.with_file_name("logitech-keyboard.json"));
        let config = config_path.as_deref().and_then(lighting::load_config);
        let cherry_config = cherry_config_path
            .as_deref()
            .and_then(lighting::load_cherry_config);
        let logitech_config = logitech_config_path
            .as_deref()
            .and_then(lighting::load_logitech_config);
        let mut player = Self::default();
        player.config_path = config_path;
        player.config = config;
        player.cherry_config_path = cherry_config_path;
        player.cherry_config = cherry_config;
        player.logitech_config_path = logitech_config_path;
        player.logitech_config = logitech_config;
        player.refresh_watch_plan();
        player
    }

    /// Initialize without loading untrusted persisted configs when config directory
    /// hardening/verification fails, surfacing the failure reason to clients.
    pub fn load_untrusted(config_path: Option<PathBuf>, reason: &str) -> Self {
        let cherry_config_path = config_path
            .as_ref()
            .map(|p| p.with_file_name("cherry-keyboard.json"));
        let logitech_config_path = config_path
            .as_ref()
            .map(|p| p.with_file_name("logitech-keyboard.json"));
        let mut player = Self::default();
        player.config_path = config_path;
        player.cherry_config_path = cherry_config_path;
        player.logitech_config_path = logitech_config_path;
        player.config_save_failed = true;
        *player.note.lock().unwrap() = format!("配置目录校验失败，已暂停自动加载配置：{reason}");
        player
    }

    fn sync_peripherals(&self, targets: Targets) -> SyncPeripheralHandles {
        self.cherry_in_sync
            .store(targets.keyboard, Ordering::Release);
        self.logitech_in_sync
            .store(targets.logitech, Ordering::Release);
        if targets.keyboard {
            self.cherry_gen.fetch_add(1, Ordering::AcqRel);
        }
        if targets.logitech {
            self.logitech_gen.fetch_add(1, Ordering::AcqRel);
        }
        SyncPeripheralHandles {
            board_layout: self.board_layout.clone(),
            cherry_in_sync: self.cherry_in_sync.clone(),
            cherry_handle_held: self.cherry_handle_held.clone(),
            cherry_hw_lock: self.cherry_hw_lock.clone(),
            cherry_hw: self.cherry_hw.clone(),
            logitech_in_sync: self.logitech_in_sync.clone(),
            logitech_handle_held: self.logitech_handle_held.clone(),
            logitech_hw_lock: self.logitech_hw_lock.clone(),
            logitech_hw: self.logitech_hw.clone(),
            ..Default::default()
        }
    }

    fn refresh_watch_plan(&self) {
        let sync_owns = self.config.is_some_and(|c| c.targets.logitech);
        let sync_static = self
            .config
            .filter(|c| c.targets.logitech && !c.effect.animated() && !self.user_stopped_sync)
            .map(|c| c.effect);
        let standalone_static = if !sync_owns && !self.user_stopped_logitech {
            self.logitech_config.clone().filter(|cfg| match cfg {
                LogitechConfig::PerKey { .. } => true,
                LogitechConfig::Effect(e) => !e.animated(),
            })
        } else {
            None
        };
        *self.logitech_watch.lock().unwrap() = WatchPlan {
            sync_static,
            standalone_static,
        };
    }

    /// Start background USB unplug/replug & hardware-state watcher (used by the Windows service).
    /// Serializes auto-restore and hardware reads for each keyboard so replugs never race.
    pub fn start_watcher(&mut self) {
        if self.watcher.is_some() {
            return;
        }
        self.watcher_active.store(true, Ordering::Release);
        let active = self.watcher_active.clone();
        let wake = self.watcher_wake.clone();
        let logi_hw_lock = self.logitech_hw_lock.clone();
        let logi_busy = self.logitech_busy.clone();
        let logi_handle_held = self.logitech_handle_held.clone();
        let logi_gen = self.logitech_gen.clone();
        let watch = self.logitech_watch.clone();
        let cherry_hw_lock = self.cherry_hw_lock.clone();
        let cherry_busy = self.cherry_busy.clone();
        let cherry_handle_held = self.cherry_handle_held.clone();
        let cherry_gen = self.cherry_gen.clone();
        let states = self.devices.clone();
        let logi_hw = self.logitech_hw.clone();
        let cherry_hw = self.cherry_hw.clone();
        let logitech_note = self.logitech_note.clone();
        self.watcher = Some(thread::spawn(move || {
            let mut was_disconnected = false;
            let mut cached_logitech: Option<CachedIndices> = None;
            let logi_ctx = LogitechWatchCtx {
                hw_lock: &logi_hw_lock,
                busy: &logi_busy,
                sync_held: &logi_handle_held,
                epoch: &logi_gen,
                plan: &watch,
                states: &states,
                hw: &logi_hw,
                logitech_note: &logitech_note,
            };
            let cherry_ctx = CherryWatchCtx {
                hw_lock: &cherry_hw_lock,
                busy: &cherry_busy,
                sync_held: &cherry_handle_held,
                epoch: &cherry_gen,
                states: &states,
                hw: &cherry_hw,
            };
            while active.load(Ordering::Acquire) {
                let (run_logi, run_cherry) = {
                    let mut guard = wake.0.lock().unwrap();
                    let deadline = Instant::now() + Duration::from_millis(1200);
                    while !guard.logitech && !guard.cherry && active.load(Ordering::Acquire) {
                        let remain = deadline.saturating_duration_since(Instant::now());
                        if remain.is_zero() {
                            break;
                        }
                        let (g, _) = wake.1.wait_timeout(guard, remain).unwrap();
                        guard = g;
                    }
                    let explicit = guard.logitech || guard.cherry;
                    let flags = if explicit {
                        (guard.logitech, guard.cherry)
                    } else {
                        (true, true)
                    };
                    guard.logitech = false;
                    guard.cherry = false;
                    flags
                };
                if !active.load(Ordering::Acquire) {
                    break;
                }
                if run_logi {
                    let cached_cell = std::cell::Cell::new(cached_logitech);
                    watcher_step(
                        &logi_ctx,
                        &mut was_disconnected,
                        LogitechProXRapid::connected,
                        || {
                            let mut c = cached_cell.get();
                            let res = LogitechProXRapid::poll_hardware_state(&mut c);
                            cached_cell.set(c);
                            res
                        },
                        |frame| {
                            let mut kb = LogitechProXRapid::open()?;
                            kb.show_keys(frame)?;
                            cached_cell.set(Some(kb.cached_indices()));
                            Ok(kb.hardware_state().unwrap_or(HardwareState {
                                sw_controlled: true,
                                sw_control_flags: 0x03,
                                hardware_brightness: None,
                            }))
                        },
                    );
                    cached_logitech = if was_disconnected {
                        None
                    } else {
                        cached_cell.get()
                    };
                }
                if run_cherry && active.load(Ordering::Acquire) {
                    cherry_watcher_step(&cherry_ctx, Keyboard::connected, Keyboard::open, |kb| {
                        kb.settings()
                    });
                }
            }
        }));
    }

    fn prepare_sync(&mut self, cfg: LightingConfig, startup: bool) -> SyncPeripheralHandles {
        let peripherals = self.sync_peripherals(cfg.targets);
        // Aura acknowledges USB writes, not the resulting LED state. Reassert once
        // after boot initialization, without keeping the playback worker busy.
        self.board_restore = cfg.targets.strips.then(|| BoardRestore {
            config: LightingConfig {
                targets: board_only(cfg.targets),
                effect: cfg.effect,
            },
            peripherals: peripherals.clone(),
            deadline: startup.then(|| Instant::now() + Duration::from_secs(10)),
        });
        peripherals
    }

    pub fn poll_board_restore(&mut self, now: Instant, resumed: bool) {
        if let Some((cfg, peripherals)) = self.due_board_restore(now, resumed) {
            self.start_sync_restore(cfg, peripherals);
        }
    }

    fn due_board_restore(
        &mut self,
        now: Instant,
        resumed: bool,
    ) -> Option<(LightingConfig, SyncPeripheralHandles)> {
        let plan = self.board_restore.as_mut()?;
        if resumed {
            // Coalesce ResumeAutomatic and ResumeSuspend and let USB enumerate.
            plan.deadline = Some(now + Duration::from_secs(2));
        }
        if now < plan.deadline? {
            return None;
        }
        self.reap_finished();
        let plan = self.board_restore.as_mut()?;
        if self.probing || (self.job.is_some() && !plan.config.effect.animated()) {
            return None;
        }
        plan.deadline = None;
        if self.job.is_some() {
            plan.peripherals.reopen_board.store(true, Ordering::Release);
            return None;
        }
        Some((plan.config, plan.peripherals.clone()))
    }

    fn start_sync_restore(&mut self, cfg: LightingConfig, peripherals: SyncPeripheralHandles) {
        self.start(move |active, note, states| {
            run_startup(
                cfg.targets,
                cfg.effect,
                active,
                states,
                &peripherals,
                |live| *note.lock().unwrap() = live,
            )
        });
    }

    pub fn apply_saved(&mut self) {
        self.user_stopped_sync = false;
        self.user_stopped_logitech = false;
        self.refresh_watch_plan();
        if let Some(cfg) = self.config {
            let peripherals = self.prepare_sync(cfg, true);
            self.start_sync_restore(cfg, peripherals);
        }
        // Only auto-apply standalone Logitech lighting when sync does not already own it.
        // CHERRY persists static/per-key lighting in hardware, so cherry-keyboard.json is never
        // re-flashed on boot.
        if !self.config.is_some_and(|c| c.targets.logitech)
            && let Some(lcfg) = self.logitech_config.clone()
        {
            let hw = self.logitech_hw.clone();
            let hw_lock = self.logitech_hw_lock.clone();
            let handle_held = self.logitech_handle_held.clone();
            let _ = self.start_logitech(
                "正在应用到 PRO X TKL RAPID",
                move |active, note, states| {
                    let dev = StandaloneDevice {
                        states,
                        hw: &hw,
                        hw_lock: &hw_lock,
                        handle_held: &handle_held,
                    };
                    run_logitech_standalone(lcfg, active, &dev, &STARTUP_RETRY_DELAYS, |live| {
                        *note.lock().unwrap() = live
                    })
                },
            );
        }
    }

    fn status(&self, note: String) -> Status {
        let states = *self.devices.lock().unwrap();
        Status {
            board_layout: self.board_layout.lock().unwrap().clone(),
            running: self.job.is_some() && !self.probing,
            note,
            devices: [states[0], states[1], states[2]],
            config: self.config,
            config_save_failed: self.config_save_failed,
            cherry_running: self.cherry_job.is_some(),
            cherry_note: self.cherry_note.lock().unwrap().clone(),
            cherry_config: self.cherry_config.clone(),
            cherry_config_save_failed: self.cherry_config_save_failed,
            cherry_hw: *self.cherry_hw.lock().unwrap(),
            logitech_device: states[3],
            logitech_running: self.logitech_job.is_some(),
            logitech_note: self.logitech_note.lock().unwrap().clone(),
            logitech_config: self.logitech_config.clone(),
            logitech_config_save_failed: self.logitech_config_save_failed,
            logitech_hw: *self.logitech_hw.lock().unwrap(),
        }
    }

    fn save_config(&mut self, cfg: LightingConfig) {
        self.config = Some(cfg);
        self.config_save_failed = match self.config_path.as_deref() {
            Some(path) => lighting::save_config(path, &cfg).is_err(),
            None => false,
        };
        self.refresh_watch_plan();
    }

    fn save_cherry_config(&mut self, cfg: CherryConfig) {
        self.cherry_config = Some(cfg.clone());
        self.cherry_config_save_failed = match self.cherry_config_path.as_deref() {
            Some(path) => lighting::save_cherry_config(path, &cfg).is_err(),
            None => false,
        };
    }

    fn save_logitech_config(&mut self, cfg: LogitechConfig) {
        self.logitech_config = Some(cfg.clone());
        self.logitech_config_save_failed = match self.logitech_config_path.as_deref() {
            Some(path) => lighting::save_logitech_config(path, &cfg).is_err(),
            None => false,
        };
        self.refresh_watch_plan();
    }

    fn clear_logitech_config(&mut self) {
        self.logitech_config = None;
        self.logitech_config_save_failed = match self.logitech_config_path.as_deref() {
            Some(path) => match fs::remove_file(path) {
                Ok(()) => false,
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(_) => true,
            },
            None => false,
        };
        self.refresh_watch_plan();
    }

    fn detach_cherry_from_sync(&mut self) {
        self.cherry_in_sync.store(false, Ordering::Release);
        self.cherry_gen.fetch_add(1, Ordering::AcqRel);
        if let Some(mut cfg) = self.config
            && cfg.targets.keyboard
        {
            cfg.targets.keyboard = false;
            if cfg.targets.any() {
                self.save_config(cfg);
            } else {
                self.config = None;
                self.config_save_failed = match self.config_path.as_deref() {
                    Some(path) => match fs::remove_file(path) {
                        Ok(()) => false,
                        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                        Err(_) => true,
                    },
                    None => false,
                };
                self.refresh_watch_plan();
            }
        }
    }

    fn detach_logitech_from_sync(&mut self) {
        self.logitech_in_sync.store(false, Ordering::Release);
        self.logitech_gen.fetch_add(1, Ordering::AcqRel);
        if let Some(mut cfg) = self.config
            && cfg.targets.logitech
        {
            cfg.targets.logitech = false;
            if cfg.targets.any() {
                self.save_config(cfg);
            } else {
                self.config = None;
                self.config_save_failed = match self.config_path.as_deref() {
                    Some(path) => match fs::remove_file(path) {
                        Ok(()) => false,
                        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                        Err(_) => true,
                    },
                    None => false,
                };
                self.refresh_watch_plan();
            }
        }
    }

    fn take_cherry_job(&mut self) -> Option<JoinHandle<()>> {
        self.cherry_active.store(false, Ordering::Release);
        self.cherry_gen.fetch_add(1, Ordering::AcqRel);
        self.cherry_job.take()
    }

    fn take_logitech_job(&mut self) -> Option<JoinHandle<()>> {
        self.logitech_active.store(false, Ordering::Release);
        self.logitech_gen.fetch_add(1, Ordering::AcqRel);
        self.logitech_job.take()
    }

    fn reap_finished(&mut self) {
        if self.job.as_ref().is_some_and(|job| job.is_finished()) {
            let failed = self.job.take().unwrap().join().is_err();
            self.probing = false;
            if failed {
                *self.note.lock().unwrap() = "灯光线程意外退出".into();
                let mut states = self.devices.lock().unwrap();
                for (idx, status) in states.iter_mut().enumerate() {
                    if idx == 1 && !self.cherry_in_sync.load(Ordering::Acquire) {
                        continue;
                    }
                    if idx == 3 && !self.logitech_in_sync.load(Ordering::Acquire) {
                        continue;
                    }
                    if matches!(status, DeviceStatus::Playing | DeviceStatus::Pending) {
                        *status = DeviceStatus::Failed;
                    }
                }
            }
        }
        if self
            .cherry_job
            .as_ref()
            .is_some_and(|job| job.is_finished())
        {
            let failed = self.cherry_job.take().unwrap().join().is_err();
            if failed {
                *self.cherry_note.lock().unwrap() = "CHERRY 灯光线程意外退出".into();
                let mut states = self.devices.lock().unwrap();
                if matches!(states[1], DeviceStatus::Playing | DeviceStatus::Pending) {
                    states[1] = DeviceStatus::Failed;
                }
            }
        }
        if self
            .logitech_job
            .as_ref()
            .is_some_and(|job| job.is_finished())
        {
            let failed = self.logitech_job.take().unwrap().join().is_err();
            if failed {
                *self.logitech_note.lock().unwrap() = "PRO X TKL RAPID 灯光线程意外退出".into();
                let mut states = self.devices.lock().unwrap();
                if matches!(states[3], DeviceStatus::Playing | DeviceStatus::Pending) {
                    states[3] = DeviceStatus::Failed;
                }
            }
        }
    }

    fn start_probe(
        &mut self,
        discover: impl FnMut(usize) -> ProbeOutcome + Send + 'static,
    ) -> Status {
        // 开机自动应用（尤其是静态灯效）往往在桌面端打开之前就已经结束并写入了结果或失败原因。
        // 桌面首次连接服务会自动触发只读 Probe；如果 Probe 结束时直接把 note 置空，
        // 会抹掉开机自动应用的最终状态与故障提示，因此这里先暂存原有 note 并在探测完成后恢复。
        let previous_note = self.note.lock().unwrap().clone();
        let probe_cherry =
            self.cherry_job.is_none() && self.cherry_busy.load(Ordering::Acquire) == 0;
        let probe_logitech =
            self.logitech_job.is_none() && self.logitech_busy.load(Ordering::Acquire) == 0;
        self.probing = true;
        let mut slots = Vec::with_capacity(SLOTS);
        let previous = {
            let mut states = self.devices.lock().unwrap();
            let prev = *states;
            states[0] = DeviceStatus::Pending;
            slots.push(0);
            if probe_cherry {
                states[1] = DeviceStatus::Pending;
                slots.push(1);
            }
            states[2] = DeviceStatus::Pending;
            slots.push(2);
            if probe_logitech {
                states[3] = DeviceStatus::Pending;
                slots.push(3);
            }
            prev
        };
        self.start(move |active, _, states| {
            probe_devices(active, states, &slots, previous, discover);
            previous_note
        })
    }

    pub fn command(&mut self, command: Command) -> io::Result<Status> {
        self.reap_finished();
        match command {
            Command::Status => {}
            Command::Probe => {
                // Discovery shares the playback worker and mutexes; never race a
                // running animation or send a color merely to populate the UI.
                if self.job.is_none() {
                    let board_layout = self.board_layout.clone();
                    let cherry_hw = self.cherry_hw.clone();
                    let cherry_hw_lock = self.cherry_hw_lock.clone();
                    let cherry_busy = self.cherry_busy.clone();
                    let cherry_held = self.cherry_handle_held.clone();
                    let cherry_gen = self.cherry_gen.clone();
                    let logi_hw = self.logitech_hw.clone();
                    let logi_hw_lock = self.logitech_hw_lock.clone();
                    let logi_busy = self.logitech_busy.clone();
                    let logi_held = self.logitech_handle_held.clone();
                    let logi_gen = self.logitech_gen.clone();
                    return Ok(self.start_probe(move |i| match i {
                        0 => {
                            let layout = Board::open().ok().map(|b| b.layout().clone());
                            let available = layout.is_some();
                            *board_layout.lock().unwrap() = layout;
                            if available {
                                ProbeOutcome::Ready
                            } else {
                                ProbeOutcome::Unavailable
                            }
                        }
                        1 => {
                            let Ok(_lock) = cherry_hw_lock.try_lock() else {
                                return ProbeOutcome::Skipped;
                            };
                            if cherry_busy.load(Ordering::Acquire) > 0
                                || cherry_held.load(Ordering::Acquire) > 0
                            {
                                return ProbeOutcome::Skipped;
                            }
                            let g = cherry_gen.load(Ordering::Acquire);
                            let res = Keyboard::open().and_then(|keyboard| keyboard.settings());
                            if cherry_gen.load(Ordering::Acquire) != g
                                || cherry_busy.load(Ordering::Acquire) > 0
                            {
                                return ProbeOutcome::Skipped;
                            }
                            match res {
                                Ok(settings) => {
                                    *cherry_hw.lock().unwrap() = Some(settings);
                                    ProbeOutcome::Ready
                                }
                                Err(_) => {
                                    *cherry_hw.lock().unwrap() = None;
                                    ProbeOutcome::Unavailable
                                }
                            }
                        }
                        2 => {
                            if dram::detect(crate::module_path).is_ok() {
                                ProbeOutcome::Ready
                            } else {
                                ProbeOutcome::Unavailable
                            }
                        }
                        _ => {
                            let Ok(_lock) = logi_hw_lock.try_lock() else {
                                return ProbeOutcome::Skipped;
                            };
                            if logi_busy.load(Ordering::Acquire) > 0
                                || logi_held.load(Ordering::Acquire) > 0
                            {
                                return ProbeOutcome::Skipped;
                            }
                            let g = logi_gen.load(Ordering::Acquire);
                            let res = LogitechProXRapid::open().map(|kb| kb.hardware_state().ok());
                            if logi_gen.load(Ordering::Acquire) != g
                                || logi_busy.load(Ordering::Acquire) > 0
                            {
                                return ProbeOutcome::Skipped;
                            }
                            match res {
                                Ok(state) => {
                                    *logi_hw.lock().unwrap() = state;
                                    ProbeOutcome::Ready
                                }
                                Err(_) => {
                                    *logi_hw.lock().unwrap() = None;
                                    ProbeOutcome::Unavailable
                                }
                            }
                        }
                    }));
                }
            }
            Command::Stop => {
                self.board_restore = None;
                self.active.store(false, Ordering::Release);
                self.cherry_in_sync.store(false, Ordering::Release);
                self.logitech_in_sync.store(false, Ordering::Release);
                self.cherry_gen.fetch_add(1, Ordering::AcqRel);
                self.logitech_gen.fetch_add(1, Ordering::AcqRel);
                self.user_stopped_sync = true;
                self.refresh_watch_plan();
            }
            Command::Apply(targets, effect) => {
                // 外设独立控制（如独立键盘页）或诊断命令直接下发设备，不覆盖灯效同步持久化配置。
                validate(targets, effect)?;
                if self.job.is_some() {
                    return Ok(self.busy_status());
                }
                if targets.strips {
                    self.board_restore = None;
                }
                let prev_cherry = targets.keyboard.then(|| self.take_cherry_job()).flatten();
                let prev_logitech = targets.logitech.then(|| self.take_logitech_job()).flatten();
                let peripherals = self.sync_peripherals(targets);
                return Ok(self.start(move |active, note, states| {
                    if let Some(job) = prev_cherry {
                        let _ = job.join();
                    }
                    if let Some(job) = prev_logitech {
                        let _ = job.join();
                    }
                    if !active.load(Ordering::Acquire) {
                        return "已停止发送，灯光可能保留最后一帧".into();
                    }
                    run(targets, effect, active, states, &peripherals, |live| {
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
                let prev_cherry = targets.keyboard.then(|| self.take_cherry_job()).flatten();
                let prev_logitech = targets.logitech.then(|| self.take_logitech_job()).flatten();
                self.user_stopped_sync = false;
                let cfg = LightingConfig { targets, effect };
                let peripherals = self.prepare_sync(cfg, false);
                self.save_config(cfg);
                return Ok(self.start(move |active, note, states| {
                    if let Some(job) = prev_cherry {
                        let _ = job.join();
                    }
                    if let Some(job) = prev_logitech {
                        let _ = job.join();
                    }
                    if !active.load(Ordering::Acquire) {
                        return "已停止发送，灯光可能保留最后一帧".into();
                    }
                    run(targets, effect, active, states, &peripherals, |live| {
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
                if self.job.is_some() {
                    return Ok(self.busy_status());
                }
                let prev_cherry = self.take_cherry_job();
                self.cherry_in_sync.store(true, Ordering::Release);
                let cherry_hw = self.cherry_hw.clone();
                let hw_lock = self.cherry_hw_lock.clone();
                let handle_held = self.cherry_handle_held.clone();
                return Ok(self.start(move |active, _, states| {
                    if let Some(job) = prev_cherry {
                        let _ = job.join();
                    }
                    if !active.load(Ordering::Acquire) {
                        return "已停止发送".into();
                    }
                    states.lock().unwrap()[1] = DeviceStatus::Pending;
                    let result = LeasedDevice::open(&handle_held, &hw_lock, active, Keyboard::open)
                        .and_then(|keyboard| {
                            if !active.load(Ordering::Acquire) {
                                return Err(io::ErrorKind::Interrupted.into());
                            }
                            keyboard.dev.show_keys(&colors)?;
                            if let Ok(settings) = keyboard.dev.settings() {
                                *cherry_hw.lock().unwrap() = Some(settings);
                            }
                            Ok(())
                        });
                    match result {
                        Ok(()) => {
                            states.lock().unwrap()[1] = DeviceStatus::Verified;
                            "已发送 87 键配色，CHERRY 已确认逐键模式".into()
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                            let mut st = states.lock().unwrap();
                            if st[1] == DeviceStatus::Pending {
                                st[1] = DeviceStatus::Unknown;
                            }
                            "已停止发送".into()
                        }
                        Err(e) => {
                            let conn = Keyboard::connected();
                            if !conn {
                                *cherry_hw.lock().unwrap() = None;
                            }
                            states.lock().unwrap()[1] = if conn {
                                DeviceStatus::Failed
                            } else {
                                DeviceStatus::Unavailable
                            };
                            format!("逐键配色未完成。{e}")
                        }
                    }
                }));
            }
            Command::CherryApply(cfg) => {
                let cfg = cfg.normalized();
                validate_cherry_config(&cfg)?;
                if self.cherry_job.is_some() {
                    *self.cherry_note.lock().unwrap() = "CHERRY 灯效正在运行，请先停止发送".into();
                    return Ok(self.status(self.note.lock().unwrap().clone()));
                }
                self.detach_cherry_from_sync();
                self.save_cherry_config(cfg.clone());
                let hw = self.cherry_hw.clone();
                let hw_lock = self.cherry_hw_lock.clone();
                let handle_held = self.cherry_handle_held.clone();
                return Ok(self.start_cherry(
                    "正在应用到 CHERRY",
                    move |active, note, states| {
                        let dev = StandaloneDevice {
                            states,
                            hw: &hw,
                            hw_lock: &hw_lock,
                            handle_held: &handle_held,
                        };
                        run_cherry_standalone(cfg, active, &dev, |live| {
                            *note.lock().unwrap() = live
                        })
                    },
                ));
            }
            Command::CherryStop => {
                self.cherry_active.store(false, Ordering::Release);
                self.cherry_gen.fetch_add(1, Ordering::AcqRel);
            }
            Command::CherryRefresh => {
                self.watcher_wake.0.lock().unwrap().cherry = true;
                self.watcher_wake.1.notify_one();
            }
            Command::LogitechApply(cfg) => {
                let cfg = cfg.normalized();
                validate_logitech_config(&cfg)?;
                if self.logitech_job.is_some() {
                    *self.logitech_note.lock().unwrap() =
                        "PRO X TKL RAPID 灯效正在运行，请先停止发送".into();
                    return Ok(self.status(self.note.lock().unwrap().clone()));
                }
                self.user_stopped_logitech = false;
                self.detach_logitech_from_sync();
                self.save_logitech_config(cfg.clone());
                let hw = self.logitech_hw.clone();
                let hw_lock = self.logitech_hw_lock.clone();
                let handle_held = self.logitech_handle_held.clone();
                return Ok(self.start_logitech(
                    "正在应用到 PRO X TKL RAPID",
                    move |active, note, states| {
                        let dev = StandaloneDevice {
                            states,
                            hw: &hw,
                            hw_lock: &hw_lock,
                            handle_held: &handle_held,
                        };
                        run_logitech_standalone(cfg, active, &dev, &[], |live| {
                            *note.lock().unwrap() = live
                        })
                    },
                ));
            }
            Command::LogitechStop => {
                self.logitech_active.store(false, Ordering::Release);
                self.logitech_gen.fetch_add(1, Ordering::AcqRel);
                self.user_stopped_logitech = true;
                self.refresh_watch_plan();
            }
            Command::LogitechRelease => {
                let prev = self.take_logitech_job();
                self.user_stopped_logitech = false;
                self.detach_logitech_from_sync();
                self.clear_logitech_config();
                let hw = self.logitech_hw.clone();
                let hw_lock = self.logitech_hw_lock.clone();
                let handle_held = self.logitech_handle_held.clone();
                return Ok(self.start_logitech(
                    "正在恢复 PRO X TKL RAPID 板载灯效",
                    move |active, _, states| {
                        if let Some(job) = prev {
                            let _ = job.join();
                        }
                        if !active.load(Ordering::Acquire) {
                            return "已停止发送".into();
                        }
                        states.lock().unwrap()[3] = DeviceStatus::Pending;
                        let res = LeasedDevice::open(
                            &handle_held,
                            &hw_lock,
                            active,
                            LogitechProXRapid::open,
                        )
                        .and_then(|mut kb| {
                            kb.dev.release(false)?;
                            let state = kb.dev.hardware_state().ok();
                            Ok(state)
                        });
                        match res {
                            Ok(state) => {
                                *hw.lock().unwrap() = state;
                                states.lock().unwrap()[3] = DeviceStatus::Ready;
                                "已恢复 PRO X TKL RAPID 板载灯效".into()
                            }
                            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                                let mut st = states.lock().unwrap();
                                if st[3] == DeviceStatus::Pending {
                                    st[3] = DeviceStatus::Unknown;
                                }
                                "已停止发送".into()
                            }
                            Err(e) => {
                                let conn = e.kind() != io::ErrorKind::NotFound
                                    && LogitechProXRapid::connected();
                                if !conn {
                                    *hw.lock().unwrap() = None;
                                }
                                states.lock().unwrap()[3] = if conn {
                                    DeviceStatus::Failed
                                } else {
                                    DeviceStatus::Unavailable
                                };
                                format!("恢复板载灯效未完成。{e}")
                            }
                        }
                    },
                ));
            }
            Command::LogitechRefresh => {
                // Serialize through the single watcher thread so a page-entry refresh
                // never races with Strategy A replug auto-restore.
                self.watcher_wake.0.lock().unwrap().logitech = true;
                self.watcher_wake.1.notify_one();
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
        let active = Arc::new(AtomicBool::new(true));
        self.active = active.clone();
        let note = self.note.clone();
        let devices = self.devices.clone();
        let cherry_in_sync = self.cherry_in_sync.clone();
        let logi_in_sync = self.logitech_in_sync.clone();
        *note.lock().unwrap() = if self.probing {
            "正在检测同步设备"
        } else {
            "正在应用灯效"
        }
        .into();
        self.job = Some(thread::spawn(move || {
            let result = work(&active, &note, &devices);
            // A stopped animation retains the last frame, not a playing state.
            {
                let mut states = devices.lock().unwrap();
                for (idx, status) in states.iter_mut().enumerate() {
                    if idx == 1 && !cherry_in_sync.load(Ordering::Acquire) {
                        continue;
                    }
                    if idx == 3 && !logi_in_sync.load(Ordering::Acquire) {
                        continue;
                    }
                    if *status == DeviceStatus::Playing {
                        *status = DeviceStatus::Stopped;
                    } else if *status == DeviceStatus::Pending {
                        *status = DeviceStatus::Unknown;
                    }
                }
            }
            *note.lock().unwrap() = result;
        }));
        self.status(self.note.lock().unwrap().clone())
    }

    fn start_cherry(
        &mut self,
        initial_note: &'static str,
        work: impl FnOnce(&AtomicBool, &Mutex<String>, &DeviceStates) -> String + Send + 'static,
    ) -> Status {
        if self.cherry_job.is_some() {
            *self.cherry_note.lock().unwrap() = "CHERRY 灯效正在运行，请先停止发送".into();
            return self.status(self.note.lock().unwrap().clone());
        }
        let active = Arc::new(AtomicBool::new(true));
        self.cherry_active = active.clone();
        let note = self.cherry_note.clone();
        let devices = self.devices.clone();
        let guard = CountGuard::acquire(&self.cherry_busy);
        *note.lock().unwrap() = initial_note.into();
        self.cherry_job = Some(thread::spawn(move || {
            let _guard = guard;
            let result = work(&active, &note, &devices);
            {
                let mut states = devices.lock().unwrap();
                if states[1] == DeviceStatus::Playing {
                    states[1] = DeviceStatus::Stopped;
                } else if states[1] == DeviceStatus::Pending {
                    states[1] = DeviceStatus::Unknown;
                }
            }
            *note.lock().unwrap() = result;
        }));
        self.status(self.note.lock().unwrap().clone())
    }

    fn start_logitech(
        &mut self,
        initial_note: &'static str,
        work: impl FnOnce(&AtomicBool, &Mutex<String>, &DeviceStates) -> String + Send + 'static,
    ) -> Status {
        if self.logitech_job.is_some() {
            *self.logitech_note.lock().unwrap() =
                "PRO X TKL RAPID 灯效正在运行，请先停止发送".into();
            return self.status(self.note.lock().unwrap().clone());
        }
        let active = Arc::new(AtomicBool::new(true));
        self.logitech_active = active.clone();
        let note = self.logitech_note.clone();
        let devices = self.devices.clone();
        let guard = CountGuard::acquire(&self.logitech_busy);
        *note.lock().unwrap() = initial_note.into();
        self.logitech_job = Some(thread::spawn(move || {
            let _guard = guard;
            let result = work(&active, &note, &devices);
            {
                let mut states = devices.lock().unwrap();
                if states[3] == DeviceStatus::Playing {
                    states[3] = DeviceStatus::Stopped;
                } else if states[3] == DeviceStatus::Pending {
                    states[3] = DeviceStatus::Unknown;
                }
            }
            *note.lock().unwrap() = result;
        }));
        self.status(self.note.lock().unwrap().clone())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        {
            let _wake = self.watcher_wake.0.lock().unwrap();
            self.watcher_active.store(false, Ordering::Release);
            self.watcher_wake.1.notify_all();
        }
        self.active.store(false, Ordering::Release);
        self.cherry_active.store(false, Ordering::Release);
        self.logitech_active.store(false, Ordering::Release);
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
        if let Some(job) = self.job.take() {
            let _ = job.join();
        }
        if let Some(job) = self.cherry_job.take() {
            let _ = job.join();
        }
        if let Some(job) = self.logitech_job.take() {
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
        *player.devices.lock().unwrap() = [DeviceStatus::Pending; SLOTS];
        let status = player.start(|active, _, states| {
            probe_devices(
                active,
                states,
                &[0, 1, 2, 3],
                [DeviceStatus::Unknown; SLOTS],
                |i| {
                    if i == 1 {
                        ProbeOutcome::Unavailable
                    } else {
                        ProbeOutcome::Ready
                    }
                },
            );
            String::new()
        });
        assert!(!status.running);
        player.job.take().unwrap().join().unwrap();
        let done = player.command(Command::Status).unwrap();
        assert_eq!(
            done.devices,
            [
                DeviceStatus::Ready,
                DeviceStatus::Unavailable,
                DeviceStatus::Ready
            ]
        );
        assert_eq!(done.logitech_device, DeviceStatus::Ready);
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
            &states.lock().unwrap()[..3],
            &[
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
    fn native_zone_selection_preserves_old_all_strips_and_handles_fixed_only_boards() {
        let mut layout = rgb::Layout {
            firmware: String::new(),
            fixed_leds: 3,
            rgb_headers: 1,
            strips: 4,
        };
        assert_eq!(
            board_zones(&layout, 0).unwrap(),
            [
                Zone::Strip(0),
                Zone::Strip(1),
                Zone::Strip(2),
                Zone::Strip(3)
            ]
        );
        assert_eq!(board_zones(&layout, 4).unwrap(), [Zone::Strip(3)]);
        assert_eq!(
            board_zones(&layout, lighting::FIXED_ONLY).unwrap(),
            [Zone::Fixed]
        );
        assert_eq!(
            board_zones(&layout, lighting::ALL_BOARD_ZONES)
                .unwrap()
                .len(),
            5
        );
        layout.strips = 0;
        assert!(board_zones(&layout, 1).is_err());
        assert_eq!(
            board_zones(&layout, lighting::ALL_BOARD_ZONES).unwrap(),
            [Zone::Fixed]
        );
        layout.fixed_leds = 0;
        assert!(board_zones(&layout, lighting::FIXED_ONLY).is_err());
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
                reconnect: false,
                in_sync: None,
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
            logitech: false,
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
                    reconnect: false,
                    in_sync: None,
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
            reconnect: false,
            in_sync: None,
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
                reconnect: false,
                in_sync: None,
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
            logitech: false,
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
                header: lighting::ALL_BOARD_ZONES + 1,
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
    fn board_restore_coalesces_wake_and_respects_probe_stop_and_new_settings() {
        let mut player = Player::default();
        let mut cfg = LightingConfig {
            targets: Targets {
                keyboard: true,
                logitech: true,
                memory: true,
                strips: true,
                header: 2,
                leds: 37,
            },
            effect: Effect::default(),
        };
        let flags = player.prepare_sync(cfg, true);
        let now = Instant::now();
        let later = |secs| now + Duration::from_secs(secs);
        assert!(player.due_board_restore(now, false).is_none());
        player.probing = true;
        assert!(player.due_board_restore(later(11), false).is_none());
        player.probing = false;
        let (restore, _) = player.due_board_restore(later(12), false).unwrap();
        assert_eq!(target_slots(restore.targets), [true, false, false, false]);
        assert_eq!(restore.targets.header, 2);
        assert_eq!(restore.targets.leds, 37);
        assert_eq!(restore.effect, cfg.effect);
        assert!(flags.cherry_in_sync.load(Ordering::Acquire));
        assert!(flags.logitech_in_sync.load(Ordering::Acquire));
        assert!(player.due_board_restore(later(13), false).is_none());

        assert!(player.due_board_restore(later(20), true).is_none());
        assert!(player.due_board_restore(later(21), true).is_none());
        assert!(player.due_board_restore(later(22), false).is_none());
        assert!(player.due_board_restore(later(23), false).is_some());
        assert!(player.due_board_restore(later(24), false).is_none());

        player.poll_board_restore(later(25), true);
        player.command(Command::Stop).unwrap();
        assert!(player.due_board_restore(later(30), false).is_none());
        player.poll_board_restore(later(31), true);
        assert!(player.due_board_restore(later(35), false).is_none());

        player.prepare_sync(cfg, true);
        cfg.targets.strips = false;
        player.prepare_sync(cfg, false);
        player.poll_board_restore(later(40), true);
        assert!(player.due_board_restore(later(45), false).is_none());
    }

    #[test]
    fn animated_restore_reopens_only_argb_even_when_color_is_unchanged() {
        let targets = Targets {
            keyboard: false,
            logitech: false,
            memory: true,
            strips: true,
            header: 0,
            leds: 20,
        };
        let flags = SyncPeripheralHandles::default();
        let active = Arc::new(AtomicBool::new(true));
        let mut opens = Vec::new();
        play_with_retries(
            targets,
            Effect {
                mode: 1,
                brightness: 0,
                ..Effect::default()
            },
            &active,
            Some(&flags),
            &[],
            |req, _| {
                opens.push(target_slots(req));
                let reopen = flags.reopen_board.clone();
                let stop = active.clone();
                let first = opens.len() == 1;
                let out = Output {
                    name: "ARGB".into(),
                    reconnect: false,
                    in_sync: None,
                    send: Box::new(move |_, _| {
                        if first {
                            reopen.store(true, Ordering::Release);
                        } else {
                            stop.store(false, Ordering::Release);
                        }
                        Ok(())
                    }),
                };
                Attempt {
                    outputs: vec![(0, out)],
                    slot_notes: Default::default(),
                    retry: Targets {
                        memory: false,
                        strips: false,
                        ..req
                    },
                }
            },
            |_| {},
        );
        assert_eq!(
            opens,
            [[true, false, true, false], [true, false, false, false]]
        );
    }

    #[test]
    fn startup_static_retries_only_failed_targets_and_clears_stale_error() {
        let targets = Targets {
            keyboard: false,
            logitech: false,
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
        let flags = SyncPeripheralHandles::default();
        let note = play_with_retries(
            targets,
            effect,
            &active,
            Some(&flags),
            &[Duration::from_millis(5), Duration::from_millis(5)],
            |req, _| {
                let mut outputs = Vec::new();
                let mut slot_notes: [Option<String>; SLOTS] = Default::default();
                let mut retry = Targets {
                    keyboard: false,
                    logitech: false,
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
                            reconnect: false,
                            in_sync: None,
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
        let restored = play_with_retries(
            Targets {
                memory: false,
                ..targets
            },
            effect,
            &active,
            Some(&flags),
            &[],
            |req, _| Attempt {
                outputs: vec![(
                    0,
                    Output {
                        name: "ARGB 1".into(),
                        reconnect: false,
                        in_sync: None,
                        send: Box::new(|_, _| Ok(())),
                    },
                )],
                slot_notes: Default::default(),
                retry: Targets {
                    strips: false,
                    ..req
                },
            },
            |_| {},
        );
        assert_eq!(restored, "ARGB 1 已补发 · 2 条内存颜色回读一致");
    }

    #[test]
    fn startup_animated_joins_late_device_and_respects_stop() {
        use std::sync::atomic::AtomicUsize;
        let targets = Targets {
            keyboard: false,
            logitech: false,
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
            None,
            &[Duration::from_millis(10), Duration::from_millis(10)],
            |req, _| {
                let mut outputs = Vec::new();
                let mut slot_notes: [Option<String>; SLOTS] = Default::default();
                let mut retry = Targets {
                    keyboard: false,
                    logitech: false,
                    memory: false,
                    strips: false,
                    ..req
                };
                if req.strips {
                    outputs.push((
                        0,
                        Output {
                            name: "ARGB".into(),
                            reconnect: false,
                            in_sync: None,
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
                                reconnect: false,
                                in_sync: None,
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
                logitech: false,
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
            logitech: false,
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
                logitech: false,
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

        // Simulate a write/replace failure by marking the target read-only.
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms).unwrap();

        let mut player = Player::load(Some(path.clone()));
        player.save_config(updated);
        let failed = player.command(Command::Status).unwrap();
        assert!(failed.config_save_failed);
        assert_eq!(failed.config, Some(updated));
        assert_eq!(lighting::load_config(&path), Some(initial));

        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        std::fs::set_permissions(&path, perms).unwrap();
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
        let running = player.start_probe(|_| ProbeOutcome::Ready);
        assert!(!running.running);
        assert_eq!(running.note, "正在检测同步设备");
        player.job.take().unwrap().join().unwrap();
        player.probing = false;
        let done = player.command(Command::Status).unwrap();
        assert_eq!(done.note, startup_note);
        assert_eq!(done.devices, [DeviceStatus::Ready; 3]);
        assert_eq!(done.logitech_device, DeviceStatus::Ready);
    }

    #[test]
    fn logitech_standalone_persists_and_runs_independently_of_sync() {
        let dir = std::env::temp_dir().join(format!("mdc-logi-indep-{}", std::process::id()));
        let sync_path = dir.join("lighting.json");
        let logi_path = dir.join("logitech-keyboard.json");
        let sync_cfg = LightingConfig {
            targets: Targets {
                keyboard: false,
                logitech: false,
                memory: true,
                strips: true,
                header: 0,
                leds: 20,
            },
            effect: Effect {
                mode: 1,
                color: 0x00b8ff,
                ..Effect::default()
            },
        };
        lighting::save_config(&sync_path, &sync_cfg).unwrap();

        let mut player = Player::load(Some(sync_path.clone()));
        // Simulate a live sync animation on Board + Memory (logitech = false).
        player.active.store(true, Ordering::Release);
        let sync_active = player.active.clone();
        player.job = Some(thread::spawn(move || {
            while sync_active.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
        }));

        // Start an independent Logitech worker directly (no USB I/O in test).
        let logi_cfg = LogitechConfig::Effect(Effect {
            mode: GRADIENT,
            color: 0xff4400,
            end_color: Some(0x12e1ed),
            brightness: 80,
            speed: 50,
        });
        player.save_logitech_config(logi_cfg.clone());
        player.start_logitech("正在应用到 PRO X TKL RAPID", |active, _, states| {
            states.lock().unwrap()[3] = DeviceStatus::Playing;
            while active.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
            "已停止".into()
        });

        let st = player.command(Command::Status).unwrap();
        assert!(st.running);
        assert!(st.logitech_running);
        assert_eq!(st.config, Some(sync_cfg));
        assert_eq!(st.logitech_config, Some(logi_cfg.clone()));

        // Stopping standalone Logitech must NOT stop Board/Memory sync or touch lighting.json.
        player.command(Command::LogitechStop).unwrap();
        player.logitech_job.take().unwrap().join().unwrap();
        assert!(player.command(Command::Status).unwrap().running);
        assert!(!player.command(Command::Status).unwrap().logitech_running);
        assert_eq!(lighting::load_config(&sync_path), Some(sync_cfg));
        assert_eq!(
            lighting::load_logitech_config(&logi_path),
            Some(logi_cfg.clone())
        );

        // Stopping sync must NOT clear standalone logitech-keyboard.json.
        player.command(Command::Stop).unwrap();
        player.job.take().unwrap().join().unwrap();
        assert_eq!(
            lighting::load_logitech_config(&logi_path),
            Some(logi_cfg.clone())
        );

        // Reloading player recovers BOTH independent configs cleanly.
        let reloaded = Player::load(Some(sync_path.clone()));
        assert_eq!(reloaded.config, Some(sync_cfg));
        assert_eq!(reloaded.logitech_config, Some(logi_cfg));

        // Detaching Logitech from a sync config that included it preserves other targets.
        let synced_with_logi = LightingConfig {
            targets: Targets {
                logitech: true,
                ..sync_cfg.targets
            },
            ..sync_cfg
        };
        let mut p2 = Player::load(Some(sync_path.clone()));
        p2.save_config(synced_with_logi);
        p2.detach_logitech_from_sync();
        assert_eq!(p2.config, Some(sync_cfg));
        assert_eq!(lighting::load_config(&sync_path), Some(sync_cfg));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logitech_frame_renders_spatial_gradient_and_rainbow_by_key_x() {
        let grad = gradient(GRADIENT);
        let frame = grad.logitech_frame(0.);
        // Esc (left, index 5) should be much redder than P/B (right, index 20).
        let r = |c: u32| (c >> 16) & 0xff;
        let b = |c: u32| c & 0xff;
        assert!(r(frame[5]) > r(frame[20]));
        assert!(b(frame[20]) > b(frame[5]));
        // Top brightness key (index 0, above F4) should sit between Esc and P/B.
        assert!(r(frame[5]) > r(frame[0]) && r(frame[0]) > r(frame[20]));
    }

    #[test]
    fn strategy_a_watcher_reapplies_static_after_unplug_or_sw_control_reset() {
        let hw_lock = Mutex::new(());
        let busy = AtomicUsize::new(0);
        let sync_held = AtomicUsize::new(0);
        let epoch = AtomicU64::new(0);
        let states = DeviceStates::default();
        let hw = LogitechHwState::default();
        let note = Mutex::new(String::new());
        let mut was_disconnected = false;
        let plan = Mutex::new(WatchPlan {
            sync_static: None,
            standalone_static: Some(LogitechConfig::Effect(Effect {
                mode: 0,
                color: 0x00b8ff,
                ..Effect::default()
            })),
        });
        let ctx = LogitechWatchCtx {
            hw_lock: &hw_lock,
            busy: &busy,
            sync_held: &sync_held,
            epoch: &epoch,
            plan: &plan,
            states: &states,
            hw: &hw,
            logitech_note: &note,
        };

        // 1. Unplug clears hw state and sets Unavailable.
        watcher_step(
            &ctx,
            &mut was_disconnected,
            || false,
            || panic!("must not open while disconnected"),
            |_| panic!(),
        );
        assert!(was_disconnected);
        assert_eq!(states.lock().unwrap()[3], DeviceStatus::Unavailable);
        assert_eq!(*hw.lock().unwrap(), None);

        // 2. Replug reads sw_controlled=false and automatically re-applies the saved frame.
        let writes = std::cell::Cell::new(0usize);
        watcher_step(
            &ctx,
            &mut was_disconnected,
            || true,
            || {
                Ok(HardwareState {
                    sw_controlled: false,
                    sw_control_flags: 0,
                    hardware_brightness: Some(50),
                })
            },
            |frame| {
                // Must NOT transiently publish pre-restore sw_controlled=false before restore finishes.
                assert_eq!(*hw.lock().unwrap(), None);
                assert!(frame.iter().all(|&c| c == 0x00b8ff));
                writes.set(writes.get() + 1);
                Ok(HardwareState {
                    sw_controlled: true,
                    sw_control_flags: 3,
                    hardware_brightness: Some(50),
                })
            },
        );
        assert_eq!(writes.get(), 1);
        assert!(!was_disconnected);
        assert_eq!(states.lock().unwrap()[3], DeviceStatus::Sent);
        assert_eq!(
            *hw.lock().unwrap(),
            Some(HardwareState {
                sw_controlled: true,
                sw_control_flags: 3,
                hardware_brightness: Some(50),
            })
        );
        assert!(note.lock().unwrap().contains("自动恢复"));

        // 3. Steady state (sw_controlled=true, not disconnected) performs zero writes.
        let mut writes2 = 0usize;
        watcher_step(
            &ctx,
            &mut was_disconnected,
            || true,
            || {
                Ok(HardwareState {
                    sw_controlled: true,
                    sw_control_flags: 3,
                    hardware_brightness: Some(50),
                })
            },
            |_| {
                writes2 += 1;
                Ok(HardwareState {
                    sw_controlled: true,
                    sw_control_flags: 3,
                    hardware_brightness: Some(50),
                })
            },
        );
        assert_eq!(writes2, 0);

        // 4. Empty plan (after LogitechRelease) stays read-only even when sw_controlled=false.
        *plan.lock().unwrap() = WatchPlan::default();
        let mut writes3 = 0usize;
        watcher_step(
            &ctx,
            &mut was_disconnected,
            || true,
            || {
                Ok(HardwareState {
                    sw_controlled: false,
                    sw_control_flags: 0,
                    hardware_brightness: Some(13),
                })
            },
            |_| {
                writes3 += 1;
                Ok(HardwareState {
                    sw_controlled: true,
                    sw_control_flags: 3,
                    hardware_brightness: Some(13),
                })
            },
        );
        assert_eq!(writes3, 0);
        assert_eq!(
            *hw.lock().unwrap(),
            Some(HardwareState {
                sw_controlled: false,
                sw_control_flags: 0,
                hardware_brightness: Some(13),
            })
        );
    }

    #[test]
    fn watcher_step_keeps_disconnected_on_failed_restore_and_discards_stale_generation() {
        let hw_lock = Mutex::new(());
        let busy = AtomicUsize::new(0);
        let sync_held = AtomicUsize::new(0);
        let epoch = AtomicU64::new(1);
        let states = DeviceStates::default();
        states.lock().unwrap()[3] = DeviceStatus::Unavailable;
        let hw = LogitechHwState::default();
        let note = Mutex::new(String::new());
        let plan = Mutex::new(WatchPlan {
            sync_static: Some(Effect::default()),
            standalone_static: None,
        });
        let ctx = LogitechWatchCtx {
            hw_lock: &hw_lock,
            busy: &busy,
            sync_held: &sync_held,
            epoch: &epoch,
            plan: &plan,
            states: &states,
            hw: &hw,
            logitech_note: &note,
        };

        // 1. Failed restore must NOT fall through to Ready or clear was_disconnected.
        let mut was_disconnected = true;
        watcher_step(
            &ctx,
            &mut was_disconnected,
            || true,
            || {
                Ok(HardwareState {
                    sw_controlled: false,
                    sw_control_flags: 0,
                    hardware_brightness: Some(40),
                })
            },
            |_| Err(io::Error::other("USB busy")),
        );
        assert!(was_disconnected);
        assert_eq!(states.lock().unwrap()[3], DeviceStatus::Unavailable);
        assert_eq!(*hw.lock().unwrap(), None);

        // 2. If generation advances mid-poll (e.g. LogitechRelease arrived), watcher discards stale write.
        let mut restore_called = false;
        watcher_step(
            &ctx,
            &mut was_disconnected,
            || true,
            || {
                epoch.fetch_add(1, Ordering::AcqRel);
                Ok(HardwareState {
                    sw_controlled: false,
                    sw_control_flags: 0,
                    hardware_brightness: Some(40),
                })
            },
            |_| {
                restore_called = true;
                Ok(HardwareState {
                    sw_controlled: true,
                    sw_control_flags: 3,
                    hardware_brightness: Some(40),
                })
            },
        );
        assert!(!restore_called);
        assert_eq!(states.lock().unwrap()[3], DeviceStatus::Unavailable);
        assert_eq!(*hw.lock().unwrap(), None);
    }

    #[test]
    fn cherry_watcher_tracks_plug_unplug_and_settings_read_only() {
        let hw_lock = Mutex::new(());
        let busy = AtomicUsize::new(1);
        let sync_held = AtomicUsize::new(0);
        let epoch = AtomicU64::new(0);
        let states = DeviceStates::default();
        let hw = CherryHwState::default();
        let sample = KeyboardSettings {
            effect_id: 3,
            brightness_level: 4,
            delay_level: 2,
            rgb: 0xff4400,
            lights_off: false,
        };
        let ctx = CherryWatchCtx {
            hw_lock: &hw_lock,
            busy: &busy,
            sync_held: &sync_held,
            epoch: &epoch,
            states: &states,
            hw: &hw,
        };

        // Busy skips hardware access completely.
        cherry_watcher_step(
            &ctx,
            || panic!("must not poll while busy"),
            || -> io::Result<()> { panic!() },
            |_| panic!(),
        );

        busy.store(0, Ordering::Release);
        // Unplugged clears cached hardware settings and marks Unavailable.
        cherry_watcher_step(
            &ctx,
            || false,
            || -> io::Result<()> { panic!("must not open while disconnected") },
            |_| panic!(),
        );
        assert_eq!(states.lock().unwrap()[1], DeviceStatus::Unavailable);
        assert_eq!(*hw.lock().unwrap(), None);

        // Replugged reads settings without writing and restores Ready.
        cherry_watcher_step(&ctx, || true, || Ok(()), |_| Ok(sample));
        assert_eq!(states.lock().unwrap()[1], DeviceStatus::Ready);
        assert_eq!(*hw.lock().unwrap(), Some(sample));
    }

    #[test]
    fn detach_evicts_sync_output_immediately_even_when_color_is_constant() {
        let active = Arc::new(AtomicBool::new(true));
        let in_sync = Arc::new(AtomicBool::new(true));
        let held = Arc::new(AtomicUsize::new(0));
        let guard = CountGuard::acquire(&held);
        let leased = LeasedDevice {
            dev: (),
            _guard: guard,
        };
        // Brightness 0 makes breathing produce color == 0 on every tick, so the old
        // previous == Some(color) skip path used to starve detach indefinitely.
        let effect = Effect {
            mode: 1,
            speed: 0,
            brightness: 0,
            ..Effect::default()
        };
        let in_sync_worker = in_sync.clone();
        let active_worker = active.clone();
        let handle = thread::spawn(move || {
            let mut initial = Some(Output {
                name: "PRO X TKL RAPID".into(),
                reconnect: true,
                in_sync: Some(in_sync_worker.clone()),
                send: Box::new(move |_, _| {
                    let _keep = &leased;
                    Ok(())
                }),
            });
            play_with_retries(
                Targets {
                    keyboard: false,
                    logitech: true,
                    memory: false,
                    strips: false,
                    header: 0,
                    leds: 0,
                },
                effect,
                &active_worker,
                Some(&SyncPeripheralHandles {
                    logitech_in_sync: in_sync_worker.clone(),
                    ..Default::default()
                }),
                &[],
                |req, _| Attempt {
                    outputs: initial.take().into_iter().map(|o| (3, o)).collect(),
                    slot_notes: Default::default(),
                    retry: Targets {
                        keyboard: false,
                        logitech: false,
                        memory: false,
                        strips: false,
                        ..req
                    },
                },
                |_| {},
            )
        });

        thread::sleep(Duration::from_millis(30));
        assert_eq!(held.load(Ordering::Acquire), 1);
        let t0 = Instant::now();
        in_sync.store(false, Ordering::Release);
        assert!(wait_until_zero(&held, &active, Duration::from_millis(300)));
        assert!(t0.elapsed() < Duration::from_millis(250));
        handle.join().unwrap();
    }

    #[test]
    fn probe_stop_reverts_unprobed_pending_slots_and_skips_locked_peripherals() {
        let states = DeviceStates::default();
        let previous = [
            DeviceStatus::Unknown,
            DeviceStatus::Sent,
            DeviceStatus::Unknown,
            DeviceStatus::Playing,
        ];
        *states.lock().unwrap() = [DeviceStatus::Pending; SLOTS];
        let active = AtomicBool::new(true);
        probe_devices(
            &active,
            &states,
            &[0, 1, 2, 3],
            previous,
            |slot| match slot {
                0 => ProbeOutcome::Ready,
                1 => {
                    // Simulate standalone CHERRY updating slot 1 while Probe skipped it.
                    states.lock().unwrap()[1] = DeviceStatus::Verified;
                    active.store(false, Ordering::Release);
                    ProbeOutcome::Skipped
                }
                _ => panic!("must stop after active becomes false"),
            },
        );
        assert_eq!(
            *states.lock().unwrap(),
            [
                DeviceStatus::Ready,
                DeviceStatus::Verified,
                DeviceStatus::Unknown,
                DeviceStatus::Playing,
            ]
        );
    }

    #[test]
    fn next_retry_delay_falls_back_to_2s_for_disconnected_peripherals() {
        let mut empty = std::iter::empty::<Duration>();
        let streaming = Effect {
            mode: 1,
            ..Effect::default()
        };
        let logi_only = Targets {
            keyboard: false,
            logitech: true,
            memory: false,
            strips: false,
            header: 0,
            leds: 0,
        };
        assert_eq!(
            next_retry_delay(&mut empty, logi_only, streaming),
            Some(Duration::from_secs(2))
        );
        let mem_only = Targets {
            memory: true,
            logitech: false,
            ..logi_only
        };
        assert_eq!(next_retry_delay(&mut empty, mem_only, streaming), None);
    }

    #[test]
    fn cherry_standalone_runs_independently_of_sync_and_persists_draft() {
        let dir = std::env::temp_dir().join(format!("mdc-cherry-indep-{}", std::process::id()));
        let sync_path = dir.join("lighting.json");
        let cherry_path = dir.join("cherry-keyboard.json");
        let mut player = Player::load(Some(sync_path.clone()));

        let sync_cfg = LightingConfig {
            targets: Targets {
                keyboard: false,
                logitech: false,
                memory: true,
                strips: true,
                header: 0,
                leds: 20,
            },
            effect: Effect::default(),
        };
        let mut paint = vec![None; rgb::TKL_KEYS];
        paint[0] = Some(0x123456);
        let cherry_cfg = CherryConfig::PerKey {
            paint,
            brightness: 80,
        };
        player.save_config(sync_cfg);
        player.save_cherry_config(cherry_cfg.clone());

        player.start(|active, _, _| {
            while active.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
            "已停止".into()
        });
        player.start_cherry("正在应用到 CHERRY", |active, _, _| {
            while active.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
            "已停止".into()
        });

        let st = player.command(Command::Status).unwrap();
        assert!(st.running);
        assert!(st.cherry_running);
        assert_eq!(st.cherry_config, Some(cherry_cfg.clone()));

        // Stopping standalone CHERRY does not stop sync playback or clobber lighting.json.
        player.command(Command::CherryStop).unwrap();
        player.cherry_job.take().unwrap().join().unwrap();
        assert!(player.command(Command::Status).unwrap().running);
        assert!(!player.command(Command::Status).unwrap().cherry_running);
        assert_eq!(lighting::load_config(&sync_path), Some(sync_cfg));
        assert_eq!(
            lighting::load_cherry_config(&cherry_path),
            Some(cherry_cfg.clone())
        );

        player.command(Command::Stop).unwrap();
        player.job.take().unwrap().join().unwrap();

        let reloaded = Player::load(Some(sync_path.clone()));
        assert_eq!(reloaded.cherry_config, Some(cherry_cfg));

        // Detaching CHERRY from a sync config keeps remaining targets intact.
        let mut p2 = Player::load(Some(sync_path.clone()));
        p2.save_config(LightingConfig {
            targets: Targets {
                keyboard: true,
                ..sync_cfg.targets
            },
            ..sync_cfg
        });
        p2.detach_cherry_from_sync();
        assert_eq!(p2.config, Some(sync_cfg));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_targets_does_not_mark_detached_peripheral_slots_pending() {
        let states = DeviceStates::default();
        *states.lock().unwrap() = [
            DeviceStatus::Unknown,
            DeviceStatus::Verified,
            DeviceStatus::Unknown,
            DeviceStatus::Sent,
        ];
        let peripherals = SyncPeripheralHandles {
            cherry_in_sync: Arc::new(AtomicBool::new(false)),
            cherry_handle_held: Arc::new(AtomicUsize::new(0)),
            cherry_hw_lock: Arc::new(Mutex::new(())),
            cherry_hw: CherryHwState::default(),
            logitech_in_sync: Arc::new(AtomicBool::new(false)),
            logitech_handle_held: Arc::new(AtomicUsize::new(0)),
            logitech_hw_lock: Arc::new(Mutex::new(())),
            logitech_hw: LogitechHwState::default(),
            ..Default::default()
        };
        let attempt = open_targets(
            Targets {
                keyboard: true,
                logitech: true,
                memory: false,
                strips: false,
                header: 0,
                leds: 0,
            },
            Effect::default(),
            &AtomicBool::new(true),
            &states,
            &peripherals,
        );
        assert!(attempt.outputs.is_empty());
        assert!(!attempt.retry.any());
        let st = *states.lock().unwrap();
        assert_eq!(st[1], DeviceStatus::Verified);
        assert_eq!(st[3], DeviceStatus::Sent);
    }

    #[test]
    fn replacing_slow_standalone_job_returns_immediately_without_active_flag_deadlock() {
        let mut player = Player::default();
        let old_exited = Arc::new(AtomicBool::new(false));
        let old_exited_worker = old_exited.clone();
        player.start_logitech("old", move |active, _, _| {
            while active.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(5));
            }
            // Simulate a slow HID cleanup after receiving stop.
            thread::sleep(Duration::from_millis(100));
            old_exited_worker.store(true, Ordering::Release);
            "old done".into()
        });

        let t0 = Instant::now();
        let prev = player.take_logitech_job();
        let old_exited_check = old_exited.clone();
        let status = player.start_logitech("new", move |_, _, states| {
            if let Some(prev) = prev {
                let _ = prev.join();
            }
            assert!(old_exited_check.load(Ordering::Acquire));
            states.lock().unwrap()[3] = DeviceStatus::Ready;
            "new done".into()
        });
        // Pipe thread returned immediately without waiting for the 100ms old job cleanup.
        assert!(t0.elapsed() < Duration::from_millis(50));
        assert_eq!(status.logitech_note, "new");

        player.logitech_job.take().unwrap().join().unwrap();
        let done = player.command(Command::Status).unwrap();
        assert_eq!(done.logitech_note, "new done");
        assert_eq!(done.logitech_device, DeviceStatus::Ready);
        assert_eq!(player.logitech_busy.load(Ordering::Acquire), 0);
    }

    #[test]
    fn transient_would_block_skips_frame_without_stopping_memory_animation() {
        let active = Arc::new(AtomicBool::new(true));
        let active_stop = active.clone();
        let states: DeviceStates = Arc::new(Mutex::new([DeviceStatus::Unknown; SLOTS]));
        let frames = Arc::new(AtomicUsize::new(0));
        let frames_bg = frames.clone();
        let states_bg = states.clone();

        let note = play(
            vec![Output {
                name: "2 条内存".into(),
                reconnect: false,
                in_sync: None,
                send: tracked(&states_bg, 2, DeviceStatus::Playing, move |_, _| {
                    let n = frames_bg.fetch_add(1, Ordering::AcqRel);
                    if n == 1 || n == 2 {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "灯控设备正被占用",
                        ));
                    }
                    if n >= 4 {
                        active_stop.store(false, Ordering::Release);
                    }
                    Ok(())
                }),
            }],
            vec![],
            Effect {
                mode: 4,
                speed: 100,
                ..Default::default()
            },
            8,
            &active,
            |_| {},
        );
        assert!(frames.load(Ordering::Acquire) >= 5);
        assert_eq!(states.lock().unwrap()[2], DeviceStatus::Playing);
        assert!(!note.contains("未完成"));
    }

    #[test]
    fn sustained_would_block_triggers_bounded_memory_reconnect() {
        let active = Arc::new(AtomicBool::new(true));
        let active_stop = active.clone();
        let states: DeviceStates = Arc::new(Mutex::new([DeviceStatus::Unknown; SLOTS]));
        let opens = Arc::new(AtomicUsize::new(0));
        let opens_bg = opens.clone();
        let states_bg = states.clone();
        let peripherals = SyncPeripheralHandles::default();
        let targets = Targets {
            keyboard: false,
            logitech: false,
            memory: true,
            strips: false,
            header: 0,
            leds: 8,
        };

        let _note = play_with_retries(
            targets,
            Effect {
                mode: 4,
                speed: 100,
                ..Default::default()
            },
            &active,
            Some(&peripherals),
            &[],
            move |req, _| {
                assert!(req.memory && !req.strips);
                let attempt = opens_bg.fetch_add(1, Ordering::AcqRel);
                let active_inner = active_stop.clone();
                let states_inner = states_bg.clone();
                Attempt {
                    outputs: vec![(
                        2,
                        Output {
                            name: "2 条内存".into(),
                            reconnect: false,
                            in_sync: None,
                            send: tracked(&states_inner, 2, DeviceStatus::Playing, move |_, _| {
                                if attempt == 0 {
                                    Err(io::Error::new(
                                        io::ErrorKind::WouldBlock,
                                        "灯控设备正被占用",
                                    ))
                                } else {
                                    active_inner.store(false, Ordering::Release);
                                    Ok(())
                                }
                            }),
                        },
                    )],
                    slot_notes: Default::default(),
                    retry: Targets {
                        keyboard: false,
                        logitech: false,
                        memory: false,
                        strips: false,
                        ..req
                    },
                }
            },
            |_| {},
        );
        assert_eq!(opens.load(Ordering::Acquire), 2);
        assert_eq!(states.lock().unwrap()[2], DeviceStatus::Playing);
    }

    #[test]
    fn load_untrusted_skips_persisted_configs_and_reports_reason() {
        let dir = std::env::temp_dir().join(format!("mdc-untrusted-{}", std::process::id()));
        let path = dir.join("lighting.json");
        let saved = LightingConfig {
            targets: Targets {
                keyboard: false,
                logitech: false,
                memory: true,
                strips: true,
                header: 0,
                leds: 20,
            },
            effect: Effect::default(),
        };
        lighting::save_config(&path, &saved).unwrap();

        let mut player = Player::load_untrusted(Some(path), "所有者不受信任");
        let status = player.command(Command::Status).unwrap();
        assert!(status.config.is_none());
        assert!(status.cherry_config.is_none());
        assert!(status.logitech_config.is_none());
        assert!(status.config_save_failed);
        assert!(status.note.contains("配置目录校验失败"));
        assert!(status.note.contains("所有者不受信任"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manual_memory_animation_retries_initial_open_failure_with_bounded_backoff() {
        let active = Arc::new(AtomicBool::new(true));
        let active_stop = active.clone();
        let states: DeviceStates = Arc::new(Mutex::new([DeviceStatus::Unknown; SLOTS]));
        let opens = Arc::new(AtomicUsize::new(0));
        let opens_bg = opens.clone();
        let states_bg = states.clone();
        let peripherals = SyncPeripheralHandles::default();
        let targets = Targets {
            keyboard: false,
            logitech: false,
            memory: true,
            strips: false,
            header: 0,
            leds: 8,
        };

        let _note = play_with_retries(
            targets,
            Effect {
                mode: 4,
                speed: 100,
                ..Default::default()
            },
            &active,
            Some(&peripherals),
            &[],
            move |req, _| {
                assert!(req.memory && !req.strips);
                let attempt = opens_bg.fetch_add(1, Ordering::AcqRel);
                if attempt == 0 {
                    states_bg.lock().unwrap()[2] = DeviceStatus::Failed;
                    let mut slot_notes: [Option<String>; SLOTS] = Default::default();
                    slot_notes[2] = Some("内存未确认。SMBus 互斥锁。灯控设备正被占用".into());
                    return Attempt {
                        outputs: Vec::new(),
                        slot_notes,
                        retry: Targets {
                            keyboard: false,
                            logitech: false,
                            memory: true,
                            strips: false,
                            ..req
                        },
                    };
                }
                let active_inner = active_stop.clone();
                let states_inner = states_bg.clone();
                Attempt {
                    outputs: vec![(
                        2,
                        Output {
                            name: "2 条内存".into(),
                            reconnect: false,
                            in_sync: None,
                            send: tracked(&states_inner, 2, DeviceStatus::Playing, move |_, _| {
                                active_inner.store(false, Ordering::Release);
                                Ok(())
                            }),
                        },
                    )],
                    slot_notes: Default::default(),
                    retry: Targets {
                        keyboard: false,
                        logitech: false,
                        memory: false,
                        strips: false,
                        ..req
                    },
                }
            },
            |_| {},
        );
        assert_eq!(opens.load(Ordering::Acquire), 2);
        assert_eq!(states.lock().unwrap()[2], DeviceStatus::Playing);
    }

    #[test]
    fn would_block_on_constant_color_stream_retries_on_next_tick_instead_of_caching() {
        let active = Arc::new(AtomicBool::new(true));
        let active_stop = active.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_bg = calls.clone();

        // Breathing at brightness=0 yields constant color 0x000000 on every tick (`streams_color() == true`).
        let _note = play(
            vec![Output {
                name: "2 条内存".into(),
                reconnect: false,
                in_sync: None,
                send: Box::new(move |_, _| {
                    let n = calls_bg.fetch_add(1, Ordering::AcqRel);
                    if n == 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "灯控设备正被占用",
                        ));
                    }
                    active_stop.store(false, Ordering::Release);
                    Ok(())
                }),
            }],
            vec![],
            Effect {
                mode: 1,
                brightness: 0,
                speed: 100,
                ..Default::default()
            },
            8,
            &active,
            |_| {},
        );
        assert_eq!(calls.load(Ordering::Acquire), 2);
    }
}
