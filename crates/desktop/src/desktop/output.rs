//! Apply the keyboard's built-in effect once. Only animated ARGB needs a frame loop.
use super::lighting::Effect;
use mdc_core::rgb::{self, Board, Zone};
use std::{
    io,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub struct Targets {
    pub keyboard: bool,
    pub memory: bool,
    pub strips: bool,
    /// Zero selects all headers advertised by the firmware.
    pub header: u8,
    pub leds: u8,
}

fn show(board: &mut Board, targets: Targets, effect: Effect, t: f32) -> io::Result<()> {
    let pixels: Vec<_> = (0..targets.leds)
        .map(|i| effect.hardware_color(i as f32 / targets.leds as f32, t))
        .collect();
    let n = board.layout().strips;
    if n == 0 || targets.header > n {
        return Err(io::Error::other("固件未报告所选 ARGB 接针"));
    }
    for index in 0..n {
        if targets.header == 0 || targets.header == index + 1 {
            board.show(Zone::Strip(index), &pixels)?;
        }
    }
    Ok(())
}

pub fn run(
    targets: Targets,
    effect: Effect,
    active: &AtomicBool,
    live: impl FnOnce(String),
) -> String {
    let mut notes = Vec::new();
    if targets.keyboard && active.load(Ordering::Acquire) {
        notes.push(match effect.keyboard_mode() {
            None => "CHERRY 不支持闪烁，已跳过".to_owned(),
            Some(mode) => {
                match rgb::set_keyboard(mode, effect.color, effect.brightness, effect.speed) {
                    Ok(()) => "CHERRY 已响应".to_owned(),
                    Err(e) => format!("CHERRY 未确认。{e}"),
                }
            }
        });
    }
    if targets.strips && active.load(Ordering::Acquire) {
        let mut board = match Board::open().and_then(|mut b| {
            show(&mut b, targets, effect, 0.)?;
            Ok(b)
        }) {
            Ok(b) => b,
            Err(e) => {
                notes.push(format!("ARGB 未完成。{e}"));
                return notes.join(" · ");
            }
        };
        let desc = if targets.header == 0 {
            format!("{} 路 ARGB", board.layout().strips)
        } else {
            format!("ARGB {}", targets.header)
        };
        if effect.animated() {
            let start = Instant::now();
            live(format!(
                "{}{}正在播放",
                if notes.is_empty() {
                    String::new()
                } else {
                    format!("{} · ", notes.join(" · "))
                },
                desc
            ));
            while active.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(80));
                if !active.load(Ordering::Acquire) {
                    break;
                }
                if let Err(e) = show(&mut board, targets, effect, start.elapsed().as_secs_f32()) {
                    notes.push(format!("{desc} 已中断。{e}"));
                    return notes.join(" · ");
                }
            }
            notes.push("已停止发送 ARGB 动画，灯光可能保留最后一帧".into());
        } else {
            notes.push(format!("{desc} 已发送"))
        }
    }
    notes.join(" · ")
}
