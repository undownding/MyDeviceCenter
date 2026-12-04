//! Apply the keyboard's built-in effect once. Only animated ARGB needs a frame loop.
use mdc_core::rgb::{self, Board, Zone};
use mdc_service::lighting::{Command, Effect, Status, Targets};
use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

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

fn run(targets: Targets, effect: Effect, active: &AtomicBool, live: impl FnOnce(String)) -> String {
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
    if targets.memory && active.load(Ordering::Acquire) {
        notes.push(if effect.animated() {
            "内存仅支持恒亮和关闭，本次已跳过".into()
        } else {
            let [_, r, g, b] = effect.hardware_color(0., 0.).to_be_bytes();
            match crate::component("SmbusI801.bin")
                .and_then(|path| mdc_core::dram::apply(&path, mdc_core::dram::Color([r, g, b])))
            {
                Ok(()) => "两条内存颜色回读一致".into(),
                Err(e) => format!("内存未确认。{e}"),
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

#[derive(Default)]
pub struct Player {
    active: Arc<AtomicBool>,
    note: Arc<Mutex<String>>,
    job: Option<JoinHandle<()>>,
}

impl Player {
    pub fn command(&mut self, command: Command) -> io::Result<Status> {
        if self.job.as_ref().is_some_and(|job| job.is_finished())
            && self.job.take().unwrap().join().is_err()
        {
            *self.note.lock().unwrap() = "灯光线程意外退出".into();
        }
        match command {
            Command::Status => {}
            Command::Stop => {
                self.active.store(false, Ordering::Release);
            }
            Command::Apply(targets, effect) => {
                validate(targets, effect)?;
                if self.job.is_some() {
                    return Ok(Status {
                        running: true,
                        note: "灯效正在运行，请先停止发送".into(),
                    });
                }
                let active = self.active.clone();
                let note = self.note.clone();
                active.store(true, Ordering::Release);
                *note.lock().unwrap() = "正在应用灯效".into();
                self.job = Some(thread::spawn(move || {
                    let result = run(targets, effect, &active, |live| {
                        *note.lock().unwrap() = live
                    });
                    *note.lock().unwrap() = result;
                }));
            }
        }
        Ok(Status {
            running: self.job.is_some(),
            note: self.note.lock().unwrap().clone(),
        })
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
        || effect.mode > 5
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
            Effect { mode: 6, ..effect },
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
