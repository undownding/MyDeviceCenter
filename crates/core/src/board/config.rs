//! Shared fan curve configuration, evaluation, and JSON persistence.
use super::{FanCommand, FanHeaders, Sensors, fan_headers};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
};

pub const TEMPS: [u8; 8] = [25, 35, 45, 55, 65, 72, 75, 100];
pub const PRESETS: [[u8; 8]; 4] = [
    [15, 18, 23, 29, 42, 55, 75, 100],
    [20, 26, 34, 45, 60, 80, 100, 100],
    [30, 36, 47, 64, 80, 96, 100, 100],
    [100; 8],
];
pub type Curve = [(u8, u8); 8];

pub fn preset(mode: usize) -> Curve {
    let idx = mode.min(PRESETS.len() - 1);
    std::array::from_fn(|i| (TEMPS[i], PRESETS[idx][i]))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelConfig {
    pub points: Curve,
    pub fixed: bool,
    pub duty: u8,
    pub rise: u8,
    pub fall: u8,
    pub sources: [bool; 3],
    #[serde(default)]
    pub aio_pump: bool,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        Self {
            points: preset(1),
            fixed: false,
            duty: 45,
            rise: 20,
            fall: 40,
            sources: [true, false, false],
            aio_pump: false,
        }
    }
}

impl ChannelConfig {
    pub fn aio_default() -> Self {
        Self {
            points: preset(3),
            fixed: false,
            duty: 100,
            rise: 20,
            fall: 40,
            sources: [true, false, false],
            aio_pump: true,
        }
    }

