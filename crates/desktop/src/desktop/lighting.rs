use super::*;
use mdc_core::rgb::{
    KeyboardSettings, TKL_KEYS,
    logitech::{PRO_X_RAPID_KEYS, PRO_X_RAPID_LAYOUT},
};
use mdc_service::lighting::{
    ALL_BOARD_ZONES, CROSSFADE, CherryConfig, DeviceStatus, Effect, FIXED_ONLY, GRADIENT,
    LightingConfig, LogitechConfig, Targets, load_cherry_config, load_config, load_logitech_config,
    scale, service_cherry_config_path, service_config_path, service_logitech_config_path,
};

fn device_status(status: DeviceStatus, fallback: &'static str) -> &'static str {
    match status {
        DeviceStatus::Unknown => fallback,
        DeviceStatus::Pending => "正在验证",
        DeviceStatus::Ready | DeviceStatus::Sent => "已连接",
        DeviceStatus::Unavailable => "未连接",
        DeviceStatus::Verified => "已验证",
        DeviceStatus::Playing => "同步播放中",
        DeviceStatus::Failed => "未完成",
        DeviceStatus::Skipped => "本次已跳过",
        DeviceStatus::Stopped => "已停止发送",
    }
}

fn peripheral_sync_status(
    state: DeviceStatus,
    fallback: &'static str,
    in_sync: bool,
    standalone_active: bool,
) -> &'static str {
    if !in_sync
        && matches!(
            state,
            DeviceStatus::Ready
                | DeviceStatus::Sent
                | DeviceStatus::Verified
                | DeviceStatus::Playing
                | DeviceStatus::Stopped
        )
    {
        return if standalone_active {
            "独立灯效"
        } else {
            "已连接"
        };
    }
    device_status(state, fallback)
}

fn cherry_hw_mode_name(effect_id: u8) -> &'static str {
    match effect_id {
        0 => "彩虹",
        1 => "彩色循环",
        2 => "呼吸",
        3 => "恒亮",
        8 => "逐键自定义",
        _ => "板载灯效",
    }
}

fn effect_from_cherry_settings(s: KeyboardSettings) -> Option<Effect> {
    let brightness = (u16::from(s.brightness_level.min(4)) * 25) as u8;
    let speed = (u16::from(4 - s.delay_level.min(4)) * 25) as u8;
    if s.lights_off || s.brightness_level == 0 {
        return Some(Effect {
            mode: 5,
            color: s.rgb & 0xffffff,
            end_color: None,
            brightness: 100,
            speed,
        });
    }
    let mode = match s.effect_id {
        0 => 4,
        1 => 3,
        2 => 1,
        3 => 0,
        _ => return None,
    };
    Some(Effect {
        mode,
        color: s.rgb & 0xffffff,
        end_color: None,
        brightness,
        speed,
    })
}

fn logitech_top_icon(index: usize) -> Option<&'static str> {
    match index {
        0 => Some("brightness"),
        1 => Some("media_prev"),
        2 => Some("media_play"),
        3 => Some("media_next"),
        4 => Some("media_mute"),
        _ => None,
    }
}
fn preview(effect: Effect, pos: f32, time: f32) -> u32 {
    if effect.mode == 5 {
        LINE
    } else {
        effect.hardware_color(pos, time)
    }
}
const EFFECTS: [(&str, &str); 7] = [
    ("恒亮", "solid"),
    ("呼吸", "pulse"),
    ("闪烁", "flash"),
    ("彩色循环", "cycle"),
    ("彩虹", "rainbow"),
    ("关闭", "off"),
    ("渐变", "gradient"),
];

