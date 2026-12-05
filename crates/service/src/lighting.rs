use serde::{Deserialize, Serialize};

pub const GRADIENT: usize = 6;
pub const CROSSFADE: usize = 7;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Targets {
    pub keyboard: bool,
    pub memory: bool,
    pub strips: bool,
    /// Zero selects all headers advertised by the firmware.
    pub header: u8,
    pub leds: u8,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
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

    // Older services reject unknown fields. Only send B for the two new modes.
    pub fn apply(mut self, targets: Targets) -> Command {
        self.end_color = self.is_gradient().then(|| self.color_b());
        Command::Apply(targets, self)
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
    Apply(Targets, Effect),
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

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Status {
    pub running: bool,
    pub note: String,
    #[serde(default)]
    pub devices: [DeviceStatus; 3],
}
