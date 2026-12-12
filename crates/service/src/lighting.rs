use mdc_core::rgb::{
    KeyboardSettings, TKL_KEYS,
    logitech::{HardwareState, PRO_X_RAPID_KEYS, PRO_X_RAPID_LAYOUT},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const GRADIENT: usize = 6;
pub const CROSSFADE: usize = 7;
// Keep 0 = all ARGB headers for existing lighting.json files.
pub const FIXED_ONLY: u8 = 5;
pub const ALL_BOARD_ZONES: u8 = 6;

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Targets {
    pub keyboard: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub logitech: bool,
    pub memory: bool,
    pub strips: bool,
    /// 0 = all strips, 1..=4 = one strip, FIXED_ONLY or ALL_BOARD_ZONES.
    pub header: u8,
    pub leds: u8,
}

impl Targets {
    pub fn any(self) -> bool {
        self.keyboard || self.logitech || self.memory || self.strips
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Effect {
    pub mode: usize,
    pub color: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_color: Option<u32>,
    pub brightness: u8,
    pub speed: u8,
}
impl Default for Effect {
    fn default() -> Self {
        Self {
            mode: 0,
            color: 0xff4400,
            end_color: None,
            brightness: 100,
            speed: 50,
        }
    }
}
impl Effect {
    pub fn is_gradient(self) -> bool {
        matches!(self.mode, GRADIENT | CROSSFADE)
    }

    pub fn color_b(self) -> u32 {
        self.end_color.unwrap_or(0x12e1ed)
    }

    pub fn normalized(mut self) -> Self {
        self.end_color = self.is_gradient().then(|| self.color_b());
        self
    }

    // Older services reject unknown fields. Only send B for the two new modes.
    /// Apply directly to targets without modifying the persisted lighting sync config.
    pub fn apply(self, targets: Targets) -> Command {
        Command::Apply(targets, self.normalized())
    }

    /// Apply and persist as the lighting sync profile (auto-applied on service startup).
    pub fn apply_sync(self, targets: Targets) -> Command {
        Command::ApplySync(targets, self.normalized())
    }

    pub fn keyboard_mode(self) -> Option<mdc_core::rgb::KeyboardMode> {
        use mdc_core::rgb::KeyboardMode::*;
        match self.mode {
            0 | 1 | CROSSFADE => Some(Static),
            3 => Some(Spectrum),
            4 => Some(Wave),
            5 => Some(Off),
            _ => None,
        }
    }
    pub fn animated(self) -> bool {
        matches!(self.mode, 1..=4 | CROSSFADE)
    }

    pub fn breathing(self) -> bool {
        self.mode == 1
    }

    pub fn streams_color(self) -> bool {
        self.breathing() || self.mode == CROSSFADE
    }

    pub fn supports_memory(self) -> bool {
        matches!(self.mode, 0..=CROSSFADE)
    }

    pub fn supports_logitech(self) -> bool {
        matches!(self.mode, 0..=CROSSFADE)
    }

    pub fn logitech_frame(self, phase: f32) -> [u32; PRO_X_RAPID_KEYS] {
        if matches!(self.mode, 4 | GRADIENT) {
            std::array::from_fn(|i| self.color_at_phase(PRO_X_RAPID_LAYOUT[i].x_norm(), phase))
        } else {
            [self.color_at_phase(0., phase); PRO_X_RAPID_KEYS]
        }
    }

    // Static gradients include both endpoints. The looping rainbow excludes
    // the repeated endpoint so adjacent LEDs remain evenly spaced.
    pub fn led_position(self, index: usize, count: usize) -> f32 {
        let steps = if self.mode == GRADIENT {
            count.saturating_sub(1)
        } else {
            count
        };
        index as f32 / steps.max(1) as f32
    }

    pub(crate) fn period_ms(self) -> u64 {
        5000 - u64::from(self.speed.min(100)) * 46
    }

    pub fn hardware_color(self, pos: f32, secs: f32) -> u32 {
        let phase = (secs / (self.period_ms() as f32 / 1000.)).fract();
        self.color_at_phase(pos, phase)
    }

    pub(crate) fn color_at_phase(self, pos: f32, phase: f32) -> u32 {
        let color = match self.mode {
            3 => hsv(phase * 360., 0.94, 1.),
            4 => hsv((phase + pos) * 360., 0.9, 1.),
            5 => return 0,
            GRADIENT => mix(self.color, self.color_b(), pos),
            CROSSFADE => mix(
                self.color,
                self.color_b(),
                0.5 - 0.5 * (phase * std::f32::consts::TAU).cos(),
            ),
            _ => self.color,
        };
        let intensity = match self.mode {
            1 => 0.5 + 0.5 * (phase * std::f32::consts::TAU).cos(),
            2 if phase > 0.5 => 0.04,
            _ => 1.,
        };
        scale(color, intensity * self.brightness as f32 / 100.)
    }
}

fn mix(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0., 1.);
    let channel = |shift: u32| {
        let start = ((a >> shift) & 255) as f32;
        let end = ((b >> shift) & 255) as f32;
        ((start + (end - start) * t).round() as u32) << shift
    };
    channel(16) | channel(8) | channel(0)
}

pub fn scale(color: u32, p: f32) -> u32 {
    [16, 8, 0]
        .into_iter()
        .map(|shift| ((((color >> shift) & 255u32) as f32 * p) as u32) << shift)
        .sum()
}
pub fn hsv(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(360.) / 60.;
    let c = v * s;
    let x = c * (1. - (h % 2. - 1.).abs());
    let (r, g, b) = match h as u8 {
        0 => (c, x, 0.),
        1 => (x, c, 0.),
        2 => (0., c, x),
        3 => (0., x, c),
        4 => (x, 0., c),
        _ => (c, 0., x),
    };
    let channel = |a: f32| ((a + v - c) * 255.).round().clamp(0., 255.) as u32;
    channel(r) << 16 | channel(g) << 8 | channel(b)
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum LogitechConfig {
    Effect(Effect),
    PerKey {
        paint: Vec<Option<u32>>,
        brightness: u8,
    },
}

impl LogitechConfig {
    pub fn normalized(self) -> Self {
        match self {
            Self::Effect(e) => Self::Effect(e.normalized()),
            Self::PerKey { paint, brightness } => Self::PerKey { paint, brightness },
        }
    }

    pub fn per_key_colors(
        paint: &[Option<u32>],
        brightness: u8,
    ) -> io::Result<[u32; PRO_X_RAPID_KEYS]> {
        if paint.len() != PRO_X_RAPID_KEYS
            || brightness > 100
            || paint.iter().flatten().any(|&c| c > 0xffffff)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let factor = brightness as f32 / 100.;
        Ok(std::array::from_fn(|i| {
            paint[i].map_or(0, |c| scale(c, factor))
        }))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum CherryConfig {
    Effect(Effect),
    PerKey {
        paint: Vec<Option<u32>>,
        brightness: u8,
    },
}

impl CherryConfig {
    pub fn normalized(self) -> Self {
        match self {
            Self::Effect(e) => Self::Effect(e.normalized()),
            Self::PerKey { paint, brightness } => Self::PerKey { paint, brightness },
        }
    }

    pub fn per_key_colors(paint: &[Option<u32>], brightness: u8) -> io::Result<[u32; TKL_KEYS]> {
        if paint.len() != TKL_KEYS
            || brightness > 100
            || paint.iter().flatten().any(|&c| c > 0xffffff)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let factor = brightness as f32 / 100.;
        Ok(std::array::from_fn(|i| {
            paint[i].map_or(0, |c| scale(c, factor))
        }))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Command {
    Status,
    /// Inspect device identities without changing colors, modes or addresses.
    Probe,
    /// Direct device apply (standalone peripheral pages / diagnostics). Never modifies lighting.json.
    Apply(Targets, Effect),
    /// Lighting sync apply: persists to lighting.json and auto-applies on service startup.
    ApplySync(Targets, Effect),
    /// One complete ANSI TKL canvas in desktop order. No device offsets on the wire.
    PerKey(Vec<u32>),
    Stop,
    /// Independent CHERRY MX 1.1 TKL lighting (whole-board effect or 87-key canvas).
    /// Runs in its own channel without disturbing synced devices and records UI draft in cherry-keyboard.json.
    CherryApply(CherryConfig),
    /// Stop independent CHERRY playback without affecting synced devices.
    CherryStop,
    /// Read-only refresh of CHERRY hardware lighting settings (0x05 config + off flag).
    CherryRefresh,
    /// Independent Logitech PRO X TKL RAPID lighting (whole-board effect or 92-key canvas).
    /// Persists separately to logitech-keyboard.json without disturbing sync playback.
    LogitechApply(LogitechConfig),
    /// Stop independent Logitech PRO X TKL RAPID playback without affecting synced devices.
    LogitechStop,
    /// Release Logitech SW control back to onboard profile and clear its saved standalone config.
    LogitechRelease,
    /// Read-only refresh of Logitech hardware lighting state (0x8071 SW control + 0x8040 brightness).
    LogitechRefresh,
}

/// In card order: motherboard ARGB, keyboard, memory. These are service results,
/// independent of passive inventory and of whether an animation is still running.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceStatus {
    #[default]
    Unknown,
    Pending,
    Ready,
    Unavailable,
    Sent,
    Verified,
    Playing,
    Failed,
    Skipped,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightingConfig {
    pub targets: Targets,
    pub effect: Effect,
}

pub fn validate_effect(effect: Effect) -> io::Result<()> {
    if effect.mode > CROSSFADE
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

pub fn validate(targets: Targets, effect: Effect) -> io::Result<()> {
    if !targets.any()
        || targets.header > ALL_BOARD_ZONES
        || targets.leds > 120
        || (targets.strips && targets.leds == 0)
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    validate_effect(effect)
}

pub fn validate_cherry_config(config: &CherryConfig) -> io::Result<()> {
    match config {
        CherryConfig::Effect(effect) => {
            validate_effect(*effect)?;
            if effect.keyboard_mode().is_none() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            Ok(())
        }
        CherryConfig::PerKey { paint, brightness } => {
            CherryConfig::per_key_colors(paint, *brightness).map(|_| ())
        }
    }
}

pub fn validate_logitech_config(config: &LogitechConfig) -> io::Result<()> {
    match config {
        LogitechConfig::Effect(effect) => validate_effect(*effect),
        LogitechConfig::PerKey { paint, brightness } => {
            LogitechConfig::per_key_colors(paint, *brightness).map(|_| ())
        }
    }
}

pub fn service_config_path() -> Option<PathBuf> {
    let base = std::env::var_os("ProgramData")
        .or_else(|| std::env::var_os("PROGRAMDATA"))
        .map(PathBuf::from)?;
    Some(base.join("MyDeviceCenter").join("lighting.json"))
}

pub fn service_cherry_config_path() -> Option<PathBuf> {
    service_config_path().map(|p| p.with_file_name("cherry-keyboard.json"))
}

pub fn service_logitech_config_path() -> Option<PathBuf> {
    service_config_path().map(|p| p.with_file_name("logitech-keyboard.json"))
}

pub fn load_config(path: &Path) -> Option<LightingConfig> {
    let text = fs::read_to_string(path).ok()?;
    let config: LightingConfig = serde_json::from_str(&text).ok()?;
    validate(config.targets, config.effect).ok()?;
    Some(config)
}

pub fn load_cherry_config(path: &Path) -> Option<CherryConfig> {
    let text = fs::read_to_string(path).ok()?;
    let config: CherryConfig = serde_json::from_str(&text).ok()?;
    validate_cherry_config(&config).ok()?;
    Some(config)
}

pub fn load_logitech_config(path: &Path) -> Option<LogitechConfig> {
    let text = fs::read_to_string(path).ok()?;
    let config: LogitechConfig = serde_json::from_str(&text).ok()?;
    validate_logitech_config(&config).ok()?;
    Some(config)
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let data = serde_json::to_vec_pretty(value)?;
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    // Replace the previous configuration only after a complete atomic write.
    let mut file = fs::File::create_new(&tmp)?;
    let written = file.write_all(&data).and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub fn save_config(path: &Path, config: &LightingConfig) -> io::Result<()> {
    validate(config.targets, config.effect)?;
    write_json_atomic(path, config)
}

pub fn save_cherry_config(path: &Path, config: &CherryConfig) -> io::Result<()> {
    validate_cherry_config(config)?;
    write_json_atomic(path, config)
}

pub fn save_logitech_config(path: &Path, config: &LogitechConfig) -> io::Result<()> {
    validate_logitech_config(config)?;
    write_json_atomic(path, config)
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Status {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_layout: Option<mdc_core::rgb::Layout>,
    pub running: bool,
    pub note: String,
    #[serde(default)]
    pub devices: [DeviceStatus; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<LightingConfig>,
    #[serde(default)]
    pub config_save_failed: bool,
    #[serde(default)]
    pub cherry_running: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cherry_note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cherry_config: Option<CherryConfig>,
    #[serde(default)]
    pub cherry_config_save_failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cherry_hw: Option<KeyboardSettings>,
    #[serde(default)]
    pub logitech_device: DeviceStatus,
    #[serde(default)]
    pub logitech_running: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub logitech_note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logitech_config: Option<LogitechConfig>,
    #[serde(default)]
    pub logitech_config_save_failed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logitech_hw: Option<HardwareState>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lighting_config_roundtrips_atomically_and_rejects_invalid_values() {
        let dir = std::env::temp_dir().join(format!("mdc-light-cfg-{}", std::process::id()));
        let path = dir.join("lighting.json");
        let cfg = LightingConfig {
            targets: Targets {
                keyboard: false,
                logitech: false,
                memory: true,
                strips: true,
                header: 2,
                leds: 24,
            },
            effect: Effect {
                mode: CROSSFADE,
                color: 0xff4400,
                end_color: Some(0x00b8ff),
                brightness: 80,
                speed: 65,
            },
        };
        save_config(&path, &cfg).unwrap();
        assert_eq!(load_config(&path), Some(cfg));

        let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        fs::write(&tmp, b"occupied").unwrap();
        let next = LightingConfig {
            effect: Effect {
                mode: 0,
                end_color: None,
                ..cfg.effect
            },
            ..cfg
        };
        assert!(save_config(&path, &next).is_err());
        assert_eq!(fs::read(&tmp).unwrap(), b"occupied");
        assert_eq!(load_config(&path), Some(cfg));
        fs::remove_file(tmp).unwrap();

        save_config(&path, &next).unwrap();
        assert_eq!(load_config(&path), Some(next));

        let invalid = LightingConfig {
            effect: Effect {
                mode: GRADIENT,
                end_color: None,
                ..cfg.effect
            },
            ..cfg
        };
        assert!(save_config(&path, &invalid).is_err());
        fs::write(&path, r#"{"targets":{"keyboard":false,"memory":false,"strips":false,"header":0,"leds":20},"effect":{"mode":0,"color":0,"brightness":100,"speed":50}}"#).unwrap();
        assert_eq!(load_config(&path), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn logitech_config_roundtrips_independently_and_preserves_legacy_lighting_json() {
        let dir = std::env::temp_dir().join(format!("mdc-logi-cfg-{}", std::process::id()));
        let sync_path = dir.join("lighting.json");
        let logi_path = dir.join("logitech-keyboard.json");

        // Legacy lighting.json without `logitech` must still load cleanly.
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            &sync_path,
            r#"{"targets":{"keyboard":false,"memory":true,"strips":true,"header":0,"leds":20},"effect":{"mode":0,"color":47359,"brightness":100,"speed":50}}"#,
        )
        .unwrap();
        let legacy = load_config(&sync_path).unwrap();
        assert!(!legacy.targets.logitech);
        assert!(legacy.targets.memory && legacy.targets.strips);

        // Standalone Logitech effect & 92-key per-key configs persist cleanly.
        let eff = LogitechConfig::Effect(Effect {
            mode: GRADIENT,
            color: 0xff4400,
            end_color: Some(0x00b8ff),
            brightness: 70,
            speed: 50,
        });
        save_logitech_config(&logi_path, &eff).unwrap();
        assert_eq!(load_logitech_config(&logi_path), Some(eff));

        let mut paint = vec![None; PRO_X_RAPID_KEYS];
        paint[0] = Some(0x00ff00);
        paint[5] = Some(0xff0000);
        let per_key = LogitechConfig::PerKey {
            paint,
            brightness: 50,
        };
        save_logitech_config(&logi_path, &per_key).unwrap();
        assert_eq!(load_logitech_config(&logi_path), Some(per_key.clone()));
        if let LogitechConfig::PerKey { paint, brightness } = per_key {
            let colors = LogitechConfig::per_key_colors(&paint, brightness).unwrap();
            assert_eq!(colors[0], 0x007f00);
            assert_eq!(colors[5], 0x7f0000);
            assert_eq!(colors[1], 0);
        }

        // Invalid lengths or out-of-range colors are rejected.
        assert!(
            save_logitech_config(
                &logi_path,
                &LogitechConfig::PerKey {
                    paint: vec![None; 87],
                    brightness: 100
                }
            )
            .is_err()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cherry_config_roundtrips_independently_and_rejects_unsupported_modes() {
        let dir = std::env::temp_dir().join(format!("mdc-cherry-cfg-{}", std::process::id()));
        let path = dir.join("cherry-keyboard.json");

        let eff = CherryConfig::Effect(Effect {
            mode: CROSSFADE,
            color: 0xff4400,
            end_color: Some(0x00b8ff),
            brightness: 80,
            speed: 55,
        });
        save_cherry_config(&path, &eff).unwrap();
        assert_eq!(load_cherry_config(&path), Some(eff));

        let mut paint = vec![None; TKL_KEYS];
        paint[0] = Some(0x804020);
        let per_key = CherryConfig::PerKey {
            paint,
            brightness: 50,
        };
        save_cherry_config(&path, &per_key).unwrap();
        assert_eq!(load_cherry_config(&path), Some(per_key.clone()));
        if let CherryConfig::PerKey { paint, brightness } = per_key {
            let colors = CherryConfig::per_key_colors(&paint, brightness).unwrap();
            assert_eq!(colors[0], 0x402010);
            assert_eq!(colors[1], 0);
        }

        // Unsupported CHERRY modes (Flash, GRADIENT) and wrong key count are rejected.
        assert!(
            save_cherry_config(
                &path,
                &CherryConfig::Effect(Effect {
                    mode: GRADIENT,
                    end_color: Some(0x00ff00),
                    ..Default::default()
                })
            )
            .is_err()
        );
        assert!(
            save_cherry_config(
                &path,
                &CherryConfig::PerKey {
                    paint: vec![None; 92],
                    brightness: 100,
                }
            )
            .is_err()
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
