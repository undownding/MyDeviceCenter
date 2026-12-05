#[cfg(windows)]
use mdc_core::rgb::{self, KeyboardMode};
#[cfg(windows)]
fn module(name: &str) -> std::io::Result<std::path::PathBuf> {
    Ok(std::path::Path::new("target").join(name))
}
#[cfg(windows)]
fn main() -> std::io::Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--probe-board") if args.next().is_none() => {
            println!("{:#?}", rgb::Board::open()?.layout());
        }
        Some("--probe-keyboard") if args.next().is_none() => {
            let s = rgb::Keyboard::open()?.settings()?;
            println!(
                "CHERRY 配置：模式 0x{:02X}，亮度档 {}，延时档 {}，颜色 #{:06X}，关闭标志 {}",
                s.effect_id,
                s.brightness_level,
                s.delay_level,
                s.rgb,
                u8::from(s.lights_off)
            );
            println!("亮度档和延时档只反映设置，无法据此读取瞬时亮度或呼吸周期。");
        }
        Some("--probe-memory") if args.next().is_none() => {
            mdc_core::dram::probe(module, &mut std::io::stdout().lock())?;
        }
        Some("--solid") => {
            let target = args.next().unwrap_or_default();
            let color = args
                .next()
                .as_deref()
                .and_then(mdc_core::dram::Color::parse)
                .ok_or_else(|| std::io::Error::other("Expected RRGGBB"))?;
            let [r, g, b] = color.0;
            let value = u32::from_be_bytes([0, r, g, b]);
            match target.as_str() {
                "keyboard" => rgb::set_keyboard(KeyboardMode::Static, value, 100, 50)?,
                "argb" | "argb-native" | "argb-effect" => {
                    let mut board = rgb::Board::open()?;
                    if board.layout().strips == 0 {
                        return Err(std::io::Error::other("No ARGB zones"));
                    }
                    for i in 0..board.layout().strips {
                        if target == "argb-effect" {
                            board.show_argb_static(i, value)?;
                        } else if target == "argb-native" {
                            board.show_static(rgb::Zone::Strip(i), value)?;
                        } else {
                            board.show(rgb::Zone::Strip(i), &[value; 120])?;
                        }
                    }
                }
                "memory" => {
                    mdc_core::dram::Memory::open_with_log(module, &mut std::io::stdout().lock())?
                        .show(color)?
                }
                _ => return Err(std::io::Error::other("Expected keyboard, argb or memory")),
            }
            println!("{target} #{} sent", color.hex());
        }
        Some("--cherry-cyan") => {
            rgb::set_keyboard(KeyboardMode::Static, 0x00d8ff, 25, 50)?;
            println!("CHERRY acknowledged the static cyan request");
        }
        Some("--board-then-strips") => {
            let mut b = rgb::Board::open()?;
            println!("{:?}", b.layout());
            let n = b.layout().fixed_leds;
            if n > 0 {
                b.show(rgb::Zone::Fixed, &vec![0x004020; n as usize])?;
                println!("Fixed output: green");
                std::thread::sleep(std::time::Duration::from_millis(1500));
            }
            for i in 0..b.layout().strips {
                b.show(rgb::Zone::Strip(i), &[0x401800; 20])?;
                println!("ARGB {}: amber, first 20 LEDs", i + 1);
                std::thread::sleep(std::time::Duration::from_millis(1300));
            }
        }
        _ => return Err(std::io::Error::other("Specify a single light test")),
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("RGB device testing requires Windows.");
}