fn effect_name(e: Effect) -> &'static str {
    match e.mode {
        GRADIENT => "沿灯珠渐变",
        CROSSFADE => "往返变色",
        mode => EFFECTS[mode].0,
    }
}
pub const SWATCH: [u32; 8] = [
    RED, 0xff8619, 0xffd400, 0x3ff5ae, 0x12e1ed, 0x4966ff, 0xbc43fe, 0xffffff,
];
const DEVICES: [&str; 3] = ["主板灯光", "CHERRY 键盘", "内存 RGB"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Peripheral {
    Cherry,
    Logitech,
}

fn last_peripheral_file() -> Option<std::path::PathBuf> {
    Some(
        std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
            .join("MyDeviceCenter/last-peripheral.json"),
    )
}

fn load_last_peripheral() -> Option<Peripheral> {
    let text = std::fs::read_to_string(last_peripheral_file()?).ok()?;
    match text.trim().trim_matches('"') {
        "cherry" => Some(Peripheral::Cherry),
        "logitech" => Some(Peripheral::Logitech),
        _ => None,
    }
}

pub fn save_last_peripheral(peripheral: Peripheral) {
    let Some(path) = last_peripheral_file() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let label = match peripheral {
        Peripheral::Cherry => "\"cherry\"",
        Peripheral::Logitech => "\"logitech\"",
    };
    let _ = std::fs::write(path, label);
}

type Paint = [Option<u32>; TKL_KEYS];
type LogitechPaint = [Option<u32>; PRO_X_RAPID_KEYS];

struct LogitechLights {
    sync: bool,
    selection_changed: bool,
    connected: bool,
    visible: bool,
    local: Effect,
    per_key: bool,
    paint: LogitechPaint,
    undo: Vec<LogitechPaint>,
    saved_config: Option<LogitechConfig>,
    pending_save: Option<LogitechConfig>,
    pending_release: bool,
    dirty: bool,
}

impl Default for LogitechLights {
    fn default() -> Self {
        Self {
            sync: false,
            selection_changed: false,
            connected: false,
            visible: false,
            local: Effect::default(),
            per_key: false,
            paint: [None; PRO_X_RAPID_KEYS],
            undo: Vec::new(),
            saved_config: None,
            pending_save: None,
            pending_release: false,
            dirty: false,
        }
    }
}

impl LogitechLights {
    fn apply_saved_config(&mut self, cfg: LogitechConfig) {
        self.saved_config = Some(cfg.clone());
        self.pending_save = None;
        self.pending_release = false;
        self.dirty = false;
        match cfg {
            LogitechConfig::Effect(effect) => {
                self.per_key = false;
                self.local = effect;
            }
            LogitechConfig::PerKey { paint, brightness } => {
                if !self.sync {
                    self.per_key = true;
                }
                self.local.brightness = brightness;
                if let Ok(arr) = paint.try_into() {
                    self.paint = arr;
                }
            }
        }
    }

    fn sync_from_service(&mut self, config: Option<LogitechConfig>) {
        let Some(cfg) = config else {
            if self.pending_release {
                self.pending_release = false;
                self.saved_config = None;
                self.dirty = false;
            } else if self.pending_save.is_none() {
                self.saved_config = None;
            }
            return;
        };
        if self.pending_save.as_ref() == Some(&cfg) {
            self.pending_save = None;
            self.pending_release = false;
            self.dirty = false;
            self.saved_config = Some(cfg);
            return;
        }
        if !self.dirty && !self.pending_release && self.saved_config.as_ref() != Some(&cfg) {
            self.apply_saved_config(cfg);
        }
    }

    fn paint(&mut self, keys: &[usize]) {
        self.dirty = true;
        self.pending_save = None;
        self.pending_release = false;
        self.undo.push(self.paint);
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        if keys.is_empty() {
            self.paint = [None; PRO_X_RAPID_KEYS];
        }
        for &key in keys {
            if key < PRO_X_RAPID_KEYS {
                self.paint[key] = Some(self.local.color);
            }
        }
    }

    fn current_config(&self, shared: Effect) -> LogitechConfig {
        if self.per_key {
            LogitechConfig::PerKey {
                paint: self.paint.to_vec(),
                brightness: self.local.brightness,
            }
        } else {
            let effect = if self.sync { shared } else { self.local };
            LogitechConfig::Effect(effect.normalized())
        }
    }
}

pub struct Lights {
    pub sync: [bool; 3],
    pub leds: u8,
    selection_changed: [bool; 3],
    connected: [bool; 3],
    pub visible: [bool; 3],
    header: u8,
    pub(super) shared: Effect,
    local: Effect,
    edit_b: bool,
    per_key: bool,
    paint: Paint,
    undo: Vec<Paint>,
    cherry_saved_config: Option<CherryConfig>,
    cherry_pending_save: Option<CherryConfig>,
    cherry_dirty: bool,
    synced_config: Option<LightingConfig>,
    pending_sync: Option<LightingConfig>,
    dirty: bool,
    logitech: LogitechLights,
    last_peripheral: Option<Peripheral>,
    prev_cherry_live: bool,
    prev_logitech_live: bool,
}
impl Default for Lights {
    fn default() -> Self {
        Self {
            sync: [false; 3],
            leds: 20,
            selection_changed: [false; 3],
            connected: [false; 3],
            visible: [true; 3],
            header: 0,
            shared: Effect::default(),
            local: Effect::default(),
            edit_b: false,
            per_key: false,
            paint: [None; 87],
            undo: Vec::new(),
            cherry_saved_config: None,
            cherry_pending_save: None,
            cherry_dirty: false,
            synced_config: None,
            pending_sync: None,
            dirty: false,
            logitech: LogitechLights::default(),
            last_peripheral: None,
            prev_cherry_live: false,
            prev_logitech_live: false,
        }
    }
}
impl Lights {
    pub fn load() -> Self {
        let mut lights = Self::default();
        // Hydrate standalone peripheral drafts first so a persisted lighting.json
        // sync membership cleanly overrides `per_key` without leaving sync && per_key.
        if let Some(cfg) = service_cherry_config_path()
            .as_deref()
            .and_then(load_cherry_config)
        {
            lights.apply_cherry_saved_config(cfg);
        }
        if let Some(cfg) = service_logitech_config_path()
            .as_deref()
            .and_then(load_logitech_config)
        {
            lights.logitech.apply_saved_config(cfg);
        }
        if let Some(cfg) = service_config_path().as_deref().and_then(load_config) {
            lights.apply_config(cfg);
        }
        lights.last_peripheral = load_last_peripheral().or_else(|| {
            if lights.logitech.saved_config.is_some()
                || lights.synced_config.is_some_and(|c| c.targets.logitech)
            {
                Some(Peripheral::Logitech)
            } else if lights.cherry_saved_config.is_some()
                || lights.synced_config.is_some_and(|c| c.targets.keyboard)
            {
                Some(Peripheral::Cherry)
            } else {
                None
            }
        });
        lights
    }

    pub fn note_connected_peripherals(
        &mut self,
        cherry_ok: bool,
        logitech_ok: bool,
    ) -> Option<Peripheral> {
        let cherry_arrived = cherry_ok && !self.prev_cherry_live;
        let logitech_arrived = logitech_ok && !self.prev_logitech_live;
        self.prev_cherry_live = cherry_ok;
        self.prev_logitech_live = logitech_ok;
        let next = if logitech_arrived && !cherry_arrived {
            Some(Peripheral::Logitech)
        } else if cherry_arrived && !logitech_arrived {
            Some(Peripheral::Cherry)
        } else if logitech_ok && !cherry_ok {
            Some(Peripheral::Logitech)
        } else if cherry_ok && !logitech_ok {
            Some(Peripheral::Cherry)
        } else if cherry_arrived && logitech_arrived {
            self.last_peripheral.or(Some(Peripheral::Logitech))
        } else {
            None
        };
        if let Some(p) = next
            && self.last_peripheral != Some(p)
        {
            self.last_peripheral = Some(p);
            return Some(p);
        }
        None
    }

    /// Which peripherals should appear in the Sidebar and Home "外设" section:
    /// show currently connected peripherals; when none are connected, keep showing the
    /// most recently connected supported peripheral, falling back to CHERRY as an example
    /// only if no supported peripheral has ever been connected.
    pub fn display_peripherals(&self, cherry_live: bool, logitech_live: bool) -> (bool, bool) {
        if cherry_live || logitech_live {
            (cherry_live, logitech_live)
        } else {
            match self.last_peripheral {
                Some(Peripheral::Logitech) => (false, true),
                Some(Peripheral::Cherry) | None => (true, false),
            }
        }
    }

    fn apply_cherry_saved_config(&mut self, cfg: CherryConfig) {
        self.cherry_saved_config = Some(cfg.clone());
        self.cherry_pending_save = None;
        self.cherry_dirty = false;
        match cfg {
            CherryConfig::Effect(effect) => {
                self.per_key = false;
                self.local = effect;
            }
            CherryConfig::PerKey { paint, brightness } => {
                if !self.sync[1] {
                    self.per_key = true;
                }
                self.local.brightness = brightness;
                if let Ok(arr) = paint.try_into() {
                    self.paint = arr;
                }
            }
        }
    }

    pub fn expect_cherry_save(&mut self, cfg: CherryConfig) {
        self.cherry_pending_save = Some(cfg);
    }

    pub fn sync_cherry_from_service(
        &mut self,
        config: Option<CherryConfig>,
        hw: Option<KeyboardSettings>,
    ) {
        match config {
            Some(cfg) => {
                if self.cherry_pending_save.as_ref() == Some(&cfg) {
                    self.cherry_pending_save = None;
                    self.cherry_dirty = false;
                    self.cherry_saved_config = Some(cfg);
                } else if !self.cherry_dirty && self.cherry_saved_config.as_ref() != Some(&cfg) {
                    self.apply_cherry_saved_config(cfg);
                }
            }
            None => {
                if self.cherry_pending_save.is_none() {
                    self.cherry_saved_config = None;
                }
            }
        }
        // Automatically mirror CHERRY hardware lighting settings when idle, not in sync,
        // without an independent saved override, and without unsaved local edits.
        if let Some(settings) = hw
            && !self.sync[1]
            && !self.cherry_dirty
            && self.cherry_saved_config.is_none()
            && let Some(effect) = effect_from_cherry_settings(settings)
        {
            self.per_key = false;
            self.local = effect;
        }
    }

    fn cherry_current_config(&self) -> CherryConfig {
        if self.per_key {
            CherryConfig::PerKey {
                paint: self.paint.to_vec(),
                brightness: self.local.brightness,
            }
        } else {
            CherryConfig::Effect(self.keyboard().normalized())
        }
    }

    #[cfg(test)]
    pub fn logitech_visible(&self) -> bool {
        self.logitech.visible
    }

    pub fn logitech_synced(&self) -> bool {
        self.logitech.sync
    }

    fn apply_config(&mut self, cfg: LightingConfig) {
        self.synced_config = Some(cfg);
        self.pending_sync = None;
        self.dirty = false;
        self.sync = [cfg.targets.strips, cfg.targets.keyboard, cfg.targets.memory];
        self.selection_changed = [true; 3];
        self.logitech.sync = cfg.targets.logitech;
        self.logitech.selection_changed = true;
        self.header = cfg.targets.header;
        if cfg.targets.leds > 0 {
            self.leds = cfg.targets.leds;
        }
        self.shared = cfg.effect;
        if self.sync[1] {
            self.per_key = false;
        }
        if self.logitech.sync {
            self.logitech.per_key = false;
        }
    }

    fn mark_dirty(&mut self) {
        self.dirty = true;
        self.pending_sync = None;
    }

    pub fn expect_sync(&mut self, cfg: LightingConfig) {
        self.pending_sync = Some(cfg);
    }

    pub fn expect_logitech_save(&mut self, cfg: LogitechConfig) {
        self.logitech.pending_save = Some(cfg);
        self.logitech.pending_release = false;
    }

    pub fn expect_logitech_release(&mut self) {
        self.logitech.pending_release = true;
        self.logitech.pending_save = None;
    }

    pub fn sync_from_service(&mut self, config: Option<LightingConfig>) {
        if self.pending_sync.is_some() && self.pending_sync == config {
            self.pending_sync = None;
            self.dirty = false;
            self.synced_config = config;
            return;
        }
        if !self.dirty && self.synced_config != config {
            match config {
                Some(cfg) => self.apply_config(cfg),
                None => {
                    self.synced_config = None;
                    self.pending_sync = None;
                }
            }
            return;
        }
        // Keep `synced_config` aligned with service truth even while dirty (for instance
        // when a standalone peripheral detach removes a keyboard from lighting.json).
        self.synced_config = config;
        if self.dirty && self.pending_sync.is_none() {
            let current = LightingConfig {
                targets: self.sync_targets(),
                effect: self.shared.normalized(),
            };
            if config == Some(current) || (config.is_none() && !self.sync_targets().any()) {
                self.dirty = false;
            }
        }
    }

    pub fn sync_logitech_from_service(&mut self, config: Option<LogitechConfig>) {
        self.logitech.sync_from_service(config);
    }

    pub fn sync_targets(&self) -> Targets {
        Targets {
            keyboard: self.sync[1],
            logitech: self.logitech.sync,
            memory: self.sync[2],
            strips: self.sync[0],
            header: self.header,
            leds: self.leds,
        }
    }

    pub fn set_leds(&mut self, leds: u8) {
        self.leds = leds.clamp(1, 120);
        self.mark_dirty();
    }

    pub(super) fn note_layout(&mut self, layout: &mdc_core::rgb::Layout) {
        // No ARGB header exists to select on a fixed-only controller.
        if self.header == 0
            && layout.strips == 0
            && layout.fixed_leds > 0
            && self.synced_config.is_none()
            && self.pending_sync.is_none()
        {
            self.header = FIXED_ONLY;
        }
    }

    fn set_header(&mut self, header: u8) {
        self.header = header.min(ALL_BOARD_ZONES);
        self.mark_dirty();
    }
    pub fn update_device_selection(
        &mut self,
        page: Page,
        inventory: Option<&Result<Vec<mdc_core::probe::HidInterface>, String>>,
        memory_supported: Option<bool>,
        states: [DeviceStatus; 3],
        logitech_state: DeviceStatus,
    ) {
        // Only Home and the device-selection page may reconcile visibility and defaults.
        // Pending/failed replies during Apply describe the operation, not a new
        // selection: the effects page must keep its previews and request targets.
        if matches!(page, Page::Home | Page::Sync) {
            self.refresh_devices(inventory, memory_supported, states, logitech_state);
        }
    }

    fn refresh_devices(
        &mut self,
        inventory: Option<&Result<Vec<mdc_core::probe::HidInterface>, String>>,
        memory_supported: Option<bool>,
        states: [DeviceStatus; 3],
        logitech_state: DeviceStatus,
    ) {
        // Unknown/failed inventory is not proof of absence. Only hide peripherals
        // after a successful enumeration or the live service watcher reports absence.
        let logi_inv_present = match inventory {
            Some(Ok(hid)) => Some(hid.iter().any(|h| h.vid_pid == "046D:C35B")),
            _ => None,
        };
        if let Some(Ok(hid)) = inventory {
            self.connected[0] = hid.iter().any(|h| h.is_aura_board());
            self.connected[1] = hid.iter().any(|h| h.vid_pid == "046A:01BC");
            self.visible[1] = self.connected[1];
            self.logitech.connected = logi_inv_present.unwrap_or(false);
            self.logitech.visible = self.logitech.connected;
        }
        if let Some(supported) = memory_supported {
            self.visible[2] = supported
                || matches!(
                    states[2],
                    DeviceStatus::Ready
                        | DeviceStatus::Sent
                        | DeviceStatus::Verified
                        | DeviceStatus::Playing
                        | DeviceStatus::Stopped
                );
        }
        for (i, state) in states.into_iter().enumerate() {
            match state {
                DeviceStatus::Ready
                | DeviceStatus::Sent
                | DeviceStatus::Verified
                | DeviceStatus::Playing
                | DeviceStatus::Stopped => {
                    self.connected[i] = true;
                    if i == 1 {
                        self.visible[1] = true;
                    }
                }
                DeviceStatus::Unavailable => {
                    self.connected[i] = false;
                    if i == 1 {
                        self.visible[1] = false;
                    }
                }
                DeviceStatus::Failed => self.connected[i] = false,
                DeviceStatus::Unknown | DeviceStatus::Pending if i == 2 => {
                    self.connected[i] = false
                }
                _ => {}
            }
            // A later service reply can select newly verified memory, but must
            // never undo a device choice the user already made on this page.
            if !self.selection_changed[i] {
                self.sync[i] = self.connected[i]
                    && !(i == 1 && (self.per_key || self.cherry_saved_config.is_some()));
            }
            if !self.visible[i] {
                self.sync[i] = false;
            }
        }
        match logitech_state {
            DeviceStatus::Ready
            | DeviceStatus::Sent
            | DeviceStatus::Verified
            | DeviceStatus::Playing
            | DeviceStatus::Stopped => {
                // The background service watcher polls every 1.2s; treat live Ready/Sent/Playing
                // as authoritative even before the 10s USB probe inventory catches up on replug.
                self.logitech.connected = true;
                self.logitech.visible = true;
            }
            DeviceStatus::Unavailable => {
                self.logitech.connected = false;
                self.logitech.visible = false;
            }
            DeviceStatus::Failed => {
                self.logitech.connected = false;
            }
            _ => {}
        }
        // Peripherals auto-select only when connected, communicable, and not independently configured.
        if !self.logitech.selection_changed {
            self.logitech.sync = self.logitech.visible
                && self.logitech.connected
                && self.logitech.saved_config.is_none();
        }
        // Do not wipe a persisted `logitech.sync = true` on startup Frame 1 before
        // either USB probe or the service has reported absence.
        let logi_absence_confirmed = logitech_state == DeviceStatus::Unavailable
            || (matches!(
                logitech_state,
                DeviceStatus::Unknown | DeviceStatus::Pending
            ) && logi_inv_present == Some(false));
        if !self.logitech.visible && logi_absence_confirmed {
            self.logitech.sync = false;
        }
    }

    fn select_all(&mut self) {
        self.mark_dirty();
        let eligible = std::array::from_fn::<_, 3, _>(|i| self.visible[i] && self.connected[i]);
        let logi_eligible = self.logitech.visible && self.logitech.connected;
        let all = (0..3).filter(|&i| eligible[i]).all(|i| self.sync[i])
            && (!logi_eligible || self.logitech.sync);
        for (i, available) in eligible.into_iter().enumerate() {
            if self.visible[i] {
                self.selection_changed[i] = true;
            }
            self.sync[i] = available && !all;
        }
        if self.logitech.visible {
            self.logitech.selection_changed = true;
        }
        self.logitech.sync = logi_eligible && !all;
        if self.sync[1] {
            self.per_key = false;
        }
        if self.logitech.sync {
            self.logitech.per_key = false;
        }
    }
    fn keyboard(&self) -> Effect {
        if self.sync[1] {
            self.shared
        } else {
            self.local
        }
    }
    fn logitech_effect(&self) -> Effect {
        if self.logitech.sync {
            self.shared
        } else {
            self.logitech.local
        }
    }
    fn detach(&mut self) {
        self.selection_changed[1] = true;
        if self.sync[1] {
            self.local = self.shared;
            if self.local.mode == GRADIENT {
                self.local.mode = CROSSFADE;
            }
            self.sync[1] = false;
            self.mark_dirty();
        }
        self.cherry_dirty = true;
        self.cherry_pending_save = None;
    }
    fn detach_logitech(&mut self) {
        self.logitech.selection_changed = true;
        if self.logitech.sync {
            self.logitech.local = self.shared;
            self.logitech.sync = false;
            self.mark_dirty();
        }
        self.logitech.dirty = true;
        self.logitech.pending_save = None;
        self.logitech.pending_release = false;
    }
    fn edit(&mut self, page: Page) -> &mut Effect {
        match page {
            Page::Keyboard => {
                self.detach();
                &mut self.local
            }
            Page::Logitech => {
                self.detach_logitech();
                &mut self.logitech.local
            }
            _ => {
                self.mark_dirty();
                &mut self.shared
            }
        }
    }
    fn set_color(&mut self, page: Page, color: u32) {
        let paint = (page == Page::Keyboard && self.per_key)
            || (page == Page::Logitech && self.logitech.per_key);
        let edit_b = self.edit_b && !paint;
        let effect = self.edit(page);
        if edit_b && effect.is_gradient() {
            effect.end_color = Some(color);
        } else {
            effect.color = color;
        }
        if !paint && matches!(effect.mode, 3..=5) {
            effect.mode = 0
        }
    }
    fn toggle(&mut self, i: usize) {
        self.selection_changed[i] = true;
        self.sync[i] = !self.sync[i];
        self.mark_dirty();
        if i == 1 && self.sync[i] {
            self.per_key = false
        }
    }
    fn toggle_logitech(&mut self) {
        self.logitech.selection_changed = true;
        self.logitech.sync = !self.logitech.sync;
        self.mark_dirty();
        if self.logitech.sync {
            self.logitech.per_key = false;
        }
    }
    fn paint(&mut self, keys: &[usize]) {
        self.cherry_dirty = true;
        self.cherry_pending_save = None;
        self.undo.push(self.paint);
        if self.undo.len() > 100 {
            self.undo.remove(0);
        }
        if keys.is_empty() {
            self.paint = [None; 87]
        }
        for &key in keys {
            self.paint[key] = Some(self.local.color)
        }
    }
    fn key_color(&self, i: usize, pos: f32, t: f32) -> u32 {
        if self.per_key {
            self.paint[i].map_or(0x484950, |c| scale(c, self.local.brightness as f32 / 100.))
        } else if self.keyboard().keyboard_mode().is_none() {
            LINE
        } else {
            preview(self.keyboard(), pos, t)
        }
    }

    fn logitech_key_color(&self, i: usize, t: f32) -> u32 {
        if self.logitech.per_key {
            self.logitech.paint[i].map_or(0x484950, |c| {
                scale(c, self.logitech.local.brightness as f32 / 100.)
            })
        } else {
            preview(self.logitech_effect(), PRO_X_RAPID_LAYOUT[i].x_norm(), t)
        }
    }

    #[cfg(test)]
    fn key_colors(&self) -> [u32; TKL_KEYS] {
        self.paint
            .map(|color| scale(color.unwrap_or(0), self.local.brightness as f32 / 100.))
    }
}

struct Key {
    label: &'static str,
    x: f32,
    y: f32,
    width: f32,
}
fn layout() -> Vec<Key> {
    let mut keys = Vec::with_capacity(87);
    let mut row = |y: f32, mut x: f32, labels: &'static str| {
        for label in labels.split_whitespace() {
            let width = match label {
                "Backspace" => 2.,
                "Tab" | "\\" => 1.5,
                "Caps" => 1.75,
                "Enter" => 2.25,
                "Shift" if x == 0. => 2.25,
                "Shift" => 2.75,
                "Space" => 6.25,
                "Ctrl" | "Alt" | "Win" | "Menu" | "Fn" => 1.25,
                _ => 1.,
            };
            keys.push(Key { label, x, y, width });
            x += width;
        }
    };
    row(0., 0., "Esc");
    row(0., 2., "F1 F2 F3 F4");
    row(0., 6.5, "F5 F6 F7 F8");
    row(0., 11., "F9 F10 F11 F12");
    row(0., 15.5, "PrtSc ScrLk Pause");
    row(1.45, 0., "~ 1 2 3 4 5 6 7 8 9 0 - = Backspace");
    row(1.45, 15.5, "Ins Home PgUp");
    row(2.45, 0., "Tab Q W E R T Y U I O P [ ] \\");
    row(2.45, 15.5, "Del End PgDn");
    row(3.45, 0., "Caps A S D F G H J K L ; ' Enter");
    row(4.45, 0., "Shift Z X C V B N M , . / Shift");
    row(4.45, 16.5, "↑");
    row(5.45, 0., "Ctrl Win Alt Space Alt Fn Menu Ctrl");
    row(5.45, 15.5, "← ↓ →");
    keys
}

