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
        Some("--probe-logitech") if args.next().is_none() => {
            let info = rgb::logitech::LogitechProXRapid::probe()?;
            println!(
                "Logitech '{}' (type={}, HID++ {}.{}, layout={:?})",
                info.name,
                info.device_type,
                info.protocol_major,
                info.protocol_minor,
                info.layout_id
            );
            println!("  Firmware: {}", info.firmware.join(", "));
            println!(
                "  0x8071 idx=0x{:02X} v{} | 0x8081 idx=0x{:02X} v{} | 0x8101={:?} | brightness={:?}/{:?}",
                info.rgb_effects.index,
                info.rgb_effects.version,
                info.per_key.index,
                info.per_key.version,
                info.profile_mgmt.map(|f| (f.index, f.version)),
                info.hardware_brightness,
                info.brightness_max
            );
            println!(
                "  nv_caps=0x{:04X} ext_caps=0x{:04X} multicluster={} sw_control=(0x{:02X}, 0x{:02X}) profile_mode={:?}",
                info.nv_caps,
                info.ext_caps,
                info.multicluster_effects,
                info.sw_control.0,
                info.sw_control.1,
                info.profile_mode
            );
            for c in &info.clusters {
                println!(
                    "  Cluster {}: location=0x{:04X} persist_caps=0x{:02X} effects={}",
                    c.index,
                    c.location,
                    c.persistency_caps,
                    c.effects.len()
                );
                for e in &c.effects {
                    println!(
                        "    effect[{}]: id=0x{:04X} caps=0x{:04X} period={}ms",
                        e.index, e.effect_id, e.capabilities, e.period_ms
                    );
                }
            }
            for (page, bytes) in info.raw_zone_pages.iter().enumerate() {
                print!("  0x8081 page {page}:");
                for b in bytes {
                    print!(" {b:02X}");
                }
                println!();
            }
            println!("  Present zones ({}): {:?}", info.zones.len(), info.zones);
            println!(
                "  LGHUBUpdaterService active: {:?}",
                rgb::logitech::ghub_service_active()
            );
            println!(
                "  logi_lamparray_service active: {:?}",
                rgb::logitech::lamparray_service_active()
            );
            println!(
                "  Windows Dynamic Lighting active: {:?}",
                rgb::logitech::windows_dynamic_lighting_active()
            );
        }
        Some("--logitech-solid") => {
            let hex = args.next().unwrap_or_default();
            let color = mdc_core::dram::Color::parse(&hex)
                .ok_or_else(|| std::io::Error::other("Expected RRGGBB"))?;
            let mut use_host = false;
            let mut use_cluster = false;
            let mut release_after = false;
            for flag in args {
                match flag.as_str() {
                    "--host" => use_host = true,
                    "--no-host" => use_host = false,
                    "--cluster" => use_cluster = true,
                    "--release" => release_after = true,
                    other => return Err(std::io::Error::other(format!("Unknown flag: {other}"))),
                }
            }
            let [r, g, b] = color.0;
            let value = u32::from_be_bytes([0, r, g, b]);
            let mut kb = rgb::logitech::LogitechProXRapid::open()?;
            let t0 = std::time::Instant::now();
            kb.claim(use_host)?;
            let claim_ms = t0.elapsed().as_millis();
            let t1 = std::time::Instant::now();
            if use_cluster {
                kb.show_cluster_fixed(value)?;
                println!(
                    "Logitech cluster fixed #{} sent (host={}, claim={}ms, write={}ms)",
                    color.hex(),
                    use_host,
                    claim_ms,
                    t1.elapsed().as_millis()
                );
            } else {
                let packets = kb.show_solid(value)?;
                println!(
                    "Logitech 0x8081 solid #{} sent across {} zones in {} packets (host={}, claim={}ms, frame={}ms)",
                    color.hex(),
                    kb.zones().len(),
                    packets,
                    use_host,
                    claim_ms,
                    t1.elapsed().as_millis()
                );
            }
            if release_after {
                std::thread::sleep(std::time::Duration::from_secs(3));
                kb.release(use_host)?;
                println!("Logitech SW control released back to onboard profile");
            }
        }
        Some("--logitech-zone") => {
            let zone: u8 = args
                .next()
                .and_then(|s| s.parse().ok())
                .filter(|z| (1..=254).contains(z))
                .ok_or_else(|| std::io::Error::other("Expected zone ID (1..=254)"))?;
            let hex = args.next().unwrap_or_else(|| "004040".into());
            let color = mdc_core::dram::Color::parse(&hex)
                .ok_or_else(|| std::io::Error::other("Expected RRGGBB"))?;
            let [r, g, b] = color.0;
            let value = u32::from_be_bytes([0, r, g, b]);
            let mut kb = rgb::logitech::LogitechProXRapid::open()?;
            kb.claim(false)?;
            let mut frame: Vec<(u8, u32)> = kb.zones().iter().map(|&z| (z, 0x000000)).collect();
            if let Some(entry) = frame.iter_mut().find(|(z, _)| *z == zone) {
                entry.1 = value;
            } else {
                frame.push((zone, value));
            }
            let packets = kb.show_zones(&frame)?;
            println!(
                "Logitech zone {zone} (0x{zone:02X}) lit #{} ({packets} packets)",
                color.hex()
            );
        }
        Some("--logitech-zones") => {
            // Paint multiple zones in distinct colors simultaneously: zone=RRGGBB ...
            let mut kb = rgb::logitech::LogitechProXRapid::open()?;
            kb.claim(false)?;
            let mut frame: Vec<(u8, u32)> = kb.zones().iter().map(|&z| (z, 0x000000)).collect();
            let mut painted = Vec::new();
            for pair in args {
                let (z_str, hex) = pair
                    .split_once('=')
                    .ok_or_else(|| std::io::Error::other("Expected ZONE=RRGGBB"))?;
                let zone: u8 = z_str
                    .parse()
                    .ok()
                    .filter(|z| (1..=254).contains(z))
                    .ok_or_else(|| std::io::Error::other("Invalid zone ID (expected 1..=254)"))?;
                let color = mdc_core::dram::Color::parse(hex)
                    .ok_or_else(|| std::io::Error::other("Expected RRGGBB"))?;
                let [r, g, b] = color.0;
                let value = u32::from_be_bytes([0, r, g, b]);
                if let Some(entry) = frame.iter_mut().find(|(z, _)| *z == zone) {
                    entry.1 = value;
                } else {
                    frame.push((zone, value));
                }
                painted.push(format!("{zone}=#{}", color.hex()));
            }
            let t0 = std::time::Instant::now();
            let packets = kb.show_zones(&frame)?;
            println!(
                "Logitech multi-zone [{}] sent ({packets} packets, {}ms)",
                painted.join(", "),
                t0.elapsed().as_millis()
            );
        }
        Some("--logitech-release") if args.next().is_none() => {
            let mut kb = rgb::logitech::LogitechProXRapid::open()?;
            kb.release(false)?;
            println!("Logitech SW control released back to onboard profile");
        }
        Some("--logitech-gradient") => {
            let hex_a = args.next().unwrap_or_else(|| "B03000".into());
            let hex_b = args.next().unwrap_or_else(|| "0090B0".into());
            let a = mdc_core::dram::Color::parse(&hex_a)
                .ok_or_else(|| std::io::Error::other("Expected RRGGBB for color A"))?;
            let b = mdc_core::dram::Color::parse(&hex_b)
                .ok_or_else(|| std::io::Error::other("Expected RRGGBB for color B"))?;
            let colors: [u32; rgb::logitech::PRO_X_RAPID_KEYS] = std::array::from_fn(|i| {
                let t = rgb::logitech::PRO_X_RAPID_LAYOUT[i].x_norm();
                let ch = |idx: usize| {
                    (a.0[idx] as f32 + (b.0[idx] as f32 - a.0[idx] as f32) * t)
                        .round()
                        .clamp(0.0, 255.0) as u8
                };
                u32::from_be_bytes([0, ch(0), ch(1), ch(2)])
            });
            let mut kb = rgb::logitech::LogitechProXRapid::open()?;
            let t0 = std::time::Instant::now();
            let packets = kb.show_keys(&colors)?;
            let first_ms = t0.elapsed().as_millis();
            let t1 = std::time::Instant::now();
            let packets2 = kb.show_keys(&colors)?;
            let next_ms = t1.elapsed().as_millis();
            println!(
                "Logitech 92-key gradient #{} -> #{} sent (first={}ms/{packets}pkts, steady={}ms/{packets2}pkts)",
                a.hex(),
                b.hex(),
                first_ms,
                next_ms
            );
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
