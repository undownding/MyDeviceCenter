use std::error::Error;
use std::num::NonZeroU32;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use mdc_core::Monitor;

const HELP: &str = "MyDeviceCenter | 只读硬件诊断
  mdc snapshot [次数]  采集 CPU、内存、磁盘与 NVIDIA 显卡，默认一次，多次时每秒一行 JSON
  mdc probe            检查 Windows 上的 PawnIO、ASUS 风扇接口及 Aura / 键盘 HID
  mdc fan-profiles     列出内置风扇型号、接针和可调速索引，不访问硬件
  mdc uf2-check <文件>  只读校验键盘 UF2 固件并显示 SHA-256，不访问设备
  mdc dfu-profiles     列出支持 STM32 DFU 的键盘型号、布局和 USB 标识
  mdc dfu-check <文件>  离线识别键盘 .bin 文件的目标型号和 SHA-256
  mdc board [FanType]  读取 ASUS 风扇策略（默认 0）、CPU 包温和主板传感器
                       在项目根目录运行，使用 vendor/LibreHardwareMonitor/libs";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("mdc: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => println!("{HELP}"),
        Some("-h" | "--help") if args.len() == 1 => println!("{HELP}"),
        Some("snapshot") if args.len() <= 2 => {
            let count = args
                .get(1)
                .map_or("1", String::as_str)
                .parse::<NonZeroU32>()
                .map_err(|_| "采样次数必须是正整数")?;
            snapshots(count.get())?;
        }
        #[cfg(windows)]
        Some("dfu-profiles") if args.len() == 1 => {
            let models: Vec<_> = mdc_core::dfu::models().collect();
            println!("{}", serde_json::to_string_pretty(&models)?);
        }
        #[cfg(windows)]
        Some("dfu-check") if args.len() == 2 => {
            let image = mdc_core::dfu::Image::load(std::path::Path::new(&args[1]))?;
            println!("{}", serde_json::to_string_pretty(&image)?);
        }
        #[cfg(windows)]
        Some("uf2-check") if args.len() == 2 => {
            let image = mdc_core::uf2::Image::load(std::path::Path::new(&args[1]))?;
            println!("{}", serde_json::to_string_pretty(image.info())?);
        }
        #[cfg(windows)]
        Some("fan-profiles") if args.len() == 1 => {
            println!(
                "{}",
                serde_json::to_string_pretty(mdc_core::board::fan_profiles())?
            );
        }
        #[cfg(windows)]
        Some("board") if args.len() <= 2 => {
            let fan_type = args
                .get(1)
                .map_or("0", String::as_str)
                .parse::<u8>()
                .map_err(|_| "FanType 必须为 0 到 255 的整数")?;
            println!(
                "{}",
                serde_json::to_string_pretty(&mdc_core::board::read(fan_type))?
            );
        }
        #[cfg(windows)]
        Some("probe") if args.len() == 1 => {
            println!("{}", serde_json::to_string_pretty(&mdc_core::probe::run())?);
        }
        _ => return Err(HELP.into()),
    }
    Ok(())
}

fn snapshots(count: u32) -> Result<(), Box<dyn Error>> {
    let mut monitor = Monitor::new()?;
    let sample = monitor.snapshot();
    if count == 1 {
        println!("{}", serde_json::to_string_pretty(&sample)?);
        return Ok(());
    }
    let mut next = Instant::now();
    println!("{}", serde_json::to_string(&sample)?);
    for _ in 1..count {
        next += Duration::from_secs(1);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        println!("{}", serde_json::to_string(&monitor.snapshot())?);
    }
    Ok(())
}