impl Desktop {
    pub fn edit_effect(&mut self) -> &mut Effect {
        self.lights.edit(self.page)
    }
    pub fn set_color(&mut self, color: u32) {
        if self.page == Page::Devices {
            self.devices.brush = color;
            return;
        }
        self.lights.set_color(self.page, color);
    }
    pub fn mini_logitech_keyboard(&self, w: f32, t: f32) -> Div {
        let unit = w / 19.7;
        let mut kb = div()
            .flex_none()
            .relative()
            .w(px(w))
            .h(px(unit * 8.9))
            .rounded(px(4.))
            .bg(rgb(0x161619))
            .border_1()
            .border_color(rgb(0x55555c));
        // Top non-lit Game Mode dot & black volume roller silhouette
        kb = kb
            .child(
                div()
                    .absolute()
                    .left(px((4.15 + 0.5) * unit))
                    .top(px((0.05 + 0.5) * unit))
                    .size(px((unit * 0.8 - 1.).max(2.)))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(0x3a3b42)),
            )
            .child(
                div()
                    .absolute()
                    .left(px((15.75 + 0.5) * unit))
                    .top(px((0.18 + 0.5) * unit))
                    .w(px((unit * 2.35).max(4.)))
                    .h(px((unit * 0.52).max(2.)))
                    .rounded(px(2.))
                    .bg(rgb(0x28292e))
                    .border_1()
                    .border_color(rgb(0x4b4c54)),
            );
        for (i, key) in PRO_X_RAPID_LAYOUT.iter().enumerate() {
            let color = self.lights.logitech_key_color(i, t);
            let mut item = div()
                .absolute()
                .left(px((key.x + 0.5) * unit))
                .top(px((key.y + 0.5) * unit))
                .w(px((unit * key.width - 1.).max(2.)))
                .h(px((unit * if key.round { 0.8 } else { 1. } - 1.).max(2.)))
                .border_1()
                .border_color(rgb(scale(color, 0.78)));
            item = if key.round {
                item.rounded_full()
            } else {
                item.rounded(px(1.))
            };
            kb = kb.child(item);
        }
        kb
    }
    pub fn mini_keyboard(&self, w: f32, t: f32) -> Div {
        let unit = w / 19.7;
        let mut kb = div()
            .flex_none()
            .relative()
            .w(px(w))
            .h(px(unit * 7.6))
            .rounded(px(4.))
            .bg(rgb(0x161619))
            .border_1()
            .border_color(rgb(0x55555c));
        for (i, key) in layout().iter().enumerate() {
            let color = self.lights.key_color(i, key.x / 19., t);
            kb = kb.child(
                div()
                    .absolute()
                    .left(px((key.x + 0.5) * unit))
                    .top(px((key.y + 0.5) * unit))
                    .w(px(unit * key.width - 1.))
                    .h(px(unit - 1.))
                    .border_1()
                    .border_color(rgb(scale(color, 0.78)))
                    .rounded(px(1.)),
            );
        }
        kb
    }
    fn device(&self, i: usize, w: f32, t: f32) -> Div {
        let art = row().justify_center().h(px(w)).w_full();
        if i == 0 {
            art.child(self.board_art(w))
        } else if i == 1 {
            art.child(self.mini_keyboard(w * 1.55, t))
        } else {
            art.child(icon("ram", w * 0.7, MUTED))
        }
    }
    pub(super) fn tabs(&self, cx: &mut Context<Self>) -> Div {
        col().gap(px(20.)).child(page_title("灯效同步")).child(
            row()
                .child(tab("同步设备", self.page == Page::Sync, cx, |s| {
                    s.page = Page::Sync
                }))
                .child(tab("同步灯效", self.page == Page::Effects, cx, |s| {
                    s.page = Page::Effects
                }))
                .child(tab("扩展设备", self.page == Page::Devices, cx, |s| {
                    s.page = Page::Devices
                }))
                .when(self.lights.visible[1], |d| {
                    d.child(tab("CHERRY 键盘", false, cx, |s| s.page = Page::Keyboard))
                })
                .when(self.lights.logitech.visible, |d| {
                    d.child(tab("PRO X RAPID", false, cx, |s| s.page = Page::Logitech))
                }),
        )
    }
    fn led(&self, device: usize, t: f32) -> Div {
        let e = self.lights.shared;
        let mut strip = row().w_full().h(px(if e.is_gradient() { 8. } else { 3. }));
        let count = match device {
            1 if e.keyboard_mode().is_none() => return strip.bg(rgb(LINE)),
            2 if !e.supports_memory() => return strip.bg(rgb(LINE)),
            0 if self.lights.header == FIXED_ONLY => self
                .data
                .board_layout
                .as_ref()
                .map_or(1, |l| l.fixed_leds as usize),
            0 if e.mode == GRADIENT => self.lights.leds as usize,
            2 if matches!(e.mode, 4 | GRADIENT) => self
                .data
                .system()
                .and_then(|sys| sys.memory_rgb)
                .map_or(1, |m| m.leds as usize),
            3 if e.mode == GRADIENT => 19,
            _ if e.mode == 4 => 30,
            _ => 1,
        };
        for i in 0..count {
            let color = preview(e, e.led_position(i, count), t);
            strip = strip.child(div().flex_1().h_full().bg(rgb(color)));
        }
        strip
    }
    pub fn sync(&self, w: f32, cx: &mut Context<Self>) -> Div {
        let l = &self.lights;
        let count = (0..3).filter(|&i| l.visible[i] && l.sync[i]).count()
            + usize::from(l.logitech.visible && l.logitech.sync);
        let total = l.visible.iter().filter(|b| **b).count() + usize::from(l.logitech.visible);
        let logi_eligible = l.logitech.visible && l.logitech.connected;
        let all = (0..3)
            .filter(|&i| l.visible[i] && l.connected[i])
            .all(|i| l.sync[i])
            && (!logi_eligible || l.logitech.sync);
        let mut cards = row().gap(px(16.));
        let memory = self.data.system().and_then(|sys| sys.memory_rgb);
        let models = [
            self.data.board_name(),
            "CHERRY MX 1.1 TKL",
            memory.map_or("未匹配内存配置", |m| m.name),
        ];
        let status = [
            if self.data.lighting_busy() {
                "服务占用"
            } else {
                self.data.aura_hid()
            },
            self.data.hid("046A:01BC"),
            if self.data.lighting_busy() {
                "服务占用"
            } else if self.data.system().is_none() {
                "待检测"
            } else if memory.is_some() {
                if self.data.service_running() {
                    "待检测"
                } else {
                    "服务未运行"
                }
            } else {
                "未适配"
            },
        ];
        let cherry_in_sync = l.sync[1]
            && (l.synced_config.is_some_and(|c| c.targets.keyboard)
                || l.pending_sync.is_some_and(|c| c.targets.keyboard));
        let cherry_standalone = self.data.cherry_running || l.cherry_saved_config.is_some();
        let status = std::array::from_fn::<_, 3, _>(|i| {
            if i == 1 {
                peripheral_sync_status(
                    self.data.lighting_devices[1],
                    status[1],
                    cherry_in_sync,
                    cherry_standalone,
                )
            } else {
                device_status(self.data.lighting_devices[i], status[i])
            }
        });
        for i in 0..DEVICES.len() {
            if !l.visible[i] {
                continue;
            }
            let checked = l.sync[i];
            cards = cards.child(
                tap(("device", i), cx, move |s| s.lights.toggle(i))
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .items_center()
                    .bg(rgb(PANEL))
                    .child(
                        row()
                            .p(px(15.))
                            .gap(px(9.))
                            .w_full()
                            .child(
                                row()
                                    .justify_center()
                                    .size(px(17.))
                                    .border_1()
                                    .border_color(rgb(MUTED))
                                    .rounded(px(2.))
                                    .when(checked, |d| {
                                        d.bg(rgb(0xb4142b))
                                            .border_color(rgb(RED))
                                            .child(icon("check", 14., TEXT))
                                    }),
                            )
                            .child(label(format!("{} · {}", DEVICES[i], status[i]), 13., MUTED)),
                    )
                    .child(self.device(i, (w * 0.14).min(154.), 0.))
                    .child(div().my(px(22.)).child(label(
                        models[i].to_owned(),
                        if w < 950. { 12. } else { 15. },
                        TEXT,
                    )))
                    .child(if checked {
                        self.led(i, 0.)
                    } else {
                        div().w_full().h(px(3.)).bg(rgb(LINE))
                    }),
            );
        }
        if l.logitech.visible {
            let checked = l.logitech.sync;
            let in_sync = checked
                && (l.synced_config.is_some_and(|c| c.targets.logitech)
                    || l.pending_sync.is_some_and(|c| c.targets.logitech));
            let standalone = self.data.logitech_running || l.logitech.saved_config.is_some();
            let logi_status = peripheral_sync_status(
                self.data.logitech_device,
                self.data.hid("046D:C35B"),
                in_sync,
                standalone,
            );
            let card_art_w = (w * 0.14).min(154.);
            cards = cards.child(
                tap("device-logitech", cx, |s| s.lights.toggle_logitech())
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .items_center()
                    .bg(rgb(PANEL))
                    .child(
                        row()
                            .p(px(15.))
                            .gap(px(9.))
                            .w_full()
                            .child(
                                row()
                                    .justify_center()
                                    .size(px(17.))
                                    .border_1()
                                    .border_color(rgb(MUTED))
                                    .rounded(px(2.))
                                    .when(checked, |d| {
                                        d.bg(rgb(0xb4142b))
                                            .border_color(rgb(RED))
                                            .child(icon("check", 14., TEXT))
                                    }),
                            )
                            .child(label(format!("罗技键盘 · {logi_status}"), 13., MUTED)),
                    )
                    .child(
                        row()
                            .justify_center()
                            .h(px(card_art_w))
                            .w_full()
                            .child(self.mini_logitech_keyboard(card_art_w * 1.45, 0.)),
                    )
                    .child(div().my(px(22.)).child(label(
                        "PRO X TKL RAPID",
                        if w < 950. { 12. } else { 15. },
                        TEXT,
                    )))
                    .child(if checked {
                        self.led(3, 0.)
                    } else {
                        div().w_full().h(px(3.)).bg(rgb(LINE))
                    }),
            );
        }
        col()
            .gap(px(28.))
            .child(self.tabs(cx))
            .child(
                row()
                    .justify_between()
                    .child(heading("选择原生同步设备"))
                    .child(label(format!("原生已选 {count} / {total} · 扩展已选 {}",self.devices.count()), 14., MUTED)),
            )
            .child(
                row()
                    .justify_between()
                    .child(btn(
                        if all && count > 0 { "取消全选" } else { "全选" },
                        cx,
                        move |s| {
                            s.lights.select_all();
                        },
                    ))
                    .child(link("设置同步灯效", cx, |s| s.page = Page::Effects)),
            )
            .child(cards)
            .child(
                row().justify_between().bg(rgb(PANEL)).p(px(16.))
                    .child(label("更多键盘、鼠标、显卡和灯带 · Windows 动态光效与 OpenRGB",14.,MUTED))
                    .child(link("检测扩展设备",cx,|s|s.page=Page::Devices))
            )
            .when(self.data.lighting_busy(), |d| {
                d.child(div().text_color(rgb(0xffc48a)).text_size(px(14.)).child(
                    "LightingService 正在运行。请先暂停该服务再控制主板 ARGB 和内存，键盘可独立应用。",
                ))
            })
            .when(l.logitech.visible && self.data.ghub_busy(), |d| {
                d.child(div().text_color(rgb(0xffc48a)).text_size(px(14.)).child(
                    "检测到 Logitech G HUB 服务正在运行。若键盘灯光闪烁或被覆盖，请先退出 G HUB。",
                ))
            })
            .when(l.logitech.visible && self.data.dynamic_lighting_busy(), |d| {
                d.child(
                    row()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_color(rgb(0xffc48a))
                                .text_size(px(14.))
                                .child("检测到 Windows 动态光效已开启且 Logitech LampArray 服务正在运行。重启或登录后可能覆盖键盘灯效，请前往系统设置关闭。"),
                        )
                        .child(link_id(
                            "open-dl-settings-sync",
                            "打开动态光效设置",
                            cx,
                            |s| s.data.open_dynamic_lighting_settings(),
                        )),
                )
            })
            .when(l.visible[2], |d| {
                d.child(
                    row()
                        .p(px(18.))
                        .bg(rgb(PANEL))
                        .gap(px(14.))
                        .child(icon("ram", 26., MUTED))
                        .child(label("内存 RGB", 15., TEXT))
                        .child(label("支持恒亮、呼吸、闪烁、彩色循环、彩虹、双色渐变和关闭。服务会验证 SMBus 控制器和内存固件。", 13., MUTED)),
                )
            })
            .child(
                row()
                    .justify_between()
                    .bg(rgb(PANEL))
                    .p(px(22.))
                    .child(heading("同步灯效"))
                    .child(label(
                        format!(
                            "{} · 亮度 {}%",
                            effect_name(l.shared), l.shared.brightness
                        ),
                        14.,
                        MUTED,
                    ))
                    .child(link("调整灯效", cx, |s| s.page = Page::Effects)),
            )
            .when(l.visible[1], |d| d.child(
                row()
                    .justify_between()
                    .bg(rgb(PANEL))
                    .p(px(22.))
                    .child(heading("CHERRY MX 1.1 TKL"))
                    .child(label(
                        if l.sync[1] {
                            "跟随同步灯效"
                        } else {
                            "使用独立配色"
                        },
                        14.,
                        MUTED,
                    ))
                    .child(link_id("cherry-settings", "键盘设置", cx, |s| {
                        s.page = Page::Keyboard
                    })),
            ))
            .when(l.logitech.visible, |d| d.child(
                row()
                    .justify_between()
                    .bg(rgb(PANEL))
                    .p(px(22.))
                    .child(heading("Logitech PRO X TKL RAPID"))
                    .child(label(
                        if l.logitech.sync {
                            "跟随同步灯效"
                        } else {
                            "使用独立配色（可独立保存）"
                        },
                        14.,
                        MUTED,
                    ))
                    .child(link_id("logitech-settings", "键盘设置", cx, |s| {
                        s.page = Page::Logitech
                    })),
            ))
    }

    fn modes(&self, e: Effect, enabled: bool, cx: &mut Context<Self>) -> Div {
        let mut modes = row().w_full().gap(px(3.));
        for i in [0, 1, 2, 3, 4, GRADIENT, 5] {
            let (name, glyph) = EFFECTS[i];
            if self.page == Page::Keyboard && i == 2 {
                continue;
            }
            let mode = if i == GRADIENT
                && (self.page == Page::Keyboard
                    || (self.page != Page::Logitech
                        && self.devices.count() == 0
                        && self.lights.sync == [false, true, false]
                        && !self.lights.logitech.sync)
                    || e.mode == CROSSFADE)
            {
                CROSSFADE
            } else {
                i
            };
            let selected = e.mode == mode;
            let item = if enabled {
                tap(("effect", i), cx, move |s| {
                    s.lights.edit_b = false;
                    s.edit_effect().mode = mode;
                })
            } else {
                row().id(("effect", i)).opacity(0.45)
            };
            modes = modes.child(
                item.flex_1()
                    .h(px(101.))
                    .gap(px(12.))
                    .flex_col()
                    .justify_center()
                    .child(icon(glyph, 36., if selected { RED } else { MUTED }))
                    .child(label(name, 13., if selected { RED_LIGHT } else { MUTED })),
            );
        }
        modes
    }
    fn gradient_controls(&self, e: Effect, enabled: bool, cx: &mut Context<Self>) -> Div {
        let mut controls = col().gap(px(10.));
        if self.page != Page::Keyboard {
            let mut options = row().gap(px(6.));
            for (mode, name) in [(GRADIENT, "沿灯珠渐变"), (CROSSFADE, "往返变色")] {
                options = options.child(
                    btn_enabled(name, enabled, cx, move |s| s.edit_effect().mode = mode)
                        .flex_1()
                        .when(e.mode == mode, |d| {
                            d.border_color(rgb(RED)).text_color(rgb(RED_LIGHT))
                        }),
                );
            }
            controls = controls.child(options);
        }
        let mut ends = row().gap(px(6.)).when(!enabled, |d| d.opacity(0.45));
        for (is_b, name, color) in [(false, "颜色 A", e.color), (true, "颜色 B", e.color_b())] {
            let item = if enabled {
                tap(name, cx, move |s| s.lights.edit_b = is_b)
            } else {
                row().id(name)
            };
            ends = ends.child(
                item.flex_1()
                    .justify_center()
                    .gap(px(8.))
                    .h(px(34.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(rgb(if is_b == self.lights.edit_b {
                        RED
                    } else {
                        LINE
                    }))
                    .child(div().w(px(36.)).h(px(16.)).rounded(px(2.)).bg(rgb(color)))
                    .child(label(name, 13., TEXT)),
            );
        }
        controls.child(ends).child(
            div()
                .h(px(6.))
                .rounded(px(3.))
                .bg(gradient(e.color, e.color_b()))
                .when(!enabled, |d| d.opacity(0.45)),
        )
    }

    fn inspector(&self, e: Effect, painting: bool, enabled: bool, cx: &mut Context<Self>) -> Div {
        let show_gradient = !painting && e.is_gradient();
        let color = if show_gradient && self.lights.edit_b {
            e.color_b()
        } else {
            e.color
        };
        let mut colors = row().justify_between().when(!enabled, |d| d.opacity(0.45));
        for (i, c) in SWATCH.into_iter().enumerate() {
            let swatch = if enabled {
                tap(("swatch", i), cx, move |s| s.set_color(c))
            } else {
                row().id(("swatch", i))
            };
            colors = colors.child(
                swatch
                    .justify_center()
                    .size(px(26.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(if color == c { TEXT } else { LINE }))
                    .child(div().size(px(20.)).rounded(px(2.)).bg(rgb(c))),
            );
        }
        let reset = if enabled {
            link("恢复默认值", cx, |s| {
                s.lights.edit_b = false;
                *s.edit_effect() = Effect::default();
                if s.page == Page::Keyboard {
                    s.lights.paint = [None; 87];
                    s.lights.per_key = false;
                    s.lights.undo.clear();
                    s.lights.cherry_dirty = true;
                    s.lights.cherry_pending_save = None;
                } else if s.page == Page::Logitech {
                    s.lights.logitech.paint = [None; PRO_X_RAPID_KEYS];
                    s.lights.logitech.per_key = false;
                    s.lights.logitech.undo.clear();
                    s.lights.logitech.dirty = true;
                    s.lights.logitech.pending_save = None;
                    s.lights.logitech.pending_release = false;
                }
            })
        } else {
            row()
                .id("恢复默认值")
                .h(px(32.))
                .gap(px(7.))
                .px(px(6.))
                .opacity(0.45)
                .child(label("恢复默认值", 13., MUTED))
                .child(icon("go", 13., MUTED))
        };
        let custom_color = if enabled {
            tap("custom-color", cx, move |s| {
                s.picker = Some(picker::Picker::new(color, s.palette))
            })
        } else {
            row().id("custom-color").opacity(0.45)
        };
        let mut panel = col()
            .w(px(308.))
            .gap(px(16.))
            .child(
                row()
                    .justify_between()
                    .child(heading("灯效设置"))
                    .child(reset),
            )
            .when(show_gradient, |panel| {
                panel.child(self.gradient_controls(e, enabled, cx))
            })
            .child(colors)
            .child(
                custom_color
                    .gap(px(12.))
                    .h(px(34.))
                    .px(px(8.))
                    .border_1()
                    .border_color(rgb(LINE))
                    .child(div().w(px(42.)).h(px(17.)).bg(rgb(color)))
                    .child(format!("#{color:06X}"))
                    .child(div().flex_1())
                    .child(label("自定义颜色", 13., MUTED))
                    .child(icon("go", 12., MUTED)),
            );
        if e.mode != 5 || painting {
            panel = panel.child(slider_enabled(
                "亮度",
                Drag::Brightness,
                e.brightness,
                format!("{}%", e.brightness),
                enabled,
                cx,
            ));
        }
        if !painting && e.animated() {
            panel = panel.child(slider_enabled(
                "速度",
                Drag::Speed,
                e.speed,
                format!("{}%", e.speed),
                enabled,
                cx,
            ));
        }
        let running = self.data.lighting_running || self.devices.running();
        if !matches!(self.page, Page::Keyboard | Page::Logitech) {
            let targets = self.lights.sync_targets();
            let extra = self.devices.count();
            let scanning = self.devices.scanning() && extra > 0;
            let needs_service = !self.data.service_running() && (targets.any() || extra == 0);
            let mut invalid_zone = false;
            if targets.strips {
                let mut headers = row().gap(px(6.));
                let layout = self.data.board_layout.as_ref();
                let strips = layout.map_or(3, |l| l.strips.min(4));
                for (i, name) in ["全部", "1", "2", "3", "4"].into_iter().enumerate() {
                    if i > strips as usize || strips == 0 {
                        continue;
                    }
                    headers = headers.child(
                        btn(name, cx, move |s| s.lights.set_header(i as u8))
                            .when(self.lights.header == i as u8, |d| {
                                d.border_color(rgb(RED)).text_color(rgb(RED_LIGHT))
                            }),
                    );
                }
                if strips > 0 {
                    panel = panel.child(label("ARGB 接针", 13., MUTED)).child(headers);
                }
                if let Some(layout) = layout
                    && layout.fixed_leds > 0
                {
                    let mut fixed = row().gap(px(6.));
                    for (i, name) in [(FIXED_ONLY, "仅板载"), (ALL_BOARD_ZONES, "板载 + ARGB")]
                    {
                        if i == ALL_BOARD_ZONES && strips == 0 {
                            continue;
                        }
                        fixed = fixed.child(
                            btn(name, cx, move |s| s.lights.set_header(i))
                                .when(targets.header == i, |d| {
                                    d.border_color(rgb(RED)).text_color(rgb(RED_LIGHT))
                                }),
                        );
                    }
                    panel = panel
                        .child(label(
                            format!(
                                "板载灯区 · {} 颗（含 {} 路 RGB）",
                                layout.fixed_leds, layout.rgb_headers
                            ),
                            13.,
                            MUTED,
                        ))
                        .child(fixed);
                }
                if layout.is_some()
                    && ((targets.header <= 4 && (targets.header > strips || strips == 0))
                        || (targets.header == FIXED_ONLY
                            && layout.is_some_and(|l| l.fixed_leds == 0)))
                {
                    invalid_zone = true;
                    panel = panel.child(label("所选灯区不存在，请重新选择", 13., RED_LIGHT));
                }
                if targets.header != FIXED_ONLY && strips != 0 {
                    panel = panel.child(slider(
                        "每路灯珠数",
                        Drag::StripLength,
                        ((targets.leds - 1) as f32 * 100. / 119.).round() as u8,
                        targets.leds.to_string(),
                        cx,
                    ));
                }
            }
            if targets.memory {
                let hint = if !e.supports_memory() {
                    "内存不支持此灯效，本次将跳过"
                } else {
                    "内存调色需要服务和 PawnIO，无需开启主板监控"
                };
                panel = panel.child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(MUTED))
                        .child(hint.to_owned()),
                );
            }
            panel = panel
                .child(btn_enabled(
                    if running {
                        "停止发送"
                    } else if scanning {
                        "正在检测扩展设备"
                    } else if needs_service {
                        "前往服务设置"
                    } else {
                        "应用到设备"
                    },
                    running || (!scanning && !invalid_zone),
                    cx,
                    move |s| {
                        if s.smoke {
                            return;
                        }
                        if running {
                            s.devices.stop();
                            if s.data.lighting_running {
                                s.data.apply_sync_lighting(targets, e);
                            }
                        } else if needs_service {
                            s.page = Page::Settings;
                        } else {
                            if extra > 0 {
                                s.devices.apply(e);
                            }
                            if (targets.any() || extra == 0)
                                && s.data.apply_sync_lighting(targets, e)
                            {
                                s.lights.expect_sync(LightingConfig {
                                    targets,
                                    effect: e.normalized(),
                                });
                            }
                        }
                    },
                ))
                .when(self.data.lighting_config_save_failed, |d| {
                    d.child(
                        div()
                            .w_full()
                            .whitespace_normal()
                            .text_size(px(12.))
                            .text_color(rgb(0xffc48a))
                            .child("灯效配置未保存到磁盘，重启服务后可能恢复旧配置。"),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .whitespace_normal()
                        .text_size(px(12.))
                        .text_color(rgb(MUTED))
                        .child(if extra > 0 && !targets.any() {
                            "扩展设备由桌面控制，可在扩展设备页查看结果。".to_owned()
                        } else if self.data.lighting_note.is_empty() {
                            if (targets.strips || targets.memory) && self.data.lighting_busy() {
                                "LightingService 正在运行，主板和内存将跳过。".to_owned()
                            } else if targets.keyboard && e.keyboard_mode().is_none() {
                                "CHERRY 不支持此灯效，应用时将跳过键盘。".to_owned()
                            } else {
                                "退出桌面或重启服务后会自动应用已保存的灯效。".to_owned()
                            }
                        } else {
                            self.data.lighting_note.clone()
                        }),
                );
        }
        panel
    }
    fn animation(&self, e: Effect, win: &Window) -> f32 {
        if self.picker.is_none() && e.animated() && win.is_window_active() {
            win.request_animation_frame();
        }
        self.started.elapsed().as_secs_f32()
    }

    pub fn effects(&self, w: f32, window: &Window, cx: &mut Context<Self>) -> Div {
        let e = self.lights.shared;
        let t = self.animation(e, window);
        let mut previews = row().gap(px(10.));
        for (i, kind) in DEVICES.iter().enumerate() {
            if self.lights.sync[i] {
                previews = previews.child(
                    col()
                        .flex_1()
                        .gap(px(14.))
                        .items_center()
                        .pt(px(15.))
                        .bg(rgb(PANEL))
                        .child(self.device(i, ((w - 368.) / 6.).min(110.), t))
                        .child(label(
                            if i == 1 && e.keyboard_mode().is_none() {
                                "CHERRY · 跳过"
                            } else {
                                *kind
                            },
                            13.,
                            MUTED,
                        ))
                        .child(self.led(i, t)),
                );
            }
        }
        if self.lights.logitech.sync {
            let preview_w = ((w - 368.) / 6.).min(110.);
            previews = previews.child(
                col()
                    .flex_1()
                    .gap(px(14.))
                    .items_center()
                    .pt(px(15.))
                    .bg(rgb(PANEL))
                    .child(
                        row()
                            .justify_center()
                            .h(px(preview_w))
                            .w_full()
                            .child(self.mini_logitech_keyboard(preview_w * 1.45, t)),
                    )
                    .child(label("PRO X RAPID", 13., MUTED))
                    .child(self.led(3, t)),
            );
        }
        if self.devices.count() == 0
            && !self.lights.sync.contains(&true)
            && !self.lights.logitech.sync
        {
            previews = previews.child(label("尚未选择同步设备", 14., DIM));
        }
        let left = col()
            .flex_1()
            .gap(px(25.))
            .child(heading("基本灯效"))
            .child(self.modes(e, true, cx))
            .child(
                row()
                    .justify_between()
                    .child(heading("同步预览"))
                    .child(link("选择设备", cx, |s| s.page = Page::Sync)),
            )
            .child(previews)
            .when(self.devices.count() != 0 || self.devices.running(), |d| {
                d.child(self.extension_preview(t, cx))
            })
            .when(e.is_gradient(), |d| {
                d.child(div().text_size(px(13.)).text_color(rgb(MUTED)).child(
                    if e.mode == GRADIENT {
                        if self.lights.sync[1] && self.lights.logitech.sync {
                            "每路灯珠与 PRO X RAPID 从 A 排到 B，只有一颗时显示 A。CHERRY 仅支持整盘往返变色。"
                        } else if self.lights.sync[1] {
                            "每路灯珠从 A 排到 B，只有一颗时显示 A。CHERRY 仅支持整盘往返变色。"
                        } else if self.lights.logitech.sync {
                            "每路灯珠与 PRO X RAPID 从左到右从 A 排到 B，只有一颗时显示 A。"
                        } else {
                            "每路灯珠从 A 排到 B，只有一颗时显示 A。"
                        }
                    } else {
                        "整组灯光从 A 渐变到 B，再回到 A。速度控制往返周期。"
                    },
                ))
            });
        col().gap(px(37.)).child(self.tabs(cx)).child(
            row()
                .items_start()
                .gap(px(30.))
                .child(left)
                .child(self.inspector(e, false, true, cx)),
        )
    }

    pub fn keyboard(&self, w: f32, h: f32, window: &Window, cx: &mut Context<Self>) -> Div {
        let l = &self.lights;
        let e = l.keyboard();
        let connected = self.data.cherry_connected();
        let t = if l.per_key {
            0.
        } else {
            self.animation(e, window)
        };
        let pitch = ((w - 62.) / 18.5).min((h - 472.) / 6.45).clamp(32., 54.);
        let mut kb = div()
            .relative()
            .w(px(pitch * 18.5 + 40.))
            .h(px(pitch * 6.45 + 38.))
            .bg(rgb(0x202125))
            .border_1()
            .border_color(rgb(0x55565c))
            .rounded(px(10.))
            .when(!connected, |d| d.opacity(0.6));
        for (i, k) in layout().into_iter().enumerate() {
            let color = l.key_color(i, k.x / 20., t);
            // Keep legends legible even when the LED is dark or turned off.
            let ink = scale(color, 0.55) + 0x717171;
            let key = row()
                .justify_center()
                .absolute()
                .left(px(20. + pitch * k.x))
                .top(px(18. + pitch * k.y))
                .w(px(pitch * k.width - 4.))
                .h(px(pitch - 4.))
                .rounded(px(5.))
                .bg(gradient(0x242428, 0x121216))
                .border_1()
                .border_color(rgb(color))
                .border_b_2()
                .child(label(
                    if k.label == "Space" { "" } else { k.label },
                    if k.label.len() > 3 { 10. } else { 12. },
                    ink,
                ));
            if l.per_key && connected {
                kb = kb.child(
                    key.id(("key", i))
                        .cursor_pointer()
                        .hover(|d| d.border_color(rgb(TEXT)))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.lights.detach();
                            s.lights.paint(&[i]);
                            cx.notify()
                        })),
                );
            } else {
                kb = kb.child(key);
            }
        }
        kb = kb.child(
            div()
                .absolute()
                .left(px(pitch * 15.5 + 24.))
                .top(px(pitch * 3.7 + 17.))
                .child(bold("•  CHERRY", 12.)),
        );
        let running = self.data.cherry_running;
        let can_apply = connected || !self.data.service_running() || running;
        let mut actions = row().justify_between().child(heading(if l.per_key {
            "逐键配色"
        } else {
            "基本灯效"
        }));
        if l.per_key || running || e.keyboard_mode().is_some() {
            actions = actions.child(
                btn_enabled(
                    if !self.data.service_running() {
                        "前往服务设置"
                    } else if running {
                        "停止发送"
                    } else {
                        "应用到键盘"
                    },
                    can_apply,
                    cx,
                    move |s| {
                        if !s.data.service_running() {
                            s.page = Page::Settings;
                        } else if !s.smoke && (s.data.cherry_running || s.data.cherry_connected()) {
                            let cfg = s.lights.cherry_current_config();
                            if s.data.apply_cherry_lighting(cfg.clone()) {
                                s.lights.detach();
                                s.lights.expect_cherry_save(cfg);
                            }
                        }
                    },
                )
                .border_color(rgb(RED)),
            );
        }
        let mut left = col().flex_1().gap(px(16.)).child(actions);
        if l.per_key {
            left = left
                .child(label(
                    format!(
                        "已上色 {} / 87 键 · 独立保存草稿，不影响主板与内存同步",
                        l.paint.iter().flatten().count()
                    ),
                    13.,
                    MUTED,
                ))
                .child(
                    row()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(btn_enabled("WASD", connected, cx, |s| {
                            s.lights.detach();
                            s.lights.paint(&group_keys(&["W", "A", "S", "D"]))
                        }))
                        .child(btn_enabled("方向键", connected, cx, |s| {
                            s.lights.detach();
                            s.lights.paint(&group_keys(&["↑", "↓", "←", "→"]))
                        }))
                        .child(btn_enabled("全部", connected, cx, |s| {
                            s.lights.detach();
                            s.lights.paint(&(0..87).collect::<Vec<_>>())
                        }))
                        .child(btn_enabled("撤销", connected, cx, |s| {
                            if let Some(p) = s.lights.undo.pop() {
                                s.lights.paint = p;
                                s.lights.cherry_dirty = true;
                                s.lights.cherry_pending_save = None;
                            }
                        }))
                        .child(btn_enabled("清空", connected, cx, |s| {
                            s.lights.detach();
                            s.lights.paint(&[])
                        })),
                );
        } else {
            left = left.child(self.modes(e, connected, cx));
        }

        let hint = if !connected {
            "CHERRY MX 1.1 TKL 已断开连接，页面设置已暂停；重新插入后将自动同步状态。"
        } else if self.data.cherry_config_save_failed {
            "键盘独立配置未保存到磁盘，重启后可能无法保留逐键草稿。"
        } else if !l.per_key && !running && e.keyboard_mode().is_none() {
            "键盘不支持当前同步灯效。选择渐变可使用整盘往返变色。"
        } else if !self.data.cherry_note.is_empty() {
            &self.data.cherry_note
        } else if l.sync[1] {
            "当前跟随同步灯效；编辑或点击「应用到键盘」将独立下发，不影响其他设备。"
        } else {
            "独立配色 · 不干扰主板 ARGB 与内存同步，打开页面自动同步硬件状态。"
        };
        left = left
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(if !connected || self.data.cherry_config_save_failed {
                        0xffc48a
                    } else {
                        MUTED
                    }))
                    .child(hint.to_owned()),
            )
            .when(
                connected && self.data.cherry_hw.is_some_and(|hw| hw.lights_off),
                |d| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(0xffc48a))
                            .child("检测到键盘硬件背光开关已关闭，请先通过键盘快捷键开启背光。"),
                    )
                },
            );

        let hw_summary = if connected {
            match self.data.cherry_hw {
                Some(hw) => {
                    let mode = cherry_hw_mode_name(hw.effect_id);
                    if hw.lights_off {
                        format!(" · {mode} · 硬件背光已关闭")
                    } else {
                        format!(" · {mode} · 亮度档 {}/4", hw.brightness_level.min(4))
                    }
                }
                None => String::new(),
            }
        } else {
            String::new()
        };
        let follow = if connected {
            tap("follow", cx, |s| s.lights.toggle(1))
        } else {
            row().id("follow").opacity(0.45)
        };
        let whole_tab = tab_enabled("整盘灯效", !l.per_key, connected, cx, |s| {
            if s.lights.per_key {
                s.lights.per_key = false;
                s.lights.cherry_dirty = true;
                s.lights.cherry_pending_save = None;
            }
        });
        let per_key_tab = tab_enabled("逐键配色", l.per_key, connected, cx, |s| {
            s.lights.detach();
            s.lights.per_key = true;
        });
        col()
            .gap(px(21.))
            .child(
                row()
                    .justify_between()
                    .child(page_title("CHERRY MX 1.1 TKL"))
                    .child(
                        row()
                            .gap(px(19.))
                            .child(link("同步设备", cx, |s| s.page = Page::Sync))
                            .child(
                                follow.gap(px(10.)).child("参与灯效同步").child(
                                    row()
                                        .w(px(43.))
                                        .h(px(21.))
                                        .px(px(3.))
                                        .bg(rgb(LINE))
                                        .rounded(px(3.))
                                        .when(l.sync[1], |d| d.justify_end())
                                        .child(
                                            div()
                                                .size(px(15.))
                                                .rounded(px(2.))
                                                .bg(rgb(if l.sync[1] { RED } else { DIM })),
                                        ),
                                ),
                            ),
                    ),
            )
            .child(
                row()
                    .child(whole_tab)
                    .child(per_key_tab)
                    .child(div().flex_1())
                    .child(label(
                        format!(
                            "{} · HID 直连 · 87 键{hw_summary}",
                            if connected { "已连接" } else { "未连接" }
                        ),
                        13.,
                        if connected { DIM } else { 0xffc48a },
                    )),
            )
            .child(row().justify_center().py(px(7.)).child(kb))
            .child(
                row()
                    .items_start()
                    .gap(px(34.))
                    .pt(px(18.))
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(left)
                    .child(self.inspector(e, l.per_key, connected, cx)),
            )
    }

    pub fn logitech_keyboard(
        &self,
        w: f32,
        h: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let l = &self.lights;
        let ll = &l.logitech;
        let e = l.logitech_effect();
        let connected = self.data.logitech_connected();
        let t = if ll.per_key {
            0.
        } else {
            self.animation(e, window)
        };
        let pitch = ((w - 62.) / 18.5).min((h - 492.) / 7.85).clamp(28., 50.);
        let deck_w = pitch * 18.5 + 40.;
        let deck_h = pitch * 7.85 + 36.;
        let round_size = pitch * 0.80 - 2.;
        let round_icon_size = (round_size * 0.56).clamp(11., 18.);
        let mut kb = div()
            .relative()
            .w(px(deck_w))
            .h(px(deck_h))
            .bg(rgb(0x202125))
            .border_1()
            .border_color(rgb(0x55565c))
            .rounded(px(10.))
            .when(!connected, |d| d.opacity(0.6))
            // Recessed metallic key deck plate below the top control bar
            .child(
                div()
                    .absolute()
                    .left(px(12.))
                    .top(px(16. + pitch * 1.24))
                    .w(px(deck_w - 24.))
                    .h(px(deck_h - (16. + pitch * 1.24) - 10.))
                    .rounded(px(6.))
                    .bg(rgb(0x18191d))
                    .border_1()
                    .border_color(rgb(0x36373d)),
            )
            // Top-left G badge (non-lit physical mark)
            .child(
                div()
                    .absolute()
                    .left(px(20. + pitch * 0.25))
                    .top(px(14. + pitch * 0.14))
                    .child(
                        label("G", (pitch * 0.56).clamp(15., 24.), 0x5c5d65)
                            .font_weight(FontWeight::BOLD),
                    ),
            )
            // First top round button: Game Mode (non-lit, non-clickable)
            .child(
                row()
                    .justify_center()
                    .absolute()
                    .left(px(20. + pitch * 4.15))
                    .top(px(16. + pitch * 0.05))
                    .size(px(round_size))
                    .rounded_full()
                    .bg(rgb(0x1a1b1f))
                    .border_1()
                    .border_color(rgb(0x41424a))
                    .child(icon("game_mode", round_icon_size, 0x62636c)),
            )
            // Center CAPS LOCK hardware indicator (non-RGB), bottom-aligned with top round buttons
            .child(
                col()
                    .items_center()
                    .justify_end()
                    .gap(px(3.))
                    .absolute()
                    .left(px(20. + pitch * 8.9))
                    .top(px(16. + pitch * 0.05))
                    .w(px(pitch * 1.65))
                    .h(px(round_size))
                    .child(div().size(px(4.)).rounded_full().bg(rgb(0x55565e)))
                    .child(
                        div()
                            .text_size(px(8.5))
                            .line_height(px(10.))
                            .text_color(rgb(0x6c6d76))
                            .whitespace_nowrap()
                            .child("CAPS LOCK"),
                    ),
            )
            // Top-right black volume roller (non-lit mechanical wheel)
            .child(
                row()
                    .justify_around()
                    .px(px(4.))
                    .absolute()
                    .left(px(20. + pitch * 15.75))
                    .top(px(16. + pitch * 0.15))
                    .w(px(pitch * 2.35))
                    .h(px(pitch * 0.56))
                    .rounded(px(5.))
                    .bg(gradient(0x2a2b30, 0x141518))
                    .border_1()
                    .border_color(rgb(0x4d4e56))
                    .children(
                        (0..7).map(|_| div().w(px(1.5)).h(px(pitch * 0.34)).bg(rgb(0x3a3b42))),
                    ),
            );

        for (i, k) in PRO_X_RAPID_LAYOUT.iter().enumerate() {
            let color = l.logitech_key_color(i, t);
            let ink = scale(color, 0.55) + 0x717171;
            let key_w = if k.round {
                round_size
            } else {
                pitch * k.width - 4.
            };
            let key_h = if k.round { round_size } else { pitch - 4. };
            let font_size = if k.label.len() > 3 { 10. } else { 12. };
            let mut key = row()
                .justify_center()
                .absolute()
                .left(px(20. + pitch * k.x))
                .top(px(16. + pitch * k.y))
                .w(px(key_w))
                .h(px(key_h))
                .bg(gradient(0x242428, 0x121216))
                .border_1()
                .border_color(rgb(color));
            key = if let Some(svg_id) = logitech_top_icon(i) {
                key.child(icon(svg_id, round_icon_size, ink))
            } else {
                key.child(label(
                    if k.label == "Space" { "" } else { k.label },
                    font_size,
                    ink,
                ))
            };
            key = if k.round {
                key.rounded_full()
            } else {
                key.rounded(px(5.)).border_b_2()
            };
            if ll.per_key && connected {
                kb = kb.child(
                    key.id(("logi-key", i))
                        .cursor_pointer()
                        .hover(|d| d.border_color(rgb(TEXT)))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.lights.detach_logitech();
                            s.lights.logitech.paint(&[i]);
                            cx.notify()
                        })),
                );
            } else {
                kb = kb.child(key);
            }
        }

        let running = self.data.logitech_running;
        let can_apply = connected || !self.data.service_running() || running;
        let actions = row()
            .justify_between()
            .gap(px(10.))
            .child(heading(if ll.per_key {
                "逐键配色"
            } else {
                "基本灯效"
            }))
            .child(
                row()
                    .gap(px(8.))
                    .when(self.data.service_running(), |r| {
                        r.child(btn_enabled("恢复板载灯效", connected, cx, |s| {
                            if !s.smoke
                                && s.data.logitech_connected()
                                && s.data.release_logitech_lighting()
                            {
                                s.lights.detach_logitech();
                                s.lights.expect_logitech_release();
                            }
                        }))
                    })
                    .child(
                        btn_enabled(
                            if !self.data.service_running() {
                                "前往服务设置"
                            } else if running {
                                "停止发送"
                            } else {
                                "应用到键盘"
                            },
                            can_apply,
                            cx,
                            move |s| {
                                if !s.data.service_running() {
                                    s.page = Page::Settings;
                                } else if !s.smoke
                                    && (s.data.logitech_running || s.data.logitech_connected())
                                {
                                    let cfg = s.lights.logitech.current_config(s.lights.shared);
                                    if s.data.apply_logitech_lighting(cfg.clone()) {
                                        s.lights.detach_logitech();
                                        s.lights.expect_logitech_save(cfg);
                                    }
                                }
                            },
                        )
                        .border_color(rgb(RED)),
                    ),
            );

        let mut left = col().flex_1().gap(px(16.)).child(actions);
        if ll.per_key {
            left = left
                .child(label(
                    format!(
                        "已上色 {} / {} 键 · 独立保存，不影响主板与内存同步",
                        ll.paint.iter().flatten().count(),
                        PRO_X_RAPID_KEYS
                    ),
                    13.,
                    MUTED,
                ))
                .child(
                    row()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(btn_enabled("WASD", connected, cx, |s| {
                            s.lights.detach_logitech();
                            s.lights
                                .logitech
                                .paint(&logitech_group_keys(&["W", "A", "S", "D"]))
                        }))
                        .child(btn_enabled("方向键", connected, cx, |s| {
                            s.lights.detach_logitech();
                            s.lights
                                .logitech
                                .paint(&logitech_group_keys(&["↑", "↓", "←", "→"]))
                        }))
                        .child(btn_enabled("顶部功能键", connected, cx, |s| {
                            s.lights.detach_logitech();
                            s.lights.logitech.paint(&[0, 1, 2, 3, 4])
                        }))
                        .child(btn_enabled("全部", connected, cx, |s| {
                            s.lights.detach_logitech();
                            s.lights
                                .logitech
                                .paint(&(0..PRO_X_RAPID_KEYS).collect::<Vec<_>>())
                        }))
                        .child(btn_enabled("撤销", connected, cx, |s| {
                            if let Some(p) = s.lights.logitech.undo.pop() {
                                s.lights.logitech.paint = p;
                                s.lights.logitech.dirty = true;
                                s.lights.logitech.pending_save = None;
                                s.lights.logitech.pending_release = false;
                            }
                        }))
                        .child(btn_enabled("清空", connected, cx, |s| {
                            s.lights.detach_logitech();
                            s.lights.logitech.paint(&[])
                        })),
                );
        } else {
            left = left.child(self.modes(e, connected, cx));
        }

        let hint = if !connected {
            "PRO X TKL RAPID 已断开连接，页面设置已暂停；重新插入后将自动同步状态并恢复灯效。"
        } else if self.data.logitech_config_save_failed {
            "键盘独立配置未保存到磁盘，重启服务后可能恢复旧配置。"
        } else if !self.data.logitech_note.is_empty() {
            &self.data.logitech_note
        } else if ll.sync {
            "当前跟随同步灯效；编辑或点击「应用到键盘」将独立保存，不影响其他设备。"
        } else {
            "独立配色 · 单独保存，不干扰主板 ARGB 与内存同步，拔插重连与服务重启后自动恢复。"
        };
        left = left
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(
                        if !connected || self.data.logitech_config_save_failed {
                            0xffc48a
                        } else {
                            MUTED
                        },
                    ))
                    .child(hint.to_owned()),
            )
            .when(
                connected
                    && self
                        .data
                        .logitech_hw
                        .is_some_and(|hw| hw.hardware_brightness == Some(0)),
                |d| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(0xffc48a))
                            .child("检测到键盘硬件亮度为 0%，可按键盘顶部亮度键调高背光。"),
                    )
                },
            )
            .when(connected && self.data.ghub_busy(), |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(0xffc48a))
                        .child("检测到 Logitech G HUB 服务正在运行，若灯效被覆盖请先退出 G HUB。"),
                )
            })
            .when(connected && self.data.dynamic_lighting_busy(), |d| {
                d.child(
                    row()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.))
                                .text_color(rgb(0xffc48a))
                                .child("检测到 Windows 动态光效已开启（Logitech LampArray 服务运行中），重启或登录后可能覆盖键盘灯效。"),
                        )
                        .child(link_id(
                            "open-dl-settings-logitech",
                            "打开动态光效设置",
                            cx,
                            |s| s.data.open_dynamic_lighting_settings(),
                        )),
                )
            });

        let logi_in_sync = ll.sync
            && (l.synced_config.is_some_and(|c| c.targets.logitech)
                || l.pending_sync.is_some_and(|c| c.targets.logitech));
        let hw_summary = if connected {
            match self.data.logitech_hw {
                Some(hw) => {
                    let mode = if !hw.sw_controlled {
                        "板载灯效"
                    } else if logi_in_sync {
                        "软件接管（同步）"
                    } else if self.data.logitech_running || ll.saved_config.is_some() {
                        "软件接管（独立）"
                    } else {
                        "软件接管"
                    };
                    match hw.hardware_brightness {
                        Some(b) => format!(" · {mode} · 硬件亮度 {b}%"),
                        None => format!(" · {mode}"),
                    }
                }
                None => String::new(),
            }
        } else {
            String::new()
        };
        let follow = if connected {
            tap("logi-follow", cx, |s| s.lights.toggle_logitech())
        } else {
            row().id("logi-follow").opacity(0.45)
        };
        let whole_tab = tab_enabled("整盘灯效", !ll.per_key, connected, cx, |s| {
            if s.lights.logitech.per_key {
                s.lights.logitech.per_key = false;
                s.lights.logitech.dirty = true;
                s.lights.logitech.pending_save = None;
                s.lights.logitech.pending_release = false;
            }
        });
        let per_key_tab = tab_enabled("逐键配色", ll.per_key, connected, cx, |s| {
            s.lights.detach_logitech();
            s.lights.logitech.per_key = true;
        });

        col()
            .gap(px(21.))
            .child(
                row()
                    .justify_between()
                    .child(page_title("Logitech PRO X TKL RAPID"))
                    .child(
                        row()
                            .gap(px(19.))
                            .child(link("同步设备", cx, |s| s.page = Page::Sync))
                            .child(
                                follow.gap(px(10.)).child("参与灯效同步").child(
                                    row()
                                        .w(px(43.))
                                        .h(px(21.))
                                        .px(px(3.))
                                        .bg(rgb(LINE))
                                        .rounded(px(3.))
                                        .when(ll.sync, |d| d.justify_end())
                                        .child(
                                            div()
                                                .size(px(15.))
                                                .rounded(px(2.))
                                                .bg(rgb(if ll.sync { RED } else { DIM })),
                                        ),
                                ),
                            ),
                    ),
            )
            .child(
                row()
                    .child(whole_tab)
                    .child(per_key_tab)
                    .child(div().flex_1())
                    .child(label(
                        format!(
                            "{} · HID++ 直连 · {} 发光键{hw_summary}",
                            if connected { "已连接" } else { "未连接" },
                            PRO_X_RAPID_KEYS
                        ),
                        13.,
                        if connected { DIM } else { 0xffc48a },
                    )),
            )
            .child(row().justify_center().py(px(7.)).child(kb))
            .child(
                row()
                    .items_start()
                    .gap(px(34.))
                    .pt(px(18.))
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(left)
                    .child(self.inspector(e, ll.per_key, connected, cx)),
            )
    }
}
fn logitech_group_keys(names: &[&str]) -> Vec<usize> {
    PRO_X_RAPID_LAYOUT
        .iter()
        .enumerate()
        .filter_map(|(i, k)| names.contains(&k.label).then_some(i))
        .collect()
}
fn group_keys(names: &[&str]) -> Vec<usize> {
    layout()
        .iter()
        .enumerate()
        .filter_map(|(i, k)| names.contains(&k.label).then_some(i))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn effects_keep_selected_devices_through_apply_and_service_replies() {
        let inventory = Ok(vec![mdc_core::probe::HidInterface {
            device: "ASUS Aura",
            vid_pid: "0B05:19AF".into(),
            usage_page: "0xFF72".into(),
            usage: "0x00A1".into(),
        }]);
        let ready = [
            DeviceStatus::Ready,
            DeviceStatus::Unavailable,
            DeviceStatus::Ready,
        ];
        let mut lights = Lights::default();
        lights.update_device_selection(
            Page::Sync,
            Some(&inventory),
            None,
            ready,
            DeviceStatus::Unavailable,
        );
        assert_eq!(lights.sync, [true, false, true]);
        let selection = lights.sync;
        let visible = lights.visible;
        let connected = lights.connected;
        for state in [
            DeviceStatus::Pending,
            DeviceStatus::Unknown,
            DeviceStatus::Failed,
            DeviceStatus::Unavailable,
            DeviceStatus::Skipped,
            DeviceStatus::Verified,
        ] {
            // Even changed inventory cannot replace the previous page's choice.
            lights.update_device_selection(
                Page::Effects,
                Some(&Ok(vec![])),
                None,
                [state; 3],
                state,
            );
            assert_eq!(lights.sync, selection);
            assert_eq!(lights.visible, visible);
            assert_eq!(lights.connected, connected);
        }
        // Returning to device selection immediately uses the latest cached data.
        lights.update_device_selection(
            Page::Sync,
            Some(&inventory),
            None,
            [DeviceStatus::Unavailable; 3],
            DeviceStatus::Unavailable,
        );
        assert_eq!(lights.sync, [false; 3]);
        lights.update_device_selection(
            Page::Sync,
            Some(&inventory),
            None,
            ready,
            DeviceStatus::Unavailable,
        );
        assert_eq!(lights.sync, selection);
        lights.toggle(2);
        lights.update_device_selection(
            Page::Effects,
            Some(&inventory),
            None,
            ready,
            DeviceStatus::Unavailable,
        );
        lights.update_device_selection(
            Page::Sync,
            Some(&inventory),
            None,
            ready,
            DeviceStatus::Unavailable,
        );
        assert_eq!(lights.sync, [true, false, false]);
    }
    #[test]
    fn service_results_replace_inventory_labels_and_missing_keyboards_are_unselected() {
        assert_eq!(
            device_status(DeviceStatus::Verified, "待服务验证"),
            "已验证"
        );
        assert_eq!(device_status(DeviceStatus::Failed, "已连接"), "未完成");
        assert_eq!(
            device_status(DeviceStatus::Unknown, "待服务验证"),
            "待服务验证"
        );
        let inventory = Ok(vec![mdc_core::probe::HidInterface {
            device: "ASUS Aura",
            vid_pid: "0B05:19AF".into(),
            usage_page: "0xFF72".into(),
            usage: "0x00A1".into(),
        }]);
        let mut lights = Lights::default();
        lights.refresh_devices(
            Some(&inventory),
            None,
            [DeviceStatus::Unknown; 3],
            DeviceStatus::Unknown,
        );
        assert_eq!(lights.sync, [true, false, false]);
        assert_eq!(lights.visible, [true, false, true]);
        let states = [
            DeviceStatus::Ready,
            DeviceStatus::Unavailable,
            DeviceStatus::Ready,
        ];
        lights.toggle(0);
        lights.refresh_devices(Some(&inventory), None, states, DeviceStatus::Unavailable);
        assert_eq!(lights.sync, [false, false, true]);
        lights.toggle(0);
        lights.refresh_devices(Some(&inventory), None, states, DeviceStatus::Unavailable);
        assert_eq!(lights.sync, [true, false, true]);
        assert_eq!(device_status(states[2], "待检测"), "已连接");
        lights.toggle(2);
        lights.refresh_devices(Some(&inventory), None, states, DeviceStatus::Unavailable);
        assert_eq!(lights.sync, [true, false, false]);
        lights.select_all();
        assert_eq!(lights.sync, [true, false, true]);
        lights.select_all();
        lights.refresh_devices(Some(&inventory), None, states, DeviceStatus::Unavailable);
        assert_eq!(lights.sync, [false; 3]);
    }
    #[test]
    fn solid_default_has_no_animation_or_dimming() {
        let e = Effect::default();
        assert!(!e.animated());
        assert_eq!(e.hardware_color(0., 0.), 0xff4400);
        assert_eq!(e.hardware_color(1., 65.), 0xff4400);
        assert_eq!(Lights::default().sync, [false; 3]);
    }

    #[test]
    fn unknown_detection_stays_visible_but_is_never_selected_by_default() {
        let mut lights = Lights::default();
        lights.refresh_devices(
            Some(&Err("enumeration failed".into())),
            None,
            [DeviceStatus::Unknown; 3],
            DeviceStatus::Unknown,
        );
        assert_eq!(lights.visible, [true; 3]);
        assert_eq!(lights.sync, [false; 3]);
        lights.select_all();
        assert_eq!(lights.sync, [false; 3]);
        lights.refresh_devices(
            Some(&Ok(vec![])),
            None,
            [DeviceStatus::Unknown; 3],
            DeviceStatus::Unknown,
        );
        assert!(!lights.visible[1]);
        assert!(!lights.sync[1]);
        assert!(!lights.logitech.visible);
        assert!(!lights.logitech.sync);
    }
    #[test]
    fn gradient_endpoints_are_independent_and_keyboard_edits_are_local() {
        let mut lights = Lights::default();
        lights.sync[1] = true;
        lights.shared.mode = GRADIENT;
        lights.set_color(Page::Effects, 0x112233);
        lights.edit_b = true;
        lights.set_color(Page::Effects, 0xaabbcc);
        assert_eq!(lights.shared.mode, GRADIENT);
        assert_eq!(preview(lights.shared, 0., 0.), 0x112233);
        assert_eq!(preview(lights.shared, 1., 0.), 0xaabbcc);
        assert_eq!(lights.key_color(0, 0., 0.), LINE);
        lights.set_color(Page::Keyboard, 0x445566);
        assert_eq!(lights.keyboard().mode, CROSSFADE);
        assert_eq!(lights.keyboard().color_b(), 0x445566);
        assert_eq!(lights.shared.color_b(), 0xaabbcc);
        lights.per_key = true;
        lights.set_color(Page::Keyboard, 0xffffff);
        lights.paint(&[0]);
        assert_eq!(lights.paint[0], Some(0xffffff));
        assert_eq!(lights.keyboard().color_b(), 0x445566);
    }
    #[test]
    fn per_key_canvas_scales_painted_keys_and_turns_the_rest_off() {
        let mut lights = Lights::default();
        lights.detach();
        lights.per_key = true;
        lights.local.brightness = 50;
        lights.local.color = 0x804020;
        let wasd = group_keys(&["W", "A", "S", "D"]);
        assert_eq!(wasd, [35, 51, 52, 53]);
        assert_eq!(group_keys(&["↑", "←", "↓", "→"]), [75, 84, 85, 86]);
        lights.paint(&wasd);
        let colors = lights.key_colors();
        for (i, color) in colors.into_iter().enumerate() {
            assert_eq!(color, if wasd.contains(&i) { 0x402010 } else { 0 });
        }
        lights.paint(&[]);
        assert_eq!(lights.key_colors(), [0; TKL_KEYS]);
    }

    #[test]
    fn tkl_is_complete() {
        let keys = layout();
        assert_eq!(keys.len(), 87);
        assert!(keys.iter().all(|k| k.x + k.width <= 18.5));
        assert_eq!(group_keys(&["W", "A", "S", "D"]).len(), 4);
    }
    #[test]
    fn custom_edits_do_not_overwrite_sync() {
        let mut lights = Lights::default();
        lights.sync[1] = true;
        lights.shared.color = 0x123456;
        lights.detach();
        lights.paint(&[2]);
        assert!(!lights.sync[1]);
        assert_eq!(lights.paint[2], Some(0x123456));
        assert_eq!(lights.undo[0][2], None);
    }

    #[test]
    fn service_config_hydrates_once_and_confirms_dirty_only_on_matching_sync() {
        let cfg = LightingConfig {
            targets: Targets {
                keyboard: false,
                logitech: false,
                memory: true,
                strips: true,
                header: 2,
                leds: 30,
            },
            effect: Effect {
                mode: CROSSFADE,
                color: 0x00b8ff,
                end_color: Some(0xff4400),
                brightness: 75,
                speed: 40,
            },
        };
        let mut lights = Lights::default();
        lights.sync_from_service(Some(cfg));
        assert_eq!(lights.sync, [true, false, true]);
        assert_eq!(lights.header, 2);
        assert_eq!(lights.leds, 30);
        assert_eq!(lights.shared, cfg.effect);

        // Local edits must survive subsequent status polls carrying the old saved config.
        lights.set_color(Page::Effects, 0x112233);
        lights.set_leds(42);
        lights.sync_from_service(Some(cfg));
        assert_eq!(lights.shared.color, 0x112233);
        assert_eq!(lights.leds, 42);

        // Queueing a sync apply keeps dirty=true until the service echoes the matching config.
        // A stale poll or rejected apply (old config) must not clear dirty or revert edits.
        let expected = LightingConfig {
            targets: lights.sync_targets(),
            effect: lights.shared.normalized(),
        };
        lights.expect_sync(expected);
        lights.sync_from_service(Some(cfg));
        assert!(lights.dirty);
        assert_eq!(lights.shared.color, 0x112233);
        assert_eq!(lights.leds, 42);

        // Another local edit before service confirmation invalidates pending_sync so the
        // older in-flight reply still cannot clear dirty.
        lights.set_color(Page::Effects, 0x223344);
        lights.sync_from_service(Some(expected));
        assert!(lights.dirty);
        assert_eq!(lights.shared.color, 0x223344);

        // Once the matching sync config is confirmed by the service, dirty clears.
        let latest = LightingConfig {
            targets: lights.sync_targets(),
            effect: lights.shared.normalized(),
        };
        lights.expect_sync(latest);
        lights.sync_from_service(Some(latest));
        assert!(!lights.dirty);
        assert_eq!(lights.synced_config, Some(latest));

        // Keyboard-only sync config (leds = 0) must keep a valid non-zero strip length.
        let kb_only = LightingConfig {
            targets: Targets {
                keyboard: true,
                logitech: false,
                memory: false,
                strips: false,
                header: 0,
                leds: 0,
            },
            effect: Effect::default(),
        };
        lights.sync_from_service(Some(kb_only));
        assert_eq!(lights.sync, [false, true, false]);
        assert_eq!(lights.leds, 42);
    }

    #[test]
    fn logitech_supports_independent_config_gradient_and_92_key_painting() {
        let inventory = Ok(vec![mdc_core::probe::HidInterface {
            device: "Logitech PRO X TKL RAPID",
            vid_pid: "046D:C35B".into(),
            usage_page: "0xFF00".into(),
            usage: "0x0002".into(),
        }]);
        let mut lights = Lights::default();
        // Hydrating a saved standalone config keeps Logitech out of sync by default.
        let mut paint = vec![None; PRO_X_RAPID_KEYS];
        paint[0] = Some(0x00ff00);
        let saved = LogitechConfig::PerKey {
            paint: paint.clone(),
            brightness: 60,
        };
        lights.sync_logitech_from_service(Some(saved.clone()));
        lights.update_device_selection(
            Page::Home,
            Some(&inventory),
            None,
            [DeviceStatus::Unavailable; 3],
            DeviceStatus::Ready,
        );
        assert!(lights.logitech_visible());
        assert!(!lights.logitech_synced());
        assert!(lights.logitech.per_key);
        assert_eq!(lights.logitech.paint[0], Some(0x00ff00));

        // Enabling sync and then editing Logitech detaches it cleanly without downgrading GRADIENT.
        lights.toggle_logitech();
        assert!(lights.logitech_synced());
        assert!(!lights.logitech.per_key);
        lights.shared.mode = GRADIENT;
        lights.shared.color = 0xff0000;
        lights.shared.end_color = Some(0x0000ff);
        lights.edit_b = true;
        lights.set_color(Page::Logitech, 0x00ff00);
        assert!(!lights.logitech_synced());
        assert_eq!(lights.logitech_effect().mode, GRADIENT);
        assert_eq!(lights.logitech_effect().color_b(), 0x00ff00);
        assert_eq!(lights.shared.color_b(), 0x0000ff);

        // WASD & arrow groups resolve cleanly on the 92-key layout.
        assert_eq!(logitech_group_keys(&["W", "A", "S", "D"]).len(), 4);
        assert_eq!(logitech_group_keys(&["↑", "↓", "←", "→"]).len(), 4);
    }

    #[test]
    fn sync_visibility_defaults_and_status_labels_follow_hardware_rules() {
        // Never show the ambiguous "已发送" label on sync device cards.
        assert_eq!(device_status(DeviceStatus::Sent, "已连接"), "已连接");
        assert_eq!(
            peripheral_sync_status(DeviceStatus::Sent, "已连接", false, false),
            "已连接"
        );
        assert_eq!(
            peripheral_sync_status(DeviceStatus::Sent, "已连接", false, true),
            "独立灯效"
        );
        assert_eq!(
            peripheral_sync_status(DeviceStatus::Playing, "已连接", true, false),
            "同步播放中"
        );

        let aura_and_logi = Ok(vec![
            mdc_core::probe::HidInterface {
                device: "ASUS Aura",
                vid_pid: "0B05:19AF".into(),
                usage_page: "0xFF72".into(),
                usage: "0x00A1".into(),
            },
            mdc_core::probe::HidInterface {
                device: "Logitech PRO X TKL RAPID",
                vid_pid: "046D:C35B".into(),
                usage_page: "0xFF00".into(),
                usage: "0x0002".into(),
            },
        ]);
        let mut lights = Lights::default();
        // Memory without RGB support is hidden; connected & unconfigured Logitech auto-selects.
        lights.update_device_selection(
            Page::Sync,
            Some(&aura_and_logi),
            Some(false),
            [
                DeviceStatus::Ready,
                DeviceStatus::Unavailable,
                DeviceStatus::Unavailable,
            ],
            DeviceStatus::Ready,
        );
        assert_eq!(lights.visible, [true, false, false]);
        assert_eq!(lights.sync, [true, false, false]);
        assert!(lights.logitech_visible());
        assert!(lights.logitech_synced());

        // Supported RGB memory becomes visible and default-selected when ready.
        lights.update_device_selection(
            Page::Sync,
            Some(&aura_and_logi),
            Some(true),
            [
                DeviceStatus::Ready,
                DeviceStatus::Unavailable,
                DeviceStatus::Ready,
            ],
            DeviceStatus::Ready,
        );
        assert_eq!(lights.visible, [true, false, true]);
        assert_eq!(lights.sync, [true, false, true]);

        // Unreachable Logitech (e.g. communication failure) stays visible while plugged in,
        // but must not be auto-selected.
        lights.update_device_selection(
            Page::Sync,
            Some(&aura_and_logi),
            Some(true),
            [
                DeviceStatus::Ready,
                DeviceStatus::Unavailable,
                DeviceStatus::Ready,
            ],
            DeviceStatus::Failed,
        );
        assert!(lights.logitech_visible());
        assert!(!lights.logitech_synced());

        // Independent Logitech config also prevents default selection.
        lights.sync_logitech_from_service(Some(LogitechConfig::Effect(Effect::default())));
        lights.update_device_selection(
            Page::Sync,
            Some(&aura_and_logi),
            Some(true),
            [
                DeviceStatus::Ready,
                DeviceStatus::Unavailable,
                DeviceStatus::Ready,
            ],
            DeviceStatus::Ready,
        );
        assert!(lights.logitech_visible());
        assert!(!lights.logitech_synced());

        // Clearing standalone config (e.g. after release to onboard) clears saved_config.
        lights.sync_logitech_from_service(None);
        assert!(lights.logitech.saved_config.is_none());

        // Live service watcher Unavailable hides Logitech immediately even with stale inventory.
        lights.update_device_selection(
            Page::Sync,
            Some(&aura_and_logi),
            Some(false),
            [
                DeviceStatus::Unavailable,
                DeviceStatus::Unavailable,
                DeviceStatus::Unavailable,
            ],
            DeviceStatus::Unavailable,
        );
        assert!(!lights.logitech_visible());
        assert!(!lights.logitech_synced());

        // Live service watcher Ready after replug shows Logitech immediately even before 10s probe updates.
        lights.update_device_selection(
            Page::Sync,
            Some(&Ok(vec![])),
            Some(false),
            [
                DeviceStatus::Unavailable,
                DeviceStatus::Unavailable,
                DeviceStatus::Unavailable,
            ],
            DeviceStatus::Ready,
        );
        assert!(lights.logitech_visible());
        assert!(lights.logitech_synced());

        // Without a running service (Unknown), empty inventory hides Logitech.
        lights.update_device_selection(
            Page::Sync,
            Some(&Ok(vec![])),
            Some(false),
            [DeviceStatus::Unknown; 3],
            DeviceStatus::Unknown,
        );
        assert!(!lights.logitech_visible());
        assert!(!lights.logitech_synced());

        // All 5 illuminated top circular buttons and Game Mode resolve to SVG icons.
        let assets = assets::Icons;
        assert!(
            gpui::AssetSource::load(&assets, "game_mode")
                .unwrap()
                .is_some()
        );
        for i in 0..5 {
            let name = logitech_top_icon(i).expect("top round key should use an SVG icon");
            assert!(
                gpui::AssetSource::load(&assets, name).unwrap().is_some(),
                "missing SVG icon asset `{name}`"
            );
        }
        assert!(logitech_top_icon(5).is_none());
    }

    #[test]
    fn cherry_hardware_settings_sync_respects_local_edits_and_standalone_config() {
        let hw_solid = KeyboardSettings {
            effect_id: 3,
            brightness_level: 3,
            delay_level: 1,
            rgb: 0x00b8ff,
            lights_off: false,
        };
        let mut lights = Lights::default();
        // Idle & clean CHERRY automatically mirrors hardware settings into local preview.
        lights.sync_cherry_from_service(None, Some(hw_solid));
        assert_eq!(lights.local.mode, 0);
        assert_eq!(lights.local.color, 0x00b8ff);
        assert_eq!(lights.local.brightness, 75);
        assert_eq!(lights.local.speed, 75);

        // Local edits are never overwritten by subsequent hardware polls.
        lights.set_color(Page::Keyboard, 0x112233);
        assert!(lights.cherry_dirty);
        lights.sync_cherry_from_service(
            None,
            Some(KeyboardSettings {
                effect_id: 3,
                brightness_level: 4,
                delay_level: 2,
                rgb: 0xff0000,
                lights_off: false,
            }),
        );
        assert_eq!(lights.local.color, 0x112233);

        // Saved independent CHERRY config keeps CHERRY unchecked by default on Sync page.
        let cherry_inv = Ok(vec![mdc_core::probe::HidInterface {
            device: "CHERRY",
            vid_pid: "046A:01BC".into(),
            usage_page: "0xFF1C".into(),
            usage: "0x0092".into(),
        }]);
        let mut lights2 = Lights::default();
        let mut paint = vec![None; TKL_KEYS];
        paint[0] = Some(0xff4400);
        lights2.sync_cherry_from_service(
            Some(CherryConfig::PerKey {
                paint,
                brightness: 80,
            }),
            Some(KeyboardSettings {
                effect_id: 8,
                brightness_level: 4,
                delay_level: 2,
                rgb: 0,
                lights_off: false,
            }),
        );
        lights2.update_device_selection(
            Page::Sync,
            Some(&cherry_inv),
            Some(false),
            [
                DeviceStatus::Unavailable,
                DeviceStatus::Ready,
                DeviceStatus::Unavailable,
            ],
            DeviceStatus::Unavailable,
        );
        assert!(lights2.visible[1]);
        assert!(!lights2.sync[1]);
        assert!(lights2.per_key);

        // Live watcher Unavailable hides CHERRY immediately even before USB inventory refreshes.
        lights2.update_device_selection(
            Page::Sync,
            Some(&cherry_inv),
            Some(false),
            [
                DeviceStatus::Unavailable,
                DeviceStatus::Unavailable,
                DeviceStatus::Unavailable,
            ],
            DeviceStatus::Unavailable,
        );
        assert!(!lights2.visible[1]);
        assert!(!lights2.sync[1]);
    }

    #[test]
    fn peripheral_display_remembers_last_connected_and_falls_back_to_cherry() {
        let mut lights = Lights::default();
        // No peripheral has ever connected -> fall back to CHERRY example.
        assert_eq!(lights.display_peripherals(false, false), (true, false));

        // Logitech connects -> shown and recorded as most recent.
        assert_eq!(
            lights.note_connected_peripherals(false, true),
            Some(Peripheral::Logitech)
        );
        assert_eq!(lights.display_peripherals(false, true), (false, true));

        // Unplug Logitech (e.g. while switching to Sync page) -> stays on PRO X RAPID,
        // never jumps back to CHERRY.
        assert_eq!(lights.note_connected_peripherals(false, false), None);
        assert_eq!(lights.display_peripherals(false, false), (false, true));

        // Replug Logitech, then plug in CHERRY -> both shown and CHERRY becomes most recent.
        assert_eq!(lights.note_connected_peripherals(false, true), None);
        assert_eq!(
            lights.note_connected_peripherals(true, true),
            Some(Peripheral::Cherry)
        );
        assert_eq!(lights.display_peripherals(true, true), (true, true));

        // Both unplugged -> stays on most recently connected CHERRY.
        assert_eq!(lights.note_connected_peripherals(false, false), None);
        assert_eq!(lights.display_peripherals(false, false), (true, false));
    }

    #[test]
    fn startup_frame_one_preserves_persisted_logitech_sync_and_explicit_exclusion() {
        let logi_inv = Ok(vec![mdc_core::probe::HidInterface {
            device: "Logitech PRO X TKL RAPID",
            vid_pid: "046D:C35B".into(),
            usage_page: "0xFF00".into(),
            usage: "0x0002".into(),
        }]);
        let with_logi = LightingConfig {
            targets: Targets {
                keyboard: false,
                logitech: true,
                memory: false,
                strips: true,
                header: 0,
                leds: 20,
            },
            effect: Effect::default(),
        };
        let mut lights = Lights::default();
        lights.apply_config(with_logi);
        // Startup Frame 1 on Page::Home has no probe inventory and Unknown service states yet.
        lights.update_device_selection(
            Page::Home,
            None,
            None,
            [DeviceStatus::Unknown; 3],
            DeviceStatus::Unknown,
        );
        assert!(lights.logitech_synced());

        // Once probe/service confirms Logitech is present, selection stays checked.
        lights.update_device_selection(
            Page::Sync,
            Some(&logi_inv),
            Some(false),
            [
                DeviceStatus::Ready,
                DeviceStatus::Unavailable,
                DeviceStatus::Unavailable,
            ],
            DeviceStatus::Ready,
        );
        assert!(lights.logitech_visible());
        assert!(lights.logitech_synced());

        // Conversely, persisted lighting.json with logitech=false locks selection_changed so
        // an explicitly excluded/released keyboard is NOT silently re-enrolled on startup.
        let without_logi = LightingConfig {
            targets: Targets {
                logitech: false,
                ..with_logi.targets
            },
            ..with_logi
        };
        let mut lights2 = Lights::default();
        lights2.apply_config(without_logi);
        lights2.update_device_selection(
            Page::Sync,
            Some(&logi_inv),
            Some(false),
            [
                DeviceStatus::Ready,
                DeviceStatus::Unavailable,
                DeviceStatus::Unavailable,
            ],
            DeviceStatus::Ready,
        );
        assert!(lights2.logitech_visible());
        assert!(!lights2.logitech_synced());
    }

    #[test]
    fn synced_peripherals_never_enter_per_key_mode_and_detach_reconciles_service_truth() {
        let mut lights = Lights::default();
        let synced_both = LightingConfig {
            targets: Targets {
                keyboard: true,
                logitech: true,
                memory: false,
                strips: true,
                header: 0,
                leds: 20,
            },
            effect: Effect::default(),
        };
        lights.apply_config(synced_both);

        // Hydrating standalone PerKey drafts while keyboard is in sync must load paint draft
        // WITHOUT turning per_key=true while sync is true.
        let mut cherry_paint = vec![None; TKL_KEYS];
        cherry_paint[0] = Some(0x112233);
        lights.sync_cherry_from_service(
            Some(CherryConfig::PerKey {
                paint: cherry_paint,
                brightness: 70,
            }),
            None,
        );
        assert!(lights.sync[1]);
        assert!(!lights.per_key);
        assert_eq!(lights.paint[0], Some(0x112233));

        let mut logi_paint = vec![None; PRO_X_RAPID_KEYS];
        logi_paint[0] = Some(0x445566);
        lights.sync_logitech_from_service(Some(LogitechConfig::PerKey {
            paint: logi_paint,
            brightness: 65,
        }));
        assert!(lights.logitech_synced());
        assert!(!lights.logitech.per_key);
        assert_eq!(lights.logitech.paint[0], Some(0x445566));

        // Detaching Logitech and confirming Release clears both synced_config and dirty flags.
        lights.detach_logitech();
        lights.expect_logitech_release();
        assert!(lights.dirty);
        assert!(lights.logitech.dirty);

        let after_detach = LightingConfig {
            targets: Targets {
                logitech: false,
                ..synced_both.targets
            },
            ..synced_both
        };
        lights.sync_from_service(Some(after_detach));
        lights.sync_logitech_from_service(None);
        assert_eq!(lights.synced_config, Some(after_detach));
        assert!(!lights.dirty);
        assert!(!lights.logitech.dirty);
        assert!(lights.logitech.saved_config.is_none());

        // When the service removes lighting.json (config == None), synced_config clears cleanly.
        lights.toggle(0);
        lights.toggle(1);
        lights.sync_from_service(None);
        assert_eq!(lights.synced_config, None);
        assert!(!lights.dirty);
    }
}
