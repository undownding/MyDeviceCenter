use super::lighting::Effect;
use std::io::{self, BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Aura SDK documents Color as 0x00GGBBRR.
fn sdk_color(rgb: u32) -> u32 {
    ((rgb & 0xffff) << 8) | (rgb >> 16)
}

pub fn run(
    mask: u8,
    effect: Effect,
    active: &AtomicBool,
    notify: impl Fn(u8) + Send + 'static,
) -> io::Result<()> {
    let shell = std::path::PathBuf::from(
        std::env::var_os("SystemRoot").ok_or_else(|| io::Error::other("Missing SystemRoot"))?,
    )
    .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut child = Command::new(shell)
        .creation_flags(0x08000000)
        .env_remove("PSModulePath")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("aura.ps1"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let output = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut result = Err(io::Error::other("Aura SDK 未返回设备状态"));
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if let Some(bits) = line
                .strip_prefix("MDC:OK:")
                .and_then(|s| s.parse::<u8>().ok())
            {
                notify(bits);
                result = Ok(());
            } else if let Some(reason) = line.strip_prefix("MDC:ERR:") {
                result = Err(io::Error::other(reason.to_owned()));
            }
        }
        result
    });
    let mut input = child.stdin.take().unwrap();
    let start = Instant::now();
    let mut last = String::new();
    if writeln!(input, "{mask}").is_ok() {
        while active.load(Ordering::Acquire) && child.try_wait()?.is_none() {
            let t = start.elapsed().as_secs_f32();
            let frame = (0..32)
                .map(|i| sdk_color(effect.hardware_color(i as f32 / 32., t)).to_string())
                .collect::<Vec<_>>()
                .join(",");
            if frame != last {
                if writeln!(input, "{frame}").is_err() {
                    break;
                }
                last = frame;
            }
            std::thread::sleep(Duration::from_millis(80));
        }
    }
    drop(input);
    let status = child.wait()?;
    reader
        .join()
        .map_err(|_| io::Error::other("Aura SDK 接收线程错误"))??;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("Aura SDK 已退出"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sdk_preserves_rgb_channels() {
        assert_eq!(sdk_color(0x112233), 0x223311);
        assert_eq!(sdk_color(0x0000ff), 0x00ff00);
    }
}