    pub fn sanitize(&mut self) {
        self.duty = self.duty.min(100);
        self.rise = self.rise.min(100);
        self.fall = self.fall.min(100);
        if self.aio_pump || !self.sources.iter().any(|&b| b) {
            self.sources = [true, false, false];
        }
        // Keep X strictly increasing within 0..=100 and Y monotone within 0..=100.
        for i in 0..8 {
            let min_x = if i == 0 {
                0
            } else {
                self.points[i - 1].0.saturating_add(1)
            };
            let max_x = 100u8.saturating_sub((7 - i) as u8);
            self.points[i].0 = self.points[i].0.clamp(min_x, max_x);
            let min_y = if i == 0 { 0 } else { self.points[i - 1].1 };
            self.points[i].1 = self.points[i].1.clamp(min_y, 100);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanConfig {
    /// Legacy (unscoped) configurations may only drive the two original boards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motherboard: Option<String>,
    pub mode: usize,
    pub all_active: bool,
    pub controlled: BTreeSet<usize>,
    pub channels: Vec<ChannelConfig>,
}

impl Default for FanConfig {
    fn default() -> Self {
        Self {
            motherboard: None,
            mode: 1,
            all_active: false,
            controlled: BTreeSet::new(),
            channels: vec![ChannelConfig::default()],
        }
    }
}

impl FanConfig {
    pub fn matches_board(&self, model: &str) -> bool {
        self.motherboard.as_deref().map_or_else(
            || super::fan_profile(model).is_some_and(|p| !p.named),
            |saved| saved.trim().eq_ignore_ascii_case(model.trim()),
        )
    }
    pub fn is_active(&self) -> bool {
        self.all_active || !self.controlled.is_empty()
    }

    pub fn is_channel_active(&self, index: usize) -> bool {
        self.all_active || self.controlled.contains(&index)
    }

    /// Returns true if any active, non-fixed channel requires GPU temperature (source index 1).
    pub fn needs_gpu_temp(&self, motherboard: Option<&str>) -> bool {
        if !self.is_active() {
            return false;
        }
        let mut cfg = self.clone();
        if let Some(board) = motherboard {
            if !cfg.matches_board(board) {
                return false;
            }
            cfg.sync_headers(fan_headers(board));
        }
        if cfg.all_active {
            let count = motherboard
                .and_then(fan_headers)
                .map(|h| h.len())
                .unwrap_or_else(|| cfg.channels.len().max(1));
            (0..count).any(|i| {
                let c = cfg.channel_at(i);
                !c.fixed && c.sources[1]
            })
        } else {
            cfg.controlled.iter().any(|&i| {
                let c = cfg.channel_at(i);
                !c.fixed && c.sources[1]
            })
        }
    }

    pub fn sanitize(&mut self) {
        self.mode = self.mode.min(4);
        if self.channels.len() > 32 {
            self.channels.truncate(32);
        }
        if self.channels.is_empty() {
            self.channels.push(ChannelConfig::default());
        }
        for c in &mut self.channels {
            c.sanitize();
        }
        self.controlled.retain(|&i| i < 32);
    }

    pub fn sync_headers(&mut self, headers: Option<&FanHeaders>) {
        let Some(headers) = headers else { return };
        if self.channels.len() < headers.len() {
            self.channels
                .resize(headers.len(), ChannelConfig::default());
        }
        for (i, &header) in headers.iter().enumerate() {
            let is_aio = header == Some("AIO Pump");
            if is_aio && !self.channels[i].aio_pump {
                self.channels[i] = ChannelConfig::aio_default();
            } else if !is_aio && self.channels[i].aio_pump {
                self.channels[i].aio_pump = false;
            }
        }
    }

    pub fn channel_at(&self, index: usize) -> ChannelConfig {
        let mut c = self.channels.get(index).copied().unwrap_or_default();
        if c.aio_pump {
            c.sources = [true, false, false];
        }
        if self.mode < 4 {
            c.points = preset(if c.aio_pump { 3 } else { self.mode });
            c.fixed = false;
        }
        c
    }

    /// Evaluate the active configuration against a live sensor sample to produce
    /// bounded software PWM commands for all eligible channels.
    pub fn evaluate(&self, sensors: &Sensors, gpu_fallback_c: Option<f32>) -> FanCommand {
        if !self.is_active() || !self.matches_board(&sensors.motherboard) {
            return FanCommand::Automatic;
        }
        let Some(cpu_temp) = sensors
            .cpu_package_c
            .filter(|t| t.is_finite() && *t > 0. && *t < 120.)
        else {
            return FanCommand::Automatic;
        };
        let mut config = self.clone();
        config.sync_headers(fan_headers(&sensors.motherboard));
        let valid = |t: f32| t.is_finite() && t > 0. && t < 120.;
        let temps = [
            Some(cpu_temp),
            sensors
                .gpu_temp_c()
                .or_else(|| gpu_fallback_c.filter(|&t| valid(t))),
            sensors.motherboard_temp_c(),
        ];
        let targets: Vec<usize> = if config.all_active {
            let mut slots: Vec<usize> = sensors
                .controls
                .iter()
                .copied()
                .filter(|&i| sensors.can_control(i))
                .map(usize::from)
                .collect();
            slots.sort_unstable();
            slots.dedup();
            slots
        } else {
            config
                .controlled
                .iter()
                .copied()
                .filter(|&i| sensors.can_control(i as u8))
                .collect()
        };
        let mut entries = Vec::with_capacity(targets.len());
        for i in targets {
            let c = config.channel_at(i);
            let curve_temp = if c.fixed {
                cpu_temp
            } else {
                let Some((_, t)) = effective_temp(c.sources, temps) else {
                    continue;
                };
                t
            };
            let previous = sensors
                .applied_duty(i as u8)
                .or_else(|| sensors.fan_pwm(i).map(|v| v.round().clamp(0., 100.) as u8));
            entries.push([i as u8, controlled_duty(c, curve_temp, cpu_temp, previous)]);
        }
        if entries.is_empty() {
            FanCommand::Automatic
        } else {
            FanCommand::Duties(entries)
        }
    }
}

pub fn effective_temp(sources: [bool; 3], temps: [Option<f32>; 3]) -> Option<(usize, f32)> {
    let mut best: Option<(usize, f32)> = None;
    for i in 0..3 {
        if !sources[i] {
            continue;
        }
        let Some(t) = temps[i].filter(|v| v.is_finite() && *v > 0. && *v < 120.) else {
            continue;
        };
        if best.is_none_or(|(_, max)| t > max) {
            best = Some((i, t));
        }
    }
    best
}

pub fn interpolate(c: ChannelConfig, t: f32) -> f32 {
    let mut result = c.points[0].1 as f32;
    for pair in c.points.windows(2) {
        let (a, b) = pair[0];
        let (x, y) = pair[1];
        if t <= a as f32 {
            break;
        }
        result = b as f32 + (y - b) as f32 * ((t - a as f32) / (x - a) as f32).min(1.);
    }
    result
}

pub fn controlled_duty(c: ChannelConfig, curve_temp: f32, cpu_temp: f32, prev: Option<u8>) -> u8 {
    if cpu_temp >= 85. {
        return 100;
    }
    let target = if c.fixed {
        c.duty
    } else {
        interpolate(c, curve_temp).round() as u8
    };
    let last = prev.unwrap_or(target);
    let step = |time: u8| {
        if time == 0 {
            100
        } else {
            (1000u16 / time as u16).min(100) as u8
        }
    };
    target
        .clamp(
            last.saturating_sub(step(c.fall)),
            last.saturating_add(step(c.rise)),
        )
        .clamp(if cpu_temp >= 75. { 75 } else { 0 }, 100)
}

pub fn service_config_path() -> Option<PathBuf> {
    crate::config::service_config_file("fans.json")
}

pub fn load_config(path: &Path) -> Option<FanConfig> {
    let text = crate::config::read_config_string(path).ok()?;
    let mut config: FanConfig = serde_json::from_str(&text).ok()?;
    config.sanitize();
    Some(config)
}

pub fn save_config(path: &Path, config: &FanConfig) -> io::Result<()> {
    let mut clean = config.clone();
    clean.sanitize();
    crate::config::write_json_atomic(path, &clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrips_through_disk_and_sanitizes_bounds() {
        let dir = std::env::temp_dir().join(format!("mdc-fan-cfg-{}", std::process::id()));
        let path = dir.join("fans.json");
        let mut cfg = FanConfig {
            motherboard: Some("ASUS PRIME B650-PLUS".into()),
            mode: 4,
            all_active: true,
            controlled: BTreeSet::from([0, 1]),
            channels: vec![ChannelConfig {
                points: [
                    (25, 20),
                    (35, 30),
                    (45, 40),
                    (55, 50),
                    (65, 65),
                    (72, 80),
                    (75, 95),
                    (100, 100),
                ],
                fixed: false,
                duty: 120,
                rise: 25,
                fall: 35,
                sources: [true, true, false],
                aio_pump: false,
            }],
        };
        save_config(&path, &cfg).unwrap();
        let loaded = load_config(&path).unwrap();
        cfg.sanitize();
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.channels[0].duty, 100);
        // A pre-created predictable tmp file must not DoS atomic config saves.
        let legacy_tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
        std::fs::write(&legacy_tmp, b"occupied").unwrap();
        cfg.all_active = false;
        save_config(&path, &cfg).unwrap();
        assert_eq!(std::fs::read(&legacy_tmp).unwrap(), b"occupied");
        assert_eq!(load_config(&path).unwrap(), cfg);
        std::fs::remove_file(legacy_tmp).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn evaluate_respects_all_active_aio_pump_and_multi_temp_sources() {
        let raw = serde_json::json!({
            "motherboard": "ASUS TX GAMING B860M WIFI",
            "elevated": true,
            "cpu_package_c": 40.0,
            "controls": [0, 1, 2, 3, 6],
            "fan_pwms": [[0, 38.0], [1, 38.0], [3, 38.0], [6, 80.0]],
            "channels": [
                {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/0","name":"Chassis Fan 1","unit":"RPM","value":800.0},
                {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/1","name":"CPU Fan","unit":"RPM","value":900.0},
                {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/5","name":"CPU Optional Fan","unit":"RPM","value":1100.0},
                {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/2","name":"Chassis Fan 2","unit":"RPM","value":0.0},
                {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/3","name":"Chassis Fan 3","unit":"RPM","value":800.0},
                {"chip":"Nuvoton NCT6701D","id":"/lpc/nct6701d/0/fan/6","name":"AIO Pump","unit":"RPM","value":2570.0},
                {"chip":"NVIDIA GeForce RTX 3070","id":"/gpu-nvidia/0/temperature/0","name":"GPU Core","unit":"C","value":70.0}
            ]
        });
        let sensors: Sensors = serde_json::from_value(raw).unwrap();
        let mut cfg = FanConfig {
            mode: 0,
            all_active: true,
            ..Default::default()
        };
        cfg.sync_headers(fan_headers("TX GAMING B860M WIFI"));
        cfg.channels[0].sources = [true, true, false];
        cfg.channels[0].rise = 0;
        cfg.channels[0].fall = 0;
        cfg.channels[1].rise = 0;
        cfg.channels[1].fall = 0;
        cfg.channels[3].rise = 0;
        cfg.channels[3].fall = 0;
        cfg.channels[6].rise = 0;
        cfg.channels[6].fall = 0;
        // Slot 0 sees GPU 70C -> Quiet preset interpolates between (65,42) and (72,55) = 51%.
        // Slot 1 & 3 see CPU 40C -> Quiet preset interpolates between (35,18) and (45,23) = 21%.
        // Slot 2 is 0 RPM -> skipped! Slot 5 is read-only -> skipped!
        // Slot 6 is AIO Pump -> stays 100%!
        assert_eq!(
            cfg.evaluate(&sensors, None),
            FanCommand::Duties(vec![[0, 51], [1, 21], [3, 21], [6, 100]])
        );
    }

    #[test]
    fn needs_gpu_temp_respects_active_channels_fixed_mode_and_aio_pump() {
        let mut cfg = FanConfig::default();
        assert!(!cfg.needs_gpu_temp(Some("ASUS TX GAMING B860M WIFI")));

        cfg.controlled.insert(0);
        assert!(!cfg.needs_gpu_temp(Some("ASUS TX GAMING B860M WIFI")));

        cfg.channels[0].sources = [true, true, false];
        assert!(cfg.needs_gpu_temp(Some("ASUS TX GAMING B860M WIFI")));
        // Fixed duty in custom mode ignores temperature sources.
        cfg.mode = 4;
        cfg.channels[0].fixed = true;
        assert!(!cfg.needs_gpu_temp(Some("ASUS TX GAMING B860M WIFI")));
        // Preset mode overrides fixed = false so GPU source is active again.
        cfg.mode = 1;
        assert!(cfg.needs_gpu_temp(Some("ASUS TX GAMING B860M WIFI")));
        // AIO Pump slot always forces CPU-only sources.
        cfg.controlled.clear();
        cfg.controlled.insert(6);
        cfg.sync_headers(fan_headers("ASUS TX GAMING B860M WIFI"));
        cfg.channels[6].sources = [true, true, false];
        assert!(!cfg.needs_gpu_temp(Some("ASUS TX GAMING B860M WIFI")));
    }
}
