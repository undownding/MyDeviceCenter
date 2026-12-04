use serde::{Deserialize, Serialize};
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
    pub brightness: u8,
    pub speed: u8,
}
impl Default for Effect {
    fn default() -> Self {
        Self {
            mode: 0,
            color: 0xff4400,
            brightness: 100,
            speed: 50,
        }
    }
}
impl Effect {
    pub fn keyboard_mode(self) -> Option<mdc_core::rgb::KeyboardMode> {
        use mdc_core::rgb::KeyboardMode::*;
        match self.mode {
            0 => Some(Static),
            1 => Some(Breathing),
            3 => Some(Spectrum),
            4 => Some(Wave),
            5 => Some(Off),
            _ => None,
        }
    }
    pub fn animated(self) -> bool {
        (1..5).contains(&self.mode)
    }

    pub fn hardware_color(self, pos: f32, secs: f32) -> u32 {
        let phase = (secs / (5. - self.speed as f32 * 0.046)).fract();
        let color = match self.mode {
            3 => hsv(phase * 360., 0.94, 1.),
            4 => hsv((phase + pos) * 360., 0.9, 1.),
            5 => return 0,
            _ => self.color,
        };
        let intensity = match self.mode {
            1 => 0.57 + 0.43 * (phase * std::f32::consts::TAU).sin(),
            2 if phase > 0.5 => 0.04,
            _ => 1.,
        };
        scale(color, intensity * self.brightness as f32 / 100.)
    }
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
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum Command {
    Status,
    Apply(Targets, Effect),
    Stop,
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Status {
    pub running: bool,
    pub note: String,
}
