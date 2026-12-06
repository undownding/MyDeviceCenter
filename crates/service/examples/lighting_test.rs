//! Explicit service-path diagnostics. The default command only queries status.
#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use mdc_service::lighting::{Command, Effect, Targets};
    use std::time::{Duration, Instant};
    let args: Vec<_> = std::env::args().skip(1).collect();
    let command = match args.as_slice() {
        [] => Command::Status,
        [flag] if flag == "--probe" => Command::Probe,
        [flag] if flag == "--stop" => Command::Stop,
        [flag, color] if flag == "--solid" => {
            let mdc_core::dram::Color([r, g, b]) =
                mdc_core::dram::Color::parse(color).ok_or("Expected RRGGBB")?;
            Effect {
                color: u32::from_be_bytes([0, r, g, b]),
                ..Effect::default()
            }
            .apply(Targets {
                keyboard: false,
                logitech: false,
                memory: true,
                strips: true,
                header: 0,
                leds: 120,
            })
        }
        _ => return Err("Usage: lighting_test [--probe | --solid RRGGBB | --stop]".into()),
    };
    let wait = matches!(command, Command::Apply(..) | Command::Probe);
    let mut status = mdc_service::lights(command)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while wait
        && (status.running
            || status
                .devices
                .contains(&mdc_service::lighting::DeviceStatus::Pending))
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(100));
        status = mdc_service::lights(Command::Status)?;
    }
    println!("{}", serde_json::to_string_pretty(&status)?);
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Service diagnostics require Windows.");
}
