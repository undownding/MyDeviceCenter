use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const GRADIENT: usize = 6;
pub const CROSSFADE: usize = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Targets {
    pub keyboard: bool,
    pub memory: bool,
    pub strips: bool,
    /// Zero selects all headers advertised by the firmware.
    pub header: u8,
    pub leds: u8,
}

impl Targets {
    pub fn any(self) -> bool {
        self.keyboard || self.memory || self.strips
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

pub fn validate(targets: Targets, effect: Effect) -> io::Result<()> {
    if !targets.any()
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

pub fn service_config_path() -> Option<PathBuf> {
    let base = std::env::var_os("ProgramData")
        .or_else(|| std::env::var_os("PROGRAMDATA"))
        .map(PathBuf::from)?;
    Some(base.join("MyDeviceCenter").join("lighting.json"))
}

pub fn load_config(path: &Path) -> Option<LightingConfig> {
    let text = fs::read_to_string(path).ok()?;
    let config: LightingConfig = serde_json::from_str(&text).ok()?;
    validate(config.targets, config.effect).ok()?;
    Some(config)
}

pub fn save_config(path: &Path, config: &LightingConfig) -> io::Result<()> {
    validate(config.targets, config.effect)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let data = serde_json::to_vec_pretty(config)?;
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

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Status {
    pub running: bool,
    pub note: String,
    #[serde(default)]
    pub devices: [DeviceStatus; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<LightingConfig>,
    #[serde(default)]
    pub config_save_failed: bool,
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
}
